//! CUR-037: the engine's exact answers to the Mac app's requests on
//! synthetic datasets, which `fixtures/native/v1/` holds for the Swift tests
//! to replay. All input is synthetic.
use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
use currents_protocol::{
    AuthorizationEnvelope, CommandBodyV1, EvidenceBytesV1, EvidenceChunkV1, ExplainQueryV1,
    ImportFormatsQueryV1, OperationV1, PositionQueryV1, ProtocolVersion, QueryV1, ReportQueryV1,
    RequestV1, ReviewQueryV1, RulesQueryV1, UnadoptedQueryV1, encode_request,
};
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, DomainPlanner, ImportEvidence};
use currents_types::{
    amount::Amount,
    associations::{AssociationRequestV1, AssociationRevisionV1, RelationshipSourceRowV1},
    evidence::{
        BalanceFacetKindV1, BalanceKindV1, CoverageStatus, CoverageV1, ImportContext, ImportFormat,
        ImportRowIds, ObservationKind, ParserProfile, RatesProfile, RelationshipKind,
        ReportedFieldV1, SourceAliasV1, SourceIdentityV1,
    },
    ids::{ComponentId, Count, Digest, Fraction, LegId, RecordId, Seconds, UnitId},
    investments::{SplitAdjustmentRequestV1, TradeSideV1},
    ledger::{
        AccountClass, CorrectionChangeV1, CorrectionRequestV1, CorrectionV1, InterpretationV1,
        NormalSign, UnitDefinition, UnitKind,
    },
    manual::ManualPositionV1,
    organization::{
        CategoryPortionV1, LegValueRequestV1, LegValueV1, OrganizationChangeV1,
        OrganizationFieldV1, OrganizationKindV1, OrganizationRecordV1, OverrideActionV1,
        RuleDefinitionV1, RuleGrantV1, RuleScopeV1, RulesListingV1, ValueChangeV1,
    },
    policy::{
        DeclareCurrencyV1, DefineDatasetV1, FreshnessSourceV1, FreshnessThresholdV1,
        PolicyChangeV1, SetDatasetPolicyV1,
    },
    queries::{
        AccountScope, DirectoryRequestV1, RefundDatingV1, ReportGroupingV1, ReportKindV1,
        ReportRequestV1, ReviewFilterV1,
    },
    recognition::ActivityRequestV1,
    recognition::{
        AccountOriginV1, CatalogRequestV1, ControlRoleV1, InternalAccountV1, OpeningBasisV1,
        SourceFacetBindingV1,
    },
    records::{AuthoritativeRecordV1, ReviewDisposition, RevisionV1},
    requests::{
        ImportContextV1, ImportProfileV1, PublishImportV1, ReviewDispositionV1, RowProfileV1,
        StagedImportV1,
    },
    time::{DateBasis, DateScope, ReadBasis, SourceValue, TemporalValue},
};
use fixture::{KindMut, TermsMut};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{path::Path, sync::Arc, sync::atomic::Ordering::SeqCst};

#[path = "../../currents-domain/tests/support/associations.rs"]
#[allow(dead_code)]
mod association_fixtures;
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
#[path = "../../currents-domain/tests/support/admission.rs"]
#[allow(dead_code)]
mod admission;
#[path = "../../currents-domain/tests/support/investments.rs"]
#[allow(dead_code)]
mod investments;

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
/// The review journey's checking and dining accounts, its second party,
/// the alias that names the first, and its tag.
const CHECKING: u32 = 10;
const DINING: u32 = 50;
const HARBOR: u32 = 601;
const CAFE_ALIAS: u32 = 602;
const GIFTS: u32 = 620;
/// The review journey's legs: observation `n`, adopted by `n + 100` with
/// leg `n + 101`. `REVISED` is the provider's revision of `CAFE`, and
/// `MARK` is the app's flag command.
const NEW: u32 = 3000;
const TWIN_A: u32 = 3010;
const TWIN_B: u32 = 3020;
const LARGE: u32 = 3030;
const CAFE: u32 = 3040;
const OLD: u32 = 3050;
const REVISED: u32 = 3060;
const MARK: u32 = 3500;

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
    let page = directory(&f, &mut pairs).await;
    let basis = read_basis(&page);
    exchange(&f, &mut pairs, positions(&basis, &page)).await;
    let components = listed_components(&page);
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
    read_basis_on(page, "2026-11-15")
}

/// The basis the app sends on `day` at noon UTC, with the dataset, commit
/// and versions `page` names.
fn read_basis_on(page: &Value, day: &str) -> ReadBasis {
    serde_json::from_value(json!({
        "dataset_id": support::id::<currents_types::ids::DatasetId>(1000),
        "through_commit": page["through_commit"],
        "effective_scope": {"start": null, "end": day, "basis": "Effective"},
        "evaluation_instant": format!("{day}T12:00:00Z"),
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap()
}

/// The components a `Directory` answer's `page` lists, in its order.
fn listed_components(page: &Value) -> Vec<ComponentId> {
    (page["entries"].as_array().unwrap().iter())
        .filter(|entry| entry["kind"] == "Component")
        .map(|entry| serde_json::from_value(entry["value"]["component_id"].clone()).unwrap())
        .collect()
}

/// The app's position query at `basis` of every component `page` lists.
fn positions(basis: &ReadBasis, page: &Value) -> RequestV1 {
    let scope = AccountScope {
        accounts: vec![],
        components: listed_components(page),
    };
    let basis = basis.clone();
    RequestV1::Query(QueryV1::QueryPosition(PositionQueryV1 { basis, scope }))
}

/// The app's `Directory` request, and its answer's page.
async fn directory(f: &support::Fixture, pairs: &mut Vec<Value>) -> Value {
    let first = DirectoryRequestV1 { page_cursor: None };
    exchange(f, pairs, RequestV1::Directory(first)).await;
    pairs.last().unwrap()["response"]["value"].clone()
}

/// The inbox query at `basis` through `filter`.
fn inbox(basis: &ReadBasis, filter: ReviewFilterV1) -> RequestV1 {
    let basis = basis.clone();
    RequestV1::Query(QueryV1::QueryReview(ReviewQueryV1 { basis, filter }))
}

/// Adoption `n + 100` of observation `n`'s `dollars` on checking against
/// dining on `day`.
fn spent(n: u32, dollars: i128, day: &str) -> ActivityRequestV1 {
    let binding = SourceFacetBindingV1 {
        observation: fixture::id(n),
        parse_product: fixture::id(n + 1),
        facet: fixture::id(900),
        amount: fixture::amount(dollars),
    };
    let mut request = fixture::posted(binding, n + 100, DINING);
    let day = fixture::date(day);
    let leg = &mut request.legs[0].leg;
    (leg.effective, leg.posting) = (day.clone(), day.clone());
    let terms = request.terms_mut();
    terms.bookkeeping_date = day.clone();
    for posting in &mut terms.postings {
        (posting.effective, posting.posting) = (day.clone(), day.clone());
    }
    request
}

/// The owner's `value` for `field` on leg `leg`.
fn owned(field: OrganizationFieldV1, leg: LegId, value: LegValueV1) -> LegValueRequestV1 {
    LegValueRequestV1 {
        field,
        legs: vec![leg],
        change: ValueChangeV1::Set {
            value,
            action: OverrideActionV1::Replace,
        },
        adopts: None,
    }
}

/// The review journey: six legs on checking, one of them flagged, the
/// app's inbox query through each filter, its flag of one more leg through
/// the helper with the reads around it, and the inbox after a correction
/// changes one amount. The owner names Harbor Books, Dining and Gifts on
/// the new counterparty's leg. The cafe leg's description matches Corner
/// Cafe's alias. Two legs of 42 dollars look like duplicates, and one of
/// 250 is over the threshold.
async fn review_journey(path: &Path) -> Vec<Value> {
    let legs = [
        (NEW, -30, "2026-11-02"),
        (TWIN_A, -42, "2026-11-10"),
        (TWIN_B, -42, "2026-11-12"),
        (LARGE, -250, "2026-11-05"),
        (CAFE, -12, "2026-11-03"),
        (OLD, -8, "2026-11-01"),
        (REVISED, -15, "2026-11-03"),
    ];
    let texts = legs.map(|(n, ..)| format!("synthetic movement {n}"));
    let evidence: Vec<RetainedEvidence> = (legs.iter().zip(&texts))
        .map(|(&(n, value, day), text)| RetainedEvidence {
            n,
            value,
            day,
            kind: ObservationKind::Movement,
            text,
        })
        .collect();
    // The cafe's source reports the alias's text as its description.
    let description = ReportedFieldV1 {
        name: "description".into(),
        value: SourceValue::Known("CORNER CAFE".into()),
    };
    let (mut f, _) = bootstrap_genesis(
        path,
        &evidence,
        |n, observation, _| {
            if n == REVISED {
                observation.revision = RevisionV1::first(fixture::id(CAFE))
                    .after(fixture::id(CAFE))
                    .unwrap();
            }
            if n == CAFE || n == REVISED {
                observation.reported_fields.push(description.clone());
            }
        },
        Arc::new(DomainPlanner),
        &[],
    )
    .await;
    let mut dining = account(DINING, USD, "Synthetic dining", &[]);
    dining.catalog.account_class = AccountClass::Expense;
    dining.origin = AccountOriginV1::Internal(InternalAccountV1 {
        role: ControlRoleV1::ExpenseFlow,
        created_at: fixture::date("2026-01-01"),
    });
    let checking = account(CHECKING, USD, "Synthetic checking", &[]);
    for (n, request) in (40_000..).zip([checking, dining]) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    for (n, &(leg, dollars, day)) in (40_010..).zip(&legs[..6]) {
        let adoption = OperationV1::AdoptActivity(spent(leg, dollars, day));
        submit(&mut f, n, adoption).await;
    }
    let alias = OrganizationKindV1::Alias {
        party: fixture::id(PARTY),
    };
    let records = vec![
        definition(PARTY, OrganizationKindV1::Party, "Corner Cafe"),
        definition(HARBOR, OrganizationKindV1::Party, "Harbor Books"),
        definition(CAFE_ALIAS, alias, "CORNER CAFE"),
        definition(
            CATEGORY,
            OrganizationKindV1::Category { parent: None },
            "Dining",
        ),
        definition(GIFTS, OrganizationKindV1::Tag { parent: None }, "Gifts"),
    ];
    let organize = OrganizationChangeV1 {
        records,
        values: vec![],
    };
    submit(&mut f, 40_020, OperationV1::SetOrganization(organize)).await;
    let new = fixture::id::<LegId>(NEW + 101);
    let values = vec![
        owned(
            OrganizationFieldV1::Party,
            new,
            LegValueV1::Definition(fixture::id(HARBOR)),
        ),
        owned(
            OrganizationFieldV1::Category,
            new,
            LegValueV1::Definition(fixture::id(CATEGORY)),
        ),
        owned(
            OrganizationFieldV1::Tag,
            new,
            LegValueV1::Tags(vec![fixture::id(GIFTS)]),
        ),
    ];
    let values = OrganizationChangeV1 {
        records: vec![],
        values,
    };
    submit(&mut f, 40_021, OperationV1::SetOrganization(values)).await;
    let flag = |n: u32, reason: &str| {
        OperationV1::SetReviewDisposition(ReviewDispositionV1 {
            targets: vec![fixture::id::<LegId>(n + 101).into()],
            disposition: ReviewDisposition::Flagged,
            reason: reason.into(),
        })
    };
    submit(&mut f, 40_022, flag(OLD, "Synthetic: unknown merchant")).await;

    let mut pairs = vec![];
    let page = directory(&f, &mut pairs).await;
    let basis = read_basis(&page);
    let every = ReviewFilterV1 {
        targets: vec![],
        dispositions: vec![],
        new_counterparty: false,
        min_amount: None,
        suspected_duplicate: false,
        page_cursor: None,
    };
    let threshold = Amount::new(100, 0, fixture::id(USD)).unwrap();
    let filters = [
        every.clone(),
        ReviewFilterV1 {
            new_counterparty: true,
            ..every.clone()
        },
        ReviewFilterV1 {
            suspected_duplicate: true,
            ..every.clone()
        },
        ReviewFilterV1 {
            min_amount: Some(threshold),
            ..every.clone()
        },
        ReviewFilterV1 {
            dispositions: vec![ReviewDisposition::Flagged],
            ..every.clone()
        },
    ];
    for filter in filters.clone() {
        exchange(&f, &mut pairs, inbox(&basis, filter)).await;
    }

    // The app reads the positions, flags the large leg through the helper,
    // and reads the directory, the inbox and the positions at the new head.
    f.host.every_record.store(true, SeqCst);
    f.host.helper.store(true, SeqCst);
    exchange(&f, &mut pairs, positions(&basis, &page)).await;
    let body = CommandBodyV1 {
        protocol_version: ProtocolVersion,
        dataset_id: support::id(1000),
        command_id: fixture::id(MARK),
        expected_head: basis.through_commit,
        operation: flag(LARGE, "Synthetic: larger than usual"),
    };
    exchange(&f, &mut pairs, RequestV1::Preview(body.clone())).await;
    let authorization = AuthorizationEnvelope {
        session: f.ctx().session,
        capability: String::new(),
        approval: Some("helper".into()),
    };
    let submitted = RequestV1::Submit {
        body,
        authorization,
    };
    exchange(&f, &mut pairs, submitted).await;
    let page = directory(&f, &mut pairs).await;
    let flagged = read_basis(&page);
    assert_eq!(flagged.through_commit.0, basis.through_commit.0 + 1);
    exchange(&f, &mut pairs, inbox(&flagged, every.clone())).await;
    exchange(&f, &mut pairs, positions(&flagged, &page)).await;
    // A Debug app that flags under a filter reads the inbox again through
    // it.
    for filter in filters.into_iter().skip(1) {
        exchange(&f, &mut pairs, inbox(&flagged, filter)).await;
    }

    // The provider revises the cafe's 12 dollars to 15, a correction adopts
    // the revision with a new leg, and the app reads the inbox again.
    let replacing = spent(REVISED, -15, "2026-11-03");
    let correction = CorrectionRequestV1 {
        revision: fixture::id(3300),
        correction: CorrectionV1 {
            active_recognition: fixture::id(CAFE + 103),
            replacement: vec![fixture::recognized(&replacing)],
            remapping: vec![],
            reason: "Synthetic: the provider revised the amount".into(),
        },
        change: CorrectionChangeV1::Legs(Box::new(replacing)),
    };
    submit(&mut f, 40_023, OperationV1::CorrectRecognition(correction)).await;
    let corrected = read_basis(&directory(&f, &mut pairs).await);
    exchange(&f, &mut pairs, inbox(&corrected, every)).await;
    pairs
}

/// The report journey's accounts beside checking and its dining account.
const SAVINGS: u32 = 60;
const EURO: u32 = 90;
const FEES: u32 = 30;
const CLEARING: u32 = 80;
const EURO_DINING: u32 = 95;
/// The report journey's parties, their shared alias and its categories.
const SHARED: u32 = 603;
const GROCERIES: u32 = 611;
const HOUSEHOLD: u32 = 612;
/// The report journey's legs: observation `n`, adopted by `n + 100` with
/// leg `n + 101`.
const PURCHASE_80: u32 = 3100;
const REFUND_30: u32 = 3110;
const SPLIT_100: u32 = 3120;
const EURO_25: u32 = 3130;
const CONFLICTED: u32 = 3140;
const UNPOSTED: u32 = 3150;

/// Internal account `n`, named `name`, in `unit`, of `class` and `role`.
fn internal(
    n: u32,
    unit: u32,
    name: &str,
    class: AccountClass,
    role: ControlRoleV1,
) -> CatalogRequestV1 {
    let mut request = account(n, unit, name, &[]);
    request.catalog.account_class = class;
    request.origin = AccountOriginV1::Internal(InternalAccountV1 {
        role,
        created_at: fixture::date("2026-01-01"),
    });
    request
}

/// `spent`, in euros on the euro account against its dining account.
fn spent_in_euros(n: u32, euros: i128, day: &str) -> ActivityRequestV1 {
    let mut request = spent(n, euros, day);
    let amount = Amount::new(euros, 0, fixture::id(EUR)).unwrap();
    let adopted = &mut request.legs[0];
    (adopted.leg.account_id, adopted.leg.movement) = (fixture::id(EURO), amount);
    adopted.leg.allocations[0].amount = amount;
    adopted.sources[0].amount = amount;
    let postings = &mut request.terms_mut().postings;
    (postings[0].account_id, postings[0].amount) = (fixture::id(EURO), amount);
    (postings[1].account_id, postings[1].amount) =
        (fixture::id(EURO_DINING), amount.checked_neg().unwrap());
    request
}

/// S2's transfer with its 400-dollar receipt left out: 600 dollars from
/// checking to savings on 1 and 3 November, and a separate 10-dollar fee on
/// checking, which its source reports.
async fn transfer(f: &mut support::Fixture) {
    let (_, mut request) = association_fixtures::transfer_request();
    let mut rows: Vec<RelationshipSourceRowV1> = serde_json::from_slice(include_bytes!(
        "../../../fixtures/journeys/s2/relationship-source.json"
    ))
    .unwrap();
    rows.remove(2);
    rows[0].facets[0].amount = "-600".into();
    publish_relationship_rows(f, 1500, rows).await;
    request.legs.remove(2);
    request.recognitions.remove(2);
    request.revision.captured_allocations.remove(2);
    let out = fixture::amount(-600);
    request.legs[0].movement = out;
    request.recognitions[0].postings[0].amount = out;
    request.recognitions[0].postings[1].amount = out.checked_neg().unwrap();
    request.revision.captured_allocations[0].allocated = out;
    request.events[0].legs = request.legs.iter().map(|l| l.id).collect();
    request.revision.legs = request.events[0].legs.clone();
    request.revision.recognitions = request.recognitions.iter().map(|r| r.id).collect();
    submit(f, 40_030, OperationV1::AssociateLegs(request)).await;
}

/// The report journey, September to November, whose source covers
/// September and October. On
/// checking: an 80-dollar Corner Cafe purchase and its 30-dollar refund,
/// which names no party; a 100-dollar Harbor Books purchase split between
/// Groceries and Household; a purchase whose description is both parties'
/// alias; one with no posting date; and the transfer to savings and its fee.
/// On the euro account: a Corner Cafe purchase. The app reads the directory,
/// four reports and three monthly trends of the three named accounts, and
/// an account trend of November alone.
async fn report_journey(path: &Path) -> Vec<Value> {
    let legs = [
        (PURCHASE_80, -80, "2026-09-05"),
        (REFUND_30, 30, "2026-10-07"),
        (SPLIT_100, -100, "2026-10-12"),
        (EURO_25, -25, "2026-09-20"),
        (CONFLICTED, -24, "2026-11-04"),
        (UNPOSTED, -15, "2026-10-20"),
    ];
    let texts = legs.map(|(n, ..)| format!("synthetic movement {n}"));
    let evidence: Vec<RetainedEvidence> = (legs.iter().zip(&texts))
        .map(|(&(n, value, day), text)| RetainedEvidence {
            n,
            value,
            day,
            kind: ObservationKind::Movement,
            text,
        })
        .collect();
    let shared = ReportedFieldV1 {
        name: "description".into(),
        value: SourceValue::Known("SHARED".into()),
    };
    let (mut f, _) = bootstrap_genesis(
        path,
        &evidence,
        |n, observation, product| match n {
            CONFLICTED => observation.reported_fields.push(shared.clone()),
            EURO_25 => {
                let euros = Amount::new(-25, 0, fixture::id(EUR)).unwrap();
                product.product.facets[0].amount = SourceValue::Known(euros);
            }
            _ => {}
        },
        Arc::new(DomainPlanner),
        &[currency(EUR, "EUR")],
    )
    .await;
    // The app's grant reads the accounts the reports name.
    f.host
        .every_account
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (expense, flow) = (AccountClass::Expense, ControlRoleV1::ExpenseFlow);
    let (asset, clearing) = (AccountClass::Asset, ControlRoleV1::Clearing);
    for (n, request) in (40_000..).zip([
        account(CHECKING, USD, "Synthetic checking", &[(102, "checking-1")]),
        account(SAVINGS, USD, "Synthetic savings", &[(102, "savings-1")]),
        account(EURO, EUR, "Synthetic euro account", &[(102, "euro-1")]),
        internal(DINING, USD, "Synthetic dining", expense, flow),
        internal(FEES, USD, "Synthetic fees", expense, flow),
        internal(EURO_DINING, EUR, "Synthetic euro dining", expense, flow),
        internal(CLEARING, USD, "Synthetic clearing", asset, clearing),
    ]) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    for (n, &(leg, value, day)) in (40_010..).zip(&legs) {
        let mut adoption = match leg {
            EURO_25 => spent_in_euros(leg, value, day),
            _ => spent(leg, value, day),
        };
        if leg == UNPOSTED {
            let unknown = json!({"kind": "Unknown", "original_text": "not yet posted"});
            adoption.legs[0].leg.posting = serde_json::from_value(unknown).unwrap();
        }
        submit(&mut f, n, OperationV1::AdoptActivity(adoption)).await;
    }
    // The accounts' source covers September and October, not November.
    let covered = |basis| CoverageV1 {
        scope: serde_json::from_value(json!(
            {"start": "2026-09-01", "end": "2026-10-31", "basis": basis}
        ))
        .unwrap(),
        status: CoverageStatus::Complete,
    };
    let coverage = vec![covered("Effective"), covered("Posting")];
    publish_csv_covering(&mut f, 5100, "1", "2026-10-31", coverage).await;
    transfer(&mut f).await;
    let link = AssociationRequestV1 {
        revision: AssociationRevisionV1 {
            id: fixture::id(9100),
            revision: RevisionV1::first(fixture::id(9100)),
            kind: RelationshipKind::Refund,
            legs: vec![fixture::id(PURCHASE_80 + 101), fixture::id(REFUND_30 + 101)],
            allocations: vec![],
            captured_allocations: vec![],
            recognitions: vec![],
            residuals: vec![],
            superseded_adoptions: vec![],
            survivor: None,
            retired_recognitions: vec![],
            interpretation: InterpretationV1 {
                evidence: vec![fixture::id(PURCHASE_80)],
                ..fixture::interpretation()
            },
            governing_policy: spent(PURCHASE_80, -80, "2026-09-05").governing_policy,
        },
        events: vec![],
        legs: vec![],
        recognitions: vec![],
        remapping: vec![],
    };
    submit(&mut f, 40_031, OperationV1::AssociateLegs(link)).await;
    let alias = |party| OrganizationKindV1::Alias {
        party: fixture::id(party),
    };
    let category = OrganizationKindV1::Category { parent: None };
    let records = vec![
        definition(PARTY, OrganizationKindV1::Party, "Corner Cafe"),
        definition(HARBOR, OrganizationKindV1::Party, "Harbor Books"),
        definition(CAFE_ALIAS, alias(PARTY), "SHARED"),
        definition(SHARED, alias(HARBOR), "SHARED"),
        definition(GROCERIES, category.clone(), "Groceries"),
        definition(HOUSEHOLD, category, "Household"),
    ];
    let organize = OrganizationChangeV1 {
        records,
        values: vec![],
    };
    submit(&mut f, 40_040, OperationV1::SetOrganization(organize)).await;
    let leg = |n: u32| fixture::id::<LegId>(n + 101);
    let named = |field, n, id| owned(field, leg(n), LegValueV1::Definition(fixture::id(id)));
    let (party, category) = (OrganizationFieldV1::Party, OrganizationFieldV1::Category);
    let portion = |category, dollars| CategoryPortionV1 {
        category: fixture::id(category),
        amount: fixture::amount(dollars),
    };
    let split = LegValueV1::Amounts(vec![portion(GROCERIES, -60), portion(HOUSEHOLD, -40)]);
    let values = vec![
        named(party, PURCHASE_80, PARTY),
        named(party, EURO_25, PARTY),
        named(party, SPLIT_100, HARBOR),
        named(category, PURCHASE_80, GROCERIES),
        owned(category, leg(SPLIT_100), split),
    ];
    let values = OrganizationChangeV1 {
        records: vec![],
        values,
    };
    submit(&mut f, 40_041, OperationV1::SetOrganization(values)).await;

    let mut pairs = vec![];
    let first = DirectoryRequestV1 { page_cursor: None };
    exchange(&f, &mut pairs, RequestV1::Directory(first)).await;
    let basis = read_basis(&pairs[0]["response"]["value"]);
    let report = |kind, date_basis, refunds| ReportRequestV1 {
        kind,
        accounts: [CHECKING, SAVINGS, EURO].map(fixture::id).to_vec(),
        dates: serde_json::from_value(json!(
            {"start": "2026-09-01", "end": "2026-11-30", "basis": date_basis}
        ))
        .unwrap(),
        refunds,
        page_cursor: None,
    };
    let (effective, actual) = ("Effective", RefundDatingV1::ActualDate);
    let restated = RefundDatingV1::Restated;
    let trend = ReportKindV1::MonthlyTrend;
    let mut november = report(trend(ReportGroupingV1::Account), effective, actual);
    november.dates = serde_json::from_value(json!(
        {"start": "2026-11-01", "end": "2026-11-30", "basis": effective}
    ))
    .unwrap();
    for request in [
        report(ReportKindV1::SpendingByParty, effective, actual),
        report(ReportKindV1::SpendingByParty, effective, restated),
        report(ReportKindV1::SpendingByCategory, "Posting", actual),
        report(ReportKindV1::CashFlowByAccount, effective, actual),
        report(trend(ReportGroupingV1::Party), effective, restated),
        report(trend(ReportGroupingV1::Category), "Posting", actual),
        report(trend(ReportGroupingV1::Account), effective, actual),
        november,
    ] {
        let basis = basis.clone();
        let query = QueryV1::QueryReport(ReportQueryV1 { basis, request });
        exchange(&f, &mut pairs, RequestV1::Query(query)).await;
    }
    pairs
}

/// The setup journey's commands: the app's setup, its added GBP and the
/// setup the owner refuses. Each command's new record IDs follow its own ID
/// in the order the app draws them.
const SETUP: u32 = 3810;
const ADD_GBP: u32 = 3820;
const REFUSED: u32 = 3830;

/// The app's `DefineDataset` as command `n`: `timezone`, reporting in USD
/// and using EUR and USD in code order, with the unit catalog, the two
/// units and the two policies as records `n + 1` to `n + 5`.
fn define(n: u32, timezone: &str) -> OperationV1 {
    OperationV1::DefineDataset(DefineDatasetV1 {
        household_timezone: timezone.into(),
        reporting_currency: fixture::id(n + 3),
        unit_catalog: fixture::id(n + 1),
        currencies: vec![currency(n + 2, "EUR"), currency(n + 3, "USD")],
        dataset_policy: fixture::id(n + 4),
        date_conversion_policy: fixture::id(n + 5),
    })
}

/// Previews `operation` as command `n` at `page`'s head and, unless the
/// preview refuses, submits it with the helper's approval.
async fn command(
    f: &support::Fixture,
    pairs: &mut Vec<Value>,
    page: &Value,
    n: u32,
    operation: OperationV1,
) {
    let body = CommandBodyV1 {
        protocol_version: ProtocolVersion,
        dataset_id: support::id(1000),
        command_id: fixture::id(n),
        expected_head: serde_json::from_value(page["processed_head"].clone()).unwrap(),
        operation,
    };
    exchange(f, pairs, RequestV1::Preview(body.clone())).await;
    if pairs.last().unwrap()["response"]["kind"] != "Preview" {
        return;
    }
    let authorization = AuthorizationEnvelope {
        session: f.ctx().session,
        capability: String::new(),
        approval: Some("helper".into()),
    };
    exchange(
        f,
        pairs,
        RequestV1::Submit {
            body,
            authorization,
        },
    )
    .await;
}

/// The setup journey on an owner-created dataset, which holds no
/// definition: the app reads the directory, sets the dataset up in New
/// York with USD and EUR, reads it again, adds GBP and reads it again. Last
/// comes a setup the owner refuses for its timezone, which the app sent on
/// the empty dataset after the first read; it comes last so that a Debug
/// app meets the setup's command and record IDs first.
async fn setup_journey() -> Vec<Value> {
    let f = support::Fixture::with_planner(Arc::new(DomainPlanner)).await;
    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    f.host.helper.store(true, SeqCst);
    let mut pairs = vec![];
    let empty = directory(&f, &mut pairs).await;
    let mut refused = vec![];
    let nowhere = define(REFUSED, "Synthetic/Nowhere");
    command(&f, &mut refused, &empty, REFUSED, nowhere).await;
    assert_eq!(refused.len(), 1);
    command(
        &f,
        &mut pairs,
        &empty,
        SETUP,
        define(SETUP, "America/New_York"),
    )
    .await;
    let set_up = directory(&f, &mut pairs).await;
    let gbp = OperationV1::DeclareCurrency(DeclareCurrencyV1 {
        unit_catalog: fixture::id(ADD_GBP + 1),
        unit: currency(ADD_GBP + 2, "GBP"),
    });
    command(&f, &mut pairs, &set_up, ADD_GBP, gbp).await;
    directory(&f, &mut pairs).await;
    pairs.extend(refused);
    pairs
}

/// The accounts journey's commands: the unrecorded setup and the new
/// account, whose account, component and catalog revision IDs follow its
/// command ID in the order the app draws them.
const ACCOUNTS_SETUP: u32 = 3840;
const NEW_ACCOUNT: u32 = 3850;

/// The accounts journey on a dataset set up in New York with EUR and USD:
/// the app reads the directory, creates "Synthetic checking", an External
/// USD asset with share 1, reads the directory again and queries the new
/// component's position.
async fn accounts_journey() -> Vec<Value> {
    let f = support::Fixture::with_planner(Arc::new(DomainPlanner)).await;
    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    f.host.helper.store(true, SeqCst);
    let (mut unrecorded, mut pairs) = (vec![], vec![]);
    let empty = directory(&f, &mut unrecorded).await;
    let setup = define(ACCOUNTS_SETUP, "America/New_York");
    command(&f, &mut unrecorded, &empty, ACCOUNTS_SETUP, setup).await;
    let set_up = directory(&f, &mut pairs).await;
    let usd = ACCOUNTS_SETUP + 3;
    let checking = account(NEW_ACCOUNT + 1, usd, "Synthetic checking", &[]);
    let create = OperationV1::SetAccountCatalog(checking);
    command(&f, &mut pairs, &set_up, NEW_ACCOUNT, create).await;
    let page = directory(&f, &mut pairs).await;
    exchange(&f, &mut pairs, positions(&read_basis(&page), &page)).await;
    pairs
}

/// The internal accounts journey's commands: the unrecorded setup, the two
/// new internal accounts and the refused one, whose account, component and
/// catalog revision IDs follow each command ID in the order the app draws
/// them.
const INTERNAL_SETUP: u32 = 5200;
const INTERNAL_DINING: u32 = 5210;
const INTERNAL_UNRESOLVED: u32 = 5220;
const INTERNAL_MISFILED: u32 = 5230;

/// The internal accounts journey on a dataset set up in New York with EUR
/// and USD: the app reads the directory, creates "Synthetic dining", an
/// `ExpenseFlow` expense account, reads the directory again, creates
/// "Synthetic unresolved", an `UnresolvedEquity` equity account, reads the
/// directory again, and sends "Synthetic misfiled", an `ExpenseFlow` asset
/// account, which the owner refuses on `catalog.account_class`. Each is in
/// USD with share 1 and starts on 1 January 2026.
async fn internal_accounts_journey() -> Vec<Value> {
    let f = support::Fixture::with_planner(Arc::new(DomainPlanner)).await;
    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    f.host.helper.store(true, SeqCst);
    let (mut unrecorded, mut pairs) = (vec![], vec![]);
    let empty = directory(&f, &mut unrecorded).await;
    let setup = define(INTERNAL_SETUP, "America/New_York");
    command(&f, &mut unrecorded, &empty, INTERNAL_SETUP, setup).await;
    let mut page = directory(&f, &mut pairs).await;
    let usd = INTERNAL_SETUP + 3;
    let (expense, flow) = (AccountClass::Expense, ControlRoleV1::ExpenseFlow);
    let mut unresolved = internal(
        INTERNAL_UNRESOLVED + 1,
        usd,
        "Synthetic unresolved",
        AccountClass::Equity,
        ControlRoleV1::UnresolvedEquity,
    );
    unresolved.catalog.normal_sign = NormalSign::Credit;
    for (n, request) in [
        (
            INTERNAL_DINING,
            internal(INTERNAL_DINING + 1, usd, "Synthetic dining", expense, flow),
        ),
        (INTERNAL_UNRESOLVED, unresolved),
    ] {
        let create = OperationV1::SetAccountCatalog(request);
        command(&f, &mut pairs, &page, n, create).await;
        page = directory(&f, &mut pairs).await;
    }
    let misfiled = internal(
        INTERNAL_MISFILED + 1,
        usd,
        "Synthetic misfiled",
        AccountClass::Asset,
        flow,
    );
    let create = OperationV1::SetAccountCatalog(misfiled);
    command(&f, &mut pairs, &page, INTERNAL_MISFILED, create).await;
    let refused = &pairs.last().unwrap()["response"];
    assert_eq!(refused["value"]["field"], "catalog.account_class");
    pairs
}

/// The app's register query at `basis`: every leg, by effective date.
fn register(basis: ReadBasis) -> RequestV1 {
    use currents_protocol::HistoryQueryV1;
    use currents_types::queries::{HistoryFilterV1, HistoryListingV1};
    let filter = HistoryFilterV1 {
        listing: HistoryListingV1::Legs,
        accounts: vec![],
        components: vec![],
        parties: vec![],
        categories: vec![],
        tags: vec![],
        dates: DateScope {
            start: None,
            end: None,
            basis: DateBasis::Effective,
        },
        page_cursor: None,
    };
    RequestV1::Query(QueryV1::QueryHistory(HistoryQueryV1 { basis, filter }))
}

/// The organization journey's legs (observation `n`, adopted by `n + 100`
/// with leg `n + 101`), its party and categories, and the app's commands.
const BREAD: u32 = 4100;
const LAMP: u32 = 4110;
const REFUND: u32 = 4120;
const GROCER: u32 = 640;
const GROCERY: u32 = 641;
const EATING_OUT: u32 = 642;
const HOME: u32 = 643;
const ORGANIZE: u32 = 3900;
const UNDO_ORGANIZE: u32 = 3910;
const UNEVEN_SPLIT: u32 = 3920;
const EVEN_SPLIT: u32 = 3930;
const NAME_PARTY: u32 = 3940;

/// The organization journey: three legs on checking, the first already in
/// "Synthetic dining" by the owner. The app reads the directory and the
/// register, sets "Synthetic groceries" on the first two legs, undoes it,
/// splits the 100-dollar leg 60 and 30, which the owner refuses, then 60
/// and 40, and previews "Synthetic grocer" as the first two legs' party.
/// It reads the directory and the register after each commit. The app's
/// own split check sends no 60 and 30 split, so its test skips that
/// command.
async fn organization_journey(path: &Path) -> Vec<Value> {
    use OrganizationFieldV1::{Category, Party};
    let legs = [
        (BREAD, -30, "2026-11-02"),
        (LAMP, -42, "2026-11-05"),
        (REFUND, 100, "2026-11-08"),
    ];
    let texts = legs.map(|(n, ..)| format!("synthetic movement {n}"));
    let evidence: Vec<RetainedEvidence> = (legs.iter().zip(&texts))
        .map(|(&(n, value, day), text)| RetainedEvidence {
            n,
            value,
            day,
            kind: ObservationKind::Movement,
            text,
        })
        .collect();
    let (mut f, _) =
        bootstrap_genesis(path, &evidence, |_, _, _| {}, Arc::new(DomainPlanner), &[]).await;
    let mut dining = account(DINING, USD, "Synthetic dining", &[]);
    dining.catalog.account_class = AccountClass::Expense;
    dining.origin = AccountOriginV1::Internal(InternalAccountV1 {
        role: ControlRoleV1::ExpenseFlow,
        created_at: fixture::date("2026-01-01"),
    });
    let checking = account(CHECKING, USD, "Synthetic checking", &[]);
    for (n, request) in (40_000..).zip([checking, dining]) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    for (n, &(leg, dollars, day)) in (40_010..).zip(&legs) {
        submit(
            &mut f,
            n,
            OperationV1::AdoptActivity(spent(leg, dollars, day)),
        )
        .await;
    }
    let category = |n, text| definition(n, OrganizationKindV1::Category { parent: None }, text);
    let records = vec![
        definition(GROCER, OrganizationKindV1::Party, "Synthetic grocer"),
        category(GROCERY, "Synthetic groceries"),
        category(EATING_OUT, "Synthetic dining"),
        category(HOME, "Synthetic household"),
    ];
    let leg = |n: u32| fixture::id::<LegId>(n + 101);
    let named = |n| LegValueV1::Definition(fixture::id(n));
    let organize = |values| {
        OperationV1::SetOrganization(OrganizationChangeV1 {
            records: vec![],
            values,
        })
    };
    let dined = owned(Category, leg(BREAD), named(EATING_OUT));
    let setup = OrganizationChangeV1 {
        records,
        values: vec![dined.clone()],
    };
    submit(&mut f, 40_020, OperationV1::SetOrganization(setup)).await;

    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    f.host.helper.store(true, SeqCst);
    let mut pairs = vec![];
    // The app reads the directory, then the whole register at its head.
    async fn read(f: &support::Fixture, pairs: &mut Vec<Value>) -> Value {
        let page = directory(f, pairs).await;
        exchange(f, pairs, register(read_basis(&page))).await;
        page
    }
    let page = read(&f, &mut pairs).await;
    let groceries = LegValueRequestV1 {
        legs: vec![leg(BREAD), leg(LAMP)],
        ..owned(Category, leg(BREAD), named(GROCERY))
    };
    command(&f, &mut pairs, &page, ORGANIZE, organize(vec![groceries])).await;
    let page = read(&f, &mut pairs).await;
    let cleared = LegValueRequestV1 {
        legs: vec![leg(LAMP)],
        change: ValueChangeV1::Clear,
        ..dined.clone()
    };
    command(
        &f,
        &mut pairs,
        &page,
        UNDO_ORGANIZE,
        organize(vec![dined, cleared]),
    )
    .await;
    let page = read(&f, &mut pairs).await;
    let split = |dollars: i128| {
        let portion = |category, dollars| CategoryPortionV1 {
            category: fixture::id(category),
            amount: Amount::new(dollars * 100, 2, fixture::id(USD)).unwrap(),
        };
        let portions = vec![portion(GROCERY, 60), portion(HOME, dollars)];
        organize(vec![owned(
            Category,
            leg(REFUND),
            LegValueV1::Amounts(portions),
        )])
    };
    command(&f, &mut pairs, &page, UNEVEN_SPLIT, split(30)).await;
    assert_eq!(pairs.last().unwrap()["response"]["kind"], "Error");
    command(&f, &mut pairs, &page, EVEN_SPLIT, split(40)).await;
    let page = read(&f, &mut pairs).await;
    let grocer = LegValueRequestV1 {
        legs: vec![leg(BREAD), leg(LAMP)],
        ..owned(Party, leg(BREAD), named(GROCER))
    };
    let body = CommandBodyV1 {
        protocol_version: ProtocolVersion,
        dataset_id: support::id(1000),
        command_id: fixture::id(NAME_PARTY),
        expected_head: serde_json::from_value(page["processed_head"].clone()).unwrap(),
        operation: organize(vec![grocer]),
    };
    exchange(&f, &mut pairs, RequestV1::Preview(body)).await;
    pairs
}

/// The rules journey's legs (observation `n`, adopted by `n + 100` with
/// leg `n + 101`), the owner's rule, the app's rules and grants, and the
/// app's commands.
const STALL: u32 = 4200;
const MARKET: u32 = 4210;
const STALL_RULE: u32 = 4600;
const MARKET_RULE: u32 = 4610;
const MARKET_GRANT: u32 = 4620;
const REVISED_RULE: u32 = 4630;
const COPIED_RULE: u32 = 4640;
const REVOKED_GRANT: u32 = 4650;
const MAKE_RULE: u32 = 3950;
const GRANT_RULE: u32 = 3960;
const REVISE_RULE: u32 = 3970;
const COPY_RULE: u32 = 3980;
const REVOKE_GRANT: u32 = 3990;

/// The first revision of rule `n` on checking at `priority`: legs whose
/// observation reports `name` as `text` take category `value`.
fn rule(n: u32, priority: u32, name: &str, text: &str, value: u32) -> RuleDefinitionV1 {
    RuleDefinitionV1 {
        id: fixture::id(n),
        revision: RevisionV1::first(fixture::id(n)),
        scope: RuleScopeV1::Account(fixture::id(CHECKING)),
        priority,
        predicate: vec![ReportedFieldV1 {
            name: name.into(),
            value: SourceValue::Known(text.into()),
        }],
        field: OrganizationFieldV1::Category,
        adopted_value: fixture::id(value),
    }
}

/// The rules journey: two checking legs whose source describes both as
/// "SYNTHETIC MARKET", and the owner's rule at priority 10 that puts the
/// first, whose memo reads "SYNTHETIC STALL", in "Synthetic dining". The
/// app reads the directory, both rules listings and the register. It makes
/// a rule at the same priority that puts "SYNTHETIC MARKET" legs in
/// "Synthetic groceries", which meets the owner's rule on the first leg,
/// grants it on checking, changes its value to "Synthetic household",
/// copies it at priority 20 and revokes the grant. It reads all three again
/// after each commit.
async fn rules_journey(path: &Path) -> Vec<Value> {
    let legs = [(STALL, -18, "2026-11-03"), (MARKET, -26, "2026-11-06")];
    let texts = legs.map(|(n, ..)| format!("synthetic movement {n}"));
    let evidence: Vec<RetainedEvidence> = (legs.iter().zip(&texts))
        .map(|(&(n, value, day), text)| RetainedEvidence {
            n,
            value,
            day,
            kind: ObservationKind::Movement,
            text,
        })
        .collect();
    let describe =
        |n: u32, observation: &mut currents_types::evidence::ObservationVersionV1, _: &mut _| {
            let memo = (n == STALL).then_some(("memo", "SYNTHETIC STALL"));
            for (name, text) in [("description", "SYNTHETIC MARKET")]
                .into_iter()
                .chain(memo)
            {
                observation.reported_fields.push(ReportedFieldV1 {
                    name: name.into(),
                    value: SourceValue::Known(text.into()),
                });
            }
        };
    let (mut f, _) =
        bootstrap_genesis(path, &evidence, describe, Arc::new(DomainPlanner), &[]).await;
    let (expense, flow) = (AccountClass::Expense, ControlRoleV1::ExpenseFlow);
    for (n, request) in (40_000..).zip([
        account(CHECKING, USD, "Synthetic checking", &[]),
        internal(DINING, USD, "Synthetic dining", expense, flow),
    ]) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    for (n, &(leg, dollars, day)) in (40_010..).zip(&legs) {
        submit(
            &mut f,
            n,
            OperationV1::AdoptActivity(spent(leg, dollars, day)),
        )
        .await;
    }
    let category = |n, text| definition(n, OrganizationKindV1::Category { parent: None }, text);
    let records = vec![
        category(GROCERY, "Synthetic groceries"),
        category(EATING_OUT, "Synthetic dining"),
        category(HOME, "Synthetic household"),
    ];
    let change = OrganizationChangeV1 {
        records,
        values: vec![],
    };
    submit(&mut f, 40_020, OperationV1::SetOrganization(change)).await;
    let stall = rule(STALL_RULE, 10, "memo", "SYNTHETIC STALL", EATING_OUT);
    submit(&mut f, 40_021, OperationV1::SetRule(stall)).await;

    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    f.host.helper.store(true, SeqCst);
    let mut pairs = vec![];
    // The app reads the directory, the rules and the grants at its head,
    // then the register.
    async fn read(f: &support::Fixture, pairs: &mut Vec<Value>) -> Value {
        let page = directory(f, pairs).await;
        let basis = read_basis(&page);
        for listing in [RulesListingV1::Rules, RulesListingV1::Grants] {
            let query = RulesQueryV1 {
                basis: basis.clone(),
                listing,
                page_cursor: None,
            };
            exchange(f, pairs, RequestV1::Query(QueryV1::QueryRules(query))).await;
        }
        exchange(f, pairs, register(basis)).await;
        page
    }
    // Each command commits.
    let commits = |pairs: &[Value]| {
        assert_eq!(
            pairs.last().unwrap()["response"]["value"]["state"],
            "Committed"
        );
    };
    let page = read(&f, &mut pairs).await;
    let made = rule(MARKET_RULE, 10, "description", "SYNTHETIC MARKET", GROCERY);
    let operation = OperationV1::SetRule(made.clone());
    command(&f, &mut pairs, &page, MAKE_RULE, operation).await;
    commits(&pairs);
    let preview = &pairs[pairs.len() - 2]["response"]["value"];
    assert_eq!(
        preview["conflicts"],
        json!([fixture::id::<LegId>(STALL + 101)])
    );
    let page = read(&f, &mut pairs).await;
    let grant = RuleGrantV1 {
        id: fixture::id(MARKET_GRANT),
        revision: RevisionV1::first(fixture::id(MARKET_GRANT)),
        rule_id: made.id,
        rule_version: 1,
        accounts: vec![fixture::id(CHECKING)],
        conditions: vec![],
        operation_kinds: vec![OrganizationFieldV1::Category],
    };
    let operation = OperationV1::SetRuleGrant(grant.clone());
    command(&f, &mut pairs, &page, GRANT_RULE, operation).await;
    commits(&pairs);
    let page = read(&f, &mut pairs).await;
    let revised = RuleDefinitionV1 {
        id: fixture::id(REVISED_RULE),
        revision: made.revision.after(made.id).unwrap(),
        adopted_value: fixture::id(HOME),
        ..made
    };
    let operation = OperationV1::SetRule(revised.clone());
    command(&f, &mut pairs, &page, REVISE_RULE, operation).await;
    commits(&pairs);
    let page = read(&f, &mut pairs).await;
    let copied = RuleDefinitionV1 {
        id: fixture::id(COPIED_RULE),
        revision: RevisionV1::first(fixture::id(COPIED_RULE)),
        priority: 20,
        ..revised
    };
    command(
        &f,
        &mut pairs,
        &page,
        COPY_RULE,
        OperationV1::SetRule(copied),
    )
    .await;
    commits(&pairs);
    let page = read(&f, &mut pairs).await;
    let revoked = RuleGrantV1 {
        id: fixture::id(REVOKED_GRANT),
        revision: grant.revision.after(grant.id).unwrap(),
        ..grant
    };
    let operation = OperationV1::SetRuleGrant(revoked);
    command(&f, &mut pairs, &page, REVOKE_GRANT, operation).await;
    commits(&pairs);
    read(&f, &mut pairs).await;
    pairs
}

/// The import journey's commands: the unrecorded setup and the import,
/// whose receipt ID follows its command ID.
const IMPORT_SETUP: u32 = 3860;
const IMPORT: u32 = 3870;

/// The connection ID of the source "synthetic", the only source name the
/// engine accepts: the UUID version 5 of that name in the namespace
/// `6f1d2c8e-4b7a-4e39-9a55-3c0e2d71b9a4`.
const SYNTHETIC: &str = "0e51f370-b039-5566-9cb3-605cc992ad1e";

/// The one-row synthetic CSV the app imports.
const IMPORT_CSV: &str =
    "original_id,amount,unit,effective,description\nsyn-1,-12.50,USD,2026-11-02,synthetic coffee\n";

/// The import journey on a dataset set up in New York with EUR and USD: the
/// app reads the directory and the import formats, stages the CSV in one
/// chunk, previews and submits its `PublishImport` as `SyntheticCsv`
/// parser version 1 in USD from source "synthetic", reads the directory
/// again and lists the unadopted rows.
async fn import_journey() -> Vec<Value> {
    let f = support::Fixture::with_planner(Arc::new(DomainPlanner)).await;
    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    f.host.helper.store(true, SeqCst);
    let (mut unrecorded, mut pairs) = (vec![], vec![]);
    let empty = directory(&f, &mut unrecorded).await;
    let setup = define(IMPORT_SETUP, "America/New_York");
    command(&f, &mut unrecorded, &empty, IMPORT_SETUP, setup).await;
    let set_up = directory(&f, &mut pairs).await;
    let basis = read_basis(&set_up);
    let formats = QueryV1::QueryImportFormats(ImportFormatsQueryV1 { basis });
    exchange(&f, &mut pairs, RequestV1::Query(formats)).await;
    let bytes = IMPORT_CSV.as_bytes();
    let file = Digest(Sha256::digest(bytes).into());
    let chunk = EvidenceChunkV1 {
        dataset_id: support::id(1000),
        file,
        length: Count(bytes.len() as u64),
        offset: Count(0),
        bytes: EvidenceBytesV1::new(bytes.to_vec()).unwrap(),
    };
    exchange(&f, &mut pairs, RequestV1::StageEvidence(chunk)).await;
    let publish = OperationV1::PublishImport(PublishImportV1 {
        staged_batch_digest: file,
        receipt: fixture::id(IMPORT + 1),
        checkpoint: SourceValue::Absent,
        staged: Some(StagedImportV1 {
            profile: ImportProfileV1::SyntheticCsv(RowProfileV1 {
                parser_version: "1".into(),
                unit: fixture::id(IMPORT_SETUP + 3),
            }),
            context: ImportContextV1 {
                source: SourceIdentityV1 {
                    source: "synthetic".into(),
                    connection_id: serde_json::from_value(json!(SYNTHETIC)).unwrap(),
                    device_id: None,
                },
                captured_at: serde_json::from_value(json!("2026-11-15T12:00:00Z")).unwrap(),
                coverage: vec![],
            },
        }),
    });
    command(&f, &mut pairs, &set_up, IMPORT, publish).await;
    let page = directory(&f, &mut pairs).await;
    let unadopted = QueryV1::QueryUnadopted(UnadoptedQueryV1 {
        basis: read_basis(&page),
        page_cursor: None,
    });
    exchange(&f, &mut pairs, RequestV1::Query(unadopted)).await;
    fix_drawn_ids(&mut pairs);
    pairs
}

/// Gives the answers fixed values where the owner draws at random: the
/// imported row's observation, parse product and facet IDs, which the last
/// answer lists, become records `IMPORT + 2` to `IMPORT + 4`, and each
/// preview's `closure_digest`, which covers them, becomes zeros. Requests
/// stay as sent.
fn fix_drawn_ids(pairs: &mut [Value]) {
    let row = &pairs.last().unwrap()["response"]["value"]["output"]["value"]["rows"][0];
    let drawn = [
        &row["observation"],
        &row["parse_product"],
        &row["facet"]["lineage_key"],
    ];
    let fixed: Vec<(Value, Value)> = (IMPORT + 2..)
        .zip(drawn)
        .map(|(n, id)| (id.clone(), json!(fixture::id::<RecordId>(n))))
        .collect();
    fn replace(value: &mut Value, fixed: &[(Value, Value)]) {
        match value {
            Value::Array(items) => items.iter_mut().for_each(|v| replace(v, fixed)),
            Value::Object(fields) => {
                for (name, field) in fields.iter_mut() {
                    if name == "closure_digest" {
                        *field = json!("0".repeat(64));
                    } else {
                        replace(field, fixed);
                    }
                }
            }
            _ => {
                if let Some((_, to)) = fixed.iter().find(|(from, _)| from == value) {
                    *value = to.clone();
                }
            }
        }
    }
    for pair in pairs {
        replace(&mut pair["response"], &fixed);
    }
}

/// The adoption journey's commands: the unrecorded setup, accounts and
/// import, then the adoption, its Undo and a refused adoption, whose new
/// record IDs follow their command IDs in the order the app draws them.
/// The import's rows are observations `ROWS` and `ROWS + 3`, each with its
/// parse product and facet next.
const ADOPTION_SETUP: u32 = 3880;
const ADOPTION_CHECKING: u32 = 3890;
const ADOPTION_DINING: u32 = 3895;
const ADOPTION_IMPORT: u32 = 3900;
const ROWS: u32 = 3902;
const ADOPT: u32 = 3910;
const UNDO: u32 = 3920;
const REVERSED: u32 = 3930;

/// The two-row synthetic CSV the adoption journey imports.
const ADOPTION_CSV: &str = "original_id,amount,unit,effective,description\n\
    syn-1,-12.50,USD,2026-11-02,synthetic coffee\n\
    syn-2,-40.00,USD,2026-11-05,synthetic groceries\n";

/// Sends the app's query `kind` with `fields` at `basis`, and answers its
/// output.
async fn query(
    f: &support::Fixture,
    pairs: &mut Vec<Value>,
    basis: &ReadBasis,
    kind: &str,
    mut fields: Value,
) -> Value {
    fields["basis"] = json!(basis);
    let request = json!({"kind": "Query", "value": {"kind": kind, "value": fields}});
    exchange(f, pairs, serde_json::from_value(request).unwrap()).await;
    pairs.last().unwrap()["response"]["value"]["output"]["value"].clone()
}

/// The app's `AdoptActivity` as command `n`, with records `n + 1` to
/// `n + 7`: `row`, an unadopted row, posted on account `account` against
/// `other` on its date, under the policies `dataset` names.
fn adoption(n: u32, row: &Value, dataset: &Value, account: u32, other: u32) -> OperationV1 {
    fn from<T: serde::de::DeserializeOwned>(value: &Value) -> T {
        serde_json::from_value(value.clone()).unwrap()
    }
    let binding = SourceFacetBindingV1 {
        observation: from(&row["observation"]),
        parse_product: from(&row["parse_product"]),
        facet: from(&row["facet"]["lineage_key"]),
        amount: from(&row["facet"]["amount"]["value"]),
    };
    let mut request = fixture::posted(binding, n + 1, other);
    let day: TemporalValue = from(&row["facet"]["temporal"]);
    let leg = &mut request.legs[0].leg;
    (leg.account_id, leg.effective, leg.posting) = (fixture::id(account), day.clone(), day.clone());
    request.interpretation.reason = "Owner adoption".into();
    request.governing_policy = from(&dataset["dataset_policy"]);
    let terms = request.terms_mut();
    (terms.bookkeeping_date, terms.date_policy) =
        (day.clone(), from(&dataset["date_conversion_policy"]));
    terms.postings[0].account_id = fixture::id(account);
    for posting in &mut terms.postings {
        (posting.effective, posting.posting) = (day.clone(), day.clone());
    }
    OperationV1::AdoptActivity(request)
}

/// The app's reads after the directory `page`: the dataset, every
/// unadopted row at the same basis, then checking's register when
/// `register` says so. Answers the dataset and the rows.
async fn rows(
    f: &support::Fixture,
    pairs: &mut Vec<Value>,
    page: &Value,
    register: bool,
) -> (Value, Value) {
    let basis = read_basis(page);
    let dataset = query(f, pairs, &basis, "QueryDataset", json!({})).await;
    let rows = query(
        f,
        pairs,
        &basis,
        "QueryUnadopted",
        json!({"page_cursor": null}),
    )
    .await;
    if register {
        let filter = json!({
            "listing": "Legs", "accounts": [fixture::id::<RecordId>(ADOPTION_CHECKING + 1)],
            "components": [], "parties": [], "categories": [], "tags": [], "page_cursor": null,
            "dates": {"start": null, "end": null, "basis": "Effective"}
        });
        query(f, pairs, &basis, "QueryHistory", json!({"filter": filter})).await;
    }
    (dataset, rows["rows"][0].clone())
}

/// Publishes `csv`, a synthetic CSV in `unit`, from "synthetic" as command
/// `n`, with receipt `n + 1`. Row `i` is observation `rows + 3 * i`, with
/// its parse product and facet next.
async fn import_csv(f: &mut support::Fixture, n: u32, rows: u32, csv: &str, unit: UnitDefinition) {
    let at = || serde_json::from_value(json!("2026-11-15T12:00:00Z")).unwrap();
    let count = u32::try_from(csv.lines().count() - 1).unwrap();
    let context = ImportContext {
        receipt_id: fixture::id(n + 1),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: serde_json::from_value(json!(SYNTHETIC)).unwrap(),
            device_id: None,
        },
        captured_at: at(),
        received_at: at(),
        coverage: vec![],
        row_ids: (0..count)
            .map(|i| ImportRowIds {
                observation: fixture::id(rows + 3 * i),
                product: fixture::id(rows + 1 + 3 * i),
                facet: fixture::id(rows + 2 + 3 * i),
            })
            .collect(),
    };
    let profile = ParserProfile {
        format: ImportFormat::SyntheticCsv,
        parser_version: "1".into(),
        unit,
    };
    let input = BoundedEvidence::new("rows.csv", csv.into(), context).unwrap();
    let capture = FileParser::parse(input, profile).unwrap();
    submit_import(f, n.into(), ImportEvidence::new(capture).unwrap()).await;
}

/// The adoption journey on a dataset set up in New York with EUR and USD,
/// with "Synthetic checking", an External USD asset, "Synthetic dining", an
/// internal `ExpenseFlow` account, and a published two-row `SyntheticCsv`.
/// The app reads the directory, the dataset and the unadopted rows, adopts
/// the first row on checking against dining, reads them again with
/// checking's register, undoes the adoption with a `Withdraw` and reads them
/// again. Last, the owner refuses an adoption of the first row on dining
/// against checking.
async fn adoption_journey() -> Vec<Value> {
    let mut f = support::Fixture::with_planner(Arc::new(DomainPlanner)).await;
    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    f.host.helper.store(true, SeqCst);
    let usd = ADOPTION_SETUP + 3;
    let checking = account(ADOPTION_CHECKING + 1, usd, "Synthetic checking", &[]);
    let (expense, flow) = (AccountClass::Expense, ControlRoleV1::ExpenseFlow);
    let dining = internal(ADOPTION_DINING + 1, usd, "Synthetic dining", expense, flow);
    for (n, operation) in [
        (ADOPTION_SETUP, define(ADOPTION_SETUP, "America/New_York")),
        (ADOPTION_CHECKING, OperationV1::SetAccountCatalog(checking)),
        (ADOPTION_DINING, OperationV1::SetAccountCatalog(dining)),
    ] {
        submit(&mut f, n.into(), operation).await;
    }
    let unit = currency(usd, "USD");
    import_csv(&mut f, ADOPTION_IMPORT, ROWS, ADOPTION_CSV, unit).await;
    let mut pairs = vec![];
    let page = directory(&f, &mut pairs).await;
    let (dataset, first) = rows(&f, &mut pairs, &page, false).await;
    let (on, against) = (ADOPTION_CHECKING + 1, ADOPTION_DINING + 1);
    let adopt = adoption(ADOPT, &first, &dataset, on, against);
    command(&f, &mut pairs, &page, ADOPT, adopt).await;
    let page = directory(&f, &mut pairs).await;
    rows(&f, &mut pairs, &page, true).await;
    let undo = OperationV1::CorrectRecognition(CorrectionRequestV1 {
        revision: fixture::id(UNDO + 1),
        correction: CorrectionV1 {
            active_recognition: fixture::id(ADOPT + 4),
            replacement: vec![],
            remapping: vec![],
            reason: "Undo adoption".into(),
        },
        change: CorrectionChangeV1::Withdraw,
    });
    command(&f, &mut pairs, &page, UNDO, undo).await;
    let page = directory(&f, &mut pairs).await;
    rows(&f, &mut pairs, &page, true).await;
    let reversed = adoption(REVERSED, &first, &dataset, against, on);
    command(&f, &mut pairs, &page, REVERSED, reversed).await;
    pairs
}

/// The loan journey's commands: the unrecorded setup, accounts and import,
/// then three loan payments, whose new record IDs follow their command IDs
/// in the order the app draws them. The import's rows are observations
/// `LOAN_ROWS`, `LOAN_ROWS + 3` and `LOAN_ROWS + 6`.
const LOAN_SETUP: u32 = 3940;
const LOAN_CHECKING: u32 = 3950;
const LOAN: u32 = 3955;
const LOAN_INTEREST: u32 = 3960;
const LOAN_FEES: u32 = 3965;
const LOAN_UNRESOLVED: u32 = 3970;
const LOAN_IMPORT: u32 = 3975;
const LOAN_ROWS: u32 = 3977;
const PAID: u32 = 3990;
const PART_UNKNOWN: u32 = 4005;
const OVERPAID: u32 = 4020;

/// The three 1,200-dollar payments the loan journey imports.
const LOAN_CSV: &str = "original_id,amount,unit,effective,description\n\
    loan-1,-1200.00,USD,2026-11-03,synthetic loan payment\n\
    loan-2,-1200.00,USD,2026-11-06,synthetic loan payment\n\
    loan-3,-1200.00,USD,2026-11-09,synthetic loan payment\n";

/// The app's `RecordLoanPayment` as command `n`, with records from `n + 1`
/// in the order the app draws them: `row`, an unadopted row, paid from
/// checking on the loan with `principal`, `interest` and `fee` in cents,
/// `None` when unknown, under the policies `dataset` names. With a portion
/// unknown, the rest of the payment posts to "Synthetic unresolved".
fn loan_payment(
    n: u32,
    row: &Value,
    dataset: &Value,
    (principal, interest, fee): (Option<i128>, Option<i128>, i128),
) -> OperationV1 {
    let mut last = n;
    let mut draw = || {
        last += 1;
        json!(fixture::id::<RecordId>(last))
    };
    let payment = &row["facet"]["amount"]["value"];
    let paid: Amount = serde_json::from_value(payment.clone()).unwrap();
    let money = |cents: i128| json!(Amount::new(cents, 2, paid.unit_id()).unwrap());
    let portion = |cents: Option<i128>| match cents {
        Some(cents) => json!({"state": "Known", "value": money(cents)}),
        None => json!({"state": "Unknown"}),
    };
    let account = |n: u32| json!(fixture::id::<RecordId>(n + 1));
    let (day, observation) = (&row["facet"]["temporal"], &row["observation"]);
    let facet = &row["facet"]["lineage_key"];
    let (id, event, cash) = (draw(), draw(), draw());
    let principal_leg = principal.filter(|&cents| cents != 0).map(|cents| {
        let leg = json!({
            "id": draw(), "event_id": event, "account_id": account(LOAN), "movement": money(cents),
            "allocations": [], "effective": day, "posting": day
        });
        json!({"leg": leg, "sources": []})
    });
    let (recognition, lineage) = (draw(), draw());
    let mut postings = vec![(account(LOAN_CHECKING), payment.clone())];
    for (on, cents) in [
        (LOAN, principal),
        (LOAN_INTEREST, interest),
        (LOAN_FEES, Some(fee)),
    ] {
        if let Some(cents) = cents.filter(|&cents| cents != 0) {
            postings.push((account(on), money(cents)));
        }
    }
    let unknown = principal.is_none() || interest.is_none();
    if unknown {
        let known = principal.unwrap_or(0) + interest.unwrap_or(0) + fee;
        let rest = -paid.coefficient_at(2).unwrap() - known;
        postings.push((account(LOAN_UNRESOLVED), money(rest)));
    }
    let postings: Vec<Value> = (postings.into_iter())
        .map(|(on, amount)| {
            json!({"id": draw(), "account_id": on, "amount": amount, "effective": day, "posting": day})
        })
        .collect();
    let mut legs = vec![cash.clone()];
    legs.extend(principal_leg.as_ref().map(|item| item["leg"]["id"].clone()));
    let cash = json!({
        "id": cash, "event_id": event, "account_id": account(LOAN_CHECKING), "movement": payment,
        "allocations": [{"observation": observation, "facet": facet, "amount": payment}],
        "effective": day, "posting": day
    });
    let source = json!({
        "observation": observation, "parse_product": row["parse_product"], "facet": facet,
        "amount": payment
    });
    let request = json!({
        "id": id, "loan": fixture::id::<RecordId>(LOAN + 2), "event": {"id": event, "legs": legs},
        "cash": {"leg": cash, "sources": [source]}, "principal_leg": principal_leg,
        "portions": {
            "principal": portion(principal),
            "interest": {"account": account(LOAN_INTEREST), "amount": portion(interest)},
            "fees": [{"account": account(LOAN_FEES), "amount": money(fee)}]
        },
        "unresolved_account": unknown.then(|| account(LOAN_UNRESOLVED)),
        "terms": {
            "recognition_id": recognition, "lineage": lineage, "postings": postings,
            "bookkeeping_date": day, "date_policy": dataset["date_conversion_policy"]
        },
        "interpretation": {
            "kind": "Interpretation", "authority": "Owner", "evidence": [observation],
            "reason": "Owner loan payment"
        },
        "governing_policy": dataset["dataset_policy"]
    });
    serde_json::from_value(json!({"kind": "RecordLoanPayment", "value": request})).unwrap()
}

/// The loan journey on a dataset set up in New York with EUR and USD, with
/// "Synthetic checking", an External USD asset, "Synthetic loan", an
/// External USD liability, "Synthetic interest" and "Synthetic loan fees",
/// `ExpenseFlow` accounts, "Synthetic unresolved", an `UnresolvedEquity`
/// account, and a published `SyntheticCsv` of three 1,200-dollar payments.
/// The app reads the directory, the dataset and the unadopted rows, and pays
/// the first row from checking as principal 1,000, interest 180 and fee 20.
/// It reads the directory, the rows and the positions again, pays the next
/// row as principal 1,000, unknown interest and fee 20, and reads them
/// again. Last, the owner refuses the third row as principal 1,200,
/// interest 0 and fee 20, which overpays it.
async fn loan_journey() -> Vec<Value> {
    let mut f = support::Fixture::with_planner(Arc::new(DomainPlanner)).await;
    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    f.host.helper.store(true, SeqCst);
    let usd = LOAN_SETUP + 3;
    let checking = account(LOAN_CHECKING + 1, usd, "Synthetic checking", &[]);
    let mut loan = account(LOAN + 1, usd, "Synthetic loan", &[]);
    (loan.catalog.account_class, loan.catalog.normal_sign) =
        (AccountClass::Liability, NormalSign::Credit);
    let (expense, flow) = (AccountClass::Expense, ControlRoleV1::ExpenseFlow);
    let interest = internal(LOAN_INTEREST + 1, usd, "Synthetic interest", expense, flow);
    let fees = internal(LOAN_FEES + 1, usd, "Synthetic loan fees", expense, flow);
    let (equity, role) = (AccountClass::Equity, ControlRoleV1::UnresolvedEquity);
    let mut unresolved = internal(
        LOAN_UNRESOLVED + 1,
        usd,
        "Synthetic unresolved",
        equity,
        role,
    );
    unresolved.catalog.normal_sign = NormalSign::Credit;
    submit(
        &mut f,
        LOAN_SETUP.into(),
        define(LOAN_SETUP, "America/New_York"),
    )
    .await;
    for (n, request) in [
        (LOAN_CHECKING, checking),
        (LOAN, loan),
        (LOAN_INTEREST, interest),
        (LOAN_FEES, fees),
        (LOAN_UNRESOLVED, unresolved),
    ] {
        submit(&mut f, n.into(), OperationV1::SetAccountCatalog(request)).await;
    }
    let unit = currency(usd, "USD");
    import_csv(&mut f, LOAN_IMPORT, LOAN_ROWS, LOAN_CSV, unit).await;
    let mut pairs = vec![];
    let mut page = directory(&f, &mut pairs).await;
    let (dataset, mut row) = rows(&f, &mut pairs, &page, false).await;
    for (n, portions) in [
        (PAID, (Some(100_000), Some(18_000), 2_000)),
        (PART_UNKNOWN, (Some(100_000), None, 2_000)),
    ] {
        let payment = loan_payment(n, &row, &dataset, portions);
        command(&f, &mut pairs, &page, n, payment).await;
        page = directory(&f, &mut pairs).await;
        row = rows(&f, &mut pairs, &page, false).await.1;
        exchange(&f, &mut pairs, positions(&read_basis(&page), &page)).await;
    }
    let overpaid = loan_payment(OVERPAID, &row, &dataset, (Some(120_000), Some(0), 2_000));
    command(&f, &mut pairs, &page, OVERPAID, overpaid).await;
    pairs
}

/// The forecast journey's records: the monthly rent on checking and the
/// monthly transfer from checking to savings, each with its legs next, the
/// spending assumption, the scenario that names all three, and the match of
/// December's rent. `SAVE` is the app's save of the 1-month run.
const RENT: u32 = 9700;
const TO_SAVINGS: u32 = 9710;
const SPENDING: u32 = 9720;
const PLAN: u32 = 9730;
const DECEMBER_MATCH: u32 = 9740;
const SAVE: u32 = 4200;
/// The forecast journey's observations: checking's posted balances on
/// 31 December and 31 January, and the rent paid on 15 December, which has
/// no posting date, and on 15 January. Movement `n`'s adoption is `n + 100`
/// with leg `n + 101`.
const DECEMBER: u32 = 4100;
const JANUARY: u32 = 4110;
const DECEMBER_RENT: u32 = 4120;
const JANUARY_RENT: u32 = 4130;

/// `dollars` as a nominal planning amount.
fn nominal(dollars: i128) -> Value {
    json!({"kind": "Nominal", "value": fixture::dollars(dollars)})
}

/// The owner's provenance of a planning record.
fn provenance() -> Value {
    json!({"kind": "Planning", "authority": "Owner", "evidence": [], "reason": "Synthetic plan"})
}

/// Commitment `n` of `kind` for `dollars` in New York, due monthly on
/// `day` from that day in December, with leg `n + 1 + i` of each
/// `(account, dollars)`.
fn monthly(n: u32, kind: &str, dollars: i128, day: u8, legs: &[(u32, i128)]) -> Value {
    use currents_planning::calendar::CalendarEngine;
    let (zone, tzif) = jiff_tzdb::get("America/New_York").unwrap();
    let calendar = CalendarEngine::new(zone, jiff_tzdb::VERSION, tzif).unwrap();
    let id = fixture::id::<RecordId>(n);
    let first = format!("2026-12-{day}");
    let same_day = json!({"kind": "SameDay", "value": {}});
    let legs: Vec<Value> = (n + 1..)
        .zip(legs)
        .map(|(leg, &(account, dollars))| {
            json!({
                "id": fixture::id::<RecordId>(leg), "account_id": fixture::id::<RecordId>(account),
                "amounts": nominal(dollars), "settlement": same_day
            })
        })
        .collect();
    json!({
        "id": id, "revision": {"identity": id, "version": 1, "prior": null},
        "series_generation": 1, "calendar_data": calendar.calendar_data(), "supersession": null,
        "kind": kind, "payment": null, "amounts": nominal(dollars), "legs": legs,
        "due_date": first, "settlement": same_day,
        "recurrence": {"kind": "Monthly", "value": {"interval": 1, "day": {"kind": "Day", "value": day}}},
        "start": first, "end": null, "exceptions": [], "provenance": provenance()
    })
}

/// The forecast journey on a New York dataset whose genesis holds the
/// observations above. December's rent is adopted on checking against
/// "Synthetic dining" with no posting date, and "Synthetic savings" has no
/// balance. The plan holds a rent of 1,200 dollars on the 15th, a transfer of
/// 100 to savings on the 20th, spending of 300 on checking in January and a
/// scenario of all three, and December's rent matches the rent's December
/// occurrence. On 1 January the app reads the directory and the listings,
/// runs one month and saves it, reads them again and runs 3 months, then
/// 12 months. After January's rent is adopted, on 1 February it reads them
/// again and compares the saved run.
async fn forecast_journey(path: &Path) -> Vec<Value> {
    use ObservationKind::{Balance, Movement};
    let observations = [
        (DECEMBER, 2_500, "2026-12-31", Balance),
        (JANUARY, 1_000, "2027-01-31", Balance),
        (DECEMBER_RENT, -1_200, "2026-12-15", Movement),
        (JANUARY_RENT, -1_200, "2027-01-15", Movement),
    ];
    let texts = observations.map(|(n, ..)| format!("synthetic observation {n}"));
    let evidence: Vec<RetainedEvidence> = (observations.iter().zip(&texts))
        .map(|(&(n, value, day, kind), text)| RetainedEvidence {
            n,
            value,
            day,
            kind,
            text,
        })
        .collect();
    let (mut f, _) = bootstrap_genesis_in(
        path,
        &evidence,
        |_, _, product| {
            if product.product.facets[0].kind == Balance {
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
    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    f.host.helper.store(true, SeqCst);
    let (expense, flow) = (AccountClass::Expense, ControlRoleV1::ExpenseFlow);
    let alias = [(102, "fixture-only")];
    for (n, request) in (40_000..).zip([
        account(CHECKING, USD, "Synthetic checking", &alias),
        account(SAVINGS, USD, "Synthetic savings", &[]),
        internal(DINING, USD, "Synthetic dining", expense, flow),
    ]) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    let mut paid = spent(DECEMBER_RENT, -1_200, "2026-12-15");
    let unknown = json!({"kind": "Unknown", "original_text": "not yet posted"});
    paid.legs[0].leg.posting = serde_json::from_value(unknown).unwrap();
    submit(&mut f, 40_010, OperationV1::AdoptActivity(paid)).await;
    let id = |n: u32| json!(fixture::id::<RecordId>(n));
    let first = |n: u32| json!({"identity": id(n), "version": 1, "prior": null});
    let spending = json!({
        "id": id(SPENDING), "revision": first(SPENDING), "account": id(CHECKING), "category": null,
        "dates": {"start": "2027-01-01", "end": "2027-01-31", "basis": "Effective"},
        "exclusions": [], "amounts": nominal(-300), "provenance": provenance()
    });
    let head = f.service.head().unwrap();
    let plan = json!({
        "id": id(PLAN), "revision": first(PLAN),
        "basis": read_basis_on(&json!({"through_commit": head}), "2026-12-31"),
        "commitments": [id(RENT), id(TO_SAVINGS)], "assumptions": [id(SPENDING)]
    });
    let matched = json!({
        "id": id(DECEMBER_MATCH),
        "occurrence": {"commitment_id": id(RENT), "series_generation": 1, "ordinal": "0"},
        "planned_leg": id(RENT + 1), "economic_leg": id(DECEMBER_RENT + 101),
        "allocation_version": 1, "amount": fixture::amount(-1_200), "inclusion": "Unknown",
        "pending": false
    });
    let rent = monthly(RENT, "Expense", 1_200, 15, &[(CHECKING, -1_200)]);
    let legs = [(CHECKING, -100), (SAVINGS, 100)];
    let transfer = monthly(TO_SAVINGS, "Transfer", 100, 20, &legs);
    for (n, (kind, value)) in (40_020..).zip([
        ("SetCommitment", rent),
        ("SetCommitment", transfer),
        ("SetForecastAssumption", spending),
        ("SetScenario", plan),
        ("SetOccurrenceMatch", matched),
    ]) {
        let operation = serde_json::from_value(json!({"kind": kind, "value": value}));
        submit(&mut f, n, operation.unwrap()).await;
    }

    let mut pairs = vec![];
    let mut page = directory(&f, &mut pairs).await;
    let mut basis = read_basis_on(&page, "2027-01-01");
    planning(&f, &mut pairs, &basis).await;
    let one = run(&f, &mut pairs, &basis, 1).await;
    let save = OperationV1::SaveForecast(serde_json::from_value(one.clone()).unwrap());
    command(&f, &mut pairs, &page, SAVE, save).await;
    page = directory(&f, &mut pairs).await;
    basis = read_basis_on(&page, "2027-01-01");
    planning(&f, &mut pairs, &basis).await;
    run(&f, &mut pairs, &basis, 3).await;
    run(&f, &mut pairs, &basis, 12).await;
    let paid = OperationV1::AdoptActivity(spent(JANUARY_RENT, -1_200, "2027-01-15"));
    submit(&mut f, 40_040, paid).await;
    page = directory(&f, &mut pairs).await;
    basis = read_basis_on(&page, "2027-02-01");
    planning(&f, &mut pairs, &basis).await;
    let compare = json!({"run": one["id"]});
    query(&f, &mut pairs, &basis, "CompareForecast", compare).await;
    pairs
}

/// The app's four planning listings at `basis`, each one page.
async fn planning(f: &support::Fixture, pairs: &mut Vec<Value>, basis: &ReadBasis) {
    for listing in ["Scenarios", "Commitments", "Assumptions", "Runs"] {
        let fields = json!({"listing": listing, "page_cursor": null});
        query(f, pairs, basis, "QueryPlanning", fields).await;
    }
}

/// The app's `RunForecast` at `basis` of the scenario from 1 January for
/// `months`, which names each listed commitment and assumption version.
/// Answers the run.
async fn run(f: &support::Fixture, pairs: &mut Vec<Value>, basis: &ReadBasis, months: u8) -> Value {
    let version = |n: u32| json!({"identity": fixture::id::<RecordId>(n), "version": 1});
    let fields = json!({
        "start": "2027-01-01", "months": months, "scenario": fixture::id::<RecordId>(PLAN),
        "commitment_versions": [version(RENT), version(TO_SAVINGS)],
        "assumption_versions": [version(SPENDING)]
    });
    query(f, pairs, basis, "RunForecast", fields).await
}

/// The planning journey's commands: the unrecorded setup, checking and
/// "Synthetic groceries", then the app's new commitment, its raise, its
/// refused end, the assumption, the scenario, the assumption's raise and the
/// refused overlapping assumption. Each app command's new record IDs follow
/// its own ID in the order the app draws them.
const PLANNING_SETUP: u32 = 4400;
const PLANNING_CHECKING: u32 = 4410;
const PLANNING_GROCERIES: u32 = 4420;
const COMMIT: u32 = 4430;
const RAISE: u32 = 4440;
const ENDED: u32 = 4450;
const ASSUME: u32 = 4460;
const SCENARIO: u32 = 4470;
const REASSUME: u32 = 4480;
const OVERLAP: u32 = 4490;

/// The app's reads before each planning command: the directory, then the
/// dataset and the four planning listings at its head. Answers the
/// directory page and the dataset.
async fn plan_reads(f: &support::Fixture, pairs: &mut Vec<Value>) -> (Value, Value) {
    let page = directory(f, pairs).await;
    let basis = read_basis(&page);
    let dataset = query(f, pairs, &basis, "QueryDataset", json!({})).await;
    planning(f, pairs, &basis).await;
    (page, dataset)
}

/// The planning journey on a dataset set up in New York with EUR and USD,
/// "Synthetic checking" and the category "Synthetic groceries". The app
/// makes a monthly expense of 1,500.00 USD on checking, due on the 1st from
/// 1 January 2027, raises it to 1,550.00 and then ends it before its start,
/// which the owner refuses at `end`. It adds spending of 600.00 USD a month
/// on checking for groceries from 1 January and a scenario of both, raises
/// the spending to 650.00, and then adds groceries spending from 1 February,
/// which overlaps and the owner refuses at `dates`.
async fn planning_journey() -> Vec<Value> {
    let mut f = support::Fixture::with_planner(Arc::new(DomainPlanner)).await;
    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    f.host.helper.store(true, SeqCst);
    let usd = PLANNING_SETUP + 3;
    let setup = define(PLANNING_SETUP, "America/New_York");
    submit(&mut f, PLANNING_SETUP.into(), setup).await;
    let checking = account(PLANNING_CHECKING + 1, usd, "Synthetic checking", &[]);
    let catalog = OperationV1::SetAccountCatalog(checking);
    submit(&mut f, PLANNING_CHECKING.into(), catalog).await;
    let category = OrganizationKindV1::Category { parent: None };
    let groceries = definition(PLANNING_GROCERIES + 1, category, "Synthetic groceries");
    let organize = OperationV1::SetOrganization(OrganizationChangeV1 {
        records: vec![groceries],
        values: vec![],
    });
    submit(&mut f, PLANNING_GROCERIES.into(), organize).await;

    let id = |n: u32| json!(fixture::id::<RecordId>(n));
    let first = |n: u32| json!({"identity": id(n), "version": 1, "prior": null});
    let nominal = |cents: i128| {
        let money = Amount::new(cents, 2, fixture::id(usd)).unwrap();
        json!({"kind": "Nominal", "value": money})
    };
    let set = |kind: &str, value: &Value| {
        serde_json::from_value(json!({"kind": kind, "value": value})).unwrap()
    };
    let provenance =
        json!({"kind": "Planning", "authority": "Owner", "evidence": [], "reason": "Owner plan"});
    let same_day = json!({"kind": "SameDay", "value": {}});
    let leg = json!({
        "id": id(COMMIT + 2), "account_id": id(PLANNING_CHECKING + 1),
        "amounts": nominal(-150_000), "settlement": same_day
    });
    let mut pairs = vec![];
    let (mut page, dataset) = plan_reads(&f, &mut pairs).await;
    let mut commitment = json!({
        "id": id(COMMIT + 1), "revision": first(COMMIT + 1), "series_generation": 1,
        "calendar_data": dataset["definition"]["household_calendar"], "supersession": null,
        "kind": "Expense", "payment": null, "amounts": nominal(150_000), "legs": [leg],
        "due_date": "2027-01-01", "settlement": same_day,
        "recurrence": {"kind": "Monthly", "value": {"interval": 1, "day": {"kind": "Day", "value": 1}}},
        "start": "2027-01-01", "end": null, "exceptions": [], "provenance": provenance
    });
    let make = set("SetCommitment", &commitment);
    command(&f, &mut pairs, &page, COMMIT, make).await;
    page = plan_reads(&f, &mut pairs).await.0;
    // Each revision is a new record that names the listed one as prior.
    for (n, prior, version) in [(RAISE, COMMIT, 2), (ENDED, RAISE, 3)] {
        commitment["id"] = id(n + 1);
        let (identity, prior) = (id(COMMIT + 1), id(prior + 1));
        commitment["revision"] = json!({"identity": identity, "version": version, "prior": prior});
        if n == RAISE {
            commitment["amounts"] = nominal(155_000);
            commitment["legs"][0]["amounts"] = nominal(-155_000);
        } else {
            commitment["end"] = json!("2026-12-31");
        }
        command(&f, &mut pairs, &page, n, set("SetCommitment", &commitment)).await;
        if n == RAISE {
            page = plan_reads(&f, &mut pairs).await.0;
        }
    }
    assert_eq!(pairs.last().unwrap()["response"]["value"]["field"], "end");
    let mut assumption = json!({
        "id": id(ASSUME + 1), "revision": first(ASSUME + 1), "account": id(PLANNING_CHECKING + 1),
        "category": id(PLANNING_GROCERIES + 1),
        "dates": {"start": "2027-01-01", "end": null, "basis": "Effective"}, "exclusions": [],
        "amounts": nominal(-60_000), "provenance": provenance
    });
    let assume = set("SetForecastAssumption", &assumption);
    command(&f, &mut pairs, &page, ASSUME, assume).await;
    page = plan_reads(&f, &mut pairs).await.0;
    let scenario = json!({
        "id": id(SCENARIO + 1), "revision": first(SCENARIO + 1), "basis": read_basis(&page),
        "commitments": [id(COMMIT + 1)], "assumptions": [id(ASSUME + 1)]
    });
    let plan = set("SetScenario", &scenario);
    command(&f, &mut pairs, &page, SCENARIO, plan).await;
    page = plan_reads(&f, &mut pairs).await.0;
    assumption["id"] = id(REASSUME + 1);
    // The raise names the listed revision, the first, as prior.
    let listed = id(ASSUME + 1);
    assumption["revision"] = json!({"identity": listed, "version": 2, "prior": listed});
    assumption["amounts"] = nominal(-65_000);
    let reassume = set("SetForecastAssumption", &assumption);
    command(&f, &mut pairs, &page, REASSUME, reassume).await;
    page = plan_reads(&f, &mut pairs).await.0;
    assumption["id"] = id(OVERLAP + 1);
    assumption["revision"] = first(OVERLAP + 1);
    assumption["dates"]["start"] = json!("2027-02-01");
    let overlap = set("SetForecastAssumption", &assumption);
    command(&f, &mut pairs, &page, OVERLAP, overlap).await;
    assert_eq!(pairs.last().unwrap()["response"]["value"]["field"], "dates");
    pairs
}

/// The account revisions journey's commands: the unrecorded setup,
/// accounts, import and adoption, the app's rename and close, another
/// client's unrecorded rename and the app's refused rename. Each new record
/// ID follows its command ID in the order the app draws them.
const REVISIONS_SETUP: u32 = 4200;
const REVISIONS_CHECKING: u32 = 4210;
const REVISIONS_DINING: u32 = 4215;
const REVISIONS_IMPORT: u32 = 4220;
const REVISIONS_ROWS: u32 = 4222;
const REVISIONS_ADOPT: u32 = 4230;
const RENAME: u32 = 4240;
const CLOSE: u32 = 4250;
const OTHER_RENAME: u32 = 4260;
const STALE_RENAME: u32 = 4270;

/// The app's catalog query at the basis of the directory `page`, and its
/// answer's page.
async fn catalog(f: &support::Fixture, pairs: &mut Vec<Value>, page: &Value) -> Value {
    let basis = read_basis(page);
    query(
        f,
        pairs,
        &basis,
        "QueryCatalog",
        json!({"page_cursor": null}),
    )
    .await
}

/// The account revisions journey on a dataset set up in New York with EUR
/// and USD, with "Synthetic checking", an External USD asset with one
/// alias, "Synthetic dining", an internal `ExpenseFlow` account, and one
/// imported row adopted on checking against dining. The app reads the
/// directory and the catalog, renames checking to "Synthetic joint
/// checking", reads both again, closes it, reads both again and reads
/// checking's register. Another client then renames checking, and the app
/// reads the directory, sends a rename that names the catalog revision it
/// read before, which the owner refuses on `prior_revision`, and reads the
/// catalog again.
async fn account_revisions_journey() -> Vec<Value> {
    let mut f = support::Fixture::with_planner(Arc::new(DomainPlanner)).await;
    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    f.host.helper.store(true, SeqCst);
    let usd = REVISIONS_SETUP + 3;
    let (checking, dining) = (REVISIONS_CHECKING + 1, REVISIONS_DINING + 1);
    let created = account(checking, usd, "Synthetic checking", &[(4290, "checking-1")]);
    let (expense, flow) = (AccountClass::Expense, ControlRoleV1::ExpenseFlow);
    let expenses = internal(dining, usd, "Synthetic dining", expense, flow);
    for (n, operation) in [
        (REVISIONS_SETUP, define(REVISIONS_SETUP, "America/New_York")),
        (REVISIONS_CHECKING, OperationV1::SetAccountCatalog(created)),
        (REVISIONS_DINING, OperationV1::SetAccountCatalog(expenses)),
    ] {
        submit(&mut f, n.into(), operation).await;
    }
    let at = || serde_json::from_value(json!("2026-11-15T12:00:00Z")).unwrap();
    let context = ImportContext {
        receipt_id: fixture::id(REVISIONS_IMPORT + 1),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: serde_json::from_value(json!(SYNTHETIC)).unwrap(),
            device_id: None,
        },
        captured_at: at(),
        received_at: at(),
        coverage: vec![],
        row_ids: vec![ImportRowIds {
            observation: fixture::id(REVISIONS_ROWS),
            product: fixture::id(REVISIONS_ROWS + 1),
            facet: fixture::id(REVISIONS_ROWS + 2),
        }],
    };
    let profile = ParserProfile {
        format: ImportFormat::SyntheticCsv,
        parser_version: "1".into(),
        unit: currency(usd, "USD"),
    };
    let input = BoundedEvidence::new("rows.csv", IMPORT_CSV.into(), context).unwrap();
    let capture = FileParser::parse(input, profile).unwrap();
    submit_import(
        &mut f,
        REVISIONS_IMPORT.into(),
        ImportEvidence::new(capture).unwrap(),
    )
    .await;
    let mut unrecorded = vec![];
    let page = directory(&f, &mut unrecorded).await;
    let (dataset, row) = rows(&f, &mut unrecorded, &page, false).await;
    let adopt = adoption(REVISIONS_ADOPT, &row, &dataset, checking, dining);
    submit(&mut f, REVISIONS_ADOPT.into(), adopt).await;

    let mut pairs = vec![];
    // A revision of checking's catalog entry in `entries` as command `n`:
    // `change` gives the new catalog fields.
    let revise = |n: u32, entries: &Value, change: Value| {
        let entry = (entries["entries"].as_array().unwrap().iter())
            .find(|entry| {
                entry["catalog"]["account_id"] == json!(fixture::id::<RecordId>(checking))
            })
            .unwrap();
        let mut catalog = entry["catalog"].clone();
        for (field, value) in change.as_object().unwrap() {
            catalog[field] = value.clone();
        }
        let request = json!({
            "revision_id": fixture::id::<RecordId>(n + 1), "prior_revision": entry["revision"],
            "catalog": catalog, "ownership": entry["ownership"], "origin": entry["origin"],
            "overlaps": []
        });
        OperationV1::SetAccountCatalog(serde_json::from_value(request).unwrap())
    };
    let page = directory(&f, &mut pairs).await;
    let read = catalog(&f, &mut pairs, &page).await;
    let rename = revise(
        RENAME,
        &read,
        json!({"display_name": "Synthetic joint checking"}),
    );
    command(&f, &mut pairs, &page, RENAME, rename).await;
    let page = directory(&f, &mut pairs).await;
    let read = catalog(&f, &mut pairs, &page).await;
    let close = revise(CLOSE, &read, json!({"lifecycle": "Closed"}));
    command(&f, &mut pairs, &page, CLOSE, close).await;
    let page = directory(&f, &mut pairs).await;
    let read = catalog(&f, &mut pairs, &page).await;
    let filter = json!({
        "listing": "Legs", "accounts": [fixture::id::<RecordId>(checking)],
        "components": [], "parties": [], "categories": [], "tags": [], "page_cursor": null,
        "dates": {"start": null, "end": null, "basis": "Effective"}
    });
    query(
        &f,
        &mut pairs,
        &read_basis(&page),
        "QueryHistory",
        json!({"filter": filter}),
    )
    .await;
    let other = revise(
        OTHER_RENAME,
        &read,
        json!({"display_name": "Synthetic old checking"}),
    );
    submit(&mut f, OTHER_RENAME.into(), other).await;
    let page = directory(&f, &mut pairs).await;
    let stale = revise(
        STALE_RENAME,
        &read,
        json!({"display_name": "Synthetic shared checking"}),
    );
    command(&f, &mut pairs, &page, STALE_RENAME, stale).await;
    catalog(&f, &mut pairs, &page).await;
    pairs
}

/// The manual journey's commands: the unrecorded setup, house and car loan,
/// then the house's appraisal, its correction and a value of unknown share,
/// and the car loan's payoff quote and its correction, each with its
/// observation ID next. The house's component is `HOUSE + 2` and the car
/// loan's `CAR_LOAN + 2`.
const MANUAL_SETUP: u32 = 4500;
const HOUSE: u32 = 4510;
const APPRAISAL: u32 = 4520;
const REAPPRAISAL: u32 = 4530;
const UNKNOWN_SHARE: u32 = 4540;
const CAR_LOAN: u32 = 4550;
const PAYOFF: u32 = 4560;
const REPAYOFF: u32 = 4570;

/// The app's `RecordManualPosition` as command `n`, with observation
/// `n + 1`: `cents` on `component` as of `day` by `method` with `share`,
/// replacing command `prior`'s observation when it names one.
fn manual_value(
    n: u32,
    prior: Option<u32>,
    component: u32,
    (cents, day, method): (i128, &str, &str),
    share: SourceValue<Fraction>,
) -> OperationV1 {
    OperationV1::RecordManualPosition(ManualPositionV1 {
        id: fixture::id(n + 1),
        prior_observation: prior.map(|prior| fixture::id(prior + 1)),
        component: fixture::id(component),
        amount: Amount::new(cents, 2, fixture::id(MANUAL_SETUP + 3)).unwrap(),
        as_of: fixture::date(day),
        method: method.into(),
        evidence: vec![],
        ownership_share: share,
    })
}

/// The app's read of `component`'s values at `basis`.
async fn manual_values(
    f: &support::Fixture,
    pairs: &mut Vec<Value>,
    component: u32,
    basis: &ReadBasis,
) {
    let filter = json!({
        "listing": "ManualObservations", "accounts": [],
        "components": [fixture::id::<RecordId>(component)], "parties": [], "categories": [],
        "tags": [], "page_cursor": null, "dates": {"start": null, "end": null, "basis": "Effective"}
    });
    query(f, pairs, basis, "QueryHistory", json!({"filter": filter})).await;
}

/// The manual journey on a dataset set up in New York with EUR and USD,
/// with "Synthetic house", an External USD asset the household owns half
/// of, and "Synthetic car loan", an External USD liability it owns in full.
/// The app reads the directory and the house's values, records 450,000.00
/// as of 1 November by "Synthetic appraisal" with share 1/2, and reads them
/// again. It corrects that value to 440,000.00, reads them again and reads
/// them at the basis before the correction. It records 445,000.00 as of
/// 10 November by "Synthetic estimate" with an unknown share, and reads
/// them again. Last, it reads the car loan's values, records 12,000.00 as
/// of 1 November by "Synthetic payoff quote" with share 1, corrects it to
/// 11,800.00, and reads them at each step and at the basis before the
/// correction.
async fn manual_journey() -> Vec<Value> {
    let mut f = support::Fixture::with_planner(Arc::new(DomainPlanner)).await;
    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    f.host.helper.store(true, SeqCst);
    let half = Fraction::new(1, 2).unwrap();
    let mut house = account(HOUSE + 1, MANUAL_SETUP + 3, "Synthetic house", &[]);
    house.ownership.share = half;
    let mut loan = account(CAR_LOAN + 1, MANUAL_SETUP + 3, "Synthetic car loan", &[]);
    loan.catalog.account_class = AccountClass::Liability;
    loan.catalog.normal_sign = NormalSign::Credit;
    let setup = define(MANUAL_SETUP, "America/New_York");
    submit(&mut f, MANUAL_SETUP.into(), setup).await;
    submit(&mut f, HOUSE.into(), OperationV1::SetAccountCatalog(house)).await;
    submit(
        &mut f,
        CAR_LOAN.into(),
        OperationV1::SetAccountCatalog(loan),
    )
    .await;
    let mut pairs = vec![];
    let home = HOUSE + 2;
    let page = directory(&f, &mut pairs).await;
    manual_values(&f, &mut pairs, home, &read_basis(&page)).await;
    let appraisal = (45_000_000, "2026-11-01", "Synthetic appraisal");
    let first = manual_value(APPRAISAL, None, home, appraisal, SourceValue::Known(half));
    command(&f, &mut pairs, &page, APPRAISAL, first).await;
    let page = directory(&f, &mut pairs).await;
    let appraised = read_basis(&page);
    manual_values(&f, &mut pairs, home, &appraised).await;
    let corrected = (44_000_000, "2026-11-01", "Synthetic appraisal");
    let correction = manual_value(
        REAPPRAISAL,
        Some(APPRAISAL),
        home,
        corrected,
        SourceValue::Known(half),
    );
    command(&f, &mut pairs, &page, REAPPRAISAL, correction).await;
    let page = directory(&f, &mut pairs).await;
    manual_values(&f, &mut pairs, home, &read_basis(&page)).await;
    manual_values(&f, &mut pairs, home, &appraised).await;
    let estimate = (44_500_000, "2026-11-10", "Synthetic estimate");
    let unknown = manual_value(UNKNOWN_SHARE, None, home, estimate, SourceValue::Unknown);
    command(&f, &mut pairs, &page, UNKNOWN_SHARE, unknown).await;
    let page = directory(&f, &mut pairs).await;
    manual_values(&f, &mut pairs, home, &read_basis(&page)).await;

    let (debt, full) = (CAR_LOAN + 2, SourceValue::Known(Fraction::ONE));
    manual_values(&f, &mut pairs, debt, &read_basis(&page)).await;
    let quote = (1_200_000, "2026-11-01", "Synthetic payoff quote");
    let first = manual_value(PAYOFF, None, debt, quote, full.clone());
    command(&f, &mut pairs, &page, PAYOFF, first).await;
    let page = directory(&f, &mut pairs).await;
    let quoted = read_basis(&page);
    manual_values(&f, &mut pairs, debt, &quoted).await;
    let requote = (1_180_000, "2026-11-01", "Synthetic payoff quote");
    let correction = manual_value(REPAYOFF, Some(PAYOFF), debt, requote, full);
    command(&f, &mut pairs, &page, REPAYOFF, correction).await;
    let page = directory(&f, &mut pairs).await;
    manual_values(&f, &mut pairs, debt, &read_basis(&page)).await;
    manual_values(&f, &mut pairs, debt, &quoted).await;
    pairs
}

/// The reconciliation journey's balances: observation `n` reports the
/// dollars `value` on checking at the end of `day` as a posted balance from
/// `STATEMENTS`, with parse product `n + 1` and receipt `n + 2`.
const STATEMENTS: u32 = 804;
const OPENING_BALANCE: u32 = 4100;
const OCTOBER_BALANCE: u32 = 4110;
const NOVEMBER_BALANCE: u32 = 4120;
/// Its opening adoption, from `OPENING_BALANCE` against `OPENING_EQUITY`,
/// and the opening's segment.
const OPENING_EQUITY: u32 = 4150;
const OPENING_ADOPTION: u32 = 4160;
const OPENING_SEGMENT: u32 = 4170;
/// Its commands: the unrecorded older October claim, then the app's
/// November claim and its confirmation, and its October claim and its
/// dispute.
const OLDER_CLAIM: u32 = 4180;
const NOVEMBER_CLAIM: u32 = 4190;
const CONFIRM: u32 = 4191;
const OCTOBER_CLAIM: u32 = 4192;
const DISPUTE: u32 = 4193;

/// The basis the reconciliation journey's app sends on 15 December at noon
/// UTC, with an effective scope that ends on `end` and the commit `page`
/// names.
fn reconcile_basis(page: &Value, end: &str) -> ReadBasis {
    let mut basis = json!(read_basis(page));
    basis["effective_scope"]["end"] = json!(end);
    basis["evaluation_instant"] = json!("2026-12-15T12:00:00Z");
    serde_json::from_value(basis).unwrap()
}

/// The app's Balance claim on checking through `end`, against the statement
/// balance `statement`, at `basis`.
fn balance_claim(basis: &ReadBasis, end: &str, statement: u32) -> OperationV1 {
    let request = json!({
        "kind": "Balance", "scope": {"accounts": [fixture::id::<RecordId>(10)], "components": []},
        "cutoffs": {"start": null, "end": end, "basis": "Effective"},
        "evidence": [fixture::id::<RecordId>(statement)], "exclusions": [], "basis": basis
    });
    serde_json::from_value(json!({"kind": "EvaluateReconciliation", "value": request})).unwrap()
}

/// The app's reads after a commit: the directory, then checking's claims at
/// its head on 15 December. Answers the directory page and the claims.
async fn claims(f: &support::Fixture, pairs: &mut Vec<Value>) -> (Value, Value) {
    let page = directory(f, pairs).await;
    let basis = reconcile_basis(&page, "2026-12-15");
    let fields = json!({"accounts": [fixture::id::<RecordId>(10)], "page_cursor": null});
    let claims = query(f, pairs, &basis, "QueryClaims", fields).await;
    (page, claims)
}

/// The reconciliation journey on a dataset with "Synthetic checking", an
/// External USD asset whose posted balances from `STATEMENTS` report 1,000
/// dollars on 30 September, 1,020 on 31 October and 1,000 on 30 November,
/// and an opening of 1,000 adopted from the first against an
/// `OpeningEquity` account. An older October claim, recorded before the
/// journey, finds a 20-dollar difference. The app reads the directory and
/// checking's claims, reads checking's position through 30 November,
/// evaluates a Balance claim on its statement and confirms it, then reads
/// the position through 31 October, evaluates a claim on that statement
/// and disputes it, reading the directory and the claims after each
/// commit.
async fn reconciliation_journey(path: &Path) -> Vec<Value> {
    let balances = [
        (OPENING_BALANCE, 1_000, "2026-09-30"),
        (OCTOBER_BALANCE, 1_020, "2026-10-31"),
        (NOVEMBER_BALANCE, 1_000, "2026-11-30"),
    ];
    let evidence: Vec<RetainedEvidence> = (balances.iter())
        .map(|&(n, value, day)| RetainedEvidence {
            n,
            value,
            day,
            kind: ObservationKind::Balance,
            text: "synthetic statement balance",
        })
        .collect();
    let (mut f, _) = bootstrap_genesis(
        path,
        &evidence,
        |_, observation, product| {
            observation.source.connection_id = fixture::id(STATEMENTS);
            observation.original_ids = vec!["checking-1".into()];
            product.balance_kinds[0].kind = BalanceKindV1::Posted;
        },
        Arc::new(DomainPlanner),
        &[],
    )
    .await;
    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    f.host.helper.store(true, SeqCst);
    let checking = account(10, USD, "Synthetic checking", &[(STATEMENTS, "checking-1")]);
    let (equity, role) = (AccountClass::Equity, ControlRoleV1::OpeningEquity);
    let mut opening_equity = internal(
        OPENING_EQUITY,
        USD,
        "Synthetic opening equity",
        equity,
        role,
    );
    opening_equity.catalog.normal_sign = NormalSign::Credit;
    for (n, request) in [(40_000, checking), (40_001, opening_equity)] {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    let binding = SourceFacetBindingV1 {
        observation: fixture::id(OPENING_BALANCE),
        parse_product: fixture::id(OPENING_BALANCE + 1),
        facet: fixture::id(900),
        amount: fixture::amount(1_000),
    };
    let day = fixture::date("2026-09-30");
    let mut opening = fixture::posted(binding.clone(), OPENING_ADOPTION, OPENING_EQUITY);
    for item in &mut opening.legs {
        (item.leg.effective, item.leg.posting) = (day.clone(), day.clone());
    }
    let terms = opening.terms_mut();
    terms.bookkeeping_date = day.clone();
    for posting in &mut terms.postings {
        (posting.effective, posting.posting) = (day.clone(), day.clone());
    }
    opening.set_opening(OpeningBasisV1 {
        segment_id: fixture::id(OPENING_SEGMENT),
        component_id: fixture::id(11),
        amount: binding.amount,
        cutoff: day,
        evidence: binding,
        included_activity: vec![],
    });
    submit(&mut f, 40_002, OperationV1::AdoptActivity(opening)).await;
    let head = json!({"through_commit": f.service.head().unwrap()});
    let older = reconcile_basis(&head, "2026-10-31");
    let older = balance_claim(&older, "2026-10-31", OCTOBER_BALANCE);
    submit(&mut f, OLDER_CLAIM.into(), older).await;

    let mut pairs = vec![];
    let (mut page, _) = claims(&f, &mut pairs).await;
    for (end, statement, n, decide) in [
        ("2026-11-30", NOVEMBER_BALANCE, NOVEMBER_CLAIM, CONFIRM),
        ("2026-10-31", OCTOBER_BALANCE, OCTOBER_CLAIM, DISPUTE),
    ] {
        // The app reads checking's position through `end` and evaluates at
        // its basis.
        let basis = reconcile_basis(&page, end);
        let scope = json!({"scope": {"accounts": [], "components": [fixture::id::<RecordId>(11)]}});
        query(&f, &mut pairs, &basis, "QueryPosition", scope).await;
        let evaluate = balance_claim(&basis, end, statement);
        command(&f, &mut pairs, &page, n, evaluate).await;
        // The app opens the claim the preview writes.
        let preview = &pairs[pairs.len() - 2]["response"]["value"];
        let written = preview["effects"]["records"][0].clone();
        let (next, read) = claims(&f, &mut pairs).await;
        let mut on = read["claims"].as_array().unwrap().iter();
        let claim = &on.find(|read| read["claim"]["id"] == written).unwrap()["claim"];
        let mut decision = json!({"claim": claim["id"], "digest": claim["dependency_digest"]});
        let kind = if decide == CONFIRM {
            "ConfirmReconciliation"
        } else {
            decision["reason"] = json!("The October statement counts a deposit twice");
            "DisputeReconciliation"
        };
        let decision = serde_json::from_value(json!({"kind": kind, "value": decision})).unwrap();
        command(&f, &mut pairs, &next, decide, decision).await;
        page = claims(&f, &mut pairs).await.0;
    }
    pairs
}

/// The investments journey's accounts beside the investment support's
/// cash account B, SECA's quantity account Q, carrying account K and
/// quantity control, and SECB's quantity account QB: SECA's second quantity
/// and carrying accounts, SECB's quantity control and carrying account, and
/// the deposits' income account. Position P holds SECA on Q, PY SECA on QY
/// and PB SECB on QB.
const QY: u32 = 6160;
const KY: u32 = 6170;
const QB_CONTROL: u32 = 6180;
const KB: u32 = 6190;
const DEPOSITS: u32 = 6195;
const PY: u32 = 6210;
const PB: u32 = 6220;
/// B's deposit and P's buy, and the buy's quantity.
const INVESTMENT_CASH: &str = "original_id,amount,unit,effective,description\n\
                               deposit,4000.00,USD,2026-11-01,synthetic deposit\n\
                               buy,-1000.00,USD,2026-11-03,synthetic buy of 10 SYNA\n";
const INVESTMENT_QUANTITY: &str = "original_id,amount,unit,effective,description\n\
                                   buy,10,SCA,2026-11-03,synthetic buy of 10 SYNA\n";
/// Y's snapshot on 2026-10-31: 25 SECA in QY. B's snapshot on 2026-11-02:
/// 6 SECB in QB, priced at 40.00 on basis 1.
const QY_SNAPSHOT: &str = r#"{"as_of": "2026-10-31", "scope": ["00000000-0000-0000-0000-000000006160"],
  "completeness": "Complete", "market_value": "2500.00", "prices": [],
  "positions": [{"source": "synthetic-broker", "identifier": "SYN-0001", "symbol": "SYNA", "quantity": "25", "market_value": "2500.00"}]}"#;
const QB_SNAPSHOT: &str = r#"{"as_of": "2026-11-02", "scope": ["00000000-0000-0000-0000-000000006150"],
  "completeness": "Complete", "market_value": "240.00",
  "positions": [{"source": "synthetic-broker", "identifier": "SYN-0002", "symbol": "SYNB", "quantity": "6", "market_value": "240.00"}],
  "prices": [{"source": "synthetic-broker", "identifier": "SYN-0002", "venue": "synthetic-exchange", "price": "40", "currency": "USD", "observed": "2026-11-02", "precision": 2, "basis": 1}]}"#;

/// The investments journey. B holds 3,000.00 USD: a 4,000.00 deposit less
/// P's buy of 10 SECA for 1,000.00 on 2026-11-03. A price of 111.00 on
/// 2026-11-19 values SECA on basis 1. QY opens at Y's 25 SECA with an
/// unknown cost, and QB at 6 SECB, which split 2-for-1 on 2026-11-20 and
/// has only its 40.00 price on basis 1. On 30 November the app reads the
/// directory and the dataset, values B, Q and QB and opens P's lots and
/// unrealized amount, then values QY and opens PY's.
async fn investments_journey(path: &Path) -> Vec<Value> {
    use TradeSideV1::Buy;
    use investments::*;
    let (mut f, _) = bootstrap_genesis(path, &[], |_, _, _| {}, Arc::new(DomainPlanner), &[]).await;
    f.host.every_account.store(true, SeqCst);
    f.host.every_record.store(true, SeqCst);
    submit(&mut f, 22_100, OperationV1::DeclareSecurity(seca())).await;
    submit(&mut f, 22_101, OperationV1::DeclareSecurity(secb())).await;
    let (dollars, a, b) = (unit_id(1), unit_id(SECA_UNIT), unit_id(SECB_UNIT));
    let carrying = control(ControlRoleV1::InvestmentCarrying);
    let quantity = control(ControlRoleV1::QuantityControl);
    let named = |n: u32, unit: UnitId, name: &str| {
        let mut request = investments::account(n, unit, AccountOriginV1::External);
        request.catalog.display_name = name.into();
        request
    };
    let accounts = [
        named(B, dollars, "Synthetic brokerage cash"),
        named(Q, a, "Synthetic SYNA"),
        named(QB, b, "Synthetic SYNB"),
        named(QY, a, "Synthetic SYNA at Y"),
        investments::account(K, dollars, carrying.clone()),
        investments::account(KY, dollars, carrying.clone()),
        investments::account(KB, dollars, carrying),
        investments::account(QUANTITY_CONTROL, a, quantity.clone()),
        investments::account(QB_CONTROL, b, quantity),
        investments::account(DEPOSITS, dollars, control(ControlRoleV1::IncomeFlow)),
    ];
    for (n, request) in (22_110..).zip(accounts) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    let positions = [
        position(P, SECA, Q, K),
        position(PY, SECA, QY, KY),
        position(PB, SECB, QB, KB),
    ];
    for (n, held) in (22_120..).zip(positions) {
        submit(&mut f, n, OperationV1::DeclarePosition(held)).await;
    }
    import_csv(&mut f, 8000, 8010, INVESTMENT_CASH, usd()).await;
    import_csv(&mut f, 8100, 8110, INVESTMENT_QUANTITY, seca().unit).await;
    // The imported row that observation `n` holds, of `amount`.
    let row = |n: u32, amount| SourceFacetBindingV1 {
        observation: fixture::id(n),
        parse_product: fixture::id(n + 1),
        facet: fixture::id(n + 2),
        amount,
    };
    let deposit = fixture::posted(row(8010, fixture::amount(4000)), 8150, DEPOSITS);
    submit(&mut f, 22_130, OperationV1::AdoptActivity(deposit)).await;
    let paid = row(8013, fixture::amount(-1000));
    let bought = row(8110, units(10, SECA_UNIT));
    let buy = trade(&f.state(), 8200, Buy, Some(&paid), Some(&bought), 0);
    submit(&mut f, 22_140, OperationV1::RecordTrade(buy)).await;
    let path = "investments/quantity/prices-2026-11-19.json";
    let prices = holdings_batch(path, 9300, 9300, &[(SECA, "SYN-0001", seca().unit)]);
    submit_import(&mut f, 22_150, ImportEvidence::new(prices).unwrap()).await;
    for (n, (text, security, held, control, day)) in (9400..).step_by(100).zip([
        (QY_SNAPSHOT, SECA, QY, QUANTITY_CONTROL, "2026-10-31"),
        (QB_SNAPSHOT, SECB, QB, QB_CONTROL, "2026-11-02"),
    ]) {
        let declared = if security == SECA { seca() } else { secb() };
        let identifier = declared.security.source_identifiers[0].identifier.as_str();
        let held_security = [(security, identifier, declared.unit.clone())];
        let batch = holdings_batch_of(text.into(), n, n, usd(), &held_security);
        let command = u128::from(n) + 20_000;
        submit_import(&mut f, command, ImportEvidence::new(batch).unwrap()).await;
        let state = f.state();
        let Some(AuthoritativeRecordV1::HoldingsSnapshot(snapshot)) =
            state.records().get(&fixture::id(n + 90))
        else {
            panic!("a snapshot")
        };
        let mut opening = quantity_opening(&holding_binding(&state, snapshot), n + 50, day, held);
        opening.terms_mut().postings[1].account_id = account_id(control);
        submit(&mut f, command + 1, OperationV1::AdoptActivity(opening)).await;
    }
    let mut split = action_on(8500, SECB, investments::split(2, 1), "2026-11-20");
    let doubled = action_terms_on(8501, (QB, QB_CONTROL), units(6, SECB_UNIT), "2026-11-20");
    let adjustment = SplitAdjustmentRequestV1 {
        position: fixture::id(PB),
        terms: doubled,
    };
    split.split_mut().adjustments.push(adjustment);
    submit(&mut f, 22_170, OperationV1::RecordCorporateAction(split)).await;

    let mut pairs = vec![];
    let page = directory(&f, &mut pairs).await;
    let basis = read_basis_on(&page, "2026-11-30");
    query(&f, &mut pairs, &basis, "QueryDataset", json!({})).await;
    let on = json!({"currency": dollars, "on": "2026-11-30"});
    for (scope, opened) in [(vec![B, Q, QB], P), (vec![QY], PY)] {
        let mut fields = on.clone();
        fields["accounts"] = json!(scope.into_iter().map(account_id).collect::<Vec<_>>());
        query(&f, &mut pairs, &basis, "QueryValuation", fields.clone()).await;
        query(&f, &mut pairs, &basis, "QueryAllocation", fields).await;
        let mut fields = on.clone();
        fields["position"] = json!(fixture::id::<RecordId>(opened));
        query(&f, &mut pairs, &basis, "QueryUnrealized", fields.clone()).await;
        fields.as_object_mut().unwrap().remove("currency");
        query(&f, &mut pairs, &basis, "QueryLots", fields).await;
    }
    pairs
}

/// Records `pairs` as `name` and checks that they equal the committed
/// fixture byte for byte. With `CURRENTS_NATIVE_FIXTURE_OUTPUT` set to a
/// folder, it also writes the recorded file there for review.
fn matches_fixture(name: &str, pairs: &[Value]) {
    let committed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/native/v1");
    let recorded = format!("{}\n", serde_json::to_string_pretty(pairs).unwrap());
    if let Some(output) = std::env::var_os("CURRENTS_NATIVE_FIXTURE_OUTPUT") {
        std::fs::write(Path::new(&output).join(name), &recorded).unwrap();
    }
    let fixture = std::fs::read_to_string(committed.join(name)).unwrap_or_default();
    assert!(
        fixture == recorded,
        "fixtures/native/v1/{name} differs from the recorded pairs"
    );
}

/// Each journey's recorded pairs equal its committed fixture byte for byte.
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
            "review-journey.json",
            review_journey(&dir.path().join("review.db")).await,
        ),
        (
            "history-journey.json",
            register_journey(&dir.path().join("register.db")).await,
        ),
        (
            "report-journey.json",
            report_journey(&dir.path().join("report.db")).await,
        ),
    ];
    for (name, pairs) in journeys {
        matches_fixture(name, &pairs);
    }
}

/// The setup journey's recorded pairs equal
/// `fixtures/native/v1/setup-journey.json` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn cur_038_setup_fixture() {
    matches_fixture("setup-journey.json", &setup_journey().await);
}

/// The accounts journey's recorded pairs equal
/// `fixtures/native/v1/accounts-journey.json` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn cur_038_accounts_fixture() {
    matches_fixture("accounts-journey.json", &accounts_journey().await);
}

/// The internal accounts journey's recorded pairs equal
/// `fixtures/native/v1/internal-accounts-journey.json` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn cur_038_internal_accounts_fixture() {
    matches_fixture(
        "internal-accounts-journey.json",
        &internal_accounts_journey().await,
    );
}

/// The organization journey's recorded pairs equal
/// `fixtures/native/v1/organization-journey.json` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn cur_038_organization_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let pairs = organization_journey(&dir.path().join("organization.db")).await;
    matches_fixture("organization-journey.json", &pairs);
}

/// The rules journey's recorded pairs equal
/// `fixtures/native/v1/rules-journey.json` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn cur_038_rules_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let pairs = rules_journey(&dir.path().join("rules.db")).await;
    matches_fixture("rules-journey.json", &pairs);
}

/// The import journey's recorded pairs equal
/// `fixtures/native/v1/import-journey.json` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn cur_038_import_fixture() {
    matches_fixture("import-journey.json", &import_journey().await);
}

/// The adoption journey's recorded pairs equal
/// `fixtures/native/v1/adoption-journey.json` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn cur_038_adoption_fixture() {
    matches_fixture("adoption-journey.json", &adoption_journey().await);
}

/// The loan journey's recorded pairs equal
/// `fixtures/native/v1/loan-journey.json` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn cur_038_loan_fixture() {
    matches_fixture("loan-journey.json", &loan_journey().await);
}

/// The forecast journey's recorded pairs equal
/// `fixtures/native/v1/forecast-journey.json` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn cur_038_forecast_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let pairs = forecast_journey(&dir.path().join("forecast.db")).await;
    matches_fixture("forecast-journey.json", &pairs);
}

/// The planning journey's recorded pairs equal
/// `fixtures/native/v1/planning-journey.json` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn cur_038_planning_fixture() {
    matches_fixture("planning-journey.json", &planning_journey().await);
}

/// The account revisions journey's recorded pairs equal
/// `fixtures/native/v1/account-revisions-journey.json` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn cur_038_account_revisions_fixture() {
    matches_fixture(
        "account-revisions-journey.json",
        &account_revisions_journey().await,
    );
}

/// The manual journey's recorded pairs equal
/// `fixtures/native/v1/manual-journey.json` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn cur_038_manual_fixture() {
    matches_fixture("manual-journey.json", &manual_journey().await);
}

/// The reconciliation journey's recorded pairs equal
/// `fixtures/native/v1/reconciliation-journey.json` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn cur_038_reconciliation_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let pairs = reconciliation_journey(&dir.path().join("reconciliation.db")).await;
    matches_fixture("reconciliation-journey.json", &pairs);
}

/// The investments journey's recorded pairs equal
/// `fixtures/native/v1/investments-journey.json` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn cur_038_investments_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let pairs = investments_journey(&dir.path().join("investments.db")).await;
    matches_fixture("investments-journey.json", &pairs);
}
