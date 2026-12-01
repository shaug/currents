//! Pure deterministic C05 freezing. Execution/authority remains C04.
use crate::{PreparedNativeOperation, catalog, dates, numbers, templates};
use currents_types::{
    accounting::{
        AccountingBatchV1, AccountingExpectationsV1, AccountingIndexV1, AccountingPrefixV1,
        DateConversionPolicyV1, FrozenAccountingManifestV1, FrozenEntryV1, FrozenNativeOperationV1,
        FrozenPostingV1, MAX_CLOSURE_OPERATIONS, MAX_POSTINGS, NativeCalendarV1, NativePolicyV1,
    },
    commands::{AccountingIntent, DomainCommitV1},
    errors::EngineError,
    evidence::ContentReferenceV1,
    ids::{
        AccountId, CommitSeq, DatePolicyId, Digest, DisposalBasisId, LineageId, LotTransferId,
        ManifestId, RecognitionId, UnitId,
    },
    ledger::{CorrectionV1, PostingV1, RecognitionCorrectionRemapV1, RecognitionV1},
    records::AuthoritativeRecordV1,
    state::{DomainState, Records},
    time::TemporalValue,
};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};
const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_SERIALIZED_BYTES: usize = MAX_BYTES + 1_048_576;
const MEDIA: &str = "application/vnd.currents.frozen-operations-v1+json";
pub struct AccountingAdapter;
struct SizeLimit(usize);
impl std::io::Write for SizeLimit {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_add(bytes.len())
            .filter(|n| *n <= MAX_SERIALIZED_BYTES)
            .ok_or_else(|| std::io::Error::other("frozen instruction bound"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
fn bounded_size<T: serde::Serialize>(v: &T) -> Result<(), EngineError> {
    serde_json::to_writer(SizeLimit(0), v).map_err(|_| EngineError::invalid())
}
fn canonical<T: serde::Serialize>(v: &T) -> Result<Vec<u8>, EngineError> {
    bounded_size(v)?;
    serde_json_canonicalizer::to_vec(v).map_err(|_| EngineError::invalid())
}
fn digest(bytes: &[u8]) -> Digest {
    Digest(Sha256::digest(bytes).into())
}
/// The prefix's date conversion policy records by ID and version, in record
/// order. A batch reads them once instead of once per recognition.
type DatePolicies<'a> = BTreeMap<(DatePolicyId, u32), Vec<&'a DateConversionPolicyV1>>;
fn date_policies(state: &DomainState) -> DatePolicies<'_> {
    let mut policies = DatePolicies::new();
    for p in state.records().of::<DateConversionPolicyV1>() {
        policies.entry((p.id, p.version)).or_default().push(p);
    }
    policies
}
/// The recognitions a correction reverses for the allocations it lists: each
/// disposal basis's, then each lot transfer's that moved a known cost.
fn reversed_allocations(
    records: &Records,
    bases: &[DisposalBasisId],
    transfers: &[LotTransferId],
) -> Result<Vec<RecognitionId>, EngineError> {
    let mut reversed = Vec::with_capacity(bases.len() + transfers.len());
    for &id in bases {
        let basis = records.find(id).ok_or_else(EngineError::invalid)?;
        reversed.push(basis.recognition);
    }
    for &id in transfers {
        let transfer = records.find(id).ok_or_else(EngineError::invalid)?;
        reversed.extend(transfer.recognition);
    }
    Ok(reversed)
}
impl AccountingAdapter {
    pub fn freeze(
        intent: &AccountingIntent,
        state: &DomainState,
    ) -> Result<AccountingBatchV1, EngineError> {
        bounded_size(intent)?;
        let index = state.accounting().ok_or_else(EngineError::invalid)?;
        if index.prefix.through != state.through()
            || index.prefix.native_head.semantics_version != 1
        {
            return Err(EngineError::invalid());
        }
        let mut operations = vec![];
        match intent {
            AccountingIntent::NoEffect(_) => {}
            AccountingIntent::MetadataDeclaration(v) => {
                if !index.calendar_declared {
                    operations.push(FrozenNativeOperationV1::Calendar(NativeCalendarV1 {
                        start: "0001-01-01".into(),
                        end: "9999-12-31".into(),
                    }));
                    operations.push(FrozenNativeOperationV1::Policy(NativePolicyV1 {
                        effective: "0001-01-01".into(),
                    }));
                }
                let mut units = index.units.clone();
                let mut accounts = index.accounts.clone();
                for unit in &v.units {
                    catalog::check_unit(unit, &units)?;
                    units.entry(unit.id).or_insert_with(|| {
                        operations.push(FrozenNativeOperationV1::Unit(unit.clone()));
                        unit.clone()
                    });
                }
                for account in &v.accounts {
                    let mapped = catalog::mapping(account)?;
                    if !units.contains_key(&account.unit_id) {
                        return Err(EngineError::invalid());
                    }
                    if let Some(old) = accounts.get(&account.account_id) {
                        if old != &mapped {
                            return Err(EngineError::version());
                        }
                    } else {
                        accounts.insert(account.account_id, mapped.clone());
                        operations.push(FrozenNativeOperationV1::Account(mapped));
                    }
                }
            }
            AccountingIntent::Recognitions(recognitions) => {
                Self::recognitions(recognitions, state, &mut operations)?;
            }
            AccountingIntent::Corrections(corrections) => {
                Self::corrections(corrections, state, &mut operations)?;
            }
        }
        let financial = operations
            .iter()
            .filter(|op| matches!(op, FrozenNativeOperationV1::Entry(_)))
            .count();
        let mut batch = AccountingBatchV1 {
            schema_version: 1,
            native_semantics: 1,
            result_expectations: AccountingExpectationsV1 {
                native_operation_count: CommitSeq(operations.len() as u64),
                financial_entry_count: CommitSeq(financial as u64),
            },
            operations,
            preconditions: index.prefix.clone(),
            decision_digest: Digest([0; 32]),
        };
        batch.decision_digest = Self::prebinding_digest(&batch)?;
        for op in &mut batch.operations {
            if let FrozenNativeOperationV1::Entry(e) = op {
                e.generated_document = batch.decision_digest;
            }
        }
        Self::validate_limits(&batch)?;
        Ok(batch)
    }
    fn recognitions(
        recognitions: &[RecognitionV1],
        state: &DomainState,
        operations: &mut Vec<FrozenNativeOperationV1>,
    ) -> Result<(), EngineError> {
        if recognitions.is_empty() || recognitions.len() > 20_000 {
            return Err(EngineError::invalid());
        }
        let index = state.accounting().ok_or_else(EngineError::invalid)?;
        let mut ids = BTreeSet::new();
        let mut postings: BTreeSet<_> = index
            .recognitions
            .values()
            .flatten()
            .flat_map(|entry| entry.postings.iter().map(|p| p.original.id))
            .collect();
        let mut legs = BTreeSet::new();
        let policies = date_policies(state);
        let mut lineages: BTreeSet<_> = state
            .records()
            .of::<RecognitionV1>()
            .map(|r| r.lineage)
            .collect();
        for r in recognitions {
            if !ids.insert(r.id)
                || state.records().contains_key(&r.id.into())
                || !lineages.insert(r.lineage)
                || r.postings.iter().any(|p| !postings.insert(p.id))
                || r.leg_ids.iter().any(|id| !legs.insert(*id))
            {
                return Err(EngineError::invalid());
            }
            operations.push(FrozenNativeOperationV1::Entry(Self::recognition(
                r, state, &policies,
            )?));
        }
        Ok(())
    }
    // Every original and replacement is checked against the SAME accepted
    // prefix. No intent can reverse a replacement from this batch.
    fn corrections(
        corrections: &[CorrectionV1],
        state: &DomainState,
        operations: &mut Vec<FrozenNativeOperationV1>,
    ) -> Result<(), EngineError> {
        if corrections.is_empty() || corrections.len() > 20_000 {
            return Err(EngineError::invalid());
        }
        let index = state.accounting().ok_or_else(EngineError::invalid)?;
        let mut originals = BTreeSet::new();
        let mut replacements = BTreeSet::new();
        let mut posting_ids: BTreeSet<_> = index
            .recognitions
            .values()
            .flatten()
            .flat_map(|entry| entry.postings.iter().map(|p| p.original.id))
            .collect();
        let mut leg_ids = BTreeSet::new();
        for correction in corrections {
            if !originals.insert(correction.active_recognition)
                || index.reversed.contains(&correction.active_recognition)
                || !index
                    .recognitions
                    .contains_key(&correction.active_recognition)
            {
                return Err(EngineError::invalid());
            }
            for replacement in &correction.replacement {
                if !replacements.insert(replacement.id)
                    || index.recognitions.contains_key(&replacement.id)
                    || state.records().contains_key(&replacement.id.into())
                    || replacement
                        .postings
                        .iter()
                        .any(|p| !posting_ids.insert(p.id))
                    || replacement.leg_ids.iter().any(|id| !leg_ids.insert(*id))
                {
                    return Err(EngineError::invalid());
                }
            }
        }
        let policies = date_policies(state);
        for c in corrections {
            let original = index
                .recognitions
                .get(&c.active_recognition)
                .ok_or_else(EngineError::invalid)?;
            let correction = digest(&canonical(c)?);
            for (position, old) in original.iter().enumerate() {
                let mut reversal = old.clone();
                reversal.key = format!(
                    "reverse/{}/{position}",
                    correction
                        .0
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
                );
                reversal.reverses = Some(old.key.clone());
                reversal.generated_document = Digest([0; 32]);
                for p in &mut reversal.postings {
                    p.original.amount = p.original.amount.checked_neg()?;
                    p.native_coefficient =
                        numbers::native_amount(&p.original.amount, &p.unit)?.to_string();
                }
                operations.push(FrozenNativeOperationV1::Entry(reversal));
            }
            for r in &c.replacement {
                operations.push(FrozenNativeOperationV1::Entry(Self::recognition(
                    r, state, &policies,
                )?));
            }
            if operations.len() > 20_000 {
                return Err(EngineError::invalid());
            }
        }
        Ok(())
    }
    fn recognition(
        r: &RecognitionV1,
        state: &DomainState,
        policies: &DatePolicies,
    ) -> Result<FrozenEntryV1, EngineError> {
        let index = state.accounting().ok_or_else(EngineError::invalid)?;
        if !index.calendar_declared || index.recognitions.contains_key(&r.id) {
            return Err(EngineError::invalid());
        }
        let mut policies = policies
            .get(&(r.date_policy.id, r.date_policy.version))
            .into_iter()
            .flatten()
            .copied();
        let cached = index
            .date_policies
            .get(&(r.date_policy.id, r.date_policy.version));
        let record = policies.next();
        if policies.next().is_some() || (cached.is_some() && record.is_some() && cached != record) {
            return Err(EngineError::invalid());
        }
        let policy = cached.or(record).ok_or_else(EngineError::invalid)?.clone();
        let (booking_date, value_date) = dates::mapping(&r.bookkeeping_date, &r.postings, &policy)?;
        let mut postings = vec![];
        for p in &r.postings {
            let mapping = index
                .accounts
                .get(&p.account_id)
                .ok_or_else(EngineError::invalid)?;
            let unit = index
                .units
                .get(&p.amount.unit_id)
                .ok_or_else(EngineError::invalid)?;
            if mapping.unit_id != unit.id {
                return Err(EngineError::invalid());
            }
            let mut original = p.clone();
            original.amount = original.amount.normalized()?;
            postings.push(FrozenPostingV1 {
                original,
                native_coefficient: numbers::native_amount(&p.amount, unit)?.to_string(),
                path: mapping.path.clone(),
                unit: unit.clone(),
            });
        }
        Ok(FrozenEntryV1 {
            recognition_id: r.id,
            key: format!("recognition/{}", r.id),
            booking_date,
            value_date,
            postings,
            date_policy: policy,
            generated_document: Digest([0; 32]),
            reverses: None,
        })
    }
    pub fn prebinding_digest(batch: &AccountingBatchV1) -> Result<Digest, EngineError> {
        let mut operations =
            serde_json::to_value(&batch.operations).map_err(|_| EngineError::invalid())?;
        for op in operations.as_array_mut().ok_or_else(EngineError::invalid)? {
            if op["kind"] == "Entry" {
                op["value"]
                    .as_object_mut()
                    .ok_or_else(EngineError::invalid)?
                    .remove("generated_document");
            }
        }
        Ok(digest(&canonical(
            &serde_json::json!({"domain":"currents/accounting-prebinding/v1","schema_version":batch.schema_version,"native_semantics":batch.native_semantics,"preconditions":batch.preconditions,"operations":operations}),
        )?))
    }
    pub fn instruction_bytes(batch: &AccountingBatchV1) -> Result<Vec<u8>, EngineError> {
        canonical(&batch.operations)
    }
    pub fn validate_limits(batch: &AccountingBatchV1) -> Result<(), EngineError> {
        if batch.schema_version != 1
            || batch.native_semantics != 1
            || batch.preconditions.native_head.semantics_version != 1
        {
            return Err(EngineError::version());
        }
        if batch.operations.len() > MAX_CLOSURE_OPERATIONS
            || Self::instruction_bytes(batch)?.len() > MAX_BYTES
            || Self::prebinding_digest(batch)? != batch.decision_digest
        {
            return Err(EngineError::invalid());
        }
        let financial = batch
            .operations
            .iter()
            .filter(|op| matches!(op, FrozenNativeOperationV1::Entry(_)))
            .count();
        if batch.result_expectations.native_operation_count.0 != batch.operations.len() as u64
            || batch.result_expectations.financial_entry_count.0 != financial as u64
            || (financial > 0 && financial != batch.operations.len())
        {
            return Err(EngineError::invalid());
        }
        let mut keys = BTreeSet::new();
        let mut units = BTreeMap::new();
        let mut accounts = BTreeSet::new();
        for op in &batch.operations {
            match op {
                FrozenNativeOperationV1::Calendar(v) => {
                    if v.start != "0001-01-01" || v.end != "9999-12-31" {
                        return Err(EngineError::invalid());
                    }
                }
                FrozenNativeOperationV1::Policy(v) => {
                    if v.effective != "0001-01-01" {
                        return Err(EngineError::invalid());
                    }
                }
                FrozenNativeOperationV1::Unit(v) => {
                    catalog::check_unit(v, &units)?;
                    if units.insert(v.id, v.clone()).is_some() {
                        return Err(EngineError::invalid());
                    }
                }
                FrozenNativeOperationV1::Account(v) => {
                    if v.path != format!("Currents:A{}", v.account_id.uuid().simple())
                        || !accounts.insert(v.account_id)
                    {
                        return Err(EngineError::invalid());
                    }
                }
                FrozenNativeOperationV1::Entry(e) => {
                    if e.generated_document != batch.decision_digest
                        || e.postings.len() < 2
                        || e.postings.len() > MAX_POSTINGS
                        || !keys.insert(&e.key)
                    {
                        return Err(EngineError::invalid());
                    }
                    let mut totals: BTreeMap<UnitId, Vec<i128>> = BTreeMap::new();
                    let mut posting_ids = BTreeSet::new();
                    for p in &e.postings {
                        catalog::check_unit(&p.unit, &units)?;
                        units.insert(p.unit.id, p.unit.clone());
                        if p.path != format!("Currents:A{}", p.original.account_id.uuid().simple())
                            || !posting_ids.insert(p.original.id)
                        {
                            return Err(EngineError::invalid());
                        }
                        let n = numbers::native_amount(&p.original.amount, &p.unit)?;
                        if n == 0 || p.native_coefficient != n.to_string() {
                            return Err(EngineError::precision());
                        }
                        totals.entry(p.unit.id).or_default().push(n);
                    }
                    for values in totals.values() {
                        if numbers::checked_sum(values)? != 0 {
                            return Err(EngineError::invalid());
                        }
                    }
                    let postings: Vec<PostingV1> =
                        e.postings.iter().map(|p| p.original.clone()).collect();
                    let booking = TemporalValue::Date {
                        civil: dates::parse(&e.booking_date)?,
                        original_text: String::new(),
                    };
                    let mapped = dates::mapping(&booking, &postings, &e.date_policy)?;
                    if mapped != (e.booking_date.clone(), e.value_date.clone()) {
                        return Err(EngineError::invalid());
                    }
                    templates::entry(e)?;
                }
            }
        }
        Ok(())
    }
    pub fn prepare_operations(
        batch: &AccountingBatchV1,
    ) -> Result<Vec<PreparedNativeOperation>, EngineError> {
        Self::validate_limits(batch)?;
        batch.operations.iter().map(templates::prepare).collect()
    }
    pub fn manifest(
        id: ManifestId,
        batch: &AccountingBatchV1,
    ) -> Result<FrozenAccountingManifestV1, EngineError> {
        Self::validate_limits(batch)?;
        let bytes = Self::instruction_bytes(batch)?;
        Ok(FrozenAccountingManifestV1 {
            id,
            schema_version: 1,
            native_semantics: 1,
            instructions: ContentReferenceV1 {
                digest: digest(&bytes),
                byte_count: CommitSeq(bytes.len() as u64),
                media_type: MEDIA.into(),
            },
            preconditions: batch.preconditions.clone(),
            decision_digest: batch.decision_digest,
            result_expectations: batch.result_expectations.clone(),
        })
    }
    pub fn from_manifest(
        manifest: &FrozenAccountingManifestV1,
        bytes: &[u8],
    ) -> Result<AccountingBatchV1, EngineError> {
        if bytes.len() > MAX_BYTES
            || manifest.instructions.byte_count.0 != bytes.len() as u64
            || manifest.instructions.digest != digest(bytes)
            || manifest.instructions.media_type != MEDIA
        {
            return Err(EngineError::invalid());
        }
        let operations = serde_json::from_slice(bytes).map_err(|_| EngineError::invalid())?;
        let batch = AccountingBatchV1 {
            schema_version: manifest.schema_version,
            native_semantics: manifest.native_semantics,
            operations,
            preconditions: manifest.preconditions.clone(),
            decision_digest: manifest.decision_digest,
            result_expectations: manifest.result_expectations.clone(),
        };
        if Self::instruction_bytes(&batch)? != bytes {
            return Err(EngineError::invalid());
        }
        Self::validate_limits(&batch)?;
        Ok(batch)
    }
    /// Check authoritative domain facts against the original frozen operations.
    /// `records` holds the disposal bases and lot transfers a correction in
    /// `commit` lists. No current policy selection or new freezing occurs
    /// during verification.
    pub fn verify_correspondence(
        commit: &DomainCommitV1,
        batch: &AccountingBatchV1,
        index: &AccountingIndexV1,
        records: &Records,
    ) -> Result<(), EngineError> {
        // A correction commit starts with its one revision and ends with its
        // manifest. A stable-leg correction holds only its replacement between
        // them; a leg correction also holds the new adoption's records and
        // organization successors, and a trade correction the new trade's.
        let corrected = match commit.records.as_slice() {
            [
                AuthoritativeRecordV1::RecognitionCorrectionRevision(revision),
                body @ ..,
                AuthoritativeRecordV1::FrozenAccountingManifest(_),
            ] if (matches!(
                revision.remap_disposition,
                RecognitionCorrectionRemapV1::ReplacedLegs(_)
                    | RecognitionCorrectionRemapV1::ReplacedTrade { .. }
            ) || body.len() == 1)
                && !body.iter().any(|r| {
                    matches!(r, AuthoritativeRecordV1::RecognitionCorrectionRevision(_))
                }) =>
            {
                let replacement = body.iter().find_map(|record| match record {
                    AuthoritativeRecordV1::Recognition(r)
                        if r.id == revision.replacement_recognition =>
                    {
                        Some(r)
                    }
                    _ => None,
                });
                replacement.map(|replacement| (revision, replacement))
            }
            _ => None,
        };
        if let Some((revision, replacement)) = corrected {
            // A trade correction then reverses each allocation it lists that
            // has a recognition, in order.
            let allocations = match &revision.remap_disposition {
                RecognitionCorrectionRemapV1::ReplacedTrade {
                    retired_disposal_bases,
                    retired_lot_transfers,
                    ..
                } => reversed_allocations(records, retired_disposal_bases, retired_lot_transfers)?,
                _ => vec![],
            };
            let [
                FrozenNativeOperationV1::Entry(reversal),
                FrozenNativeOperationV1::Entry(emitted),
                rest @ ..,
            ] = batch.operations.as_slice()
            else {
                return Err(EngineError::invalid());
            };
            if rest.len() != allocations.len()
                || rest.iter().zip(&allocations).any(|(op, id)| {
                    !matches!(op, FrozenNativeOperationV1::Entry(e)
                        if e.recognition_id == *id && e.reverses.is_some())
                })
            {
                return Err(EngineError::invalid());
            }
            // advance_index has independently checked the exact original
            // entry key, full inverse postings, and both frozen dates.
            if reversal.recognition_id != revision.prior_recognition
                || reversal.reverses.is_none()
                || emitted.reverses.is_some()
                || emitted.recognition_id != revision.replacement_recognition
                || replacement.id != emitted.recognition_id
            {
                return Err(EngineError::invalid());
            }
        } else if commit
            .records
            .iter()
            .any(|r| matches!(r, AuthoritativeRecordV1::RecognitionCorrectionRevision(_)))
        {
            return Err(EngineError::invalid());
        }
        // A split correction reverses exactly the recognitions it lists,
        // then the recognition of each allocation it lists that has one, in
        // order.
        let mut splits = commit.records.iter().filter_map(|r| match r {
            AuthoritativeRecordV1::SplitCorrection(c) => Some(c),
            _ => None,
        });
        if let Some(correction) = splits.next() {
            let allocations = reversed_allocations(
                records,
                &correction.retired_disposal_bases,
                &correction.retired_lot_transfers,
            )?;
            let expected = correction.retired_recognitions.iter().chain(&allocations);
            let actual = batch.operations.iter().filter_map(|op| match op {
                FrozenNativeOperationV1::Entry(e) if e.reverses.is_some() => {
                    Some(&e.recognition_id)
                }
                _ => None,
            });
            if splits.next().is_some() || !actual.eq(expected) {
                return Err(EngineError::invalid());
            }
        }
        // A successor segment reverses its prior opening first, then emits its
        // new opening and each backfill in plan order. Each transfer
        // recognition in its closure is then reversed once and issued again.
        // The allocations that end its closure are then reversed only.
        let mut successors = commit.records.iter().filter_map(|r| match r {
            AuthoritativeRecordV1::AccountingSegment(s) if s.prior_segment.is_some() => Some(s),
            _ => None,
        });
        let successor = successors.next();
        if let Some(segment) = successor {
            let Some((retired, closure)) = segment.replacement_closure.split_first() else {
                return Err(EngineError::invalid());
            };
            let reemitted: Vec<_> = commit
                .records
                .iter()
                .filter_map(|r| match r {
                    AuthoritativeRecordV1::SegmentReemission(link) => {
                        Some((link.original, link.replacement))
                    }
                    _ => None,
                })
                .collect();
            let Some((reissued, reversed)) = closure.split_at_checked(reemitted.len()) else {
                return Err(EngineError::invalid());
            };
            if !reemitted.iter().map(|(original, _)| original).eq(reissued) {
                return Err(EngineError::invalid());
            }
            let expected = std::iter::once((*retired, true))
                .chain(std::iter::once((segment.opening, false)))
                .chain(segment.included_activity.iter().map(|id| (*id, false)))
                .chain(
                    reemitted
                        .iter()
                        .flat_map(|(original, again)| [(*original, true), (*again, false)]),
                )
                .chain(reversed.iter().map(|id| (*id, true)))
                .map(Some);
            let actual = batch.operations.iter().map(|op| match op {
                FrozenNativeOperationV1::Entry(e) => Some((e.recognition_id, e.reverses.is_some())),
                _ => None,
            });
            if successors.next().is_some() || !actual.eq(expected) {
                return Err(EngineError::invalid());
            }
        } else if commit
            .records
            .iter()
            .any(|r| matches!(r, AuthoritativeRecordV1::SegmentReemission(_)))
        {
            return Err(EngineError::invalid());
        }
        let associations: Vec<_> = commit
            .records
            .iter()
            .filter_map(|r| match r {
                AuthoritativeRecordV1::AssociationRevision(v) => Some(v),
                _ => None,
            })
            .collect();
        if !associations.is_empty() {
            let mut expected = BTreeSet::new();
            for id in associations.iter().flat_map(|v| &v.retired_recognitions) {
                if !expected.insert(*id) {
                    return Err(EngineError::invalid());
                }
            }
            // A segment replacement also reverses the opening it retires.
            expected.extend(successor.iter().flat_map(|s| &s.replacement_closure));
            let mut actual = BTreeSet::new();
            for entry in batch.operations.iter().filter_map(|op| match op {
                FrozenNativeOperationV1::Entry(e) if e.reverses.is_some() => Some(e),
                _ => None,
            }) {
                if !actual.insert(entry.recognition_id) {
                    return Err(EngineError::invalid());
                }
            }
            if actual != expected {
                return Err(EngineError::invalid());
            }
        }
        let entries: Vec<_> = batch
            .operations
            .iter()
            .filter_map(|op| match op {
                FrozenNativeOperationV1::Entry(e) if e.reverses.is_none() => Some(e),
                _ => None,
            })
            .collect();
        let recognitions: Vec<_> = commit
            .records
            .iter()
            .filter_map(|record| match record {
                AuthoritativeRecordV1::Recognition(r) => Some(r),
                _ => None,
            })
            .collect();
        if entries.len() != recognitions.len() {
            return Err(EngineError::invalid());
        }
        for (r, e) in recognitions.into_iter().zip(entries) {
            if r.id != e.recognition_id
                || r.date_policy.id != e.date_policy.id
                || r.date_policy.version != e.date_policy.version
                || dates::mapping(&r.bookkeeping_date, &r.postings, &e.date_policy)?
                    != (e.booking_date.clone(), e.value_date.clone())
                || r.postings.len() != e.postings.len()
            {
                return Err(EngineError::invalid());
            }
            for (domain, frozen) in r.postings.iter().zip(&e.postings) {
                let mut original = domain.clone();
                original.amount = original.amount.normalized()?;
                if original != frozen.original {
                    return Err(EngineError::invalid());
                }
            }
        }
        for record in &commit.records {
            match record {
                AuthoritativeRecordV1::UnitCatalog(catalog) => {
                    for unit in &catalog.units {
                        if index.units.get(&unit.id) != Some(unit) {
                            return Err(EngineError::invalid());
                        }
                    }
                }
                AuthoritativeRecordV1::AccountComponent(account)
                    if index.accounts.get(&account.account_id)
                        != Some(&catalog::mapping(account)?) =>
                {
                    return Err(EngineError::invalid());
                }
                _ => {}
            }
        }
        Ok(())
    }
    pub fn advance_index(
        state: &mut DomainState,
        commit: &DomainCommitV1,
        bytes: &[u8],
    ) -> Result<(), EngineError> {
        let through = state.through();
        state.advance_accounting(|index, records| {
            let index = index.ok_or_else(EngineError::invalid)?;
            // A date policy the index lacks may still be a record of the
            // prior prefix.
            let declared = |wanted: &DateConversionPolicyV1| {
                records
                    .of::<DateConversionPolicyV1>()
                    .find(|p| p.id == wanted.id && p.version == wanted.version)
                    .cloned()
            };
            Self::advance_in_place(index, through, commit, bytes, declared, |_| Ok(()))
        })
    }
    /// Move `index`, which ends at `prior_through`, over `commit` in place,
    /// with the checks of `advance_index`, then run `check` on the moved
    /// index. `declared` gives the prior prefix's record with the ID and
    /// version of a date policy the index lacks. On error the index is
    /// unchanged.
    pub fn advance_in_place(
        index: &mut AccountingIndexV1,
        prior_through: CommitSeq,
        commit: &DomainCommitV1,
        bytes: &[u8],
        declared: impl Fn(&DateConversionPolicyV1) -> Option<DateConversionPolicyV1>,
        check: impl FnOnce(&AccountingIndexV1) -> Result<(), EngineError>,
    ) -> Result<(), EngineError> {
        let prefix = index.prefix.clone();
        let mut undo = IndexUndo::default();
        let result = Self::advance_steps(index, prior_through, commit, bytes, declared, &mut undo)
            .and_then(|()| check(index));
        if result.is_err() {
            undo.revert(index, prefix);
        }
        result
    }
    fn advance_steps(
        index: &mut AccountingIndexV1,
        prior_through: CommitSeq,
        commit: &DomainCommitV1,
        bytes: &[u8],
        declared: impl Fn(&DateConversionPolicyV1) -> Option<DateConversionPolicyV1>,
        undo: &mut IndexUndo,
    ) -> Result<(), EngineError> {
        if prior_through != index.prefix.through
            || commit.seq.0
                != prior_through
                    .0
                    .checked_add(1)
                    .ok_or_else(EngineError::invalid)?
            || commit.previous_digest != index.prefix.domain_digest
            || commit.native_head_after.semantics_version != 1
        {
            return Err(EngineError::invalid());
        }
        let mut preimage = commit.clone();
        preimage.digest = Digest([0; 32]);
        if digest(&canonical(&preimage)?) != commit.digest {
            return Err(EngineError::invalid());
        }
        let mut manifests = commit.records.iter().filter_map(|v| {
            if let AuthoritativeRecordV1::FrozenAccountingManifest(m) = v {
                Some(m)
            } else {
                None
            }
        });
        let m = manifests.next().ok_or_else(EngineError::invalid)?;
        if manifests.next().is_some() || m.preconditions != index.prefix {
            return Err(EngineError::invalid());
        }
        let batch = Self::from_manifest(m, bytes)?;
        if batch.operations.is_empty() && commit.native_head_after != index.prefix.native_head {
            return Err(EngineError::invalid());
        }
        for op in batch.operations {
            match op {
                FrozenNativeOperationV1::Calendar(_) => {
                    if index.calendar_declared {
                        return Err(EngineError::invalid());
                    }
                    index.calendar_declared = true;
                    undo.calendar = true;
                }
                FrozenNativeOperationV1::Policy(_) => {}
                FrozenNativeOperationV1::Unit(v) => {
                    catalog::check_unit(&v, &index.units)?;
                    let id = v.id;
                    if index.units.insert(id, v).is_none() {
                        undo.units.push(id);
                    }
                }
                FrozenNativeOperationV1::Account(v) => {
                    if !index.units.contains_key(&v.unit_id)
                        || index
                            .accounts
                            .get(&v.account_id)
                            .is_some_and(|old| old != &v)
                    {
                        return Err(EngineError::invalid());
                    }
                    let id = v.account_id;
                    if index.accounts.insert(id, v).is_none() {
                        undo.accounts.push(id);
                    }
                }
                FrozenNativeOperationV1::Entry(e) => {
                    let known = match index
                        .date_policies
                        .get(&(e.date_policy.id, e.date_policy.version))
                    {
                        Some(p) => p == &e.date_policy,
                        None => declared(&e.date_policy).as_ref() == Some(&e.date_policy),
                    };
                    if !known {
                        return Err(EngineError::invalid());
                    }
                    for p in &e.postings {
                        if index.units.get(&p.unit.id) != Some(&p.unit)
                            || index
                                .accounts
                                .get(&p.original.account_id)
                                .is_none_or(|a| a.path != p.path || a.unit_id != p.unit.id)
                        {
                            return Err(EngineError::invalid());
                        }
                    }
                    if let Some(key) = &e.reverses {
                        let originals = index
                            .recognitions
                            .get(&e.recognition_id)
                            .ok_or_else(EngineError::invalid)?;
                        let old = originals
                            .iter()
                            .find(|old| &old.key == key)
                            .ok_or_else(EngineError::invalid)?;
                        if e.booking_date != old.booking_date
                            || e.value_date != old.value_date
                            || e.date_policy != old.date_policy
                            || e.postings.len() != old.postings.len()
                        {
                            return Err(EngineError::invalid());
                        }
                        for (p, old) in e.postings.iter().zip(&old.postings) {
                            let mut expected = old.clone();
                            expected.original.amount = expected.original.amount.checked_neg()?;
                            expected.native_coefficient =
                                numbers::native_amount(&expected.original.amount, &expected.unit)?
                                    .to_string();
                            if p != &expected {
                                return Err(EngineError::invalid());
                            }
                        }
                        if !index.reversed.insert(e.recognition_id) {
                            return Err(EngineError::invalid());
                        }
                        undo.reversed.push(e.recognition_id);
                    } else {
                        let id = e.recognition_id;
                        if !index.recognitions.record(e) {
                            return Err(EngineError::invalid());
                        }
                        undo.recognitions.push(id);
                    }
                }
            }
        }
        for record in &commit.records {
            match record {
                AuthoritativeRecordV1::DateConversionPolicy(p) => {
                    if p.version == 0
                        || index
                            .date_policies
                            .get(&(p.id, p.version))
                            .is_some_and(|old| old != p)
                    {
                        return Err(EngineError::invalid());
                    }
                    if index
                        .date_policies
                        .insert((p.id, p.version), p.clone())
                        .is_none()
                    {
                        undo.date_policies.push((p.id, p.version));
                    }
                }
                // A replacement keeps the lineage of the recognition it
                // corrects, so a lineage may already be held.
                AuthoritativeRecordV1::Recognition(r) if index.lineages.insert(r.lineage) => {
                    undo.lineages.push(r.lineage);
                }
                _ => {}
            }
        }
        index.prefix = AccountingPrefixV1 {
            through: commit.seq,
            domain_digest: commit.digest,
            native_head: commit.native_head_after.clone(),
        };
        Ok(())
    }
}

/// The keys one in-place advance added, so a failed advance can remove them.
/// Every other change replaces a value with an equal one.
#[derive(Default)]
struct IndexUndo {
    calendar: bool,
    units: Vec<UnitId>,
    accounts: Vec<AccountId>,
    recognitions: Vec<RecognitionId>,
    reversed: Vec<RecognitionId>,
    lineages: Vec<LineageId>,
    date_policies: Vec<(DatePolicyId, u32)>,
}
impl IndexUndo {
    fn revert(self, index: &mut AccountingIndexV1, prefix: AccountingPrefixV1) {
        if self.calendar {
            index.calendar_declared = false;
        }
        for id in self.units {
            index.units.remove(&id);
        }
        for id in self.accounts {
            index.accounts.remove(&id);
        }
        for id in self.recognitions {
            index.recognitions.remove(&id);
        }
        for id in self.reversed {
            index.reversed.remove(&id);
        }
        for lineage in self.lineages {
            index.lineages.remove(&lineage);
        }
        for key in self.date_policies {
            index.date_policies.remove(&key);
        }
        index.prefix = prefix;
    }
}
