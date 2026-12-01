//! CUR-023 synthetic FX rates through the public parser and evidence
//! validation. Every currency, rate and venue is invented.
use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
use currents_domain::evidence::ValidatedEvidenceBatchV1;
use currents_types::{
    amount::Amount,
    evidence::{
        CaptureFormatV1, ImportContextV1, ImportFormatV1, ImportRowIdsV1, ObservationKind,
        ParserProfileV1, RatesProfileV1, SourceIdentityV1,
    },
    ids::Id,
    ledger::{UnitDefinition, UnitKind},
    time::{SourceValue, TemporalValue},
};

fn id<T: Id>(n: u32) -> T {
    T::new(format!("00000000-0000-0000-0000-{n:012}").parse().unwrap()).unwrap()
}

fn currency(n: u32, code: &str) -> UnitDefinition {
    UnitDefinition {
        id: id(n),
        exponent: 2,
        native_code: code.into(),
        kind: UnitKind::Currency,
    }
}

fn usd() -> UnitDefinition {
    currency(1, "USD")
}

fn eur() -> UnitDefinition {
    currency(7000, "EUR")
}

/// `rows` row identities from receipt 8000: row `i` has observation
/// `8001 + 3i`, then its product and facet.
fn context(rows: u32) -> ImportContextV1 {
    ImportContextV1 {
        receipt_id: id(8000),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: id(102),
            device_id: None,
        },
        captured_at: serde_json::from_str("\"2026-11-21T12:00:00Z\"").unwrap(),
        received_at: serde_json::from_str("\"2026-11-21T13:00:00Z\"").unwrap(),
        coverage: vec![],
        row_ids: (0..rows)
            .map(|i| ImportRowIdsV1 {
                observation: id(8001 + 3 * i),
                product: id(8002 + 3 * i),
                facet: id(8003 + 3 * i),
            })
            .collect(),
    }
}

#[test]
fn cur_023_rates_parse_rows() {
    let bytes = include_bytes!("../../../fixtures/fx/rates-2026-11.json");
    let rows: Vec<serde_json::Value> = serde_json::from_slice(bytes).unwrap();
    let profile = RatesProfileV1 {
        schema_version: 1,
        parser_version: "1".into(),
        currencies: vec![usd(), eur()],
        rates: id(8090),
    };
    let input = BoundedEvidence::new("rates.json", bytes.to_vec(), context(4)).unwrap();
    let batch = FileParser::parse_rates(input, profile).unwrap();

    // One Valuation observation per row, reporting the row's fields in file
    // order, dated on the day observed.
    assert_eq!(batch.observations.len(), 4);
    for (observation, row) in batch.observations.iter().zip(&rows) {
        assert_eq!(observation.semantic_kind, ObservationKind::Valuation);
        let reported: Vec<_> = observation
            .reported_fields
            .iter()
            .map(|f| (f.name.as_str(), f.value.clone()))
            .collect();
        let known = |name: &str| SourceValue::Known(row[name].to_string().replace('"', ""));
        assert_eq!(
            reported,
            ["base", "quote", "rate", "observed", "venue", "precision"]
                .map(|name| (name, known(name)))
        );
        let observed = row["observed"].as_str().unwrap();
        assert!(matches!(&observation.temporal,
            TemporalValue::Date { civil, original_text }
                if civil.to_string() == observed && original_text == observed));
    }

    // Each facet states the rate in the quote currency.
    let rate = |coefficient: i128, scale: u8, unit: UnitDefinition| {
        SourceValue::Known(Amount::new(coefficient, scale, unit.id).unwrap())
    };
    let facets: Vec<_> = batch
        .products
        .iter()
        .map(|p| {
            let [facet] = p.product.facets.as_slice() else {
                panic!("one facet")
            };
            assert_eq!(facet.kind, ObservationKind::Valuation);
            facet.amount.clone()
        })
        .collect();
    assert_eq!(
        facets,
        vec![
            rate(108, 2, usd()),
            rate(110, 2, usd()),
            rate(112, 2, usd()),
            rate(9, 1, eur()),
        ]
    );

    // The rates draft names each observation, its base and its rate.
    let CaptureFormatV1::SyntheticRates(record) = &batch.format else {
        panic!("a rates batch")
    };
    assert_eq!((record.id, record.receipt), (id(8090), id(8000)));
    let drafted: Vec<_> = record
        .rates
        .iter()
        .map(|r| {
            let price = r.rate.price.amount();
            (r.observation, r.rate.per, SourceValue::Known(price))
        })
        .collect();
    let observations: Vec<_> = batch.observations.iter().map(|o| o.id).collect();
    let bases = [eur().id, eur().id, eur().id, usd().id];
    let expected: Vec<_> = observations
        .into_iter()
        .zip(bases)
        .zip(facets)
        .map(|((o, b), r)| (o, b, r))
        .collect();
    assert_eq!(drafted, expected);
    assert!(
        record
            .rates
            .iter()
            .all(|r| r.venue == "synthetic-bank" && r.precision == 4)
    );
    assert!(ValidatedEvidenceBatchV1::new(batch).is_ok());

    // The ordinary CSV profile does not read rates.
    let profile = ParserProfileV1 {
        schema_version: 1,
        format: ImportFormatV1::SyntheticRates,
        parser_version: "1".into(),
        unit: usd(),
    };
    let input = BoundedEvidence::new("rates.json", bytes.to_vec(), context(4)).unwrap();
    assert!(FileParser::parse(input, profile).is_err());
}
