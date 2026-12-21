//! The command planner that routes each supported `OperationV1` to its domain
//! engine. It plans from typed state only; host authority and activation stay
//! with their owners.
use crate::{CommandPlan, CommandPlanner, ImportEvidence, ReadScope};
use currents_domain::agent_access::AgentAccessEngine;
use currents_domain::audit_trail::AuditTrail;
use currents_domain::catalog::CatalogEngine;
use currents_domain::correction::CorrectionEngine;
use currents_domain::dataset::DatasetEngine;
use currents_domain::history::HistoryEngine;
use currents_domain::import_formats::ImportFormatsEngine;
use currents_domain::investments::{BasisEngine, InvestmentEngine, ValuationEngine};
use currents_domain::matches::MatchEngine;
use currents_domain::organization::OrganizationEngine;
use currents_domain::planning::PlanningEngine;
use currents_domain::policy::PolicyEngine;
use currents_domain::position::PositionEngine;
use currents_domain::proposals::{
    ProducerOutputV1, ProducerResultV1, ProposalInputV1, ProposalProducer,
};
use currents_domain::reconciliation::ReconciliationEngine;
use currents_domain::reports::ReportEngine;
use currents_domain::review::ReviewEngine;
use currents_domain::rules::{HeldLegV1, RuleEvaluator};
use currents_domain::segments::SegmentEngine;
use currents_domain::suggestion_inputs;
use currents_domain::unadopted::UnadoptedEngine;
use currents_planning::{
    calendar::CalendarEngine,
    commitments::CommitmentEngine,
    forecast::ForecastEngine,
    recurrence::RecurrenceEngine,
    scenarios::{AssumptionEngine, ScenarioEngine},
    variable::VariableRateEngine,
};
use currents_protocol::{
    ApprovalScopeV1, CommandBodyV1, OperationV1, ProposalOutputV1, ProposeOrganizationV1,
    QueryOutputV1, QueryResponseV1, QueryV1, SuggestionsV1,
};
use currents_storage::Writer;
use currents_types::{
    accounting::FrozenNativeOperationV1,
    errors::{EngineError, ErrorClass},
    ids::{AccountId, CommandId, Id, LegId},
    ledger::{AuthorityKind, CorrectionChangeV1, DecisionKind},
    organization::{OrganizationAssignmentV1, OrganizationProposalV1, RuleScopeV1},
    planning::{CommitmentV1, ForecastRequestV1},
    policy::SetDatasetPolicyV1,
    reconciliation::ReconciliationClaimV1,
    records::AuthoritativeRecordV1,
    results::EffectsV1,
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
        use DecisionKind::{
            Catalog, Correction, Interpretation, Organization, Planning, Policy, Recognition,
            Reconciliation, Review,
        };
        let mut accounts = Vec::new();
        // The legs an organization or rule preview skips, gives a new party
        // or leaves in conflict, and the legs a rule adoption returns to the
        // owner.
        let (mut skipped, mut party_changes, mut conflicts) = (vec![], vec![], vec![]);
        let mut proposals = vec![];
        // Each route names its decision's kind and the policy its request
        // names, if any.
        let (decision_plan, kind, policy) = match &body.operation {
            // The service pairs the command with the evidence it names.
            OperationV1::PublishImport(_) => (
                import
                    .ok_or_else(|| EngineError::refused("staged_batch_digest"))?
                    .plan(state)?,
                Interpretation,
                None,
            ),
            OperationV1::SetAccountCatalog(request) => {
                (CatalogEngine::set(state, request)?, Catalog, None)
            }
            OperationV1::AssociateLegs(request) => (
                currents_domain::associations::IdentityEngine::associate(state, request)?,
                Interpretation,
                Some(request.revision.governing_policy.clone()),
            ),
            OperationV1::AdoptActivity(request) => (
                currents_domain::recognition::RecognitionEngine::adopt_traced(
                    state,
                    request,
                    Some(trail),
                )?,
                Recognition,
                Some(request.governing_policy.clone()),
            ),
            OperationV1::ExpirePending(request) => (
                currents_domain::expiry::PendingExpiryEngine::expire_traced(state, request, trail)?,
                Interpretation,
                Some(request.governing_policy.clone()),
            ),
            // An observation posts nothing, so the preview names the observed
            // component's account.
            OperationV1::RecordManualPosition(request) => {
                let plan = currents_domain::manual::ManualEngine::observe(state, request)?;
                accounts.push(
                    CatalogEngine::current(state, request.component)?
                        .catalog
                        .account_id,
                );
                (plan, Interpretation, None)
            }
            OperationV1::RecordLoanPayment(request) => (
                currents_domain::loans::LoanEngine::recognize(state, request)?,
                Recognition,
                Some(request.governing_policy.clone()),
            ),
            OperationV1::RecordFxExchange(request) => (
                currents_domain::fx::FxEngine::recognize(state, request)?,
                Recognition,
                Some(request.governing_policy.clone()),
            ),
            OperationV1::DeclareSecurity(request) => (
                InvestmentEngine::declare_security(state, request)?,
                Catalog,
                None,
            ),
            OperationV1::DeclarePosition(position) => (
                InvestmentEngine::declare_position(state, position)?,
                Catalog,
                None,
            ),
            OperationV1::RecordTrade(request) => (
                InvestmentEngine::recognize(state, request)?,
                Recognition,
                Some(request.governing_policy.clone()),
            ),
            // The dividend's adoption names the policy it governs under.
            OperationV1::RecordReinvestment(request) => (
                InvestmentEngine::reinvest_traced(state, request, Some(trail))?,
                Recognition,
                Some(request.dividend.governing_policy.clone()),
            ),
            OperationV1::ReviseSecurity(security) => (
                InvestmentEngine::revise_security(state, security)?,
                Catalog,
                None,
            ),
            OperationV1::AdoptDisposalBasis(request) => {
                (BasisEngine::adopt(state, request)?, Recognition, None)
            }
            OperationV1::TransferLots(request) => {
                (BasisEngine::transfer(state, request)?, Recognition, None)
            }
            OperationV1::RecordCorporateAction(request) => {
                (InvestmentEngine::act(state, request)?, Recognition, None)
            }
            OperationV1::CorrectSplit(request) => (
                InvestmentEngine::correct_split(state, request)?,
                Correction,
                None,
            ),
            // A correction names the policy its new interpretation or
            // adoption governs under.
            OperationV1::CorrectRecognition(request) => {
                let (revision, correction) = (request.revision, &request.correction);
                match &request.change {
                    CorrectionChangeV1::Identity => (
                        CorrectionEngine::correct_durable(state, revision, correction)?,
                        Correction,
                        None,
                    ),
                    CorrectionChangeV1::Reinterpretation(new) => (
                        CorrectionEngine::reinterpret(
                            state,
                            revision,
                            correction,
                            &new.governing_policy,
                            new.unresolved_account,
                        )?,
                        Correction,
                        Some(new.governing_policy.clone()),
                    ),
                    CorrectionChangeV1::Legs(adoption) => (
                        CorrectionEngine::replace_legs(state, revision, correction, adoption)?
                            .into_plan()?,
                        Correction,
                        Some(adoption.governing_policy.clone()),
                    ),
                    CorrectionChangeV1::Withdraw => (
                        CorrectionEngine::withdraw(state, revision, correction)?,
                        Correction,
                        None,
                    ),
                }
            }
            OperationV1::ReplaceAccountingSegment(request) => (
                SegmentEngine::replace(state, request)?.into_plan()?,
                Correction,
                None,
            ),
            OperationV1::SetCommitment(commitment) => {
                // The service restores the calendar `calendar_data` names.
                let calendar = calendar
                    .ok_or_else(|| crate::admission::error(ErrorClass::IntegrityFailure))?;
                (
                    CommitmentEngine::new(calendar).set(state, commitment)?,
                    Planning,
                    None,
                )
            }
            // The service restores the calendar of the revision that expands
            // the match's occurrence.
            OperationV1::SetOccurrenceMatch(m) => {
                let calendar = calendar
                    .ok_or_else(|| crate::admission::error(ErrorClass::IntegrityFailure))?;
                let occurrence = crate::replay::match_occurrence(state, m, calendar)?;
                let key = crate::replay::active_keys(state);
                (
                    MatchEngine::set(state, m, &occurrence, &key)?,
                    Planning,
                    None,
                )
            }
            OperationV1::SetScenario(scenario) => {
                (ScenarioEngine::set(state, scenario)?, Planning, None)
            }
            OperationV1::SetForecastAssumption(assumption) => {
                (AssumptionEngine::set(state, assumption)?, Planning, None)
            }
            // The service has already checked the run against the one its
            // inputs give at its basis.
            OperationV1::SaveForecast(run) => (ForecastEngine::save(state, run)?, Planning, None),
            // A policy revision changes no accounting. The preview names the
            // account of each component whose position changes at a basis
            // the request's changes adopt (ruling G8 on #27).
            OperationV1::SetDatasetPolicy(request) => {
                let plan = PolicyEngine::set(state, request)?;
                let [AuthoritativeRecordV1::DatasetPolicyRevision(revision)] =
                    plan.records.as_slice()
                else {
                    return Err(crate::admission::error(ErrorClass::IntegrityFailure));
                };
                for basis in adopted_bases(request) {
                    for component in PolicyEngine::affected(state, trail, revision, basis)? {
                        accounts.push(CatalogEngine::current(state, component)?.catalog.account_id);
                    }
                }
                (plan, Policy, None)
            }
            // A dataset's setup, its first commit, declares its currencies.
            OperationV1::DefineDataset(request) => (
                DatasetEngine::define(state, body.dataset_id, request)?,
                Policy,
                None,
            ),
            OperationV1::DeclareCurrency(request) => (
                DatasetEngine::declare_currency(state, request)?,
                Catalog,
                None,
            ),
            // The owner's grant to the MCP bridge changes no accounting.
            OperationV1::SetAgentAccess(request) => {
                (AgentAccessEngine::set(state, request)?, Policy, None)
            }
            OperationV1::EvaluateReconciliation(request) => (
                ReconciliationEngine::record(state, request)?,
                Reconciliation,
                None,
            ),
            OperationV1::ConfirmReconciliation(c) => (
                ReconciliationEngine::confirm(state, c.claim, c.digest)?,
                Reconciliation,
                None,
            ),
            OperationV1::DisputeReconciliation(d) => (
                ReconciliationEngine::dispute(state, d.claim, d.digest, &d.reason)?,
                Reconciliation,
                None,
            ),
            // The service commits every command under owner authority, and
            // the owner's own change names no grant.
            OperationV1::SetOrganization(change) => {
                let preview = OrganizationEngine::set(state, change, AuthorityKind::Owner, None)?;
                skipped = preview.skipped;
                party_changes = preview.party_changes;
                for leg in &party_changes {
                    let planned = &preview.plan.records;
                    accounts.push(leg_account(state, planned, *leg, "values.legs")?);
                }
                (preview.plan, Organization, None)
            }
            // The agent states the producer's result, and the engine keeps
            // it as a proposal that sets no value.
            OperationV1::ProposeOrganization(request) => {
                let input = ProposalInputV1 {
                    legs: request.legs.clone(),
                    fields: request.inputs.clone(),
                    context: request.context.clone(),
                };
                let plan = OrganizationEngine::propose(state, &input, &Stated(request))?;
                (plan, Organization, None)
            }
            OperationV1::SetRule(rule) => {
                let preview = RuleEvaluator::propose(state, rule)?;
                let legs = |held: &[HeldLegV1]| held.iter().map(|h| h.leg).collect();
                skipped = legs(&preview.skipped);
                conflicts = legs(&preview.conflicts);
                (preview.plan, Organization, None)
            }
            OperationV1::SetRuleGrant(grant) => {
                (RuleEvaluator::grant(state, grant)?, Organization, None)
            }
            // A review record posts nothing.
            OperationV1::SetReviewDisposition(request) => (
                ReviewEngine::set(state, derived_id(body.command_id, 400_000)?, request)?,
                Review,
                None,
            ),
            // Only the service sends a rule adoption, after an owner commit.
            OperationV1::AdoptRuleValues(request) => {
                let adoption = RuleEvaluator::adopt(state, request.rule, &request.legs)?;
                proposals = adoption.proposals.iter().map(|h| h.leg).collect();
                (adoption.plan, Organization, None)
            }
            OperationV1::AdoptInterpretation(_) => return Err(EngineError::version()),
        };
        let frozen_batch = Writer::freeze(&decision_plan.accounting, state)?;
        // A result names records by bare ID, which never names the dataset:
        // the command's `dataset_id` does.
        let records = (decision_plan.records.iter())
            .filter(|record| !matches!(record, AuthoritativeRecordV1::Dataset(_)))
            .map(AuthoritativeRecordV1::id)
            .collect();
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
        // A review record names the accounts its target records name.
        let targets = decision_plan
            .records
            .iter()
            .flat_map(|record| match record {
                AuthoritativeRecordV1::Review(review) => review.targets.as_slice(),
                _ => &[],
            });
        let targets = targets.filter_map(|target| state.records().get(target));
        for record in decision_plan.records.iter().chain(targets) {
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
                    let prior = state.records().current(commitment.revision.identity);
                    for c in std::iter::once(commitment).chain(prior) {
                        accounts.extend(commitment_accounts(c));
                    }
                }
                // A match's economic leg is on its planned leg's account.
                AuthoritativeRecordV1::OccurrenceMatch(m) => {
                    let Some(leg) = state.records().find(m.economic_leg) else {
                        return Err(EngineError::refused("economic_leg").naming(m.id));
                    };
                    accounts.push(leg.account_id);
                }
                AuthoritativeRecordV1::ForecastAssumption(a) => accounts.push(a.account),
                // A saved run names the accounts it covers: those of its
                // starting positions and its commitments' legs.
                AuthoritativeRecordV1::ForecastRun(run) => {
                    let inputs = &run.expanded_inputs;
                    accounts.extend(inputs.starting_positions.iter().map(|p| p.account));
                    accounts.extend(inputs.commitments.iter().flat_map(commitment_accounts));
                }
                // A claim posts nothing, so it names the accounts it
                // compares, and a confirmation or dispute those of its claim.
                AuthoritativeRecordV1::ReconciliationClaim(claim) => {
                    accounts.extend(claim_accounts(state, claim)?);
                }
                AuthoritativeRecordV1::ReconciliationDisposition(d) => {
                    let Some(claim) = state.records().find(d.claim) else {
                        return Err(EngineError::refused("claim").naming(d.claim));
                    };
                    accounts.extend(claim_accounts(state, claim)?);
                }
                // A scenario names the accounts of the current revisions of
                // its commitments and assumptions.
                AuthoritativeRecordV1::Scenario(scenario) => {
                    let records = state.records();
                    for c in scenario
                        .commitments
                        .iter()
                        .filter_map(|c| records.current(*c))
                    {
                        accounts.extend(commitment_accounts(c));
                    }
                    let assumptions = scenario.assumptions.iter();
                    accounts.extend(assumptions.filter_map(|a| Some(records.current(*a)?.account)));
                }
                // Organization records post nothing, so they name the
                // accounts of the legs they are on, a rule's account and a
                // grant's accounts.
                AuthoritativeRecordV1::OrganizationAssignment(OrganizationAssignmentV1 {
                    legs,
                    ..
                })
                | AuthoritativeRecordV1::OrganizationProposal(OrganizationProposalV1 {
                    legs,
                    ..
                }) => {
                    for leg in legs {
                        let planned = &decision_plan.records;
                        accounts.push(leg_account(state, planned, *leg, "legs")?);
                    }
                }
                AuthoritativeRecordV1::Organization(o) => {
                    for leg in o.kind.targets() {
                        let planned = &decision_plan.records;
                        accounts.push(leg_account(state, planned, *leg, "kind.targets")?);
                    }
                }
                AuthoritativeRecordV1::RuleDefinition(rule) => {
                    if let RuleScopeV1::Account(account) = rule.scope {
                        accounts.push(account);
                    }
                }
                AuthoritativeRecordV1::RuleGrant(grant) => accounts.extend(&grant.accounts),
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
        let invalidations = decision_plan.invalidations.clone();
        for legs in [
            &mut skipped,
            &mut party_changes,
            &mut conflicts,
            &mut proposals,
        ] {
            legs.sort();
            legs.dedup();
        }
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
                operation: kind,
            },
            skipped,
            party_changes,
            conflicts,
            proposals,
            decision_id: derived_id(body.command_id, 200_000)?,
            manifest_id: derived_id(body.command_id, 300_000)?,
            policy,
        })
    }

    /// Position queries, explanations and history queries answer from
    /// `state` and its trail, and review, claim, report, suggestion and
    /// investment queries from `state`. The engines refuse a basis other
    /// than its commit; the investment engines read no basis, so the
    /// planner refuses one here. Under `ReadScope::Accounts` the position,
    /// history, review and report engines read only those accounts; the
    /// service admits no other query kind under it.
    fn query(
        &self,
        query: &QueryV1,
        scope: &ReadScope,
        state: &DomainState,
        trail: &AuditTrail,
    ) -> Result<QueryResponseV1, EngineError> {
        let visible = match scope {
            ReadScope::Every => None,
            ReadScope::Accounts(accounts) => Some(accounts),
        };
        let output = match query {
            QueryV1::QueryPosition(position) => {
                QueryOutputV1::Position(PositionEngine::query_visible(
                    state,
                    &position.basis,
                    &position.scope,
                    visible,
                    Some(trail),
                )?)
            }
            QueryV1::Explain(explain) => {
                QueryOutputV1::Explanation(PositionEngine::explain_traced(
                    state,
                    &explain.basis,
                    explain.component,
                    Some(trail),
                )?)
            }
            QueryV1::QueryHistory(history) => QueryOutputV1::History(HistoryEngine::query_traced(
                state,
                &history.basis,
                &history.filter,
                visible,
                Some(trail),
            )?),
            QueryV1::QueryReview(review) => QueryOutputV1::Review(ReviewEngine::query_visible(
                state,
                &review.basis,
                &review.filter,
                visible,
            )?),
            QueryV1::QueryClaim(read) => {
                QueryOutputV1::Claim(ReconciliationEngine::read(state, &read.basis, read.claim)?)
            }
            QueryV1::QueryReport(report) => QueryOutputV1::Report(ReportEngine::query_visible(
                state,
                &report.basis,
                &report.request,
                visible,
            )?),
            QueryV1::QuerySuggestions(query) => {
                let key = crate::replay::active_keys(state);
                let inputs = suggestion_inputs::gather(state, &query.basis, query.account, &key)?;
                let variable_rates = (inputs.variable_rates.iter())
                    .map(VariableRateEngine::suggest)
                    .collect::<Result<_, _>>()?;
                QueryOutputV1::Suggestions(SuggestionsV1 {
                    recurrence: RecurrenceEngine::suggest(&inputs.recurrence)?,
                    variable_rates,
                })
            }
            QueryV1::QueryValuation(q) => QueryOutputV1::Valuation(ValuationEngine::value(
                at(state, &q.basis)?,
                &q.accounts,
                q.currency,
                q.on.0,
            )?),
            QueryV1::QueryAllocation(q) => {
                let valuation =
                    ValuationEngine::value(at(state, &q.basis)?, &q.accounts, q.currency, q.on.0)?;
                QueryOutputV1::Allocation(ValuationEngine::allocation(&valuation)?)
            }
            QueryV1::QueryAccountHistory(q) => QueryOutputV1::ReportedValues(
                ValuationEngine::account_history(at(state, &q.basis)?, &q.accounts)?,
            ),
            QueryV1::QueryPositionHistory(q) => QueryOutputV1::ReportedValues(
                ValuationEngine::position_history(at(state, &q.basis)?, q.position)?,
            ),
            QueryV1::QueryLots(q) => {
                QueryOutputV1::Lots(BasisEngine::lots(at(state, &q.basis)?, q.position, q.on.0)?)
            }
            QueryV1::QueryUnrealized(q) => QueryOutputV1::Unrealized(BasisEngine::unrealized(
                at(state, &q.basis)?,
                q.position,
                q.currency,
                q.on.0,
            )?),
            QueryV1::QueryUnadopted(q) => QueryOutputV1::Unadopted(UnadoptedEngine::query(
                state,
                &q.basis,
                q.page_cursor.as_deref(),
            )?),
            QueryV1::QueryDataset(q) => {
                QueryOutputV1::Dataset(DatasetEngine::query(state, &q.basis)?)
            }
            QueryV1::QueryPlanning(q) => QueryOutputV1::Planning(PlanningEngine::query(
                state,
                &q.basis,
                q.listing,
                q.page_cursor.as_deref(),
            )?),
            QueryV1::QueryImportFormats(q) => {
                QueryOutputV1::ImportFormats(ImportFormatsEngine::query(state, &q.basis)?)
            }
            QueryV1::QueryCatalog(q) => QueryOutputV1::Catalog(CatalogEngine::query(
                state,
                &q.basis,
                q.page_cursor.as_deref(),
            )?),
            _ => return Err(EngineError::version()),
        };
        Ok(QueryResponseV1 {
            processed_head: state.through(),
            basis: query.basis().clone(),
            // The service reports its own health on every response.
            health: vec![],
            output,
        })
    }

    /// A forecast runs over the inputs gathered from `state`.
    fn forecast(
        &self,
        request: &ForecastRequestV1,
        state: &DomainState,
        trail: &AuditTrail,
        calendars: &[CalendarEngine],
    ) -> Result<QueryResponseV1, EngineError> {
        let inputs = crate::forecast_inputs::gather(request, state, trail, calendars)?;
        Ok(QueryResponseV1 {
            processed_head: state.through(),
            basis: request.basis.clone(),
            health: vec![],
            output: QueryOutputV1::Forecast(ForecastEngine::run(request, &inputs)?),
        })
    }
}

/// The producer of a `ProposeOrganization`: its result is the one the
/// command states, whatever the input.
struct Stated<'a>(&'a ProposeOrganizationV1);
impl ProposalProducer for Stated<'_> {
    fn propose(&self, _: &ProposalInputV1) -> ProducerResultV1 {
        let request = self.0;
        let outputs = (request.outputs.iter())
            .map(|output| match output {
                ProposalOutputV1::Value(value) => ProducerOutputV1::Value(value.clone()),
                ProposalOutputV1::Grant(grant) => ProducerOutputV1::Grant(*grant),
            })
            .collect();
        ProducerResultV1 {
            model: request.model.clone(),
            model_version: request.model_version.clone(),
            outputs,
            confidence: request.confidence,
            note: request.note.clone(),
        }
    }
}

/// `state`, when `basis` names its commit; any other basis is stale.
fn at<'a>(state: &'a DomainState, basis: &ReadBasis) -> Result<&'a DomainState, EngineError> {
    if basis.through_commit != state.through() {
        return Err(crate::admission::error(ErrorClass::StaleBasis));
    }
    Ok(state)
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

/// The account of leg `leg`, which `field` names: a leg the plan's
/// `planned` records write, such as a remap's replacement leg, or one
/// `state` holds.
fn leg_account(
    state: &DomainState,
    planned: &[AuthoritativeRecordV1],
    leg: LegId,
    field: &'static str,
) -> Result<AccountId, EngineError> {
    let written = planned.iter().find_map(|record| match record {
        AuthoritativeRecordV1::FinancialLeg(l) if l.id == leg => Some(l.account_id),
        _ => None,
    });
    written
        .or_else(|| Some(state.records().find(leg)?.account_id))
        .ok_or_else(|| EngineError::refused(field).naming(leg))
}

/// Each distinct basis a policy request's changes adopt.
fn adopted_bases(request: &SetDatasetPolicyV1) -> Vec<&ReadBasis> {
    let mut bases: Vec<&ReadBasis> = Vec::new();
    for basis in [
        request.ownership_perimeter.as_ref().map(|c| &c.basis),
        request.source_priority.as_ref().map(|c| &c.basis),
        request.freshness_thresholds.as_ref().map(|c| &c.basis),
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

/// The accounts a reconciliation claim compares: its scope, or for a
/// Relationship claim, whose scope is empty, the account of each leg of the
/// association revision its accounting dependencies list.
fn claim_accounts(
    state: &DomainState,
    claim: &ReconciliationClaimV1,
) -> Result<Vec<AccountId>, EngineError> {
    let mut accounts = claim.scope.clone();
    for id in &claim.accounting_dependencies {
        let Some(AuthoritativeRecordV1::AssociationRevision(revision)) = state.records().get(id)
        else {
            continue;
        };
        for leg in &revision.legs {
            let Some(leg) = state.records().find(*leg) else {
                return Err(EngineError::refused("legs").naming(*leg));
            };
            accounts.push(leg.account_id);
        }
    }
    Ok(accounts)
}

/// The account of each leg and exception leg of `commitment`.
fn commitment_accounts(commitment: &CommitmentV1) -> impl Iterator<Item = AccountId> + '_ {
    (commitment.legs.iter())
        .chain(commitment.exceptions.iter().flat_map(|e| e.action.legs()))
        .map(|leg| leg.account_id)
}
