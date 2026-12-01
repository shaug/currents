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
    account, exact, fresh_id, known_leg, owner_interpretation, slotted_entry,
};
use currents_types::{
    amount::Amount,
    commands::{AccountingIntent, DecisionPlan},
    errors::EngineError,
    ids::{AccountId, EventId, FacetId, LegId, ObservationId, RecognitionId, RecordId, UnitId},
    ledger::{AccountClass, InterpretationV1, Lifecycle, RecognitionV1, UnitKind},
    loans::{
        LoanAmountV1, LoanPaymentRecordV1, LoanPaymentV1, LoanPrincipalLegV1,
        LoanUnresolvedPortionV1,
    },
    recognition::{
        AccountOriginV1, AdoptedFacetV1, AdoptedLegV1, ControlRoleV1, InternalAccountV1,
        RecognitionTermsV1, SourceFacetBindingV1,
    },
    records::AuthoritativeRecordV1,
    state::DomainState,
    time::SourceValue,
};
use std::collections::{BTreeMap, BTreeSet};

pub struct LoanEngine;

/// Check the portion `field`, `amount`: in `unit`, never negative and within
/// the unit's exponent. Portions on one expense account post as one sum, so
/// each is checked on its own.
fn portion(
    state: &DomainState,
    unit: UnitId,
    field: &'static str,
    amount: Amount,
) -> Result<Amount, EngineError> {
    if amount.unit_id != unit || amount.coefficient < 0 {
        return Err(EngineError::refused(field));
    }
    exact(state, &amount)?;
    Ok(amount)
}

/// Check the principal leg, which moves the loan by `principal`. It binds
/// the lender's movement row when it names one, and otherwise none (ruling
/// G6). Returns the fact it binds, if any.
fn principal_leg(
    state: &DomainState,
    event: EventId,
    interpretation: &InterpretationV1,
    item: &AdoptedLegV1,
    loan: AccountId,
    principal: Amount,
) -> Result<Option<(ObservationId, FacetId)>, EngineError> {
    let leg = &item.leg;
    if leg.account_id != loan {
        return Err(EngineError::refused("principal_leg.leg.account_id").naming(leg.id));
    }
    if leg.movement.normalized()? != principal.normalized()? {
        return Err(EngineError::refused("principal_leg.leg.movement").naming(leg.id));
    }
    if !item.sources.is_empty() {
        return known_leg(state, event, interpretation, item, UnitKind::Currency).map(Some);
    }
    if leg.event_id != event {
        return Err(EngineError::refused("principal_leg.leg.event_id").naming(leg.id));
    }
    if !leg.allocations.is_empty() {
        return Err(EngineError::refused("principal_leg.leg.allocations").naming(leg.id));
    }
    if leg.unresolved_residual != SourceValue::Absent {
        return Err(EngineError::refused("principal_leg.leg.unresolved_residual").naming(leg.id));
    }
    if leg.interpretation != SourceValue::Known(interpretation.clone()) {
        return Err(EngineError::refused("principal_leg.leg.interpretation").naming(leg.id));
    }
    if !known_time(&leg.effective) {
        return Err(EngineError::refused("principal_leg.leg.effective").naming(leg.id));
    }
    if !known_time(&leg.posting) {
        return Err(EngineError::refused("principal_leg.leg.posting").naming(leg.id));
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
    /// payment to the `UnresolvedEquity` account the request names, and the
    /// record lists that account and amount as unresolved. The engine refuses
    /// a loan that is not an open external liability, a cash leg that is not
    /// an outflow from another external account in the loan's unit or whose
    /// row something already binds, negative portions, known portions that
    /// do not sum to the payment or that leave nothing for an unknown portion,
    /// an unresolved account that is not `UnresolvedEquity` or
    /// that is named for a payment with no unknown portion, an interest or fee
    /// account that is not `ExpenseFlow`, a posting the portions do not name,
    /// a posting to the loan at or before its opening's cutoff and an amount
    /// beyond its unit's exponent.
    pub fn recognize(
        state: &DomainState,
        request: &LoanPaymentV1,
    ) -> Result<DecisionPlan, EngineError> {
        version(request.schema_version)?;
        let Some(loan) = state.records().find(request.loan) else {
            return Err(incomplete());
        };
        let current = CatalogEngine::current(state, loan.id)?;
        let unit = crate::catalog::unit(state, loan.unit_id)?;
        // The catalog declares only external accounts as liabilities.
        if current.catalog.account_class != AccountClass::Liability
            || current.catalog.lifecycle != Lifecycle::Open
            || unit.kind != UnitKind::Currency
        {
            return Err(EngineError::refused("loan").naming(request.loan));
        }
        let policy = state
            .dataset_policies()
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
        if event.interpretation != SourceValue::Known(interpretation.clone()) {
            return Err(EngineError::refused("event.interpretation").naming(event.id));
        }

        // The cash leaves another external account in the loan's unit.
        let cash = &request.cash;
        let mut facts = BTreeSet::from([known_leg(
            state,
            event.id,
            interpretation,
            cash,
            UnitKind::Currency,
        )?]);
        if cash.leg.account_id == loan.account_id {
            return Err(EngineError::refused("cash.leg.account_id").naming(cash.leg.id));
        }
        // An all-unknown split adds no portion to the cash, so the unit
        // needs its own check.
        if cash.leg.movement.unit_id != loan.unit_id {
            return Err(EngineError::refused("cash.leg.movement").naming(cash.leg.id));
        }

        // The principal, the interest and each fee are never negative and
        // are in the loan's unit. The known ones sum to the payment, or,
        // with an unknown principal or interest, leave a positive rest of
        // it, so the payment is an outflow in that unit.
        let portions = &request.portions;
        let known = |field, value: LoanAmountV1| {
            value
                .known()
                .map(|amount| portion(state, loan.unit_id, field, amount))
                .transpose()
        };
        let principal = known("portions.principal", portions.principal)?;
        let interest = known("portions.interest", portions.interest.amount)?;
        // Each expense account and what it takes: the interest, then each
        // fee.
        let mut charges = vec![("portions.interest", portions.interest.account, interest)];
        for fee in &portions.fees {
            let amount = portion(state, loan.unit_id, "portions.fees", fee.amount)?;
            charges.push(("portions.fees", fee.account, Some(amount)));
        }
        let payment = cash.leg.movement;
        let mut total = payment;
        for amount in std::iter::once(principal)
            .chain(charges.iter().map(|charge| charge.2))
            .flatten()
        {
            total = total.checked_add(&amount, "portions")?;
        }
        // The rest of the payment posts to the named unresolved account
        // (ruling G7 on #33), never to the loan.
        let unknown = principal.is_none() || interest.is_none();
        let unresolved = match (unknown, request.unresolved_account) {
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
                    return Err(EngineError::refused("unresolved_account"));
                }
                Some(LoanUnresolvedPortionV1 {
                    account: unresolved,
                    amount: total.checked_neg()?,
                })
            }
            _ => return Err(EngineError::refused("unresolved_account")),
        };

        // The cash leg posts the payment and the principal leg the
        // principal. Interest and each fee post to an expense account on the
        // cash leg's dates.
        let cash_dates = (&cash.leg.effective, &cash.leg.posting);
        let mut required = BTreeMap::new();
        required.insert(cash.leg.account_id, (payment, cash_dates.0, cash_dates.1));
        let mut legs = vec![cash];
        match (&request.principal_leg, principal) {
            (Some(item), Some(principal)) if principal.coefficient != 0 => {
                if let Some(fact) = principal_leg(
                    state,
                    event.id,
                    interpretation,
                    item,
                    loan.account_id,
                    principal,
                )? && !facts.insert(fact)
                {
                    return Err(EngineError::refused("principal_leg"));
                }
                let dates = (&item.leg.effective, &item.leg.posting);
                required.insert(loan.account_id, (principal, dates.0, dates.1));
                legs.push(item);
            }
            (None, None) => {}
            (None, Some(principal)) if principal.coefficient == 0 => {}
            _ => return Err(EngineError::refused("principal_leg")),
        }
        for (field, charged, amount) in charges {
            let (_, catalog) = account(state, charged)?;
            if !matches!(
                catalog.origin,
                AccountOriginV1::Internal(InternalAccountV1 {
                    role: ControlRoleV1::ExpenseFlow,
                    ..
                })
            ) {
                return Err(EngineError::refused(field));
            }
            let Some(amount) = amount.filter(|a| a.coefficient != 0) else {
                continue;
            };
            let slot = required.entry(charged).or_insert((
                Amount::new(0, 0, loan.unit_id)?,
                cash_dates.0,
                cash_dates.1,
            ));
            slot.0 = slot.0.checked_add(&amount, "portions")?;
        }
        if let Some(rest) = &unresolved {
            required.insert(rest.account, (rest.amount, cash_dates.0, cash_dates.1));
        }
        if event.legs != legs.iter().map(|l| l.leg.id).collect::<Vec<_>>() {
            return Err(EngineError::refused("event.legs").naming(event.id));
        }
        let mut ids = BTreeSet::new();
        // The cash leg comes first, then any principal leg.
        let fresh = [
            ("id", RecordId::from(request.id)),
            ("event.id", event.id.into()),
        ]
        .into_iter()
        .chain(legs.iter().enumerate().map(|(i, l)| {
            let field = if i == 0 {
                "cash.leg.id"
            } else {
                "principal_leg.leg.id"
            };
            (field, RecordId::from(l.leg.id))
        }));
        for (field, id) in fresh {
            if !fresh_id(state, &mut ids, id.uuid()) {
                return Err(EngineError::refused(field).naming(id));
            }
        }
        let recognition = slotted_entry(state, Ok, &legs, &request.terms, &required, &mut ids)?;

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
            accounting: AccountingIntent::Recognitions(vec![recognition]),
        })
    }
}

/// Whether a loan payment record names `recognition`. Every correction and
/// segment replacement refuses such a recognition, as they refuse trades,
/// except the owner's resolution of an unresolved portion (ruling G8).
pub(crate) fn pays(state: &DomainState, recognition: &RecognitionV1) -> bool {
    state
        .records()
        .of::<LoanPaymentRecordV1>()
        .any(|p| p.recognition == recognition.id)
}

/// The loan payment whose recognition is `recognition`, if one is.
pub(crate) fn payment_of(
    state: &DomainState,
    recognition: RecognitionId,
) -> Result<Option<&LoanPaymentRecordV1>, EngineError> {
    let mut payments = state
        .records()
        .of::<LoanPaymentRecordV1>()
        .filter(|p| p.recognition == recognition);
    match (payments.next(), payments.next()) {
        (payment, None) => Ok(payment),
        _ => Err(EngineError::refused("recognition").naming(recognition)),
    }
}

/// Check that `request`, a fresh payment, resolves the unresolved portion of
/// `retired` (ruling G8). It pays the same loan with a cash leg on the same
/// account, of the same movement and on the same dates. Its principal and
/// interest are known: each keeps the amount `retired` knew, or takes one
/// where `retired` had none. Its interest keeps `retired`'s account, and its
/// fees start with `retired`'s fees. `LoanEngine::recognize` then requires the
/// portions to sum to the payment, so the new amounts sum exactly to the
/// unresolved portion. A payment with nothing unresolved has no resolution.
pub(crate) fn resolves(
    state: &DomainState,
    retired: &LoanPaymentRecordV1,
    request: &LoanPaymentV1,
) -> Result<(), EngineError> {
    if retired.unresolved.is_none() {
        return Err(EngineError::version());
    }
    let Some(cash) = state.records().find(retired.cash.leg_id) else {
        return Err(incomplete());
    };
    let paid = &request.cash.leg;
    if request.loan != retired.loan {
        return Err(EngineError::refused("loan").naming(retired.id));
    }
    if paid.account_id != cash.account_id {
        return Err(EngineError::refused("cash.leg.account_id").naming(retired.id));
    }
    if paid.movement.normalized()? != cash.movement.normalized()? {
        return Err(EngineError::refused("cash.leg.movement").naming(retired.id));
    }
    if paid.effective != cash.effective {
        return Err(EngineError::refused("cash.leg.effective").naming(retired.id));
    }
    if paid.posting != cash.posting {
        return Err(EngineError::refused("cash.leg.posting").naming(retired.id));
    }
    let (old, new) = (&retired.portions, &request.portions);
    let kept = |old: LoanAmountV1, new: LoanAmountV1| match (old, new) {
        (_, LoanAmountV1::Unknown) => Ok(false),
        (LoanAmountV1::Unknown, LoanAmountV1::Known(_)) => Ok(true),
        (LoanAmountV1::Known(prior), LoanAmountV1::Known(now)) => {
            Ok::<_, EngineError>(prior.normalized()? == now.normalized()?)
        }
    };
    if !kept(old.principal, new.principal)?
        || !kept(old.interest.amount, new.interest.amount)?
        || old.interest.account != new.interest.account
        || new.fees.len() < old.fees.len()
    {
        return Err(EngineError::refused("portions").naming(retired.id));
    }
    for (old, new) in old.fees.iter().zip(&new.fees) {
        if old.account != new.account || old.amount.normalized()? != new.amount.normalized()? {
            return Err(EngineError::refused("portions").naming(retired.id));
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
) -> Result<LoanPaymentV1, EngineError> {
    let Some(event) = next.records().find(payment.event_id) else {
        return Err(incomplete());
    };
    let leg = |id: LegId, source: Option<&SourceFacetBindingV1>| {
        let Some(leg) = next.records().find(id) else {
            return Err(incomplete());
        };
        Ok(AdoptedLegV1 {
            leg: leg.clone(),
            sources: source.into_iter().cloned().collect(),
        })
    };
    let Some(recognition) = next.records().find(payment.recognition) else {
        return Err(incomplete());
    };
    Ok(LoanPaymentV1 {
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
        unresolved_account: payment.unresolved.as_ref().map(|u| u.account),
        terms: RecognitionTermsV1 {
            recognition_id: payment.recognition,
            lineage: recognition.lineage,
            postings: recognition.postings.clone(),
            bookkeeping_date: recognition.bookkeeping_date.clone(),
            date_policy: recognition.date_policy.clone(),
        },
        interpretation: payment.interpretation.clone(),
        governing_policy: payment.governing_policy.clone(),
    })
}
