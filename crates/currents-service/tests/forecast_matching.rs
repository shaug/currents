//! CUR-026: the `SetOccurrenceMatch` route and its replay through the real
//! encrypted service. All input is synthetic.
use currents_planning::calendar::CalendarEngine;
use currents_protocol::{CommandBodyV1, OperationV1, decode};
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, DomainPlanner};
use currents_types::{
    ids::{AccountId, Ordinal, RecordId},
    ledger::DecisionKind,
    planning::{OccurrenceKeyV1, OccurrenceMatchV1, PlanningAmountsV1, StartingInclusionV1},
    records::{AuthoritativeRecordV1, RevisionV1},
};
use std::sync::Arc;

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
use refusal::refuses;
use support_financial::*;

/// The CSV row of -96 USD on checking that a pending adoption holds. Its
/// adoption is `ROW + 100` and its leg `ROW + 101`.
const ROW: u32 = 200;
const CHECKING: u32 = 10;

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

/// The match `n` of `value` USD of the pending leg to ordinal `ordinal` of
/// commitment 9700.
fn allocation(n: u32, ordinal: u64, value: i128) -> OccurrenceMatchV1 {
    OccurrenceMatchV1 {
        id: fixture::id(n),
        occurrence: OccurrenceKeyV1 {
            commitment_id: fixture::id(9700),
            series_generation: 1,
            ordinal: Ordinal(ordinal),
        },
        planned_leg: fixture::id(9701),
        economic_leg: fixture::id(ROW + 101),
        allocation_version: 1,
        amount: fixture::amount(value),
        inclusion: StartingInclusionV1::Unknown,
        pending: true,
    }
}

#[tokio::test]
async fn cur_026_route_replay() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, _) = bootstrap_genesis_in(
        &dir.path().join("matches.db"),
        &[],
        |_, _, _| {},
        Arc::new(DomainPlanner),
        &[],
        Some("America/New_York"),
    )
    .await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    publish_csv(&mut f, ROW, "1", "2026-11-01").await;
    let hold = fixture::pending(csv_binding(ROW), ROW + 100);
    submit(&mut f, 60_001, OperationV1::AdoptActivity(hold)).await;
    // A monthly 100 USD bill on checking, in the dataset's zone.
    let OperationV1::SetCommitment(mut bill) = golden("SetCommitment") else {
        panic!("a commitment")
    };
    let (zone, tzif) = jiff_tzdb::get("America/New_York").unwrap();
    *bill.calendar_data = CalendarEngine::new(zone, jiff_tzdb::VERSION, tzif)
        .unwrap()
        .calendar_data();
    bill.id = fixture::id(9700);
    bill.revision = RevisionV1::first(bill.id);
    bill.amounts = PlanningAmountsV1::Nominal(fixture::dollars(-100));
    bill.legs[0].id = fixture::id(9701);
    bill.legs[0].account_id = fixture::id(CHECKING);
    bill.legs[0].amounts = bill.amounts.clone();
    bill.provenance.evidence = vec![];
    submit(&mut f, 60_002, OperationV1::SetCommitment(bill)).await;

    // The match previews as a planning decision on checking, then commits.
    let first = allocation(9800, 1, -96);
    let mut body = f.body(60_003);
    body.expected_head = f.state().through();
    body.operation = OperationV1::SetOccurrenceMatch(first.clone());
    let preview = f.service.preview(f.ctx(), body).await.unwrap();
    let checking: AccountId = fixture::id(CHECKING);
    assert_eq!(preview.effects.accounts, [checking]);
    assert_eq!(preview.approval_scope.operation, DecisionKind::Planning);
    assert_eq!(preview.effects.records, [RecordId::from(first.id)]);
    submit(
        &mut f,
        60_003,
        OperationV1::SetOccurrenceMatch(first.clone()),
    )
    .await;

    // The leg has nothing left for another occurrence.
    let mut body = f.body(60_004);
    body.expected_head = f.state().through();
    body.operation = OperationV1::SetOccurrenceMatch(allocation(9801, 2, -1));
    refuses(f.service.preview(f.ctx(), body).await, "amount");

    // A reopened service replays the match with its resolved occurrence.
    f.service.close().await.unwrap();
    f.service = f.reopen().await;
    support::recover_service(&f.service).await;
    let state = f.service.verified_projection().unwrap();
    assert_eq!(
        state.records().get(&first.id.into()),
        Some(&AuthoritativeRecordV1::OccurrenceMatch(first))
    );
}
