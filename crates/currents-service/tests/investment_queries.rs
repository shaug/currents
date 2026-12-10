//! CUR-022 investment queries through the encrypted service: valuation,
//! allocation, source value history, lots and unrealized difference, each
//! answered by its C11 engine at the query's basis.
use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
use currents_domain::investments::{BasisEngine, ValuationEngine};
use currents_protocol::{
    AccountHistoryQueryV1, LotsQueryV1, OperationV1, PositionHistoryQueryV1, QueryOutputV1,
    QueryV1, UnrealizedQueryV1, ValuationQueryV1,
};
use currents_service::{self as service_api, DomainPlanner, ImportEvidence};
use currents_types::{
    errors::{EngineError, ErrorClass},
    evidence::{
        CaptureBatch, ImportContext, ImportFormat, ImportRowIds, ParserProfile, SourceIdentityV1,
    },
    ids::CommitSeq,
    investments::{HoldingValueV1, TradeSideV1, UnrealizedGapV1, UnrealizedV1},
    ledger::UnitDefinition,
    planning::CivilDateV1,
    recognition::{AccountOriginV1, ControlRoleV1, SourceFacetBindingV1},
    records::AuthoritativeRecordV1,
    results::CommandState,
    state::DomainState,
    time::{ReadBasis, SourceValue},
};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, atomic::Ordering::SeqCst},
};

#[path = "../../currents-domain/tests/support/admission.rs"]
#[allow(dead_code)]
mod admission;
#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "../../currents-domain/tests/support/investments.rs"]
#[allow(dead_code)]
mod investments;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
use admission::refusal::refuses;
use investments::*;
use support_financial::*;

/// Brokerage account Y: position PY holds SECA on quantity account QY with
/// carrying account KY.
const QY: u32 = 6160;
const KY: u32 = 6170;
const PY: u32 = 6210;
/// The import receipts: cash rows on B, SECA rows on Q, the SECA price and
/// Y's holdings snapshot. A holdings snapshot's record is its receipt plus
/// 90.
const CASH_ROWS: u32 = 8000;
const QUANTITY_ROWS: u32 = 8100;
const PRICES: u32 = 9300;
const Y_HOLDINGS: u32 = 9400;
/// Y's snapshot on 2026-10-31: 25 SECA, worth 2,500.00 USD in total.
const Y_SNAPSHOT: &str = r#"{
  "as_of": "2026-10-31",
  "scope": ["00000000-0000-0000-0000-000000006160"],
  "completeness": "Complete",
  "market_value": "2500.00",
  "positions": [
    {"source": "synthetic-broker", "identifier": "SYN-0001", "symbol": "SYNA", "quantity": "25", "market_value": "2500.00"}
  ],
  "prices": []
}"#;
/// The day every query reads.
const ON: &str = "2026-11-30";

/// Publishes the `SyntheticCsv` rows of `csv` in `unit` as receipt `receipt`
/// through command `n`, and returns each row's binding by original ID. Row
/// `i` has observation `receipt + 1 + 3i`, then its product and facet.
async fn import_csv(
    f: &mut support::Fixture,
    n: u128,
    receipt: u32,
    csv: &str,
    unit: UnitDefinition,
) -> BTreeMap<String, SourceFacetBindingV1> {
    let rows = u32::try_from(csv.lines().count() - 1).unwrap();
    let context = ImportContext {
        receipt_id: fixture::id(receipt),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: fixture::id(102),
            device_id: None,
        },
        captured_at: serde_json::from_str("\"2026-12-01T12:00:00Z\"").unwrap(),
        received_at: serde_json::from_str("\"2026-12-01T13:00:00Z\"").unwrap(),
        coverage: vec![],
        row_ids: (0..rows)
            .map(|i| ImportRowIds {
                observation: fixture::id(receipt + 1 + 3 * i),
                product: fixture::id(receipt + 2 + 3 * i),
                facet: fixture::id(receipt + 3 + 3 * i),
            })
            .collect(),
    };
    let profile = ParserProfile {
        format: ImportFormat::SyntheticCsv,
        parser_version: "1".into(),
        unit,
    };
    let input = BoundedEvidence::new("synthetic.csv", csv.as_bytes().to_vec(), context).unwrap();
    let batch = FileParser::parse(input, profile).unwrap();
    let mut bindings = BTreeMap::new();
    for (observation, product) in batch.observations.iter().zip(&batch.products) {
        let facet = &product.product.facets[0];
        let SourceValue::Known(amount) = facet.amount else {
            panic!("a known amount")
        };
        // The parser lists the file and row identities, then the row's own.
        bindings.insert(
            observation.original_ids.last().unwrap().clone(),
            SourceFacetBindingV1 {
                observation: observation.id,
                parse_product: product.id,
                facet: facet.lineage_key,
                amount,
            },
        );
    }
    publish(f, n, batch).await;
    bindings
}

/// Publishes `batch` through `PublishImport` as command `n`.
async fn publish(f: &mut support::Fixture, n: u128, batch: CaptureBatch) {
    let result = submit_import(f, n, ImportEvidence::new(batch).unwrap()).await;
    assert_eq!(result.state, CommandState::Committed);
}

/// One service holding SECA in two positions. P buys 10 SECA for 1,000.00
/// USD on 2026-11-03, and a price of 111.00 on 2026-11-19 values SECA. Then
/// Y's snapshot reports 25 SECA on 2026-10-31, and PY opens at that quantity
/// with an unknown cost. Returns the service and the commit of the price,
/// the last before the snapshot.
async fn holdings(path: &Path) -> (support::Fixture, CommitSeq) {
    let (mut f, _) = bootstrap_genesis(path, &[], |_, _, _| {}, Arc::new(DomainPlanner), &[]).await;
    // The grant covers every account and record the queries name.
    f.host.every_account.store(true, SeqCst);
    f.host.every_record.store(true, SeqCst);
    let external = AccountOriginV1::External;
    let carrying = control(ControlRoleV1::InvestmentCarrying);
    let seca_unit = unit_id(SECA_UNIT);
    submit(&mut f, 22_100, OperationV1::DeclareSecurity(seca())).await;
    let accounts = [
        account(B, unit_id(1), external.clone()),
        account(Q, seca_unit, external.clone()),
        account(K, unit_id(1), carrying.clone()),
        account(
            QUANTITY_CONTROL,
            seca_unit,
            control(ControlRoleV1::QuantityControl),
        ),
        account(QY, seca_unit, external),
        account(KY, unit_id(1), carrying),
    ];
    for (n, request) in (22_110..).zip(accounts) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    let positions = [position(P, SECA, Q, K), position(PY, SECA, QY, KY)];
    for (n, held) in (22_120..).zip(positions) {
        submit(&mut f, n, OperationV1::DeclarePosition(held)).await;
    }
    let cash = include_str!("../../../fixtures/investments/quantity/cash-b.csv");
    let cash = import_csv(&mut f, 22_130, CASH_ROWS, cash, usd()).await;
    let quantity = include_str!("../../../fixtures/investments/quantity/quantity-q.csv");
    let quantity = import_csv(&mut f, 22_131, QUANTITY_ROWS, quantity, seca().unit).await;
    let buy = trade(
        &f.state(),
        8200,
        TradeSideV1::Buy,
        Some(&cash["buy"]),
        Some(&quantity["buy"]),
        0,
    );
    submit(&mut f, 22_140, OperationV1::RecordTrade(buy)).await;
    let securities = [(SECA, "SYN-0001", seca().unit)];
    let path = "investments/quantity/prices-2026-11-19.json";
    let prices = holdings_batch(path, PRICES, PRICES, &securities);
    publish(&mut f, 22_150, prices).await;
    let priced = f.prefix().await.through;

    let snapshot = Y_SNAPSHOT.as_bytes().to_vec();
    let snapshot = holdings_batch_of(snapshot, Y_HOLDINGS, Y_HOLDINGS, usd(), &securities);
    publish(&mut f, 22_160, snapshot).await;
    let state = f.state();
    let Some(AuthoritativeRecordV1::HoldingsSnapshot(snapshot)) =
        state.records().get(&fixture::id(Y_HOLDINGS + 90))
    else {
        panic!("Y's snapshot")
    };
    let evidence = holding_binding(&state, snapshot);
    let opening = quantity_opening(&evidence, 7500, "2026-10-31", QY);
    submit(&mut f, 22_161, OperationV1::AdoptActivity(opening)).await;
    (f, priced)
}

/// The valuation arguments of Q and QY on `ON` in USD, at `basis`.
fn valuation(basis: &ReadBasis) -> ValuationQueryV1 {
    ValuationQueryV1 {
        basis: basis.clone(),
        accounts: vec![account_id(Q), account_id(QY)],
        currency: unit_id(1),
        on: CivilDateV1(civil(ON)),
    }
}

/// Each investment query at `basis`, beside what its engine answers on
/// `state`: the valuation and allocation of Q and QY, QY's reported totals,
/// PY's reported values, the lots of P and of PY, and P's unrealized
/// difference.
fn reads(
    state: &DomainState,
    basis: &ReadBasis,
) -> Vec<(QueryV1, Result<QueryOutputV1, EngineError>)> {
    let on = CivilDateV1(civil(ON));
    let (accounts, usd) = ([account_id(Q), account_id(QY)], unit_id(1));
    let valued = ValuationEngine::value(state, &accounts, usd, on.0);
    let lots = |n: u32| {
        let query = LotsQueryV1 {
            basis: basis.clone(),
            position: fixture::id(n),
            on,
        };
        let lots = BasisEngine::lots(state, fixture::id(n), on.0);
        (QueryV1::QueryLots(query), lots.map(QueryOutputV1::Lots))
    };
    let history = AccountHistoryQueryV1 {
        basis: basis.clone(),
        accounts: vec![account_id(QY)],
    };
    let reported = PositionHistoryQueryV1 {
        basis: basis.clone(),
        position: fixture::id(PY),
    };
    let unrealized = UnrealizedQueryV1 {
        basis: basis.clone(),
        position: fixture::id(P),
        currency: usd,
        on,
    };
    vec![
        (
            QueryV1::QueryValuation(valuation(basis)),
            valued.clone().map(QueryOutputV1::Valuation),
        ),
        (
            QueryV1::QueryAllocation(valuation(basis)),
            valued.and_then(|v| ValuationEngine::allocation(&v).map(QueryOutputV1::Allocation)),
        ),
        (
            QueryV1::QueryAccountHistory(history),
            ValuationEngine::account_history(state, &[account_id(QY)])
                .map(QueryOutputV1::ReportedValues),
        ),
        (
            QueryV1::QueryPositionHistory(reported),
            ValuationEngine::position_history(state, fixture::id(PY))
                .map(QueryOutputV1::ReportedValues),
        ),
        lots(P),
        lots(PY),
        (
            QueryV1::QueryUnrealized(unrealized),
            BasisEngine::unrealized(state, fixture::id(P), usd, on.0)
                .map(QueryOutputV1::Unrealized),
        ),
    ]
}

/// The output the service answers `query` with, which must name the head
/// `head` and the query's basis.
async fn answer(
    f: &support::Fixture,
    query: QueryV1,
    head: CommitSeq,
) -> Result<QueryOutputV1, EngineError> {
    let basis = query.basis().clone();
    let response = f.service.query(f.ctx(), query).await?;
    assert_eq!((response.processed_head, &response.basis), (head, &basis));
    Ok(response.output)
}

#[tokio::test]
async fn cur_022_investment_queries() {
    let dir = tempfile::tempdir().unwrap();
    let (f, priced) = holdings(&dir.path().join("cur022-queries.db")).await;
    let head = f.prefix().await.through;
    let live = f.state();
    let earlier = live.at(priced).unwrap();
    for (state, through) in [(&live, head), (&earlier, priced)] {
        for (query, expected) in reads(state, &f.basis(through)) {
            let kind = query.kind();
            let answered = answer(&f, query, head).await;
            assert_eq!(answered, expected, "{kind} at {through:?}");
        }
    }

    // At the head, the price values P's 10 SECA at 1,110.00, which is
    // 110.00 above their cost, and PY's opening lot and Y's snapshot are
    // read.
    let at_head = reads(&live, &f.basis(head));
    let Ok(QueryOutputV1::Unrealized(UnrealizedV1::Known { difference, .. })) = &at_head[6].1
    else {
        panic!("a known difference: {:?}", at_head[6].1)
    };
    assert_eq!(difference.amount(), balance(110, 1));
    let Ok(QueryOutputV1::Lots(lots)) = &at_head[5].1 else {
        panic!("PY's lots")
    };
    assert_eq!(lots.len(), 1);
    let Ok(QueryOutputV1::ReportedValues(reported)) = &at_head[3].1 else {
        panic!("PY's reported values")
    };
    assert_eq!(reported.len(), 1);
    // Before the snapshot, PY holds nothing and no source reports it.
    let before = reads(&earlier, &f.basis(priced));
    let Ok(QueryOutputV1::Valuation(valued)) = &before[0].1 else {
        panic!("a valuation")
    };
    let py = valued
        .positions
        .iter()
        .find(|p| p.position == fixture::id(PY));
    assert!(matches!(py.unwrap().value, HoldingValueV1::Computed(_)));
    assert_eq!(before[3].1, Ok(QueryOutputV1::ReportedValues(vec![])));
    assert_eq!(before[5].1, Ok(QueryOutputV1::Lots(vec![])));

    // A basis past the head names a commit the service has not processed.
    let after = CommitSeq(head.0 + 1);
    for (query, _) in reads(&live, &f.basis(after)) {
        let refused = f.service.query(f.ctx(), query).await.unwrap_err();
        assert_eq!(refused.class, ErrorClass::StaleBasis);
    }
}

#[tokio::test]
async fn cur_022_investment_query_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let (f, _) = holdings(&dir.path().join("cur022-refusals.db")).await;
    let basis = f.basis(f.prefix().await.through);

    // K is an internal carrying account, which no valuation reads.
    let mut internal = valuation(&basis);
    internal.accounts = vec![account_id(K)];
    let query = QueryV1::QueryValuation(internal);
    let refused = refuses(f.service.query(f.ctx(), query).await, "accounts");
    assert_eq!(refused.affected_scope, vec![fixture::id(K + 1)]);
    // SECA's unit is a security, not a currency.
    let mut security = valuation(&basis);
    security.currency = unit_id(SECA_UNIT);
    let query = QueryV1::QueryValuation(security);
    refuses(f.service.query(f.ctx(), query).await, "currency");

    // PY's one lot opened with an unknown cost, so it has no difference.
    let query = QueryV1::QueryUnrealized(UnrealizedQueryV1 {
        basis,
        position: fixture::id(PY),
        currency: unit_id(1),
        on: CivilDateV1(civil(ON)),
    });
    let response = f.service.query(f.ctx(), query).await.unwrap();
    assert_eq!(
        response.output,
        QueryOutputV1::Unrealized(UnrealizedV1::Unavailable {
            reason: UnrealizedGapV1::UnknownCost
        })
    );
}
