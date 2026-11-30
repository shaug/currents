//! C11 valuation: what each position in an account scope is worth on one
//! day, from a price on the position's quantity basis, beside what sources
//! report. A pre-split price never values a post-split quantity, and a
//! source total is never added to the cash and holdings it includes.
//! Cash and prices in another currency convert with the latest dated rate on
//! or before the day; without one they stay unknown. Valuation reads; it
//! writes nothing. Household valuation belongs to CUR-018 (#27).
use super::InvestmentEngine;
use super::holdings::snapshots;
use super::quantity::{account, day, posted};
use crate::catalog::{incomplete, unit};
use crate::fx::FxEngine;
use currents_types::*;
use std::collections::{BTreeMap, BTreeSet};

pub struct ValuationEngine;

/// A value a source reports as of one day. It is an assertion: valuation
/// never computes it and never adds it to a computed value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportedValueV1 {
    pub snapshot: SnapshotId,
    pub as_of: Date,
    pub value: Amount,
}

/// An amount in another currency times a dated rate, rounded half to even
/// to the valuation currency's exponent, and the exact product minus that
/// value. `rate` is the rate's observation and `observed` its day.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConvertedValueV1 {
    pub value: Amount,
    pub remainder: Amount,
    pub rate: ObservationId,
    pub observed: Date,
}

/// Quantity times price, rounded half to even to the price currency's
/// exponent, and the exact product minus that value. `price` is the
/// price's observation. A price in another currency than the valuation's
/// also has `converted`, that rounded value in the valuation currency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputedValueV1 {
    pub value: Amount,
    pub remainder: Amount,
    pub price: ObservationId,
    pub observed: Date,
    pub converted: Option<ConvertedValueV1>,
}

impl ComputedValueV1 {
    /// The value in the valuation currency.
    pub fn valued(&self) -> Amount {
        self.converted.as_ref().map_or(self.value, |c| c.value)
    }
}

/// Why a position has no computed value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnknownValueV1 {
    /// No price for the security on or before the day.
    NoPrice,
    /// Prices exist by then, but none on the position's quantity basis.
    /// `price` is the latest of them, on basis `price_basis`.
    BasisMismatch {
        price: ObservationId,
        price_basis: u32,
        position_basis: u32,
    },
    /// The chosen price is in another currency, with no rate from it to the
    /// valuation currency on or before the day.
    MissingRate { price: ObservationId },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HoldingValueV1 {
    Computed(Box<ComputedValueV1>),
    Unknown(UnknownValueV1),
}

/// One position on a day: its quantity and quantity basis, its computed or
/// unknown value, and the value the latest snapshot that lists it reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionValueV1 {
    pub position: PositionId,
    pub security: SecurityId,
    pub quantity: Amount,
    pub basis: u32,
    pub value: HoldingValueV1,
    pub reported: Option<ReportedValueV1>,
}

/// One cash account's balance in its own currency. A balance in another
/// currency than the valuation's also has `converted`, or none when no rate
/// converts it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CashValueV1 {
    pub account: AccountId,
    pub balance: Amount,
    pub converted: Option<ConvertedValueV1>,
}

/// An account scope on a day: each cash balance and position, the known
/// subtotal of the cash and computed values in the valuation currency, the
/// positions with no computed value, the cash accounts with no rate, and the
/// latest source total for exactly this scope as a separate assertion. A
/// read result, not a record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountValuationV1 {
    pub on: Date,
    pub currency: UnitId,
    pub cash: Vec<CashValueV1>,
    pub positions: Vec<PositionValueV1>,
    pub known: Amount,
    pub unknown: Vec<PositionId>,
    pub unconverted: Vec<AccountId>,
    pub source_total: Option<ReportedValueV1>,
}

/// One security's computed value in the valuation currency and its share
/// of the known subtotal, in hundredths of a percent rounded half to even.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareV1 {
    pub security: SecurityId,
    pub value: Amount,
    pub share: i128,
}

/// Allocation by known value, with the securities that have no computed
/// value listed apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllocationV1 {
    pub shares: Vec<ShareV1>,
    pub unknown: Vec<SecurityId>,
}

/// `numerator / denominator` rounded half to even; `denominator` is
/// positive.
pub(crate) fn half_even(numerator: i128, denominator: i128) -> Result<i128, EngineError> {
    let precision = EngineError::precision;
    let quotient = numerator.checked_div(denominator).ok_or_else(precision)?;
    let rest = numerator.checked_rem(denominator).ok_or_else(precision)?;
    let twice = rest
        .checked_abs()
        .and_then(|r| r.checked_mul(2))
        .ok_or_else(precision)?;
    let odd = quotient.checked_rem(2).ok_or_else(precision)? != 0;
    if twice > denominator || (twice == denominator && odd) {
        quotient
            .checked_add(numerator.signum())
            .ok_or_else(precision)
    } else {
        Ok(quotient)
    }
}

/// `amount` times `factor` in `currency`, rounded half to even to its
/// exponent, and the exact product minus that value.
fn rounded(
    amount: Amount,
    factor: Amount,
    currency: &UnitDefinition,
) -> Result<(Amount, Amount), EngineError> {
    let precision = EngineError::precision;
    let scale = amount
        .scale
        .checked_add(factor.scale)
        .ok_or_else(precision)?;
    let product = amount
        .coefficient
        .checked_mul(factor.coefficient)
        .ok_or_else(precision)?;
    let exact = Amount::new(product, scale, currency.id)?;
    let value = match scale.checked_sub(currency.exponent) {
        None | Some(0) => exact.checked_rescale(currency.exponent)?,
        Some(extra) => {
            let divisor = 10i128.checked_pow(extra.into()).ok_or_else(precision)?;
            Amount::new(half_even(product, divisor)?, currency.exponent, currency.id)?
        }
    };
    let remainder = exact.checked_add(&value.checked_neg()?)?.normalized()?;
    Ok((value, remainder))
}

/// `quantity` times `price` in the price's currency, rounded half to even to
/// its exponent, and the exact product minus that value.
pub(crate) fn priced(
    state: &DomainState,
    quantity: Amount,
    price: &SnapshotPriceV1,
) -> Result<(Amount, Amount), EngineError> {
    rounded(quantity, price.price, &unit(state, price.price.unit_id)?)
}

/// A price and the day it was observed.
pub(crate) type Dated<'s> = (Date, &'s SnapshotPriceV1);

/// Every price observed on or before `on`, oldest first. On one day a price
/// in `currency` sorts after one in another currency, and then prices sort
/// by the commit of their snapshot's receipt.
pub(crate) fn prices(
    state: &DomainState,
    currency: UnitId,
    on: Date,
) -> Result<Vec<Dated<'_>>, EngineError> {
    let mut prices = Vec::new();
    for ((_, commit), snapshot) in ordered(state, None)? {
        for price in &snapshot.prices {
            let observed = day(&price.observed)?;
            if observed <= on {
                let local = price.price.unit_id == currency;
                prices.push(((observed, local, commit), price));
            }
        }
    }
    prices.sort_by_key(|(key, _)| *key);
    Ok(prices
        .into_iter()
        .map(|((observed, ..), price)| (observed, price))
        .collect())
}

/// Among `prices`, the latest price of `security` on quantity basis `basis`,
/// and the latest price of `security` on any basis.
pub(crate) fn latest<'a, 's>(
    prices: &'a [Dated<'s>],
    security: SecurityId,
    basis: u32,
) -> (Option<&'a Dated<'s>>, Option<&'a Dated<'s>>) {
    let quoted = || {
        prices
            .iter()
            .filter(move |(_, price)| price.security == Some(security))
    };
    (
        quoted().rfind(|(_, price)| price.basis == basis),
        quoted().next_back(),
    )
}

/// `amount` converted to `currency` with the latest rate on or before `on`,
/// or none without one.
fn converted(
    state: &DomainState,
    amount: Amount,
    currency: &UnitDefinition,
    on: Date,
) -> Result<Option<ConvertedValueV1>, EngineError> {
    let Some(rate) = FxEngine::rate(state, amount.unit_id, currency.id, on)? else {
        return Ok(None);
    };
    let TemporalValue::Date { civil, .. } = rate.observed else {
        return Err(EngineError::refused("currency"));
    };
    let (value, remainder) = rounded(amount, rate.rate, currency)?;
    Ok(Some(ConvertedValueV1 {
        value,
        remainder,
        rate: rate.observation,
        observed: civil,
    }))
}

/// `quantity` times `price` in the price's currency, converted to
/// `currency` on `on` when that differs, or why it has no value. `observed`
/// is the price's day.
fn computed(
    state: &DomainState,
    quantity: Amount,
    price: &SnapshotPriceV1,
    currency: &UnitDefinition,
    (on, observed): (Date, Date),
) -> Result<HoldingValueV1, EngineError> {
    let (value, remainder) = priced(state, quantity, price)?;
    let converted = if value.unit_id == currency.id {
        None
    } else {
        let Some(converted) = converted(state, value, currency, on)? else {
            return Ok(HoldingValueV1::Unknown(UnknownValueV1::MissingRate {
                price: price.observation,
            }));
        };
        Some(converted)
    };
    Ok(HoldingValueV1::Computed(Box::new(ComputedValueV1 {
        value,
        remainder,
        price: price.observation,
        observed,
        converted,
    })))
}

/// Each snapshot on or before `on`, keyed by its as-of day and then the
/// commit of its receipt.
type Keyed<'a> = Vec<((Date, Option<CommitSeq>), &'a HoldingsSnapshotV1)>;
fn ordered(state: &DomainState, on: Option<Date>) -> Result<Keyed<'_>, EngineError> {
    let mut found = Vec::new();
    for snapshot in snapshots(state) {
        let as_of = day(&snapshot.as_of)?;
        if on.is_none_or(|on| as_of <= on) {
            let commit = state.receipt_commits().get(&snapshot.receipt).copied();
            found.push(((as_of, commit), snapshot));
        }
    }
    found.sort_by_key(|(key, _)| *key);
    Ok(found)
}

/// The total of each snapshot whose scope is exactly `scope`, in order.
fn totals(
    state: &DomainState,
    scope: &BTreeSet<AccountId>,
    on: Option<Date>,
) -> Result<Vec<ReportedValueV1>, EngineError> {
    let mut found = Vec::new();
    for ((as_of, _), snapshot) in ordered(state, on)? {
        let covered: BTreeSet<AccountId> = snapshot.scope.iter().copied().collect();
        if let Some(value) = snapshot.market_value
            && covered == *scope
        {
            found.push(ReportedValueV1 {
                snapshot: snapshot.id,
                as_of,
                value,
            });
        }
    }
    Ok(found)
}

/// `accounts` as a set: at least one, none repeated.
fn scope_of(accounts: &[AccountId]) -> Result<BTreeSet<AccountId>, EngineError> {
    let scope: BTreeSet<AccountId> = accounts.iter().copied().collect();
    if scope.is_empty() || scope.len() != accounts.len() {
        return Err(EngineError::refused("accounts"));
    }
    Ok(scope)
}

impl ValuationEngine {
    /// Value the account scope `accounts` on `on` in `currency`. Each
    /// account is an external cash account in a currency or a position's
    /// quantity account; any other account is refused. Cash in another
    /// currency converts with the latest rate on or before `on`, or is
    /// listed in `unconverted`. A position takes the latest price on or
    /// before `on`, in any currency, whose quantity basis is the position's
    /// basis on `on`; on one day a price in `currency` wins. A price in
    /// another currency converts the rounded value, or leaves it unknown
    /// without a rate. A price on another basis gives no computed value. A
    /// source total is the latest snapshot total on or before `on` whose
    /// scope is exactly `accounts`.
    pub fn value(
        state: &DomainState,
        accounts: &[AccountId],
        currency: UnitId,
        on: Date,
    ) -> Result<AccountValuationV1, EngineError> {
        let index = state.accounting().ok_or_else(incomplete)?;
        if index.prefix.through != state.through() {
            return Err(incomplete());
        }
        let currency = unit(state, currency)?;
        if currency.kind != UnitKind::Currency {
            return Err(EngineError::refused("currency"));
        }
        let scope = scope_of(accounts)?;
        let mut positions = Vec::new();
        for record in state.records().values() {
            if let AuthoritativeRecordV1::Position(p) = record
                && scope.contains(&p.quantity_account)
            {
                positions.push(p);
            }
        }
        let mut known = Amount::new(0, 0, currency.id)?;
        let mut cash = Vec::new();
        let mut unconverted = Vec::new();
        for &id in &scope {
            if positions.iter().any(|p| p.quantity_account == id) {
                continue;
            }
            let (component, current) = account(state, id)?;
            if unit(state, component.unit_id)?.kind != UnitKind::Currency
                || current.origin != AccountOriginV1::External
            {
                return Err(EngineError::refused("accounts").naming(component.id));
            }
            let balance = posted(state, id, component.unit_id, on)?;
            let converted = if balance.unit_id == currency.id {
                known = known.checked_add(&balance)?;
                None
            } else {
                let converted = converted(state, balance, &currency, on)?;
                match &converted {
                    Some(c) => known = known.checked_add(&c.value)?,
                    None => unconverted.push(id),
                }
                converted
            };
            cash.push(CashValueV1 {
                account: id,
                balance,
                converted,
            });
        }
        let prices = prices(state, currency.id, on)?;
        let mut valued = Vec::new();
        let mut unknown = Vec::new();
        for p in positions {
            let holdings = InvestmentEngine::holdings(state, p.id, on)?;
            let value = match latest(&prices, p.security, holdings.basis) {
                (Some((observed, price)), _) => {
                    let days = (on, *observed);
                    let value = computed(state, holdings.quantity, price, &currency, days)?;
                    if let HoldingValueV1::Computed(computed) = &value {
                        known = known.checked_add(&computed.valued())?;
                    }
                    value
                }
                (None, Some((_, price))) => {
                    HoldingValueV1::Unknown(UnknownValueV1::BasisMismatch {
                        price: price.observation,
                        price_basis: price.basis,
                        position_basis: holdings.basis,
                    })
                }
                (None, None) => HoldingValueV1::Unknown(UnknownValueV1::NoPrice),
            };
            if matches!(value, HoldingValueV1::Unknown(_)) {
                unknown.push(p.id);
            }
            let reported = holdings.snapshot.and_then(|s| {
                let value = s.market_value.filter(|m| m.unit_id == currency.id)?;
                Some(ReportedValueV1 {
                    snapshot: s.snapshot,
                    as_of: s.as_of,
                    value,
                })
            });
            valued.push(PositionValueV1 {
                position: p.id,
                security: p.security,
                quantity: holdings.quantity,
                basis: holdings.basis,
                value,
                reported,
            });
        }
        let source_total = totals(state, &scope, Some(on))?
            .into_iter()
            .rfind(|total| total.value.unit_id == currency.id);
        Ok(AccountValuationV1 {
            on,
            currency: currency.id,
            cash,
            positions: valued,
            known: known.normalized()?,
            unknown,
            unconverted,
            source_total,
        })
    }

    /// Allocation by known value: each security's computed value in the
    /// valuation currency and its share of `valuation`'s known subtotal,
    /// and apart from them each
    /// security with a position of unknown value. A known subtotal that is
    /// not positive has no shares and is refused.
    pub fn allocation(valuation: &AccountValuationV1) -> Result<AllocationV1, EngineError> {
        let mut values: BTreeMap<SecurityId, Amount> = BTreeMap::new();
        let mut unknown = BTreeSet::new();
        for position in &valuation.positions {
            match &position.value {
                HoldingValueV1::Computed(computed) => {
                    let zero = Amount::new(0, 0, valuation.currency)?;
                    let total = values.entry(position.security).or_insert(zero);
                    *total = total.checked_add(&computed.valued())?;
                }
                HoldingValueV1::Unknown(_) => {
                    unknown.insert(position.security);
                }
            }
        }
        if valuation.known.coefficient <= 0 {
            return Err(EngineError::refused("known"));
        }
        let mut shares = Vec::new();
        for (security, value) in values {
            let scale = value.scale.max(valuation.known.scale);
            let part = value.checked_rescale(scale)?.coefficient;
            let whole = valuation.known.checked_rescale(scale)?.coefficient;
            let hundredths = part
                .checked_mul(10_000)
                .ok_or_else(EngineError::precision)?;
            shares.push(ShareV1 {
                security,
                value,
                share: half_even(hundredths, whole)?,
            });
        }
        Ok(AllocationV1 {
            shares,
            unknown: unknown.into_iter().collect(),
        })
    }

    /// The totals sources report for exactly the account scope `accounts`,
    /// by as-of day. Each is an assertion; none is computed.
    pub fn account_history(
        state: &DomainState,
        accounts: &[AccountId],
    ) -> Result<Vec<ReportedValueV1>, EngineError> {
        totals(state, &scope_of(accounts)?, None)
    }

    /// The market values sources report for `position`, by as-of day: each
    /// snapshot whose scope covers its quantity account and that lists its
    /// security with a market value.
    pub fn position_history(
        state: &DomainState,
        position: PositionId,
    ) -> Result<Vec<ReportedValueV1>, EngineError> {
        let Some(AuthoritativeRecordV1::Position(p)) = state.records().get(&position.into()) else {
            return Err(incomplete());
        };
        let mut found = Vec::new();
        for ((as_of, _), snapshot) in ordered(state, None)? {
            if !snapshot.scope.contains(&p.quantity_account) {
                continue;
            }
            let listed = snapshot
                .holdings
                .iter()
                .find(|h| h.security == Some(p.security));
            if let Some(value) = listed.and_then(|h| h.market_value) {
                found.push(ReportedValueV1 {
                    snapshot: snapshot.id,
                    as_of,
                    value,
                });
            }
        }
        Ok(found)
    }
}
