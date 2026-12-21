//! CUR-037: the `Directory` request tells a client its dataset, head, basis
//! versions, units, components and organization definitions before it
//! sends a query. CUR-038: the catalog query gives each component's current
//! catalog entry, which a rename or close names and keeps. All input is
//! synthetic.
use currents_domain::{
    catalog::CatalogEngine,
    paging::{Listing, Pager},
};
use currents_protocol::{CatalogQueryV1, OperationV1, QueryOutputV1, QueryV1};
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, DomainPlanner, ReadScope};
use currents_types::{
    errors::{EngineError, ErrorClass, Health},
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
    recognition::{
        AccountOriginV1, CatalogEntryV1, CatalogPageV1, CatalogRequestV1, ControlRoleV1,
        InternalAccountV1,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    requests::SetAccountCatalogV1,
    time::ReadBasis,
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

/// The catalog page after `cursor` at `basis`.
async fn catalog(
    f: &support::Fixture,
    basis: &ReadBasis,
    cursor: Option<String>,
) -> Result<CatalogPageV1, EngineError> {
    let query = QueryV1::QueryCatalog(CatalogQueryV1 {
        basis: basis.clone(),
        page_cursor: cursor,
    });
    let QueryOutputV1::Catalog(page) = f.service.query(f.ctx(), query).await?.output else {
        panic!("a catalog page")
    };
    Ok(page)
}

/// The catalog entry of `component` at the head.
async fn entry(f: &support::Fixture, component: u32) -> CatalogEntryV1 {
    let basis = f.basis(f.state().through());
    let mut next = None;
    loop {
        let page = catalog(f, &basis, next).await.unwrap();
        let mut found = page.entries.into_iter();
        if let Some(entry) = found.find(|e| e.component == fixture::id(component)) {
            return entry;
        }
        next = Some(page.next_cursor.expect("the component's entry"));
    }
}

/// The catalog command that revises `entry` as revision `n`, with `change`
/// applied to its catalog.
fn revising(
    entry: &CatalogEntryV1,
    n: u32,
    change: impl FnOnce(&mut SetAccountCatalogV1),
) -> OperationV1 {
    let mut catalog = entry.catalog.clone();
    change(&mut catalog);
    OperationV1::SetAccountCatalog(CatalogRequestV1 {
        revision_id: fixture::id(n),
        prior_revision: entry.revision,
        catalog,
        ownership: entry.ownership.clone(),
        origin: entry.origin.clone().unwrap(),
        overlaps: vec![],
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn cur_038_catalog_query() {
    let dir = tempfile::tempdir().unwrap();
    // Genesis declares 500 accounts with no catalog revision, each after
    // checking in component ID order.
    const FIRST: u32 = 100_000;
    let external = AccountOriginV1::External;
    let genesis: Vec<CatalogRequestV1> = (0..500)
        .map(|i| account(FIRST + 10 * i, USD, AccountClass::Asset, external.clone()))
        .collect();
    let declared = (genesis.iter())
        .flat_map(|request| {
            CatalogEngine::set(&fixture::state(), request)
                .unwrap()
                .records
        })
        .filter(|r| matches!(r, AuthoritativeRecordV1::AccountComponent(_)))
        .collect();
    let (mut f, _) = bootstrap_genesis_with(
        &dir.path().join("cur038-catalog.db"),
        &[],
        |_, _, _| {},
        Arc::new(DomainPlanner),
        &[],
        None,
        declared,
    )
    .await;

    // The owner creates checking: account 10, component 11, revision 12,
    // "Synthetic checking", Asset, USD, share 1, External.
    let create = fixture::catalog();
    submit(
        &mut f,
        40_000,
        OperationV1::SetAccountCatalog(create.clone()),
    )
    .await;
    let created = entry(&f, 11).await;
    assert_eq!(
        created,
        CatalogEntryV1 {
            component: fixture::id(11),
            revision: Some(fixture::id(12)),
            catalog: create.catalog.clone(),
            ownership: create.ownership.clone(),
            origin: Some(external.clone()),
        }
    );
    assert!(created.catalog.aliases.is_empty());
    assert_eq!(created.catalog.lifecycle, Lifecycle::Open);

    // Two renames and a close, each built from the entry before it.
    let renamed = |name: &str| {
        let name = name.to_owned();
        move |catalog: &mut SetAccountCatalogV1| catalog.display_name = name
    };
    let rename = revising(&created, 900_001, renamed("Synthetic everyday"));
    submit(&mut f, 40_001, rename).await;
    let first = entry(&f, 11).await;
    assert_eq!(first.revision, Some(fixture::id(900_001)));
    assert_eq!(first.catalog.display_name, "Synthetic everyday");
    let rename = revising(&first, 900_002, renamed("Synthetic spending"));
    submit(&mut f, 40_002, rename).await;
    let second = entry(&f, 11).await;
    assert_eq!(second.revision, Some(fixture::id(900_002)));
    assert_eq!(second.catalog.display_name, "Synthetic spending");
    let close = revising(&second, 900_003, |c| c.lifecycle = Lifecycle::Closed);
    submit(&mut f, 40_003, close).await;
    let closed = entry(&f, 11).await;
    let mut expected = second.catalog.clone();
    expected.lifecycle = Lifecycle::Closed;
    assert_eq!(
        (closed.revision, closed.catalog),
        (Some(fixture::id(900_003)), expected)
    );
    assert_eq!(
        (closed.ownership, closed.origin),
        (create.ownership.clone(), Some(external))
    );

    // 501 accounts fill one page of 500 and a last page of one, in
    // component ID order with no repeats.
    let basis = f.basis(f.state().through());
    let page = catalog(&f, &basis, None).await.unwrap();
    assert_eq!(page.entries.len(), 500);
    let last = catalog(&f, &basis, page.next_cursor.clone()).await.unwrap();
    assert_eq!((last.entries.len(), last.next_cursor), (1, None));
    let listed: Vec<_> = (page.entries.iter().chain(&last.entries))
        .map(|e| e.component)
        .collect();
    let expected: Vec<_> = std::iter::once(fixture::id(11))
        .chain(genesis.iter().map(|r| r.catalog.component_id))
        .collect();
    assert_eq!(listed, expected);
    assert!(listed.is_sorted_by(|a, b| a < b));

    // A component genesis declared with no revision lists its own fields
    // with no revision and no origin.
    let declared = genesis.last().unwrap();
    assert_eq!(
        last.entries,
        [CatalogEntryV1 {
            component: declared.catalog.component_id,
            revision: None,
            catalog: declared.catalog.clone(),
            ownership: declared.ownership.clone(),
            origin: None,
        }]
    );

    // A session that reads one account, as an MCP session under an agent
    // grant of one account does, may not list the catalog.
    *f.host.read_scope.lock().unwrap() = ReadScope::Accounts([fixture::id(10)].into());
    refuses(catalog(&f, &basis, None).await, ErrorClass::Unauthorized);
}
