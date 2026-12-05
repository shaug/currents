//! CUR-020 review and history through one real encrypted service.
use currents_domain::refunds;
use currents_protocol::OperationV1;
use currents_service as service_api;
use currents_types::{
    associations::{AssociationRequestV1, AssociationRevisionV1},
    evidence::{ObservationKind, RelationshipKind},
    ids::LegId,
    recognition::SourceFacetBindingV1,
    records::{AuthoritativeRecordV1, RevisionV1},
};
use std::collections::BTreeMap;

#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
use support_financial::*;

#[tokio::test]
async fn cur_020_10_refund_route() {
    // A −80 USD purchase and refunds of 30 and 50 USD on checking.
    let movements = [(200, -80), (220, 30), (240, 50)];
    let evidence: Vec<_> = movements
        .iter()
        .map(|&(n, value)| RetainedEvidence {
            n,
            value,
            day: "2026-11-01",
            kind: ObservationKind::Movement,
            text: "synthetic card activity",
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let (mut f, _) = bootstrap_with_evidence(&dir.path().join("refunds.db"), &evidence).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    let mut legs = Vec::new();
    let mut governing_policy = None;
    for (n, value) in movements {
        let binding = SourceFacetBindingV1 {
            observation: fixture::id(n),
            parse_product: fixture::id(n + 1),
            facet: fixture::id(900),
            amount: fixture::amount(value),
        };
        let request = fixture::posted(binding, n + 100, 30);
        legs.push(request.legs[0].leg.id);
        governing_policy = Some(request.governing_policy.clone());
        submit(
            &mut f,
            30_000 + u128::from(n),
            OperationV1::AdoptActivity(request),
        )
        .await;
    }
    let request = AssociationRequestV1 {
        revision: AssociationRevisionV1 {
            id: fixture::id(9100),
            revision: RevisionV1::first(fixture::id(9100)),
            kind: RelationshipKind::Refund,
            legs: legs.clone(),
            allocations: vec![],
            captured_allocations: vec![],
            recognitions: vec![],
            residuals: vec![],
            superseded_adoptions: vec![],
            survivor: None,
            retired_recognitions: vec![],
            interpretation: fixture::interpretation(),
            governing_policy: governing_policy.unwrap(),
        },
        events: vec![],
        legs: vec![],
        recognitions: vec![],
        remapping: vec![],
    };
    let mut body = f.body(40_000);
    body.expected_head = f.state().through();
    body.operation = OperationV1::AssociateLegs(request.clone());
    let preview = f.service.preview(f.ctx(), body).await.unwrap();
    assert_eq!(preview.effects.records, vec![request.revision.id.into()]);
    assert!(preview.effects.amounts.is_empty());
    let before = f.prefix().await.native_head;
    submit(&mut f, 40_000, OperationV1::AssociateLegs(request.clone())).await;
    let state = f.state();
    let revision = AuthoritativeRecordV1::AssociationRevision(request.revision);
    assert_eq!(state.records().get(&revision.id()), Some(&revision));
    let expected: BTreeMap<LegId, LegId> = [(legs[1], legs[0]), (legs[2], legs[0])].into();
    assert_eq!(refunds::linked(&state), expected);
    // The link adds no native operation.
    assert_eq!(f.prefix().await.native_head, before);
}
