//! Records that depend on a segment replacement or a correction. A claim in
//! the changed scope is invalidated in the same commit, organization on a
//! retired leg needs the owner's decision, and the other dependent families
//! still refuse the change.
use currents_types::*;
use std::collections::{BTreeMap, BTreeSet};

/// The current version of an organization record, or an owner assignment
/// that holds a value, on a leg the change retires.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrganizationQuestionV1 {
    pub record: RecordId,
    pub leg: LegId,
}

/// Each current organization record and each current owner assignment that
/// holds a value on one of `legs`, with that leg, in record order. A version
/// that a later one supersedes, and a version that clears the value, ask
/// nothing.
pub(crate) fn organization_on(
    state: &DomainState,
    legs: &BTreeSet<LegId>,
) -> Vec<OrganizationQuestionV1> {
    let records = state.records();
    let organizations = records.entries::<OrganizationRecordV1>();
    let assignments = records.entries::<OrganizationAssignmentV1>();
    let superseded: BTreeSet<RecordId> = organizations
        .clone()
        .filter_map(|(_, o)| o.supersedes.map(RecordId::from))
        .chain(
            assignments
                .clone()
                .filter_map(|(_, a)| a.supersedes.map(RecordId::from)),
        )
        .collect();
    // Questions follow the records' ID order across both kinds.
    let targeted: BTreeMap<RecordId, (RecordId, &[LegId])> = organizations
        .map(|(key, o)| (key, (o.id.into(), o.targets.as_slice())))
        .chain(
            assignments
                .filter(|(_, a)| a.source.is_owner() && a.value.is_some())
                .map(|(key, a)| (key, (a.id.into(), a.legs.as_slice()))),
        )
        .collect();
    let mut questions = Vec::new();
    for (id, targets) in targeted.into_values() {
        if superseded.contains(&id) {
            continue;
        }
        questions.extend(
            legs.iter()
                .filter(|leg| targets.contains(leg))
                .map(|&leg| OrganizationQuestionV1 { record: id, leg }),
        );
    }
    questions
}

/// The refusal of a change while `questions` remain: it names each record and
/// its leg, in order.
pub(crate) fn organized(questions: &[OrganizationQuestionV1]) -> EngineError {
    EngineError {
        affected_scope: questions
            .iter()
            .flat_map(|q| [q.record, RecordId::from(q.leg)])
            .collect(),
        ..EngineError::refused("remapping")
    }
}

/// The legs no live recognition holds any more: each leg of a reversed
/// recognition that no unreversed recognition names.
pub(crate) fn retired_legs(state: &DomainState) -> BTreeSet<LegId> {
    let Some(index) = state.accounting() else {
        return BTreeSet::new();
    };
    let (mut reversed, mut live) = (BTreeSet::new(), BTreeSet::new());
    for r in state.records().of::<RecognitionV1>() {
        let legs = if index.reversed.contains(&r.id) {
            &mut reversed
        } else {
            &mut live
        };
        legs.extend(r.leg_ids.iter().copied());
    }
    reversed.difference(&live).copied().collect()
}

/// A posting date: a civil day, or another temporal value kept whole.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Day {
    Civil(Date),
    Other(String),
}
fn day(field: &'static str, value: &TemporalValue) -> Result<Day, EngineError> {
    match value {
        TemporalValue::Date { civil, .. } => Ok(Day::Civil(*civil)),
        other => Ok(Day::Other(
            serde_json::to_string(other).map_err(|_| EngineError::refused(field))?,
        )),
    }
}

/// The net posting change of one plan, and the identities it retires.
pub(crate) struct Change {
    /// Net amount by account, unit, effective date and posting date.
    net: BTreeMap<(AccountId, UnitId, Day, Day), Amount>,
    /// Every account a reversed or added posting touches.
    accounts: BTreeSet<AccountId>,
    /// Every retired identity: records, legs and postings.
    retired: BTreeSet<uuid::Uuid>,
    retired_legs: BTreeSet<LegId>,
}
impl Change {
    /// Each correction reverses its active recognition and adds its
    /// replacements. The reversed recognitions and their postings retire,
    /// with `legs` and `records`.
    pub(crate) fn new(
        state: &DomainState,
        corrections: &[CorrectionV1],
        legs: impl IntoIterator<Item = LegId>,
        records: impl IntoIterator<Item = RecordId>,
    ) -> Result<Self, EngineError> {
        let mut change = Self {
            net: BTreeMap::new(),
            accounts: BTreeSet::new(),
            retired: records.into_iter().map(RecordId::uuid).collect(),
            retired_legs: legs.into_iter().collect(),
        };
        change
            .retired
            .extend(change.retired_legs.iter().map(|leg| leg.uuid()));
        for correction in corrections {
            let key = RecordId::from(correction.active_recognition);
            let Some(AuthoritativeRecordV1::Recognition(original)) = state.records().get(&key)
            else {
                return Err(EngineError::refused("active_recognition")
                    .naming(correction.active_recognition));
            };
            change.retired.insert(key.uuid());
            for posting in &original.postings {
                change.retired.insert(posting.id.uuid());
                change.add(posting, posting.amount.checked_neg()?)?;
            }
            for posting in correction.replacement.iter().flat_map(|r| &r.postings) {
                change.add(posting, posting.amount)?;
            }
        }
        Ok(change)
    }
    fn add(&mut self, posting: &PostingV1, amount: Amount) -> Result<(), EngineError> {
        self.accounts.insert(posting.account_id);
        let key = (
            posting.account_id,
            amount.unit_id,
            day("effective", &posting.effective)?,
            day("posting", &posting.posting)?,
        );
        let total = match self.net.get(&key) {
            Some(total) => total.checked_add(&amount)?,
            None => amount,
        };
        self.net.insert(key, total);
        Ok(())
    }
    /// Every account whose net change is nonzero on some date, in ID order.
    pub(crate) fn changed_accounts(&self) -> Vec<AccountId> {
        let changed: BTreeSet<_> = self
            .net
            .iter()
            .filter(|(_, amount)| amount.coefficient != 0)
            .map(|((account, ..), _)| *account)
            .collect();
        changed.into_iter().collect()
    }
    /// The claim's account and date predicate sees a nonzero net change.
    fn in_scope(&self, claim: &ReconciliationClaimV1) -> Result<bool, EngineError> {
        let within = |day: &Day| match day {
            Day::Civil(day) => {
                claim.cutoffs.start.is_none_or(|start| start <= *day)
                    && claim.cutoffs.end.is_none_or(|end| *day <= end)
            }
            // An instant is never proven outside the range.
            Day::Other(_) => true,
        };
        let mut totals = BTreeMap::<_, Amount>::new();
        for ((account, unit, effective, posting), amount) in &self.net {
            let day = match claim.cutoffs.basis {
                DateBasis::Effective => effective,
                DateBasis::Posting => posting,
            };
            if !claim.scope.contains(account) || !within(day) {
                continue;
            }
            let key = (*account, *unit, day.clone());
            let total = match totals.get(&key) {
                Some(total) => total.checked_add(amount)?,
                None => *amount,
            };
            totals.insert(key, total);
        }
        Ok(totals.values().any(|total| total.coefficient != 0))
    }
    /// The claim's explicit dependencies name a retired identity.
    fn named(&self, claim: &ReconciliationClaimV1) -> bool {
        claim
            .evidence_dependencies
            .iter()
            .chain(&claim.accounting_dependencies)
            .chain(&claim.exclusions)
            .map(|id| id.uuid())
            .chain(claim.decision_dependencies.iter().map(|id| id.uuid()))
            .chain(
                claim
                    .matched_allocations
                    .iter()
                    .flat_map(|a| [a.observation.uuid(), a.facet.uuid()]),
            )
            .any(|id| self.retired.contains(&id))
    }
}

pub(crate) struct Dependents {
    /// The claims the change invalidates, in record order.
    pub(crate) claims: Vec<RecordId>,
    /// Each current organization record and owner value on a leg the change
    /// retires, with that leg. The change needs the owner's decision while
    /// any remain.
    pub(crate) questions: Vec<OrganizationQuestionV1>,
}

/// Assess every dependent record against one change. Review records,
/// forecast runs and occurrence matches that name an affected account or a retired identity refuse the change, until their
/// owners define correction rules. So does an organization record on a
/// retired identity other than a leg, and a live disposal basis or lot
/// transfer on any retired identity. A disposal basis whose recognition is
/// reversed, or a lot transfer that is invalidated, is no longer current,
/// nor is one the change reverses.
pub(crate) fn assess(state: &DomainState, change: &Change) -> Result<Dependents, EngineError> {
    let reversed = state.accounting().map(|index| &index.reversed);
    let names: BTreeSet<String> = change
        .accounts
        .iter()
        .map(|a| a.uuid())
        .chain(change.retired.iter().copied())
        .map(|id| id.to_string())
        .collect();
    let retired: BTreeSet<String> = change.retired.iter().map(|id| id.to_string()).collect();
    let legs: BTreeSet<uuid::Uuid> = change.retired_legs.iter().map(|leg| leg.uuid()).collect();
    let others: BTreeSet<String> = change
        .retired
        .iter()
        .filter(|id| !legs.contains(id))
        .map(|id| id.to_string())
        .collect();
    let mut claims = Vec::new();
    // The kinds that can name a changed record, in their records' ID order,
    // so the first refusal is the one a scan of every record meets.
    let records = state.records();
    let keys: BTreeSet<RecordId> = records
        .entries::<ReviewRecordV1>()
        .map(|(key, _)| key)
        .chain(records.entries::<ForecastRunV1>().map(|(key, _)| key))
        .chain(
            records
                .entries::<OrganizationRecordV1>()
                .map(|(key, _)| key),
        )
        .chain(records.entries::<DisposalBasisV1>().map(|(key, _)| key))
        .chain(records.entries::<LotTransferV1>().map(|(key, _)| key))
        .chain(
            records
                .entries::<ReconciliationClaimV1>()
                .map(|(key, _)| key),
        )
        .collect();
    for (key, record) in keys.iter().filter_map(|key| Some((key, records.get(key)?))) {
        match record {
            AuthoritativeRecordV1::Review(_) | AuthoritativeRecordV1::ForecastRun(_) => {
                if names_any(&serialized(record)?, &names) {
                    return Err(EngineError::version());
                }
            }
            AuthoritativeRecordV1::Organization(_) => {
                if names_any(&serialized(record)?, &others) {
                    return Err(EngineError::version());
                }
            }
            AuthoritativeRecordV1::DisposalBasis(basis) => {
                let current = reversed.is_none_or(|r| !r.contains(&basis.recognition))
                    && !change.retired.contains(&basis.recognition.uuid());
                if current && names_any(&serialized(record)?, &retired) {
                    return Err(EngineError::version());
                }
            }
            AuthoritativeRecordV1::LotTransfer(moved) => {
                let current = !state.invalidated().contains(&moved.id.into())
                    && !change.retired.contains(&moved.id.uuid());
                if current && names_any(&serialized(record)?, &retired) {
                    return Err(EngineError::version());
                }
            }
            AuthoritativeRecordV1::ReconciliationClaim(claim) => {
                if *key != RecordId::from(claim.id) {
                    return Err(EngineError::refused("id").naming(claim.id));
                }
                if !state.claim_invalidated(claim.id)
                    && (change.named(claim) || change.in_scope(claim)?)
                {
                    claims.push(claim.id.into());
                }
            }
            _ => {}
        }
    }
    Ok(Dependents {
        claims,
        questions: organization_on(state, &change.retired_legs),
    })
}

fn serialized(record: &AuthoritativeRecordV1) -> Result<serde_json::Value, EngineError> {
    serde_json::to_value(record).map_err(|_| EngineError::refused("id"))
}
fn names_any(value: &serde_json::Value, ids: &BTreeSet<String>) -> bool {
    match value {
        serde_json::Value::String(text) => ids.contains(text),
        serde_json::Value::Array(items) => items.iter().any(|v| names_any(v, ids)),
        serde_json::Value::Object(fields) => fields.values().any(|v| names_any(v, ids)),
        _ => false,
    }
}
