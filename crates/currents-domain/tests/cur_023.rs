//! CUR-023 currency exchanges through exchange-control accounts, using
//! synthetic identities and exact public interfaces.
use currents_accounting::AccountingAdapter;
use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
use currents_domain::{
    catalog::CatalogEngine,
    correction::CorrectionEngine,
    evidence::{EvidenceEngine, ValidatedEvidenceBatchV1},
    fx::FxEngine,
    investments::InvestmentEngine,
    position::PositionEngine,
    recognition::RecognitionEngine,
    segments::{ReemissionV1, SegmentEngine, SegmentReplacementV1},
};
use currents_types::*;
use serde_json::json;
use std::collections::BTreeMap;
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/investments.rs"]
#[allow(dead_code)]
mod investments;
use investments::{
    account, account_id, admit, balances, candidate, commit_metadata, control, planned, rebound,
    rejected, unit_id,
};
#[path = "support/fx.rs"]
#[allow(dead_code)]
mod fx;
use fx::*;

/// The exchange of 100.00 USD on A for 90.00 EUR on E, as request 7300.
fn usd_for_eur(state: &DomainState, rows: &Rows) -> FxRequestV1 {
    exchange(state, 7300, &rows.usd["exchange"], &rows.eur["exchange"])
}

/// The one exchange record `plan` holds.
fn record(plan: &DecisionPlan) -> &FxExchangeV1 {
    let found: Vec<_> = plan
        .records
        .iter()
        .filter_map(|r| match r {
            AuthoritativeRecordV1::FxExchange(x) => Some(x),
            _ => None,
        })
        .collect();
    let [exchange] = found.as_slice() else {
        panic!("one exchange record")
    };
    exchange
}

/// `request` planned, frozen and admitted after `state`.
fn exchanged(state: &DomainState, request: &FxRequestV1) -> DomainState {
    let plan = FxEngine::recognize(state, request).unwrap();
    admit(state, &planned(state, &plan)).unwrap()
}

/// The engine refuses `request` with no plan, and `state` is unchanged.
fn refused(state: &DomainState, request: &FxRequestV1) {
    let before = (state.through, state.domain_digest, state.records.clone());
    assert!(FxEngine::recognize(state, request).is_err());
    assert_eq!(
        (state.through, state.domain_digest, state.records.clone()),
        before
    );
}

/// Each `(account, amount)` normalized.
fn amounts(entries: &[(u32, Amount)]) -> BTreeMap<AccountId, Amount> {
    entries
        .iter()
        .map(|(account, amount)| (account_id(*account), amount.normalized().unwrap()))
        .collect()
}

/// The postings of the one entry in `batch`, by account.
fn entry_postings(batch: &AccountingBatchV1) -> BTreeMap<AccountId, Amount> {
    let [FrozenNativeOperationV1::Entry(entry)] = batch.operations.as_slice() else {
        panic!("one entry")
    };
    entry
        .postings
        .iter()
        .map(|p| {
            (
                p.original.account_id,
                p.original.amount.normalized().unwrap(),
            )
        })
        .collect()
}

#[test]
fn cur_023_1_currencies_balance_separately() {
    let (state, rows) = exchanging();
    let plan = FxEngine::recognize(&state, &usd_for_eur(&state, &rows)).unwrap();
    let AccountingIntent::Recognition(recognition) = &plan.accounting else {
        panic!("one recognition")
    };
    let expected = amounts(&[
        (A, usd_cents(-10000)),
        (XU, usd_cents(10000)),
        (E, eur_cents(9000)),
        (XE, eur_cents(-9000)),
    ]);
    let in_recognition: BTreeMap<_, _> = recognition
        .postings
        .iter()
        .map(|p| (p.account_id, p.amount.normalized().unwrap()))
        .collect();
    assert_eq!(in_recognition, expected);

    // The C05 freeze accepts one entry, and replay commits it.
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    AccountingAdapter::validate_limits(&batch).unwrap();
    assert_eq!(entry_postings(&batch), expected);
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(balances(&next), expected);

    // An entry that posts only E +100.00 EUR and A -100.00 USD balances
    // neither unit, and C05 refuses it.
    let mut mixed = batch.clone();
    let FrozenNativeOperationV1::Entry(entry) = &mut mixed.operations[0] else {
        panic!("an entry")
    };
    entry
        .postings
        .retain(|p| [account_id(A), account_id(E)].contains(&p.original.account_id));
    let on_e = entry
        .postings
        .iter_mut()
        .find(|p| p.original.account_id == account_id(E))
        .unwrap();
    on_e.original.amount = eur_cents(10000);
    on_e.native_coefficient = "10000".into();
    assert_eq!(
        entry_postings(&mixed),
        amounts(&[(A, usd_cents(-10000)), (E, eur_cents(10000))])
    );
    assert!(AccountingAdapter::validate_limits(&rebound(mixed)).is_err());
}

/// Component of account `n`.
fn component(n: u32) -> RecordId {
    if n == A { id(11) } else { id(n + 1) }
}

const S1: u32 = 801;

fn s1() -> SourceIdentityV1 {
    SourceIdentityV1 {
        source: "synthetic".into(),
        connection_id: id(S1),
        device_id: None,
    }
}

/// Account `n`'s current catalog with the S1 alias `alias`, as revision
/// `revision`.
fn aliased(state: &mut DomainState, n: u32, alias: &str, revision: u32) {
    let current = CatalogEngine::current(state, component(n)).unwrap();
    let mut request = account(n, current.catalog.unit_id, current.origin.clone());
    request.revision_id = id(revision);
    request.prior_revision = Some(current.id);
    request.catalog = current.catalog;
    request.catalog.aliases = vec![SourceAliasV1 {
        source: s1(),
        original_id: alias.into(),
    }];
    let plan = CatalogEngine::set_complete(state, &request).unwrap();
    apply(state, &plan);
}

/// A posted S1 balance of `value` for the account aliased `alias`, as of
/// 2026-11-10: observation `n`, its product `n + 1`, its facet `n + 2` and
/// its receipt `n + 3`.
fn reported(state: &mut DomainState, n: u32, alias: &str, value: Amount) {
    let as_of = date("2026-11-10");
    let facet = id(n + 2);
    let receipt = serde_json::from_value(json!({
        "id": id(n + 3),
        "source": s1(),
        "adapter_version": "synthetic/1",
        "parser_version": "1",
        "requested_coverage": [],
        "reported_coverage": [],
        "received_time": "2026-11-11T00:00:00Z",
        "result": "Complete",
        "cursor": {"state": "Absent"},
        "truncated": false,
        "complete": true,
        "contents": []
    }))
    .unwrap();
    let records = vec![
        AuthoritativeRecordV1::ImportReceipt(receipt),
        AuthoritativeRecordV1::ObservationVersion(ObservationVersionV1 {
            id: id(n),
            source: s1(),
            original_ids: vec![alias.into()],
            sanitized_representation: "synthetic".into(),
            reported_fields: vec![],
            temporal: as_of.clone(),
            semantic_kind: ObservationKind::Balance,
            prior_version: None,
            tombstone_of: None,
            content_digest: Digest([0; 32]),
        }),
        AuthoritativeRecordV1::AddressedParseProduct(AddressedParseProductV1 {
            id: id(n + 1),
            schema_version: 2,
            product: ParseProductV1 {
                source_version_id: id(n),
                parser_id: "synthetic".into(),
                parser_version: "1".into(),
                facets: vec![MovementFacetV1 {
                    lineage_key: facet,
                    kind: ObservationKind::Balance,
                    amount: SourceValue::Known(value),
                    relationships: vec![],
                    temporal: as_of,
                }],
            },
            balance_kinds: vec![BalanceFacetKindV1 {
                facet,
                kind: BalanceKindV1::Posted,
            }],
        }),
    ];
    let plan = DecisionPlan {
        records,
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "synthetic".into(),
        }),
    };
    apply(state, &plan);
    state.receipt_commits.insert(id(n + 3), state.through);
}

/// The USD aggregate over `accounts` on 2026-11-15: its known subtotal and
/// each omitted component with its reason.
fn aggregate(state: &DomainState, accounts: &[u32]) -> (Amount, Vec<(RecordId, String)>) {
    let basis: ReadBasis = serde_json::from_value(json!({
        "dataset_id": id(100),
        "through_commit": state.through,
        "effective_scope": {"start": null, "end": "2026-11-15", "basis": "Effective"},
        "evaluation_instant": "2026-11-27T00:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap();
    let scope = AccountScope {
        accounts: vec![],
        components: accounts.iter().map(|n| component(*n)).collect(),
    };
    let response = PositionEngine::query(state, &basis, &scope).unwrap();
    let AggregateV1::KnownSubtotal { known, omitted, .. } = response.aggregate else {
        panic!("a known subtotal, not {:?}", response.aggregate)
    };
    let mut omitted: Vec<_> = omitted
        .into_iter()
        .map(|o| (o.component, o.reason))
        .collect();
    omitted.sort();
    (known.normalized().unwrap(), omitted)
}

#[test]
fn cur_023_1_exchange_control_excluded_from_wealth() {
    let (state, rows) = exchanging();
    let mut state = exchanged(&state, &usd_for_eur(&state, &rows));
    aliased(&mut state, A, "A-1", 7600);
    aliased(&mut state, E, "E-1", 7601);
    reported(&mut state, 7610, "A-1", usd_cents(90000));
    reported(&mut state, 7620, "E-1", eur_cents(9000));
    let usd = usd_cents(90000).normalized().unwrap();

    let (known, omitted) = aggregate(&state, &[A, E]);
    assert_eq!(known, usd);
    assert_eq!(omitted, vec![(component(E), "missing_rate".into())]);

    let (known, omitted) = aggregate(&state, &[A, E, XU, XE]);
    assert_eq!(known, usd);
    let mut expected = vec![
        (component(E), "missing_rate".to_string()),
        (component(XU), "unsupported_class".into()),
        (component(XE), "unsupported_class".into()),
    ];
    expected.sort();
    assert_eq!(omitted, expected);
}

#[test]
fn cur_023_2_quote_direction() {
    let (state, rows) = exchanging();
    let request = usd_for_eur(&state, &rows);
    let plan = FxEngine::recognize(&state, &request).unwrap();
    let exchange = record(&plan);
    assert_eq!(exchange.quote, quote());
    assert_eq!(exchange.exact, eur_cents(9000).normalized().unwrap());
    assert_eq!(exchange.posted, eur_cents(9000).normalized().unwrap());
    assert_eq!(exchange.remainder, eur_cents(0).normalized().unwrap());
    assert_eq!(exchange.recognition, request.terms.recognition_id);
}

#[test]
fn cur_023_2_reciprocal_quote_refused() {
    let (state, rows) = exchanging();
    // 1.111111 USD per EUR is the reciprocal direction for USD to EUR.
    let mut reciprocal = usd_for_eur(&state, &rows);
    reciprocal.quote.price = money(1_111_111, 6, 1);
    reciprocal.quote.per = unit_id(EUR);
    refused(&state, &reciprocal);
    // 0.9 EUR per USD with a destination of 111.11 EUR, the source divided
    // by the quote.
    let divided = exchange(&state, 7300, &rows.usd["exchange"], &rows.eur["reciprocal"]);
    assert_eq!(divided.destination.leg.movement, eur_cents(11111));
    refused(&state, &divided);
}

#[test]
fn cur_023_2_inconsistent_amount_refused() {
    let (state, rows) = exchanging();
    let request = exchange(
        &state,
        7300,
        &rows.usd["exchange"],
        &rows.eur["off-by-cent"],
    );
    assert_eq!(request.increment, eur_cents(1));
    assert_eq!(request.destination.leg.movement, eur_cents(9001));
    refused(&state, &request);
}

#[test]
fn cur_023_2_quantization_within_increment() {
    let (state, rows) = exchanging();
    // 100.05 USD at 0.9 is exactly 90.045 EUR, which rounds half to even.
    let paid = &rows.usd["half-cent"];
    let ready = exchange(&state, 7300, paid, &rows.eur["half-cent"]);
    let plan = FxEngine::recognize(&state, &ready).unwrap();
    let exchange_record = record(&plan);
    assert_eq!(exchange_record.exact, money(90_045, 3, EUR));
    assert_eq!(
        exchange_record.posted,
        eur_cents(9004).normalized().unwrap()
    );
    assert_eq!(exchange_record.remainder, money(5, 3, EUR));
    admit(&state, &planned(&state, &plan)).unwrap();
    refused(
        &state,
        &exchange(&state, 7300, paid, &rows.eur["half-cent-up"]),
    );

    // 100.00 USD at 0.9123 is 91.23 EUR; a 0.05 EUR increment gives 91.25.
    let mut nickel = exchange(&state, 7300, &rows.usd["nickel"], &rows.eur["nickel"]);
    nickel.quote.price = money(9123, 4, EUR);
    nickel.increment = eur_cents(5);
    let plan = FxEngine::recognize(&state, &nickel).unwrap();
    let exchange_record = record(&plan);
    assert_eq!(exchange_record.exact, eur_cents(9123));
    assert_eq!(exchange_record.posted, eur_cents(9125));
    assert_eq!(exchange_record.remainder, eur_cents(-2));
    assert_eq!(exchange_record.increment, eur_cents(5));
    admit(&state, &planned(&state, &plan)).unwrap();

    // An increment finer than the cent is refused.
    let mut fine = usd_for_eur(&state, &rows);
    fine.increment = money(1, 3, EUR);
    refused(&state, &fine);
}

/// An ordinary posted adoption of `binding` on A against expense account
/// 30, dated as its row, as adoption `n`.
fn ordinary(state: &DomainState, binding: &SourceFacetBindingV1, n: u32) -> ActivityRequestV1 {
    let mut request = posted(binding.clone(), n, 30);
    let day = investments::row_date(state, binding);
    request.legs[0].leg.effective = day.clone();
    request.legs[0].leg.posting = day.clone();
    let terms = request.financial.as_mut().unwrap();
    terms.bookkeeping_date = day.clone();
    for posting in &mut terms.postings {
        posting.effective = day.clone();
        posting.posting = day.clone();
    }
    request
}

#[test]
fn cur_023_exchange_role_rules() {
    let (mut state, rows) = exchanging();
    // The catalog refuses an exchange-control account in a security or an
    // analytical unit, and takes one in each currency.
    let plan = InvestmentEngine::declare_security(&state, &investments::seca()).unwrap();
    commit_metadata(&mut state, &plan);
    let points = UnitDefinition {
        id: unit_id(7050),
        exponent: 0,
        native_code: "PTS".into(),
        kind: UnitKind::Analytical,
    };
    state.records.insert(
        id(7051),
        AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: id(7051),
            version: 1,
            units: vec![points],
        }),
    );
    let role = control(ControlRoleV1::ExchangeControl);
    for unit in [unit_id(investments::SECA_UNIT), unit_id(7050)] {
        let request = account(7040, unit, role.clone());
        assert!(CatalogEngine::set_complete(&state, &request).is_err());
    }
    // It is an equity-class account.
    let mut asset = account(7040, unit_id(1), role.clone());
    asset.catalog.account_class = AccountClass::Asset;
    asset.catalog.normal_sign = NormalSign::Debit;
    assert!(CatalogEngine::set_complete(&state, &asset).is_err());
    assert!(CatalogEngine::set_complete(&state, &account(7040, unit_id(1), role)).is_ok());

    // Activity adoption refuses a posting to XU, and takes the same row
    // against an expense account.
    let row = &rows.usd["refund"];
    let mut to_xu = ordinary(&state, row, 7500);
    to_xu.financial.as_mut().unwrap().postings[1].account_id = account_id(XU);
    assert!(RecognitionEngine::adopt(&state, &to_xu).is_err());
    assert!(RecognitionEngine::adopt(&state, &ordinary(&state, row, 7500)).is_ok());

    // The exchange itself is ready.
    let request = usd_for_eur(&state, &rows);
    assert!(FxEngine::recognize(&state, &request).is_ok());

    // Two legs in one currency.
    let mut one_currency = exchange(&state, 7300, &rows.usd["exchange"], &rows.usd["refund"]);
    one_currency.destination.leg.account_id = account_id(A);
    refused(&state, &one_currency);
    // A positive source, or a negative destination.
    refused(
        &state,
        &exchange(&state, 7300, &rows.usd["refund"], &rows.eur["exchange"]),
    );
    refused(
        &state,
        &exchange(&state, 7300, &rows.usd["exchange"], &rows.eur["refund"]),
    );
    // A leg on an internal account.
    let mut internal = request.clone();
    internal.source.leg.account_id = account_id(XU);
    refused(&state, &internal);
    // An exchange-control account in the wrong currency, or an account that
    // is not exchange control.
    let mut swapped = request.clone();
    swapped.source_control = account_id(XE);
    swapped.destination_control = account_id(XU);
    refused(&state, &swapped);
    let mut equity = request.clone();
    equity.source_control = account_id(50);
    equity.terms.postings[1].account_id = account_id(50);
    refused(&state, &equity);

    // A fact another adoption already binds.
    let adoption =
        RecognitionEngine::adopt(&state, &ordinary(&state, &rows.usd["exchange"], 7500)).unwrap();
    let adopted = admit(&state, &planned(&state, &adoption)).unwrap();
    refused(&adopted, &usd_for_eur(&adopted, &rows));

    // A leg at or before a supported opening's cutoff.
    let mut opened = state.clone();
    let opening = supported_opening(&mut opened);
    let plan = RecognitionEngine::adopt(&opened, &opening).unwrap();
    let opened = admit(&opened, &planned(&opened, &plan)).unwrap();
    assert!(FxEngine::recognize(&opened, &usd_for_eur(&opened, &rows)).is_ok());
    refused(
        &opened,
        &exchange(&opened, 7300, &rows.usd["early"], &rows.eur["early"]),
    );
}

#[test]
fn cur_023_replay_readmits_only_the_exact_exchange() {
    let (state, rows) = exchanging();
    let plan = FxEngine::recognize(&state, &usd_for_eur(&state, &rows)).unwrap();
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert!(next.records.contains_key(&id(7300)));

    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    let changed = |change: &dyn Fn(&mut FxExchangeV1)| {
        let mut records = plan.records.clone();
        for r in &mut records {
            if let AuthoritativeRecordV1::FxExchange(x) = r {
                change(x);
            }
        }
        candidate(&state, records, batch.clone())
    };
    rejected(&state, &changed(&|x| x.quote.price = money(91, 2, EUR)));
    rejected(&state, &changed(&|x| x.exact = eur_cents(9001)));
    rejected(&state, &changed(&|x| x.remainder = eur_cents(1)));

    // A frozen entry that holds only one currency's postings.
    for unit in [unit_id(1), unit_id(EUR)] {
        let mut one_side = batch.clone();
        let FrozenNativeOperationV1::Entry(entry) = &mut one_side.operations[0] else {
            panic!("an entry")
        };
        entry.postings.retain(|p| p.unit.id == unit);
        rejected(
            &state,
            &candidate(&state, plan.records.clone(), rebound(one_side)),
        );
    }
}

/// A correction that issues `original` again as recognition `n`, with
/// postings from `n + 1`.
fn reissued(state: &DomainState, original: RecognitionId, n: u32) -> CorrectionV1 {
    let Some(AuthoritativeRecordV1::Recognition(recognition)) =
        state.records.get(&RecordId(original.0))
    else {
        panic!("a recognition")
    };
    let mut again = recognition.clone();
    again.id = RecognitionId(id(n).0);
    for (k, posting) in again.postings.iter_mut().enumerate() {
        posting.id = id(n + 1 + u32::try_from(k).unwrap());
    }
    CorrectionV1 {
        active_recognition: original,
        replacement: vec![again],
        remapping: vec![],
        reason: "Synthetic identity correction".into(),
    }
}

#[test]
fn cur_023_corrections_refuse_exchanges() {
    let (state, rows) = exchanging();
    let request = usd_for_eur(&state, &rows);
    let original = request.terms.recognition_id;
    let state = exchanged(&state, &request);
    let correction = reissued(&state, original, 7800);
    let policy = PolicyReferenceV1 {
        id: id(104),
        version: 1,
    };
    let unsupported = |result: Result<_, EngineError>| {
        assert_eq!(result.err().unwrap().class, ErrorClass::UnsupportedVersion);
    };
    unsupported(CorrectionEngine::correct(&state, &correction).map(|_| ()));
    unsupported(CorrectionEngine::correct_durable(&state, id(7850), &correction).map(|_| ()));
    unsupported(
        CorrectionEngine::reinterpret(&state, id(7850), &correction, &policy, None).map(|_| ()),
    );
    let adoption = ordinary(&state, &rows.usd["refund"], 7700);
    unsupported(
        CorrectionEngine::replace_legs(&state, id(7850), &correction, &adoption).map(|_| ()),
    );

    // A segment replacement of A whose closure includes the exchange.
    let (mut state, rows) = exchanging();
    let opening = supported_opening(&mut state);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let state = exchanged(&state, &usd_for_eur(&state, &rows));
    let again = reissued(&state, original, 7800);
    let replacement = SegmentReplacementV1 {
        prior_segment: id(707),
        opening,
        backfill: vec![],
        approved_accounts: vec![account_id(A)],
        transfers: vec![],
        reemissions: vec![ReemissionV1 {
            id: id(7860),
            original,
            replacement: again.replacement[0].clone(),
        }],
    };
    unsupported(SegmentEngine::replace(&state, &replacement).map(|_| ()));
}

/// The synthetic rates file: EUR to USD at 1.08, 1.10 and 1.12, and USD to
/// EUR at 0.9.
const RATES: &str = include_str!("../../../fixtures/fx/rates-2026-11.json");

/// `day` as a civil date.
fn civil(day: &str) -> Date {
    let TemporalValue::Date { civil, .. } = date(day) else {
        panic!("a date")
    };
    civil
}

/// `bytes` parsed by the rates profile, which names USD, EUR and `extra`,
/// as receipt `n` with rows from `n + 1` and the rates record `n + 90`.
fn rates_batch(
    bytes: &[u8],
    n: u32,
    extra: &[UnitDefinition],
) -> Result<CaptureBatchV1, EngineError> {
    let rows: Vec<serde_json::Value> =
        serde_json::from_slice(bytes).map_err(|_| EngineError::invalid())?;
    let context = ImportContextV1 {
        receipt_id: id(n),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: id(102),
            device_id: None,
        },
        captured_at: serde_json::from_str("\"2026-11-21T12:00:00Z\"").unwrap(),
        received_at: serde_json::from_str("\"2026-11-21T13:00:00Z\"").unwrap(),
        coverage: vec![],
        row_ids: (0..u32::try_from(rows.len()).unwrap())
            .map(|i| ImportRowIdsV1 {
                observation: id(n + 1 + 3 * i),
                product: id(n + 2 + 3 * i),
                facet: id(n + 3 + 3 * i),
            })
            .collect(),
    };
    let mut currencies = vec![investments::usd(), eur()];
    currencies.extend_from_slice(extra);
    let profile = RatesProfileV1 {
        schema_version: 1,
        parser_version: "1".into(),
        currencies,
        rates: id(n + 90),
    };
    let input = BoundedEvidence::new("rates.json", bytes.to_vec(), context)?;
    FileParser::parse_rates(input, profile)
}

/// The plan that publishes `bytes` after `state` as receipt `n`.
fn rates_plan(
    state: &DomainState,
    bytes: &[u8],
    n: u32,
    extra: &[UnitDefinition],
) -> Result<DecisionPlan, EngineError> {
    let batch = ValidatedEvidenceBatchV1::new(rates_batch(bytes, n, extra)?)?;
    EvidenceEngine::publish_rates(state, batch)
}

/// `bytes` published after `state` as receipt `n` and admitted by replay.
fn rated(state: &DomainState, bytes: &[u8], n: u32) -> DomainState {
    let plan = rates_plan(state, bytes, n, &[]).unwrap();
    admit(state, &planned(state, &plan)).unwrap()
}

/// The one rates record `plan` holds.
fn rates_of(plan: &DecisionPlan) -> &FxRatesV1 {
    let found: Vec<_> = plan
        .records
        .iter()
        .filter_map(|r| match r {
            AuthoritativeRecordV1::FxRates(x) => Some(x),
            _ => None,
        })
        .collect();
    let [rates] = found.as_slice() else {
        panic!("one rates record")
    };
    rates
}

#[test]
fn cur_023_rates_publish_and_replay() {
    let state = world();
    let plan = rates_plan(&state, RATES.as_bytes(), 8000, &[]).unwrap();
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    let record = rates_of(&plan);
    assert_eq!(
        (record.id, record.schema_version, record.receipt),
        (id(8090), 1, id(8000))
    );
    let listed: Vec<_> = record
        .rates
        .iter()
        .map(|r| {
            (
                r.base,
                r.rate,
                r.observed.clone(),
                r.venue.as_str(),
                r.precision,
            )
        })
        .collect();
    let rate =
        |base: u32, rate: Amount, day: &str| (unit_id(base), rate, date(day), "synthetic-bank", 4);
    assert_eq!(
        listed,
        vec![
            rate(EUR, money(108, 2, 1), "2026-11-05"),
            rate(EUR, money(110, 2, 1), "2026-11-10"),
            rate(EUR, money(112, 2, 1), "2026-11-20"),
            rate(1, money(9, 1, EUR), "2026-11-10"),
        ]
    );

    // Replay readmits the commit.
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(next.through.0, state.through.0 + 1);
    assert_eq!(
        next.records.get(&id(8090)),
        Some(&AuthoritativeRecordV1::FxRates(record.clone()))
    );

    // Replay refuses a commit whose record changes a rate, a day or a venue.
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    let changed = |change: &dyn Fn(&mut FxRateV1)| {
        let mut records = plan.records.clone();
        for r in &mut records {
            if let AuthoritativeRecordV1::FxRates(x) = r {
                change(&mut x.rates[1]);
            }
        }
        candidate(&state, records, batch.clone())
    };
    rejected(&state, &changed(&|r| r.rate = money(111, 2, 1)));
    rejected(&state, &changed(&|r| r.observed = date("2026-11-11")));
    rejected(&state, &changed(&|r| r.venue = "other-bank".into()));
    // The same receipt cannot publish again.
    assert!(rates_plan(&next, RATES.as_bytes(), 8000, &[]).is_err());
}

#[test]
fn cur_023_rate_rows_refused() {
    let mut state = world();
    let seca = investments::seca();
    let plan = InvestmentEngine::declare_security(&state, &seca).unwrap();
    commit_metadata(&mut state, &plan);
    let original: serde_json::Value = serde_json::from_str(RATES).unwrap();
    assert!(rates_plan(&state, RATES.as_bytes(), 8000, &[]).is_ok());
    // The rates file with `change` made is refused, with `extra` units in
    // the profile, and state is unchanged.
    let refused = |change: &dyn Fn(&mut serde_json::Value), extra: &[UnitDefinition]| {
        let mut rows = original.clone();
        change(&mut rows);
        let bytes = serde_json::to_vec(&rows).unwrap();
        let before = (state.through, state.domain_digest, state.records.clone());
        let error = rates_plan(&state, &bytes, 8000, extra).err().unwrap();
        assert_eq!(
            (state.through, state.domain_digest, state.records.clone()),
            before
        );
        error.class
    };
    let invalid = ErrorClass::InvalidReference;

    // A base equal to its quote.
    assert_eq!(
        refused(&|rows| rows[0]["quote"] = "EUR".into(), &[]),
        invalid
    );
    // A code the profile does not name, and one it names that the dataset
    // has not declared.
    assert_eq!(
        refused(&|rows| rows[0]["base"] = "GBP".into(), &[]),
        invalid
    );
    let gbp = UnitDefinition {
        id: unit_id(7060),
        exponent: 2,
        native_code: "GBP".into(),
        kind: UnitKind::Currency,
    };
    refused(&|rows| rows[0]["base"] = "GBP".into(), &[gbp]);
    // A security unit, whether the profile states its kind or calls it a
    // currency.
    let code = seca.unit.native_code.clone();
    let to_security = |rows: &mut serde_json::Value| rows[3]["quote"] = code.clone().into();
    assert_eq!(
        refused(&to_security, std::slice::from_ref(&seca.unit)),
        invalid
    );
    let mislabeled = UnitDefinition {
        kind: UnitKind::Currency,
        ..seca.unit.clone()
    };
    refused(&to_security, &[mislabeled]);
    // A rate of zero.
    assert_eq!(refused(&|rows| rows[0]["rate"] = "0".into(), &[]), invalid);
    // A rate of 1.12345 at precision 4.
    assert_eq!(
        refused(&|rows| rows[2]["rate"] = "1.12345".into(), &[]),
        ErrorClass::PrecisionOrOverflow
    );
    // A precision beyond 18.
    assert_eq!(
        refused(&|rows| rows[0]["precision"] = 19.into(), &[]),
        invalid
    );
    // A second EUR to USD row for 2026-11-10.
    let twice = |rows: &mut serde_json::Value| {
        let mut row = rows[1].clone();
        row["rate"] = "1.11".into();
        rows.as_array_mut().unwrap().push(row);
    };
    assert_eq!(refused(&twice, &[]), invalid);
}

#[test]
fn cur_023_rate_lookup_rules() {
    let (state, rows) = exchanging();
    let state = exchanged(&state, &usd_for_eur(&state, &rows));
    let lookup = |state: &DomainState, base: u32, quote: u32, day: &str| {
        FxEngine::rate(state, unit_id(base), unit_id(quote), civil(day))
            .unwrap()
            .map(|r| r.rate)
    };
    // The exchange quoted 0.9 EUR per USD, which is not a rate.
    assert_eq!(lookup(&state, 1, EUR, "2026-11-30"), None);

    let state = rated(&state, RATES.as_bytes(), 8000);
    assert_eq!(lookup(&state, EUR, 1, "2026-11-12"), Some(money(110, 2, 1)));
    assert_eq!(lookup(&state, EUR, 1, "2026-11-04"), None);
    // USD to EUR is never 1.08 inverted, before or after its EUR to USD
    // rate is observed.
    assert_eq!(lookup(&state, 1, EUR, "2026-11-04"), None);
    assert_eq!(lookup(&state, 1, EUR, "2026-11-07"), None);
    assert_eq!(lookup(&state, 1, EUR, "2026-11-10"), Some(money(9, 1, EUR)));

    // A later commit reports EUR to USD at 1.11 on 2026-11-10, under
    // lower record IDs; on one day the later commit wins.
    let later = serde_json::json!([{
        "base": "EUR", "quote": "USD", "rate": "1.11", "observed": "2026-11-10",
        "venue": "synthetic-bank", "precision": 4
    }]);
    let state = rated(&state, &serde_json::to_vec(&later).unwrap(), 7900);
    assert_eq!(lookup(&state, EUR, 1, "2026-11-12"), Some(money(111, 2, 1)));
    // A later day still wins over a later commit.
    assert_eq!(lookup(&state, EUR, 1, "2026-11-20"), Some(money(112, 2, 1)));
}
