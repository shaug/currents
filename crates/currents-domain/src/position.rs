//! Per-component position selection (C09). For each component in scope, the
//! query selects the latest compatible source balance at or before the
//! requested date, counts and sums the journal's known movements, and
//! reports the anchored balance of an account with an anchor. Without a
//! source candidate, the owner's latest manual observation (C11) is selected
//! before the anchored balance. It lists the balances and observations that
//! decide or block the selection and the latest balance of each other kind,
//! and counts the rest, so the response does not grow with a component's
//! history. Beside them it labels the freshness of each selected balance or
//! observation and lists pending activity, the coverage of each selected
//! balance's date and any journal discrepancy. It reads the state and writes
//! nothing. It never rolls a source balance forward. An explanation is the
//! graph of one component's selection inputs at the same basis.
use crate::activity_predicate::civil_date;
use crate::aggregation::{self, Basis, Found, Holds, TransferPair};
use crate::audit_trail::AuditTrail;
use crate::catalog::{CatalogEngine, incomplete, journal_sign};
use crate::dependencies::{self, Anchor};
use crate::policy::PolicyEngine;
use crate::recognition::RecognitionEngine;
use crate::reconciliation::{self, facets};
use currents_types::{
    amount::Amount,
    errors::EngineError,
    evidence::{
        BalanceKindV1, CoverageV1, ObservationKind, ObservationVersionV1, SourceAliasV1,
        SourceIdentityV1,
    },
    ids::{
        AccountId, CommitSeq, ComponentId, ConnectionId, LegId, ObservationId, RecordId, Seconds,
    },
    ledger::{AccountComponentV1, AccountingSegmentV1, FinancialLegV1},
    loans::LoanPaymentRecordV1,
    manual::ManualObservationV1,
    policy::{
        DatasetPolicyRevisionV1, FreshnessSourceV1, FreshnessThresholdV1, GoverningPolicyV1,
        PolicySettingV1,
    },
    queries::{
        AccountMovementV1, AccountScope, AnchoredBalanceV1, BalanceCoverageV1, ExplanationEdgeV1,
        ExplanationNodeKindV1, ExplanationNodeV1, ExplanationRelationshipV1, ExplanationV1,
        FreshnessStatus, FreshnessV1, ManualAssertionV1, MissingInputV1, MovementSummaryV1,
        OmissionReasonV1, PositionAssertionV1, PositionDiscrepancyV1, PositionResponseV1,
        UnlistedEvidenceV1,
    },
    recognition::{AccountCatalogRevisionV1, ActivityAdoptionV1},
    reconciliation::{ReconciliationKindV1, ReconciliationRequestV1},
    records::AuthoritativeRecordV1,
    requests::SetAccountCatalogV1,
    state::{DomainState, Kind},
    time::{Date, DateBasis, DateScope, ReadBasis, SourceValue, TemporalValue},
};
use std::collections::{BTreeMap, BTreeSet};

pub struct PositionEngine;

/// The most components one query reports.
pub const MAX_POSITION_COMPONENTS: usize = 256;

const NANOS_PER_SECOND: i128 = 1_000_000_000;
const NANOS_PER_HOUR: i128 = 3_600_000_000_000;
const UNIX_EPOCH_JULIAN_DAY: i32 = 2_440_588;

/// A source as-of boundary. Every date-only value, the requested date
/// included, reads in one unknown timezone between UTC−12 and UTC+14. Two
/// dates therefore compare as civil dates. Against an instant, a date spans
/// from its start at UTC+14 to its end at UTC−12.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Boundary {
    Date(Date),
    Instant(i128),
}

impl Boundary {
    pub(crate) fn of(temporal: &TemporalValue) -> Option<Self> {
        match temporal {
            TemporalValue::Date { civil, .. } => Some(Self::Date(*civil)),
            TemporalValue::Instant { utc, .. } => Some(Self::Instant(utc.unix_timestamp_nanos())),
            TemporalValue::Unknown { .. } => None,
        }
    }

    /// The earliest and latest instants it can mean, in nanoseconds since
    /// the Unix epoch.
    fn span(self) -> (i128, i128) {
        match self {
            Self::Date(day) => {
                // A civil date's day number and these offsets are far inside
                // i128, so the saturating forms never saturate.
                let hours = |n: i128| n.saturating_mul(NANOS_PER_HOUR);
                let days = i128::from(day.to_julian_day().saturating_sub(UNIX_EPOCH_JULIAN_DAY));
                let midnight = hours(days.saturating_mul(24));
                (
                    midnight.saturating_sub(hours(14)),
                    midnight.saturating_add(hours(36)),
                )
            }
            Self::Instant(nanos) => (nanos, nanos),
        }
    }

    /// It starts after `other` ends, whatever the timezone.
    pub(crate) fn after(self, other: Self) -> bool {
        match (self, other) {
            (Self::Date(a), Self::Date(b)) => a > b,
            _ => self.span().0 > other.span().1,
        }
    }

    /// It is on or before `other`, whatever the timezone.
    pub(crate) fn by(self, other: Self) -> bool {
        self == other || other.after(self)
    }
}

/// A balance that can be selected for a component, and its place among the
/// component's balances.
struct Candidate {
    entry: usize,
    observation: ObservationId,
    source: SourceIdentityV1,
    as_of: TemporalValue,
    boundary: Boundary,
    amount: Amount,
}

/// The candidates no other candidate is strictly later than. When they share
/// one boundary, the highest-ranked source in `priority` among them decides.
/// Equal amounts corroborate and are all selected. Different amounts are a
/// conflict: nothing is selected, and the error holds the candidates that
/// conflict.
type Selection<'a> = Result<Vec<&'a Candidate>, Vec<&'a Candidate>>;

fn select<'a>(candidates: &'a [Candidate], priority: &[ConnectionId]) -> Selection<'a> {
    let latest: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| !candidates.iter().any(|o| o.boundary.after(c.boundary)))
        .collect();
    let Some(first) = latest.first() else {
        return Ok(Vec::new());
    };
    let mut pool = latest.clone();
    if latest.iter().all(|c| c.boundary == first.boundary)
        && let Some(top) = priority
            .iter()
            .find(|source| latest.iter().any(|c| c.source.connection_id == **source))
    {
        pool.retain(|c| c.source.connection_id == *top);
    }
    if pool.iter().all(|c| c.amount == pool[0].amount) {
        Ok(pool)
    } else {
        Err(pool)
    }
}

/// One current manual observation of a component, with its as-of date.
struct Manual<'s> {
    observation: &'s ManualObservationV1,
    day: Date,
}

/// Each component's current manual observations dated on or before `day`,
/// or every one without a day, in ID order. An observation is current when
/// it is the latest revision of its record.
fn manual<'s>(
    state: &'s DomainState,
    components: &BTreeMap<ComponentId, SetAccountCatalogV1>,
    day: Option<Date>,
) -> Result<BTreeMap<ComponentId, Vec<Manual<'s>>>, EngineError> {
    let mut found: BTreeMap<ComponentId, Vec<Manual<'s>>> = BTreeMap::new();
    for observation in crate::manual::observations(state) {
        let current = state.records().current(observation.revision.identity);
        if !components.contains_key(&observation.component)
            || current.is_none_or(|c| c.id != observation.id)
        {
            continue;
        }
        // Admission accepts only a civil as-of date.
        let TemporalValue::Date { civil, .. } = observation.as_of else {
            return Err(EngineError::refused("as_of").naming(observation.id));
        };
        if day.is_none_or(|day| civil <= day) {
            found
                .entry(observation.component)
                .or_default()
                .push(Manual {
                    observation,
                    day: civil,
                });
        }
    }
    Ok(found)
}

/// The observations with the latest as-of date: all of them when their
/// amounts are equal, otherwise a conflict that holds them.
fn select_manual<'a, 's>(
    listed: &'a [Manual<'s>],
) -> Result<Vec<&'a Manual<'s>>, Vec<&'a Manual<'s>>> {
    let Some(latest) = listed.iter().map(|m| m.day).max() else {
        return Ok(Vec::new());
    };
    let pool: Vec<&Manual> = listed.iter().filter(|m| m.day == latest).collect();
    if pool
        .iter()
        .all(|m| m.observation.amount == pool[0].observation.amount)
    {
        Ok(pool)
    } else {
        Err(pool)
    }
}

/// The manual tier for a component whose source selection is `chosen`. Only
/// a component with no source candidate, so `Some` and empty, consults its
/// observations.
fn manual_tier<'a, 's>(
    chosen: Option<&[&Candidate]>,
    listed: &'a [Manual<'s>],
) -> Result<Vec<&'a Manual<'s>>, Vec<&'a Manual<'s>>> {
    match chosen {
        Some([]) => select_manual(listed),
        _ => Ok(Vec::new()),
    }
}

/// How the position response lists a manual observation.
fn manual_assertion(m: &Manual) -> ManualAssertionV1 {
    let o = m.observation;
    ManualAssertionV1 {
        id: o.id,
        component: o.component,
        amount: o.amount,
        as_of: o.as_of.clone(),
        method: o.method.clone(),
        ownership_share: o.ownership_share.clone(),
    }
}

/// The requested date of `basis`, once the state can answer at it: the
/// basis names the state's commit, the accounting index is current with the
/// state, and the effective scope ends on a date by effective date.
pub(crate) fn requested(state: &DomainState, basis: &ReadBasis) -> Result<Date, EngineError> {
    if basis.through_commit != state.through() {
        return Err(dependencies::stale());
    }
    dependencies::current_index(state)?;
    let (Some(day), DateBasis::Effective) =
        (basis.effective_scope.end, basis.effective_scope.basis)
    else {
        return Err(EngineError::refused("basis.effective_scope"));
    };
    Ok(day)
}

/// The governing source priority, or none.
fn priority(policy: &GoverningPolicyV1) -> Vec<ConnectionId> {
    match &policy.source_priority {
        PolicySettingV1::Set {
            value: SourceValue::Known(order),
            ..
        } => order.clone(),
        _ => Vec::new(),
    }
}

/// The account's active anchor when its cutoff is on or before `day`, with
/// its segment.
fn anchor(
    state: &DomainState,
    account: AccountId,
    day: Date,
) -> Result<Option<(Anchor, &AccountingSegmentV1)>, EngineError> {
    let Some(anchor) = Anchor::active(state, account)?.filter(|a| a.cutoff <= day) else {
        return Ok(None);
    };
    let Some(segment) = state.records().find(anchor.segment) else {
        return Err(EngineError::refused("segment").naming(anchor.segment));
    };
    Ok(Some((anchor, segment)))
}

/// Whether `leg` is a leg on one of the `visible` accounts, or any leg
/// without `visible`.
pub(crate) fn leg_shown(
    state: &DomainState,
    visible: Option<&BTreeSet<AccountId>>,
    leg: LegId,
) -> bool {
    visible.is_none_or(|visible| {
        (state.records().find(leg)).is_some_and(|leg| visible.contains(&leg.account_id))
    })
}

/// Whether `component` is on one of the `visible` accounts, or on any
/// account without `visible`.
pub(crate) fn shown(
    state: &DomainState,
    visible: Option<&BTreeSet<AccountId>>,
    component: ComponentId,
) -> bool {
    visible.is_none_or(|visible| {
        (state.records().find(component)).is_some_and(|c| visible.contains(&c.account_id))
    })
}

/// The components on the `visible` accounts, or every component without
/// `visible`.
pub(crate) fn visible_components(
    state: &DomainState,
    visible: Option<&BTreeSet<AccountId>>,
) -> BTreeSet<ComponentId> {
    let components = state.records().of::<AccountComponentV1>();
    let shown = |c: &&AccountComponentV1| visible.is_none_or(|v| v.contains(&c.account_id));
    components.filter(shown).map(|c| c.id).collect()
}

/// The components a scope names directly or through their accounts, each
/// with its current catalog terms. With `visible`, the household holds only
/// those accounts: an empty scope names every component on them, and a
/// scope that names another account or a component on one is refused as
/// one that names an account or component that does not exist.
fn components(
    state: &DomainState,
    scope: &AccountScope,
    visible: Option<&BTreeSet<AccountId>>,
) -> Result<BTreeMap<ComponentId, SetAccountCatalogV1>, EngineError> {
    let mut ids: BTreeSet<ComponentId> = scope.components.iter().copied().collect();
    let mut named = scope.components.len().saturating_add(scope.accounts.len());
    if let (0, Some(_)) = (named, visible) {
        ids = visible_components(state, visible);
        named = ids.len();
    }
    if named == 0 || named > MAX_POSITION_COMPONENTS {
        return Err(EngineError::refused("scope"));
    }
    for account in &scope.accounts {
        if visible.is_some_and(|visible| !visible.contains(account)) {
            return Err(EngineError::refused("scope"));
        }
        ids.insert(dependencies::catalog(state, *account)?.component_id);
    }
    if let Some(&hidden) = ids.iter().find(|c| !shown(state, visible, **c)) {
        return Err(EngineError::refused("component_id").naming(hidden));
    }
    catalogs(state, ids)
}

/// Each of `ids` with its current catalog terms.
fn catalogs(
    state: &DomainState,
    ids: impl IntoIterator<Item = ComponentId>,
) -> Result<BTreeMap<ComponentId, SetAccountCatalogV1>, EngineError> {
    ids.into_iter()
        .map(|id| Ok((id, CatalogEngine::current(state, id)?.catalog)))
        .collect()
}

/// Every declared alias, with the component that declares it, of the
/// components on the `visible` accounts, or of every component without
/// `visible`. Catalog revisions only add aliases, so the union is each
/// component's current set.
fn aliases<'s>(
    state: &'s DomainState,
    visible: Option<&BTreeSet<AccountId>>,
) -> Vec<(&'s SourceAliasV1, ComponentId)> {
    let mut found = Vec::new();
    for (_, record) in state.records().of_kinds(&[
        Kind::of::<AccountComponentV1>(),
        Kind::of::<AccountCatalogRevisionV1>(),
    ]) {
        match record {
            AuthoritativeRecordV1::AccountComponent(c) => {
                found.extend(c.aliases.iter().map(|a| (a, c.id)));
            }
            AuthoritativeRecordV1::AccountCatalogRevision(r) => {
                found.extend(r.catalog.aliases.iter().map(|a| (a, r.component_id)));
            }
            _ => {}
        }
    }
    found.retain(|(_, component)| shown(state, visible, *component));
    found
}

/// One balance an alias binds to a component, with its boundary when its
/// as-of is known.
struct Bound {
    assertion: PositionAssertionV1,
    boundary: Option<Boundary>,
}

/// The source balances that bind one component.
#[derive(Default)]
struct Reading {
    candidates: Vec<Candidate>,
    balances: Vec<Bound>,
}

/// Which of `balances` the response lists: each candidate in `pool`, the
/// selected or conflicting ones, and each balance of a kind other than
/// `Posted` with a known as-of that no other balance of that kind with a
/// known as-of is later than.
fn listing(balances: &[Bound], pool: &[&Candidate]) -> Vec<bool> {
    let latest = |b: &Bound| {
        let kind = b.assertion.kind;
        kind != BalanceKindV1::Posted
            && b.boundary.is_some_and(|at| {
                !balances.iter().any(|o| {
                    o.assertion.kind == kind && o.boundary.is_some_and(|later| later.after(at))
                })
            })
    };
    balances
        .iter()
        .enumerate()
        .map(|(i, b)| pool.iter().any(|c| c.entry == i) || latest(b))
        .collect()
}

/// A count of unlisted evidence.
fn count(n: usize) -> Result<u32, EngineError> {
    u32::try_from(n).map_err(|_| EngineError::precision())
}

/// Each component's source balances whose boundary does not start after
/// `requested` ends, or every one without `requested`: every current
/// balance facet of an observation version an alias binds to the component.
/// Each balance that cannot be a candidate adds its code to `codes`. It
/// reads only the observation versions that the components' aliases bind,
/// and only the aliases of components on the `visible` accounts, when
/// given.
fn balances(
    state: &DomainState,
    components: &BTreeMap<ComponentId, SetAccountCatalogV1>,
    requested: Option<Boundary>,
    visible: Option<&BTreeSet<AccountId>>,
    codes: &mut BTreeSet<MissingInputV1>,
) -> Result<BTreeMap<ComponentId, Reading>, EngineError> {
    let aliases = aliases(state, visible);
    let binds = |alias: &SourceAliasV1, observation: &ObservationVersionV1| {
        alias.source == observation.source && observation.original_ids.contains(&alias.original_id)
    };
    // Each observation version an alias in scope binds, in ID order. Every
    // catalog revision repeats its component's aliases, so each distinct
    // alias is read once.
    let scoped: BTreeSet<(&SourceIdentityV1, &str)> = aliases
        .iter()
        .filter(|(_, c)| components.contains_key(c))
        .map(|(alias, _)| (&alias.source, alias.original_id.as_str()))
        .collect();
    let mut versions = BTreeMap::new();
    for (source, original_id) in scoped {
        for observation in state.records().aliased(source, original_id) {
            versions.insert(observation.id, observation);
        }
    }
    let mut readings: BTreeMap<ComponentId, Reading> = BTreeMap::new();
    for observation in versions.into_values() {
        let bound: BTreeSet<ComponentId> = aliases
            .iter()
            .filter(|(alias, _)| binds(alias, observation))
            .map(|(_, component)| *component)
            .collect();
        if observation.tombstone_of.is_some()
            || dependencies::current_version(state, observation) != observation.id
        {
            continue;
        }
        for (facet, kind) in facets(state, observation.id)? {
            if facet.kind != ObservationKind::Balance {
                continue;
            }
            let boundary = Boundary::of(&facet.temporal);
            if boundary.zip(requested).is_some_and(|(b, r)| b.after(r)) {
                continue;
            }
            let SourceValue::Known(amount) = facet.amount else {
                codes.insert(MissingInputV1::UnknownAmount);
                continue;
            };
            for (component, catalog) in components.iter().filter(|(c, _)| bound.contains(c)) {
                let mut fits = true;
                let mut miss = |code| {
                    codes.insert(code);
                    fits = false;
                };
                if bound.len() > 1 {
                    miss(MissingInputV1::AmbiguousAlias);
                }
                match kind {
                    BalanceKindV1::Posted => {}
                    BalanceKindV1::Unknown => miss(MissingInputV1::UnknownBalanceKind),
                    BalanceKindV1::Available
                    | BalanceKindV1::Statement
                    | BalanceKindV1::Payoff
                    | BalanceKindV1::AccruedInterest => {
                        miss(MissingInputV1::IncompatibleBalanceKind)
                    }
                }
                if amount.unit_id() != catalog.unit_id {
                    miss(MissingInputV1::IncompatibleUnit);
                }
                if boundary.is_none() {
                    miss(MissingInputV1::UnknownAsOf);
                }
                let reading = readings.entry(*component).or_default();
                if let (true, Some(boundary)) = (fits, boundary) {
                    reading.candidates.push(Candidate {
                        entry: reading.balances.len(),
                        observation: observation.id,
                        source: observation.source.clone(),
                        as_of: facet.temporal.clone(),
                        boundary,
                        amount,
                    });
                }
                reading.balances.push(Bound {
                    assertion: PositionAssertionV1 {
                        id: observation.id,
                        component: *component,
                        amount,
                        kind,
                        as_of: facet.temporal.clone(),
                        source: observation.source.clone(),
                    },
                    boundary,
                });
            }
        }
    }
    Ok(readings)
}

/// Every current balance facet with a known amount that an alias binds to
/// one of `components`, whatever its as-of, as the position query reads
/// them, with each balance's place among its component's balances. With
/// `visible`, only the aliases of components on those accounts bind.
pub(crate) fn bound_balances(
    state: &DomainState,
    components: &BTreeSet<ComponentId>,
    visible: Option<&BTreeSet<AccountId>>,
) -> Result<Vec<(PositionAssertionV1, usize)>, EngineError> {
    let catalogs = catalogs(state, components.iter().copied())?;
    let readings = balances(state, &catalogs, None, visible, &mut BTreeSet::new())?;
    Ok(readings
        .into_values()
        .flat_map(|r| r.balances.into_iter().map(|b| b.assertion).zip(0..))
        .collect())
}

/// Every current manual observation of one of `components` dated on or
/// before `end`, or every one without `end`, with its as-of date.
pub(crate) fn current_observations(
    state: &DomainState,
    components: &BTreeSet<ComponentId>,
    end: Option<Date>,
) -> Result<Vec<(ManualAssertionV1, Date)>, EngineError> {
    let catalogs = catalogs(state, components.iter().copied())?;
    Ok(manual(state, &catalogs, end)?
        .into_values()
        .flatten()
        .map(|m| (manual_assertion(&m), m.day))
        .collect())
}

/// An anchored balance and the legs it adds to its opening.
type Anchored = (AnchoredBalanceV1, BTreeSet<LegId>);

/// The journal side of `component`'s position on `day`: the legs that
/// `added_legs` takes by effective date from `legs`, the live legs on the
/// account, with an active anchor whose cutoff is on or before `day`,
/// counted and summed in journal sign. The sum is `Unknown` when a live leg
/// on the account has no civil effective date. With that anchor it also
/// returns the anchored balance, the opening converted by the account's
/// normal sign plus the sum, and the legs it adds. Without one it adds
/// `unknown_opening`.
fn journal(
    state: &DomainState,
    legs: &[&FinancialLegV1],
    component: ComponentId,
    catalog: &SetAccountCatalogV1,
    day: Date,
    codes: &mut BTreeSet<MissingInputV1>,
) -> Result<(MovementSummaryV1, Option<Anchored>), EngineError> {
    let account = catalog.account_id;
    let anchored = anchor(state, account, day)?;
    let mut net = Amount::zero(catalog.unit_id);
    let mut counted = BTreeSet::new();
    let opened = anchored.as_ref().map(|(a, _)| a);
    for leg in dependencies::added_legs(legs, opened, DateBasis::Effective, day) {
        net = net.checked_add(&leg.movement, "movement")?;
        counted.insert(leg.id);
    }
    let unmapped = legs
        .iter()
        .any(|leg| civil_date(DateBasis::Effective, &leg.effective, &leg.posting).is_none());
    let net = if unmapped {
        codes.insert(MissingInputV1::MissingDateMapping);
        SourceValue::Unknown
    } else {
        SourceValue::Known(net)
    };
    let summary = MovementSummaryV1 {
        account,
        component,
        count: u32::try_from(counted.len()).map_err(|_| EngineError::precision())?,
        net_movement: net.clone(),
    };
    let Some((anchor, segment)) = anchored else {
        codes.insert(MissingInputV1::UnknownOpening);
        return Ok((summary, None));
    };
    let amount = match net {
        SourceValue::Known(net) => SourceValue::Known(
            journal_sign(catalog.normal_sign, anchor.opening.amount)?
                .checked_add(&net, "movement")?,
        ),
        _ => SourceValue::Unknown,
    };
    let balance = AnchoredBalanceV1 {
        component,
        opening: segment.opening,
        amount,
        through: TemporalValue::Date {
            civil: day,
            original_text: day.to_string(),
        },
        dependencies: vec![anchor.segment.into()],
    };
    Ok((summary, Some((balance, counted))))
}

/// Whether a loan payment on `component` has an unresolved portion and its
/// cash leg is dated after `cutoff` and on or before `day` (C11). A cash leg
/// with no civil effective date may fall in that span, so it counts. A
/// payment whose recognition the owner's resolution reversed no longer
/// counts; its replacement has no unresolved portion.
fn unresolved_payment(
    state: &DomainState,
    component: ComponentId,
    cutoff: Date,
    day: Date,
) -> bool {
    let reversed = state.accounting().map(|index| &index.reversed);
    state.records().of::<LoanPaymentRecordV1>().any(|payment| {
        let Some(cash) = state.records().find(payment.cash.leg_id) else {
            return false;
        };
        payment.loan == component
            && payment.unresolved.is_some()
            && !reversed.is_some_and(|r| r.contains(&payment.recognition))
            && civil_date(DateBasis::Effective, &cash.effective, &cash.posting)
                .is_none_or(|paid| paid > cutoff && paid <= day)
    })
}

/// The freshness label of the selected balance or manual observation
/// `selected`, as of `as_of`, at `evaluated`, in nanoseconds since the Unix
/// epoch, under the governing `thresholds`. The threshold whose source is
/// `key` applies: a balance's connection, or a manual observation's
/// component. A known threshold makes it `Fresh` when even the oldest
/// instant its as-of can mean is within the threshold, and `Stale` when even
/// the newest is beyond it; otherwise the timezone decides, and it is
/// `Unknown`.
pub(crate) fn freshness(
    thresholds: &PolicySettingV1<Vec<FreshnessThresholdV1>>,
    key: FreshnessSourceV1,
    selected: RecordId,
    as_of: &TemporalValue,
    boundary: Boundary,
    evaluated: i128,
) -> FreshnessV1 {
    let (status, seconds) = match thresholds {
        PolicySettingV1::NotSet => (FreshnessStatus::NotAssessed, 0),
        PolicySettingV1::Set {
            value: SourceValue::Known(list),
            ..
        } => match list.iter().find(|t| t.source == key) {
            None => (FreshnessStatus::NotAssessed, 0),
            Some(threshold) => {
                let limit = i128::from(threshold.seconds.0).saturating_mul(NANOS_PER_SECOND);
                let (oldest, newest) = boundary.span();
                let status = if evaluated.saturating_sub(oldest) <= limit {
                    FreshnessStatus::Fresh
                } else if evaluated.saturating_sub(newest) > limit {
                    FreshnessStatus::Stale
                } else {
                    FreshnessStatus::Unknown
                };
                (status, threshold.seconds.0)
            }
        },
        PolicySettingV1::Set { .. } => (FreshnessStatus::Unknown, 0),
    };
    FreshnessV1 {
        source: selected,
        status,
        as_of: as_of.clone(),
        threshold_seconds: Seconds(seconds),
    }
}

/// The unrecorded Balance claim on `component`'s account for a selected
/// balance as of a civil date, as a short entry, when it reports a
/// difference. `legs` are the live legs on the account. A balance whose
/// observation holds another facet is not one a Balance claim compares.
/// Without an anchor at or before the date the claim compares nothing, so it
/// reports none.
fn discrepancy<'s>(
    state: &'s DomainState,
    basis: &ReadBasis,
    component: ComponentId,
    account: AccountId,
    candidate: &Candidate,
    legs: &[&'s FinancialLegV1],
) -> Result<Option<PositionDiscrepancyV1>, EngineError> {
    let Boundary::Date(day) = candidate.boundary else {
        return Ok(None);
    };
    if facets(state, candidate.observation)?.len() != 1 {
        return Ok(None);
    }
    let claim = reconciliation::balance(
        state,
        &ReconciliationRequestV1 {
            kind: ReconciliationKindV1::Balance,
            scope: AccountScope {
                accounts: vec![account],
                components: vec![],
            },
            cutoffs: DateScope {
                start: None,
                end: Some(day),
                basis: DateBasis::Effective,
            },
            evidence: vec![candidate.observation.into()],
            exclusions: vec![],
            basis: basis.clone(),
        },
        Some(legs),
    )?;
    Ok(
        (!claim.differences.is_empty()).then_some(PositionDiscrepancyV1 {
            component,
            observation: candidate.observation,
            claim: claim.id,
            differences: claim.differences,
            reasons: claim.reasons,
        }),
    )
}

/// Each leg on `component`'s account of the `pending` adoptions, dated on or
/// before `day` by its effective date, with the leg ID and its allocated
/// observations as evidence.
fn pending(
    state: &DomainState,
    adoptions: &[ActivityAdoptionV1],
    component: ComponentId,
    account: AccountId,
    day: Date,
) -> Result<Vec<AccountMovementV1>, EngineError> {
    let mut found = Vec::new();
    for leg_id in adoptions.iter().flat_map(|a| &a.legs) {
        let Some(leg) = state.records().find(*leg_id) else {
            return Err(incomplete());
        };
        if leg.account_id != account
            || civil_date(DateBasis::Effective, &leg.effective, &leg.posting)
                .is_none_or(|leg_day| leg_day > day)
        {
            continue;
        }
        found.push(AccountMovementV1 {
            account,
            component,
            amount: leg.movement,
            effective: leg.effective.clone(),
            posting: leg.posting.clone(),
            evidence: std::iter::once(RecordId::from(leg.id))
                .chain(leg.allocations.iter().map(|a| a.observation.into()))
                .collect(),
        });
    }
    Ok(found)
}

/// The coverage of a selected balance's as-of: of the receipts from its
/// source committed through `through` that report an entry containing the
/// as-of, the one committed last, and among one commit's the one with the
/// higher ID, with those entries in its order. An entry contains the as-of
/// when its start is on or before it and its end on or after it, whatever
/// the timezone, by any date basis.
fn coverage(
    state: &DomainState,
    candidate: &Candidate,
    through: CommitSeq,
) -> Option<BalanceCoverageV1> {
    let at = candidate.boundary;
    let contains = |c: &CoverageV1| {
        c.scope
            .start
            .is_none_or(|start| Boundary::Date(start).by(at))
            && c.scope.end.is_none_or(|end| at.by(Boundary::Date(end)))
    };
    state
        .records()
        .receipts_from(&candidate.source)
        .filter_map(|receipt| {
            let commit = state.first_commit(receipt.id).filter(|c| *c <= through)?;
            let entries: Vec<CoverageV1> = receipt
                .reported_coverage
                .iter()
                .filter(|c| contains(c))
                .cloned()
                .collect();
            (!entries.is_empty()).then_some((commit, receipt.id, entries))
        })
        .max_by_key(|(commit, id, _)| (*commit, *id))
        .map(|(_, receipt, entries)| BalanceCoverageV1 {
            observation: candidate.observation,
            receipt,
            entries,
        })
}

/// One position query's response, with what an explanation and the history
/// query read beside it: the requested date, each component's candidate
/// balances and current manual observations, and the transfer pairs between
/// its counted components.
struct Answer<'s> {
    response: PositionResponseV1,
    day: Date,
    candidates: BTreeMap<ComponentId, Vec<Candidate>>,
    observations: BTreeMap<ComponentId, Vec<Manual<'s>>>,
    pairs: Vec<TransferPair>,
}

impl PositionEngine {
    /// The position of each component in `scope` on the requested date,
    /// `basis.effective_scope.end`, at the state's commit.
    pub fn query(
        state: &DomainState,
        basis: &ReadBasis,
        scope: &AccountScope,
    ) -> Result<PositionResponseV1, EngineError> {
        Self::query_traced(state, basis, scope, None)
    }

    /// `query` for a prefix that `trail`, when given, describes. The trail's
    /// unconsumed pending adoptions stand in for the audit of every adoption.
    pub fn query_traced(
        state: &DomainState,
        basis: &ReadBasis,
        scope: &AccountScope,
        trail: Option<&AuditTrail>,
    ) -> Result<PositionResponseV1, EngineError> {
        Self::query_visible(state, basis, scope, None, trail)
    }

    /// `query_traced` as if the household held only the accounts `visible`
    /// holds, when it is given, as `components` and `aggregation::aggregate`
    /// read them: a transfer with a leg on another account is no transfer.
    pub fn query_visible(
        state: &DomainState,
        basis: &ReadBasis,
        scope: &AccountScope,
        visible: Option<&BTreeSet<AccountId>>,
        trail: Option<&AuditTrail>,
    ) -> Result<PositionResponseV1, EngineError> {
        let policy = PolicyEngine::governing(state, requested(state, basis)?)?;
        let components = components(state, scope, visible)?;
        let answer = Self::answer(state, basis, scope, components, visible, trail, &policy)?;
        Ok(answer.response)
    }

    /// `query_traced` with `policy` in place of the policy that governs the
    /// requested date.
    pub(crate) fn query_governed(
        state: &DomainState,
        basis: &ReadBasis,
        scope: &AccountScope,
        trail: Option<&AuditTrail>,
        policy: &GoverningPolicyV1,
    ) -> Result<PositionResponseV1, EngineError> {
        let components = components(state, scope, None)?;
        Ok(Self::answer(state, basis, scope, components, None, trail, policy)?.response)
    }

    /// The pairs of the current transfers between the household's counted
    /// components on `day`, as the position query of every component reads
    /// them at `basis`'s commit and evaluation instant, for a prefix that
    /// `trail`, when given, describes, in revision ID order. With `visible`,
    /// the household holds only those accounts.
    pub(crate) fn transfer_pairs(
        state: &DomainState,
        basis: &ReadBasis,
        day: Date,
        visible: Option<&BTreeSet<AccountId>>,
        trail: Option<&AuditTrail>,
    ) -> Result<Vec<TransferPair>, EngineError> {
        let basis = ReadBasis {
            effective_scope: DateScope {
                start: None,
                end: Some(day),
                basis: DateBasis::Effective,
            },
            ..basis.clone()
        };
        let ids: Vec<ComponentId> = visible_components(state, visible).into_iter().collect();
        let scope = AccountScope {
            accounts: vec![],
            components: ids.clone(),
        };
        let policy = PolicyEngine::governing(state, day)?;
        let components = catalogs(state, ids)?;
        let answer = Self::answer(state, &basis, &scope, components, visible, trail, &policy)?;
        Ok(answer.pairs)
    }

    /// The position of `components`, which `scope` names, under `policy`,
    /// read as `query_visible` describes, with what an explanation reads
    /// beside it.
    fn answer<'s>(
        state: &'s DomainState,
        basis: &ReadBasis,
        scope: &AccountScope,
        components: BTreeMap<ComponentId, SetAccountCatalogV1>,
        visible: Option<&BTreeSet<AccountId>>,
        trail: Option<&AuditTrail>,
        policy: &GoverningPolicyV1,
    ) -> Result<Answer<'s>, EngineError> {
        let day = requested(state, basis)?;
        let priority = priority(policy);
        let evaluated = basis.evaluation_instant.unix_timestamp_nanos();
        let held = RecognitionEngine::pending_traced(state, trail)?;
        let mut codes = BTreeSet::new();
        let until = Some(Boundary::Date(day));
        let mut readings = balances(state, &components, until, visible, &mut codes)?;
        let observations = manual(state, &components, Some(day))?;

        let mut assertions = Vec::new();
        let mut manual_assertions = Vec::new();
        let mut unlisted = Vec::new();
        let mut movements = Vec::new();
        let mut anchored_balance = Vec::new();
        let mut selected = BTreeSet::new();
        let mut labels = Vec::new();
        let mut coverages = Vec::new();
        let mut discrepancies = Vec::new();
        let mut pending_movements = Vec::new();
        let mut found = Vec::new();
        let mut candidates = BTreeMap::new();
        for (component, catalog) in &components {
            let reading = readings.remove(component).unwrap_or_default();
            let legs = dependencies::live_legs_on(state, catalog.account_id)?;
            let (chosen, pool) = match select(&reading.candidates, &priority) {
                Ok(selected) => (Some(selected.clone()), selected),
                Err(conflicting) => {
                    codes.insert(MissingInputV1::Conflict);
                    (None, conflicting)
                }
            };
            let current = observations.get(component).map_or(&[][..], Vec::as_slice);
            let manual_chosen = manual_tier(chosen.as_deref(), current);
            let manual_pool = match &manual_chosen {
                Ok(pool) => pool.clone(),
                Err(pool) => {
                    codes.insert(MissingInputV1::ManualConflict);
                    pool.clone()
                }
            };
            let shown = listing(&reading.balances, &pool);
            let hidden = shown.iter().filter(|s| !**s).count();
            unlisted.push(UnlistedEvidenceV1 {
                component: *component,
                assertions: count(hidden)?,
                manual_assertions: count(current.len().saturating_sub(manual_pool.len()))?,
                // The household's transfers fill this in below.
                ownership_effects: 0,
            });
            // Labels, coverage and discrepancies describe the selection and
            // never change it.
            for candidate in chosen.iter().flatten() {
                labels.push(freshness(
                    &policy.freshness_thresholds,
                    FreshnessSourceV1::Connection(candidate.source.connection_id),
                    candidate.observation.into(),
                    &candidate.as_of,
                    candidate.boundary,
                    evaluated,
                ));
                if let Some(entry) = coverage(state, candidate, basis.through_commit)
                    && coverages.last() != Some(&entry)
                {
                    coverages.push(entry);
                }
                discrepancies.extend(discrepancy(
                    state,
                    basis,
                    *component,
                    catalog.account_id,
                    candidate,
                    &legs,
                )?);
            }
            // A manual observation's threshold names its component (ruling
            // G3 on #33).
            for m in manual_chosen.iter().flatten() {
                labels.push(freshness(
                    &policy.freshness_thresholds,
                    FreshnessSourceV1::Component(*component),
                    m.observation.id.into(),
                    &m.observation.as_of,
                    Boundary::Date(m.day),
                    evaluated,
                ));
            }
            pending_movements.extend(pending(state, &held, *component, catalog.account_id, day)?);
            let (summary, anchored) = journal(state, &legs, *component, catalog, day, &mut codes)?;
            movements.push(summary);
            // The selected source amount, else the selected manual amount,
            // else the anchored balance, each in the source's convention: a
            // liability's is the amount owed.
            let amount = match (chosen, manual_chosen, &anchored) {
                (None, ..) => Found::Missing(OmissionReasonV1::Conflict),
                (Some(chosen), ..) if !chosen.is_empty() => {
                    let ids: BTreeSet<RecordId> =
                        chosen.iter().map(|c| c.observation.into()).collect();
                    selected.extend(ids.iter().copied());
                    Found::Known(
                        chosen[0].amount,
                        ids.into_iter().collect(),
                        Basis::Reported(
                            chosen
                                .iter()
                                .map(|c| (c.source.clone(), c.boundary))
                                .collect(),
                        ),
                    )
                }
                (_, Err(_), _) => Found::Missing(OmissionReasonV1::ManualConflict),
                (_, Ok(manual), _) if !manual.is_empty() => {
                    let ids: BTreeSet<RecordId> =
                        manual.iter().map(|m| m.observation.id.into()).collect();
                    selected.extend(ids.iter().copied());
                    let unknown_share = manual
                        .iter()
                        .any(|m| !matches!(m.observation.ownership_share, SourceValue::Known(_)));
                    Found::Known(
                        manual[0].observation.amount,
                        ids.into_iter().collect(),
                        Basis::Manual {
                            unknown_share,
                            as_of: manual[0].day,
                        },
                    )
                }
                (_, _, None) => Found::Missing(OmissionReasonV1::UnknownOpening),
                (_, _, Some((anchored, counted))) => match anchored.amount {
                    SourceValue::Known(amount) => {
                        let (opening, _) = anchor(state, catalog.account_id, day)?
                            .ok_or_else(|| EngineError::refused("scope").naming(*component))?;
                        // An unresolved payment portion may hide principal
                        // the anchored balance never subtracts (ruling G7 on
                        // #33), so the balance is not counted.
                        if unresolved_payment(state, *component, opening.cutoff, day) {
                            codes.insert(MissingInputV1::UnresolvedLoanPayment);
                            Found::Missing(OmissionReasonV1::UnresolvedLoanPayment)
                        } else {
                            Found::Known(
                                journal_sign(catalog.normal_sign, amount)?,
                                anchored.dependencies.clone(),
                                Basis::Anchored(Box::new(opening), counted.clone()),
                            )
                        }
                    }
                    _ => Found::Missing(OmissionReasonV1::MissingDateMapping),
                },
            };
            found.push((*component, amount));
            assertions.extend(
                reading
                    .balances
                    .into_iter()
                    .zip(shown)
                    .filter_map(|(b, shown)| shown.then_some(b.assertion)),
            );
            manual_assertions.extend(manual_pool.iter().map(|m| manual_assertion(m)));
            anchored_balance.extend(anchored.map(|(balance, _)| balance));
            candidates.insert(*component, reading.candidates);
        }
        let household = aggregation::aggregate(state, policy, day, evaluated, found, visible)?;
        // The response lists a pair whose funds are in flight and counts
        // every other pair under its sending component.
        let mut ownership_effects = Vec::new();
        for pair in &household.pairs {
            match pair.holds {
                Holds::InFlight => ownership_effects.push(pair.effect.clone()),
                Holds::Counted => {
                    if let Some(entry) = unlisted
                        .iter_mut()
                        .find(|u| u.component == pair.effect.sending)
                    {
                        entry.ownership_effects = (entry.ownership_effects.checked_add(1))
                            .ok_or_else(EngineError::precision)?;
                    }
                }
            }
        }
        let response = PositionResponseV1 {
            basis: basis.clone(),
            scope: scope.clone(),
            assertions,
            manual_assertions,
            unlisted,
            movements,
            anchored_balance,
            selected_basis: selected.into_iter().collect(),
            pending: pending_movements,
            freshness: labels,
            coverage: coverages,
            discrepancies,
            missing_inputs: codes.into_iter().collect(),
            aggregate: household.aggregate,
            conversions: household.conversions,
            ownership_effects,
            valuations: household.valuations,
        };
        Ok(Answer {
            response,
            day,
            candidates,
            observations,
            pairs: household.pairs,
        })
    }

    /// The graph behind `component`'s position at `basis`, read as `query`
    /// reads it: the selected or conflicting balances, a selected manual
    /// observation, the anchor and its opening, each rate the aggregate reads
    /// to convert the component's amount, and the policy revisions the query
    /// uses for the component.
    /// It refuses what `query` refuses.
    pub fn explain(
        state: &DomainState,
        basis: &ReadBasis,
        component: ComponentId,
    ) -> Result<ExplanationV1, EngineError> {
        Self::explain_traced(state, basis, component, None)
    }

    /// `explain` for a prefix that `trail`, when given, describes, as
    /// `query_traced` reads it. It reads one query of the component.
    pub fn explain_traced(
        state: &DomainState,
        basis: &ReadBasis,
        component: ComponentId,
        trail: Option<&AuditTrail>,
    ) -> Result<ExplanationV1, EngineError> {
        let scope = AccountScope {
            accounts: vec![],
            components: vec![component],
        };
        let policy = PolicyEngine::governing(state, requested(state, basis)?)?;
        let components = components(state, &scope, None)?;
        let Answer {
            response,
            day,
            mut candidates,
            mut observations,
            ..
        } = Self::answer(state, basis, &scope, components, None, trail, &policy)?;
        let account = CatalogEngine::current(state, component)?.catalog.account_id;
        let candidates = candidates.remove(&component).unwrap_or_default();
        let choice = select(&candidates, &priority(&policy));
        let listed = observations.remove(&component).unwrap_or_default();
        // A manual conflict, like a source conflict, selects nothing.
        let manual_selected = manual_tier(choice.as_deref().ok(), &listed).unwrap_or_default();
        let (selected, conflicting) = match choice {
            Ok(selected) => (selected, Vec::new()),
            Err(conflicting) => (Vec::new(), conflicting),
        };
        let mut graph = Graph::default();
        let roles = selected
            .iter()
            .map(|c| ("selected", c))
            .chain(conflicting.iter().map(|c| ("conflicting", c)));
        for (role, candidate) in roles {
            let summary = format!("{role} balance as of {}", date_of(&candidate.as_of));
            graph.node(
                candidate.observation,
                ExplanationNodeKindV1::Evidence,
                summary,
            );
        }
        for m in &manual_selected {
            let summary = format!("selected manual observation as of {}", m.day);
            graph.node(m.observation.id, ExplanationNodeKindV1::Evidence, summary);
        }
        let picked: Vec<RecordId> = selected
            .iter()
            .map(|c| RecordId::from(c.observation))
            .chain(manual_selected.iter().map(|m| m.observation.id.into()))
            .collect();
        for id in &picked {
            graph.edge(component, *id, ExplanationRelationshipV1::Selected);
        }
        for a in &conflicting {
            for b in &conflicting {
                if a.observation < b.observation && a.amount != b.amount {
                    graph.edge(
                        a.observation,
                        b.observation,
                        ExplanationRelationshipV1::ConflictsWith,
                    );
                }
            }
        }
        if let Some((anchor, segment)) = anchor(state, account, day)? {
            let opening = RecordId::from(segment.opening);
            let cutoff = anchor.cutoff;
            graph.node(
                anchor.segment,
                ExplanationNodeKindV1::Decision,
                format!("accounting segment from cutoff {cutoff}"),
            );
            graph.node(
                opening,
                ExplanationNodeKindV1::Decision,
                format!("opening recognition at cutoff {cutoff}"),
            );
            graph.edge(
                anchor.segment,
                component,
                ExplanationRelationshipV1::Anchors,
            );
            graph.edge(opening, anchor.segment, ExplanationRelationshipV1::Anchors);
        }
        // The rate the aggregate reads for the component, which converts its
        // amount only when it is fresh or not assessed and the product is
        // exact.
        for conversion in response.conversions {
            let summary = format!("rate observed {}", date_of(&conversion.observed));
            graph.node(
                conversion.observation,
                ExplanationNodeKindV1::Evidence,
                summary,
            );
            if conversion.converted.is_some() {
                graph.edge(
                    conversion.observation,
                    component,
                    ExplanationRelationshipV1::Converts,
                );
            }
        }
        // Source priority decides the selection, and the ownership perimeter
        // and reporting currency decide what the aggregate counts. Freshness
        // thresholds label each selected balance.
        for version in [
            version(&policy.source_priority),
            version(&policy.ownership_perimeter),
            version(&policy.reporting_currency),
        ]
        .into_iter()
        .flatten()
        {
            let revision = graph.revision(state, version)?;
            graph.edge(revision, component, ExplanationRelationshipV1::Governs);
        }
        if let Some(version) = version(&policy.freshness_thresholds)
            && !picked.is_empty()
        {
            let revision = graph.revision(state, version)?;
            for id in &picked {
                graph.edge(revision, *id, ExplanationRelationshipV1::Labels);
            }
        }
        Ok(ExplanationV1 {
            basis: basis.clone(),
            roots: vec![component.into()],
            nodes: graph.nodes.into_values().collect(),
            edges: graph
                .edges
                .into_iter()
                .map(|(from, to, relationship)| ExplanationEdgeV1 {
                    from,
                    to,
                    relationship,
                })
                .collect(),
        })
    }
}

/// An explanation's nodes in ID order and its edges in (from, to,
/// relationship) order. A node's first summary stays.
#[derive(Default)]
struct Graph {
    nodes: BTreeMap<RecordId, ExplanationNodeV1>,
    edges: BTreeSet<(RecordId, RecordId, ExplanationRelationshipV1)>,
}

impl Graph {
    fn node(&mut self, id: impl Into<RecordId>, kind: ExplanationNodeKindV1, summary: String) {
        let id = id.into();
        self.nodes
            .entry(id)
            .or_insert(ExplanationNodeV1 { id, kind, summary });
    }

    fn edge(
        &mut self,
        from: impl Into<RecordId>,
        to: impl Into<RecordId>,
        relationship: ExplanationRelationshipV1,
    ) {
        self.edges.insert((from.into(), to.into(), relationship));
    }

    /// Add the dataset policy revision with `version` as a node, and return
    /// its ID. A dataset has one revision family, so a version names one
    /// revision.
    fn revision(&mut self, state: &DomainState, version: u32) -> Result<RecordId, EngineError> {
        let revision = state
            .records()
            .of::<DatasetPolicyRevisionV1>()
            .find(|r| r.version == version)
            .ok_or_else(incomplete)?;
        let from = revision.effective_scope.start.map_or_else(
            || "with no start date".into(),
            |start| format!("from {start}"),
        );
        let summary = format!("policy revision {version} effective {from}");
        self.node(revision.id, ExplanationNodeKindV1::Policy, summary);
        Ok(revision.id.into())
    }
}

/// The version of the revision that sets a governing policy field.
fn version<T>(setting: &PolicySettingV1<T>) -> Option<u32> {
    match setting {
        PolicySettingV1::Set { version, .. } => Some(*version),
        PolicySettingV1::NotSet => None,
    }
}

/// A temporal value's date for a node summary: a civil date, or an instant's
/// UTC date (its offset is always zero). It never repeats the source's
/// original text.
fn date_of(temporal: &TemporalValue) -> String {
    match temporal {
        TemporalValue::Date { civil, .. } => civil.to_string(),
        TemporalValue::Instant { utc, .. } => format!("{} UTC", utc.date()),
        TemporalValue::Unknown { .. } => "an unknown date".into(),
    }
}
