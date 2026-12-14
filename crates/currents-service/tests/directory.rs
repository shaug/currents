//! CUR-037: the `Directory` request tells a client its dataset, head, basis
//! versions, units, components and organization definitions before it
//! sends a query. All input is synthetic.
use currents_domain::{
    catalog::CatalogEngine,
    paging::{Listing, Pager},
};
use currents_protocol::{OperationV1, QueryOutputV1, QueryV1};
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, DomainPlanner};
use currents_types::{
    errors::Health,
    evidence::ObservationKind,
    ids::{AccountId, CommitSeq, DatasetId, LegId, OrganizationId, UnitId},
    ledger::{AccountClass, Lifecycle, NormalSign, UnitDefinition, UnitKind},
    organization::{
        OrganizationChangeV1, OrganizationFieldV1, OrganizationKindV1, OrganizationRecordV1,
    },
    queries::{
        DirectoryComponentV1, DirectoryEntryV1, DirectoryOrganizationV1, DirectoryRequestV1,
        DirectoryUnitV1, DirectoryV1,
    },
    recognition::{AccountOriginV1, CatalogRequestV1, ControlRoleV1, InternalAccountV1},
    records::{AuthoritativeRecordV1, RevisionV1},
};
use serde_json::{Value, json};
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

const USD: u32 = 1;
const EUR: u32 = 7000;
/// Checking, the leg's account, and the expense account its leg posts to.
const CHECKING: u32 = 10;
const EXPENSE: u32 = 30;
/// Savings, whose two components genesis declares, and a EUR account.
const SAVINGS: u32 = 20;
const EURO: u32 = 60;
const OBSERVATION: u32 = 250;
const PURCHASE: u32 = 300;
const PARTY: u32 = 600;
const ALIAS: u32 = 601;
const DINING: u32 = 610;
const CAFES: u32 = 611;
const TAG: u32 = 620;
const NOTE: u32 = 630;

/// Account `n`'s first component `n + 1`, in `unit`, as revision `n + 2`.
fn account(n: u32, unit: u32, class: AccountClass, origin: AccountOriginV1) -> CatalogRequestV1 {
    let mut request = fixture::catalog();
    request.revision_id = fixture::id(n + 2);
    request.catalog.component_id = fixture::id(n + 1);
    request.catalog.account_id = fixture::id(n);
    request.catalog.unit_id = fixture::id(unit);
    request.catalog.account_class = class;
    request.catalog.normal_sign = match class {
        AccountClass::Asset | AccountClass::Expense => NormalSign::Debit,
        _ => NormalSign::Credit,
    };
    request.catalog.display_name = format!("Synthetic account {n}");
    request.ownership.account_id = request.catalog.account_id;
    request.origin = origin;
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

/// Version 2 of definition `n`, revision `revision`, renamed `text`.
fn renamed(n: u32, revision: u32, kind: OrganizationKindV1, text: &str) -> OrganizationRecordV1 {
    OrganizationRecordV1 {
        id: fixture::id(revision),
        revision: RevisionV1::first(fixture::id(n))
            .after(fixture::id(n))
            .unwrap(),
        kind,
        text: text.into(),
    }
}

fn organize(records: Vec<OrganizationRecordV1>) -> OperationV1 {
    OperationV1::SetOrganization(OrganizationChangeV1 {
        records,
        values: vec![],
    })
}

fn category(parent: Option<u32>) -> OrganizationKindV1 {
    OrganizationKindV1::Category {
        parent: parent.map(fixture::id),
    }
}

async fn directory(f: &support::Fixture, cursor: Option<String>) -> DirectoryV1 {
    let request = DirectoryRequestV1 {
        page_cursor: cursor,
    };
    f.service.directory(f.ctx(), request).await.unwrap()
}

/// A history query whose basis takes its dataset, commit and versions from
/// `page`.
fn history(page: &DirectoryV1) -> QueryV1 {
    let day = json!({"basis": "Effective", "end": "2026-11-09", "start": "2026-11-09"});
    serde_json::from_value(json!({"kind": "QueryHistory", "value": {
        "basis": {"dataset_id": page.dataset_id, "effective_scope": day,
            "evaluation_instant": "2026-11-09T12:00:00Z",
            "query_semantics_version": page.query_semantics_version,
            "selection_policy_version": page.selection_policy_version,
            "through_commit": page.through_commit,
            "unit_catalog_version": page.unit_catalog_version},
        "filter": {"accounts": [], "categories": [], "components": [], "dates": day,
            "listing": "Legs", "page_cursor": null, "parties": [], "tags": []},
    }}))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn cur_037_directory() {
    let dir = tempfile::tempdir().unwrap();
    let eur = UnitDefinition {
        id: fixture::id(EUR),
        exponent: 2,
        native_code: "EUR".into(),
        kind: UnitKind::Currency,
    };
    // No route adds a second component to an account, so genesis declares
    // savings' two components.
    let external = AccountOriginV1::External;
    let savings = account(SAVINGS, USD, AccountClass::Asset, external.clone());
    let mut second = savings.clone();
    second.catalog.component_id = fixture::id(SAVINGS + 3);
    second.catalog.display_name = "Synthetic savings reserve".into();
    let declared = [&savings, &second]
        .into_iter()
        .flat_map(|request| {
            CatalogEngine::set(&fixture::state(), request)
                .unwrap()
                .records
        })
        .filter(|r| matches!(r, AuthoritativeRecordV1::AccountComponent(_)))
        .collect();
    let evidence = [RetainedEvidence {
        n: OBSERVATION,
        value: -96,
        day: "2026-11-01",
        kind: ObservationKind::Movement,
        text: "synthetic purchase",
    }];
    let (mut f, _) = bootstrap_genesis_with(
        &dir.path().join("cur037.db"),
        &evidence,
        |_, _, _| {},
        Arc::new(DomainPlanner),
        &[eur],
        None,
        declared,
    )
    .await;
    let expense = AccountOriginV1::Internal(InternalAccountV1 {
        role: ControlRoleV1::ExpenseFlow,
        created_at: fixture::date("2026-01-01"),
    });
    let mut joint = savings.clone();
    joint.catalog.display_name = "Synthetic joint savings".into();
    for (n, request) in (40_000..).zip([
        account(CHECKING, USD, AccountClass::Asset, external.clone()),
        account(EXPENSE, USD, AccountClass::Expense, expense),
        account(EURO, EUR, AccountClass::Asset, external),
        joint,
    ]) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    let binding = currents_types::recognition::SourceFacetBindingV1 {
        observation: fixture::id(OBSERVATION),
        parse_product: fixture::id(OBSERVATION + 1),
        facet: fixture::id(900),
        amount: fixture::amount(-96),
    };
    let adoption = fixture::posted(binding, PURCHASE, EXPENSE);
    submit(&mut f, 40_010, OperationV1::AdoptActivity(adoption)).await;
    let leg: LegId = fixture::id(PURCHASE + 1);
    let records = vec![
        definition(PARTY, OrganizationKindV1::Party, "Corner Cafe"),
        definition(
            ALIAS,
            OrganizationKindV1::Alias {
                party: fixture::id(PARTY),
            },
            "CORNER CAFE 042",
        ),
        definition(DINING, category(None), "Dining"),
        definition(CAFES, category(Some(DINING)), "Cafes"),
        definition(TAG, OrganizationKindV1::Tag { parent: None }, "Travel"),
        definition(
            NOTE,
            OrganizationKindV1::Note { targets: vec![leg] },
            "Synthetic note",
        ),
    ];
    submit(&mut f, 40_011, organize(records)).await;
    let rename = renamed(DINING, DINING + 2, category(None), "Eating out");
    submit(&mut f, 40_012, organize(vec![rename])).await;

    let head = f.service.head().unwrap();
    let page = directory(&f, None).await;
    assert_eq!(page.dataset_id, support::id::<DatasetId>(1000));
    assert_eq!((page.through_commit, page.processed_head), (head, head));
    assert_eq!(page.unit_catalog_version, 1);
    assert_eq!(
        (page.query_semantics_version, page.selection_policy_version),
        (1, 1)
    );
    assert_eq!(page.health, [Health::Healthy]);
    assert_eq!(page.next_cursor, None);
    let unit = |n: u32, code: &str| {
        DirectoryEntryV1::Unit(DirectoryUnitV1 {
            unit_id: fixture::id(n),
            native_code: code.into(),
            exponent: 2,
            kind: UnitKind::Currency,
        })
    };
    let component = |n: u32, account: u32, unit: u32, class, name: &str| {
        DirectoryEntryV1::Component(DirectoryComponentV1 {
            component_id: fixture::id(n),
            account_id: fixture::id::<AccountId>(account),
            display_name: name.into(),
            account_class: class,
            unit_id: fixture::id::<UnitId>(unit),
            lifecycle: Lifecycle::Open,
        })
    };
    let organization = |n: u32, field, text: &str, parent: Option<u32>| {
        DirectoryEntryV1::Organization(DirectoryOrganizationV1 {
            id: fixture::id::<OrganizationId>(n),
            field,
            text: text.into(),
            parent: parent.map(fixture::id),
        })
    };
    use AccountClass::{Asset, Expense};
    use OrganizationFieldV1::{Category, Party, Tag};
    assert_eq!(
        page.entries,
        [
            unit(USD, "USD"),
            unit(EUR, "EUR"),
            component(CHECKING + 1, CHECKING, USD, Asset, "Synthetic account 10"),
            component(SAVINGS + 1, SAVINGS, USD, Asset, "Synthetic joint savings"),
            component(
                SAVINGS + 3,
                SAVINGS,
                USD,
                Asset,
                "Synthetic savings reserve"
            ),
            component(EXPENSE + 1, EXPENSE, USD, Expense, "Synthetic account 30"),
            component(EURO + 1, EURO, EUR, Asset, "Synthetic account 60"),
            organization(PARTY, Party, "Corner Cafe", None),
            organization(DINING, Category, "Eating out", None),
            organization(CAFES, Category, "Cafes", Some(DINING)),
            organization(TAG, Tag, "Travel", None),
        ]
    );

    let answer = f.service.query(f.ctx(), history(&page)).await.unwrap();
    assert!(
        matches!(answer.output, QueryOutputV1::History(_)),
        "{answer:?}"
    );
    assert_eq!(answer.basis.through_commit, head);
}

/// `cursor` with its basis commit set to `commit`.
fn rebased(cursor: &str, commit: CommitSeq) -> String {
    let bytes: Vec<u8> = (0..cursor.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&cursor[i..i + 2], 16).unwrap())
        .collect();
    let mut value: Value = serde_json::from_slice(&bytes).unwrap();
    value["basis"] = json!(commit);
    let bytes = serde_json::to_vec(&value).unwrap();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn cur_037_directory_pages() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, _) = bootstrap_genesis(
        &dir.path().join("cur037-pages.db"),
        &[],
        |_, _, _| {},
        Arc::new(DomainPlanner),
        &[],
    )
    .await;
    const FIRST: u32 = 10_000;
    let records = (FIRST..FIRST + 600)
        .map(|n| definition(n, category(None), &format!("Category {n}")))
        .collect();
    submit(&mut f, 40_000, organize(records)).await;

    let first = directory(&f, None).await;
    assert!(first.entries.len() <= 500, "{}", first.entries.len());
    let cursor = first.next_cursor.clone().unwrap();
    // The last category falls on a later page. A rename between the pages
    // moves none of them.
    let last = FIRST + 599;
    let rename = renamed(last, 20_000, category(None), "Renamed");
    submit(&mut f, 40_001, organize(vec![rename])).await;
    let mut entries = first.entries.clone();
    let mut next = Some(cursor.clone());
    while let Some(cursor) = next {
        let page = directory(&f, Some(cursor)).await;
        assert_eq!(page.through_commit, first.through_commit);
        assert_eq!(page.processed_head.0, first.through_commit.0 + 1);
        entries.extend(page.entries);
        next = page.next_cursor;
    }
    assert_eq!(entries.len(), 601);
    let ids: std::collections::BTreeSet<_> = entries
        .iter()
        .map(|entry| serde_json::to_string(entry).unwrap())
        .collect();
    assert_eq!(ids.len(), 601);
    assert!(
        entries.contains(&DirectoryEntryV1::Organization(DirectoryOrganizationV1 {
            id: fixture::id(last),
            field: OrganizationFieldV1::Category,
            text: format!("Category {last}"),
            parent: None,
        }))
    );

    // One hex digit changed, a cursor the history query's `Legs` listing
    // issues, and a cursor past the head.
    let changed = format!("8{}", &cursor[1..]);
    let legs = Pager::new(Listing::Legs, &history(&first).basis().clone(), &json!({}))
        .unwrap()
        .page(vec![(); 501], |_| json!(0), |_| 1, |_| true)
        .unwrap()
        .1
        .unwrap();
    let past = rebased(&cursor, CommitSeq(first.through_commit.0 + 2));
    for cursor in [changed, legs, past] {
        let request = DirectoryRequestV1 {
            page_cursor: Some(cursor),
        };
        refuses(f.service.directory(f.ctx(), request).await, "page_cursor");
    }
}
