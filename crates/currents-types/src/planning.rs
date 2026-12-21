//! C12 portable planning data. No calendar expansion, forecasting or recognition algorithms.
use crate::schema::Schema;
use crate::{
    amount::Amount,
    choices, dto,
    evidence::{ContentReferenceV1, CoverageV1},
    ids::{
        AccountId, AssumptionId, CommitmentId, ForecastRunId, LegId, OccurrenceMatchId, Ordinal,
        OrganizationId, PlannedLegId, RecordId, ScenarioId, UnitId,
    },
    ledger::{InterpretationV1, UnitDefinition},
    measure::Money,
    records::RevisionV1,
    tagged,
    time::{Date, DateBasis, DateScope, ReadBasis, SourceValue},
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A Gregorian civil date, never an inferred midnight or a timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CivilDateV1(pub Date);
impl Serialize for CivilDateV1 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}
impl<'de> Deserialize<'de> for CivilDateV1 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let format = ::time::format_description::parse_borrowed::<2>("[year]-[month]-[day]")
            .map_err(serde::de::Error::custom)?;
        Date::parse(&text, &format)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}
impl Schema for CivilDateV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"string","format":"date"})
    }
}
/// Product horizons are calendar months, not arbitrary durations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForecastMonthsV1 {
    One,
    Three,
    Twelve,
}
impl Serialize for ForecastMonthsV1 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(match self {
            Self::One => 1,
            Self::Three => 3,
            Self::Twelve => 12,
        })
    }
}
impl<'de> Deserialize<'de> for ForecastMonthsV1 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match u8::deserialize(deserializer)? {
            1 => Ok(Self::One),
            3 => Ok(Self::Three),
            12 => Ok(Self::Twelve),
            _ => Err(serde::de::Error::custom("unsupported forecast horizon")),
        }
    }
}
impl Schema for ForecastMonthsV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"integer","enum":[1,3,12]})
    }
}
dto!(PlanningEmptyV1 {});
dto!(PlanningRangeV1 {
    low: Money,
    base: Money,
    high: Money
});
// One nominal amount or an explicit low, base and high range.
tagged!(PlanningAmountsV1 {
    Nominal(Money),
    Range(PlanningRangeV1)
});
dto!(SettlementRangeV1 {
    earliest: CivilDateV1,
    latest: CivilDateV1
});
tagged!(SettlementRuleV1 { SameDay(PlanningEmptyV1), NextWeekday(PlanningEmptyV1), PreviousWeekday(PlanningEmptyV1), Range(SettlementRangeV1) });
choices!(CommitmentKindV1 {
    Expense,
    Income,
    Transfer,
    CardPurchase,
    CardPayment,
    DebtPayment
});
tagged!(RecurrenceDayV1 { Day(u8), LastDay(PlanningEmptyV1) });
dto!(RecurrenceIntervalV1 { interval: u32 });
// Without a day, the occurrence keeps the anchor's day of the month.
dto!(MonthlyRecurrenceV1 { interval:u32, day:Option<RecurrenceDayV1> });
// Without a month or a day, the occurrence keeps the anchor's.
dto!(AnnualRecurrenceV1 { interval:u32, month:Option<u8>, day:Option<RecurrenceDayV1> });
// Each cadence holds only the fields it uses.
tagged!(RecurrenceV1 {
    Once(PlanningEmptyV1),
    Daily(RecurrenceIntervalV1),
    Weekly(RecurrenceIntervalV1),
    Monthly(MonthlyRecurrenceV1),
    Annual(AnnualRecurrenceV1)
});
dto!(PlannedLegV1 {
    id: PlannedLegId,
    account_id: AccountId,
    amounts: PlanningAmountsV1,
    settlement: SettlementRuleV1
});
// A replacement moves its occurrence to `due_date` when it has one and swaps
// in `legs` when they are not empty.
dto!(PlanningReplacementV1 { due_date:Option<CivilDateV1>, legs:Vec<PlannedLegV1> });
// Each action holds only the fields it uses.
tagged!(PlanningExceptionActionV1 {
    Skip(PlanningEmptyV1),
    Replace(PlanningReplacementV1)
});
impl PlanningExceptionActionV1 {
    /// The replacement legs: those of a `Replace`, and none for a `Skip`.
    pub fn legs(&self) -> &[PlannedLegV1] {
        match self {
            Self::Skip(_) => &[],
            Self::Replace(r) => &r.legs,
        }
    }
}
dto!(PlanningExceptionV1 {
    ordinal: Ordinal,
    action: PlanningExceptionActionV1,
    reason: String
});
dto!(StatementDayV1 { statement_day: u8 });
// How a card payment's amount is set: by its legs, or by the card's
// purchases in the statement period that ends on `statement_day`.
tagged!(CardPaymentRuleV1 {
    Fixed(PlanningEmptyV1),
    StatementBalance(StatementDayV1)
});
// Each revision has its own ID; `revision` names the commitment's identity,
// the revision's version and the revision it replaces. Only a `CardPayment`
// has a `payment` rule.
dto!(CommitmentV1 { id:CommitmentId, revision:RevisionV1<CommitmentId>, series_generation:u32, calendar_data:Box<ForecastCalendarDataV1>, supersession:Option<CommitmentSupersessionV1>, kind:CommitmentKindV1, payment:Option<CardPaymentRuleV1>, amounts:PlanningAmountsV1, legs:Vec<PlannedLegV1>, due_date:CivilDateV1, settlement:SettlementRuleV1, recurrence:RecurrenceV1, start:CivilDateV1, end:Option<CivilDateV1>, exceptions:Vec<PlanningExceptionV1>, provenance:InterpretationV1 });
// `commitment_id` names the commitment's identity, never one revision.
dto!(OccurrenceKeyV1 {
    commitment_id: CommitmentId,
    series_generation: u32,
    ordinal: Ordinal
});
dto!(OccurrenceRemapV1 { old:OccurrenceKeyV1, new:Option<OccurrenceKeyV1> });
dto!(CommitmentSupersessionV1 { prior_version:u32, prior_generation:u32, from_ordinal:Ordinal, not_before:CivilDateV1, remaps:Vec<OccurrenceRemapV1> });
dto!(OccurrenceV1 { key:OccurrenceKeyV1, version:u32, legs:Vec<PlannedLegV1>, due_date:CivilDateV1, settlement_range:SettlementRangeV1 });
choices!(StartingInclusionV1 {
    IncludedInStartingBalance,
    AfterStartingBoundary,
    Unknown
});
dto!(OccurrenceMatchV1 {
    id: OccurrenceMatchId,
    occurrence: OccurrenceKeyV1,
    planned_leg: PlannedLegId,
    economic_leg: LegId,
    allocation_version: u32,
    amount: Amount,
    inclusion: StartingInclusionV1,
    pending: bool
});
// One revision of a commitment, by the commitment's identity and the
// revision's version.
dto!(CommitmentVersionV1 {
    identity: CommitmentId,
    version: u32
});
// One revision of a forecast assumption, by the assumption's identity and
// the revision's version.
dto!(AssumptionVersionV1 {
    identity: AssumptionId,
    version: u32
});
dto!(ForecastRequestV1 { basis:ReadBasis, start:CivilDateV1, months:ForecastMonthsV1, commitment_versions:Vec<CommitmentVersionV1>, assumption_versions:Vec<AssumptionVersionV1>, scenario:ScenarioId });
// Each revision has its own ID and keeps the C02 revision chain, as a
// commitment's does.
dto!(ForecastAssumptionV1 { id:AssumptionId, revision:RevisionV1<AssumptionId>, account:AccountId, category:Option<OrganizationId>, dates:DateScope, exclusions:Vec<LegId>, amounts:PlanningAmountsV1, provenance:InterpretationV1 });
// Why a starting position cannot back a point estimate, or, for
// `BoundaryBeforeStart`, why its boundary deserves a look.
choices!(StartingUncertaintyKindV1 {
    UnknownAmount,
    UnknownOwnership,
    UnknownInclusion,
    UnitMismatch,
    BoundaryBeforeStart
});
dto!(ForecastStartingPositionV1 { account:AccountId, as_of:CivilDateV1, amount:SourceValue<Money>, selected_basis:Vec<RecordId>, inclusion_map:Vec<OccurrenceMatchV1>, uncertainty:Vec<StartingUncertaintyKindV1> });
// One planned leg's `MatchEngine::consume` result at its account's starting
// boundary. Every amount is in the planned leg's unit and direction.
dto!(PlannedLegConsumptionV1 {
    occurrence: OccurrenceKeyV1,
    planned_leg: PlannedLegId,
    expected: Amount,
    included: Amount,
    applied: Amount,
    pending: Amount,
    unknown: Amount,
    residual: Amount,
    variance: Amount,
    overdue: bool
});
// One post-boundary leg that an assumption's day reads as actual spending,
// in the leg's journal sign.
dto!(AssumptionActualV1 {
    assumption: AssumptionId,
    leg: LegId,
    date: CivilDateV1,
    amount: Amount
});
// One post-boundary leg whose category is not known.
dto!(UnclassifiedLegV1 {
    account: AccountId,
    leg: LegId,
    date: CivilDateV1,
    amount: Amount
});
// `scenario` is the scenario revision the request reads, `units` holds the
// catalog definition of each assumption's unit, and `calendar_data` lists
// the calendar of the last revision of each series generation in the named
// histories, sorted by time zone, time-zone data version and digest, once
// each.
dto!(ExpandedForecastInputsV1 { scenario:ScenarioV1, commitments:Vec<CommitmentV1>, occurrences:Vec<OccurrenceV1>, assumptions:Vec<ForecastAssumptionV1>, starting_positions:Vec<ForecastStartingPositionV1>, matches:Vec<OccurrenceMatchV1>, consumptions:Vec<PlannedLegConsumptionV1>, assumption_actuals:Vec<AssumptionActualV1>, unclassified_legs:Vec<UnclassifiedLegV1>, units:Vec<UnitDefinition>, calendar_data:Vec<ForecastCalendarDataV1> });
// Referenced timezone bytes are retained evidence, not an ambient host timezone database.
dto!(ForecastCalendarDataV1 {
    timezone: String,
    timezone_data_version: String,
    timezone_data: ContentReferenceV1
});
dto!(ForecastDailyBalanceV1 { account:AccountId, date:CivilDateV1, amount:SourceValue<Money> });
dto!(ForecastMinimumV1 { account:AccountId, date:SourceValue<CivilDateV1>, amount:SourceValue<Money> });
choices!(ForecastVariantV1 {
    Base,
    Downside,
    Upside
});
dto!(StartingUncertaintyV1 {
    account: AccountId,
    kind: StartingUncertaintyKindV1
});
// `Missing` marks an assumption identity the scenario names without an
// input revision.
choices!(AssumptionStatusV1 { Listed, Missing });
dto!(ForecastAssumptionStatusV1 {
    assumption: AssumptionId,
    status: AssumptionStatusV1
});
// A statement-balance payment's amount in one variant, and the statement
// period it covers within the horizon.
dto!(DerivedPaymentV1 {
    occurrence: OccurrenceKeyV1,
    amount: Money,
    period: DateScope
});
// One paying account's external outflows over the horizon.
dto!(ForecastSpendingV1 {
    account: AccountId,
    amount: SourceValue<Money>
});
// One assumption's day: its daily share of the monthly amount, the actual
// spending that day, what the share leaves after the actual, never past
// zero, and the actual beyond the share.
dto!(VariableDayV1 { assumption:AssumptionId, account:AccountId, category:Option<OrganizationId>, date:CivilDateV1, share:Amount, actual:Amount, residual:Amount, variance:Amount });
dto!(ForecastOutputV1 { variant:ForecastVariantV1, daily_balances:Vec<ForecastDailyBalanceV1>, minimum_balances:Vec<ForecastMinimumV1>, coverage:Vec<CoverageV1>, unknown_accounts:Vec<AccountId>, omitted_accounts:Vec<AccountId>, starting_position_uncertainty:Vec<StartingUncertaintyV1>, inclusion_maps:Vec<OccurrenceMatchV1>, assumptions:Vec<ForecastAssumptionStatusV1>, matching_conflicts:Vec<RecordId>, overdue:Vec<OccurrenceKeyV1>, unknown_principal:Vec<OccurrenceKeyV1>, derived_payments:Vec<DerivedPaymentV1>, spending:Vec<ForecastSpendingV1>, opposite_accounts:Vec<AccountId>, variable_days:Vec<VariableDayV1>, variable_warnings:Vec<LegId> });
dto!(ForecastRunV1 { id:ForecastRunId, request:ForecastRequestV1, expanded_inputs:ExpandedForecastInputsV1, algorithm_version:u32, outputs:Vec<ForecastOutputV1> });
// Compares saved run `run` with a run of its request at `basis`.
dto!(ForecastComparisonRequestV1 {
    basis: ReadBasis,
    run: ForecastRunId
});
// One account's saved prediction beside its actual balance, on the date of
// its current starting position.
dto!(BalanceComparisonV1 { variant:ForecastVariantV1, account:AccountId, date:CivilDateV1, predicted:SourceValue<Money>, actual:SourceValue<Money> });
// `NotActive` marks an occurrence the current run no longer consumes.
choices!(OccurrenceStatusV1 {
    Met,
    PartlyMet,
    Exceeded,
    Open,
    Overdue,
    NotActive
});
// One saved consumption's planned leg, with the status the current run gives.
dto!(OccurrenceComparisonV1 {
    occurrence: OccurrenceKeyV1,
    planned_leg: PlannedLegId,
    expected: Amount,
    status: OccurrenceStatusV1
});
dto!(ForecastComparisonV1 { run:ForecastRunId, balances:Vec<BalanceComparisonV1>, occurrences:Vec<OccurrenceComparisonV1> });
// Each version has its own ID, as a commitment's does. `commitments` names
// commitment identities and `assumptions` names assumption identities.
dto!(ScenarioV1 { id:ScenarioId, revision:RevisionV1<ScenarioId>, basis:ReadBasis, commitments:Vec<CommitmentId>, assumptions:Vec<AssumptionId> });
// The planning records a planning query lists (C09).
choices!(PlanningListingV1 {
    Commitments,
    Assumptions,
    Scenarios,
    Runs
});
// A saved forecast run's ID and the request it ran, without its outputs.
dto!(SavedRunV1 {
    id: ForecastRunId,
    request: ForecastRequestV1
});
// One page of a planning listing and the cursor of the next page, absent on
// the last (C09). Only the vector of the listing the query names holds items.
dto!(PlanningPageV1 { commitments:Vec<CommitmentV1>, assumptions:Vec<ForecastAssumptionV1>, scenarios:Vec<ScenarioV1>, runs:Vec<SavedRunV1>, next_cursor:Option<String> });
// One qualifying leg of a variable-spending estimate: its signed amount, its
// date and whether it is still pending.
dto!(VariableLegV1 {
    leg: LegId,
    amount: Amount,
    date: CivilDateV1,
    pending: bool
});
// One account's qualifying legs in one category, and the first day of each
// month the domain marks complete, as of `as_of`.
dto!(VariableRateInputsV1 { basis:ReadBasis, account:AccountId, category:Option<OrganizationId>, as_of:CivilDateV1, legs:Vec<VariableLegV1>, complete_months:Vec<CivilDateV1> });
// A monthly variable-spending estimate. `months` names the first day of each
// month examined; `totals`, `support` and `pending` are empty when `estimate`
// is `Missing`.
dto!(VariableAssumptionV1 { account:AccountId, category:Option<OrganizationId>, months:Vec<CivilDateV1>, totals:Vec<Amount>, estimate:SourceValue<Money>, support:Vec<LegId>, pending:Vec<LegId> });
// A leg in a live `Transfer` association is a `Transfer`; every other leg is
// `Activity`.
choices!(LegKindV1 { Transfer, Activity });
// One past leg. `party` is none when the leg's party is not known, and
// `commitments` names each commitment with an active match on the leg.
dto!(RecurrenceLegV1 { leg:LegId, account:AccountId, party:Option<OrganizationId>, kind:LegKindV1, amount:Amount, date:CivilDateV1, date_basis:DateBasis, pending:bool, commitments:Vec<CommitmentId> });
// `units` holds the catalog definition of each leg's unit.
dto!(RecurrenceInputsV1 { basis:ReadBasis, legs:Vec<RecurrenceLegV1>, units:Vec<UnitDefinition> });
// The periods are a week, two weeks, a calendar month, three calendar months
// and a calendar year.
choices!(CadenceV1 {
    Weekly,
    Fortnightly,
    Monthly,
    Quarterly,
    Annual
});
// A proposed recurring commitment from the legs in `support`, oldest first.
// `missing` lists the expected date of each period without a leg, and
// `conflict` marks a group with more than one incompatible best cadence.
dto!(RecurrenceProposalV1 { account:AccountId, party:OrganizationId, kind:LegKindV1, unit:UnitId, date_basis:DateBasis, cadence:CadenceV1, conflict:bool, support:Vec<LegId>, first:CivilDateV1, last:CivilDateV1, missing:Vec<CivilDateV1>, date_error:u32, median:Amount, minimum:Amount, maximum:Amount, pending:Vec<LegId>, matched:Vec<LegId>, commitments:Vec<CommitmentId> });
