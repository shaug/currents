//! C11 valuation: what each position in an account scope is worth on one
//! day, from a price on the position's quantity basis, beside what sources
//! report. A pre-split price never values a post-split quantity, and a
//! source total is never added to the cash and holdings it includes.
//! Valuation reads; it writes nothing. FX conversion belongs to CUR-023
//! (#32) and household valuation to CUR-018 (#27).
use super::InvestmentEngine;
use super::holdings::snapshots;
use super::quantity::{account, day, posted};
use crate::catalog::{incomplete, unit};
use currents_types::*;
use std::collections::{BTreeMap, BTreeSet};

pub struct ValuationEngine;

fn invalid() -> EngineError {
    EngineError::invalid()
}

/// A value a source reports as of one day. It is an assertion: valuation
/// never computes it and never adds it to a computed value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportedValueV1 {
    pub snapshot: RecordId,
    pub as_of: Date,
    pub value: Amount,
}

/// Quantity times price, rounded half to even to the currency's exponent,
/// and the exact product minus that value. `price` is the price's
/// observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputedValueV1 {
    pub value: Amount,
    pub remainder: Amount,
    pub price: RecordId,
    pub observed: Date,
}

/// Why a position has no computed value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnknownValueV1 {
    /// No price in the currency for the security on or before the day.
    NoPrice,
    /// Prices exist by then, but none on the position's quantity basis.
    /// `price` is the latest of them, on basis `price_basis`.
    BasisMismatch {
        price: RecordId,
        price_basis: u32,
        position_basis: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HoldingValueV1 {
    Computed(ComputedValueV1),
    Unknown(UnknownValueV1),
}

/// One position on a day: its quantity and quantity basis, its computed or
/// unknown value, and the value the latest snapshot that lists it reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionValueV1 {
    pub position: RecordId,
    pub security: RecordId,
    pub quantity: Amount,
    pub basis: u32,
    pub value: HoldingValueV1,
    pub reported: Option<ReportedValueV1>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CashValueV1 {
    pub account: AccountId,
    pub balance: Amount,
}

/// An account scope on a day: each cash balance and position, the known
/// subtotal of the cash and computed values, the positions with no
/// computed value, and the latest source total for exactly this scope as a
/// separate assertion. A read result, not a record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountValuationV1 {
    pub on: Date,
    pub currency: UnitId,
    pub cash: Vec<CashValueV1>,
    pub positions: Vec<PositionValueV1>,
    pub known: Amount,
    pub unknown: Vec<RecordId>,
    pub source_total: Option<ReportedValueV1>,
}

/// One security's computed value and its share of the known subtotal, in
/// hundredths of a percent rounded half to even.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareV1 {
    pub security: RecordId,
    pub value: Amount,
    pub share: i128,
}

/// Allocation by known value, with the securities that have no computed
/// value listed apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllocationV1 {
    pub shares: Vec<ShareV1>,
    pub unknown: Vec<RecordId>,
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

/// `quantity` times `price` in `currency`.
fn computed(
    quantity: Amount,
    price: &SnapshotPriceV1,
    currency: &UnitDefinition,
    observed: Date,
) -> Result<ComputedValueV1, EngineError> {
    let precision = EngineError::precision;
    let scale = quantity
        .scale
        .checked_add(price.price.scale)
        .ok_or_else(precision)?;
    let product = quantity
        .coefficient
        .checked_mul(price.price.coefficient)
        .ok_or_else(precision)?;
    let exact = Amount::new(product, scale, currency.id)?;
    let value = match scale.checked_sub(currency.exponent) {
        None | Some(0) => exact.checked_rescale(currency.exponent)?,
        Some(extra) => {
            let divisor = 10i128.checked_pow(extra.into()).ok_or_else(precision)?;
            Amount::new(half_even(product, divisor)?, currency.exponent, currency.id)?
        }
    };
    Ok(ComputedValueV1 {
        value,
        remainder: exact.checked_add(&value.checked_neg()?)?.normalized()?,
        price: price.observation,
        observed,
    })
}

/// Each snapshot on or before `on`, keyed by its as-of day and then the
/// commit of its receipt.
type Keyed<'a> = Vec<((Date, Option<CommitSeq>), &'a HoldingsSnapshotV1)>;
fn ordered(state: &DomainState, on: Option<Date>) -> Result<Keyed<'_>, EngineError> {
    let mut found = Vec::new();
    for snapshot in snapshots(state) {
        let as_of = day(&snapshot.as_of)?;
        if on.is_none_or(|on| as_of <= on) {
            let commit = state.receipt_commits.get(&snapshot.receipt).copied();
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
        return Err(invalid());
    }
    Ok(scope)
}

impl ValuationEngine {
    /// Value the account scope `accounts` on `on` in `currency`. Each
    /// account is an external cash account in `currency` or a position's
    /// quantity account; any other account is refused. A position takes
    /// the latest price on or before `on` in `currency` whose quantity
    /// basis is the position's basis on `on`; a price on another basis
    /// gives no computed value. A source total is the latest snapshot total
    /// on or before `on` whose scope is exactly `accounts`.
    pub fn value(
        state: &DomainState,
        accounts: &[AccountId],
        currency: UnitId,
        on: Date,
    ) -> Result<AccountValuationV1, EngineError> {
        let index = state.accounting.as_ref().ok_or_else(incomplete)?;
        if index.prefix.through != state.through {
            return Err(incomplete());
        }
        let currency = unit(state, currency)?;
        if currency.kind != UnitKind::Currency {
            return Err(invalid());
        }
        let scope = scope_of(accounts)?;
        let mut positions = Vec::new();
        for record in state.records.values() {
            if let AuthoritativeRecordV1::Position(p) = record
                && scope.contains(&p.quantity_account)
            {
                positions.push(p);
            }
        }
        let mut known = Amount::new(0, 0, currency.id)?;
        let mut cash = Vec::new();
        for &id in &scope {
            if positions.iter().any(|p| p.quantity_account == id) {
                continue;
            }
            let (component, current) = account(state, id)?;
            if component.unit_id != currency.id || current.origin != AccountOriginV1::External {
                return Err(invalid());
            }
            let balance = posted(state, id, currency.id, on)?;
            known = known.checked_add(&balance)?;
            cash.push(CashValueV1 {
                account: id,
                balance,
            });
        }
        // Every price in `currency` observed on or before `on`, oldest first.
        let mut prices = Vec::new();
        for (key, snapshot) in ordered(state, None)? {
            for price in &snapshot.prices {
                let observed = day(&price.observed)?;
                if observed <= on && price.price.unit_id == currency.id {
                    prices.push(((observed, key.1), price));
                }
            }
        }
        prices.sort_by_key(|(key, _)| *key);
        let mut valued = Vec::new();
        let mut unknown = Vec::new();
        for p in positions {
            let holdings = InvestmentEngine::holdings(state, p.id, on)?;
            let quoted: Vec<_> = prices
                .iter()
                .filter(|(_, price)| price.security == Some(p.security))
                .collect();
            let compatible = quoted
                .iter()
                .rev()
                .find(|(_, price)| price.basis == holdings.basis);
            let value = match (compatible, quoted.last()) {
                (Some(((observed, _), price)), _) => {
                    let value = computed(holdings.quantity, price, &currency, *observed)?;
                    known = known.checked_add(&value.value)?;
                    HoldingValueV1::Computed(value)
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
            source_total,
        })
    }

    /// Allocation by known value: each security's computed value and its
    /// share of `valuation`'s known subtotal, and apart from them each
    /// security with a position of unknown value. A known subtotal that is
    /// not positive has no shares and is refused.
    pub fn allocation(valuation: &AccountValuationV1) -> Result<AllocationV1, EngineError> {
        let mut values: BTreeMap<RecordId, Amount> = BTreeMap::new();
        let mut unknown = BTreeSet::new();
        for position in &valuation.positions {
            match &position.value {
                HoldingValueV1::Computed(computed) => {
                    let zero = Amount::new(0, 0, valuation.currency)?;
                    let total = values.entry(position.security).or_insert(zero);
                    *total = total.checked_add(&computed.value)?;
                }
                HoldingValueV1::Unknown(_) => {
                    unknown.insert(position.security);
                }
            }
        }
        if valuation.known.coefficient <= 0 {
            return Err(invalid());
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
        position: RecordId,
    ) -> Result<Vec<ReportedValueV1>, EngineError> {
        let Some(AuthoritativeRecordV1::Position(p)) = state.records.get(&position) else {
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
