//! The household the per-generation calendar tests share. Checking holds a
//! posted balance of 1000 USD on 25 January 2027. Each bill is a monthly
//! expense on checking whose calendar data labels the bundled New York bytes
//! the genesis commit retains, such as `2026a` or `2026c`. All input is
//! synthetic.
use super::{fixture, support, support_financial::*};
use currents_planning::calendar::CalendarEngine;
use currents_protocol::{OperationV1, QueryOutputV1, QueryV1};
use currents_service::DomainPlanner;
use currents_types::{
    errors::EngineError,
    evidence::{
        BalanceFacetKindV1, BalanceKindV1, ObservationKind, SourceAliasV1, SourceIdentityV1,
    },
    ids::{CommitSeq, DatasetId, Ordinal},
    planning::{
        CivilDateV1, CommitmentSupersessionV1, CommitmentV1, CommitmentVersionV1,
        ForecastCalendarDataV1, ForecastMonthsV1, ForecastRequestV1, ForecastRunV1,
        MonthlyRecurrenceV1, PlanningAmountsV1, RecurrenceDayV1, RecurrenceV1, ScenarioV1,
    },
    records::RevisionV1,
    time::ReadBasis,
};
use std::{path::Path, sync::Arc};

pub const CHECKING: u32 = 10;
/// The scenario every forecast here reads.
pub const SCENARIO: u32 = 9760;

pub fn day(text: &str) -> CivilDateV1 {
    serde_json::from_value(serde_json::json!(text)).unwrap()
}

/// The bundled New York calendar data, labeled as time-zone data `version`.
pub fn labeled(version: &str) -> ForecastCalendarDataV1 {
    let (zone, tzif) = jiff_tzdb::get("America/New_York").unwrap();
    let mut data = (CalendarEngine::new(zone, jiff_tzdb::VERSION, tzif).unwrap()).calendar_data();
    data.timezone_data_version = version.into();
    data
}

/// Commitment `n` from `base`: `dollars` USD on checking, due on day `due`
/// of each month from January 2027, saved with time-zone data `version`. Its
/// leg is `n + 1`.
pub fn bill(base: &CommitmentV1, n: u32, due: u8, dollars: i128, version: &str) -> CommitmentV1 {
    let mut c = base.clone();
    *c.calendar_data = labeled(version);
    c.id = fixture::id(n);
    c.revision = RevisionV1::first(c.id);
    c.amounts = PlanningAmountsV1::Nominal(fixture::dollars(dollars));
    c.recurrence = RecurrenceV1::Monthly(MonthlyRecurrenceV1 {
        interval: 1,
        day: Some(RecurrenceDayV1::Day(due)),
    });
    c.start = day(&format!("2027-01-{due:02}"));
    c.due_date = c.start;
    c.legs.truncate(1);
    c.legs[0].id = fixture::id(n + 1);
    c.legs[0].account_id = fixture::id(CHECKING);
    c.legs[0].amounts = c.amounts.clone();
    c.provenance.evidence = vec![];
    c
}

/// The revision after `prior` under ID `n`, saved with time-zone data
/// `version`.
pub fn revised(prior: &CommitmentV1, n: u32, version: &str) -> CommitmentV1 {
    let mut c = prior.clone();
    *c.calendar_data = labeled(version);
    c.id = fixture::id(n);
    c.revision = RevisionV1 {
        version: prior.revision.version + 1,
        prior: Some(prior.id),
        ..prior.revision
    };
    c
}

/// The gym membership: generation 1 bills −40 USD on the 1st and is saved
/// with 2026a. Generation 2, saved with 2026c, moves the bill to the 10th
/// from March and retires generation 1's ordinals from March on.
pub fn gym(base: &CommitmentV1) -> (CommitmentV1, CommitmentV1) {
    let first = bill(base, 9750, 1, -40, "2026a");
    let mut second = revised(&first, 9752, "2026c");
    second.series_generation = 2;
    second.recurrence = RecurrenceV1::Monthly(MonthlyRecurrenceV1 {
        interval: 1,
        day: Some(RecurrenceDayV1::Day(10)),
    });
    second.start = day("2027-03-10");
    second.due_date = second.start;
    second.supersession = Some(CommitmentSupersessionV1 {
        prior_version: 1,
        prior_generation: 1,
        from_ordinal: Ordinal(2),
        not_before: day("2027-03-01"),
        remaps: vec![],
    });
    (first, second)
}

/// A service at `path` whose checking account holds a posted balance of
/// 1000 USD on 25 January 2027, which the balance's alias binds.
pub async fn household(path: &Path) -> support::Fixture {
    let balance = RetainedEvidence {
        n: 3000,
        value: 1000,
        day: "2027-01-25",
        kind: ObservationKind::Balance,
        text: "synthetic checking balance",
    };
    let (mut f, _) = bootstrap_genesis_in(
        path,
        &[balance],
        |_, _, product| {
            product.balance_kinds = vec![BalanceFacetKindV1 {
                facet: product.product.facets[0].lineage_key,
                kind: BalanceKindV1::Posted,
            }];
        },
        Arc::new(DomainPlanner),
        &[],
        Some("America/New_York"),
    )
    .await;
    for (n, mut operation) in template_catalog_commands(&fixture::monetary_state()) {
        if let OperationV1::SetAccountCatalog(request) = &mut operation
            && request.catalog.account_id == fixture::id(CHECKING)
        {
            request.catalog.aliases = vec![SourceAliasV1 {
                source: SourceIdentityV1 {
                    source: "synthetic".into(),
                    connection_id: fixture::id(102),
                    device_id: None,
                },
                original_id: "fixture-only".into(),
            }];
        }
        submit(&mut f, n, operation).await;
    }
    f
}

/// The basis through `through`, on 25 January 2027.
pub fn read_basis(through: CommitSeq) -> ReadBasis {
    serde_json::from_value(serde_json::json!({
        "dataset_id": support::id::<DatasetId>(1000),
        "through_commit": through,
        "effective_scope": {"start": null, "end": "2027-01-25", "basis": "Effective"},
        "evaluation_instant": "2027-01-25T12:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap()
}

/// Submits scenario `SCENARIO` of `commitments` as command `n`.
pub async fn scenario(f: &mut support::Fixture, n: u128, commitments: &[&CommitmentV1]) {
    let id = fixture::id(SCENARIO);
    let scenario = ScenarioV1 {
        id,
        revision: RevisionV1::first(id),
        basis: read_basis(f.state().through()),
        commitments: commitments.iter().map(|c| c.revision.identity).collect(),
        assumptions: vec![],
    };
    submit(f, n, OperationV1::SetScenario(scenario)).await;
}

/// The run the service answers for a three-month forecast from 25 January
/// 2027 at its head, of each of `revisions` through the scenario.
pub async fn forecast(
    f: &support::Fixture,
    revisions: &[&CommitmentV1],
) -> Result<ForecastRunV1, EngineError> {
    let request = ForecastRequestV1 {
        basis: read_basis(f.state().through()),
        start: day("2027-01-25"),
        months: ForecastMonthsV1::Three,
        commitment_versions: (revisions.iter())
            .map(|c| CommitmentVersionV1 {
                identity: c.revision.identity,
                version: c.revision.version,
            })
            .collect(),
        assumption_versions: vec![],
        scenario: fixture::id(SCENARIO),
    };
    let response = f
        .service
        .query(f.ctx(), QueryV1::RunForecast(request))
        .await?;
    let QueryOutputV1::Forecast(run) = response.output else {
        panic!("a forecast")
    };
    Ok(run)
}
