//! The command planner that routes each supported `OperationV1` to its domain
//! engine. It plans from typed state only; host authority and activation stay
//! with their owners.
use crate::{CommandPlan, CommandPlanner, ImportEvidence};
use currents_domain::audit_trail::AuditTrail;
use currents_domain::catalog::CatalogEngine;
use currents_domain::investments::{BasisEngine, InvestmentEngine};
use currents_domain::policy::PolicyEngine;
use currents_domain::position::PositionEngine;
use currents_planning::{calendar::CalendarEngine, commitments::CommitmentEngine};
use currents_protocol::{
    ApprovalScopeV1, CommandBodyV1, OperationV1, QueryKindV1, QueryOutputV1, QueryResponseV1,
    QueryV1,
};
use currents_storage::Writer;
use currents_types::{
    accounting::FrozenNativeOperationV1,
    commands::EffectsV1,
    errors::{EngineError, ErrorClass, Health},
    ids::{CommandId, ComponentId, Id, RecordId},
    ledger::DecisionKind,
    policy::{PolicyReferenceV1, SetDatasetPolicyV1},
    queries::AccountScope,
    records::AuthoritativeRecordV1,
    state::DomainState,
    time::ReadBasis,
};

/// Plans commands and answers queries from the state and audit trail the
/// service supplies.
pub struct DomainPlanner;

impl CommandPlanner for DomainPlanner {
    fn prepare(
        &self,
        body: &CommandBodyV1,
        state: &DomainState,
        trail: &AuditTrail,
        import: Option<&ImportEvidence>,
        calendar: Option<CalendarEngine>,
    ) -> Result<CommandPlan, EngineError> {
        let mut accounts = Vec::new();
        let decision_plan = match &body.operation {
            OperationV1::PublishImport(request) => {
                let evidence = import.ok_or_else(|| EngineError::refused("staged_batch_digest"))?;
                evidence.check(request)?;
                evidence.plan(state)?
            }
            OperationV1::SetAccountCatalog(request) => CatalogEngine::set(state, request)?,
            OperationV1::AssociateLegs(request) => {
                currents_domain::associations::IdentityEngine::associate(state, request)?
            }
            OperationV1::AdoptActivity(request) => {
                currents_domain::recognition::RecognitionEngine::adopt_traced(
                    state,
                    request,
                    Some(trail),
                )?
            }
            OperationV1::ExpirePending(request) => {
                currents_domain::expiry::PendingExpiryEngine::expire_traced(state, request, trail)?
            }
            // An observation posts nothing, so the preview names the observed
            // component's account.
            OperationV1::RecordManualPosition(request) => {
                let plan = currents_domain::manual::ManualEngine::observe(state, request)?;
                accounts.push(
                    CatalogEngine::current(state, request.component)?
                        .catalog
                        .account_id,
                );
                plan
            }
            OperationV1::RecordLoanPayment(request) => {
                currents_domain::loans::LoanEngine::recognize(state, request)?
            }
            OperationV1::RecordFxExchange(request) => {
                currents_domain::fx::FxEngine::recognize(state, request)?
            }
            OperationV1::DeclareSecurity(request) => {
                InvestmentEngine::declare_security(state, request)?
            }
            OperationV1::DeclarePosition(position) => {
                InvestmentEngine::declare_position(state, position)?
            }
            OperationV1::RecordTrade(request) => InvestmentEngine::recognize(state, request)?,
            OperationV1::AdoptDisposalBasis(request) => BasisEngine::adopt(state, request)?,
            OperationV1::TransferLots(request) => BasisEngine::transfer(state, request)?,
            OperationV1::RecordCorporateAction(request) => InvestmentEngine::act(state, request)?,
            OperationV1::CorrectSplit(request) => InvestmentEngine::correct_split(state, request)?,
            OperationV1::SetCommitment(commitment) => {
                // The service restores the calendar `calendar_data` names.
                let calendar = calendar
                    .ok_or_else(|| crate::admission::error(ErrorClass::IntegrityFailure))?;
                CommitmentEngine::new(calendar).set(state, commitment)?
            }
            // A policy revision changes no accounting. The preview names the
            // account of each component whose position changes at a basis
            // the request's changes adopt (ruling G8 on #27).
            OperationV1::SetDatasetPolicy(request) => {
                for basis in adopted_bases(request) {
                    for component in PolicyEngine::affected(state, request, basis)? {
                        accounts.push(CatalogEngine::current(state, component)?.catalog.account_id);
                    }
                }
                PolicyEngine::set(state, request)?
            }
            _ => return Err(EngineError::version()),
        };
        let frozen_batch = Writer::freeze(&decision_plan.accounting, state)?;
        let records = decision_plan
            .records
            .iter()
            .map(|record| {
                record
                    .id()
                    .ok_or_else(|| crate::admission::error(ErrorClass::IntegrityFailure))
            })
            .collect::<Result<_, _>>()?;
        let mut amounts = Vec::new();
        for op in &frozen_batch.operations {
            match op {
                FrozenNativeOperationV1::Account(a) => accounts.push(a.account_id),
                FrozenNativeOperationV1::Entry(e) => {
                    for p in &e.postings {
                        accounts.push(p.original.account_id);
                        amounts.push(p.original.amount);
                    }
                }
                _ => {}
            }
        }
        // Metadata-only changes still disclose the affected financial account.
        for record in &decision_plan.records {
            match record {
                AuthoritativeRecordV1::AccountCatalogRevision(r) => accounts.push(r.account_id),
                AuthoritativeRecordV1::FinancialLeg(leg) => accounts.push(leg.account_id),
                AuthoritativeRecordV1::Position(p) => {
                    accounts.extend([p.quantity_account, p.carrying_account]);
                }
                // A lot transfer changes both positions' cost, even when it
                // moves no known cost.
                AuthoritativeRecordV1::LotTransfer(t) => {
                    for (field, position) in [("source", t.source), ("destination", t.destination)]
                    {
                        let Some(p) = state.records().find(position) else {
                            return Err(EngineError::refused(field).naming(position));
                        };
                        accounts.push(p.carrying_account);
                    }
                }
                // A revision also retires the expectations of the revision
                // it replaces, so it names that revision's accounts too.
                AuthoritativeRecordV1::Commitment(commitment) => {
                    let prior = state.records().find(commitment.id);
                    for c in std::iter::once(commitment).chain(prior) {
                        accounts.extend(
                            c.legs
                                .iter()
                                .chain(c.exceptions.iter().flat_map(|e| &e.legs))
                                .map(|leg| leg.account_id),
                        );
                    }
                }
                AuthoritativeRecordV1::PendingExpiry(expiry) => {
                    let Some(pending) = state.records().find(expiry.pending_adoption) else {
                        return Err(EngineError::refused("pending_adoption")
                            .naming(expiry.pending_adoption));
                    };
                    for id in &pending.legs {
                        let Some(leg) = state.records().find(*id) else {
                            return Err(EngineError::refused("legs").naming(*id));
                        };
                        accounts.push(leg.account_id);
                    }
                }
                _ => {}
            }
        }
        accounts.sort();
        accounts.dedup();
        let policy = state
            .dataset_policies()
            .values()
            .next()
            .ok_or_else(|| crate::admission::error(ErrorClass::IncompleteBasis))?;
        let invalidations = decision_plan.invalidations.clone();
        Ok(CommandPlan {
            decision_plan,
            frozen_batch,
            effects: EffectsV1 {
                records,
                accounts: accounts.clone(),
                amounts,
                invalidations,
            },
            warnings: vec![],
            approval_scope: ApprovalScopeV1 {
                accounts,
                operation: match &body.operation {
                    OperationV1::SetAccountCatalog(_)
                    | OperationV1::DeclareSecurity(_)
                    | OperationV1::DeclarePosition(_) => DecisionKind::Catalog,
                    OperationV1::AdoptActivity(_)
                    | OperationV1::RecordLoanPayment(_)
                    | OperationV1::RecordFxExchange(_)
                    | OperationV1::RecordTrade(_)
                    | OperationV1::AdoptDisposalBasis(_)
                    | OperationV1::TransferLots(_)
                    | OperationV1::RecordCorporateAction(_) => DecisionKind::Recognition,
                    OperationV1::CorrectSplit(_) => DecisionKind::Correction,
                    OperationV1::SetDatasetPolicy(_) => DecisionKind::Policy,
                    OperationV1::SetCommitment(_) => DecisionKind::Planning,
                    _ => DecisionKind::Interpretation,
                },
                fields: vec![match &body.operation {
                    OperationV1::SetDatasetPolicy(_) => "dataset-policy".into(),
                    OperationV1::SetCommitment(_) => "commitment".into(),
                    _ => "relationship-source".into(),
                }],
            },
            decision_id: derived_id(body.command_id, 200_000)?,
            manifest_id: derived_id(body.command_id, 300_000)?,
            policy: PolicyReferenceV1 {
                id: policy.id,
                version: policy.version,
            },
        })
    }

    /// Position queries and explanations answer from `state` and its trail.
    /// The position engine refuses a basis other than its commit.
    fn query(
        &self,
        query: &QueryV1,
        state: &DomainState,
        trail: &AuditTrail,
    ) -> Result<QueryResponseV1, EngineError> {
        let output = match query.kind {
            QueryKindV1::QueryPosition => QueryOutputV1::Position(PositionEngine::query_traced(
                state,
                &query.basis,
                &AccountScope {
                    accounts: query.accounts.clone(),
                    components: query
                        .records
                        .iter()
                        .map(|id| component(state, *id))
                        .collect::<Result<_, _>>()?,
                },
                Some(trail),
            )?),
            QueryKindV1::Explain => {
                if !query.accounts.is_empty() {
                    return Err(EngineError::refused("accounts"));
                }
                let [component] = query.records.as_slice() else {
                    return Err(EngineError::refused("records"));
                };
                QueryOutputV1::Explanation(PositionEngine::explain_traced(
                    state,
                    &query.basis,
                    self::component(state, *component)?,
                    Some(trail),
                )?)
            }
            _ => return Err(EngineError::version()),
        };
        Ok(QueryResponseV1 {
            processed_head: state.through(),
            basis: query.basis.clone(),
            health: vec![Health::Healthy],
            output,
        })
    }
}

/// The account component `id` names. A query's records may name any kind,
/// so a position query checks that each names a component.
fn component(state: &DomainState, id: RecordId) -> Result<ComponentId, EngineError> {
    match state.records().get(&id) {
        Some(AuthoritativeRecordV1::AccountComponent(c)) => Ok(c.id),
        _ => Err(EngineError::refused("records").naming(id)),
    }
}

/// A record ID derived from the command's, so a retried command plans the
/// same decision and manifest IDs. A command ID whose derived ID is nil is
/// refused.
fn derived_id<T: Id>(command: CommandId, offset: u128) -> Result<T, EngineError> {
    T::new(uuid::Uuid::from_u128(
        command.uuid().as_u128().wrapping_add(offset),
    ))
    .ok_or_else(|| EngineError::refused("command_id"))
}

/// Each distinct basis a policy request's changes adopt.
fn adopted_bases(request: &SetDatasetPolicyV1) -> Vec<&ReadBasis> {
    let mut bases: Vec<&ReadBasis> = Vec::new();
    for basis in [
        request.ownership_perimeter.as_ref().map(|c| &c.basis),
        request.source_priority.as_ref().map(|c| &c.basis),
        request.freshness_thresholds.as_ref().map(|c| &c.basis),
        request.timezone.as_ref().map(|c| &c.basis),
        request.reporting_currency.as_ref().map(|c| &c.basis),
    ]
    .into_iter()
    .flatten()
    {
        if !bases.contains(&basis) {
            bases.push(basis);
        }
    }
    bases
}
