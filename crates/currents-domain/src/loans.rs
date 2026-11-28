//! Loan payments (C11). A payment whose principal, interest and fees are
//! known posts as one recognition: the cash leaves the paying account, the
//! loan falls by the principal only, and interest and fees go to expense.
//! The payment record classifies each portion, so principal never reads as
//! spending and interest never reads as debt reduction.
use crate::catalog::{CatalogEngine, incomplete, known_time, version};
use crate::investments::quantity::{
    Expected, account, entry_by, exact, known_leg, owner_interpretation,
};
use crate::lookup::Lookup;
use currents_types::*;
use std::collections::BTreeSet;

pub struct LoanEngine;

fn invalid() -> EngineError {
    EngineError::invalid()
}

/// The known amount of `portion`, in `unit`, never negative and within the
/// unit's exponent. Portions on one expense account post as one sum, so each
/// is checked on its own. A later leaf of #33 accepts an unknown portion.
fn known(lookup: &Lookup, unit: UnitId, portion: &LoanPortionV1) -> Result<Amount, EngineError> {
    let SourceValue::Known(amount) = portion.amount else {
        return Err(EngineError::version());
    };
    if amount.unit_id != unit || amount.coefficient < 0 {
        return Err(invalid());
    }
    exact(lookup, &amount)?;
    Ok(amount)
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
    /// Plan a loan payment whose principal, interest and fees are known. The
    /// plan holds the event, the cash leg, the principal leg when the
    /// principal is not zero, one loan payment record and one `Activity`
    /// recognition. The recognition credits the cash account by the payment,
    /// debits the loan by the principal and debits each interest or fee
    /// account by its amount. The engine refuses a loan that is not an open
    /// external liability, a cash leg that is not an outflow from another
    /// external account in the loan's unit or whose row something already
    /// binds, portions that are unknown, negative or do not sum to the
    /// payment, an interest or fee account that is not `ExpenseFlow`, a
    /// posting the portions do not name, a posting to the loan at or before
    /// its opening's cutoff and an amount beyond its unit's exponent.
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

        // The principal, then the interest, then each fee. They are never
        // negative, are in the loan's unit and sum to the payment, so the
        // payment is an outflow in that unit.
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
        for portion in &request.portions {
            total = total.checked_add(&known(&lookup, loan.unit_id, portion)?)?;
        }
        if total.coefficient != 0 {
            return Err(invalid());
        }

        // The cash leg posts the payment and the principal leg the
        // principal. Interest and each fee post to an expense account on the
        // cash leg's dates.
        let cash_dates = (&cash.leg.effective, &cash.leg.posting);
        let mut required = Expected::<AccountId>::new();
        required.insert(cash.leg.account_id, (payment, cash_dates.0, cash_dates.1));
        let mut legs = vec![cash];
        let principal = known(&lookup, loan.unit_id, principal)?;
        match (&request.principal_leg, principal.coefficient != 0) {
            (Some(item), true) => {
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
            (None, false) => {}
            _ => return Err(invalid()),
        }
        for charge in std::iter::once(interest).chain(fees) {
            let amount = known(&lookup, loan.unit_id, charge)?;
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
            if amount.coefficient == 0 {
                continue;
            }
            let slot = required.entry(charge.account).or_insert((
                Amount::new(0, 0, loan.unit_id)?,
                cash_dates.0,
                cash_dates.1,
            ));
            slot.0 = slot.0.checked_add(&amount)?;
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
        let recognition = entry_by(&lookup, &legs, &request.terms, &required, &mut ids, Ok)?;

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

/// Whether a loan payment posts through `recognition`. Until a later ticket
/// defines how a loan payment is corrected (ruling G8), a correction refuses
/// such a recognition, and so does a segment replacement that would issue it
/// again.
pub(crate) fn pays(state: &DomainState, recognition: RecognitionId) -> bool {
    state.records.values().any(|record| {
        matches!(record, AuthoritativeRecordV1::LoanPayment(p) if p.recognition == recognition)
    })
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
            unresolved_account: None,
            opening: None,
        },
        interpretation: payment.interpretation.clone(),
        governing_policy: payment.governing_policy.clone(),
    })
}
