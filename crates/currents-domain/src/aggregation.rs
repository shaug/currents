//! Household aggregation (C09). The aggregate counts each in-perimeter
//! component once, at its exact governing ownership share, in the reporting
//! currency. A component whose amount, share or value is not known is
//! omitted with one named reason and never counts as zero. An amount in
//! another currency converts at a fresh or unassessed dated rate (ruling G3
//! on #32), and each rate the aggregate reads is listed. A brokerage total
//! counts, or its cash and holdings parts do, never both. A position's
//! quantity counts at its value: the quantity times a compatible price,
//! converted like any other amount (ruling G4 on #32). Funds a transfer
//! moves between counted components count once: in flight, they are added,
//! and counted by both balances, they are removed.
use crate::associations::{IdentityEngine, current_heads};
use crate::catalog::{incomplete, unit};
use crate::dependencies::Anchor;
use crate::fx::FxEngine;
use crate::investments::InvestmentEngine;
use crate::investments::quantity::PositionHoldingsV1;
use crate::investments::valuation::{latest, priced, prices};
use crate::policy::{PolicyEngine, dataset};
use crate::position::{Boundary, freshness};
use crate::reconciliation::facets;
use currents_types::{
    amount::Amount,
    associations::{AssociationRevisionV1, RelationshipFacetRoleV1},
    errors::EngineError,
    evidence::{CoverageStatus, ImportReceiptV1, RelationshipKind, SourceIdentityV1},
    ids::{AccountId, ComponentId, FacetId, Fraction, LegId, ObservationId, RecordId, UnitId},
    investments::PositionV1,
    ledger::{AccountClass, AccountComponentV1, FinancialLegV1, UnitDefinition, UnitKind},
    measure::{Money, Quantity},
    policy::{
        FreshnessSourceV1, FreshnessThresholdV1, GoverningPolicyV1, OwnershipV1, PolicySettingV1,
    },
    queries::{
        AggregateComponentV1, AggregateObstructionV1, AggregateOmissionV1, AggregateV1,
        ConversionV1, FreshnessStatus, HoldingQuantitySourceV1, HoldingValuationV1,
        OmissionReasonV1, OwnershipEffectV1,
    },
    state::DomainState,
    time::{Date, DateBasis, SourceValue},
};
use std::collections::{BTreeMap, BTreeSet};

/// A component's amount as the position query found it.
pub(crate) enum Found {
    /// The amount in the component's unit, the records it rests on, and
    /// what it counts.
    Known(Amount, Vec<RecordId>, Basis),
    /// Why the query found no amount.
    Missing(OmissionReasonV1),
}

/// What a known amount counts.
pub(crate) enum Basis {
    /// The selected source balances, each by its source and as-of.
    Reported(Vec<(SourceIdentityV1, Boundary)>),
    /// The selected manual observations, which share the latest as-of
    /// date, `as_of`. They hold a transfer leg effective by that date and
    /// not one effective after it. `unknown_share` holds when one of them
    /// states a share that is not known.
    Manual { unknown_share: bool, as_of: Date },
    /// The anchored balance, which adds these legs to its anchor's opening.
    Anchored(Box<Anchor>, BTreeSet<LegId>),
    /// The quantity a position's recognitions post after its quantity
    /// account's live opening: every live posting on the quantity account
    /// dated on or before the requested date. `recognized` decides a
    /// transfer leg on it from the leg's own recognition and date.
    Recognized,
}

/// The share that governs one component on a date (C09).
pub(crate) enum Governed {
    /// The component counts at this share.
    Share(Fraction),
    /// The governing perimeter is not known.
    Unknown,
    /// The governing perimeter leaves the component's account outside the
    /// household.
    Outside,
}

/// The share that governs `root` on `day`: the governing perimeter's entry
/// for its account, or its catalog share when no revision sets the
/// perimeter.
pub(crate) fn governing_share(
    state: &DomainState,
    root: &AccountComponentV1,
    day: Date,
) -> Result<Governed, EngineError> {
    Ok(perimeter(&PolicyEngine::governing(state, day)?.ownership_perimeter).governs(root))
}

/// Where each component's ownership share comes from on the requested date.
enum Perimeter {
    /// No revision sets the perimeter, so each catalog share applies.
    Catalog,
    /// The governing perimeter is not known.
    Unknown,
    /// The governing perimeter; an account it leaves out is outside the
    /// household.
    Known(BTreeMap<AccountId, Fraction>),
}

/// The reporting currency: the governing value, or the dataset definition's
/// when no revision sets it. `None` when the governing value is not known.
fn reporting_currency(
    state: &DomainState,
    setting: &PolicySettingV1<UnitId>,
) -> Result<Option<UnitId>, EngineError> {
    Ok(match setting {
        PolicySettingV1::NotSet => Some(dataset(state)?.reporting_currency),
        PolicySettingV1::Set {
            value: SourceValue::Known(currency),
            ..
        } => Some(*currency),
        PolicySettingV1::Set { .. } => None,
    })
}

fn perimeter(setting: &PolicySettingV1<Vec<OwnershipV1>>) -> Perimeter {
    match setting {
        PolicySettingV1::NotSet => Perimeter::Catalog,
        PolicySettingV1::Set {
            value: SourceValue::Known(entries),
            ..
        } => Perimeter::Known(entries.iter().map(|e| (e.account_id, e.share)).collect()),
        PolicySettingV1::Set { .. } => Perimeter::Unknown,
    }
}

impl Perimeter {
    fn governs(&self, root: &AccountComponentV1) -> Governed {
        match self {
            Self::Catalog => Governed::Share(root.ownership.share),
            Self::Unknown => Governed::Unknown,
            Self::Known(entries) => entries
                .get(&root.account_id)
                .map_or(Governed::Outside, |share| Governed::Share(*share)),
        }
    }
}

/// `amount` times `share`, exactly, or `None` when no scale up to the limit
/// holds it.
fn owned(amount: Amount, share: Fraction) -> Option<Amount> {
    amount.exact_ratio(share.numerator().into(), share.denominator().into())
}

/// What converts an amount in another currency on the requested date: the
/// date, the evaluation instant in nanoseconds since the Unix epoch, and the
/// governing freshness thresholds.
struct Rates<'a> {
    day: Date,
    evaluated: i128,
    thresholds: &'a PolicySettingV1<Vec<FreshnessThresholdV1>>,
}

/// The conversion of `amount` of `component`, in a currency other than
/// `currency`, with the latest rate for exactly that pair on the requested
/// date, or `None` without such a rate. The rate's threshold is the one for
/// its observation's connection. A `Fresh` or `NotAssessed` rate converts
/// when the product is exact; a `Stale` or `Unknown` one converts nothing.
fn convert(
    state: &DomainState,
    rates: &Rates<'_>,
    component: ComponentId,
    amount: Money,
    currency: UnitId,
) -> Result<Option<ConversionV1>, EngineError> {
    let Some(rate) = FxEngine::rate(state, amount.unit_id(), currency, rates.day)? else {
        return Ok(None);
    };
    let Some(observation) = state.records().find(rate.observation) else {
        return Err(incomplete());
    };
    let boundary = Boundary::of(&rate.observed)
        .ok_or_else(|| EngineError::refused("observed").naming(rate.observation))?;
    let label = freshness(
        rates.thresholds,
        FreshnessSourceV1::Connection(observation.source.connection_id),
        rate.observation.into(),
        &rate.observed,
        boundary,
        rates.evaluated,
    );
    let converted = match label.status {
        FreshnessStatus::Stale | FreshnessStatus::Unknown => None,
        // A product with no decimal form within 18 places converts nothing.
        FreshnessStatus::Fresh | FreshnessStatus::NotAssessed => {
            amount.convert(&rate.rate, "amount").ok()
        }
    };
    Ok(Some(ConversionV1 {
        component,
        amount,
        observation: rate.observation,
        rate: rate.rate,
        observed: rate.observed,
        status: label.status,
        threshold_seconds: label.threshold_seconds,
        converted,
    }))
}

/// A component whose account is a position's quantity account: the
/// position and what it holds on the requested date.
struct Holding<'s> {
    position: &'s PositionV1,
    read: PositionHoldingsV1,
}

/// The holding `root`'s account is, if any, and `found` with the quantity
/// the aggregate values (ruling G4 on #32). A selected balance is in the
/// security's unit and stays. Without a selection or an anchor, the
/// quantity is the recognized quantity when the account has a live opening
/// by `day`. That quantity is not known when a trade by then has a missing
/// quantity side or an unsupported corporate action on the security is in
/// effect.
fn holding<'s>(
    state: &'s DomainState,
    day: Date,
    root: &AccountComponentV1,
    found: Found,
) -> Result<(Found, Option<Holding<'s>>), EngineError> {
    let Some(position) = state
        .records()
        .of::<PositionV1>()
        .find(|p| p.quantity_account == root.account_id)
    else {
        return Ok((found, None));
    };
    let read = InvestmentEngine::holdings(state, position.id, day)?;
    let found = match (found, &read.opening) {
        (Found::Missing(OmissionReasonV1::UnknownOpening), Some(opening)) => {
            if read.missing_quantity.is_empty() && read.unresolved.is_empty() {
                let evidence = vec![opening.recognition.into()];
                Found::Known(read.quantity.amount(), evidence, Basis::Recognized)
            } else {
                Found::Missing(OmissionReasonV1::UnknownQuantity)
            }
        }
        (found, _) => found,
    };
    Ok((found, Some(Holding { position, read })))
}

/// The valuation of `quantity` of `holding`, the amount of `component`,
/// on `day` (ruling G4 on #32), and its value in the price's currency or
/// why it has none. The price is the latest of the security on its quantity
/// basis on or before `day`, in any currency; on one day a price in
/// `currency` wins. Without a price the value is missing, and with prices
/// only on another basis the bases mismatch.
fn valued(
    state: &DomainState,
    (day, currency): (Date, UnitId),
    component: ComponentId,
    quantity: Quantity,
    basis: &Basis,
    holding: &Holding<'_>,
) -> Result<(HoldingValuationV1, Result<Money, OmissionReasonV1>), EngineError> {
    let prices = prices(state, currency, day)?;
    let (compatible, any) = latest(&prices, holding.position.security, holding.read.basis);
    let mut valuation = HoldingValuationV1 {
        component,
        position: holding.position.id,
        quantity,
        source: match basis {
            Basis::Recognized => HoldingQuantitySourceV1::Recognized,
            _ => HoldingQuantitySourceV1::Selected,
        },
        price: any.map(|(_, price)| price.observation),
        value: None,
        remainder: None,
        reported: holding.read.snapshot.as_ref().and_then(|s| s.market_value),
    };
    let Some((_, price)) = compatible else {
        let reason = if any.is_some() {
            OmissionReasonV1::PriceBasisMismatch
        } else {
            OmissionReasonV1::MissingValue
        };
        return Ok((valuation, Err(reason)));
    };
    let (value, remainder) = priced(state, quantity, price)?;
    valuation.price = Some(price.observation);
    valuation.value = Some(value);
    valuation.remainder = Some(remainder);
    Ok((valuation, Ok(value)))
}

/// What one component adds to the total, or why it is omitted, with the
/// conversion and the holding valuation the aggregate reads for it.
struct Contribution {
    count: Result<Money, OmissionReasonV1>,
    conversion: Option<ConversionV1>,
    valuation: Option<HoldingValuationV1>,
}

impl Contribution {
    fn omitted(reason: OmissionReasonV1) -> Self {
        Self {
            count: Err(reason),
            conversion: None,
            valuation: None,
        }
    }
}

/// The signed amount one component adds to the total, or the reason it is
/// omitted, with the valuation of a holding and the conversion of an amount
/// in another currency. A holding counts at its value, and an amount in a
/// security or analytical unit that is no holding has no value. A
/// liability's amount is the positive amount owed, so it subtracts.
fn contribution(
    state: &DomainState,
    rates: &Rates<'_>,
    root: &AccountComponentV1,
    (found, holding): (&Found, Option<&Holding<'_>>),
    share: Option<Fraction>,
    reporting: Option<&UnitDefinition>,
) -> Result<Contribution, EngineError> {
    let Some(share) = share else {
        return Ok(Contribution::omitted(OmissionReasonV1::UnknownOwnership));
    };
    let Some(reporting) = reporting else {
        return Ok(Contribution::omitted(
            OmissionReasonV1::UnknownReportingCurrency,
        ));
    };
    let currency = reporting.id;
    let negate = match root.account_class {
        AccountClass::Asset => false,
        AccountClass::Liability => true,
        AccountClass::Income | AccountClass::Expense | AccountClass::Equity => {
            return Ok(Contribution::omitted(OmissionReasonV1::UnsupportedClass));
        }
    };
    let (amount, basis) = match found {
        Found::Known(amount, _, basis) => (*amount, basis),
        Found::Missing(reason) => return Ok(Contribution::omitted(*reason)),
    };
    let mut valuation = None;
    let defined = unit(state, amount.unit_id())?;
    let money = match (defined.kind, holding) {
        (UnitKind::Currency, _) => Money::of(amount, &defined, "component")?,
        (UnitKind::Security, Some(holding)) => {
            let on = (rates.day, currency);
            let quantity = Quantity::of(amount, &defined, "component")?;
            let (read, value) = valued(state, on, root.id, quantity, basis, holding)?;
            valuation = Some(read);
            match value {
                Ok(value) => value,
                Err(reason) => {
                    return Ok(Contribution {
                        count: Err(reason),
                        conversion: None,
                        valuation,
                    });
                }
            }
        }
        (UnitKind::Security | UnitKind::Analytical, _) => {
            return Ok(Contribution::omitted(OmissionReasonV1::MissingValue));
        }
    };
    let mut conversion = None;
    let money = if money.unit_id() == currency {
        money
    } else {
        let Some(read) = convert(state, rates, root.id, money, currency)? else {
            return Ok(Contribution {
                count: Err(OmissionReasonV1::MissingRate),
                conversion: None,
                valuation,
            });
        };
        let Some(converted) = read.converted else {
            let reason = match read.status {
                FreshnessStatus::Stale | FreshnessStatus::Unknown => OmissionReasonV1::StaleRate,
                FreshnessStatus::Fresh | FreshnessStatus::NotAssessed => {
                    OmissionReasonV1::InexactConversion
                }
            };
            return Ok(Contribution {
                count: Err(reason),
                conversion: Some(read),
                valuation,
            });
        };
        conversion = Some(read);
        converted
    };
    let owned = owned(money.amount(), share)
        .map(|owned| Money::of(owned, reporting, "amount"))
        .transpose()?;
    let count = match owned {
        Some(owned) if negate => Ok(owned.checked_neg()?),
        Some(owned) => Ok(owned),
        None => Err(OmissionReasonV1::InexactShare),
    };
    Ok(Contribution {
        count,
        conversion,
        valuation,
    })
}

/// How one in-perimeter component takes part in the total.
enum Count {
    /// It adds this signed amount.
    Adds(Money),
    /// Its total or its parts count in its place, so it adds nothing.
    Represented,
    /// It is omitted for this reason.
    Omitted(OmissionReasonV1),
}

/// Count each brokerage total or its parts, never both. A total that counts
/// represents its parts. A total that does not count is represented by its
/// parts when every part is in the household and counts. Otherwise the parts
/// that count still count, and the total and its other parts are omitted
/// with `overlap_unresolved`. A part in `hidden` is no part.
fn resolve_overlaps(
    counts: &mut BTreeMap<ComponentId, Count>,
    roots: &[&AccountComponentV1],
    hidden: &BTreeSet<ComponentId>,
) {
    for total in roots {
        let parts: Vec<&ComponentId> = (total.overlapping_components.iter())
            .filter(|p| !hidden.contains(p))
            .collect();
        if parts.is_empty() {
            continue;
        }
        if matches!(counts.get(&total.id), Some(Count::Adds(_))) {
            for part in parts {
                if let Some(count) = counts.get_mut(part) {
                    *count = Count::Represented;
                }
            }
        } else if parts
            .iter()
            .all(|p| matches!(counts.get(p), Some(Count::Adds(_))))
        {
            counts.insert(total.id, Count::Represented);
        } else {
            for id in parts.into_iter().chain([&total.id]) {
                if let Some(count) = counts.get_mut(id)
                    && !matches!(count, Count::Adds(_))
                {
                    *count = Count::Omitted(OmissionReasonV1::OverlapUnresolved);
                }
            }
        }
    }
}

/// Whether a counted amount includes a transfer leg.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Member {
    Excluded,
    Included,
    Unknown,
}

impl Member {
    /// The least and the most of the leg it can include: none or all.
    fn bounds(self) -> (i8, i8) {
        match self {
            Self::Excluded => (0, 0),
            Self::Included => (1, 1),
            Self::Unknown => (0, 1),
        }
    }

    /// One membership for two balances, known only when they agree.
    fn and(self, other: Self) -> Self {
        if self == other { self } else { Self::Unknown }
    }
}

/// One source line allocated to a transfer leg.
struct Line<'a> {
    source: &'a SourceIdentityV1,
    /// Its one reported date, `None` when that date is unknown.
    date: Option<Boundary>,
    /// The observation and facet of a movement facet; `None` for a captured
    /// relationship row.
    facet: Option<(ObservationId, FacetId)>,
}

/// The source lines allocated to `leg`. A line is a movement facet that the
/// leg itself or its association's current revision allocates, or a
/// captured relationship row that the revision allocates, dated by the row.
fn lines<'a>(
    state: &'a DomainState,
    head: &AssociationRevisionV1,
    leg: &FinancialLegV1,
) -> Result<Vec<Line<'a>>, EngineError> {
    let allocated = leg
        .allocations
        .iter()
        .map(|a| (a.observation, a.facet))
        .chain(
            head.allocations
                .iter()
                .filter(|a| a.leg == leg.id)
                .map(|a| (a.source.observation, a.source.facet)),
        );
    let mut found = Vec::new();
    for (observation, facet) in allocated {
        let Some(version) = state.records().find(observation) else {
            return Err(incomplete());
        };
        let date = facets(state, observation)?
            .into_iter()
            .find(|(f, _)| f.lineage_key == facet)
            .and_then(|(f, _)| Boundary::of(&f.temporal));
        found.push(Line {
            source: &version.source,
            date,
            facet: Some((observation, facet)),
        });
    }
    for edge in head.captured_allocations.iter().filter(|e| e.leg == leg.id) {
        let Some(capture) = state.records().find(edge.source.capture) else {
            return Err(incomplete());
        };
        let row = IdentityEngine::retained_facet(state, &edge.source, leg.movement.unit_id())?;
        found.push(Line {
            source: &capture.source,
            date: Boundary::of(&row.effective),
            facet: None,
        });
    }
    Ok(found)
}

/// Coverage from `source` can decide a leg only when the leg has no line or
/// has a line from `source`. A line from another source alone, such as a
/// captured relationship row, never stands for `source`'s own line, so it
/// never shows whether that line exists.
fn decides(lines: &[Line<'_>], source: &SourceIdentityV1) -> bool {
    lines.is_empty() || lines.iter().any(|l| l.source == source)
}

/// A receipt from `source` reports complete posting-date coverage from
/// `leg`'s posting date through `as_of`.
fn covered(
    state: &DomainState,
    source: &SourceIdentityV1,
    leg: &FinancialLegV1,
    as_of: Boundary,
) -> bool {
    let posted = Boundary::of(&leg.posting);
    state.records().of::<ImportReceiptV1>().any(|receipt| {
        &receipt.source == source
            && receipt.reported_coverage.iter().any(|c| {
                c.status == CoverageStatus::Complete
                    && c.scope.basis == DateBasis::Posting
                    && c.scope
                        .start
                        .is_none_or(|start| posted.is_some_and(|p| Boundary::Date(start).by(p)))
                    && c.scope.end.is_none_or(|end| as_of.by(Boundary::Date(end)))
            })
    })
}

/// Whether a counted amount includes `leg` of transfer `head` (ruling G7 on
/// #27). A selected source balance includes it when a line allocated to it
/// from that source is dated on or before the balance's as-of. It excludes
/// it when every such line is dated after the as-of and a receipt from that
/// source reports complete posting-date coverage from the leg's posting date
/// through the as-of, provided that coverage decides the leg. Several
/// selected balances must agree. A leg's own dates are journal dates, not the
/// source's, so they never decide a reported balance. The anchored balance
/// decides as `opened` says, a recognized quantity as `recognized` says,
/// and the selected manual observations as `observed` says. A component
/// that another counts in place of, `None`, has no counted amount to decide
/// from. Anything else is unknown.
fn member(
    state: &DomainState,
    day: Date,
    head: &AssociationRevisionV1,
    leg: &FinancialLegV1,
    basis: Option<&Basis>,
) -> Result<Member, EngineError> {
    let reported = match basis {
        None => return Ok(Member::Unknown),
        Some(Basis::Manual { as_of, .. }) => return Ok(observed(leg, *as_of)),
        Some(Basis::Recognized) => return recognized(state, day, head, leg),
        Some(Basis::Reported(reported)) => reported,
        Some(Basis::Anchored(anchor, legs)) => return opened(state, day, head, leg, anchor, legs),
    };
    let lines = lines(state, head, leg)?;
    let mut joined: Option<Member> = None;
    for (source, as_of) in reported {
        let dates = || lines.iter().filter(|l| l.source == source).map(|l| l.date);
        let each = if dates().any(|d| d.is_some_and(|d| d.by(*as_of))) {
            Member::Included
        } else if dates().all(|d| d.is_some_and(|d| d.after(*as_of)))
            && decides(&lines, source)
            && covered(state, source, leg, *as_of)
        {
            Member::Excluded
        } else {
            Member::Unknown
        };
        joined = Some(joined.map_or(each, |j| j.and(each)));
    }
    Ok(joined.unwrap_or(Member::Unknown))
}

/// Whether manual observations as of `as_of` include `leg` (#576). They
/// include a leg whose effective date is on or before `as_of` and exclude
/// one whose effective date is after it. A leg whose effective date does
/// not compare with `as_of` is unknown.
fn observed(leg: &FinancialLegV1, as_of: Date) -> Member {
    let as_of = Boundary::Date(as_of);
    match Boundary::of(&leg.effective) {
        Some(effective) if effective.after(as_of) => Member::Excluded,
        Some(effective) if effective.by(as_of) => Member::Included,
        _ => Member::Unknown,
    }
}

/// Whether a recognized quantity includes `leg` (#249). The quantity sums
/// every live posting on the quantity account dated on or before `day`, so
/// it excludes a leg whose effective date is after `day`. It includes a leg
/// effective by `day` that a live recognition of transfer `head` posts.
/// Anything else is unknown.
fn recognized(
    state: &DomainState,
    day: Date,
    head: &AssociationRevisionV1,
    leg: &FinancialLegV1,
) -> Result<Member, EngineError> {
    let Some(effective) = Boundary::of(&leg.effective) else {
        return Ok(Member::Unknown);
    };
    if effective.after(Boundary::Date(day)) {
        return Ok(Member::Excluded);
    }
    let reversed = &state.accounting().ok_or_else(incomplete)?.reversed;
    let posted = state
        .records()
        .listing(leg.id)
        .any(|r| head.recognitions.contains(&r.id) && !reversed.contains(&r.id));
    Ok(if posted && effective.by(Boundary::Date(day)) {
        Member::Included
    } else {
        Member::Unknown
    })
}

/// Whether the anchored balance includes `leg` (#190). It includes the legs
/// it adds after the cutoff, `legs`, and adds none after `day`, so it
/// excludes a leg dated after `day`. A leg at or before the cutoff is
/// inside the opening when the opening's `included_activity` names one of
/// its lines. It is outside when the inclusion set is complete and omits
/// it: a receipt from the opening evidence's source reports complete
/// posting-date coverage from the leg's posting date through the cutoff,
/// and that coverage decides the leg. Anything else is unknown.
fn opened(
    state: &DomainState,
    day: Date,
    head: &AssociationRevisionV1,
    leg: &FinancialLegV1,
    anchor: &Anchor,
    legs: &BTreeSet<LegId>,
) -> Result<Member, EngineError> {
    if legs.contains(&leg.id) {
        return Ok(Member::Included);
    }
    let cutoff = Boundary::Date(anchor.cutoff);
    let Some(effective) = Boundary::of(&leg.effective) else {
        return Ok(Member::Unknown);
    };
    if effective.after(Boundary::Date(day)) {
        return Ok(Member::Excluded);
    }
    if !effective.by(cutoff) {
        return Ok(Member::Unknown);
    }
    let lines = lines(state, head, leg)?;
    let named = anchor
        .opening
        .included_activity
        .iter()
        .map(|source| crate::recognition::fact(state, source))
        .collect::<Result<BTreeSet<_>, _>>()?;
    for (observation, facet) in lines.iter().filter_map(|l| l.facet) {
        let (root, _) = crate::recognition::source_root(state, observation)?;
        if named.contains(&(root, facet)) {
            return Ok(Member::Included);
        }
    }
    let Some(balance) = state.records().find(anchor.opening.evidence.observation) else {
        return Err(incomplete());
    };
    Ok(
        if decides(&lines, &balance.source) && covered(state, &balance.source, leg, cutoff) {
            Member::Excluded
        } else {
            Member::Unknown
        },
    )
}

/// A component that counts, or that another counts in place of, by its
/// account. Only a component that counts has a `basis`. `by` is the
/// component whose amount holds its funds: itself, or the total that counts
/// in its place.
struct Counted<'a> {
    component: ComponentId,
    share: Fraction,
    basis: Option<&'a Basis>,
    by: ComponentId,
}

/// A leg that carries a transfer's fee rather than funds moving between
/// accounts: one of its captured allocations has the `Fee` role.
fn fee(
    state: &DomainState,
    head: &AssociationRevisionV1,
    leg: &FinancialLegV1,
) -> Result<bool, EngineError> {
    for edge in head.captured_allocations.iter().filter(|e| e.leg == leg.id) {
        let facet = IdentityEngine::retained_facet(state, &edge.source, leg.movement.unit_id())?;
        if facet.role == RelationshipFacetRoleV1::Fee {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The current revisions of every `Transfer` association family, in
/// revision ID order. With `visible`, a transfer with a leg on another
/// account is no transfer.
pub(crate) fn transfer_heads(
    state: &DomainState,
    visible: Option<&BTreeSet<AccountId>>,
) -> Vec<AssociationRevisionV1> {
    let records = state.records();
    let shown = |id: &LegId| {
        visible.is_none_or(|visible| {
            (records.find(*id)).is_some_and(|leg| visible.contains(&leg.account_id))
        })
    };
    let mut heads: Vec<_> = current_heads(state)
        .into_values()
        .filter(|h| h.kind == RelationshipKind::Transfer && h.legs.iter().all(shown))
        .collect();
    heads.sort_by_key(|h| h.id);
    heads
}

/// The legs of transfer `head` that move funds between accounts: every leg
/// but a fee leg, in the revision's order.
pub(crate) fn moving_legs<'s>(
    state: &'s DomainState,
    head: &AssociationRevisionV1,
) -> Result<Vec<&'s FinancialLegV1>, EngineError> {
    let mut found = Vec::new();
    for id in &head.legs {
        let Some(leg) = state.records().find(*id) else {
            return Err(incomplete());
        };
        if !fee(state, head, leg)? {
            found.push(leg);
        }
    }
    Ok(found)
}

/// What the current transfers between counted components add to the total:
/// the least and the most, or `None` when an amount that matters is not
/// known. For each receiving leg, the sending side's balances include the
/// outflow or not, and the receiving balance includes the receipt or not. An
/// outflow without its receipt adds the receipt, a receipt without its
/// outflow removes it, and agreement adds nothing. The amount is the
/// receiving leg's movement, added at the receiving component's share and
/// removed at the sending components' share, which must be one share. When
/// a sending leg is on a component that does not count, the counted part of
/// the receipt is not known. When a leg on either side is in another
/// currency than `currency`, the amount the counted balances hold is not
/// known either (ruling G8 on #32). Fee legs move no funds between accounts, and
/// funds that stay inside one counted amount adjust nothing. `heads` are the
/// current transfers.
fn transfers(
    state: &DomainState,
    day: Date,
    reporting: &UnitDefinition,
    counted: &BTreeMap<AccountId, Counted<'_>>,
    heads: &[AssociationRevisionV1],
) -> Result<Option<(Money, Money)>, EngineError> {
    let currency = reporting.id;
    let mut low = Money::zero(currency);
    let mut high = low;
    if counted.is_empty() {
        return Ok(Some((low, high)));
    }
    for head in heads {
        let mut sending: Option<Member> = None;
        let mut senders = BTreeSet::new();
        let mut sender_shares = BTreeSet::new();
        // A sending leg on a component that does not count, such as one out
        // of scope, sends funds that no counted amount holds. A sending leg
        // in another currency on a component that counts holds them at the
        // aggregate's rate, not as the receipt's amount.
        let mut unknown_sender = false;
        let mut receiving = Vec::new();
        for leg in moving_legs(state, head)? {
            let Some(c) = counted.get(&leg.account_id) else {
                unknown_sender |= leg.movement.coefficient() < 0;
                continue;
            };
            unknown_sender |= leg.movement.coefficient() < 0 && leg.movement.unit_id() != currency;
            let m = member(state, day, head, leg, c.basis)?;
            match leg.movement.coefficient().signum() {
                -1 => {
                    sending = Some(sending.map_or(m, |s| s.and(m)));
                    senders.insert(c.by);
                    sender_shares.insert(c.share);
                }
                1 => receiving.push((leg, c.share, m, c.by)),
                _ => {}
            }
        }
        let Some(sending) = sending else {
            continue;
        };
        for (leg, share, received, by) in receiving {
            if senders.len() == 1 && senders.contains(&by) {
                continue;
            }
            // Each bound is 0 or 1, so each difference is -1, 0 or 1.
            let (s, r) = (sending.bounds(), received.bounds());
            let (least, most) = (s.0.saturating_sub(r.1), s.1.saturating_sub(r.0));
            if (least, most) == (0, 0) {
                continue;
            }
            let known = leg.movement.unit_id() == currency && !unknown_sender;
            // Funds in flight belong to the receiver; funds counted twice are
            // removed from the sender, whose share counted them.
            let counted_at = |share| {
                owned(leg.movement, share)
                    .filter(|_| known)
                    .map(|owned| Money::of(owned, reporting, "movement"))
                    .transpose()
            };
            let added = counted_at(share)?;
            let removed = match sender_shares.iter().collect::<Vec<_>>()[..] {
                [sender] => counted_at(*sender)?,
                _ => None,
            };
            // Moves `bound` one step in direction `k`, or reports that the
            // amount that step needs is not known.
            let shift = |k: i8, bound: &mut Money| -> Result<bool, EngineError> {
                let step = match k {
                    1 => added,
                    -1 => removed.map(|a| a.checked_neg()).transpose()?,
                    _ => return Ok(true),
                };
                let Some(step) = step else {
                    return Ok(false);
                };
                *bound = bound.checked_add(&step, "movement")?;
                Ok(true)
            };
            if !shift(least, &mut low)? || !shift(most, &mut high)? {
                return Ok(None);
            }
        }
    }
    Ok(Some((low, high)))
}

/// How the two counted amounts of a transfer pair hold it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holds {
    /// One leg is included and the other excluded: the funds are in flight
    /// near the requested date. The position response lists the pair.
    InFlight,
    /// Both legs are included, or at least one is unknown. The position
    /// response counts the pair under its sending component.
    Counted,
}

/// One sending leg and one receiving leg of a current transfer between two
/// counted components at different shares (ruling G5 on #33).
pub(crate) struct TransferPair {
    pub(crate) effect: OwnershipEffectV1,
    pub(crate) sent: LegId,
    pub(crate) received: LegId,
    pub(crate) holds: Holds,
}

/// Every pair of the current transfers between two counted components at
/// different shares, with what the household gained or lost and how the
/// two counted amounts hold it. Each sending leg pairs with each receiving
/// leg on another counted amount. The pair's amount is the receiving leg's
/// movement when the transfer has one sending leg, else the sending leg's
/// outflow when it has one receiving leg; with several of each, pairing
/// would need owned-share allocations, so the transfer has no pair. A pair
/// whose legs are both excluded is left out: no counted amount holds the
/// transfer yet. The pairs never change the total. `heads` are the current
/// transfers.
fn pairs(
    state: &DomainState,
    day: Date,
    currency: UnitId,
    counted: &BTreeMap<AccountId, Counted<'_>>,
    heads: &[AssociationRevisionV1],
) -> Result<Vec<TransferPair>, EngineError> {
    let mut found = Vec::new();
    if counted.is_empty() {
        return Ok(found);
    }
    for head in heads {
        let (sending, receiving): (Vec<_>, Vec<_>) = moving_legs(state, head)?
            .into_iter()
            .filter(|l| l.movement.coefficient() != 0)
            .partition(|l| l.movement.coefficient() < 0);
        for sent in &sending {
            let Some(from) = counted.get(&sent.account_id) else {
                continue;
            };
            for received in &receiving {
                let Some(to) = counted.get(&received.account_id) else {
                    continue;
                };
                if from.by == to.by || from.share == to.share {
                    continue;
                }
                let amount = match (sending.len(), receiving.len()) {
                    (1, _) => received.movement,
                    (_, 1) => sent.movement.checked_neg()?,
                    _ => continue,
                };
                let held = member(state, day, head, sent, from.basis)?;
                let holds = match (held, member(state, day, head, received, to.basis)?) {
                    (Member::Excluded, Member::Excluded) => continue,
                    (Member::Included, Member::Excluded) | (Member::Excluded, Member::Included) => {
                        Holds::InFlight
                    }
                    _ => Holds::Counted,
                };
                // A leg in another currency, which a converted component can
                // now hold, leaves the change unknown (ruling G8 on #32).
                let in_currency = [amount, sent.movement, received.movement]
                    .iter()
                    .all(|a| a.unit_id() == currency);
                let change = match (owned(amount, to.share), owned(amount, from.share)) {
                    (Some(gained), Some(lost)) if in_currency => {
                        SourceValue::Known(gained.checked_add(&lost.checked_neg()?, "movement")?)
                    }
                    _ => SourceValue::Unknown,
                };
                found.push(TransferPair {
                    effect: OwnershipEffectV1 {
                        association: head.id,
                        sending: from.component,
                        receiving: to.component,
                        amount,
                        sending_share: from.share,
                        receiving_share: to.share,
                        household_change: change,
                    },
                    sent: sent.id,
                    received: received.id,
                    holds,
                });
            }
        }
    }
    Ok(found)
}

/// The household aggregate and what it reads besides the components'
/// amounts.
pub(crate) struct Household {
    pub(crate) aggregate: AggregateV1,
    pub(crate) conversions: Vec<ConversionV1>,
    /// The pairs of the transfers between counted components at different
    /// shares, in revision ID order.
    pub(crate) pairs: Vec<TransferPair>,
    pub(crate) valuations: Vec<HoldingValuationV1>,
}

/// The household aggregate of `found` on `day` under the `governing`
/// policy, evaluated at `evaluated` in nanoseconds since the Unix epoch, one
/// entry per component in scope, in component order, with each conversion
/// and holding valuation it reads in component order and the transfers
/// between counted components at different shares. With `visible`, the
/// household holds only those accounts: a total's part on another account
/// is no part, and a transfer with a leg on another account is no transfer.
pub(crate) fn aggregate(
    state: &DomainState,
    governing: &GoverningPolicyV1,
    day: Date,
    evaluated: i128,
    found: Vec<(ComponentId, Found)>,
    visible: Option<&BTreeSet<AccountId>>,
) -> Result<Household, EngineError> {
    let shown = crate::position::visible_components(state, visible);
    let hidden: BTreeSet<ComponentId> = (state.records().of::<AccountComponentV1>())
        .map(|c| c.id)
        .filter(|c| !shown.contains(c))
        .collect();
    let heads = transfer_heads(state, visible);
    let perimeter = perimeter(&governing.ownership_perimeter);
    let currency = reporting_currency(state, &governing.reporting_currency)?;
    // The totals are money in the reporting currency the catalog defines.
    let reporting = currency.map(|c| unit(state, c)).transpose()?;
    let rates = Rates {
        day,
        evaluated,
        thresholds: &governing.freshness_thresholds,
    };
    let mut conversions = Vec::new();
    let mut valuations = Vec::new();
    let mut roots = Vec::new();
    let mut counts = BTreeMap::new();
    let mut components = Vec::new();
    let mut held = Vec::new();
    for (component, found) in found {
        let Some(root) = state.records().find(component) else {
            return Err(EngineError::refused("component").naming(component));
        };
        let (found, holding) = holding(state, day, root, found)?;
        // An owner who states that the share is not known leaves the
        // component out, whatever share governs (ruling G4 on #33).
        let unstated = matches!(
            found,
            Found::Known(
                _,
                _,
                Basis::Manual {
                    unknown_share: true,
                    ..
                }
            )
        );
        let share = match perimeter.governs(root) {
            Governed::Share(share) if !unstated => Some(share),
            Governed::Share(_) | Governed::Unknown => None,
            Governed::Outside => continue,
        };
        let read = (&found, holding.as_ref());
        let contribution = contribution(state, &rates, root, read, share, reporting.as_ref())?;
        conversions.extend(contribution.conversion);
        valuations.extend(contribution.valuation);
        let count = match contribution.count {
            Ok(add) => Count::Adds(add),
            Err(reason) => Count::Omitted(reason),
        };
        let (amount, evidence, basis) = match found {
            Found::Known(amount, evidence, basis) => {
                (SourceValue::Known(amount), evidence, Some(basis))
            }
            Found::Missing(_) => (SourceValue::Unknown, Vec::new(), None),
        };
        roots.push(root);
        counts.insert(component, count);
        held.push((root.account_id, share, basis));
        components.push(AggregateComponentV1 {
            component,
            amount,
            evidence,
        });
    }
    // Without a share or a reporting currency nothing counts, so no total
    // and its parts can both count, and each keeps its own reason.
    if currency.is_some() && !matches!(perimeter, Perimeter::Unknown) {
        resolve_overlaps(&mut counts, &roots, &hidden);
    }
    let mut known = currency.map(Money::zero);
    let mut omitted = Vec::new();
    let mut counted = BTreeMap::new();
    for (c, (account, share, basis)) in components.iter().zip(&held) {
        match counts[&c.component] {
            Count::Adds(add) => {
                known = known.map(|k| k.checked_add(&add, "amount")).transpose()?;
                if let (Some(share), Some(basis)) = (share, basis) {
                    counted.insert(
                        *account,
                        Counted {
                            component: c.component,
                            share: *share,
                            basis: Some(basis),
                            by: c.component,
                        },
                    );
                }
            }
            // Another component counts its funds, so a transfer leg on it
            // still decides the total, though its membership is unknown.
            Count::Represented => {
                let total = roots.iter().find(|t| {
                    t.overlapping_components.contains(&c.component)
                        && matches!(counts.get(&t.id), Some(Count::Adds(_)))
                });
                if let Some(share) = share {
                    counted.insert(
                        *account,
                        Counted {
                            component: c.component,
                            share: *share,
                            basis: None,
                            by: total.map_or(c.component, |t| t.id),
                        },
                    );
                }
            }
            Count::Omitted(reason) => omitted.push(AggregateOmissionV1 {
                component: c.component,
                amount: c.amount.clone(),
                evidence: c.evidence.clone(),
                reason,
            }),
        }
    }
    let mut obstructions: Vec<AggregateObstructionV1> = omitted
        .iter()
        .map(|o| o.reason.into())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let (Some(known), Some(reporting)) = (known, reporting) else {
        // Without a reporting currency, nothing counts, even when the
        // perimeter leaves out every component in scope.
        if components.is_empty() {
            obstructions = vec![AggregateObstructionV1::UnknownReportingCurrency];
        }
        return Ok(Household {
            aggregate: AggregateV1::Indeterminate {
                components,
                obstructions,
            },
            conversions,
            pairs: Vec::new(),
            valuations,
        });
    };
    let pairs = pairs(state, day, reporting.id, &counted, &heads)?;
    let adjusted = transfers(state, day, &reporting, &counted, &heads)?;
    let aggregate = match adjusted {
        Some((low, high)) if omitted.is_empty() => {
            let low = known.checked_add(&low, "amount")?;
            let high = known.checked_add(&high, "amount")?;
            if low == high {
                AggregateV1::Exact(low)
            } else {
                AggregateV1::Range { low, high }
            }
        }
        Some((low, high)) if low == high && omitted.len() < components.len() => {
            AggregateV1::KnownSubtotal {
                known: known.checked_add(&low, "amount")?,
                omitted,
                obstructions,
            }
        }
        // Every component is omitted, so no transfer adjusts anything.
        Some((low, high)) if low == high => AggregateV1::Indeterminate {
            components,
            obstructions,
        },
        // A transfer's alternatives are not one amount beside an omission,
        // or an amount they need is not known.
        _ => {
            obstructions.push(AggregateObstructionV1::TransferMembership);
            obstructions.sort();
            AggregateV1::Indeterminate {
                components,
                obstructions,
            }
        }
    };
    Ok(Household {
        aggregate,
        conversions,
        pairs,
        valuations,
    })
}
