//! Loan payments (C11). A payment posts as one recognition: the cash leaves
//! the paying account, the loan falls by the principal only, and interest
//! and fees go to expense. When the principal or the interest is unknown, the
//! rest of the payment posts to a named unresolved-equity account, so the
//! loan never falls by a guess. The payment record classifies each portion,
//! so principal never reads as spending and interest never reads as debt
//! reduction. The owner resolves an unresolved portion later through the
//! leg correction route (`CorrectionEngine::resolve_loan_payment`).
use crate::catalog::{CatalogEngine, incomplete, known_time, version};
use crate::investments::quantity::{
    account, exact, known_leg, owner_interpretation, slotted_entry,
};
use crate::lookup::Lookup;
use currents_types::*;
use std::collections::{BTreeMap, BTreeSet};

pub struct LoanEngine;

fn invalid() -> EngineError {
    EngineError::invalid()
}

/// The amount of `portion`, in `unit`, never negative and within the unit's
/// exponent, or `None` for a principal or interest that is `Unknown`.
/// Portions on one expense account post as one sum, so each is checked on
/// its own.
fn amount(
    lookup: &Lookup,
    unit: UnitId,
    portion: &LoanPortionV1,
) -> Result<Option<Amount>, EngineError> {
    let amount = match portion.amount {
        SourceValue::Known(amount) => amount,
        SourceValue::Unknown if portion.class != LoanPortionClassV1::Fee => return Ok(None),
        _ => return Err(invalid()),
    };
    if amount.unit_id != unit || amount.coefficient < 0 {
        return Err(invalid());
    }
    exact(lookup, &amount)?;
    Ok(Some(amount))
}

/// Check the principal leg, which moves the loan by `principal`. It binds
/// the lender's movement row when it names one, and otherwise none (ruling
/// G6). Returns the fact it binds, if any.
fn principal_leg(
    lookup: &Lookup,
    event: RecordId,
    interpretation: &InterpretationV1,
    item: &AdoptedLegV1,
    loan: AccountId,
    principal: Amount,
) -> Result<Option<(RecordId, RecordId)>, EngineError> {
    let leg = &item.leg;
    if leg.account_id != loan || leg.movement.normalized()? != principal.normalized()? {
        return Err(invalid());
    }
    if !item.sources.is_empty() {
        return known_leg(lookup, event, interpretation, item, UnitKind::Currency).map(Some);
    }
    if leg.id.0.is_nil()
        || leg.event_id != event
        || !leg.relationships.is_empty()
        || !leg.allocations.is_empty()
        || leg.unresolved_residual != SourceValue::Absent
        || leg.interpretation != SourceValue::Known(interpretation.clone())
        || !known_time(&leg.effective)
        || !known_time(&leg.posting)
    {
        return Err(invalid());
    }
    Ok(None)
}

impl LoanEngine {
    /// Plan a loan payment. The plan holds the event, the cash leg, the
    /// principal leg when the principal is known and not zero, one loan
    /// payment record and one `Activity` recognition. The recognition credits
    /// the cash account by the payment, debits the loan by a known principal
    /// and debits each interest or fee account by its known amount. When the
    /// principal, the interest or both are unknown, it debits the rest of the
    /// payment to the `UnresolvedEquity` account the terms name, and the
    /// record lists that account and amount as unresolved. The engine refuses
    /// a loan that is not an open external liability, a cash leg that is not
    /// an outflow from another external account in the loan's unit or whose
    /// row something already binds, negative portions, known portions that
    /// do not sum to the payment or that leave nothing for an unknown portion,
    /// an unknown fee, an unresolved account that is not `UnresolvedEquity` or
    /// that is named for a payment with no unknown portion, an interest or fee
    /// account that is not `ExpenseFlow`, a posting the portions do not name,
    /// a posting to the loan at or before its opening's cutoff and an amount
    /// beyond its unit's exponent.
    pub fn recognize(
        state: &DomainState,
        request: &RecordLoanPaymentV1,
    ) -> Result<DecisionPlan, EngineError> {
        let lookup = Lookup::new(state);
        version(request.schema_version)?;
        let Some(AuthoritativeRecordV1::AccountComponent(loan)) = state.records.get(&request.loan)
        else {
            return Err(incomplete());
        };
        let current = CatalogEngine::current(state, loan.id)?;
        let unit = lookup.unit(loan.unit_id)?;
        // The catalog declares only external accounts as liabilities.
        if current.catalog.account_class != AccountClass::Liability
            || current.catalog.lifecycle != Lifecycle::Open
            || unit.kind != UnitKind::Currency
        {
            return Err(invalid());
        }
        let policy = state
            .dataset_policies
            .get(&(
                request.governing_policy.id,
                request.governing_policy.version,
            ))
            .ok_or_else(incomplete)?;
        if policy.id != request.governing_policy.id
            || policy.version != request.governing_policy.version
        {
            return Err(incomplete());
        }
        let interpretation = &request.interpretation;
        owner_interpretation(state, interpretation)?;
        let event = &request.event;
        if event.interpretation != SourceValue::Known(interpretation.clone())
            || !event.relationships.is_empty()
        {
            return Err(invalid());
        }

        // The cash leaves another external account in the loan's unit.
        let cash = &request.cash;
        let mut facts = BTreeSet::from([known_leg(
            &lookup,
            event.id,
            interpretation,
            cash,
            UnitKind::Currency,
        )?]);
        if cash.leg.account_id == loan.account_id {
            return Err(invalid());
        }
        // An all-unknown split adds no portion to the cash, so the unit
        // needs its own check.
        if cash.leg.movement.unit_id != loan.unit_id {
            return Err(invalid());
        }

        // The principal, then the interest, then each fee. They are never
        // negative and are in the loan's unit. The known ones sum to the
        // payment, or, with an unknown one, leave a positive rest of it, so
        // the payment is an outflow in that unit.
        let [principal, interest, fees @ ..] = request.portions.as_slice() else {
            return Err(invalid());
        };
        if principal.class != LoanPortionClassV1::Principal
            || principal.account != loan.account_id
            || interest.class != LoanPortionClassV1::Interest
            || fees.iter().any(|f| f.class != LoanPortionClassV1::Fee)
        {
            return Err(invalid());
        }
        let payment = cash.leg.movement;
        let mut total = payment;
        let mut amounts = Vec::with_capacity(request.portions.len());
        for portion in &request.portions {
            let amount = amount(&lookup, loan.unit_id, portion)?;
            if let Some(amount) = amount {
                total = total.checked_add(&amount)?;
            }
            amounts.push(amount);
        }
        // The rest of the payment posts to the named unresolved account
        // (ruling G7 on #33), never to the loan.
        let unresolved = match (amounts.contains(&None), request.terms.unresolved_account) {
            (false, None) if total.coefficient == 0 => None,
            (true, Some(unresolved)) if total.coefficient < 0 => {
                let (_, catalog) = account(state, unresolved)?;
                if !matches!(
                    catalog.origin,
                    AccountOriginV1::Internal(InternalAccountV1 {
                        role: ControlRoleV1::UnresolvedEquity,
                        ..
                    })
                ) {
                    return Err(invalid());
                }
                Some(LoanUnresolvedPortionV1 {
                    account: unresolved,
                    amount: total.checked_neg()?,
                })
            }
            _ => return Err(invalid()),
        };

        // The cash leg posts the payment and the principal leg the
        // principal. Interest and each fee post to an expense account on the
        // cash leg's dates.
        let cash_dates = (&cash.leg.effective, &cash.leg.posting);
        let mut required = BTreeMap::new();
        required.insert(cash.leg.account_id, (payment, cash_dates.0, cash_dates.1));
        let mut legs = vec![cash];
        match (&request.principal_leg, amounts[0]) {
            (Some(item), Some(principal)) if principal.coefficient != 0 => {
                if let Some(fact) = principal_leg(
                    &lookup,
                    event.id,
                    interpretation,
                    item,
                    loan.account_id,
                    principal,
                )? && !facts.insert(fact)
                {
                    return Err(invalid());
                }
                let dates = (&item.leg.effective, &item.leg.posting);
                required.insert(loan.account_id, (principal, dates.0, dates.1));
                legs.push(item);
            }
            (None, None) => {}
            (None, Some(principal)) if principal.coefficient == 0 => {}
            _ => return Err(invalid()),
        }
        for (charge, amount) in std::iter::once(interest).chain(fees).zip(&amounts[1..]) {
            let (_, catalog) = account(state, charge.account)?;
            if !matches!(
                catalog.origin,
                AccountOriginV1::Internal(InternalAccountV1 {
                    role: ControlRoleV1::ExpenseFlow,
                    ..
                })
            ) {
                return Err(invalid());
            }
            let Some(amount) = amount.filter(|a| a.coefficient != 0) else {
                continue;
            };
            let slot = required.entry(charge.account).or_insert((
                Amount::new(0, 0, loan.unit_id)?,
                cash_dates.0,
                cash_dates.1,
            ));
            slot.0 = slot.0.checked_add(&amount)?;
        }
        if let Some(rest) = &unresolved {
            required.insert(rest.account, (rest.amount, cash_dates.0, cash_dates.1));
        }
        if event.legs != legs.iter().map(|l| l.leg.id).collect::<Vec<_>>() {
            return Err(invalid());
        }
        let mut ids = BTreeSet::new();
        let fresh = [request.id, event.id]
            .into_iter()
            .chain(legs.iter().map(|l| RecordId(l.leg.id.0)));
        for id in fresh {
            if id.0.is_nil() || !ids.insert(id) || state.records.contains_key(&id) {
                return Err(invalid());
            }
        }
        // The recognition keeps no unresolved account; the record names it.
        let terms = RecognitionTermsV1 {
            unresolved_account: None,
            ..request.terms.clone()
        };
        let recognition = slotted_entry(&lookup, Ok, &legs, &terms, &required, &mut ids)?;

        let payment = LoanPaymentRecordV1 {
            id: request.id,
            schema_version: 1,
            loan: request.loan,
            event_id: event.id,
            cash: AdoptedFacetV1 {
                leg_id: cash.leg.id,
                source: cash.sources[0].clone(),
            },
            principal_leg: request
                .principal_leg
                .as_ref()
                .map(|item| LoanPrincipalLegV1 {
                    leg_id: item.leg.id,
                    source: item.sources.first().cloned(),
                }),
            portions: request.portions.clone(),
            unresolved,
            recognition: request.terms.recognition_id,
            interpretation: interpretation.clone(),
            governing_policy: request.governing_policy.clone(),
        };
        let mut records = vec![AuthoritativeRecordV1::FinancialEvent(event.clone())];
        records.extend(
            legs.iter()
                .map(|l| AuthoritativeRecordV1::FinancialLeg(l.leg.clone())),
        );
        records.push(AuthoritativeRecordV1::LoanPayment(payment));
        records.push(AuthoritativeRecordV1::Recognition(recognition.clone()));
        Ok(DecisionPlan {
            records,
            invalidations: vec![],
            accounting: AccountingIntent::Recognition(recognition),
        })
    }
}

/// Whether a loan payment record names `recognition`. Every correction and
/// segment replacement refuses such a recognition, as they refuse trades,
/// except the owner's resolution of an unresolved portion (ruling G8).
pub(crate) fn pays(state: &DomainState, recognition: &RecognitionV1) -> bool {
    state.records.values().any(|record| {
        matches!(record, AuthoritativeRecordV1::LoanPayment(p) if p.recognition == recognition.id)
    })
}

/// The loan payment whose recognition is `recognition`, if one is.
pub(crate) fn payment_of(
    state: &DomainState,
    recognition: RecognitionId,
) -> Result<Option<&LoanPaymentRecordV1>, EngineError> {
    let mut payments = state.records.values().filter_map(|record| match record {
        AuthoritativeRecordV1::LoanPayment(p) if p.recognition == recognition => Some(p),
        _ => None,
    });
    match (payments.next(), payments.next()) {
        (payment, None) => Ok(payment),
        _ => Err(invalid()),
    }
}

/// Check that `request`, a fresh payment, resolves the unresolved portion of
/// `retired` (ruling G8). It pays the same loan with a cash leg on the same
/// account, of the same movement and on the same dates. It keeps each of
/// `retired`'s portions in order, with its class and account. A known portion
/// keeps its amount, an unknown one takes a known amount, and fees may
/// follow. `LoanEngine::recognize` then requires every portion to be known
/// and the portions to sum to the payment, so the new amounts sum exactly to
/// the unresolved portion. A payment with nothing unresolved has no
/// resolution.
pub(crate) fn resolves(
    state: &DomainState,
    retired: &LoanPaymentRecordV1,
    request: &RecordLoanPaymentV1,
) -> Result<(), EngineError> {
    if retired.unresolved.is_none() {
        return Err(EngineError::version());
    }
    let Some(AuthoritativeRecordV1::FinancialLeg(cash)) =
        state.records.get(&RecordId(retired.cash.leg_id.0))
    else {
        return Err(incomplete());
    };
    let paid = &request.cash.leg;
    if request.loan != retired.loan
        || paid.account_id != cash.account_id
        || paid.movement.normalized()? != cash.movement.normalized()?
        || paid.effective != cash.effective
        || paid.posting != cash.posting
        || request.portions.len() < retired.portions.len()
    {
        return Err(invalid());
    }
    for (old, new) in retired.portions.iter().zip(&request.portions) {
        let SourceValue::Known(amount) = new.amount else {
            return Err(invalid());
        };
        let kept = match old.amount {
            SourceValue::Known(prior) => prior.normalized()? == amount.normalized()?,
            _ => true,
        };
        if old.class != new.class || old.account != new.account || !kept {
            return Err(invalid());
        }
    }
    Ok(())
}

/// The request whose plan holds `payment` and the records `next` holds for
/// it: its event, its legs and its recognition. Replay derives the plan
/// again from the prior prefix with it.
pub(crate) fn request_of(
    next: &DomainState,
    payment: &LoanPaymentRecordV1,
) -> Result<RecordLoanPaymentV1, EngineError> {
    let Some(AuthoritativeRecordV1::FinancialEvent(event)) = next.records.get(&payment.event_id)
    else {
        return Err(incomplete());
    };
    let leg = |id: LegId, source: Option<&SourceFacetBindingV1>| {
        let Some(AuthoritativeRecordV1::FinancialLeg(leg)) = next.records.get(&RecordId(id.0))
        else {
            return Err(incomplete());
        };
        Ok(AdoptedLegV1 {
            leg: leg.clone(),
            sources: source.into_iter().cloned().collect(),
        })
    };
    let Some(AuthoritativeRecordV1::Recognition(recognition)) =
        next.records.get(&RecordId(payment.recognition.0))
    else {
        return Err(incomplete());
    };
    Ok(RecordLoanPaymentV1 {
        schema_version: payment.schema_version,
        id: payment.id,
        loan: payment.loan,
        event: event.clone(),
        cash: leg(payment.cash.leg_id, Some(&payment.cash.source))?,
        principal_leg: payment
            .principal_leg
            .as_ref()
            .map(|p| leg(p.leg_id, p.source.as_ref()))
            .transpose()?,
        portions: payment.portions.clone(),
        terms: RecognitionTermsV1 {
            recognition_id: payment.recognition,
            lineage: recognition.lineage,
            postings: recognition.postings.clone(),
            bookkeeping_date: recognition.bookkeeping_date.clone(),
            date_policy: recognition.date_policy.clone(),
            unresolved_account: payment.unresolved.as_ref().map(|u| u.account),
            opening: None,
        },
        interpretation: payment.interpretation.clone(),
        governing_policy: payment.governing_policy.clone(),
    })
}
