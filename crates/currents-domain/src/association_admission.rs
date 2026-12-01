//! Complete association admission, separate from source description/arithmetic.
use crate::recognition::facet_of;
use crate::{associations::IdentityEngine, catalog::CatalogEngine};
use currents_types::{
    accounting::{BookkeepingFallbackV1, DateConversionV1},
    amount::Amount,
    associations::{
        AssociationRequestV1, AssociationRevisionV1, FacetAllocationModeV1,
        RelationshipFacetRoleV1, RelationshipSourceStatusV1,
    },
    commands::{AccountingIntent, DecisionPlan},
    errors::EngineError,
    evidence::{ObservationKind, RelationshipKind},
    ids::{AccountId, AssociationId, LegId, RecordId, UnitId},
    ledger::{
        AccountComponentV1, CorrectionV1, Lifecycle, RecognitionKind, RecognitionV1, UnitKind,
    },
    recognition::{AccountOriginV1, ControlRoleV1, RecognitionTermsV1},
    records::AuthoritativeRecordV1,
    state::DomainState,
    time::{DateBasis, SourceValue, TemporalValue},
};
use std::collections::{BTreeMap, BTreeSet};
fn origin(
    state: &DomainState,
    account: AccountId,
    unit: UnitId,
    effective: &TemporalValue,
    fields: (&'static str, &'static str),
) -> Result<AccountOriginV1, EngineError> {
    let mut found = state
        .records()
        .of::<AccountComponentV1>()
        .filter(|c| c.account_id == account);
    let component = found.next().ok_or_else(|| EngineError::refused(fields.0))?;
    if found.next().is_some() || component.unit_id != unit {
        return Err(EngineError::refused(fields.0).naming(component.id));
    }
    let catalog = CatalogEngine::current(state, component.id)?;
    let index = state
        .accounting()
        .ok_or_else(|| EngineError::refused(fields.0))?;
    let mapping = index
        .accounts
        .get(&account)
        .ok_or_else(|| EngineError::refused(fields.0).naming(component.id))?;
    if catalog.catalog.lifecycle != Lifecycle::Open
        || mapping.account_id != account
        || mapping.unit_id != unit
        || mapping.account_class != component.account_class
    {
        return Err(EngineError::refused(fields.0).naming(component.id));
    }
    if let AccountOriginV1::Internal(control) = &catalog.origin {
        match (&control.created_at, effective) {
            (TemporalValue::Date { civil: start, .. }, TemporalValue::Date { civil: at, .. })
                if at >= start => {}
            _ => return Err(EngineError::refused(fields.1).naming(component.id)),
        }
    }
    Ok(catalog.origin)
}
fn role_is(origin: &AccountOriginV1, roles: &[ControlRoleV1]) -> bool {
    matches!(origin,AccountOriginV1::Internal(control) if roles.contains(&control.role))
}
fn add(map: &mut BTreeMap<UnitId, Amount>, amount: Amount) -> Result<(), EngineError> {
    let current = map
        .entry(amount.unit_id)
        .or_insert(Amount::new(0, 0, amount.unit_id)?);
    *current = current.checked_add(&amount, "legs.movement")?;
    Ok(())
}
/// Check the bank movement lines the owner matched to transfer legs (#190).
/// Each corroborates its leg whole: a movement facet of the leg's amount,
/// allocated once, that no other current association family allocates. A
/// quantity row that a trade, adoption or opening already binds would post
/// its shares twice, so a leg in a security unit refuses it (#142).
fn bank_lines(
    state: &DomainState,
    heads: &BTreeMap<AssociationId, AssociationRevisionV1>,
    request: &AssociationRequestV1,
) -> Result<(), EngineError> {
    let revision = &request.revision;
    if revision.allocations.is_empty() {
        return Ok(());
    }
    let mut lines = BTreeSet::new();
    for edge in &revision.allocations {
        let leg = request
            .legs
            .iter()
            .find(|l| l.id == edge.leg)
            .ok_or_else(|| EngineError::refused("revision.allocations.leg"))?;
        let movement = leg.movement.normalized()?;
        let (line, value) = facet_of(state, &edge.source, true)?;
        if edge.mode != FacetAllocationModeV1::Corroborating
            || crate::recognition::source_root(state, edge.source.observation)?.1
                != ObservationKind::Movement
            || value.normalized()? != movement
            || edge.allocated.normalized()? != movement
            || !lines.insert(line)
        {
            return Err(EngineError::refused("revision.allocations").naming(edge.leg));
        }
        if crate::catalog::unit(state, movement.unit_id)?.kind == UnitKind::Security
            && crate::investments::quantity::bound(state, line)?
        {
            return Err(EngineError::refused("revision.allocations").naming(edge.leg));
        }
    }
    for edge in heads
        .values()
        .filter(|h| h.root != revision.root)
        .flat_map(|h| &h.allocations)
    {
        if lines.contains(&facet_of(state, &edge.source, false)?.0) {
            return Err(EngineError::refused("revision.allocations").naming(edge.leg));
        }
    }
    Ok(())
}
/// A security moves between accounts only in a transfer family whose every
/// leg, and so its clearing account, uses that one security's unit (#142).
/// Each leg moves the quantity account of a position in that security, and
/// the family delivers every share it sends, so no share waits in clearing
/// where a split would not restate it. Like a trade's quantity, each leg is
/// dated on or after the security's latest split.
fn security_family(state: &DomainState, request: &AssociationRequestV1) -> Result<(), EngineError> {
    let units: BTreeSet<UnitId> = request.legs.iter().map(|l| l.movement.unit_id).collect();
    for unit in &units {
        if crate::catalog::unit(state, *unit)?.kind != UnitKind::Security {
            continue;
        }
        if request.revision.kind != RelationshipKind::Transfer || units.len() != 1 {
            return Err(EngineError::refused("legs.movement"));
        }
        let security = crate::investments::quantity::security_of(state, *unit)?;
        let mut sent = Amount::new(0, 0, *unit)?;
        for leg in &request.legs {
            crate::investments::actions::after_splits(state, security, &leg.effective)?;
            if crate::investments::holdings::position_of(state, leg.account_id)?.security
                != security
            {
                return Err(EngineError::refused("legs.account_id").naming(leg.id));
            }
            sent = sent.checked_add(&leg.movement, "legs.movement")?;
        }
        if sent.coefficient != 0 {
            return Err(EngineError::refused("legs.movement"));
        }
    }
    Ok(())
}
pub(crate) fn initial(
    state: &DomainState,
    request: &AssociationRequestV1,
) -> Result<DecisionPlan, EngineError> {
    crate::segments::movement_boundary(
        state,
        request
            .legs
            .iter()
            .map(|l| (l.account_id, &l.effective))
            .chain(
                request
                    .recognitions
                    .iter()
                    .flat_map(|r| &r.postings)
                    .map(|p| (p.account_id, &p.effective)),
            ),
    )?;
    let revision = &request.revision;
    let mut families = BTreeMap::<AssociationId, Vec<AssociationRevisionV1>>::new();
    for existing in state.records().of::<AssociationRevisionV1>() {
        families
            .entry(existing.root)
            .or_default()
            .push(existing.clone());
    }
    let heads = crate::associations::current_heads(state)?;
    let previous = heads.get(&revision.root);
    match (previous, revision.prior_revision) {
        (None, None) if revision.retired_recognitions.is_empty() => {}
        // A live lot transfer moves the lots of the family's current legs,
        // so a remap of the family is refused (ruling G5 on #31).
        (Some(_), Some(_)) if crate::investments::basis::moves_lots_of(state, revision.root) => {
            return Err(EngineError::version());
        }
        (Some(old), Some(prior)) if old.id == prior => {
            let retired: BTreeSet<_> = revision.retired_recognitions.iter().copied().collect();
            if retired.len() != revision.retired_recognitions.len()
                || retired != old.recognitions.iter().copied().collect()
                || retired.is_empty()
            {
                return Err(EngineError::refused("revision.retired_recognitions"));
            }
        }
        _ => return Err(EngineError::refused("revision.prior_revision")),
    }
    let mut chain = families.get(&revision.root).cloned().unwrap_or_default();
    chain.push(revision.clone());
    IdentityEngine::revision_chain(&chain, revision.root)?;
    if (!revision.allocations.is_empty() && revision.kind != RelationshipKind::Transfer)
        || !revision.superseded_adoptions.is_empty()
        || revision.survivor.is_some()
    {
        return Err(EngineError::version());
    }
    if !matches!(
        revision.kind,
        RelationshipKind::Transfer | RelationshipKind::Payroll
    ) {
        return Err(EngineError::refused("revision.kind"));
    }
    if request.legs.len() != revision.legs.len() {
        return Err(EngineError::refused("legs"));
    }
    if request.recognitions.len() != request.legs.len() {
        return Err(EngineError::refused("recognitions"));
    }
    if request.events.is_empty() || request.events.len() > 1024 {
        return Err(EngineError::refused("events"));
    }
    if revision.captured_allocations.is_empty() || revision.captured_allocations.len() > 16384 {
        return Err(EngineError::refused("revision.captured_allocations"));
    }
    security_family(state, request)?;
    let index = state
        .accounting()
        .ok_or_else(|| EngineError::refused("revision"))?;
    if index.prefix.through != state.through() || !index.calendar_declared {
        return Err(EngineError::refused("revision"));
    }
    for id in &revision.retired_recognitions {
        let Some(original) = state.records().find(*id) else {
            return Err(EngineError::refused("revision.retired_recognitions").naming(*id));
        };
        // Until CUR-022 (#31), a revision never reverses a security quantity,
        // as the correction and segment routes never do: a later split may
        // already have restated it.
        if crate::investments::quantity::holds_quantity(state, original)? {
            return Err(EngineError::version());
        }
        let entries = index
            .recognitions
            .get(id)
            .ok_or_else(|| EngineError::refused("revision.retired_recognitions").naming(*id))?;
        if original.id != *id
            || entries.is_empty()
            || index.reversed.contains(id)
            || entries
                .iter()
                .any(|e| e.recognition_id != *id || e.reverses.is_some())
        {
            return Err(EngineError::refused("revision.retired_recognitions").naming(*id));
        }
    }

    let policy = state
        .dataset_policies()
        .get(&(
            revision.governing_policy.id,
            revision.governing_policy.version,
        ))
        .ok_or_else(|| EngineError::refused("revision.governing_policy"))?;
    if policy.id != revision.governing_policy.id
        || policy.version != revision.governing_policy.version
    {
        return Err(EngineError::refused("revision.governing_policy"));
    }
    for evidence in &revision.interpretation.evidence {
        if !matches!(
            state.records().get(evidence),
            Some(
                AuthoritativeRecordV1::RelationshipCapture(_)
                    | AuthoritativeRecordV1::RelationshipParseRevision(_)
                    | AuthoritativeRecordV1::ImportReceipt(_)
            )
        ) {
            return Err(EngineError::refused("revision.interpretation.evidence").naming(*evidence));
        }
    }
    // Record, lineage and posting IDs share one space: each new one is
    // distinct from the others and from every record's.
    let mut ids = BTreeSet::new();
    let mut insert = |field: &'static str, id: uuid::Uuid| -> Result<(), EngineError> {
        if !ids.insert(id) || state.names_record(id) {
            Err(EngineError::refused(field))
        } else {
            Ok(())
        }
    };
    insert("revision.id", revision.id.uuid())?;
    let mut event_legs = BTreeSet::new();
    for event in &request.events {
        insert("events.id", event.id.uuid())?;
        if event.interpretation != SourceValue::Known(revision.interpretation.clone()) {
            return Err(EngineError::refused("events.interpretation").naming(event.id));
        }
        if event.legs.is_empty() {
            return Err(EngineError::refused("events.legs").naming(event.id));
        }
        for leg in &event.legs {
            if !event_legs.insert(*leg)
                || !request
                    .legs
                    .iter()
                    .any(|l| l.id == *leg && l.event_id == event.id)
            {
                return Err(EngineError::refused("events.legs").naming(event.id));
            }
        }
    }
    if event_legs != revision.legs.iter().copied().collect() {
        return Err(EngineError::refused("revision.legs"));
    }
    let mut roles = BTreeMap::new();
    let mut total = BTreeMap::new();
    let mut seen_edges = BTreeSet::new();
    let mut capacity = BTreeMap::<_, (Amount, Amount)>::new();
    for leg in &request.legs {
        insert("legs.id", leg.id.uuid())?;
        if !revision.legs.contains(&leg.id) {
            return Err(EngineError::refused("legs.id").naming(leg.id));
        }
        if !leg.allocations.is_empty() {
            return Err(EngineError::refused("legs.allocations").naming(leg.id));
        }
        if leg.interpretation != SourceValue::Known(revision.interpretation.clone()) {
            return Err(EngineError::refused("legs.interpretation").naming(leg.id));
        }
        if leg.unresolved_residual != SourceValue::Absent {
            return Err(EngineError::refused("legs.unresolved_residual").naming(leg.id));
        }
        if leg.movement.coefficient == 0 {
            return Err(EngineError::refused("legs.movement").naming(leg.id));
        }
        if !matches!(leg.posting, TemporalValue::Date { .. }) {
            return Err(EngineError::refused("legs.posting").naming(leg.id));
        }
        let mut additive = Amount::new(0, 0, leg.movement.unit_id)?;
        let mut has_additive = false;
        let mut corroborated = false;
        let mut role = None;
        for edge in revision
            .captured_allocations
            .iter()
            .filter(|e| e.leg == leg.id)
        {
            let fact = IdentityEngine::captured_facet(state, &edge.source, leg.movement.unit_id)?;
            if fact.status != RelationshipSourceStatusV1::Posted {
                return Err(
                    EngineError::refused("revision.captured_allocations.source").naming(leg.id)
                );
            }
            if fact.effective != leg.effective {
                return Err(EngineError::refused("legs.effective").naming(leg.id));
            }
            if role.is_some_and(|old| old != fact.role) {
                return Err(
                    EngineError::refused("revision.captured_allocations.source").naming(leg.id)
                );
            }
            if !seen_edges.insert((fact.fact_key.clone(), leg.id)) {
                return Err(
                    EngineError::refused("revision.captured_allocations.source").naming(leg.id)
                );
            }
            role = Some(fact.role);
            let oriented = if fact.role == RelationshipFacetRoleV1::GrossPay {
                fact.amount.checked_neg()?
            } else {
                fact.amount
            };
            let amount = edge.allocated.normalized()?;
            if amount.unit_id != oriented.unit_id
                || amount.coefficient == 0
                || amount.coefficient.signum() != oriented.coefficient.signum()
                || amount.coefficient.signum() != leg.movement.coefficient.signum()
            {
                return Err(
                    EngineError::refused("revision.captured_allocations.allocated").naming(leg.id),
                );
            }
            let entry = capacity
                .entry(fact.fact_key)
                .or_insert((oriented, Amount::new(0, 0, oriented.unit_id)?));
            if entry.0 != oriented {
                return Err(
                    EngineError::refused("revision.captured_allocations.source").naming(leg.id)
                );
            }
            entry.1 = entry
                .1
                .checked_add(&amount, "revision.captured_allocations.allocated")?;
            match edge.mode {
                FacetAllocationModeV1::Additive => {
                    has_additive = true;
                    additive =
                        additive.checked_add(&amount, "revision.captured_allocations.allocated")?;
                }
                FacetAllocationModeV1::Corroborating => {
                    if amount != leg.movement.normalized()? {
                        return Err(EngineError::refused(
                            "revision.captured_allocations.allocated",
                        )
                        .naming(leg.id));
                    }
                    corroborated = true;
                }
            }
        }
        if (has_additive && additive.normalized() != leg.movement.normalized())
            || (!has_additive && !corroborated)
        {
            return Err(EngineError::refused("revision.captured_allocations").naming(leg.id));
        }
        let role = role
            .ok_or_else(|| EngineError::refused("revision.captured_allocations").naming(leg.id))?;
        let account = origin(
            state,
            leg.account_id,
            leg.movement.unit_id,
            &leg.effective,
            ("legs.account_id", "legs.effective"),
        )?;
        let allowed = match (revision.kind, role) {
            (RelationshipKind::Transfer, RelationshipFacetRoleV1::Movement) => {
                account == AccountOriginV1::External
            }
            (RelationshipKind::Transfer, RelationshipFacetRoleV1::Fee) => {
                account == AccountOriginV1::External && leg.movement.coefficient < 0
            }
            (RelationshipKind::Payroll, RelationshipFacetRoleV1::GrossPay) => {
                role_is(&account, &[ControlRoleV1::IncomeFlow]) && leg.movement.coefficient < 0
            }
            (RelationshipKind::Payroll, RelationshipFacetRoleV1::Withholding) => {
                role_is(
                    &account,
                    &[ControlRoleV1::ExpenseFlow, ControlRoleV1::TaxPrepayment],
                ) && leg.movement.coefficient > 0
            }
            (
                RelationshipKind::Payroll,
                RelationshipFacetRoleV1::Retirement
                | RelationshipFacetRoleV1::HealthSavings
                | RelationshipFacetRoleV1::NetPay,
            ) => account == AccountOriginV1::External && leg.movement.coefficient > 0,
            _ => false,
        };
        if !allowed {
            return Err(EngineError::refused("legs.account_id").naming(leg.id));
        }
        if role != RelationshipFacetRoleV1::Fee {
            add(&mut total, leg.movement)?;
        }
        roles.insert(leg.id, role);
    }
    if seen_edges.len() != revision.captured_allocations.len() {
        return Err(EngineError::refused("revision.captured_allocations"));
    }
    bank_lines(state, &heads, request)?;
    for (limit, used) in capacity.values() {
        let remaining = limit.checked_add(
            &used.checked_neg()?,
            "revision.captured_allocations.allocated",
        )?;
        if remaining.coefficient != 0
            && remaining.coefficient.signum() != limit.coefficient.signum()
        {
            return Err(EngineError::refused(
                "revision.captured_allocations.allocated",
            ));
        }
    }
    let residuals: Vec<_> = total
        .values()
        .map(|a| a.normalized())
        .collect::<Result<_, _>>()?;
    if residuals != revision.residuals {
        return Err(EngineError::refused("revision.residuals"));
    }
    if revision.kind == RelationshipKind::Payroll {
        if residuals.iter().any(|a| a.coefficient != 0) {
            return Err(EngineError::refused("revision.residuals"));
        }
        if [
            RelationshipFacetRoleV1::GrossPay,
            RelationshipFacetRoleV1::Withholding,
            RelationshipFacetRoleV1::Retirement,
            RelationshipFacetRoleV1::HealthSavings,
            RelationshipFacetRoleV1::NetPay,
        ]
        .iter()
        .any(|role| !roles.values().any(|r| r == role))
        {
            return Err(EngineError::refused("revision.captured_allocations"));
        }
    }
    let mut recognized = BTreeSet::new();
    let mut recognition_ids = BTreeSet::new();
    let retained_lineages: BTreeSet<_> = state
        .records()
        .of::<RecognitionV1>()
        .map(|value| value.lineage)
        .collect();
    for recognition in &request.recognitions {
        insert("recognitions.id", recognition.id.uuid())?;
        insert("recognitions.lineage", recognition.lineage.uuid())?;
        let named = |field: &'static str| EngineError::refused(field).naming(recognition.id);
        if retained_lineages.contains(&recognition.lineage) {
            return Err(named("recognitions.lineage"));
        }
        if !recognition_ids.insert(recognition.id)
            || !revision.recognitions.contains(&recognition.id)
        {
            return Err(named("recognitions.id"));
        }
        if recognition.leg_ids.len() != 1 || !recognized.insert(recognition.leg_ids[0]) {
            return Err(named("recognitions.leg_ids"));
        }
        if recognition.kind != RecognitionKind::Activity {
            return Err(named("recognitions.kind"));
        }
        if !recognition.evidence_allocations.is_empty() {
            return Err(named("recognitions.evidence_allocations"));
        }
        if recognition.postings.len() != 2 {
            return Err(named("recognitions.postings"));
        }
        if recognition.scope.basis != DateBasis::Effective
            || recognition.scope.start.is_some()
            || recognition.scope.end.is_some()
        {
            return Err(named("recognitions.scope"));
        }
        let leg = request
            .legs
            .iter()
            .find(|l| l.id == recognition.leg_ids[0])
            .ok_or_else(|| named("recognitions.leg_ids"))?;
        let date_policy = index
            .date_policies
            .get(&(recognition.date_policy.id, recognition.date_policy.version))
            .ok_or_else(|| named("recognitions.date_policy"))?;
        if date_policy.conversion != DateConversionV1::CivilOnly {
            return Err(named("recognitions.date_policy"));
        }
        if !matches!(recognition.bookkeeping_date, TemporalValue::Date { .. })
            || (date_policy.bookkeeping == BookkeepingFallbackV1::RequirePosting
                && recognition.bookkeeping_date != leg.posting)
        {
            return Err(named("recognitions.bookkeeping_date"));
        }
        let anchor = &recognition.postings[0];
        let counter = &recognition.postings[1];
        if anchor.account_id != leg.account_id {
            return Err(named("recognitions.postings.account_id"));
        }
        if anchor.amount.normalized()? != leg.movement.normalized()? {
            return Err(named("recognitions.postings.amount"));
        }
        if counter.account_id == leg.account_id {
            return Err(named("recognitions.postings.account_id"));
        }
        if counter.amount.normalized()? != leg.movement.checked_neg()?.normalized()? {
            return Err(named("recognitions.postings.amount"));
        }
        for posting in &recognition.postings {
            insert("recognitions.postings.id", posting.id.uuid())?;
            if posting.effective != leg.effective {
                return Err(named("recognitions.postings.effective"));
            }
            if posting.posting != leg.posting {
                return Err(named("recognitions.postings.posting"));
            }
            origin(
                state,
                posting.account_id,
                posting.amount.unit_id,
                &posting.effective,
                (
                    "recognitions.postings.account_id",
                    "recognitions.postings.effective",
                ),
            )?;
            crate::catalog::unit(state, posting.amount.unit_id)?.validate()?;
        }
        let counter_origin = origin(
            state,
            counter.account_id,
            counter.amount.unit_id,
            &counter.effective,
            (
                "recognitions.postings.account_id",
                "recognitions.postings.effective",
            ),
        )?;
        let expected = if roles[&leg.id] == RelationshipFacetRoleV1::Fee {
            ControlRoleV1::ExpenseFlow
        } else {
            ControlRoleV1::Clearing
        };
        if !role_is(&counter_origin, &[expected]) {
            return Err(named("recognitions.postings.account_id"));
        }
        // The rules every recognition meets come after this route's own.
        let terms = RecognitionTermsV1 {
            recognition_id: recognition.id,
            lineage: recognition.lineage,
            postings: recognition.postings.clone(),
            bookkeeping_date: recognition.bookkeeping_date.clone(),
            date_policy: recognition.date_policy.clone(),
        };
        crate::recognition::entry(
            state,
            &terms,
            true,
            ("recognitions.postings", "recognitions.postings.account_id"),
        )?;
    }
    if recognized != revision.legs.iter().copied().collect() {
        return Err(EngineError::refused("recognitions.leg_ids"));
    }
    if recognition_ids != revision.recognitions.iter().copied().collect()
        || revision.recognitions.len() != recognition_ids.len()
    {
        return Err(EngineError::refused("revision.recognitions"));
    }
    // Only current family heads own capacity. Immutable prior snapshots stay
    // available for history/replay, but never consume capacity a second time.
    let held =
        crate::associations::held_facts(state, heads.values().filter(|v| v.root != revision.root))?;
    if capacity.keys().any(|key| held.contains(key)) {
        return Err(EngineError::refused("revision.captured_allocations"));
    }
    // A remap retires every leg of the prior revision. The owner answers each
    // current organization record and owner value on them with the C08 remap,
    // on this revision's legs only; until then the refusal names each record
    // and its leg.
    let retired: BTreeSet<LegId> = previous
        .iter()
        .flat_map(|old| old.legs.iter().copied())
        .collect();
    let questions = crate::dependents::organization_on(state, &retired);
    let organization =
        crate::correction::remapped(state, &questions, &request.remapping, &revision.legs)?
            .ok_or_else(|| crate::dependents::organized(&questions))?;
    for record in &organization {
        insert(
            "remapping",
            crate::correction::record_id(record)
                .ok_or_else(|| EngineError::refused("remapping"))?
                .uuid(),
        )?;
    }
    let accounting = if revision.retired_recognitions.is_empty() {
        AccountingIntent::Recognitions(request.recognitions.clone())
    } else {
        // One bounded closure reverses every previous active entry and installs
        // all replacements. Grouping in the first correction is deterministic,
        // not a chain of commands or an intermediate partially active state.
        AccountingIntent::Corrections(
            revision
                .retired_recognitions
                .iter()
                .enumerate()
                .map(|(position, id)| CorrectionV1 {
                    active_recognition: *id,
                    replacement: if position == 0 {
                        request.recognitions.clone()
                    } else {
                        vec![]
                    },
                    remapping: vec![],
                    reason: revision.interpretation.reason.clone(),
                })
                .collect(),
        )
    };
    let mut records: Vec<_> = request
        .events
        .iter()
        .cloned()
        .map(AuthoritativeRecordV1::FinancialEvent)
        .collect();
    records.extend(
        request
            .legs
            .iter()
            .cloned()
            .map(AuthoritativeRecordV1::FinancialLeg),
    );
    records.extend(
        request
            .recognitions
            .iter()
            .cloned()
            .map(AuthoritativeRecordV1::Recognition),
    );
    records.push(AuthoritativeRecordV1::AssociationRevision(revision.clone()));
    if !organization.is_empty() {
        records.extend(organization);
        let mut written = BTreeMap::new();
        for record in &records {
            written.insert(
                crate::correction::record_id(record)
                    .ok_or_else(|| EngineError::refused("remapping"))?,
                Some(record.clone()),
            );
        }
        let next = crate::replay::Overlay::new(state.records(), &written);
        crate::organization::validate(state, next, &records)?;
    }
    Ok(DecisionPlan {
        records,
        invalidations: revision.legs.iter().map(|l| RecordId::from(*l)).collect(),
        accounting,
    })
}
