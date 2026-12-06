//! Records that depend on a segment replacement or a correction. A claim in
//! the changed scope and a match of a retired leg are invalidated in the same
//! commit, organization on a retired leg needs the owner's decision, and the
//! other dependent families still refuse the change.
use currents_types::{
    amount::Amount,
    errors::EngineError,
    ids::{AccountId, LegId, RecordId, UnitId},
    investments::{DisposalBasisV1, LotTransferV1},
    ledger::{CorrectionV1, PostingV1},
    organization::{OrganizationAssignmentV1, OrganizationRecordV1},
    planning::{ForecastRunV1, OccurrenceMatchV1},
    reconciliation::ReconciliationClaimV1,
    records::{AuthoritativeRecordV1, ReviewRecordV1},
    state::{DomainState, Kind},
    time::{Date, DateBasis, OffsetDateTime, ReadBasis, TemporalPrecision, TemporalValue},
    walk::{Walk, Walker},
};
use std::collections::{BTreeMap, BTreeSet};

/// The current version of an organization record, or an owner assignment
/// that holds a value, on a leg the change retires.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrganizationQuestionV1 {
    pub record: RecordId,
    pub leg: LegId,
}

/// Each current organization record and each current owner assignment that
/// holds a value on one of `legs`, with that leg, in record order. A
/// revision that a later one follows, and one that clears the value, ask
/// nothing.
pub(crate) fn organization_on(
    state: &DomainState,
    legs: &BTreeSet<LegId>,
) -> Vec<OrganizationQuestionV1> {
    let organized = || {
        state.records().of_kinds(&[
            Kind::of::<OrganizationRecordV1>(),
            Kind::of::<OrganizationAssignmentV1>(),
        ])
    };
    let superseded: BTreeSet<RecordId> = organized()
        .filter_map(|(_, record)| match record {
            AuthoritativeRecordV1::Organization(o) => o.revision.prior.map(RecordId::from),
            AuthoritativeRecordV1::OrganizationAssignment(a) => {
                a.revision.prior.map(RecordId::from)
            }
            _ => None,
        })
        .collect();
    let mut questions = Vec::new();
    for (_, record) in organized() {
        let (id, targets): (RecordId, &[LegId]) = match record {
            AuthoritativeRecordV1::Organization(o) => (o.id.into(), o.kind.targets()),
            AuthoritativeRecordV1::OrganizationAssignment(a)
                if a.source.is_owner() && a.change.value().is_some() =>
            {
                (a.id.into(), &a.legs)
            }
            _ => continue,
        };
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

/// The refusal of `field` while `questions` remain: it names each record and
/// its leg, in order.
pub(crate) fn organized(questions: &[OrganizationQuestionV1], field: &'static str) -> EngineError {
    EngineError {
        affected_scope: questions
            .iter()
            .flat_map(|q| [q.record, RecordId::from(q.leg)])
            .collect(),
        ..EngineError::refused(field)
    }
}

/// Whether no live recognition holds `leg` any more: a reversed recognition
/// lists it and no unreversed one does.
pub(crate) fn retired(state: &DomainState, leg: LegId) -> bool {
    let Some(index) = state.accounting() else {
        return false;
    };
    let mut listing = state.records().listing(leg).peekable();
    listing.peek().is_some() && listing.all(|r| index.reversed.contains(&r.id))
}

/// A posting date: a civil day, or another temporal value kept whole.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Day {
    Civil(Date),
    Other(Moment),
}
/// A temporal value that is not a civil date, ordered by its fields in
/// declaration order.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Moment {
    Instant {
        utc: OffsetDateTime,
        original_offset: Option<String>,
        original_zone: Option<String>,
        precision: TemporalPrecision,
        original_text: String,
    },
    Unknown {
        original_text: String,
    },
}
fn day(value: &TemporalValue) -> Day {
    match value {
        TemporalValue::Date { civil, .. } => Day::Civil(*civil),
        TemporalValue::Instant {
            utc,
            original_offset,
            original_zone,
            precision,
            original_text,
        } => Day::Other(Moment::Instant {
            utc: *utc,
            original_offset: original_offset.clone(),
            original_zone: original_zone.clone(),
            precision: *precision,
            original_text: original_text.clone(),
        }),
        TemporalValue::Unknown { original_text } => Day::Other(Moment::Unknown {
            original_text: original_text.clone(),
        }),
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
            let Some(original) = state.records().find(correction.active_recognition) else {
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
            amount.unit_id(),
            day(&posting.effective),
            day(&posting.posting),
        );
        let total = match self.net.get(&key) {
            Some(total) => total.checked_add(&amount, "amount")?,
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
            .filter(|(_, amount)| amount.coefficient() != 0)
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
                Some(total) => total.checked_add(amount, "amount")?,
                None => *amount,
            };
            totals.insert(key, total);
        }
        Ok(totals.values().any(|total| total.coefficient() != 0))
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
    /// The claims and occurrence matches the change invalidates, in record
    /// order.
    pub(crate) claims: Vec<RecordId>,
    /// Each current organization record and owner value on a leg the change
    /// retires, with that leg. The change needs the owner's decision while
    /// any remain.
    pub(crate) questions: Vec<OrganizationQuestionV1>,
}

/// Assess every dependent record against one change. Review records and
/// forecast runs that name an affected account or a retired identity refuse
/// the change, until their owners define correction rules. A match of a leg
/// the change retires is invalidated, which reopens its expectation. So does an organization record on a
/// retired identity other than a leg, and a live disposal basis or lot
/// transfer on any retired identity. A disposal basis whose recognition is
/// reversed, or a lot transfer that is invalidated, is no longer current,
/// nor is one the change reverses. The refusal names the record that blocks
/// the change.
pub(crate) fn assess(state: &DomainState, change: &Change) -> Result<Dependents, EngineError> {
    let reversed = state.accounting().map(|index| &index.reversed);
    let accounts: BTreeSet<uuid::Uuid> = change.accounts.iter().map(|a| a.uuid()).collect();
    let legs: BTreeSet<uuid::Uuid> = change.retired_legs.iter().map(|leg| leg.uuid()).collect();
    let mut claims = Vec::new();
    // The kinds that can name a changed record.
    for (key, record) in state.records().of_kinds(&[
        Kind::of::<ReviewRecordV1>(),
        Kind::of::<ForecastRunV1>(),
        Kind::of::<OrganizationRecordV1>(),
        Kind::of::<DisposalBasisV1>(),
        Kind::of::<LotTransferV1>(),
        Kind::of::<ReconciliationClaimV1>(),
        Kind::of::<OccurrenceMatchV1>(),
    ]) {
        let blocks = match record {
            AuthoritativeRecordV1::Review(_) | AuthoritativeRecordV1::ForecastRun(_) => {
                named(record).any(|id| change.retired.contains(&id) || accounts.contains(&id))
            }
            AuthoritativeRecordV1::Organization(_) => {
                named(record).any(|id| change.retired.contains(&id) && !legs.contains(&id))
            }
            AuthoritativeRecordV1::DisposalBasis(basis) => {
                reversed.is_none_or(|r| !r.contains(&basis.recognition))
                    && !change.retired.contains(&basis.recognition.uuid())
                    && named(record).any(|id| change.retired.contains(&id))
            }
            AuthoritativeRecordV1::LotTransfer(moved) => {
                !state.invalidated().contains_key(&moved.id.into())
                    && !change.retired.contains(&moved.id.uuid())
                    && named(record).any(|id| change.retired.contains(&id))
            }
            AuthoritativeRecordV1::ReconciliationClaim(claim) => {
                if !state.claim_invalidated(claim.id)
                    && (change.named(claim) || change.in_scope(claim)?)
                {
                    claims.push(claim.id.into());
                }
                false
            }
            AuthoritativeRecordV1::OccurrenceMatch(m) => {
                // A match carried from a hold allocates the posted legs.
                let legs = crate::matches::matched_legs(state, m)?;
                if !state.invalidated().contains_key(&key)
                    && (change.retired_legs.contains(&m.economic_leg)
                        || legs.iter().any(|leg| change.retired_legs.contains(leg)))
                {
                    claims.push(key);
                }
                false
            }
            _ => false,
        };
        if blocks {
            return Err(EngineError::version().naming(key));
        }
    }
    Ok(Dependents {
        claims,
        questions: organization_on(state, &change.retired_legs),
    })
}

/// The UUID of every account and record `record` holds, its own ID among them.
fn named(record: &AuthoritativeRecordV1) -> impl Iterator<Item = uuid::Uuid> {
    let mut named = Named::default();
    record.walk(&mut named);
    named.0.into_iter()
}
#[derive(Default)]
struct Named(BTreeSet<uuid::Uuid>);
impl Walker for Named {
    fn account(&mut self, id: AccountId) {
        self.0.insert(id.uuid());
    }
    fn amount(&mut self, _: &Amount) {}
    fn basis(&mut self, _: &ReadBasis) {}
    fn record(&mut self, id: RecordId, _: Option<&'static str>) {
        self.0.insert(id.uuid());
    }
    fn unit(&mut self, _: UnitId) {}
}
