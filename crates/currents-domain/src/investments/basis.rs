//! C11 basis: the acquisition lots a position holds on a day, the FIFO basis
//! of one sale, and the unrealized difference between a position's computed
//! value and its remaining known cost. A lot comes from a buy or from the
//! position's opening cohort. Basis reads; it writes nothing. It is
//! analytical cost attribution, never a tax-lot election or an investment
//! return.
use super::InvestmentEngine;
use super::quantity::{PositionHoldingsV1, account, day};
use super::valuation::{HoldingValueV1, UnknownValueV1, ValuationEngine, half_even};
use crate::catalog::{incomplete, unit};
use currents_types::*;
use std::cmp::Ordering;
use std::collections::BTreeSet;

pub struct BasisEngine;

fn invalid() -> EngineError {
    EngineError::invalid()
}

/// How a sale selects the lots it consumes. Explicit selection belongs to a
/// later leaf of CUR-022 (#31).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LotSelectionV1 {
    /// Lots by acquisition date and then by stable ID, with each lot of
    /// unknown acquisition date first.
    Fifo,
}

/// One acquisition lot on a day. `recognition` is the buy's or the
/// opening's recognition. A known buy's cost is the cash it paid, fee
/// included. A buy whose cash side is missing has an unknown cost, and the
/// opening cohort an unknown cost and acquisition date. A read result, not
/// a record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LotV1 {
    pub recognition: RecognitionId,
    pub acquired: SourceValue<Date>,
    pub quantity: Amount,
    pub remaining: Amount,
    pub cost: SourceValue<Amount>,
    pub remaining_cost: SourceValue<Amount>,
}

/// An exact fraction of the currency's minor unit, `numerator /
/// denominator`, in lowest terms with a positive denominator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemainderV1 {
    pub numerator: i128,
    pub denominator: i128,
}

impl RemainderV1 {
    pub const ZERO: Self = Self {
        numerator: 0,
        denominator: 1,
    };
}

/// The part of a sale that known lots cover: its quantity, their cost and
/// the remainder of that cost's rounding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownPartV1 {
    pub quantity: Amount,
    pub carrying_cost: Amount,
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
    /// The security splits on or before the sale's date.
    Split,
    /// A recognition other than the position's trades and opening, such as a
    /// transfer, posts to the quantity account by the sale's date.
    Transfer,
}

/// The basis of one sale. `gross_gain` is gross proceeds minus
/// `carrying_cost`, `fees` the trade's fee, and `net_result` the gross gain
/// minus fees. A partly known sale reports no gain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BasisResultV1 {
    Known {
        carrying_cost: Amount,
        gross_gain: Amount,
        fees: Amount,
        net_result: Amount,
        remainder: RemainderV1,
    },
    Partial {
        known: KnownPartV1,
        unknown_quantity: Amount,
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
        value: Amount,
        remaining_cost: Amount,
        difference: Amount,
    },
    Unavailable {
        reason: UnrealizedGapV1,
    },
}

/// A lot, the first day a sale may take it, and its FIFO order.
struct Held {
    lot: LotV1,
    available: Date,
    order: (Option<Date>, RecognitionId),
}

/// One live sale: its trade, its quantity leg's day and the quantity sold.
struct Sale<'a> {
    trade: &'a TradeV1,
    day: Date,
    sold: Amount,
}

/// A position's lots and live sales by a day, before any sale consumes a
/// lot, with what it holds then.
struct Inventory<'a> {
    position: &'a PositionV1,
    currency: UnitDefinition,
    holdings: PositionHoldingsV1,
    lots: Vec<Held>,
    sales: Vec<Sale<'a>>,
}

/// What one sale takes: the quantity known lots cover, their cost and its
/// rounding remainder, the quantity unknown lots cover, and whether the lots
/// fall short.
struct Taken {
    known: Amount,
    cost: Amount,
    remainder: RemainderV1,
    unknown: Amount,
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
    match state.records.get(&RecordId(facet.leg_id.0)) {
        Some(AuthoritativeRecordV1::FinancialLeg(leg)) => Ok(Some(leg)),
        _ => Err(incomplete()),
    }
}

/// Each trade of `position` whose recognition is not reversed.
fn trades<'a>(
    state: &'a DomainState,
    index: &'a AccountingIndexV1,
    position: RecordId,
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

fn compare(a: &Amount, b: &Amount) -> Result<Ordering, EngineError> {
    Ok(a.checked_add(&b.checked_neg()?)?.coefficient.cmp(&0))
}

fn minus(a: &Amount, b: &Amount) -> Result<Amount, EngineError> {
    a.checked_add(&b.checked_neg()?)?.normalized()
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
    cost: &Amount,
    part: &Amount,
    whole: &Amount,
    exponent: u8,
) -> Result<(Amount, RemainderV1), EngineError> {
    let precision = EngineError::precision;
    let scale = part.scale.max(whole.scale);
    let part = part.checked_rescale(scale)?.coefficient;
    let whole = whole.checked_rescale(scale)?.coefficient;
    let minor = cost.checked_rescale(exponent)?.coefficient;
    let product = minor.checked_mul(part).ok_or_else(precision)?;
    let rounded = half_even(product, whole)?;
    let rest = rounded
        .checked_mul(whole)
        .and_then(|r| product.checked_sub(r))
        .ok_or_else(precision)?;
    let common = gcd(rest, whole)?;
    let remainder = RemainderV1 {
        numerator: rest.checked_div(common).ok_or_else(precision)?,
        denominator: whole.checked_div(common).ok_or_else(precision)?,
    };
    Ok((
        Amount::new(rounded, exponent, cost.unit_id)?.normalized()?,
        remainder,
    ))
}

/// Consume `sold` from `lots` in FIFO order, taking only lots available by
/// `on`. A lot the sale empties gives its exact remaining cost; a lot it
/// partly consumes gives its share, rounded, and the rounding remainder.
fn take(
    lots: &mut [Held],
    on: Date,
    sold: Amount,
    currency: &UnitDefinition,
) -> Result<Taken, EngineError> {
    let none = Amount::new(0, 0, sold.unit_id)?;
    let mut taken = Taken {
        known: none,
        cost: Amount::new(0, 0, currency.id)?,
        remainder: RemainderV1::ZERO,
        unknown: none,
        short: false,
    };
    let mut need = sold.normalized()?;
    for held in lots.iter_mut().filter(|h| h.available <= on) {
        if need.coefficient == 0 {
            break;
        }
        let lot = &mut held.lot;
        if lot.remaining.coefficient == 0 {
            continue;
        }
        let empties = compare(&need, &lot.remaining)? != Ordering::Less;
        let part = if empties { lot.remaining } else { need };
        if let SourceValue::Known(remaining_cost) = lot.remaining_cost {
            let cost = if empties {
                remaining_cost
            } else {
                let (cost, remainder) =
                    share(&remaining_cost, &part, &lot.remaining, currency.exponent)?;
                taken.remainder = remainder;
                cost
            };
            lot.remaining_cost = SourceValue::Known(minus(&remaining_cost, &cost)?);
            taken.cost = taken.cost.checked_add(&cost)?.normalized()?;
            taken.known = taken.known.checked_add(&part)?.normalized()?;
        } else {
            taken.unknown = taken.unknown.checked_add(&part)?.normalized()?;
        }
        lot.remaining = minus(&lot.remaining, &part)?;
        need = minus(&need, &part)?;
    }
    taken.short = need.coefficient != 0;
    Ok(taken)
}

/// The lots and live sales of `position` by `through`. Lots are in FIFO
/// order and sales by day and then trade ID.
fn inventory(
    state: &DomainState,
    position: RecordId,
    through: Date,
) -> Result<Inventory<'_>, EngineError> {
    let holdings = InvestmentEngine::holdings(state, position, through)?;
    let index = state.accounting.as_ref().ok_or_else(incomplete)?;
    let Some(AuthoritativeRecordV1::Position(p)) = state.records.get(&position) else {
        return Err(incomplete());
    };
    let currency = unit(state, account(state, p.carrying_account)?.0.unit_id)?;
    let mut lots = Vec::new();
    if let Some(opening) = &holdings.opening
        && opening.quantity.coefficient > 0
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
    let mut sales = Vec::new();
    for trade in trades(state, index, position) {
        let Some(quantity) = leg(state, &trade.quantity)? else {
            continue;
        };
        let on = day(&quantity.effective)?;
        if on > through {
            continue;
        }
        let movement = quantity.movement.normalized()?;
        match trade.side {
            TradeSideV1::Buy => {
                let cost = match leg(state, &trade.cash)? {
                    Some(cash) => SourceValue::Known(cash.movement.checked_neg()?.normalized()?),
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
            TradeSideV1::Sell => sales.push(Sale {
                trade,
                day: on,
                sold: movement.checked_neg()?,
            }),
        }
    }
    lots.sort_by_key(|held| held.order);
    sales.sort_by_key(|sale| (sale.day, sale.trade.id));
    Ok(Inventory {
        position: p,
        currency,
        holdings,
        lots,
        sales,
    })
}

/// Whether a live recognition other than the position's trades and opening
/// posts to its quantity account by `through`.
fn untraced(
    state: &DomainState,
    inventory: &Inventory,
    through: Date,
) -> Result<bool, EngineError> {
    let index = state.accounting.as_ref().ok_or_else(incomplete)?;
    let p = inventory.position;
    let mut traced: BTreeSet<RecognitionId> =
        trades(state, index, p.id).map(|t| t.recognition).collect();
    traced.extend(inventory.holdings.opening.iter().map(|o| o.recognition));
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

/// Every lot after each sale in `inventory` consumes its FIFO share.
fn consumed(inventory: Inventory) -> Result<Vec<LotV1>, EngineError> {
    let mut lots = inventory.lots;
    for sale in &inventory.sales {
        take(&mut lots, sale.day, sale.sold, &inventory.currency)?;
    }
    Ok(lots.into_iter().map(|held| held.lot).collect())
}

impl BasisEngine {
    /// The lots `position` holds on `on`: its opening cohort when the
    /// cutoff is by then, and each live buy whose quantity side is known and
    /// dated by then, after every live sale dated by then consumes them in
    /// sale-date and then trade-ID order. A buy with a missing quantity side
    /// gives no lot. A lot a sale empties stays listed with nothing
    /// remaining.
    pub fn lots(
        state: &DomainState,
        position: RecordId,
        on: Date,
    ) -> Result<Vec<LotV1>, EngineError> {
        consumed(inventory(state, position, on)?)
    }

    /// Preview the basis of the live sale whose quantity leg is `disposal`.
    /// Earlier sales consume their lots first; this sale then takes lots
    /// acquired by its date. The result is `Known` when every lot it takes
    /// has a known cost, `Partial` when it takes lots of both kinds, and
    /// `Unknown` otherwise, including when the security splits by then.
    pub fn allocate(
        state: &DomainState,
        disposal: LegId,
        selection: LotSelectionV1,
    ) -> Result<BasisResultV1, EngineError> {
        let LotSelectionV1::Fifo = selection;
        let index = state.accounting.as_ref().ok_or_else(incomplete)?;
        let trade = state
            .records
            .values()
            .find_map(|record| match record {
                AuthoritativeRecordV1::Trade(t)
                    if matches!(&t.quantity, SourceValue::Known(f) if f.leg_id == disposal) =>
                {
                    Some(t)
                }
                _ => None,
            })
            .ok_or_else(incomplete)?;
        if trade.side != TradeSideV1::Sell || index.reversed.contains(&trade.recognition) {
            return Err(invalid());
        }
        let quantity = leg(state, &trade.quantity)?.ok_or_else(invalid)?;
        let on = day(&quantity.effective)?;
        let unknown = |reason| Ok(BasisResultV1::Unknown { reason });
        let Some(cash) = leg(state, &trade.cash)? else {
            return unknown(UnknownBasisV1::MissingCash);
        };
        let Some(AuthoritativeRecordV1::Position(p)) = state.records.get(&trade.position) else {
            return Err(incomplete());
        };
        if super::actions::basis(state, p.security, on)? > 1 {
            return unknown(UnknownBasisV1::Split);
        }
        let inventory = inventory(state, trade.position, on)?;
        if !inventory.holdings.missing_quantity.is_empty() {
            return unknown(UnknownBasisV1::MissingQuantity);
        }
        if untraced(state, &inventory, on)? {
            return unknown(UnknownBasisV1::Transfer);
        }
        let mut lots = inventory.lots;
        // An earlier sale that its lots do not cover leaves the position
        // short, so no later sale has a traceable basis.
        let mut short = false;
        for sale in &inventory.sales {
            let taken = take(&mut lots, sale.day, sale.sold, &inventory.currency)?;
            if sale.trade.id != trade.id {
                short |= taken.short;
                continue;
            }
            if short || taken.short {
                return unknown(UnknownBasisV1::NoLot);
            }
            if taken.known.coefficient == 0 {
                return unknown(UnknownBasisV1::UnknownCost);
            }
            if taken.unknown.coefficient != 0 {
                return Ok(BasisResultV1::Partial {
                    known: KnownPartV1 {
                        quantity: taken.known,
                        carrying_cost: taken.cost,
                        remainder: taken.remainder,
                    },
                    unknown_quantity: taken.unknown,
                });
            }
            let gross = cash.movement.checked_add(&trade.fee)?;
            let gross_gain = minus(&gross, &taken.cost)?;
            return Ok(BasisResultV1::Known {
                carrying_cost: taken.cost,
                gross_gain,
                fees: trade.fee.normalized()?,
                net_result: minus(&gross_gain, &trade.fee)?,
                remainder: taken.remainder,
            });
        }
        Err(invalid())
    }

    /// The computed value of `position` on `on` in `currency`, from
    /// `ValuationEngine::value`, less the remaining known cost of its lots.
    /// `currency` must be the carrying account's currency. The difference is
    /// unavailable when the value is unknown, when the lots do not account
    /// for the quantity held, or when a remaining lot has an unknown cost.
    pub fn unrealized(
        state: &DomainState,
        position: RecordId,
        currency: UnitId,
        on: Date,
    ) -> Result<UnrealizedV1, EngineError> {
        let inventory = inventory(state, position, on)?;
        if inventory.currency.id != currency {
            return Err(invalid());
        }
        let valuation =
            ValuationEngine::value(state, &[inventory.position.quantity_account], currency, on)?;
        let [valued] = valuation.positions.as_slice() else {
            return Err(invalid());
        };
        let unavailable = |reason| Ok(UnrealizedV1::Unavailable { reason });
        let value = match &valued.value {
            HoldingValueV1::Computed(computed) => computed.value.normalized()?,
            HoldingValueV1::Unknown(why) => {
                return unavailable(UnrealizedGapV1::NoValue(why.clone()));
            }
        };
        let quantity = inventory.holdings.quantity;
        let missing = !inventory.holdings.missing_quantity.is_empty();
        let mut held = Amount::new(0, 0, quantity.unit_id)?;
        let mut cost = Amount::new(0, 0, currency)?;
        let mut unknown_cost = false;
        for lot in consumed(inventory)? {
            if lot.remaining.coefficient == 0 {
                continue;
            }
            held = held.checked_add(&lot.remaining)?;
            match lot.remaining_cost {
                SourceValue::Known(remaining) => cost = cost.checked_add(&remaining)?,
                _ => unknown_cost = true,
            }
        }
        if missing || compare(&held, &quantity)? != Ordering::Equal {
            return unavailable(UnrealizedGapV1::UntracedQuantity);
        }
        if unknown_cost {
            return unavailable(UnrealizedGapV1::UnknownCost);
        }
        Ok(UnrealizedV1::Known {
            value,
            remaining_cost: cost.normalized()?,
            difference: minus(&value, &cost)?,
        })
    }
}
