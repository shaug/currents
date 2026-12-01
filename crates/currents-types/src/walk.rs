//! A typed walk over the account identifiers, amounts and read bases nested
//! anywhere in a value. `dto!`, `tagged!` and `choices!` types walk their
//! fields and variants; the hand-written types below say what they hold.
use crate::{
    accounting::{AccountingBatchV1, DateConversionV1},
    amount::Amount,
    errors::{EngineError, ErrorClass, Health, SafeNextAction},
    ids::{AccountId, CommitSeq, Count, Digest, Fraction, Ordinal, Seconds},
    investments::{DisposalV1, LotSelectionV1},
    ledger::{RecognitionCorrectionRemapV1, UnitDefinition},
    organization::{OrganizationKindV1, OrganizationSourceV1, RuleScopeV1, ValueChangeV1},
    planning::{CivilDateV1, ForecastMonthsV1},
    policy::{FreshnessSourceV1, PolicyChangeV1, PolicySettingV1},
    queries::AggregateV1,
    recognition::{AccountOriginV1, ActivityStatusV1},
    reconciliation::{ClaimReasonV1, EvidenceLineV1, QuantityMismatchV1},
    time::{DateScope, ReadBasis, RecordedInstant, SourceValue, TemporalValue},
};

/// Receives each account identifier, amount and read basis a walk reaches.
pub trait Walker {
    fn account(&mut self, id: AccountId);
    fn amount(&mut self, amount: &Amount);
    fn basis(&mut self, basis: &ReadBasis);
}

/// A value whose nested accounts, amounts and read bases a [`Walker`] can visit.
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

/// Types that hold no account, amount or read basis.
macro_rules! inert { ($($ty:ty),* $(,)?) => { $(
    impl Walk for $ty {
        fn walk(&self, _: &mut dyn Walker) {}
    }
)* }; }
inert!(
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
    EvidenceLineV1,
    CivilDateV1,
    ForecastMonthsV1,
    TemporalValue,
    DateScope,
    RecordedInstant,
    DisposalV1,
    FreshnessSourceV1,
    ErrorClass,
    SafeNextAction,
    EngineError,
    Health,
    OrganizationKindV1,
);

impl Walk for QuantityMismatchV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        let Self { source, journal } = self;
        source.walk(walker);
        journal.walk(walker);
    }
}
impl Walk for ClaimReasonV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        if let Self::QuantityMismatch(mismatch) = self {
            mismatch.walk(walker);
        }
    }
}
impl Walk for RecognitionCorrectionRemapV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::ReinterpretedStableLegs(reinterpretation) => reinterpretation.walk(walker),
            Self::ReplacedLegs(legs) => legs.walk(walker),
            Self::UnchangedStableLegs | Self::ReplacedTrade { .. } => {}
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
impl Walk for OrganizationSourceV1 {
    fn walk(&self, walker: &mut dyn Walker) {
        match self {
            Self::Rule(rule) => rule.walk(walker),
            Self::Owner | Self::Proposal(_) => {}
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
            schema_version: _,
            native_semantics: _,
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
