//! CUR-037: the engine's exact answers to the Mac app's requests on
//! synthetic datasets, which `fixtures/native/v1/` holds for the Swift tests
//! to replay. All input is synthetic.
use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
use currents_protocol::{
    ExplainQueryV1, OperationV1, PositionQueryV1, QueryV1, RequestV1, encode_request,
};
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, DomainPlanner, ImportEvidence};
use currents_types::{
    evidence::{
        BalanceFacetKindV1, BalanceKindV1, ImportContext, ImportRowIds, ObservationKind,
        RatesProfile, SourceAliasV1, SourceIdentityV1,
    },
    ids::{ComponentId, Fraction, Seconds},
    ledger::{AccountClass, UnitDefinition, UnitKind},
    manual::ManualPositionV1,
    organization::{OrganizationChangeV1, OrganizationKindV1, OrganizationRecordV1},
    policy::{FreshnessSourceV1, FreshnessThresholdV1, PolicyChangeV1, SetDatasetPolicyV1},
    queries::{AccountScope, DirectoryRequestV1},
    recognition::{
        AccountOriginV1, CatalogRequestV1, ControlRoleV1, InternalAccountV1, SourceFacetBindingV1,
    },
    records::RevisionV1,
    time::{DateBasis, DateScope, ReadBasis, SourceValue},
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
/// The position journey's two balance connections and its rates connection.
const S1: u32 = 801;
const S2: u32 = 802;
const RATES: u32 = 803;
/// The card's purchase observation and its adoption.
const PURCHASE: u32 = 250;
const ADOPTION: u32 = 300;

/// Account `n`, named `name`, with its one component `n + 1` in `unit`,
/// whose balances carry the original IDs `aliases` name on their connections.
fn account(n: u32, unit: u32, name: &str, aliases: &[(u32, &str)]) -> CatalogRequestV1 {
    let mut request = fixture::catalog();
    request.revision_id = fixture::id(n + 2);
    request.catalog.component_id = fixture::id(n + 1);
    request.catalog.account_id = fixture::id(n);
    request.catalog.unit_id = fixture::id(unit);
    request.catalog.account_class = AccountClass::Asset;
    request.catalog.display_name = name.into();
    request.catalog.aliases = (aliases.iter())
        .map(|&(connection, original_id)| SourceAliasV1 {
            source: SourceIdentityV1 {
                source: "synthetic".into(),
                connection_id: fixture::id(connection),
                device_id: None,
            },
            original_id: original_id.into(),
        })
        .collect();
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
    let eur = currency(EUR, "EUR");
    let (mut f, _) =
        bootstrap_genesis(path, &[], |_, _, _| {}, Arc::new(DomainPlanner), &[eur]).await;
    for (n, request) in (40_000..).zip([
        account(10, USD, "Synthetic checking", &[]),
        account(20, USD, "Synthetic savings", &[]),
        account(60, EUR, "Synthetic euro account", &[]),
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

/// Currency `code` as unit `n`, with exponent 2.
fn currency(n: u32, code: &str) -> UnitDefinition {
    UnitDefinition {
        id: fixture::id(n),
        exponent: 2,
        native_code: code.into(),
        kind: UnitKind::Currency,
    }
}

/// The position journey: a fresh posted balance on checking, a stale one on
/// savings, two posted balances that disagree on the joint account, a card
/// with one purchase and no opening, and a EUR account whose manual balance
/// a dated rate converts. The purchase posts to a sixth component, an
/// expense account. The app reads the directory, then the position of
/// every component in one scope, then each component's explanation, all at
/// the directory's commit on 15 November.
async fn position_journey(path: &Path) -> Vec<Value> {
    // Observation `n`, its connection, original ID and amount in dollars.
    let balances = [
        (3000, S1, "checking-1", 1_250),
        (3010, S2, "savings-1", 4_800),
        (3020, S1, "joint-1", 700),
        (3030, S2, "joint-2", 750),
    ];
    let texts = balances.map(|(n, ..)| format!("synthetic balance {n}"));
    let mut evidence: Vec<RetainedEvidence> = (balances.iter().zip(&texts))
        .map(|(&(n, .., value), text)| RetainedEvidence {
            n,
            value,
            day: "2026-11-05",
            kind: ObservationKind::Balance,
            text,
        })
        .collect();
    evidence.push(RetainedEvidence {
        n: PURCHASE,
        value: -42,
        day: "2026-11-01",
        kind: ObservationKind::Movement,
        text: "synthetic purchase",
    });
    let (mut f, _) = bootstrap_genesis(
        path,
        &evidence,
        |n, observation, product| {
            let Some(&(_, connection, original_id, _)) = balances.iter().find(|b| b.0 == n) else {
                return;
            };
            observation.source.connection_id = fixture::id(connection);
            observation.original_ids = vec![original_id.into()];
            product.balance_kinds = vec![BalanceFacetKindV1 {
                facet: product.product.facets[0].lineage_key,
                kind: BalanceKindV1::Posted,
            }];
        },
        Arc::new(DomainPlanner),
        &[currency(EUR, "EUR")],
    )
    .await;
    f.host
        .every_record
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let mut dining = account(50, USD, "Synthetic dining", &[]);
    dining.catalog.account_class = AccountClass::Expense;
    dining.origin = AccountOriginV1::Internal(InternalAccountV1 {
        role: ControlRoleV1::ExpenseFlow,
        created_at: fixture::date("2026-01-01"),
    });
    for (n, request) in (40_000..).zip([
        account(10, USD, "Synthetic card", &[]),
        account(20, USD, "Synthetic checking", &[(S1, "checking-1")]),
        account(30, USD, "Synthetic savings", &[(S2, "savings-1")]),
        account(
            40,
            USD,
            "Synthetic joint account",
            &[(S1, "joint-1"), (S2, "joint-2")],
        ),
        account(60, EUR, "Synthetic euro account", &[]),
        dining,
    ]) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    // The card's purchase posts to the dining expense account.
    let binding = SourceFacetBindingV1 {
        observation: fixture::id(PURCHASE),
        parse_product: fixture::id(PURCHASE + 1),
        facet: fixture::id(900),
        amount: fixture::amount(-42),
    };
    let adoption = fixture::posted(binding, ADOPTION, 50);
    submit(&mut f, 40_010, OperationV1::AdoptActivity(adoption)).await;
    let manual = ManualPositionV1 {
        id: fixture::id(7400),
        prior_observation: None,
        component: fixture::id(61),
        amount: currents_types::amount::Amount::new(10_000, 2, fixture::id(EUR)).unwrap(),
        as_of: fixture::date("2026-11-10"),
        method: "synthetic statement".into(),
        evidence: vec![],
        ownership_share: SourceValue::Known(Fraction::ONE),
    };
    submit(&mut f, 40_011, OperationV1::RecordManualPosition(manual)).await;
    let rates = include_bytes!("../../../fixtures/fx/rates-2026-11.json").to_vec();
    let context = ImportContext {
        receipt_id: fixture::id(8000),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: fixture::id(RATES),
            device_id: None,
        },
        captured_at: serde_json::from_str("\"2026-11-11T12:00:00Z\"").unwrap(),
        received_at: serde_json::from_str("\"2026-11-12T13:00:00Z\"").unwrap(),
        coverage: vec![],
        row_ids: (0..4)
            .map(|i| ImportRowIds {
                observation: fixture::id(8001 + 3 * i),
                product: fixture::id(8002 + 3 * i),
                facet: fixture::id(8003 + 3 * i),
            })
            .collect(),
    };
    let profile = RatesProfile {
        parser_version: "1".into(),
        currencies: vec![currency(USD, "USD"), currency(EUR, "EUR")],
        rates: fixture::id(8090),
    };
    let input = BoundedEvidence::new("rates.json", rates, context).unwrap();
    let capture = FileParser::parse_rates(input, profile).unwrap();
    submit_import(&mut f, 40_012, ImportEvidence::new(capture).unwrap()).await;
    // Thirty days for S1 and the rates, seven for S2.
    let head = f.service.head().unwrap();
    let threshold = |connection: u32, days: u64| FreshnessThresholdV1 {
        source: FreshnessSourceV1::Connection(fixture::id(connection)),
        seconds: Seconds(days * 86_400),
    };
    let thresholds = vec![threshold(S1, 30), threshold(S2, 7), threshold(RATES, 30)];
    let basis = read_basis(&json!({"through_commit": head}));
    let policy = SetDatasetPolicyV1 {
        policy_id: fixture::id(104),
        prior_version: None,
        effective_scope: DateScope {
            start: None,
            end: None,
            basis: DateBasis::Effective,
        },
        ownership_perimeter: None,
        source_priority: None,
        freshness_thresholds: Some(PolicyChangeV1 {
            value: SourceValue::Known(thresholds),
            basis,
        }),
        reporting_currency: None,
    };
    submit(&mut f, 40_013, OperationV1::SetDatasetPolicy(policy)).await;

    let mut pairs = vec![];
    let first = DirectoryRequestV1 { page_cursor: None };
    exchange(&f, &mut pairs, RequestV1::Directory(first)).await;
    let page = &pairs[0]["response"]["value"];
    let components: Vec<ComponentId> = (page["entries"].as_array().unwrap().iter())
        .filter(|entry| entry["kind"] == "Component")
        .map(|entry| serde_json::from_value(entry["value"]["component_id"].clone()).unwrap())
        .collect();
    let basis = read_basis(page);
    let scope = AccountScope {
        accounts: vec![],
        components: components.clone(),
    };
    let query = QueryV1::QueryPosition(PositionQueryV1 {
        basis: basis.clone(),
        scope,
    });
    exchange(&f, &mut pairs, RequestV1::Query(query)).await;
    for component in components {
        let basis = basis.clone();
        let query = QueryV1::Explain(ExplainQueryV1 { basis, component });
        exchange(&f, &mut pairs, RequestV1::Query(query)).await;
    }
    pairs
}

/// The register journey: legs on checking and savings, one with no posting
/// date, one split between Dining and Groceries, and two tagged Gifts. Each
/// leg's counter posting goes to a dining expense account. A November
/// receipt covers both accounts' source on both date bases, and no source
/// covers the expense account. The app reads the directory, then the
/// register through each filter at the directory's commit.
async fn register_journey(path: &Path) -> Vec<Value> {
    use currents_protocol::HistoryQueryV1;
    use currents_types::{
        evidence::{CoverageStatus, CoverageV1, ReportedFieldV1},
        ids::LegId,
        organization::{
            CategoryPortionV1, LegValueRequestV1, LegValueV1, OrganizationFieldV1::*,
            OverrideActionV1, ValueChangeV1,
        },
        queries::{HistoryFilterV1, HistoryListingV1},
        time::TemporalValue,
    };
    const GROCERIES: u32 = 611;
    const GIFTS: u32 = 620;
    // Observation `n`'s leg `n + 101`: its account, dollars and effective
    // day. `UNPOSTED` has no posting date, and `SPLIT` is split.
    const UNPOSTED: u32 = 4010;
    const SPLIT: u32 = 4020;
    let legs = [
        (4000, 10, -30, "2026-11-02"),
        (UNPOSTED, 10, -42, "2026-11-05"),
        (SPLIT, 10, -100, "2026-11-08"),
        (4030, 20, -50, "2026-11-10"),
        (4040, 20, -20, "2026-11-12"),
    ];
    let texts = legs.map(|(n, ..)| format!("synthetic purchase {n}"));
    let evidence: Vec<RetainedEvidence> = (legs.iter().zip(&texts))
        .map(|(&(n, _, value, day), text)| RetainedEvidence {
            n,
            value,
            day,
            kind: ObservationKind::Movement,
            text,
        })
        .collect();
    let describe =
        |n: u32, observation: &mut currents_types::evidence::ObservationVersionV1, _: &mut _| {
            observation.reported_fields.push(ReportedFieldV1 {
                name: "description".into(),
                value: SourceValue::Known(format!("SYNTHETIC SHOP {n}")),
            });
        };
    let (mut f, _) =
        bootstrap_genesis(path, &evidence, describe, Arc::new(DomainPlanner), &[]).await;
    let checking = account(10, USD, "Synthetic checking", &[(102, "fixture-only")]);
    let savings = account(20, USD, "Synthetic savings", &[(102, "savings-1")]);
    let mut dining = account(50, USD, "Synthetic dining", &[]);
    dining.catalog.account_class = AccountClass::Expense;
    dining.origin = AccountOriginV1::Internal(InternalAccountV1 {
        role: ControlRoleV1::ExpenseFlow,
        created_at: fixture::date("2026-01-01"),
    });
    for (n, request) in (40_000..).zip([checking, savings, dining]) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    let day = |day: &str| match fixture::date(day) {
        TemporalValue::Date { civil, .. } => civil,
        _ => unreachable!(),
    };
    let november = |basis| DateScope {
        start: Some(day("2026-11-01")),
        end: Some(day("2026-11-30")),
        basis,
    };
    let complete = [DateBasis::Effective, DateBasis::Posting].map(|basis| CoverageV1 {
        scope: november(basis),
        status: CoverageStatus::Complete,
    });
    publish_csv_covering(&mut f, 5000, "1", "2026-11-01", complete.to_vec()).await;
    for (serial, &(n, account, dollars, on)) in (40_010..).zip(&legs) {
        let binding = SourceFacetBindingV1 {
            observation: fixture::id(n),
            parse_product: fixture::id(n + 1),
            facet: fixture::id(900),
            amount: fixture::amount(dollars),
        };
        let mut request = fixture::posted(binding, n + 100, 50);
        let on = fixture::date(on);
        let leg = &mut request.legs[0].leg;
        leg.account_id = fixture::id(account);
        leg.effective = on.clone();
        leg.posting = if n == UNPOSTED {
            TemporalValue::Unknown {
                original_text: "pending".into(),
            }
        } else {
            on.clone()
        };
        let terms = fixture::TermsMut::terms_mut(&mut request);
        terms.bookkeeping_date = on.clone();
        terms.postings[0].account_id = fixture::id(account);
        for posting in &mut terms.postings {
            (posting.effective, posting.posting) = (on.clone(), on.clone());
        }
        submit(&mut f, serial, OperationV1::AdoptActivity(request)).await;
    }
    let top = |n, text| definition(n, OrganizationKindV1::Category { parent: None }, text);
    let records = vec![
        definition(PARTY, OrganizationKindV1::Party, "Corner Cafe"),
        top(CATEGORY, "Dining"),
        top(GROCERIES, "Groceries"),
        definition(GIFTS, OrganizationKindV1::Tag { parent: None }, "Gifts"),
    ];
    let organize = OrganizationChangeV1 {
        records,
        values: vec![],
    };
    submit(&mut f, 40_020, OperationV1::SetOrganization(organize)).await;
    let set = |field, legs: &[u32], value| LegValueRequestV1 {
        field,
        legs: legs.iter().map(|n| fixture::id::<LegId>(n + 101)).collect(),
        change: ValueChangeV1::Set {
            value,
            action: OverrideActionV1::Replace,
        },
        adopts: None,
    };
    let portion = |category: u32, dollars| CategoryPortionV1 {
        category: fixture::id(category),
        amount: fixture::amount(dollars),
    };
    let named = |n| LegValueV1::Definition(fixture::id(n));
    let split = LegValueV1::Amounts(vec![portion(CATEGORY, -60), portion(GROCERIES, -40)]);
    let gifts = LegValueV1::Tags(vec![fixture::id(GIFTS)]);
    let values = vec![
        set(Party, &[4000, 4040], named(PARTY)),
        set(Category, &[4000, UNPOSTED], named(CATEGORY)),
        set(Category, &[SPLIT], split),
        set(Tag, &[4000, 4030], gifts),
    ];
    let values = OrganizationChangeV1 {
        records: vec![],
        values,
    };
    submit(&mut f, 40_021, OperationV1::SetOrganization(values)).await;

    // The app's session reads every account.
    f.host
        .every_account
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let mut pairs = vec![];
    let first = DirectoryRequestV1 { page_cursor: None };
    exchange(&f, &mut pairs, RequestV1::Directory(first)).await;
    let basis = read_basis(&pairs[0]["response"]["value"]);
    let legs = |accounts: &[u32], categories: &[u32], tags: &[u32], dates| HistoryFilterV1 {
        listing: HistoryListingV1::Legs,
        accounts: accounts.iter().map(|&n| fixture::id(n)).collect(),
        components: vec![],
        parties: vec![],
        categories: categories.iter().map(|&n| fixture::id(n)).collect(),
        tags: tags.iter().map(|&n| fixture::id(n)).collect(),
        dates,
        page_cursor: None,
    };
    let effective = || november(DateBasis::Effective);
    let late = DateScope {
        start: Some(day("2026-11-20")),
        ..effective()
    };
    // The last two read the expense account, which no source covers, and
    // checking late in November, which holds no leg.
    let filters = [
        legs(&[], &[], &[], effective()),
        legs(&[10], &[], &[], effective()),
        legs(&[], &[CATEGORY], &[], effective()),
        legs(&[], &[], &[GIFTS], effective()),
        legs(&[], &[], &[], november(DateBasis::Posting)),
        legs(&[50], &[], &[], effective()),
        legs(&[10], &[], &[], late),
    ];
    for filter in filters {
        let basis = basis.clone();
        let query = QueryV1::QueryHistory(HistoryQueryV1 { basis, filter });
        exchange(&f, &mut pairs, RequestV1::Query(query)).await;
    }
    pairs
}

/// The basis the app sends on 15 November at noon UTC, with the dataset,
/// commit and versions `page` names.
fn read_basis(page: &Value) -> ReadBasis {
    serde_json::from_value(json!({
        "dataset_id": support::id::<currents_types::ids::DatasetId>(1000),
        "through_commit": page["through_commit"],
        "effective_scope": {"start": null, "end": "2026-11-15", "basis": "Effective"},
        "evaluation_instant": "2026-11-15T12:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap()
}

/// Each journey's recorded pairs equal its committed fixture byte for byte.
/// With `CURRENTS_NATIVE_FIXTURE_OUTPUT` set to a folder, the test also
/// writes each recorded file there for review.
#[tokio::test(flavor = "multi_thread")]
async fn cur_037_native_fixtures() {
    let dir = tempfile::tempdir().unwrap();
    let journeys = [
        (
            "directory.json",
            directory_journey(&dir.path().join("directory.db")).await,
        ),
        (
            "position-journey.json",
            position_journey(&dir.path().join("position.db")).await,
        ),
        (
            "history-journey.json",
            register_journey(&dir.path().join("register.db")).await,
        ),
    ];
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
