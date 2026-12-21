//! A typed walk over the account, record and unit identifiers, amounts and read
//! bases nested anywhere in a value. `dto!`, `tagged!` and `choices!` types
//! walk their fields and variants; the hand-written types below say what they
//! hold. Each [`KindId`](crate::state::KindId) walks as a record of its kind.
use crate::{
    accounting::{AccountingBatchV1, DateConversionV1},
    amount::Amount,
    errors::{EngineError, ErrorClass, Health, SafeNextAction},
    ids::{
        AccountId, ClientId, CommandId, CommitSeq, ConnectionId, Count, DeviceId, Digest, FacetId,
        Fraction, GrantId, InstanceId, LineageId, Ordinal, PairingId, PlannedLegId, PostingId,
        RecordId, Seconds, SessionId, UnitId,
    },
    investments::{DisposalV1, LotSelectionV1, UnknownValueV1, UnrealizedGapV1, UnrealizedV1},
    ledger::{CorrectionChangeV1, RecognitionCorrectionRemapV1, UnitDefinition},
    loans::LoanAmountV1,
    organization::{
        OrganizationKindV1, OrganizationSourceV1, ResolvedValueV1, RuleScopeV1, ValueChangeV1,
    },
    planning::{CivilDateV1, ForecastMonthsV1},
    policy::{FreshnessSourceV1, PolicyChangeV1, PolicySettingV1},
    queries::{AggregateV1, ReportGroupV1, ReportKindV1},
    recognition::{AccountOriginV1, ActivityStatusV1},
    reconciliation::{
        ClaimApplicabilityV1, ClaimReasonV1, EvidenceLineV1, InvalidationReasonV1,
        QuantityMismatchV1,
    },
    time::{DateScope, ReadBasis, RecordedInstant, SourceValue, TemporalValue},
};

/// Receives each account, record and unit identifier, amount and read basis a
/// walk reaches.
pub trait Walker {
    fn account(&mut self, id: AccountId);
    fn amount(&mut self, amount: &Amount);
    fn basis(&mut self, basis: &ReadBasis);
    /// A record of the kind `kind` names, or of any kind when it is `None`.
    fn record(&mut self, id: RecordId, kind: Option<&'static str>);
    fn unit(&mut self, id: UnitId);
}

/// A value whose nested identifiers, amounts and read bases a [`Walker`] can
/// visit.
pub trait Walk {
    fn walk(&self, walker: &mut dyn Walker);
}

impl<T: Walk> Walk for Box<T> {
    fn walk(&self, walker: &mut dyn Walker) {
        T::walk(self, walker);
    }
}
impl<T: Walk> Walk for Vec<T> {
    fn walk(&self, walker: &mut dyn Walker) {
        for value in self {
            value.walk(walker);
        }
    }
}
impl<T: Walk> Walk for Option<T> {
    fn walk(&self, walker: &mut dyn Walker) {
        if let Some(value) = self {
            value.walk(walker);
        }
    }
}
impl<T: Walk> Walk for SourceValue<T> {
    fn walk(&self, walker: &mut dyn Walker) {
        if let Self::Known(value) = self {
            value.walk(walker);
        }
    }
}
impl Walk for AccountId {
    fn walk(&self, walker: &mut dyn Walker) {
        walker.account(*self);
    }
}
impl Walk for RecordId {
    fn walk(&self, walker: &mut dyn Walker) {
        walker.record(*self, None);
    }
}
impl Walk for UnitId {
    fn walk(&self, walker: &mut dyn Walker) {
        walker.unit(*self);
    }
}
impl Walk for Amount {
    fn walk(&self, walker: &mut dyn Walker) {
        walker.amount(self);
    }
}
impl Walk for ReadBasis {
    fn walk(&self, walker: &mut dyn Walker) {
        walker.basis(self);
    }
}

/// Types that hold no account, record or unit identifier, amount or read basis.
/// The identifiers here name no record of their own kind: parts of records,
/// grants, and things outside the dataset. A unit catalog defines its units, so
/// a unit definition names none.
macro_rules! inert { ($($ty:ty),* $(,)?) => { $(
    impl Walk for $ty {
        fn walk(&self, _: &mut dyn Walker) {}
    }
)* }; }
inert!(
    InstanceId,
    CommandId,
    GrantId,
    SessionId,
    PairingId,
    FacetId,
    PostingId,
    LineageId,
    PlannedLegId,
    ConnectionId,
    DeviceId,
    ClientId,
    String,
    bool,
    u8,
    u32,
    CommitSeq,
    Count,
    Seconds,
    Ordinal,
    Fraction,
    Digest,
    UnitDefinition,
    CivilDateV1,
    ForecastMonthsV1,
    ReportKindV1,
    TemporalValue,
    DateScope,
    RecordedInstant,
    ErrorClass,
    SafeNextAction,
    EngineError,
    Health,
);

impl Walk for CorrectionChangeV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Identity | Self::Withdraw => {}
            Self::Reinterpretation(new) => new.walk(walker),
            Self::Legs(adoption) => adoption.walk(walker),
        }
    }
}
impl Walk for QuantityMismatchV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        let Self { source, journal } = self;
        source.walk(walker);
        journal.walk(walker);
    }
}
impl Walk for EvidenceLineV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        self.observation.walk(walker);
    }
}
impl Walk for ClaimReasonV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::MissingAllocation(line)
            | Self::UnexpectedAllocation(line)
            | Self::RepeatedIdentity(line)
            | Self::DifferentTerms(line) => line.walk(walker),
            Self::UnsupportedLeg(leg) => leg.walk(walker),
            Self::QuantityMismatch(mismatch) => mismatch.walk(walker),
            Self::UnknownOpening
            | Self::IncompleteInterval
            | Self::IncompatibleBalanceKinds
            | Self::MissingDateMapping
            | Self::UnexplainedResidual
            | Self::UnknownClosing
            | Self::CircularAnchor
            | Self::UnknownBalanceKind
            | Self::IncompatibleUnits
            | Self::IncompatibleBoundary
            | Self::JournalQuantityUnavailable => {}
        }
    }
}
impl Walk for ClaimApplicabilityV1 {
    fn walk(&self, _: &mut dyn Walker) {}
}
impl Walk for InvalidationReasonV1 {
    fn walk(&self, _: &mut dyn Walker) {}
}
impl Walk for RecognitionCorrectionRemapV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::ReinterpretedStableLegs(reinterpretation) => reinterpretation.walk(walker),
            Self::ReplacedLegs(legs) => legs.walk(walker),
            Self::ReplacedTrade {
                retired_trade,
                replacement_trade,
                retired_disposal_bases,
                retired_lot_transfers,
            } => {
                retired_trade.walk(walker);
                replacement_trade.walk(walker);
                retired_disposal_bases.walk(walker);
                retired_lot_transfers.walk(walker);
            }
            Self::Withdrawn { adoption } => adoption.walk(walker),
            Self::UnchangedStableLegs => {}
        }
    }
}
impl<T: Walk> Walk for ActivityStatusV1<T> {
    fn walk(&self, walker: &mut dyn Walker) {
        if let Self::Posted(posted) = self {
            posted.walk(walker);
        }
    }
}
impl Walk for LoanAmountV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        if let Self::Known(amount) = self {
            amount.walk(walker);
        }
    }
}
impl Walk for OrganizationSourceV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Rule(rule) => rule.walk(walker),
            Self::Proposal(proposal) => proposal.walk(walker),
            Self::Owner => {}
        }
    }
}
impl Walk for OrganizationKindV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Alias { party } => party.walk(walker),
            Self::Category { parent } | Self::Tag { parent } => parent.walk(walker),
            Self::Note { targets } => targets.walk(walker),
            Self::Party => {}
        }
    }
}
impl Walk for ResolvedValueV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Known { tier, value } => {
                tier.walk(walker);
                value.walk(walker);
            }
            Self::Conflict { tier } => tier.walk(walker),
            Self::Tags { tier, tags } => {
                tier.walk(walker);
                tags.walk(walker);
            }
            Self::Split { tier, portions } => {
                tier.walk(walker);
                portions.walk(walker);
            }
            Self::Unknown => {}
        }
    }
}
impl Walk for DisposalV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Sale(trade) => trade.walk(walker),
            Self::CashInLieu(event) => event.walk(walker),
        }
    }
}
impl Walk for FreshnessSourceV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Component(component) => component.walk(walker),
            Self::Connection(_) => {}
        }
    }
}
impl<T: Walk> Walk for ValueChangeV1<T> {
    fn walk(&self, walker: &mut dyn Walker) {
        if let Self::Set { value, .. } = self {
            value.walk(walker);
        }
    }
}
impl Walk for RuleScopeV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Account(account) => account.walk(walker),
            Self::Dataset => {}
        }
    }
}
impl Walk for AccountOriginV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Internal(internal) => internal.walk(walker),
            Self::External => {}
        }
    }
}
impl Walk for DateConversionV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Instants(instants) => instants.walk(walker),
            Self::CivilOnly => {}
        }
    }
}
impl Walk for AccountingBatchV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        let Self {
            operations,
            preconditions,
            decision_digest: _,
            result_expectations,
        } = self;
        operations.walk(walker);
        preconditions.walk(walker);
        result_expectations.walk(walker);
    }
}
impl Walk for LotSelectionV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Explicit {
                acquisitions,
                attributed_choice,
            } => {
                acquisitions.walk(walker);
                attributed_choice.walk(walker);
            }
            Self::Fifo => {}
        }
    }
}
impl Walk for ReportGroupV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Party(id) | Self::Category(id) => id.walk(walker),
            Self::Account(id) => id.walk(walker),
            Self::Unresolved | Self::Unknown => {}
        }
    }
}
impl Walk for UnknownValueV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::NoPrice => {}
            Self::BasisMismatch { price, .. } | Self::MissingRate { price } => price.walk(walker),
        }
    }
}
impl Walk for UnrealizedGapV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::NoValue(why) => why.walk(walker),
            Self::UntracedQuantity | Self::UnknownCost => {}
        }
    }
}
impl Walk for UnrealizedV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Known {
                value,
                remaining_cost,
                difference,
            } => {
                value.walk(walker);
                remaining_cost.walk(walker);
                difference.walk(walker);
            }
            Self::Unavailable { reason } => reason.walk(walker),
        }
    }
}
impl<T: Walk> Walk for PolicyChangeV1<T> {
    fn walk(&self, walker: &mut dyn Walker) {
        let Self { value, basis } = self;
        value.walk(walker);
        basis.walk(walker);
    }
}
impl<T: Walk> Walk for PolicySettingV1<T> {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Set { value, .. } => value.walk(walker),
            Self::NotSet => {}
        }
    }
}
impl Walk for AggregateV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Exact(amount) => amount.walk(walker),
            Self::KnownSubtotal { known, omitted, .. } => {
                known.walk(walker);
                omitted.walk(walker);
            }
            Self::Range { low, high } => {
                low.walk(walker);
                high.walk(walker);
            }
            Self::Indeterminate { components, .. } => components.walk(walker),
        }
    }
}
