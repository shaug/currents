//! C11 basis: the acquisition lots a position holds on a day, the FIFO or
//! explicitly selected basis of one disposal, the unrealized difference
//! between a position's computed value and its remaining known cost, and the
//! adoption of a disposal's basis or of the lots a security transfer moves.
//! A lot comes from a buy, from the position's opening cohort or from an
//! adopted lot transfer into the position, and a split scales its remaining
//! quantity. A disposal is a sale, the fraction a split pays as cash in lieu
//! or an adopted lot transfer's departure. The reads write nothing. Adoption
//! records the previewed basis and moves its cost out of the carrying
//! amount; a lot transfer moves its known cost to the destination's carrying
//! amount. Basis is analytical cost attribution, never a tax-lot election or
//! an investment return.
use super::InvestmentEngine;
use super::quantity::{
    PositionHoldingsV1, account, day, fresh_id, owner_interpretation, slotted_entry,
};
use super::valuation::{HoldingValueV1, UnknownValueV1, ValuationEngine};
use crate::associations::current_heads;
use crate::catalog::{incomplete, unit, version};
use crate::lookup::Lookup;
use currents_types::rounding::half_even;
use currents_types::*;
pub use currents_types::{LotSelectionV1, RemainderV1, SelectedLotV1};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

pub struct BasisEngine;

/// One acquisition lot on a day. `recognition` is the buy's or the
/// opening's recognition. `quantity` and `cost` are what it acquired;
/// `remaining` is in the security's quantity basis on the read's day. A
/// known buy's cost is the cash it paid, fee included. A buy whose cash side
/// is missing has an unknown cost, and the opening cohort an unknown cost
/// and acquisition date. A lot a transfer moved in keeps its recognition and
/// acquisition date, and its `quantity` and `cost` are what moved. A read
/// result, not a record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LotV1 {
    pub recognition: RecognitionId,
    pub acquired: SourceValue<Date>,
    pub quantity: Quantity,
    pub remaining: Quantity,
    pub cost: SourceValue<Money>,
    pub remaining_cost: SourceValue<Money>,
}

/// The part of a sale that known lots cover: its quantity, their cost and
/// the remainder of that cost's rounding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownPartV1 {
    pub quantity: Quantity,
    pub carrying_cost: Money,
    pub remainder: RemainderV1,
}

/// Why a sale has no known basis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnknownBasisV1 {
    /// FIFO takes only lots of unknown cost.
    UnknownCost,
    /// The lots acquired by the sale's date do not cover its quantity, or
    /// an earlier sale's lots did not cover that sale.
    NoLot,
    /// The sale's cash side is missing.
    MissingCash,
    /// A trade of the position by the sale's date has a missing quantity
    /// side.
    MissingQuantity,
    /// A split by the disposal's date leaves a lot's remaining quantity
    /// with no decimal form within 18 places.
    Split,
    /// An unsupported corporate action on the security, such as a merger,
    /// is effective on or before the sale's date.
    UnresolvedAction(CorporateActionId),
    /// A recognition other than the position's trades, opening and live lot
    /// transfers, such as a transfer whose lots are not yet adopted, posts to
    /// the quantity account by the sale's date.
    Transfer,
}

/// The basis of one sale. `gross_gain` is gross proceeds minus
/// `carrying_cost`, `fees` the trade's fee, and `net_result` the gross gain
/// minus fees. A partly known sale reports no gain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BasisResultV1 {
    Known {
        carrying_cost: Money,
        gross_gain: Money,
        fees: Money,
        net_result: Money,
        remainder: RemainderV1,
    },
    Partial {
        known: KnownPartV1,
        unknown_quantity: Quantity,
    },
    Unknown {
        reason: UnknownBasisV1,
    },
}

/// Why a position has no unrealized difference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnrealizedGapV1 {
    /// The position has no computed value.
    NoValue(UnknownValueV1),
    /// The lots do not account for the quantity the position holds.
    UntracedQuantity,
    /// A remaining lot has an unknown cost.
    UnknownCost,
}

/// A position's computed value, the remaining known cost of its lots and
/// their difference. A read result, not a record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnrealizedV1 {
    Known {
        value: Money,
        remaining_cost: Money,
        difference: Money,
    },
    Unavailable {
        reason: UnrealizedGapV1,
    },
}

/// A lot, the first day a disposal may take it, and its FIFO order.
#[derive(Clone)]
struct Held {
    lot: LotV1,
    available: Date,
    order: (Option<Date>, RecognitionId),
}

/// What a disposal is, in its order on one day: a split's cash in lieu,
/// then the day's sales, then a lot transfer's departure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    CashInLieu,
    Sale,
    Departure,
}

/// The order of a disposal among its position's: its day, its kind, then
/// its record ID.
type Order = (Date, Kind, RecordId);

/// One live disposal: its kind, its record (the sale's trade, the cash in
/// lieu's event or the lot transfer, so a record of any of those kinds), its
/// day, the quantity it takes and the lot shares its live adopted basis or
/// lot transfer records, if any.
struct Disposal<'a> {
    kind: Kind,
    id: RecordId,
    day: Date,
    sold: Quantity,
    shares: Option<&'a [LotShareV1]>,
}

impl Disposal<'_> {
    fn order(&self) -> Order {
        (self.day, self.kind, self.id)
    }
}

/// A split's day and ratio.
struct Ratio {
    day: Date,
    numerator: i64,
    denominator: i64,
}

/// A position's lots, splits and live disposals by a day, before any
/// disposal consumes a lot, with what it holds then and the recognitions of
/// its split adjustments and of its live lot transfers' legs.
struct Inventory<'a> {
    position: &'a PositionV1,
    currency: UnitDefinition,
    holdings: PositionHoldingsV1,
    lots: Vec<Held>,
    splits: Vec<Ratio>,
    adjustments: Vec<RecognitionId>,
    moves: Vec<RecognitionId>,
    disposals: Vec<Disposal<'a>>,
}

/// What one sale takes: the quantity known lots cover, their cost and its
/// rounding remainder, the quantity unknown lots cover, each lot's share,
/// and whether the lots fall short.
struct Taken {
    known: Quantity,
    cost: Money,
    remainder: RemainderV1,
    unknown: Quantity,
    shares: Vec<LotShareV1>,
    short: bool,
}

/// The leg a known side names.
fn leg<'a>(
    state: &'a DomainState,
    side: &SourceValue<AdoptedFacetV1>,
) -> Result<Option<&'a FinancialLegV1>, EngineError> {
    let SourceValue::Known(facet) = side else {
        return Ok(None);
    };
    match state.records.get(&facet.leg_id.into()) {
        Some(AuthoritativeRecordV1::FinancialLeg(leg)) => Ok(Some(leg)),
        _ => Err(incomplete()),
    }
}

/// Each trade of `position` whose recognition is not reversed.
fn trades<'a>(
    state: &'a DomainState,
    index: &'a AccountingIndexV1,
    position: PositionId,
) -> impl Iterator<Item = &'a TradeV1> {
    state
        .records
        .values()
        .filter_map(move |record| match record {
            AuthoritativeRecordV1::Trade(t)
                if t.position == position && !index.reversed.contains(&t.recognition) =>
            {
                Some(t)
            }
            _ => None,
        })
}

/// Each disposal basis whose recognition is not reversed, by its disposal.
fn adoptions<'a>(
    state: &'a DomainState,
    index: &AccountingIndexV1,
) -> BTreeMap<DisposalV1, &'a DisposalBasisV1> {
    state
        .records
        .values()
        .filter_map(|record| match record {
            AuthoritativeRecordV1::DisposalBasis(b) if !index.reversed.contains(&b.recognition) => {
                Some((b.disposal, b))
            }
            _ => None,
        })
        .collect()
}

/// The corporate action and cash in lieu that `found` picks, if any.
fn cash_in_lieu(
    state: &DomainState,
    found: impl Fn(&CashInLieuV1) -> bool,
) -> Option<(&CorporateActionV1, &CashInLieuV1)> {
    state.records.values().find_map(|record| match record {
        AuthoritativeRecordV1::CorporateAction(
            action @ CorporateActionV1 {
                terms: CorporateActionTermsV1::Split(split),
                ..
            },
        ) => split
            .cash_in_lieu
            .iter()
            .find(|paid| found(paid))
            .map(|paid| (action, paid)),
        _ => None,
    })
}

/// Whether a disposal basis or a lot transfer names `recognition`.
/// Corrections and segment replacements refuse such a recognition; only a
/// trade or split correction reverses it, as a dependent allocation.
pub(crate) fn allocates(state: &DomainState, recognition: &RecognitionV1) -> bool {
    state.records.values().any(|record| match record {
        AuthoritativeRecordV1::DisposalBasis(b) => b.recognition == recognition.id,
        AuthoritativeRecordV1::LotTransfer(t) => t.recognition == Some(recognition.id),
        _ => false,
    })
}

/// Each lot transfer that no committed result invalidated. A trade
/// correction invalidates each one it reverses.
fn transfers(state: &DomainState) -> impl Iterator<Item = &LotTransferV1> {
    state.records.values().filter_map(|record| match record {
        AuthoritativeRecordV1::LotTransfer(t) if !state.invalidated.contains(&t.id.into()) => {
            Some(t)
        }
        _ => None,
    })
}

/// Whether a live lot transfer names the transfer family `root`. A revision
/// of that family is refused (ruling G5 on #31).
pub(crate) fn moves_lots_of(state: &DomainState, root: AssociationId) -> bool {
    transfers(state).any(|t| t.family == root)
}

/// The day `recognition` posts to `account`.
fn posted_day(
    state: &DomainState,
    recognition: RecognitionId,
    account: AccountId,
) -> Result<Date, EngineError> {
    let Some(AuthoritativeRecordV1::Recognition(r)) = state.records.get(&recognition.into()) else {
        return Err(incomplete());
    };
    let posting = r.postings.iter().find(|p| p.account_id == account);
    day(&posting
        .ok_or_else(|| EngineError::refused("postings").naming(recognition))?
        .effective)
}

/// The departure and arrival days of `moved`.
fn transit(state: &DomainState, moved: &LotTransferV1) -> Result<(Date, Date), EngineError> {
    let quantity = |position: PositionId| match state.records.get(&position.into()) {
        Some(AuthoritativeRecordV1::Position(p)) => Ok(p.quantity_account),
        _ => Err(incomplete()),
    };
    Ok((
        posted_day(state, moved.departure, quantity(moved.source)?)?,
        posted_day(state, moved.arrival, quantity(moved.destination)?)?,
    ))
}

/// The acquisition date of the lot named `lot`: its buy's quantity day, or
/// `Unknown` for an opening cohort.
fn acquired(state: &DomainState, lot: RecognitionId) -> Result<SourceValue<Date>, EngineError> {
    let bought = state.records.values().find_map(|record| match record {
        AuthoritativeRecordV1::Trade(t) if t.recognition == lot => Some(t),
        _ => None,
    });
    match bought {
        Some(trade) => {
            let quantity = leg(state, &trade.quantity)?
                .ok_or_else(|| EngineError::refused("quantity").naming(trade.id))?;
            Ok(SourceValue::Known(day(&quantity.effective)?))
        }
        None => Ok(SourceValue::Unknown),
    }
}

/// Whether `recognition` posts to a carrying, disposal-clearing or
/// realized-gain account. Replay requires a plan to emit such a recognition.
/// An account with no component or no complete catalog has no role, so a
/// posting to it does not count.
pub(crate) fn moves_basis(
    lookup: &Lookup,
    recognition: &RecognitionV1,
) -> Result<bool, EngineError> {
    for posting in &recognition.postings {
        let component = match lookup.components(posting.account_id) {
            [] => continue,
            [component] => component,
            _ => return Err(EngineError::refused("postings").naming(recognition.id)),
        };
        let Some(catalog) = lookup.latest(component.id)? else {
            continue;
        };
        if let AccountOriginV1::Internal(control) = catalog.origin
            && matches!(
                control.role,
                ControlRoleV1::InvestmentCarrying
                    | ControlRoleV1::DisposalClearing
                    | ControlRoleV1::RealizedGain
            )
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn gcd(mut a: i128, mut b: i128) -> Result<i128, EngineError> {
    while b != 0 {
        let rest = a.checked_rem(b).ok_or_else(EngineError::precision)?;
        a = b;
        b = rest;
    }
    a.checked_abs().ok_or_else(EngineError::precision)
}

/// `cost × part ÷ whole` rounded half to even to `exponent`, and the exact
/// difference as a fraction of the minor unit. `whole` is positive.
fn share(
    cost: &Money,
    part: &Quantity,
    whole: &Quantity,
    exponent: u8,
) -> Result<(Money, RemainderV1), EngineError> {
    let precision = EngineError::precision;
    let (part, whole) = (part.amount(), whole.amount());
    let scale = part.scale.max(whole.scale);
    let part = part.checked_rescale(scale)?.coefficient;
    let whole = whole.checked_rescale(scale)?.coefficient;
    let minor = cost.amount().checked_rescale(exponent)?.coefficient;
    let product = minor.checked_mul(part).ok_or_else(precision)?;
    let rounded = half_even(product, whole)?;
    let rest = rounded
        .checked_mul(whole)
        .and_then(|r| product.checked_sub(r))
        .ok_or_else(precision)?;
    let common = gcd(rest, whole)?;
    let lowest = |value: i128| {
        value
            .checked_div(common)
            .and_then(|v| i64::try_from(v).ok())
            .ok_or_else(precision)
    };
    let remainder = RemainderV1 {
        numerator: lowest(rest)?,
        denominator: lowest(whole)?,
    };
    Ok((
        Money::new(rounded, exponent, cost.unit_id())?.normalized()?,
        remainder,
    ))
}

/// `a + b`, in lowest terms.
fn plus(a: &RemainderV1, b: &RemainderV1) -> Result<RemainderV1, EngineError> {
    let precision = EngineError::precision;
    let (an, ad) = (i128::from(a.numerator), i128::from(a.denominator));
    let (bn, bd) = (i128::from(b.numerator), i128::from(b.denominator));
    let numerator = an
        .checked_mul(bd)
        .zip(bn.checked_mul(ad))
        .and_then(|(x, y)| x.checked_add(y))
        .ok_or_else(precision)?;
    let denominator = ad.checked_mul(bd).ok_or_else(precision)?;
    let common = gcd(numerator, denominator)?;
    let lowest = |value: i128| {
        value
            .checked_div(common)
            .and_then(|v| i64::try_from(v).ok())
            .ok_or_else(precision)
    };
    Ok(RemainderV1 {
        numerator: lowest(numerator)?,
        denominator: lowest(denominator)?,
    })
}

/// Nothing taken yet, in `sold`'s unit and the carrying currency.
fn nothing(sold: &Quantity, currency: &UnitDefinition) -> Taken {
    let none = Quantity::zero(sold.unit_id());
    Taken {
        known: none,
        cost: Money::zero(currency.id),
        remainder: RemainderV1::ZERO,
        unknown: none,
        shares: Vec::new(),
        short: false,
    }
}

/// Take `part` of `lot`, which is positive and at most what remains. A take
/// that empties the lot gives its exact remaining cost; a partial take gives
/// its share, rounded, and adds the rounding remainder to `taken`.
fn take_part(
    lot: &mut LotV1,
    part: Quantity,
    taken: &mut Taken,
    currency: &UnitDefinition,
) -> Result<(), EngineError> {
    let empties = part.checked_cmp(&lot.remaining)? == Ordering::Equal;
    let mut remainder = RemainderV1::ZERO;
    let cost = if let SourceValue::Known(remaining_cost) = lot.remaining_cost {
        let cost = if empties {
            remaining_cost
        } else {
            let (cost, rest) = share(&remaining_cost, &part, &lot.remaining, currency.exponent)?;
            taken.remainder = plus(&taken.remainder, &rest)?;
            remainder = rest;
            cost
        };
        lot.remaining_cost = SourceValue::Known(remaining_cost.checked_sub(&cost)?.normalized()?);
        taken.cost = taken.cost.checked_add(&cost)?.normalized()?;
        taken.known = taken.known.checked_add(&part)?.normalized()?;
        SourceValue::Known(cost)
    } else {
        taken.unknown = taken.unknown.checked_add(&part)?.normalized()?;
        SourceValue::Unknown
    };
    taken.shares.push(LotShareV1 {
        lot: lot.recognition,
        quantity: part,
        cost,
        remainder,
    });
    lot.remaining = lot.remaining.checked_sub(&part)?.normalized()?;
    Ok(())
}

/// Consume `sold` from `lots` in FIFO order, taking only lots available by
/// `on`.
fn take(
    lots: &mut [Held],
    on: Date,
    sold: Quantity,
    currency: &UnitDefinition,
) -> Result<Taken, EngineError> {
    let mut taken = nothing(&sold, currency);
    let mut need = sold.normalized()?;
    for held in lots.iter_mut().filter(|h| h.available <= on) {
        if need.signum() == 0 {
            break;
        }
        let lot = &mut held.lot;
        if lot.remaining.signum() == 0 {
            continue;
        }
        let part = if need.checked_cmp(&lot.remaining)? == Ordering::Less {
            need
        } else {
            lot.remaining
        };
        take_part(lot, part, &mut taken, currency)?;
        need = need.checked_sub(&part)?.normalized()?;
    }
    taken.short = need.signum() != 0;
    Ok(taken)
}

/// Take from each lot an explicit selection names the quantity it names, in
/// its order. Refuses a lot that is not one of `lots` available by `on`, a
/// lot of unknown acquisition date, a lot named twice, a quantity that is
/// not positive or exceeds what the lot has left, and a total other than
/// `sold`.
fn pick(
    lots: &mut [Held],
    on: Date,
    sold: Quantity,
    chosen: &[SelectedLotV1],
    currency: &UnitDefinition,
) -> Result<Taken, EngineError> {
    let mut taken = nothing(&sold, currency);
    let mut total = Quantity::zero(sold.unit_id());
    let mut named = BTreeSet::new();
    for choice in chosen {
        let held = lots
            .iter_mut()
            .find(|h| h.lot.recognition == choice.lot && h.available <= on)
            .ok_or_else(|| EngineError::refused("selection.acquisitions").naming(choice.lot))?;
        let lot = &mut held.lot;
        if !named.insert(choice.lot)
            || matches!(lot.acquired, SourceValue::Unknown)
            || choice.quantity.unit_id() != sold.unit_id()
            || choice.quantity.signum() <= 0
            || choice.quantity.checked_cmp(&lot.remaining)? == Ordering::Greater
        {
            return Err(EngineError::refused("selection.acquisitions").naming(choice.lot));
        }
        let part = choice.quantity.normalized()?;
        take_part(lot, part, &mut taken, currency)?;
        total = total.checked_add(&part)?;
    }
    if total.checked_cmp(&sold)? != Ordering::Equal {
        return Err(EngineError::refused("selection.acquisitions"));
    }
    Ok(taken)
}

/// Take each share an adopted basis records from its lot.
fn apply(lots: &mut [Held], shares: &[LotShareV1]) -> Result<(), EngineError> {
    for share in shares {
        let lot = &mut lots
            .iter_mut()
            .find(|held| held.lot.recognition == share.lot)
            .ok_or_else(|| EngineError::refused("shares").naming(share.lot))?
            .lot;
        if share.quantity.signum() <= 0
            || share.quantity.checked_cmp(&lot.remaining)? == Ordering::Greater
        {
            return Err(EngineError::refused("shares").naming(share.lot));
        }
        lot.remaining_cost = match (&lot.remaining_cost, &share.cost) {
            (SourceValue::Known(left), SourceValue::Known(cost)) => {
                SourceValue::Known(left.checked_sub(cost)?.normalized()?)
            }
            (SourceValue::Unknown, SourceValue::Unknown) => SourceValue::Unknown,
            _ => return Err(EngineError::refused("shares").naming(share.lot)),
        };
        lot.remaining = lot.remaining.checked_sub(&share.quantity)?.normalized()?;
    }
    Ok(())
}

/// Multiply the remaining quantity of each lot acquired before `split`'s
/// day by its ratio, exactly. Whether every product has a decimal form
/// within 18 places; the read never rounds.
fn scale(lots: &mut [Held], split: &Ratio) -> Result<bool, EngineError> {
    let (n, d) = (i128::from(split.numerator), i128::from(split.denominator));
    for held in lots.iter_mut().filter(|h| h.available < split.day) {
        let remaining = held.lot.remaining.amount();
        let Some(exact) = (0..=18).find_map(|places| remaining.checked_ratio(n, d, places).ok())
        else {
            return Ok(false);
        };
        held.lot.remaining = Quantity::from(exact).normalized()?;
    }
    Ok(true)
}

/// The lots, splits and live disposals of `position` by `through`. Lots
/// are in FIFO order, splits by day and disposals in their order.
fn inventory(
    state: &DomainState,
    position: PositionId,
    through: Date,
) -> Result<Inventory<'_>, EngineError> {
    let holdings = InvestmentEngine::holdings(state, position, through)?;
    let index = state.accounting.as_ref().ok_or_else(incomplete)?;
    let Some(AuthoritativeRecordV1::Position(p)) = state.records.get(&position.into()) else {
        return Err(incomplete());
    };
    let currency = unit(state, account(state, p.carrying_account)?.0.unit_id)?;
    let adopted = adoptions(state, index);
    let mut lots = Vec::new();
    if let Some(opening) = &holdings.opening
        && opening.quantity.signum() > 0
    {
        lots.push(Held {
            lot: LotV1 {
                recognition: opening.recognition,
                acquired: SourceValue::Unknown,
                quantity: opening.quantity,
                remaining: opening.quantity,
                cost: SourceValue::Unknown,
                remaining_cost: SourceValue::Unknown,
            },
            available: opening.cutoff,
            order: (None, opening.recognition),
        });
    }
    let mut disposals = Vec::new();
    let mut splits = Vec::new();
    let mut adjustments = Vec::new();
    // A split that a correction retired no longer counts.
    for action in super::actions::actions(state) {
        let CorporateActionTermsV1::Split(split) = &action.terms else {
            continue;
        };
        let on = day(&action.effective)?;
        if action.security != p.security || on > through {
            continue;
        }
        splits.push(Ratio {
            day: on,
            numerator: split.split.numerator,
            denominator: split.split.denominator,
        });
        let own = split.adjustments.iter().filter(|a| a.position == position);
        adjustments.extend(own.map(|a| a.recognition));
        for paid in split.cash_in_lieu.iter().filter(|c| c.position == position) {
            disposals.push(Disposal {
                kind: Kind::CashInLieu,
                id: paid.event_id.into(),
                day: on,
                sold: paid.fraction.normalized()?,
                shares: adopted
                    .get(&DisposalV1::CashInLieu(paid.event_id))
                    .map(|b| b.shares.as_slice()),
            });
        }
    }
    for trade in trades(state, index, position) {
        let Some(quantity) = leg(state, &trade.quantity)? else {
            continue;
        };
        let on = day(&quantity.effective)?;
        if on > through {
            continue;
        }
        let movement = Quantity::from(quantity.movement).normalized()?;
        match trade.side {
            TradeSideV1::Buy => {
                let cost = match leg(state, &trade.cash)? {
                    Some(cash) => {
                        SourceValue::Known(Money::from(cash.movement).checked_neg()?.normalized()?)
                    }
                    None => SourceValue::Unknown,
                };
                lots.push(Held {
                    lot: LotV1 {
                        recognition: trade.recognition,
                        acquired: SourceValue::Known(on),
                        quantity: movement,
                        remaining: movement,
                        cost: cost.clone(),
                        remaining_cost: cost,
                    },
                    available: on,
                    order: (Some(on), trade.recognition),
                });
            }
            TradeSideV1::Sell => disposals.push(Disposal {
                kind: Kind::Sale,
                id: trade.id.into(),
                day: on,
                sold: movement.checked_neg()?,
                shares: adopted
                    .get(&DisposalV1::Sale(trade.id))
                    .map(|b| b.shares.as_slice()),
            }),
        }
    }
    // A live lot transfer's departure takes the shares it records, and its
    // arrival adds them as lots that keep their acquisition date, available
    // from that day.
    let mut moves = Vec::new();
    for moved in transfers(state) {
        if moved.source != position && moved.destination != position {
            continue;
        }
        moves.extend([moved.departure, moved.arrival]);
        let (departure, arrival) = transit(state, moved)?;
        if moved.source == position && departure <= through {
            let mut sold = Quantity::zero(holdings.quantity.unit_id());
            for share in &moved.shares {
                sold = sold.checked_add(&share.quantity)?;
            }
            disposals.push(Disposal {
                kind: Kind::Departure,
                id: moved.id.into(),
                day: departure,
                sold: sold.normalized()?,
                shares: Some(&moved.shares),
            });
        }
        if moved.destination == position && arrival <= through {
            for share in &moved.shares {
                let acquired = acquired(state, share.lot)?;
                let first = match acquired {
                    SourceValue::Known(on) => Some(on),
                    _ => None,
                };
                lots.push(Held {
                    lot: LotV1 {
                        recognition: share.lot,
                        acquired,
                        quantity: share.quantity,
                        remaining: share.quantity,
                        cost: share.cost.clone(),
                        remaining_cost: share.cost.clone(),
                    },
                    available: arrival,
                    order: (first, share.lot),
                });
            }
        }
    }
    lots.sort_by_key(|held| held.order);
    splits.sort_by_key(|split| split.day);
    disposals.sort_by_key(Disposal::order);
    Ok(Inventory {
        position: p,
        currency,
        holdings,
        lots,
        splits,
        adjustments,
        moves,
        disposals,
    })
}

/// Whether a live recognition other than the position's trades, opening,
/// split adjustments, live lot transfers' legs and `moving` posts to its
/// quantity account by `through`.
fn untraced(
    state: &DomainState,
    inventory: &Inventory,
    through: Date,
    moving: Option<RecognitionId>,
) -> Result<bool, EngineError> {
    let index = state.accounting.as_ref().ok_or_else(incomplete)?;
    let p = inventory.position;
    let mut traced: BTreeSet<RecognitionId> =
        trades(state, index, p.id).map(|t| t.recognition).collect();
    traced.extend(inventory.holdings.opening.iter().map(|o| o.recognition));
    traced.extend(inventory.adjustments.iter().copied());
    traced.extend(inventory.moves.iter().copied());
    traced.extend(moving);
    for (id, entries) in &index.recognitions {
        if index.reversed.contains(id) || traced.contains(id) {
            continue;
        }
        for posting in entries.iter().flat_map(|e| &e.postings) {
            let posting = &posting.original;
            if posting.account_id == p.quantity_account && day(&posting.effective)? <= through {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// The lots of `inventory` after its disposals, or `None` when a split
/// leaves a remaining quantity with no decimal form within 18 places. Each
/// split scales the lots after the disposals before its day. Between
/// splits, each adopted disposal and lot transfer departure takes the
/// shares its record holds, then each other disposal consumes in order, FIFO
/// unless `chosen` names its record and the lots it selects. A cash in lieu
/// with no adopted basis consumes FIFO too when `unadopted_cash` is set, as
/// it does for a preview, and otherwise takes nothing. Calls `each` with
/// every disposal with no recorded shares that consumes, and what it takes.
fn consume<'a>(
    inventory: &Inventory<'a>,
    chosen: Option<(RecordId, &[SelectedLotV1])>,
    unadopted_cash: bool,
    mut each: impl FnMut(&Disposal<'a>, Taken) -> Result<(), EngineError>,
) -> Result<Option<Vec<Held>>, EngineError> {
    let mut lots = inventory.lots.clone();
    let mut rest = inventory.disposals.as_slice();
    for split in inventory.splits.iter().map(Some).chain([None]) {
        let before = split.map_or(rest.len(), |s| {
            rest.iter().take_while(|d| d.day < s.day).count()
        });
        let (now, later) = rest.split_at(before);
        rest = later;
        for shares in now.iter().filter_map(|disposal| disposal.shares) {
            apply(&mut lots, shares)?;
        }
        let consumes =
            |d: &&Disposal| d.shares.is_none() && (d.kind != Kind::CashInLieu || unadopted_cash);
        for disposal in now.iter().filter(consumes) {
            let (day, sold, currency) = (disposal.day, disposal.sold, &inventory.currency);
            let taken = match chosen {
                Some((trade, selected)) if trade == disposal.id => {
                    pick(&mut lots, day, sold, selected, currency)?
                }
                _ => take(&mut lots, day, sold, currency)?,
            };
            each(disposal, taken)?;
        }
        if let Some(split) = split
            && !scale(&mut lots, split)?
        {
            return Ok(None);
        }
    }
    Ok(Some(lots))
}

/// The read result an adopted basis records. Its remainder is the sum of
/// its known shares' remainders.
fn adopted_result(basis: &DisposalBasisV1) -> Result<BasisResultV1, EngineError> {
    let mut remainder = RemainderV1::ZERO;
    for share in &basis.shares {
        if let SourceValue::Known(_) = share.cost {
            remainder = plus(&remainder, &share.remainder)?;
        }
    }
    Ok(match &basis.result {
        DisposalResultV1::Known(k) => BasisResultV1::Known {
            carrying_cost: k.carrying_cost,
            gross_gain: k.gross_gain,
            fees: k.fees,
            net_result: k.net_result,
            remainder,
        },
        DisposalResultV1::Partial(p) => BasisResultV1::Partial {
            known: KnownPartV1 {
                quantity: p.quantity,
                carrying_cost: p.carrying_cost,
                remainder,
            },
            unknown_quantity: p.unknown_quantity,
        },
    })
}

/// A disposal's preview and the share each lot gives it.
struct Preview {
    result: BasisResultV1,
    shares: Vec<LotShareV1>,
}

/// One live disposal a leg names: the disposal (the sale's trade or the cash
/// in lieu's event), position, order, cash leg if known, fee and the
/// recognition that posted its proceeds to disposal clearing.
struct Target<'a> {
    id: DisposalV1,
    position: PositionId,
    order: Order,
    cash: Option<&'a FinancialLegV1>,
    fee: Money,
    recognition: RecognitionId,
}

/// The live disposal whose leg is `disposal`: a sale's quantity leg, or the
/// cash leg of a split's cash in lieu.
fn target(state: &DomainState, disposal: LegId) -> Result<Target<'_>, EngineError> {
    let index = state.accounting.as_ref().ok_or_else(incomplete)?;
    let trade = state.records.values().find_map(|record| match record {
        AuthoritativeRecordV1::Trade(t)
            if matches!(&t.quantity, SourceValue::Known(f) if f.leg_id == disposal) =>
        {
            Some(t)
        }
        _ => None,
    });
    let found = if let Some(trade) = trade {
        sale_target(state, trade)?
    } else {
        let (action, paid) =
            cash_in_lieu(state, |paid| paid.cash.leg_id == disposal).ok_or_else(incomplete)?;
        cash_target(state, action, paid)?
    };
    live(index, found)
}

/// The live disposal a disposal basis names: a sale, by its trade, or a
/// cash in lieu, by its event.
fn adopted_target<'a>(
    state: &'a DomainState,
    index: &AccountingIndexV1,
    disposal: &DisposalV1,
) -> Result<Target<'a>, EngineError> {
    let found = match disposal {
        DisposalV1::Sale(trade) => match state.records.get(&(*trade).into()) {
            Some(AuthoritativeRecordV1::Trade(trade)) => sale_target(state, trade)?,
            _ => return Err(incomplete()),
        },
        DisposalV1::CashInLieu(event) => match state.records.get(&(*event).into()) {
            Some(AuthoritativeRecordV1::FinancialEvent(_)) => {
                let (action, paid) = cash_in_lieu(state, |paid| paid.event_id == *event)
                    .ok_or_else(|| EngineError::refused("disposal").naming(*event))?;
                cash_target(state, action, paid)?
            }
            _ => return Err(incomplete()),
        },
    };
    live(index, found)
}

/// The disposal a sale is, ordered on its quantity leg's day after that
/// day's cash in lieu.
fn sale_target<'a>(state: &'a DomainState, trade: &TradeV1) -> Result<Target<'a>, EngineError> {
    if trade.side != TradeSideV1::Sell {
        return Err(EngineError::refused("disposal").naming(trade.id));
    }
    let quantity = leg(state, &trade.quantity)?
        .ok_or_else(|| EngineError::refused("disposal").naming(trade.id))?;
    Ok(Target {
        id: DisposalV1::Sale(trade.id),
        position: trade.position,
        order: (day(&quantity.effective)?, Kind::Sale, trade.id.into()),
        cash: leg(state, &trade.cash)?,
        fee: trade.fee,
        recognition: trade.recognition,
    })
}

/// The disposal a split's cash in lieu is, on the split's day before that
/// day's sales, with no fee.
fn cash_target<'a>(
    state: &'a DomainState,
    action: &CorporateActionV1,
    paid: &CashInLieuV1,
) -> Result<Target<'a>, EngineError> {
    let Some(AuthoritativeRecordV1::FinancialLeg(cash)) =
        state.records.get(&paid.cash.leg_id.into())
    else {
        return Err(incomplete());
    };
    Ok(Target {
        id: DisposalV1::CashInLieu(paid.event_id),
        position: paid.position,
        order: (
            day(&action.effective)?,
            Kind::CashInLieu,
            paid.event_id.into(),
        ),
        cash: Some(cash),
        fee: Money::zero(cash.movement.unit_id),
        recognition: paid.recognition,
    })
}

/// `found`, unless its recognition is reversed.
fn live<'a>(index: &AccountingIndexV1, found: Target<'a>) -> Result<Target<'a>, EngineError> {
    if index.reversed.contains(&found.recognition) {
        return Err(EngineError::refused("disposal").naming(found.recognition));
    }
    Ok(found)
}

/// Preview the basis of the live disposal whose leg is `disposal`.
fn preview(
    state: &DomainState,
    disposal: LegId,
    selection: &LotSelectionV1,
) -> Result<Preview, EngineError> {
    let chosen = match selection {
        LotSelectionV1::Fifo => None,
        LotSelectionV1::Explicit {
            acquisitions,
            attributed_choice,
        } => {
            owner_interpretation(state, attributed_choice)?;
            Some(acquisitions.as_slice())
        }
    };
    let target = target(state, disposal)?;
    let (on, kind, record) = target.order;
    // A cash in lieu's fraction is consumed FIFO.
    if chosen.is_some() && kind == Kind::CashInLieu {
        return Err(EngineError::refused("selection"));
    }
    let index = state.accounting.as_ref().ok_or_else(incomplete)?;
    if let Some(basis) = adoptions(state, index).get(&target.id) {
        return Ok(Preview {
            result: adopted_result(basis)?,
            shares: basis.shares.clone(),
        });
    }
    let unknown = |reason| {
        Ok(Preview {
            result: BasisResultV1::Unknown { reason },
            shares: vec![],
        })
    };
    let Some(cash) = target.cash else {
        return unknown(UnknownBasisV1::MissingCash);
    };
    let Some(AuthoritativeRecordV1::Position(p)) = state.records.get(&target.position.into())
    else {
        return Err(incomplete());
    };
    if let Some(action) = super::actions::unresolved(state, p.security, on)?.first() {
        return unknown(UnknownBasisV1::UnresolvedAction(*action));
    }
    let inventory = inventory(state, target.position, on)?;
    if !inventory.holdings.missing_quantity.is_empty() {
        return unknown(UnknownBasisV1::MissingQuantity);
    }
    if untraced(state, &inventory, on, None)? {
        return unknown(UnknownBasisV1::Transfer);
    }
    // An earlier disposal that its lots do not cover leaves the position
    // short, so no later disposal has a traceable basis. An earlier
    // disposal with no adopted basis, a cash in lieu included, still counts
    // as FIFO consumption (ruling G8 on #31).
    let mut short = false;
    let mut found = None;
    let chosen = chosen.map(|selected| (record, selected));
    let exact = consume(&inventory, chosen, true, |disposal, taken| {
        if found.is_some() {
            return Ok(());
        }
        if disposal.id == record {
            found = Some((short, taken));
        } else {
            short |= taken.short;
        }
        Ok(())
    })?;
    if exact.is_none() {
        return unknown(UnknownBasisV1::Split);
    }
    let (short, taken) = found.ok_or_else(|| EngineError::refused("disposal").naming(disposal))?;
    if short || taken.short {
        return unknown(UnknownBasisV1::NoLot);
    }
    if taken.known.signum() == 0 {
        return unknown(UnknownBasisV1::UnknownCost);
    }
    let result = if taken.unknown.signum() != 0 {
        BasisResultV1::Partial {
            known: KnownPartV1 {
                quantity: taken.known,
                carrying_cost: taken.cost,
                remainder: taken.remainder,
            },
            unknown_quantity: taken.unknown,
        }
    } else {
        let gross = Money::from(cash.movement).checked_add(&target.fee)?;
        let gross_gain = gross.checked_sub(&taken.cost)?.normalized()?;
        BasisResultV1::Known {
            carrying_cost: taken.cost,
            gross_gain,
            fees: target.fee.normalized()?,
            net_result: gross_gain.checked_sub(&target.fee)?.normalized()?,
            remainder: taken.remainder,
        }
    };
    Ok(Preview {
        result,
        shares: taken.shares,
    })
}

/// The disposal leg of the disposal a basis names: a sale's quantity leg,
/// or a cash in lieu's cash leg.
fn disposal_leg(state: &DomainState, disposal: &DisposalV1) -> Result<LegId, EngineError> {
    match disposal {
        DisposalV1::Sale(trade) => match state.records.get(&(*trade).into()) {
            Some(AuthoritativeRecordV1::Trade(trade)) => match &trade.quantity {
                SourceValue::Known(quantity) => Ok(quantity.leg_id),
                _ => Err(EngineError::refused("disposal").naming(trade.id)),
            },
            _ => Err(incomplete()),
        },
        DisposalV1::CashInLieu(event) => match state.records.get(&(*event).into()) {
            Some(AuthoritativeRecordV1::FinancialEvent(_)) => {
                cash_in_lieu(state, |paid| paid.event_id == *event)
                    .map(|(_, paid)| paid.cash.leg_id)
                    .ok_or_else(|| EngineError::refused("disposal").naming(*event))
            }
            _ => Err(incomplete()),
        },
    }
}

/// The allocations a correction of one of a position's trades or of its
/// security's latest split reverses (ruling G4 on #31): disposal bases in disposal order, then lot transfers
/// by departure.
pub(crate) struct Dependent<'a> {
    pub(crate) bases: Vec<&'a DisposalBasisV1>,
    pub(crate) transfers: Vec<&'a LotTransferV1>,
}

/// The live allocations that depend on `position`'s lots from `from`: each
/// lot transfer out of it that departs on or after `from`, and each disposal
/// basis whose sale or cash in lieu is dated on or after `from`. A reached
/// lot transfer's destination depends on it from the arrival, so its own
/// allocations from then are reached too.
pub(crate) fn dependent(
    state: &DomainState,
    position: PositionId,
    from: Date,
) -> Result<Dependent<'_>, EngineError> {
    let index = state.accounting.as_ref().ok_or_else(incomplete)?;
    let mut live = Vec::new();
    for moved in transfers(state) {
        live.push((transit(state, moved)?, moved));
    }
    let mut reached = BTreeMap::from([(position, from)]);
    let mut moved = Vec::new();
    let mut found = true;
    while found {
        found = false;
        for &((departure, arrival), transfer) in &live {
            let departs = reached
                .get(&transfer.source)
                .is_some_and(|f| departure >= *f);
            if departs
                && !moved
                    .iter()
                    .any(|(_, t): &(Date, &LotTransferV1)| t.id == transfer.id)
            {
                moved.push((departure, transfer));
                let to = reached.entry(transfer.destination).or_insert(arrival);
                *to = (*to).min(arrival);
                found = true;
            }
        }
    }
    let mut bases = Vec::new();
    for basis in adoptions(state, index).into_values() {
        let disposal = adopted_target(state, index, &basis.disposal)?;
        if reached
            .get(&disposal.position)
            .is_some_and(|f| disposal.order.0 >= *f)
        {
            bases.push((disposal.order, basis));
        }
    }
    bases.sort_by_key(|(order, _)| *order);
    moved.sort_by_key(|(departure, t)| (*departure, t.id));
    Ok(Dependent {
        bases: bases.into_iter().map(|(_, basis)| basis).collect(),
        transfers: moved.into_iter().map(|(_, t)| t).collect(),
    })
}

/// Where a disposal basis posting goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Slot {
    /// The disposal-clearing account the sale posted its gross proceeds to.
    Disposal,
    /// The position's carrying-amount account.
    Carrying,
    /// The realized-gain account.
    Gain,
}

/// The request whose plan holds `basis`, from the records `next` holds for
/// it: its disposal leg and its recognition.
pub(crate) fn request(
    next: &DomainState,
    basis: &DisposalBasisV1,
) -> Result<DisposalBasisRequestV1, EngineError> {
    Ok(DisposalBasisRequestV1 {
        schema_version: basis.schema_version,
        id: basis.id,
        disposal: disposal_leg(next, &basis.disposal)?,
        selection: basis.selection.clone(),
        gain_account: basis.gain_account,
        terms: terms(next, basis.recognition)?,
    })
}

/// The request whose plan holds `moved`, from the records `next` holds for
/// it.
pub(crate) fn transfer_request(
    next: &DomainState,
    moved: &LotTransferV1,
) -> Result<LotTransferRequestV1, EngineError> {
    Ok(LotTransferRequestV1 {
        schema_version: moved.schema_version,
        id: moved.id,
        family: moved.family,
        selection: moved.selection.clone(),
        destination: moved.destination,
        terms: moved.recognition.map(|r| terms(next, r)).transpose()?,
    })
}

/// The terms of the recognition `next` holds as `id`.
fn terms(next: &DomainState, id: RecognitionId) -> Result<RecognitionTermsV1, EngineError> {
    let Some(AuthoritativeRecordV1::Recognition(recognition)) = next.records.get(&id.into()) else {
        return Err(incomplete());
    };
    Ok(RecognitionTermsV1 {
        recognition_id: id,
        lineage: recognition.lineage,
        postings: recognition.postings.clone(),
        bookkeeping_date: recognition.bookkeeping_date.clone(),
        date_policy: recognition.date_policy.clone(),
    })
}

/// One leg of a security transfer family: its recognition, the position
/// whose quantity account it posts, and the leg.
struct Move<'a> {
    recognition: RecognitionId,
    position: &'a PositionV1,
    leg: &'a FinancialLegV1,
}

/// The departure and arrival of the current transfer family `root`. Lot
/// transfers support a family with one leg out of a position's quantity
/// account and one leg into another's.
fn family(state: &DomainState, root: AssociationId) -> Result<(Move<'_>, Move<'_>), EngineError> {
    let index = state.accounting.as_ref().ok_or_else(incomplete)?;
    let heads = current_heads(state)?;
    let head = heads
        .get(&root)
        .ok_or_else(|| EngineError::refused("family").naming(root))?;
    if head.kind != RelationshipKind::Transfer {
        return Err(EngineError::refused("family").naming(root));
    }
    let mut legs = Vec::new();
    for id in &head.recognitions {
        let Some(AuthoritativeRecordV1::Recognition(r)) = state.records.get(&(*id).into()) else {
            return Err(incomplete());
        };
        let ([leg_id], false) = (r.leg_ids.as_slice(), index.reversed.contains(id)) else {
            return Err(EngineError::refused("family").naming(root));
        };
        let Some(AuthoritativeRecordV1::FinancialLeg(leg)) = state.records.get(&(*leg_id).into())
        else {
            return Err(incomplete());
        };
        let position = state.records.values().find_map(|record| match record {
            AuthoritativeRecordV1::Position(p) if p.quantity_account == leg.account_id => Some(p),
            _ => None,
        });
        legs.push(Move {
            recognition: *id,
            position: position.ok_or_else(|| EngineError::refused("family").naming(root))?,
            leg,
        });
    }
    legs.sort_by_key(|m| m.leg.movement.coefficient > 0);
    match <[Move; 2]>::try_from(legs) {
        Ok([out, into])
            if out.leg.movement.coefficient < 0 && into.leg.movement.coefficient > 0 =>
        {
            Ok((out, into))
        }
        _ => Err(EngineError::version()),
    }
}

/// Where a lot transfer posting goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    /// The source position's carrying account.
    Source,
    /// The destination position's carrying account.
    Destination,
}

impl BasisEngine {
    /// The lots `position` holds on `on`: its opening cohort when the
    /// cutoff is by then, each live buy whose quantity side is known and
    /// dated by then, and each lot a live lot transfer moved in by then,
    /// with its acquisition date and the cost that moved, after every live
    /// disposal dated by then consumes them. A lot transfer's departure takes
    /// the shares its record holds.
    /// Each split effective by then multiplies the remaining quantity of
    /// each lot acquired before its day by its ratio, after the disposals
    /// before that day, and keeps its cost. A disposal with a live adopted
    /// basis takes the shares its record holds; every other sale then
    /// consumes FIFO in disposal order. A cash in lieu takes its fraction
    /// only once its basis is adopted. A buy with a missing quantity side
    /// gives no lot. A lot a disposal empties stays listed with nothing
    /// remaining. A remaining quantity with no decimal form within 18 places
    /// after a split is refused as a precision error; the read never rounds.
    pub fn lots(
        state: &DomainState,
        position: PositionId,
        on: Date,
    ) -> Result<Vec<LotV1>, EngineError> {
        let inventory = inventory(state, position, on)?;
        let lots =
            consume(&inventory, None, false, |_, _| Ok(()))?.ok_or_else(EngineError::precision)?;
        Ok(lots.into_iter().map(|held| held.lot).collect())
    }

    /// Preview the basis of the live disposal whose leg is `disposal`: a
    /// sale's quantity leg, or the cash leg of a split's cash in lieu, which
    /// disposes of its fraction on the split's day with the cash as gross
    /// proceeds and no fee. Adopted disposals take their recorded shares and
    /// earlier disposals, adopted or not, consume their lots first; this
    /// disposal then takes lots acquired by its date, FIFO or, for a sale,
    /// as an explicit selection names them. The result is `Known` when every
    /// lot it takes has a known cost, `Partial` when it takes lots of both
    /// kinds, and `Unknown` otherwise, including when an unsupported
    /// corporate action on the security is effective by then or a split
    /// leaves a remaining quantity with no decimal form within 18 places. An
    /// explicit selection needs an owner's attributed choice with a reason.
    /// It may name only lots of the sale's position with a known acquisition
    /// date by the sale's date, each once and for at most what it has left,
    /// in quantities that sum to the sale's; the engine refuses any other,
    /// and refuses one for a cash in lieu. A disposal with a live adopted
    /// basis previews the result its record holds.
    pub fn allocate(
        state: &DomainState,
        disposal: LegId,
        selection: LotSelectionV1,
    ) -> Result<BasisResultV1, EngineError> {
        Ok(preview(state, disposal, &selection)?.result)
    }

    /// Plan the adoption of a disposal's previewed basis: a version 1
    /// `DisposalBasisV1` and one recognition on the disposal's cash-leg
    /// dates. A known result debits the disposal-clearing account the
    /// disposal credited with its gross proceeds, credits the carrying amount
    /// with the cost, and credits the gain account with the gross gain or
    /// debits it with a loss. A partial result moves only the known cost from
    /// the carrying amount to disposal clearing and posts no gain. The
    /// planner refuses an unknown result, a disposal that already has a live
    /// adopted basis, a disposal while a later disposal of its position has
    /// one, and a gain account that is not a realized-gain account in the
    /// carrying currency. The record keeps the request's selection, so an
    /// explicit one keeps the owner's attributed choice.
    pub fn adopt(
        state: &DomainState,
        request: &DisposalBasisRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        version(request.schema_version)?;
        let lookup = Lookup::new(state);
        let index = state.accounting.as_ref().ok_or_else(incomplete)?;
        let disposed = target(state, request.disposal)?;
        // One adoption per disposal, and none for a disposal after a later
        // disposal of its position is adopted or a lot transfer departs it.
        for basis in adoptions(state, index).values() {
            let other = adopted_target(state, index, &basis.disposal)?;
            if other.position == disposed.position && other.order >= disposed.order {
                return Err(EngineError::refused("disposal").naming(basis.id));
            }
        }
        for moved in transfers(state) {
            let (departure, _) = transit(state, moved)?;
            let order = (departure, Kind::Departure, moved.id.into());
            if moved.source == disposed.position && order >= disposed.order {
                return Err(EngineError::refused("disposal").naming(moved.id));
            }
        }
        let preview = preview(state, request.disposal, &request.selection)?;
        let cash = disposed
            .cash
            .ok_or_else(|| EngineError::refused("disposal").naming(request.disposal))?;
        let Some(AuthoritativeRecordV1::Position(position)) =
            state.records.get(&disposed.position.into())
        else {
            return Err(incomplete());
        };
        let (carrying, _) = account(state, position.carrying_account)?;
        let (gain, gain_catalog) = account(state, request.gain_account)?;
        let gain_role = matches!(gain_catalog.origin,
            AccountOriginV1::Internal(c) if c.role == ControlRoleV1::RealizedGain);
        if !gain_role || gain.unit_id != carrying.unit_id {
            return Err(EngineError::refused("gain_account"));
        }
        // The disposal-clearing account the disposal posted its proceeds to.
        let Some(AuthoritativeRecordV1::Recognition(sold)) =
            state.records.get(&disposed.recognition.into())
        else {
            return Err(incomplete());
        };
        let mut clearing = None;
        for posting in &sold.postings {
            if let AccountOriginV1::Internal(c) = account(state, posting.account_id)?.1.origin
                && c.role == ControlRoleV1::DisposalClearing
            {
                clearing = Some(posting.account_id);
            }
        }
        let clearing = clearing
            .ok_or_else(|| EngineError::refused("disposal").naming(disposed.recognition))?;

        let dates = (&cash.effective, &cash.posting);
        let mut required = BTreeMap::new();
        let mut post = |slot: Slot, amount: Money| -> Result<(), EngineError> {
            if amount.signum() != 0 {
                required.insert(slot, (amount.normalized()?.amount(), dates.0, dates.1));
            }
            Ok(())
        };
        let result = match &preview.result {
            BasisResultV1::Known {
                carrying_cost,
                gross_gain,
                fees,
                net_result,
                ..
            } => {
                post(
                    Slot::Disposal,
                    Money::from(cash.movement).checked_add(&disposed.fee)?,
                )?;
                post(Slot::Carrying, carrying_cost.checked_neg()?)?;
                post(Slot::Gain, gross_gain.checked_neg()?)?;
                DisposalResultV1::Known(KnownDisposalV1 {
                    carrying_cost: *carrying_cost,
                    gross_gain: *gross_gain,
                    fees: *fees,
                    net_result: *net_result,
                })
            }
            BasisResultV1::Partial {
                known,
                unknown_quantity,
            } => {
                if known.carrying_cost.signum() == 0 {
                    return Err(EngineError::refused("disposal").naming(request.disposal));
                }
                post(Slot::Disposal, known.carrying_cost)?;
                post(Slot::Carrying, known.carrying_cost.checked_neg()?)?;
                DisposalResultV1::Partial(PartialDisposalV1 {
                    quantity: known.quantity,
                    carrying_cost: known.carrying_cost,
                    unknown_quantity: *unknown_quantity,
                })
            }
            BasisResultV1::Unknown { .. } => {
                return Err(EngineError::refused("disposal").naming(request.disposal));
            }
        };
        let mut ids = BTreeSet::new();
        if !fresh_id(state, &mut ids, request.id.uuid()) {
            return Err(EngineError::refused("id").naming(request.id));
        }
        let slot = |account_id: AccountId| match account_id {
            a if a == clearing => Ok(Slot::Disposal),
            a if a == position.carrying_account => Ok(Slot::Carrying),
            a if a == request.gain_account => Ok(Slot::Gain),
            _ => Err(EngineError::refused("terms.postings")),
        };
        let recognition = slotted_entry(&lookup, slot, &[], &request.terms, &required, &mut ids)?;
        let basis = DisposalBasisV1 {
            id: request.id,
            schema_version: 1,
            disposal: disposed.id,
            selection: request.selection.clone(),
            result,
            shares: preview.shares,
            gain_account: request.gain_account,
            recognition: request.terms.recognition_id,
        };
        Ok(DecisionPlan {
            records: vec![
                AuthoritativeRecordV1::DisposalBasis(basis),
                AuthoritativeRecordV1::Recognition(recognition.clone()),
            ],
            invalidations: vec![],
            accounting: AccountingIntent::Recognitions(vec![recognition]),
        })
    }

    /// Plan the adoption of the lots a committed security transfer family
    /// moves: a version 1 `LotTransferV1` and, when a moved lot has a known
    /// cost, one recognition on the departure leg's dates that debits the
    /// destination's carrying account and credits the source's with that
    /// cost. The family's one departure leg leaves the source position and
    /// its one arrival leg enters `destination`. The departure takes lots of
    /// the source available by its day, after every earlier disposal, FIFO
    /// or as an explicit selection names them, and partly moved lots round
    /// as a sale's do. The moved lots reach the destination on the arrival
    /// day with their acquisition dates and costs; lots of unknown cost stay
    /// unknown. The plan records no trade, gain or disposal clearing. The
    /// planner refuses a family that is not a current transfer family with
    /// one departure and one arrival, a family a live lot transfer already
    /// moves, carrying accounts in different currencies, lots that do not
    /// cover the departure, a departure after an unresolved corporate action
    /// or an untraced quantity change, and a transfer while a later disposal
    /// of the source, or a disposal of the destination from the arrival on,
    /// has a live adopted basis or lot transfer. It also refuses moving a lot
    /// the destination already holds, and terms that do not match the known
    /// cost.
    pub fn transfer(
        state: &DomainState,
        request: &LotTransferRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        version(request.schema_version)?;
        let lookup = Lookup::new(state);
        let index = state.accounting.as_ref().ok_or_else(incomplete)?;
        let (out, into) = family(state, request.family)?;
        let (source, destination) = (out.position, into.position);
        let departure = day(&out.leg.effective)?;
        let arrival = day(&into.leg.effective)?;
        if destination.id != request.destination || source.id == destination.id {
            return Err(EngineError::refused("destination").naming(destination.id));
        }
        if moves_lots_of(state, request.family) {
            return Err(EngineError::refused("family").naming(request.family));
        }
        if account(state, source.carrying_account)?.0.unit_id
            != account(state, destination.carrying_account)?.0.unit_id
        {
            return Err(EngineError::refused("destination").naming(destination.id));
        }
        // No later disposal of the source, and no disposal of the
        // destination from the arrival on, has taken lots yet.
        let order = (departure, Kind::Departure, request.id.into());
        let later = |position: PositionId, at: Order| {
            (position == source.id && at >= order)
                || (position == destination.id && at.0 >= arrival)
        };
        for basis in adoptions(state, index).values() {
            let other = adopted_target(state, index, &basis.disposal)?;
            if later(other.position, other.order) {
                return Err(EngineError::refused("family").naming(basis.id));
            }
        }
        for moved in transfers(state) {
            let (day, _) = transit(state, moved)?;
            if later(moved.source, (day, Kind::Departure, moved.id.into())) {
                return Err(EngineError::refused("family").naming(moved.id));
            }
        }
        let chosen = match &request.selection {
            LotSelectionV1::Fifo => None,
            LotSelectionV1::Explicit {
                acquisitions,
                attributed_choice,
            } => {
                owner_interpretation(state, attributed_choice)?;
                Some((request.id.into(), acquisitions.as_slice()))
            }
        };
        // Each lot keeps its recognition, so the destination may hold it only
        // once.
        let mut held: BTreeSet<RecognitionId> = inventory(state, destination.id, arrival)?
            .lots
            .iter()
            .map(|h| h.lot.recognition)
            .collect();
        held.extend(
            transfers(state)
                .filter(|t| t.destination == destination.id)
                .flat_map(|t| t.shares.iter().map(|s| s.lot)),
        );
        let mut stock = inventory(state, source.id, departure)?;
        if !super::actions::unresolved(state, source.security, departure)?.is_empty()
            || !stock.holdings.missing_quantity.is_empty()
            || untraced(state, &stock, departure, Some(out.recognition))?
        {
            return Err(EngineError::refused("family").naming(request.family));
        }
        stock.disposals.push(Disposal {
            kind: Kind::Departure,
            id: request.id.into(),
            day: departure,
            sold: Quantity::from(out.leg.movement)
                .checked_neg()?
                .normalized()?,
            shares: None,
        });
        stock.disposals.sort_by_key(Disposal::order);
        let mut short = false;
        let mut found = None;
        let exact = consume(&stock, chosen, true, |disposal, taken| {
            if disposal.id == request.id.into() {
                found = Some(taken);
            } else {
                short |= taken.short;
            }
            Ok(())
        })?;
        let taken = found.ok_or_else(|| EngineError::refused("id").naming(request.id))?;
        if exact.is_none() || short || taken.short {
            return Err(EngineError::refused("selection"));
        }
        if taken.shares.iter().any(|s| held.contains(&s.lot)) {
            return Err(EngineError::refused("destination").naming(destination.id));
        }

        let mut ids = BTreeSet::new();
        if !fresh_id(state, &mut ids, request.id.uuid()) {
            return Err(EngineError::refused("id").naming(request.id));
        }
        let recognition = match &request.terms {
            Some(terms) if taken.cost.signum() != 0 => {
                let dates = (&out.leg.effective, &out.leg.posting);
                let cost = taken.cost.normalized()?.amount();
                let required = BTreeMap::from([
                    (Side::Destination, (cost, dates.0, dates.1)),
                    (Side::Source, (cost.checked_neg()?, dates.0, dates.1)),
                ]);
                let side = |account_id: AccountId| match account_id {
                    a if a == destination.carrying_account => Ok(Side::Destination),
                    a if a == source.carrying_account => Ok(Side::Source),
                    _ => Err(EngineError::refused("terms.postings")),
                };
                Some(slotted_entry(
                    &lookup,
                    side,
                    &[],
                    terms,
                    &required,
                    &mut ids,
                )?)
            }
            None if taken.cost.signum() == 0 => None,
            _ => return Err(EngineError::refused("terms")),
        };
        let moved = LotTransferV1 {
            id: request.id,
            schema_version: 1,
            family: request.family,
            source: source.id,
            destination: destination.id,
            departure: out.recognition,
            arrival: into.recognition,
            selection: request.selection.clone(),
            shares: taken.shares,
            recognition: recognition.as_ref().map(|r| r.id),
        };
        let mut records = vec![AuthoritativeRecordV1::LotTransfer(moved)];
        let accounting = match recognition {
            Some(recognition) => {
                records.push(AuthoritativeRecordV1::Recognition(recognition.clone()));
                AccountingIntent::Recognitions(vec![recognition])
            }
            None => AccountingIntent::NoEffect(NoEffectV1 {
                reason: "every moved lot has an unknown cost".into(),
            }),
        };
        Ok(DecisionPlan {
            records,
            invalidations: vec![],
            accounting,
        })
    }

    /// The computed value of `position` on `on` in `currency`, from
    /// `ValuationEngine::value`, less the remaining known cost of its lots.
    /// `currency` must be the carrying account's currency. The difference is
    /// unavailable when the value is unknown, when the lots do not account
    /// for the quantity held, as before a cash in lieu's basis is adopted, or
    /// when a remaining lot has an unknown cost. Lots that `lots` refuses
    /// are refused here too.
    pub fn unrealized(
        state: &DomainState,
        position: PositionId,
        currency: UnitId,
        on: Date,
    ) -> Result<UnrealizedV1, EngineError> {
        let inventory = inventory(state, position, on)?;
        if inventory.currency.id != currency {
            return Err(EngineError::refused("currency"));
        }
        let valuation =
            ValuationEngine::value(state, &[inventory.position.quantity_account], currency, on)?;
        let [valued] = valuation.positions.as_slice() else {
            return Err(EngineError::refused("position").naming(position));
        };
        let unavailable = |reason| Ok(UnrealizedV1::Unavailable { reason });
        let value = match &valued.value {
            HoldingValueV1::Computed(computed) => computed.valued().normalized()?,
            HoldingValueV1::Unknown(why) => {
                return unavailable(UnrealizedGapV1::NoValue(why.clone()));
            }
        };
        let quantity = inventory.holdings.quantity;
        let missing = !inventory.holdings.missing_quantity.is_empty();
        let mut held = Quantity::zero(quantity.unit_id());
        let mut cost = Money::zero(currency);
        let mut unknown_cost = false;
        let lots =
            consume(&inventory, None, false, |_, _| Ok(()))?.ok_or_else(EngineError::precision)?;
        for held_lot in lots {
            let lot = held_lot.lot;
            if lot.remaining.signum() == 0 {
                continue;
            }
            held = held.checked_add(&lot.remaining)?;
            match lot.remaining_cost {
                SourceValue::Known(remaining) => cost = cost.checked_add(&remaining)?,
                _ => unknown_cost = true,
            }
        }
        if missing || held.checked_cmp(&quantity)? != Ordering::Equal {
            return unavailable(UnrealizedGapV1::UntracedQuantity);
        }
        if unknown_cost {
            return unavailable(UnrealizedGapV1::UnknownCost);
        }
        Ok(UnrealizedV1::Known {
            value,
            remaining_cost: cost.normalized()?,
            difference: value.checked_sub(&cost)?.normalized()?,
        })
    }
}
