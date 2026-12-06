//! CUR-028: `QuerySuggestions` through the real encrypted service, over
//! inputs the domain gathers from its verified state. All input is
//! synthetic.
use currents_domain::suggestion_inputs;
use currents_planning::{
    calendar::CalendarEngine, recurrence::RecurrenceEngine, variable::VariableRateEngine,
};
use currents_protocol::{
    CommandBodyV1, OperationV1, QueryOutputV1, QueryV1, SuggestionQueryV1, SuggestionsV1, decode,
};
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, DomainPlanner};
use currents_types::{
    associations::{AssociationRequestV1, AssociationRevisionV1, RelationshipSourceRowV1},
    errors::{EngineError, ErrorClass},
    evidence::{
        BalanceFacetKindV1, BalanceKindV1, CoverageStatus, CoverageV1, ObservationKind,
        RelationshipKind, SourceAliasV1, SourceIdentityV1,
    },
    ids::{AssumptionId, CommitmentId, LegId, Ordinal, OrganizationId},
    ledger::{AuthorityKind, DecisionKind, InterpretationV1},
    measure::Money,
    organization::{
        LegValueRequestV1, LegValueV1, OrganizationChangeV1, OrganizationFieldV1,
        OrganizationKindV1, OrganizationRecordV1, OverrideActionV1, ValueChangeV1,
    },
    planning::{
        AssumptionVersionV1, CadenceV1, CivilDateV1, CommitmentVersionV1, ForecastAssumptionV1,
        ForecastMonthsV1, ForecastRequestV1, OccurrenceKeyV1, OccurrenceMatchV1, PlanningAmountsV1,
        ScenarioV1, StartingInclusionV1, VariableAssumptionV1,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    time::{Date, DateBasis, DateScope, ReadBasis, SourceValue, TemporalValue},
};
use std::sync::{Arc, atomic::Ordering::SeqCst};

#[path = "../../currents-domain/tests/support/associations.rs"]
#[allow(dead_code)]
mod association_fixtures;
#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
use fixture::TermsMut;
use refusal::refuses;
use support_financial::*;

const CHECKING: u32 = 10;
const EXPENSE: u32 = 30;
/// Monthly −50 USD legs from party P on 5 August to 5 November. The
/// commitment matches the September leg, and the October leg is pending.
const AUGUST: u32 = 300;
const SEPTEMBER: u32 = 310;
const OCTOBER: u32 = 320;
const NOVEMBER: u32 = 330;
/// A −80 USD purchase on 10 November and its linked 30 USD refund on
/// 12 November.
const PURCHASE: u32 = 340;
const REFUND: u32 = 350;
/// The movements' genesis evidence, each with its value and day.
const MOVEMENTS: [(u32, i128, &str); 6] = [
    (AUGUST, -50, "2026-08-05"),
    (SEPTEMBER, -50, "2026-09-05"),
    (OCTOBER, -50, "2026-10-05"),
    (NOVEMBER, -50, "2026-11-05"),
    (PURCHASE, -80, "2026-11-10"),
    (REFUND, 30, "2026-11-12"),
];
/// The transfer family's −1000 USD leg on checking on 1 November.
const TRANSFER_LEG: u32 = 2001;
const COMMITMENT: u32 = 9700;
const PARTY: u32 = 9900;
const CATEGORY: u32 = 9910;
/// The genesis observations of checking's posted balances of 1000 USD on
/// 31 August and 900 USD on 10 October.
const BALANCE: u32 = 8800;
const LATER_BALANCE: u32 = 8810;

/// The leg of movement `n`, which its adoption `n + 100` holds.
fn leg(n: u32) -> LegId {
    fixture::id(n + 101)
}

/// The operation of the golden command `kind` in the contract fixtures.
fn golden(kind: &str) -> OperationV1 {
    let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../fixtures/contracts/v1/specified-commands.json"
    ))
    .unwrap();
    let case = cases
        .into_iter()
        .find(|c| c["operation"]["kind"] == kind)
        .unwrap();
    decode::<CommandBodyV1>(&serde_json::to_vec(&case).unwrap())
        .unwrap()
        .operation
}

/// A service whose checking account holds the movements, a transfer, a
/// refund link, a monthly commitment that matches the September leg, party
/// P on the monthly legs and the category on every movement and the
/// transfer leg. A receipt covers September through November, and posted
/// balances give checking starting positions on 31 August and 10 October.
async fn world(path: &std::path::Path) -> support::Fixture {
    let mut evidence: Vec<_> = (MOVEMENTS.iter())
        .map(|&(n, value, day)| RetainedEvidence {
            n,
            value,
            day,
            kind: ObservationKind::Movement,
            text: "synthetic checking activity",
        })
        .collect();
    for (n, value, day) in [
        (BALANCE, 1000, "2026-08-31"),
        (LATER_BALANCE, 900, "2026-10-10"),
    ] {
        evidence.push(RetainedEvidence {
            n,
            value,
            day,
            kind: ObservationKind::Balance,
            text: "synthetic checking balance",
        });
    }
    let (mut f, _) = bootstrap_genesis_in(
        path,
        &evidence,
        |n, _, product| {
            if [BALANCE, LATER_BALANCE].contains(&n) {
                product.balance_kinds = vec![BalanceFacetKindV1 {
                    facet: product.product.facets[0].lineage_key,
                    kind: BalanceKindV1::Posted,
                }];
            }
        },
        Arc::new(DomainPlanner),
        &[],
        Some("America/New_York"),
    )
    .await;
    let synthetic = SourceIdentityV1 {
        source: "synthetic".into(),
        connection_id: fixture::id(102),
        device_id: None,
    };
    // Checking's aliases name the source of the coverage receipt and of the
    // balance.
    let (template, transfer) = association_fixtures::transfer_request();
    for (n, mut operation) in template_catalog_commands(&template) {
        if let OperationV1::SetAccountCatalog(request) = &mut operation
            && request.catalog.account_id == fixture::id(CHECKING)
        {
            request.catalog.aliases = ["checking", "fixture-only"]
                .map(|original| SourceAliasV1 {
                    source: synthetic.clone(),
                    original_id: original.into(),
                })
                .to_vec();
        }
        submit(&mut f, n, operation).await;
    }
    let mut governing = None;
    for (serial, &(n, value, day)) in (60_000..).zip(&MOVEMENTS) {
        let binding = currents_types::recognition::SourceFacetBindingV1 {
            observation: fixture::id(n),
            parse_product: fixture::id(n + 1),
            facet: fixture::id(900),
            amount: fixture::amount(value),
        };
        let mut request = if n == OCTOBER {
            fixture::pending(binding, n + 100)
        } else {
            let mut request = fixture::posted(binding, n + 100, EXPENSE);
            let terms = request.terms_mut();
            terms.bookkeeping_date = fixture::date(day);
            for posting in &mut terms.postings {
                posting.effective = fixture::date(day);
                posting.posting = fixture::date(day);
            }
            request
        };
        request.legs[0].leg.effective = fixture::date(day);
        request.legs[0].leg.posting = fixture::date(day);
        governing = Some(request.governing_policy.clone());
        submit(&mut f, serial, OperationV1::AdoptActivity(request)).await;
    }
    let rows: Vec<RelationshipSourceRowV1> = serde_json::from_slice(include_bytes!(
        "../../../fixtures/journeys/s2/relationship-source.json"
    ))
    .unwrap();
    publish_relationship_rows(&mut f, 1500, rows).await;
    submit(&mut f, 60_010, OperationV1::AssociateLegs(transfer)).await;
    let link = AssociationRequestV1 {
        revision: AssociationRevisionV1 {
            id: fixture::id(9100),
            revision: RevisionV1::first(fixture::id(9100)),
            kind: RelationshipKind::Refund,
            legs: vec![leg(PURCHASE), leg(REFUND)],
            allocations: vec![],
            captured_allocations: vec![],
            recognitions: vec![],
            residuals: vec![],
            superseded_adoptions: vec![],
            survivor: None,
            retired_recognitions: vec![],
            interpretation: InterpretationV1 {
                evidence: vec![fixture::id(REFUND)],
                ..fixture::interpretation()
            },
            governing_policy: governing.unwrap(),
        },
        events: vec![],
        legs: vec![],
        recognitions: vec![],
        remapping: vec![],
    };
    submit(&mut f, 60_011, OperationV1::AssociateLegs(link)).await;
    let set = |field, legs: Vec<LegId>, value| LegValueRequestV1 {
        field,
        legs,
        change: ValueChangeV1::Set {
            value: LegValueV1::Definition(fixture::id(value)),
            action: OverrideActionV1::Replace,
        },
        adopts: None,
    };
    let define = |n: u32, kind, text: &str| OrganizationRecordV1 {
        id: fixture::id(n),
        revision: RevisionV1::first(fixture::id(n)),
        kind,
        text: text.into(),
    };
    let monthly: Vec<LegId> = [AUGUST, SEPTEMBER, OCTOBER, NOVEMBER].map(leg).to_vec();
    let mut categorized: Vec<LegId> = MOVEMENTS.iter().map(|m| leg(m.0)).collect();
    categorized.push(fixture::id(TRANSFER_LEG));
    let change = OrganizationChangeV1 {
        records: vec![
            define(PARTY, OrganizationKindV1::Party, "Synthetic utility"),
            define(
                CATEGORY,
                OrganizationKindV1::Category { parent: None },
                "Synthetic household",
            ),
        ],
        values: vec![
            set(OrganizationFieldV1::Party, monthly, PARTY),
            set(OrganizationFieldV1::Category, categorized, CATEGORY),
        ],
    };
    submit(&mut f, 60_012, OperationV1::SetOrganization(change)).await;
    // A monthly 100 USD bill on checking, whose first occurrence takes 50
    // USD of the September leg.
    let OperationV1::SetCommitment(mut bill) = golden("SetCommitment") else {
        panic!("a commitment")
    };
    let (zone, tzif) = jiff_tzdb::get("America/New_York").unwrap();
    *bill.calendar_data = CalendarEngine::new(zone, jiff_tzdb::VERSION, tzif)
        .unwrap()
        .calendar_data();
    bill.id = fixture::id(COMMITMENT);
    bill.revision = RevisionV1::first(bill.id);
    bill.amounts = PlanningAmountsV1::Nominal(fixture::dollars(-100));
    bill.legs[0].id = fixture::id(COMMITMENT + 1);
    bill.legs[0].account_id = fixture::id(CHECKING);
    bill.legs[0].amounts = bill.amounts.clone();
    bill.provenance.evidence = vec![];
    submit(&mut f, 60_013, OperationV1::SetCommitment(bill)).await;
    let allocation = OccurrenceMatchV1 {
        id: fixture::id(9800),
        occurrence: OccurrenceKeyV1 {
            commitment_id: fixture::id(COMMITMENT),
            series_generation: 1,
            ordinal: Ordinal(1),
        },
        planned_leg: fixture::id(COMMITMENT + 1),
        economic_leg: leg(SEPTEMBER),
        allocation_version: 1,
        amount: fixture::amount(-50),
        inclusion: StartingInclusionV1::Unknown,
        pending: false,
    };
    submit(&mut f, 60_014, OperationV1::SetOccurrenceMatch(allocation)).await;
    publish_csv_covering(
        &mut f,
        600,
        "1",
        "2026-11-30",
        coverage("2026-09-01", "2026-11-30", CoverageStatus::Complete),
    )
    .await;
    f.host.every_account.store(true, SeqCst);
    f
}

/// `day` as a civil date.
fn civil(day: &str) -> Date {
    let TemporalValue::Date { civil, .. } = fixture::date(day) else {
        panic!("a civil date")
    };
    civil
}

/// Coverage of `start` through `end` by effective date with `status`.
fn coverage(start: &str, end: &str, status: CoverageStatus) -> Vec<CoverageV1> {
    vec![CoverageV1 {
        scope: DateScope {
            start: Some(civil(start)),
            end: Some(civil(end)),
            basis: DateBasis::Effective,
        },
        status,
    }]
}

/// The basis at `f`'s head through 30 November.
fn november(f: &support::Fixture) -> ReadBasis {
    let mut basis = f.basis(f.state().through());
    basis.effective_scope.end = Some(civil("2026-11-30"));
    basis
}

/// The suggestions the service answers for `account` at `basis`.
async fn suggest(
    f: &support::Fixture,
    basis: &ReadBasis,
    account: u32,
) -> Result<SuggestionsV1, EngineError> {
    let query = QueryV1::QuerySuggestions(SuggestionQueryV1 {
        basis: basis.clone(),
        account: fixture::id(account),
    });
    let response = f.service.query(f.ctx(), query).await?;
    let QueryOutputV1::Suggestions(suggestions) = response.output else {
        panic!("suggestions")
    };
    Ok(suggestions)
}

/// The single estimate in `suggestions`.
fn only_estimate(suggestions: &SuggestionsV1) -> &VariableAssumptionV1 {
    let [estimate] = suggestions.variable_rates.as_slice() else {
        panic!("one estimate: {suggestions:?}")
    };
    estimate
}

/// An owner assumption `n` that adopts `estimate` on checking over `start`
/// through `end`.
fn adopted(n: u32, estimate: &VariableAssumptionV1, start: &str, end: &str) -> OperationV1 {
    let SourceValue::Known(amount) = estimate.estimate else {
        panic!("a known estimate")
    };
    let id = fixture::id::<AssumptionId>(n);
    OperationV1::SetForecastAssumption(ForecastAssumptionV1 {
        id,
        revision: RevisionV1::first(id),
        account: estimate.account,
        category: estimate.category,
        dates: DateScope {
            start: Some(civil(start)),
            end: Some(civil(end)),
            basis: DateBasis::Effective,
        },
        exclusions: vec![],
        amounts: PlanningAmountsV1::Nominal(amount),
        provenance: InterpretationV1 {
            kind: DecisionKind::Planning,
            authority: AuthorityKind::Owner,
            evidence: vec![],
            reason: "Synthetic owner adopted the suggested rate".into(),
        },
    })
}

#[tokio::test]
async fn cur_028_query() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = world(&dir.path().join("suggestions.db")).await;
    let basis = november(&f);
    let head = f.state().through();
    let answered = suggest(&f, &basis, CHECKING).await.unwrap();

    // The answer is the engines' over the inputs the domain gathers. Each
    // commitment here has one revision, so every stored key is active.
    let key = |k: &OccurrenceKeyV1| -> Result<Option<OccurrenceKeyV1>, EngineError> {
        Ok(Some(k.clone()))
    };
    let state = f.state();
    let inputs = suggestion_inputs::gather(&state, &basis, fixture::id(CHECKING), &key).unwrap();
    let variable_rates = (inputs.variable_rates.iter())
        .map(|i| VariableRateEngine::suggest(i).unwrap())
        .collect();
    let expected = SuggestionsV1 {
        recurrence: RecurrenceEngine::suggest(&inputs.recurrence).unwrap(),
        variable_rates,
    };
    assert_eq!(answered, expected);
    let [proposal] = answered.recurrence.as_slice() else {
        panic!("one proposal: {answered:?}")
    };
    assert_eq!(proposal.cadence, CadenceV1::Monthly);
    assert_eq!(proposal.party, fixture::id::<OrganizationId>(PARTY));
    let estimate = only_estimate(&answered);
    assert_eq!(estimate.estimate, SourceValue::Known(fixture::dollars(-50)));
    assert_eq!(f.state().through(), head);

    // A reopened service answers the same basis identically.
    f.service.close().await.unwrap();
    f.service = f.reopen().await;
    support::recover_service(&f.service).await;
    assert_eq!(suggest(&f, &basis, CHECKING).await.unwrap(), answered);

    // Adopting the estimate over December succeeds; adopting it again over
    // dates that overlap December returns no preview.
    submit(
        &mut f,
        61_000,
        adopted(9950, estimate, "2026-12-01", "2026-12-31"),
    )
    .await;
    let mut body = f.body(61_001);
    body.expected_head = f.state().through();
    body.operation = adopted(9960, estimate, "2026-12-15", "2027-01-15");
    refuses(f.service.preview(f.ctx(), body).await, "dates");

    // An account with no component is refused.
    let refused = refuses(suggest(&f, &november(&f), 12_345).await, "account");
    assert_eq!(refused.class, ErrorClass::InvalidReference);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_028_3_exclusions() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = world(&dir.path().join("suggestions.db")).await;
    let answered = suggest(&f, &november(&f), CHECKING).await.unwrap();

    // September's matched leg, November's transfer leg and its linked
    // refund are left out; the purchase stays. September totals zero.
    let estimate = only_estimate(&answered);
    for left_out in [leg(SEPTEMBER), fixture::id(TRANSFER_LEG), leg(REFUND)] {
        assert!(!estimate.support.contains(&left_out), "{left_out:?}");
    }
    let support = [leg(OCTOBER), leg(NOVEMBER), leg(PURCHASE)];
    assert_eq!(estimate.support, support);
    let totals = [0, -50, -130].map(fixture::amount);
    assert_eq!(estimate.totals, totals);

    // A later partial September receipt leaves two complete months, and the
    // estimate is missing rather than zero.
    let partial = coverage("2026-09-01", "2026-09-30", CoverageStatus::Partial);
    publish_csv_covering(&mut f, 610, "1", "2026-09-30", partial).await;
    let answered = suggest(&f, &november(&f), CHECKING).await.unwrap();
    let estimate = only_estimate(&answered);
    assert_eq!(estimate.estimate, SourceValue::Missing);
    assert!(estimate.totals.is_empty() && estimate.support.is_empty());
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_028_4() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = world(&dir.path().join("suggestions.db")).await;
    let before = (f.state().through(), f.state().domain_digest());
    let answered = suggest(&f, &november(&f), CHECKING).await.unwrap();

    // The proposal names its pending October leg, its matched September leg
    // and that leg's commitment; the estimate names the pending leg too.
    let [proposal] = answered.recurrence.as_slice() else {
        panic!("one proposal: {answered:?}")
    };
    assert_eq!(proposal.pending, [leg(OCTOBER)]);
    assert_eq!(proposal.matched, [leg(SEPTEMBER)]);
    assert_eq!(
        proposal.commitments,
        [fixture::id::<CommitmentId>(COMMITMENT)]
    );
    let estimate = only_estimate(&answered);
    assert_eq!(estimate.pending, [leg(OCTOBER)]);

    // The query changes nothing; the owner's assumption does.
    assert_eq!((f.state().through(), f.state().domain_digest()), before);
    let assumptions = |f: &support::Fixture| {
        (f.state().records().values())
            .filter(|r| matches!(r, AuthoritativeRecordV1::ForecastAssumption(_)))
            .count()
    };
    assert_eq!(assumptions(&f), 0);
    submit(
        &mut f,
        61_000,
        adopted(9950, estimate, "2026-12-01", "2026-12-31"),
    )
    .await;
    assert_eq!(assumptions(&f), 1);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_028_2_gathered() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = world(&dir.path().join("suggestions.db")).await;
    // A −50 USD monthly assumption on checking in the category from
    // 1 September through 30 November, and a scenario with the bill.
    let id = fixture::id::<AssumptionId>(9950);
    let assumption = ForecastAssumptionV1 {
        id,
        revision: RevisionV1::first(id),
        account: fixture::id(CHECKING),
        category: Some(fixture::id(CATEGORY)),
        dates: DateScope {
            start: Some(civil("2026-09-01")),
            end: Some(civil("2026-11-30")),
            basis: DateBasis::Effective,
        },
        exclusions: vec![],
        amounts: PlanningAmountsV1::Nominal(fixture::dollars(-50)),
        provenance: InterpretationV1 {
            kind: DecisionKind::Planning,
            authority: AuthorityKind::Owner,
            evidence: vec![],
            reason: "Synthetic household spending".into(),
        },
    };
    submit(
        &mut f,
        61_000,
        OperationV1::SetForecastAssumption(assumption),
    )
    .await;
    let scenario = ScenarioV1 {
        id: fixture::id(9960),
        revision: RevisionV1::first(fixture::id(9960)),
        basis: november(&f),
        commitments: vec![fixture::id(COMMITMENT)],
        assumptions: vec![id],
    };
    submit(&mut f, 61_001, OperationV1::SetScenario(scenario)).await;
    // The run from `start` at a basis through `end`, and checking's
    // starting position in it.
    let forecast = async |start: &str, end: &str, months| {
        let mut basis = november(&f);
        basis.effective_scope.end = Some(civil(end));
        let request = ForecastRequestV1 {
            basis,
            start: CivilDateV1(civil(start)),
            months,
            commitment_versions: vec![CommitmentVersionV1 {
                identity: fixture::id(COMMITMENT),
                version: 1,
            }],
            assumption_versions: vec![AssumptionVersionV1 {
                identity: id,
                version: 1,
            }],
            scenario: fixture::id(9960),
        };
        let response = (f.service.query(f.ctx(), QueryV1::RunForecast(request)))
            .await
            .unwrap();
        let QueryOutputV1::Forecast(run) = response.output else {
            panic!("a forecast")
        };
        let [position] = run.expanded_inputs.starting_positions.as_slice() else {
            panic!("one starting position: {run:?}")
        };
        let as_of = position.as_of;
        (run, as_of)
    };

    // Through 30 September, the position is the 31 August balance.
    let (run, as_of) = forecast("2026-09-01", "2026-09-30", ForecastMonthsV1::Three).await;
    assert_eq!(as_of, CivilDateV1(civil("2026-08-31")));
    let inputs = &run.expanded_inputs;

    // The pending October leg, the November leg and the purchase are the
    // assumption's actuals. September's matched leg, the transfer leg and
    // the linked refund are not gathered.
    let gathered: Vec<LegId> = (inputs.assumption_actuals.iter()).map(|a| a.leg).collect();
    assert_eq!(gathered, [leg(OCTOBER), leg(NOVEMBER), leg(PURCHASE)]);
    assert!(inputs.assumption_actuals.iter().all(|a| a.assumption == id));
    for left_out in [leg(SEPTEMBER), fixture::id(TRANSFER_LEG), leg(REFUND)] {
        assert!(!gathered.contains(&left_out), "{left_out:?}");
    }
    assert!(inputs.unclassified_legs.is_empty());

    // From the 10 October balance, which holds no pending leg, the pending
    // October leg dated 5 October is still an actual. It moves the balance
    // on 11 October and consumes none of that day's share.
    let (run, as_of) = forecast("2026-10-11", "2026-11-30", ForecastMonthsV1::One).await;
    assert_eq!(as_of, CivilDateV1(civil("2026-10-10")));
    let october = &run.expanded_inputs.assumption_actuals[0];
    assert_eq!(
        (october.leg, october.date),
        (leg(OCTOBER), CivilDateV1(civil("2026-10-05")))
    );
    let base = &run.outputs[0];
    let first = (base.variable_days.iter())
        .find(|d| d.date == CivilDateV1(civil("2026-10-11")))
        .unwrap();
    assert_eq!(first.actual, fixture::amount(0));
    let balance = |day: &str| {
        let b = (base.daily_balances.iter())
            .find(|b| b.date == CivilDateV1(civil(day)))
            .unwrap();
        b.amount.clone()
    };
    // 900 less the −50 pending leg and the day's −1.61 share: −50 over
    // October's 31 days gives the first nine days −1.62 and the rest −1.61.
    let unit = fixture::dollars(1).unit_id();
    let eleventh = SourceValue::Known(Money::new(84_839, 2, unit).unwrap());
    assert_eq!(balance("2026-10-11"), eleventh);
    f.service.close().await.unwrap();
}
