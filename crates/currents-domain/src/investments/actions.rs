//! Reinvested dividends and corporate actions. A reinvested dividend is an
//! income adoption and a buy that commit together. A split applies its exact
//! ratio to each position's quantity on its effective day, posts no currency
//! and starts the security's next quantity basis; cash paid for a fraction
//! it leaves is a separate recognition. Any other corporate action stays
//! evidence and an unresolved record, and changes no quantity. A correction
//! of a security's latest split retires it for a corrected split.
use super::InvestmentEngine;
use super::quantity::{
    Expected, Slot, account, day, entry, fresh_id, known_leg, owner_interpretation,
};
use crate::catalog::{incomplete, version};
use crate::dependents::{self, Change, Dependents};
use crate::recognition::{RecognitionEngine, fact, restore};
use crate::replay::Transition;
use currents_types::{
    amount::Amount,
    commands::{AccountingIntent, DecisionPlan, NoEffectV1},
    errors::EngineError,
    ids::{CorporateActionId, PositionId, RecognitionId, RecordId, SecurityId, UnitId},
    investments::{
        CashInLieuRequestV1, CashInLieuV1, CorporateActionRequestTermsV1, CorporateActionRequestV1,
        CorporateActionTermsV1, CorporateActionV1, DisposalBasisV1, LotTransferV1, PositionV1,
        ReinvestmentRequestV1, ReinvestmentV1, SplitActionV1, SplitAdjustmentRequestV1,
        SplitAdjustmentV1, SplitCorrectionRequestV1, SplitCorrectionV1, SplitRequestV1, SplitV1,
        TradeSideV1,
    },
    ledger::{CorrectionV1, RecognitionV1, UnitKind},
    measure::Quantity,
    recognition::{
        AccountOriginV1, AdoptedFacetV1, AdoptedLegV1, ControlRoleV1, RecognitionTermsV1,
    },
    records::AuthoritativeRecordV1,
    state::DomainState,
    time::{Date, SourceValue, TemporalValue},
};
use std::collections::{BTreeMap, BTreeSet};

/// Each corporate action no split correction retires.
pub(crate) fn actions(state: &DomainState) -> impl Iterator<Item = &CorporateActionV1> {
    let retired: BTreeSet<CorporateActionId> = state
        .records()
        .of::<SplitCorrectionV1>()
        .map(|c| c.retired_action)
        .collect();
    state
        .records()
        .of::<CorporateActionV1>()
        .filter(move |action| !retired.contains(&action.id))
}

/// The effective day of the latest committed split of `security`.
pub(crate) fn latest_split(
    state: &DomainState,
    security: SecurityId,
) -> Result<Option<Date>, EngineError> {
    Ok(split_days(state, security)?.into_iter().max())
}

/// The effective day of each committed split of `security`.
fn split_days(state: &DomainState, security: SecurityId) -> Result<Vec<Date>, EngineError> {
    let mut days = Vec::new();
    for action in actions(state) {
        if action.security == security && matches!(action.terms, CorporateActionTermsV1::Split(_)) {
            days.push(day(&action.effective)?);
        }
    }
    Ok(days)
}

/// The quantity basis of `security` on `on`: 1, plus each split effective
/// by then.
pub(crate) fn basis(
    state: &DomainState,
    security: SecurityId,
    on: Date,
) -> Result<u32, EngineError> {
    let splits = split_days(state, security)?
        .into_iter()
        .filter(|effective| *effective <= on)
        .count();
    u32::try_from(splits)
        .ok()
        .and_then(|n| n.checked_add(1))
        .ok_or_else(|| EngineError::refused("security").naming(security))
}

/// Each unsupported corporate action on `security` effective by `through`.
pub(crate) fn unresolved(
    state: &DomainState,
    security: SecurityId,
    through: Date,
) -> Result<Vec<CorporateActionId>, EngineError> {
    let mut found = Vec::new();
    for action in actions(state) {
        if action.security == security
            && matches!(action.terms, CorporateActionTermsV1::Unsupported(_))
            && day(&action.effective)? <= through
        {
            found.push(action.id);
        }
    }
    Ok(found)
}

/// Refuse a quantity of `security` dated before its latest split: that
/// split already posted the quantity held before it.
pub(crate) fn after_splits(
    state: &DomainState,
    security: SecurityId,
    effective: &TemporalValue,
) -> Result<(), EngineError> {
    let Some(latest) = latest_split(state, security)? else {
        return Ok(());
    };
    if day(effective)? < latest {
        return Err(EngineError::refused("effective"));
    }
    Ok(())
}

/// The quantity live recognitions post to `position` before `effective`.
/// A posting on or after it is refused: its basis would be unclear. For a
/// split correction, `retired` is the day of the split it retires: a
/// posting on or after that day stays on the later basis, so it is skipped
/// when it follows `effective` and refused otherwise.
fn held_before(
    state: &DomainState,
    position: &PositionV1,
    unit: UnitId,
    effective: Date,
    retired: Option<Date>,
) -> Result<Amount, EngineError> {
    let index = state.accounting().ok_or_else(incomplete)?;
    let mut held = Amount::new(0, 0, unit)?;
    for (id, posting) in index.live_postings(position.quantity_account) {
        let on = day(&posting.effective)?;
        if let Some(retired) = retired
            && on >= retired
        {
            if on <= effective {
                return Err(EngineError::refused("effective").naming(id));
            }
            continue;
        }
        if on >= effective {
            return Err(EngineError::refused("effective").naming(id));
        }
        held = held.checked_add(&posting.amount, "quantity")?;
    }
    held.normalized()
}

/// `held` times the split's ratio, exactly, and that quantity truncated to
/// `exponent` places. An exact quantity with no decimal form within 18
/// places is refused; the engine never rounds it.
fn ratio(held: Amount, split: &SplitV1, exponent: u8) -> Result<(Amount, Amount), EngineError> {
    let (n, d) = (split.ratio.numerator(), split.ratio.denominator());
    let (n, d) = (i128::from(n), i128::from(d));
    let exact = (exponent..=18)
        .find_map(|scale| held.checked_ratio(n, d, scale).ok())
        .ok_or_else(EngineError::precision)?;
    let places = exact
        .scale
        .checked_sub(exponent)
        .ok_or_else(|| EngineError::refused("terms"))?;
    let divisor = 10i128
        .checked_pow(u32::from(places))
        .ok_or_else(EngineError::precision)?;
    let kept = exact
        .coefficient
        .checked_div(divisor)
        .ok_or_else(EngineError::precision)?;
    Ok((exact, Amount::new(kept, exponent, held.unit_id)?))
}

/// Each item of `items` by its position; a position named twice is refused.
fn by_position<'a, T>(
    field: &'static str,
    items: &'a [T],
    position: impl Fn(&T) -> PositionId,
) -> Result<BTreeMap<PositionId, &'a T>, EngineError> {
    let mut found = BTreeMap::new();
    for item in items {
        let id = position(item);
        if found.insert(id, item).is_some() {
            return Err(EngineError::refused(field).naming(id));
        }
    }
    Ok(found)
}

/// Whether `recognition` is either half of a reinvested dividend: the
/// recognition of the dividend adoption or of the buy that a
/// `ReinvestmentV1` names. Corrections refuse both halves, so the link
/// always names a dividend that matches its buy.
pub(crate) fn reinvested(state: &DomainState, recognition: RecognitionId) -> bool {
    state.records().of::<ReinvestmentV1>().any(|link| {
        let income = state
            .records()
            .find(link.adoption)
            .is_some_and(|a| a.recognition() == Some(recognition));
        let buy = state
            .records()
            .find(link.trade)
            .is_some_and(|t| t.recognition == recognition);
        income || buy
    })
}

impl InvestmentEngine {
    /// Plan a reinvested dividend: the posted adoption of the dividend row
    /// on a cash account against an income account, and the buy whose cash
    /// leg pays exactly that dividend out of the same account on the same
    /// day. The plan holds both plans' records, a version 1
    /// `ReinvestmentV1` that links them, and both recognitions, so the cash
    /// account's balance does not change.
    pub fn reinvest(
        state: &DomainState,
        request: &ReinvestmentRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        Self::reinvest_traced(state, request, None)
    }

    /// `reinvest`, planning the dividend's adoption against a prefix that
    /// `trail`, when given, describes, as `RecognitionEngine::adopt_traced`
    /// does.
    pub(crate) fn reinvest_traced(
        state: &DomainState,
        request: &ReinvestmentRequestV1,
        trail: Option<&crate::audit_trail::AuditTrail>,
    ) -> Result<DecisionPlan, EngineError> {
        version(request.schema_version)?;
        let dividend = &request.dividend;
        let purchase = &request.purchase;
        let adopted = RecognitionEngine::adopt_traced(state, dividend, trail)?;
        let bought = Self::recognize(state, purchase)?;
        let (AccountingIntent::Recognitions(income), AccountingIntent::Recognitions(buy)) =
            (&adopted.accounting, &bought.accounting)
        else {
            return Err(EngineError::refused("dividend"));
        };
        let ([income], [buy]) = (income.as_slice(), buy.as_slice()) else {
            return Err(EngineError::refused("dividend"));
        };
        let [received] = dividend.legs.as_slice() else {
            return Err(EngineError::refused("dividend.legs"));
        };
        let (SourceValue::Known(paid), SourceValue::Known(quantity)) =
            (&purchase.cash, &purchase.quantity)
        else {
            return Err(EngineError::refused("purchase.cash"));
        };
        let movement = received.leg.movement;
        if purchase.side != TradeSideV1::Buy {
            return Err(EngineError::refused("purchase.side"));
        }
        if movement.coefficient <= 0 {
            return Err(EngineError::refused("dividend.legs"));
        }
        if paid.leg.account_id != received.leg.account_id
            || paid.leg.movement.normalized()? != movement.checked_neg()?.normalized()?
            || paid.leg.effective != received.leg.effective
        {
            return Err(EngineError::refused("purchase.cash"));
        }
        // The dividend posts the cash it received against one income account.
        let [cash, earned] = income.postings.as_slice() else {
            return Err(EngineError::refused("dividend.status.terms"));
        };
        let income_role = matches!(account(state, earned.account_id)?.1.origin,
            AccountOriginV1::Internal(control) if control.role == ControlRoleV1::IncomeFlow);
        if cash.account_id != received.leg.account_id
            || cash.amount.normalized()? != movement.normalized()?
            || !income_role
        {
            return Err(EngineError::refused("dividend.status.terms"));
        }
        // The pair binds three distinct facts and uses each identity once.
        let mut facts = BTreeSet::new();
        for source in [received, paid, quantity]
            .into_iter()
            .flat_map(|leg| &leg.sources)
        {
            if !facts.insert(fact(state, source)?) {
                return Err(EngineError::refused("purchase.quantity"));
            }
        }
        let mut ids = BTreeSet::new();
        let identities = [
            ("id", request.id.uuid()),
            ("dividend.adoption_id", dividend.adoption_id.uuid()),
            ("dividend.event.id", dividend.event.id.uuid()),
            ("purchase.id", purchase.id.uuid()),
            ("purchase.event.id", purchase.event.id.uuid()),
        ]
        .into_iter()
        .chain(
            dividend
                .event
                .legs
                .iter()
                .map(|id| ("dividend.event.legs", id.uuid())),
        )
        .chain(
            purchase
                .event
                .legs
                .iter()
                .map(|id| ("purchase.event.legs", id.uuid())),
        )
        .chain(
            [("dividend.status.terms", income), ("purchase.terms", buy)]
                .into_iter()
                .flat_map(|(field, r)| {
                    [r.id.uuid(), r.lineage.uuid()]
                        .into_iter()
                        .chain(r.postings.iter().map(|p| p.id.uuid()))
                        .map(move |id| (field, id))
                }),
        );
        for (field, id) in identities {
            if !fresh_id(state, &mut ids, id) {
                return Err(EngineError::refused(field));
            }
        }
        let mut records = adopted.records.clone();
        records.extend(bought.records.iter().cloned());
        records.push(AuthoritativeRecordV1::Reinvestment(ReinvestmentV1 {
            id: request.id,
            schema_version: 1,
            adoption: dividend.adoption_id,
            trade: purchase.id,
        }));
        let mut invalidations = adopted.invalidations.clone();
        invalidations.extend(bought.invalidations.iter().copied());
        Ok(DecisionPlan {
            records,
            invalidations,
            accounting: AccountingIntent::Recognitions(vec![income.clone(), buy.clone()]),
        })
    }

    /// Plan a corporate action on a security, effective on one day.
    ///
    /// A split names a positive numerator and denominator that differ, the
    /// security's current quantity basis and the next one, and an effective
    /// day after the security's latest split and after every quantity posted
    /// to its positions. For each position, the quantity held before that day
    /// times the ratio, truncated to the security's exponent, is the new
    /// quantity: a position whose quantity changes needs one adjustment
    /// that posts the change against quantity control on that day and
    /// nothing else, and a position left with a fraction needs one cash in
    /// lieu of exactly that fraction, whose own event and leg post the cash
    /// received against disposal clearing. Nothing else is accepted.
    ///
    /// Any other action is recorded with its evidence and no quantity
    /// change; a request that names an adjustment or cash in lieu for it is
    /// refused.
    pub fn act(
        state: &DomainState,
        request: &CorporateActionRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        Self::split_plan(state, request, None)
    }

    /// The plan of `request`, as `act` gives it. For a split correction,
    /// `retired` is the day of the split it retires (see `held_before`).
    fn split_plan(
        state: &DomainState,
        request: &CorporateActionRequestV1,
        retired: Option<Date>,
    ) -> Result<DecisionPlan, EngineError> {
        version(request.schema_version)?;
        let security = Self::current(state, request.security)?;
        let interpretation = &request.interpretation;
        owner_interpretation(state, interpretation)?;
        let TemporalValue::Date { civil, .. } = request.effective else {
            return Err(EngineError::refused("effective"));
        };
        if state.records().contains_key(&request.id.into()) {
            return Err(EngineError::refused("id").naming(request.id));
        }
        let mut ids = BTreeSet::from([request.id.uuid()]);
        let record = |terms| CorporateActionV1 {
            id: request.id,
            schema_version: 1,
            security: request.security,
            effective: request.effective.clone(),
            terms,
            interpretation: interpretation.clone(),
        };
        let requested = match &request.terms {
            CorporateActionRequestTermsV1::Split(requested) => requested,
            CorporateActionRequestTermsV1::Unsupported(kind) => {
                if kind.trim().is_empty() || kind.len() > 256 {
                    return Err(EngineError::refused("terms"));
                }
                if interpretation.evidence.is_empty() {
                    return Err(EngineError::refused("interpretation.evidence"));
                }
                let record = record(CorporateActionTermsV1::Unsupported(kind.clone()));
                return Ok(DecisionPlan {
                    records: vec![AuthoritativeRecordV1::CorporateAction(record)],
                    invalidations: vec![],
                    accounting: AccountingIntent::NoEffect(NoEffectV1 {
                        reason: "Unsupported corporate action kept as evidence".into(),
                    }),
                });
            }
        };
        let split = &requested.split;
        let prior = split_days(state, request.security)?;
        if split.ratio.numerator() <= 0 || split.ratio.numerator() == split.ratio.denominator() {
            return Err(EngineError::refused("terms"));
        }
        if prior.iter().any(|d| *d >= civil) {
            return Err(EngineError::refused("effective"));
        }
        if split.prior_basis != basis(state, request.security, civil)?
            || Some(split.resulting_basis) != split.prior_basis.checked_add(1)
        {
            return Err(EngineError::refused("terms"));
        }
        let exponent = crate::catalog::unit(state, security.unit_id)?.exponent;
        let adjustments = by_position("terms.adjustments", &requested.adjustments, |a| a.position)?;
        let cash_in_lieu = by_position("terms.cash_in_lieu", &requested.cash_in_lieu, |c| {
            c.position
        })?;
        let mut action = SplitActionV1 {
            split: split.clone(),
            adjustments: vec![],
            cash_in_lieu: vec![],
        };
        let mut recognitions = Vec::new();
        let mut records = Vec::new();
        let mut facts = BTreeSet::new();
        for position in state.records().of::<PositionV1>() {
            if position.security != request.security {
                continue;
            }
            let held = held_before(state, position, security.unit_id, civil, retired)?;
            if held.coefficient < 0 {
                return Err(EngineError::refused("effective").naming(position.id));
            }
            let (exact, kept) = ratio(held, split, exponent)?;
            let change = kept
                .checked_add(&held.checked_neg()?, "terms")?
                .normalized()?;
            let fraction = exact
                .checked_add(&kept.checked_neg()?, "terms")?
                .normalized()?;
            if change.coefficient != 0 {
                let adjustment = adjustments
                    .get(&position.id)
                    .ok_or_else(|| EngineError::refused("terms.adjustments").naming(position.id))?;
                let on = &request.effective;
                let required = Expected::from([
                    (Slot::Quantity, (change, on, on)),
                    (Slot::QuantityControl, (change.checked_neg()?, on, on)),
                ]);
                let r = entry(
                    state,
                    position,
                    None,
                    &[],
                    &adjustment.terms,
                    &required,
                    &mut ids,
                )?;
                action.adjustments.push(SplitAdjustmentV1 {
                    position: position.id,
                    recognition: r.id,
                });
                recognitions.push(r);
            }
            if fraction.coefficient != 0 {
                let paid = cash_in_lieu.get(&position.id).ok_or_else(|| {
                    EngineError::refused("terms.cash_in_lieu").naming(position.id)
                })?;
                let (carrying, _) = account(state, position.carrying_account)?;
                let leg = &paid.cash.leg;
                let event = &paid.event;
                if paid.fraction.normalized()? != Quantity::from(fraction)
                    || event.interpretation != SourceValue::Known(interpretation.clone())
                    || event.legs != [leg.id]
                    || leg.movement.unit_id != carrying.unit_id
                    || leg.movement.coefficient <= 0
                {
                    return Err(EngineError::refused("terms.cash_in_lieu").naming(position.id));
                }
                let fact = known_leg(
                    state,
                    event.id,
                    interpretation,
                    &paid.cash,
                    UnitKind::Currency,
                )?;
                if !facts.insert(fact) {
                    return Err(EngineError::refused("terms.cash_in_lieu").naming(position.id));
                }
                for id in [event.id.uuid(), leg.id.uuid()] {
                    if !fresh_id(state, &mut ids, id) {
                        return Err(EngineError::refused("terms.cash_in_lieu").naming(position.id));
                    }
                }
                let required = Expected::from([
                    (Slot::Cash, (leg.movement, &leg.effective, &leg.posting)),
                    (
                        Slot::Disposal,
                        (leg.movement.checked_neg()?, &leg.effective, &leg.posting),
                    ),
                ]);
                let r = entry(
                    state,
                    position,
                    Some(&paid.cash),
                    &[&paid.cash],
                    &paid.terms,
                    &required,
                    &mut ids,
                )?;
                action.cash_in_lieu.push(CashInLieuV1 {
                    position: position.id,
                    event_id: event.id,
                    cash: AdoptedFacetV1 {
                        leg_id: leg.id,
                        source: paid.cash.sources[0].clone(),
                    },
                    fraction: fraction.into(),
                    recognition: r.id,
                });
                records.push(AuthoritativeRecordV1::FinancialEvent(event.clone()));
                records.push(AuthoritativeRecordV1::FinancialLeg(leg.clone()));
                recognitions.push(r);
            }
        }
        // Every adjustment and cash in lieu belongs to a position that needs it.
        if action.adjustments.len() != adjustments.len() {
            return Err(EngineError::refused("terms.adjustments"));
        }
        if action.cash_in_lieu.len() != cash_in_lieu.len() {
            return Err(EngineError::refused("terms.cash_in_lieu"));
        }
        records.extend(
            recognitions
                .iter()
                .cloned()
                .map(AuthoritativeRecordV1::Recognition),
        );
        records.push(AuthoritativeRecordV1::CorporateAction(record(
            CorporateActionTermsV1::Split(action),
        )));
        Ok(DecisionPlan {
            records,
            invalidations: vec![],
            accounting: if recognitions.is_empty() {
                AccountingIntent::NoEffect(NoEffectV1 {
                    reason: "No position holds the security before the split".into(),
                })
            } else {
                AccountingIntent::Recognitions(recognitions)
            },
        })
    }

    /// Plan a correction of the ratio or day of a security's latest split.
    ///
    /// `corrected` is a fresh split request for the same security and basis
    /// numbers. The planner derives it as `act` would if the retired split
    /// had never been recorded: its adjustments and cash in lieu reversed,
    /// their cash rows released, and each position's quantity what live
    /// recognitions post before the corrected day. A quantity posted on or
    /// after the retired split's day stays on the later basis, so a
    /// corrected day on or after one is refused. The plan holds a version-1
    /// `SplitCorrectionV1`, then the corrected action's records. In the same
    /// commit it reverses the retired action's recognitions and every live
    /// disposal basis and lot transfer of the security's positions dated on
    /// or after the earlier of the two days (ruling G4 on #31); the owner may
    /// adopt each again. The planner refuses a split that a later live split
    /// follows, an unsupported action and a retired one (ruling G5 on #31).
    pub fn correct_split(
        state: &DomainState,
        request: &SplitCorrectionRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        version(request.schema_version)?;
        let index = state.accounting().ok_or_else(incomplete)?;
        let corrected = &request.corrected;
        let Some(old) = state.records().find(request.action) else {
            return Err(EngineError::refused("action").naming(request.action));
        };
        // Only the latest live split of the security is corrected here.
        let CorporateActionTermsV1::Split(old_split) = &old.terms else {
            return Err(EngineError::version());
        };
        let old_day = day(&old.effective)?;
        let mut live = false;
        for action in actions(state) {
            if action.security != old.security
                || !matches!(action.terms, CorporateActionTermsV1::Split(_))
            {
                continue;
            }
            live |= action.id == old.id;
            if day(&action.effective)? > old_day {
                return Err(EngineError::version());
            }
        }
        let fresh = |id: RecordId| !state.records().contains_key(&id);
        if !live {
            return Err(EngineError::refused("action").naming(request.action));
        }
        if !fresh(request.id.into()) {
            return Err(EngineError::refused("id").naming(request.id));
        }
        if !fresh(corrected.id.into()) || RecordId::from(request.id) == corrected.id.into() {
            return Err(EngineError::refused("corrected.id").naming(corrected.id));
        }
        if request.reason.trim().is_empty() {
            return Err(EngineError::refused("reason"));
        }
        if corrected.security != old.security {
            return Err(EngineError::refused("corrected.security"));
        }
        if !matches!(corrected.terms, CorporateActionRequestTermsV1::Split(_)) {
            return Err(EngineError::refused("corrected.terms"));
        }
        let retired: Vec<RecognitionId> = old_split
            .adjustments
            .iter()
            .map(|a| a.recognition)
            .chain(old_split.cash_in_lieu.iter().map(|c| c.recognition))
            .collect();
        // Plan the corrected split as though the retired one had never been
        // recorded: its recognitions reversed and its cash rows released. An
        // earlier split correction already released the cash rows of the
        // action it retired.
        if retired.iter().any(|id| index.reversed.contains(id)) {
            return Err(EngineError::refused("action").naming(request.action));
        }
        let mut earlier: BTreeSet<CorporateActionId> = state
            .records()
            .of::<SplitCorrectionV1>()
            .map(|c| c.retired_action)
            .collect();
        earlier.insert(old.id);
        let paid: Vec<RecognitionId> = state
            .records()
            .of::<CorporateActionV1>()
            .filter(|action| earlier.contains(&action.id))
            .filter_map(|action| match &action.terms {
                CorporateActionTermsV1::Split(split) => {
                    Some(split.cash_in_lieu.iter().map(|c| c.recognition))
                }
                _ => None,
            })
            .flatten()
            .collect();
        // A marker under the correction's ID retires the old action, so the
        // split days and basis numbers ignore it, while the freshness checks
        // still refuse a new record that reuses either ID.
        let mut released = state.clone();
        released.records_mut().insert(
            request.id.into(),
            AuthoritativeRecordV1::SplitCorrection(SplitCorrectionV1 {
                id: request.id,
                schema_version: 1,
                retired_action: old.id,
                replacement_action: corrected.id,
                retired_recognitions: vec![],
                retired_disposal_bases: vec![],
                retired_lot_transfers: vec![],
                reason: request.reason.clone(),
            }),
        );
        for id in paid {
            if let Some(AuthoritativeRecordV1::Recognition(r)) =
                released.records_mut().get_mut(&id.into())
            {
                r.evidence_allocations.clear();
            }
        }
        released
            .accounting_mut()
            .ok_or_else(incomplete)?
            .reversed
            .extend(retired.iter().copied());
        let planned = Self::split_plan(&released, corrected, Some(old_day))?;
        let added = match planned.accounting {
            AccountingIntent::Recognitions(added) => added,
            AccountingIntent::NoEffect(_) => vec![],
            _ => return Err(EngineError::refused("corrected")),
        };
        // A change to the split can change every allocation of a disposal or
        // lot transfer of the security's positions on or after the earlier of
        // the two days. Each is reversed once.
        let from = old_day.min(day(&corrected.effective)?);
        let mut bases: Vec<&DisposalBasisV1> = Vec::new();
        let mut moved: Vec<&LotTransferV1> = Vec::new();
        for p in state.records().of::<PositionV1>() {
            if p.security == old.security {
                let reached = super::basis::dependent(state, p.id, from)?;
                for basis in reached.bases {
                    if !bases.iter().any(|b| b.id == basis.id) {
                        bases.push(basis);
                    }
                }
                for transfer in reached.transfers {
                    if !moved.iter().any(|t| t.id == transfer.id) {
                        moved.push(transfer);
                    }
                }
            }
        }
        // The recognition of each reversed basis, then of each reversed lot
        // transfer that moved a known cost.
        let allocations: Vec<RecognitionId> = bases
            .iter()
            .map(|b| b.recognition)
            .chain(moved.iter().filter_map(|t| t.recognition))
            .collect();
        // The first reversal lists every new recognition. A position holds
        // the same quantity before either day, so the corrected split adds
        // recognitions only when the retired one had some.
        let reason = &request.reason;
        let reverse = |active: RecognitionId, replacement: Vec<RecognitionV1>| CorrectionV1 {
            active_recognition: active,
            replacement,
            remapping: vec![],
            reason: reason.clone(),
        };
        let mut added = Some(added);
        let mut corrections: Vec<CorrectionV1> = retired
            .iter()
            .map(|id| reverse(*id, added.take().unwrap_or_default()))
            .collect();
        if added.is_some_and(|rest| !rest.is_empty()) {
            return Err(EngineError::refused("corrected"));
        }
        corrections.extend(allocations.iter().map(|id| reverse(*id, vec![])));
        // The retired action, its cash in lieu events and legs, and each
        // reversed allocation retire with the reversed recognitions.
        let change = Change::new(
            state,
            &corrections,
            old_split.cash_in_lieu.iter().map(|c| c.cash.leg_id),
            std::iter::once(RecordId::from(old.id))
                .chain(old_split.cash_in_lieu.iter().map(|c| c.event_id.into()))
                .chain(bases.iter().map(|b| b.id.into()))
                .chain(moved.iter().map(|t| t.id.into())),
        )?;
        let Dependents { claims, questions } = dependents::assess(state, &change)?;
        if !questions.is_empty() {
            return Err(dependents::organized(&questions));
        }
        let mut invalidations = Vec::new();
        for id in &retired {
            let Some(r) = state.records().find(*id) else {
                return Err(incomplete());
            };
            invalidations.push(RecordId::from(*id));
            invalidations.extend(r.leg_ids.iter().map(|leg| RecordId::from(*leg)));
        }
        // A reversed lot transfer is invalidated, so it no longer moves lots
        // even when it posted nothing.
        invalidations.extend(allocations.iter().map(|id| RecordId::from(*id)));
        invalidations.extend(moved.iter().map(|t| RecordId::from(t.id)));
        invalidations.extend(claims);
        let record = SplitCorrectionV1 {
            id: request.id,
            schema_version: 1,
            retired_action: old.id,
            replacement_action: corrected.id,
            retired_recognitions: retired,
            retired_disposal_bases: bases.iter().map(|b| b.id).collect(),
            retired_lot_transfers: moved.iter().map(|t| t.id).collect(),
            reason: reason.clone(),
        };
        Ok(DecisionPlan {
            records: std::iter::once(AuthoritativeRecordV1::SplitCorrection(record))
                .chain(planned.records)
                .collect(),
            invalidations,
            accounting: if corrections.is_empty() {
                AccountingIntent::NoEffect(NoEffectV1 {
                    reason: "No position held the security before either split".into(),
                })
            } else {
                AccountingIntent::Corrections(corrections)
            },
        })
    }
}

/// The plan replay derives again for `link`: the adoption and trade it
/// names are new in the next projection and form the pair the planner gives
/// from the prior prefix. Their own records readmit themselves, so the plan
/// holds only the link.
pub(crate) fn readmit_reinvestment(
    transition: &mut Transition,
    link: &ReinvestmentV1,
    trail: Option<&crate::audit_trail::AuditTrail>,
) -> Result<DecisionPlan, EngineError> {
    let (prior, next) = transition.both();
    if prior.contains_key(&link.adoption.into()) {
        return Err(EngineError::refused("adoption").naming(link.adoption));
    }
    if prior.contains_key(&link.trade.into()) {
        return Err(EngineError::refused("trade").naming(link.trade));
    }
    let (Some(adoption), Some(trade)) = (
        next.records().find(link.adoption),
        next.records().find(link.trade),
    ) else {
        return Err(EngineError::refused("adoption").naming(link.adoption));
    };
    let request = ReinvestmentRequestV1 {
        schema_version: link.schema_version,
        id: link.id,
        dividend: restore(next, adoption)?,
        purchase: super::replay::trade_request(next, trade)?,
    };
    let plan = InvestmentEngine::reinvest_traced(transition.prior(), &request, trail)?;
    let record = AuthoritativeRecordV1::Reinvestment(link.clone());
    if plan.records.last() != Some(&record) {
        return Err(EngineError::refused("id").naming(link.id));
    }
    Ok(DecisionPlan {
        records: vec![record],
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "The adoption and trade readmit their own records".into(),
        }),
    })
}

/// The request whose plan holds `action`, from the records `next` holds
/// for it: each adjustment's recognition, and each cash in lieu's event,
/// leg and recognition.
pub(crate) fn action_request(
    next: &DomainState,
    action: &CorporateActionV1,
) -> Result<CorporateActionRequestV1, EngineError> {
    let terms = |id: RecognitionId| {
        let Some(r) = next.records().find(id) else {
            return Err(incomplete());
        };
        Ok(RecognitionTermsV1 {
            recognition_id: r.id,
            lineage: r.lineage,
            postings: r.postings.clone(),
            bookkeeping_date: r.bookkeeping_date.clone(),
            date_policy: r.date_policy.clone(),
        })
    };
    let split = match &action.terms {
        CorporateActionTermsV1::Split(split) => split,
        CorporateActionTermsV1::Unsupported(kind) => {
            return Ok(CorporateActionRequestV1 {
                schema_version: action.schema_version,
                id: action.id,
                security: action.security,
                effective: action.effective.clone(),
                terms: CorporateActionRequestTermsV1::Unsupported(kind.clone()),
                interpretation: action.interpretation.clone(),
            });
        }
    };
    let mut adjustments = Vec::new();
    for adjustment in &split.adjustments {
        adjustments.push(SplitAdjustmentRequestV1 {
            position: adjustment.position,
            terms: terms(adjustment.recognition)?,
        });
    }
    let mut cash_in_lieu = Vec::new();
    for paid in &split.cash_in_lieu {
        let (Some(event), Some(leg)) = (
            next.records().find(paid.event_id),
            next.records().find(paid.cash.leg_id),
        ) else {
            return Err(incomplete());
        };
        cash_in_lieu.push(CashInLieuRequestV1 {
            position: paid.position,
            event: event.clone(),
            cash: AdoptedLegV1 {
                leg: leg.clone(),
                sources: vec![paid.cash.source.clone()],
            },
            fraction: paid.fraction,
            terms: terms(paid.recognition)?,
        });
    }
    Ok(CorporateActionRequestV1 {
        schema_version: action.schema_version,
        id: action.id,
        security: action.security,
        effective: action.effective.clone(),
        terms: CorporateActionRequestTermsV1::Split(SplitRequestV1 {
            split: split.split.clone(),
            adjustments,
            cash_in_lieu,
        }),
        interpretation: action.interpretation.clone(),
    })
}

/// The plan a split correction's commit records, derived again from the
/// prior prefix: the correction, then the corrected action's records,
/// restored from the next projection.
pub(crate) fn replayed_correction(
    transition: &mut Transition,
    correction: &SplitCorrectionV1,
) -> Result<DecisionPlan, EngineError> {
    let next = transition.next();
    let Some(action) = next.records().find(correction.replacement_action) else {
        return Err(
            EngineError::refused("replacement_action").naming(correction.replacement_action)
        );
    };
    let request = SplitCorrectionRequestV1 {
        schema_version: correction.schema_version,
        id: correction.id,
        action: correction.retired_action,
        corrected: action_request(next, action)?,
        reason: correction.reason.clone(),
    };
    InvestmentEngine::correct_split(transition.prior(), &request)
}
