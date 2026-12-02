//! Synthetic currencies and accounts for CUR-023.
//!
//! USD (the recognition fixture's unit 1) and EUR both have exponent 2.
//! Cash account A is the recognition fixture's account 10 in USD, and cash
//! account E is in EUR; both are external assets. XU and XE are the
//! exchange-control accounts in USD and EUR, and FU and FE the expense
//! accounts for fees in USD and EUR. The rows of
//! `fixtures/fx/exchange-usd-eur.csv` and `fixtures/fx/exchange-fees.csv` are
//! imported by original ID.
use super::fixture::*;
use super::investments::{
    account, account_id, commit_metadata, control, import, row_date, unit_id, usd,
};
use currents_domain::catalog::CatalogEngine;
use currents_types::{
    amount::Amount,
    evidence::EvidenceAllocationV1,
    fx::{FxBasisV1, FxFeeV1, FxFeesV1, FxQuoteV1, FxRateTermsV1, FxRequestV1},
    ids::{LegId, RecognitionId, RecordId},
    ledger::{
        FinancialEventV1, FinancialLegV1, PostingV1, UnitCatalogV1, UnitDefinition, UnitKind,
    },
    measure::{Money, Rate},
    policy::{DatePolicyReferenceV1, PolicyReferenceV1},
    recognition::{
        AccountOriginV1, AdoptedLegV1, ControlRoleV1, RecognitionTermsV1, SourceFacetBindingV1,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    state::DomainState,
    time::SourceValue,
};
use std::collections::BTreeMap;

pub const EUR: u32 = 7000;
/// Cash account A, in USD.
pub const A: u32 = 10;
/// Cash account E, in EUR.
pub const E: u32 = 7010;
/// Exchange-control account XU, in USD.
pub const XU: u32 = 7020;
/// Exchange-control account XE, in EUR.
pub const XE: u32 = 7030;
/// Fee expense account FU, in USD.
pub const FU: u32 = 7060;
/// Fee expense account FE, in EUR.
pub const FE: u32 = 7070;

pub fn eur() -> UnitDefinition {
    UnitDefinition {
        id: unit_id(EUR),
        exponent: 2,
        native_code: "EUR".into(),
        kind: UnitKind::Currency,
    }
}

/// `coefficient` at `scale` in `unit`.
pub fn money(coefficient: i128, scale: u8, unit: u32) -> Amount {
    Amount::new(coefficient, scale, unit_id(unit)).unwrap()
}

/// `amount` as money, checked against USD or EUR as the fixtures declare
/// them.
pub fn money_in(amount: Amount) -> Money {
    let unit = [usd(), eur()]
        .into_iter()
        .find(|u| u.id == amount.unit_id())
        .unwrap();
    Money::of(amount, &unit, "amount").unwrap()
}

/// `cents` hundredths of USD.
pub fn usd_cents(cents: i128) -> Amount {
    money(cents, 2, 1)
}

/// `cents` hundredths of EUR.
pub fn eur_cents(cents: i128) -> Amount {
    money(cents, 2, EUR)
}

/// The recognition fixture's monetary state with EUR declared, and E, XU,
/// XE, FU and FE committed.
pub fn world() -> DomainState {
    let mut state = monetary_state();
    state.records_mut().insert(
        id(EUR + 1),
        AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: id(EUR + 1),
            revision: RevisionV1::first(id(EUR + 1)),
            units: vec![eur()],
        }),
    );
    let index = state.accounting_mut().unwrap();
    index.units.insert(unit_id(EUR), eur());
    for request in [
        account(E, unit_id(EUR), AccountOriginV1::External),
        account(XU, unit_id(1), control(ControlRoleV1::ExchangeControl)),
        account(XE, unit_id(EUR), control(ControlRoleV1::ExchangeControl)),
        account(FU, unit_id(1), control(ControlRoleV1::ExpenseFlow)),
        account(FE, unit_id(EUR), control(ControlRoleV1::ExpenseFlow)),
    ] {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        commit_metadata(&mut state, &plan);
    }
    state
}

/// The imported exchange rows by original ID: USD rows on A, EUR rows on E.
pub struct Rows {
    pub usd: BTreeMap<String, SourceFacetBindingV1>,
    pub eur: BTreeMap<String, SourceFacetBindingV1>,
}

/// The header and the rows of both fixtures in `code`.
fn rows_in(code: &str) -> String {
    let exchanges = include_str!("../../../../fixtures/fx/exchange-usd-eur.csv");
    let fees = include_str!("../../../../fixtures/fx/exchange-fees.csv");
    let mut lines = exchanges.lines();
    let mut kept = vec![lines.next().unwrap()];
    let rows = lines.chain(fees.lines().skip(1));
    kept.extend(rows.filter(|line| line.split(',').nth(2) == Some(code)));
    kept.join("\n") + "\n"
}

/// `world()` with the synthetic exchange rows imported.
pub fn exchanging() -> (DomainState, Rows) {
    let mut state = world();
    // Frozen entries name each account by its native path.
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    let usd = import(&mut state, &rows_in("USD"), usd(), 7100);
    let eur = import(&mut state, &rows_in("EUR"), eur(), 7200);
    (state, Rows { usd, eur })
}

/// 0.9 EUR per USD, quoted at 2026-11-10T14:00Z by `synthetic-bank`.
pub fn quote() -> FxQuoteV1 {
    FxQuoteV1 {
        rate: Rate {
            per: unit_id(1),
            price: money_in(money(9, 1, EUR)),
        },
        quoted_at: serde_json::from_value(serde_json::json!({
            "kind": "Instant",
            "utc": "2026-11-10T14:00:00Z",
            "original_offset": null,
            "original_zone": null,
            "precision": "Second",
            "original_text": "2026-11-10T14:00Z"
        }))
        .unwrap(),
        source: "synthetic-bank".into(),
    }
}

/// The validated terms of `request`.
pub fn rate(request: &mut FxRequestV1) -> &mut FxRateTermsV1 {
    let FxBasisV1::Validated(terms) = &mut request.basis else {
        panic!("a validated request")
    };
    terms
}

/// Exchange request `n` of `paid` on A for `received` on E at `quote()`,
/// with a 0.01 EUR increment and no fees. Its IDs start at `n`: the request,
/// its event, the source leg, the destination leg, the recognition, its
/// lineage, then its postings A, XU, E and XE.
pub fn exchange(
    state: &DomainState,
    n: u32,
    paid: &SourceFacetBindingV1,
    received: &SourceFacetBindingV1,
) -> FxRequestV1 {
    charged(state, n, paid, received, None, None)
}

/// `exchange(state, n, paid, received)` with a source fee of `source_fee`
/// USD on FU and a destination fee of `destination_fee` EUR on FE, when
/// given. The control postings take the converted amounts, and each fee
/// posts once: FU as posting `n + 10` and FE as posting `n + 11`.
pub fn charged(
    state: &DomainState,
    n: u32,
    paid: &SourceFacetBindingV1,
    received: &SourceFacetBindingV1,
    source_fee: Option<Amount>,
    destination_fee: Option<Amount>,
) -> FxRequestV1 {
    let mut adopted = interpretation();
    adopted.evidence = vec![
        RecordId::from(paid.observation),
        received.observation.into(),
    ];
    let leg = |k: u32, binding: &SourceFacetBindingV1, account: u32| AdoptedLegV1 {
        leg: FinancialLegV1 {
            id: id::<LegId>(n + k),
            event_id: id(n + 1),
            account_id: account_id(account),
            movement: binding.amount,
            allocations: vec![EvidenceAllocationV1 {
                observation: binding.observation,
                facet: binding.facet,
                amount: binding.amount,
            }],
            effective: row_date(state, binding),
            posting: row_date(state, binding),
            unresolved_residual: SourceValue::Absent,
            interpretation: SourceValue::Known(adopted.clone()),
        },
        sources: vec![binding.clone()],
    };
    let source = leg(2, paid, A);
    let destination = leg(3, received, E);
    let posting = |k: u32, account: u32, leg: &AdoptedLegV1, amount: Amount| PostingV1 {
        id: id(n + k),
        account_id: account_id(account),
        amount,
        effective: leg.leg.effective.clone(),
        posting: leg.leg.posting.clone(),
    };
    // Each control posting offsets its leg's movement and fee.
    let offset = |leg: &AdoptedLegV1, fee: Option<Amount>| {
        let movement = leg.leg.movement;
        fee.map_or(movement, |f| movement.checked_add(&f, "amount").unwrap())
            .checked_neg()
            .unwrap()
    };
    let mut postings = vec![
        posting(6, A, &source, source.leg.movement),
        posting(7, XU, &source, offset(&source, source_fee)),
        posting(8, E, &destination, destination.leg.movement),
        posting(9, XE, &destination, offset(&destination, destination_fee)),
    ];
    let fee = |amount: Amount, account: u32| FxFeeV1 {
        amount: money_in(amount),
        account: account_id(account),
    };
    if let Some(amount) = source_fee {
        postings.push(posting(10, FU, &source, amount));
    }
    if let Some(amount) = destination_fee {
        postings.push(posting(11, FE, &destination, amount));
    }
    let fees = FxFeesV1 {
        source: source_fee.map(|amount| fee(amount, FU)),
        destination: destination_fee.map(|amount| fee(amount, FE)),
    };
    FxRequestV1 {
        id: id(n),
        event: FinancialEventV1 {
            id: id(n + 1),
            legs: vec![source.leg.id, destination.leg.id],
            interpretation: SourceValue::Known(adopted.clone()),
        },
        terms: RecognitionTermsV1 {
            recognition_id: id::<RecognitionId>(n + 4),
            lineage: id(n + 5),
            postings,
            bookkeeping_date: source.leg.effective.clone(),
            date_policy: DatePolicyReferenceV1 {
                identity: id(103),
                version: 1,
            },
        },
        source,
        destination,
        fees,
        basis: FxBasisV1::Validated(FxRateTermsV1 {
            quote: quote(),
            increment: money_in(eur_cents(1)),
        }),
        source_control: account_id(XU),
        destination_control: account_id(XE),
        interpretation: adopted,
        governing_policy: PolicyReferenceV1 {
            identity: id(104),
            version: 1,
        },
    }
}
