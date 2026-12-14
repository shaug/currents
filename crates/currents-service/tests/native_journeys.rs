//! CUR-037: the engine's exact answers to the Mac app's requests on
//! synthetic datasets, which `fixtures/native/v1/` holds for the Swift tests
//! to replay. All input is synthetic.
use currents_protocol::{OperationV1, RequestV1, encode_request};
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, DomainPlanner};
use currents_types::{
    ledger::{AccountClass, UnitDefinition, UnitKind},
    organization::{OrganizationChangeV1, OrganizationKindV1, OrganizationRecordV1},
    queries::DirectoryRequestV1,
    recognition::{AccountOriginV1, CatalogRequestV1},
    records::RevisionV1,
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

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

const USD: u32 = 1;
const EUR: u32 = 7000;
const PARTY: u32 = 600;
const CATEGORY: u32 = 610;

/// Account `n`, named `name`, with its one component `n + 1` in `unit`.
fn account(n: u32, unit: u32, name: &str) -> CatalogRequestV1 {
    let mut request = fixture::catalog();
    request.revision_id = fixture::id(n + 2);
    request.catalog.component_id = fixture::id(n + 1);
    request.catalog.account_id = fixture::id(n);
    request.catalog.unit_id = fixture::id(unit);
    request.catalog.account_class = AccountClass::Asset;
    request.catalog.display_name = name.into();
    request.ownership.account_id = request.catalog.account_id;
    request.origin = AccountOriginV1::External;
    request
}

/// The first version of definition `n`, of `kind`, named `text`.
fn definition(n: u32, kind: OrganizationKindV1, text: &str) -> OrganizationRecordV1 {
    OrganizationRecordV1 {
        id: fixture::id(n),
        revision: RevisionV1::first(fixture::id(n)),
        kind,
        text: text.into(),
    }
}

/// Sends `request` through the service's byte dispatch, as the owner does,
/// and records the request and the answer as one pair.
async fn exchange(f: &support::Fixture, pairs: &mut Vec<Value>, request: RequestV1) {
    let request = encode_request(&request).unwrap();
    let answer = f.service.dispatch(f.ctx(), &request).await;
    pairs.push(json!({
        "request": serde_json::from_slice::<Value>(&request).unwrap(),
        "response": serde_json::from_slice::<Value>(&answer).unwrap(),
    }));
}

/// The directory journey: two USD accounts, one EUR account, one party and
/// one category, and the app's first `Directory` request.
async fn directory_journey(path: &Path) -> Vec<Value> {
    let eur = UnitDefinition {
        id: fixture::id(EUR),
        exponent: 2,
        native_code: "EUR".into(),
        kind: UnitKind::Currency,
    };
    let (mut f, _) =
        bootstrap_genesis(path, &[], |_, _, _| {}, Arc::new(DomainPlanner), &[eur]).await;
    for (n, request) in (40_000..).zip([
        account(10, USD, "Synthetic checking"),
        account(20, USD, "Synthetic savings"),
        account(60, EUR, "Synthetic euro account"),
    ]) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    let records = vec![
        definition(PARTY, OrganizationKindV1::Party, "Corner Cafe"),
        definition(
            CATEGORY,
            OrganizationKindV1::Category { parent: None },
            "Dining",
        ),
    ];
    let organize = OperationV1::SetOrganization(OrganizationChangeV1 {
        records,
        values: vec![],
    });
    submit(&mut f, 40_010, organize).await;

    let mut pairs = vec![];
    let first = DirectoryRequestV1 { page_cursor: None };
    exchange(&f, &mut pairs, RequestV1::Directory(first)).await;
    pairs
}

/// Each journey's recorded pairs equal its committed fixture byte for byte.
/// With `CURRENTS_NATIVE_FIXTURE_OUTPUT` set to a folder, the test also
/// writes each recorded file there for review.
#[tokio::test(flavor = "multi_thread")]
async fn cur_037_native_fixtures() {
    let dir = tempfile::tempdir().unwrap();
    let journeys = [(
        "directory.json",
        directory_journey(&dir.path().join("directory.db")).await,
    )];
    let committed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/native/v1");
    let output = std::env::var_os("CURRENTS_NATIVE_FIXTURE_OUTPUT");
    for (name, pairs) in journeys {
        let recorded = format!("{}\n", serde_json::to_string_pretty(&pairs).unwrap());
        if let Some(output) = &output {
            std::fs::write(Path::new(output).join(name), &recorded).unwrap();
        }
        let fixture = std::fs::read_to_string(committed.join(name)).unwrap_or_default();
        assert!(
            fixture == recorded,
            "fixtures/native/v1/{name} differs from the recorded pairs"
        );
    }
}
