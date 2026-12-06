//! The inputs of one account's suggestions (C12, design section 9). The
//! domain decides which legs qualify at a read basis; planning groups them,
//! measures cadence and takes medians. Gathering only reads the state.
use crate::{
    activity_predicate::civil_date,
    associations::current_heads,
    catalog::unit_in,
    dependencies::stale,
    history::source_covered,
    matches::{self, ActiveKey, Lifecycle},
    organization::{OrganizationEngine, ResolvedFieldV1, Resolver, matched},
    refunds,
};
use currents_types::{
    amount::Amount,
    errors::EngineError,
    evidence::RelationshipKind,
    ids::{AccountId, CommitmentId, LegId, OrganizationId},
    ledger::{AccountComponentV1, FinancialLegV1},
    organization::{OrganizationFieldV1, OrganizationValueV1},
    planning::{
        CivilDateV1, LegKindV1, RecurrenceInputsV1, RecurrenceLegV1, VariableLegV1,
        VariableRateInputsV1,
    },
    state::DomainState,
    time::{Date, DateBasis, DateScope, ReadBasis},
};
use std::collections::{BTreeMap, BTreeSet, btree_map};

/// Both engines' inputs for one account at one basis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuggestionInputs {
    pub recurrence: RecurrenceInputsV1,
    /// One per known category of a qualifying leg, in category ID order.
    pub variable_rates: Vec<VariableRateInputsV1>,
}

/// One account's variable-spending legs: those in each known category of a
/// qualifying leg, by category, and those whose category is not known. A
/// category whose legs the filter drops holds none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VariableLegs {
    pub categories: BTreeMap<OrganizationId, Vec<VariableLegV1>>,
    pub unknown: Vec<VariableLegV1>,
}
impl VariableLegs {
    /// The legs in `category`.
    pub fn in_category(&self, category: OrganizationId) -> &[VariableLegV1] {
        self.categories.get(&category).map_or(&[], Vec::as_slice)
    }
}

/// The recurrence and variable-rate inputs of `account` at `basis`, which
/// must name `state`'s commit and give an effective end. `key` gives each
/// stored occurrence key's active key, as the service builds it.
pub fn gather(
    state: &DomainState,
    basis: &ReadBasis,
    account: AccountId,
    key: ActiveKey<'_>,
) -> Result<SuggestionInputs, EngineError> {
    if basis.through_commit != state.through() {
        return Err(stale());
    }
    let records = state.records();
    if !(records.of::<AccountComponentV1>()).any(|a| a.account_id == account) {
        return Err(EngineError::refused("account"));
    }
    let as_of = (basis.effective_scope.end).ok_or_else(|| EngineError::refused("basis"))?;
    let legs = Legs::read(state, account, key)?;
    let mut units = BTreeMap::new();
    let mut recurrence = vec![];
    for q in &legs.qualifying {
        let unit = q.leg.movement.unit_id();
        if let btree_map::Entry::Vacant(slot) = units.entry(unit) {
            slot.insert(unit_in(records.into(), unit)?);
        }
        let party = match legs
            .resolver
            .resolve(q.leg.id, OrganizationFieldV1::Party)?
        {
            ResolvedFieldV1::Known {
                value: OrganizationValueV1::Reference(party),
                ..
            } => Some(party),
            _ => None,
        };
        let kind = if legs.transfers.contains(&q.leg.id) {
            LegKindV1::Transfer
        } else {
            LegKindV1::Activity
        };
        let commitments = legs.commitments.get(&q.leg.id);
        recurrence.push(RecurrenceLegV1 {
            leg: q.leg.id,
            account,
            party,
            kind,
            amount: q.leg.movement,
            date: CivilDateV1(q.date),
            date_basis: q.basis,
            pending: q.pending,
            commitments: commitments.map_or_else(Vec::new, |c| c.iter().copied().collect()),
        });
    }
    let complete_months = complete_months(state, account, &legs.qualifying, as_of)?;
    let variable_rates = (legs.variable(state)?.categories.into_iter())
        .map(|(category, legs)| VariableRateInputsV1 {
            basis: basis.clone(),
            account,
            category: Some(category),
            as_of: CivilDateV1(as_of),
            legs,
            complete_months: complete_months.clone(),
        })
        .collect();
    Ok(SuggestionInputs {
        recurrence: RecurrenceInputsV1 {
            basis: basis.clone(),
            legs: recurrence,
            units: units.into_values().collect(),
        },
        variable_rates,
    })
}

/// `account`'s qualifying legs that variable spending counts, by category.
/// The filter drops legs in a live `Transfer` association, linked refund
/// legs and legs with an active occurrence match. A leg counts in a category
/// with its whole amount, or with the sum of its split's portions there.
pub fn variable_legs(
    state: &DomainState,
    account: AccountId,
    key: ActiveKey<'_>,
) -> Result<VariableLegs, EngineError> {
    Legs::read(state, account, key)?.variable(state)
}

/// A live or pending leg on the account, with its civil date and the basis
/// that dates it.
struct Qualifying<'s> {
    leg: &'s FinancialLegV1,
    date: Date,
    basis: DateBasis,
    pending: bool,
}

/// What both engines' inputs read from the state for one account.
struct Legs<'s> {
    qualifying: Vec<Qualifying<'s>>,
    /// Every leg of a live `Transfer` association.
    transfers: BTreeSet<LegId>,
    /// The commitments of each leg's active matches.
    commitments: BTreeMap<LegId, BTreeSet<CommitmentId>>,
    resolver: Resolver<'s>,
}
impl<'s> Legs<'s> {
    /// A leg qualifies when it is on `account` and live, or pending with an
    /// adoption no expiry or posting has consumed, and has a civil effective
    /// or posting date. A merged duplicate leaves only its survivor live.
    fn read(
        state: &'s DomainState,
        account: AccountId,
        key: ActiveKey<'_>,
    ) -> Result<Self, EngineError> {
        let mut qualifying = vec![];
        for leg in state.records().legs_on(account) {
            let pending = match matches::lifecycle(state, leg.id)? {
                Lifecycle::Posted => false,
                Lifecycle::Pending => true,
                Lifecycle::Released => continue,
            };
            let dated = [DateBasis::Effective, DateBasis::Posting]
                .into_iter()
                .find_map(|b| civil_date(b, &leg.effective, &leg.posting).map(|d| (d, b)));
            if let Some((date, basis)) = dated {
                qualifying.push(Qualifying {
                    leg,
                    date,
                    basis,
                    pending,
                });
            }
        }
        let transfers = (current_heads(state).into_values())
            .filter(|head| head.kind == RelationshipKind::Transfer)
            .flat_map(|head| head.legs)
            .collect();
        Ok(Self {
            qualifying,
            transfers,
            commitments: matches::commitments_by_leg(state, key)?,
            resolver: OrganizationEngine::resolver(state),
        })
    }

    fn variable(&self, state: &DomainState) -> Result<VariableLegs, EngineError> {
        let refunds = refunds::linked(state);
        let mut found = VariableLegs::default();
        for q in &self.qualifying {
            let id = q.leg.id;
            let resolved = self.resolver.resolve(id, OrganizationFieldV1::Category)?;
            let categories: Vec<OrganizationId> = match &resolved {
                ResolvedFieldV1::Known {
                    value: OrganizationValueV1::Reference(category),
                    ..
                } => vec![*category],
                ResolvedFieldV1::Split { portions, .. } => {
                    portions.iter().map(|p| p.category).collect()
                }
                _ => vec![],
            };
            for category in &categories {
                found.categories.entry(*category).or_default();
            }
            if self.transfers.contains(&id)
                || refunds.contains_key(&id)
                || self.commitments.contains_key(&id)
            {
                continue;
            }
            let variable = |amount: Amount| VariableLegV1 {
                leg: id,
                amount,
                date: CivilDateV1(q.date),
                pending: q.pending,
            };
            if categories.is_empty() {
                found.unknown.push(variable(q.leg.movement));
            }
            for category in categories {
                let under = BTreeSet::from([category]);
                if let Some(amount) = matched(q.leg.movement, &resolved, &under)? {
                    found
                        .categories
                        .entry(category)
                        .or_default()
                        .push(variable(amount));
                }
            }
        }
        Ok(found)
    }
}

/// The first day of each of the three latest calendar months that end on or
/// before `as_of`, oldest first, that `source_covered` reports covered for
/// `account` on every basis that dates one of `legs`.
fn complete_months(
    state: &DomainState,
    account: AccountId,
    legs: &[Qualifying<'_>],
    as_of: Date,
) -> Result<Vec<CivilDateV1>, EngineError> {
    let bases: BTreeSet<DateBasis> = legs.iter().map(|q| q.basis).collect();
    let earlier = |day: Date| (day.previous_day()).ok_or_else(|| EngineError::refused("basis"));
    let mut last = match as_of.next_day() {
        Some(next) if next.day() != 1 => earlier(first_day(as_of))?,
        _ => as_of,
    };
    let mut complete = vec![];
    for _ in 0..3 {
        let first = first_day(last);
        let mut covered = !bases.is_empty();
        for basis in &bases {
            let dates = DateScope {
                start: Some(first),
                end: Some(last),
                basis: *basis,
            };
            covered = covered && source_covered(state, account, &dates)?;
        }
        if covered {
            complete.push(CivilDateV1(first));
        }
        last = earlier(first)?;
    }
    complete.reverse();
    Ok(complete)
}

/// The first day of `date`'s month, which every month has.
fn first_day(date: Date) -> Date {
    date.replace_day(1).unwrap_or(date)
}
