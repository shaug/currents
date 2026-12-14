//! A synthetic history that holds a record of every `AuthoritativeRecordV1`
//! kind a routed command or the genesis commit writes, committed through one
//! service that it never reopens. Each family follows the route test it
//! comes from, with IDs moved where two families would share one: segments
//! and corrections (`correction_routes.rs`), the investment, currency and
//! loan commands (`route_commands.rs`), planning (`forecast_matching.rs`)
//! and reconciliation (`reconciliation_claims.rs`). The including test
//! supplies the support modules this file names. All input is synthetic.
use super::{
    claims, fixture, generations, security_transfers, segments, support, support_financial::*,
    transfer_fixtures,
};
use currents_acquisition::{
    capture::BoundedEvidence, identity::RelationshipSourceParser, parse::FileParser,
};
use currents_domain::{catalog::CatalogEngine, reconciliation::ReconciliationEngine};
use currents_protocol::{
    CommandBodyV1, OperationV1, ProposalOutputV1, ProposeOrganizationV1, decode,
};
use currents_service::{DomainPlanner, ImportEvidence};
use currents_types::{
    associations::{RelationshipAmountCorrectionV1, RelationshipCorrectionProfileV1},
    evidence::{
        CaptureBatch, HoldingsProfile, HoldingsSecurity, ImportContext, ImportFormat, ImportRowIds,
        ObservationKind, ParserProfile, RatesProfile, SourceAliasV1, SourceIdentityV1,
    },
    ids::{CorrectionRevisionId, Fraction, LegId, Ordinal, RecognitionId},
    ledger::{
        AccountAliasV1, AccountClass, CorrectionChangeV1, CorrectionRequestV1, CorrectionV1,
        NormalSign, ReinterpretationV1, UnitDefinition, UnitKind,
    },
    organization::{OrganizationFieldV1, ProposedValueV1},
    planning::{
        ForecastAssumptionV1, OccurrenceKeyV1, OccurrenceMatchV1, PlanningAmountsV1,
        StartingInclusionV1,
    },
    policy::{AgentReadsV1, PolicyChangeV1, SetAgentAccessV1, SetDatasetPolicyV1},
    recognition::{
        AccountOriginV1, CatalogRequestV1, ControlRoleV1, InternalAccountV1, PendingExpiryV1,
    },
    reconciliation::DisputeReconciliationV1,
    records::{AuthoritativeRecordV1, ReviewDisposition, RevisionV1},
    requests::ReviewDispositionV1,
    segments::TransferJoinV1,
    time::{DateBasis, DateScope, SourceValue},
};
use fixture::{KindMut, MovementsOf, TermsMut};
use std::{path::Path, sync::Arc};

/// The template's checking, expense, unresolved equity and opening equity
/// accounts, and wages.
const CHECKING: u32 = 10;
const EXPENSE: u32 = 30;
const UNRESOLVED: u32 = 40;
const EQUITY: u32 = 50;
const WAGES: u32 = 45;
/// Savings S and the clearing account 80 that its transfer to account C
/// passes through, as `cur_016_1_cross_account_backfill` sends it from
/// account A, and the family that holds C's receipt.
const SAVINGS: u32 = 20;
const C: u32 = 60;
const CLEARING: u32 = 80;
const CROSS_FAMILY: u32 = 1600;
/// Genesis evidence beside the segment family's 2900, 3000 and 3100.
const DEPOSIT: u32 = 3500;
const EXPIRED: u32 = 4100;
const MATCHED: u32 = 4200;
/// EUR, security SECA's unit, and the accounts the investment family names
/// twice: quantity Q and Q2, carrying K2 and clearing T.
const EUR: u32 = 7000;
const SECA_UNIT: u32 = 6001;
const Q: u32 = 6100;
const Q2: u32 = 6180;
const K2: u32 = 6190;
const T: u32 = 6280;
/// The security transfer's rows.
const TRANSFER_ROWS: u32 = 7700;

fn internal(role: ControlRoleV1) -> AccountOriginV1 {
    AccountOriginV1::Internal(InternalAccountV1 {
        role,
        created_at: fixture::date("2026-01-01"),
    })
}

/// Account `n` in unit `unit`, with component `n + 1` and revision `n + 2`.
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

/// Currency `code` as unit `n`, with exponent 2.
fn currency(n: u32, code: &str) -> UnitDefinition {
    UnitDefinition {
        id: fixture::id(n),
        exponent: 2,
        native_code: code.into(),
        kind: UnitKind::Currency,
    }
}

/// The import context of receipt `n` with `rows` rows, each row's
/// observation, product and facet the next three IDs.
fn context(n: u32, rows: u32) -> ImportContext {
    ImportContext {
        receipt_id: fixture::id(n),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: fixture::id(102),
            device_id: None,
        },
        captured_at: serde_json::from_str("\"2026-11-11T12:00:00Z\"").unwrap(),
        received_at: serde_json::from_str("\"2026-11-12T13:00:00Z\"").unwrap(),
        coverage: vec![],
        row_ids: (0..rows)
            .map(|i| ImportRowIds {
                observation: fixture::id(n + 1 + 3 * i),
                product: fixture::id(n + 2 + 3 * i),
                facet: fixture::id(n + 3 + 3 * i),
            })
            .collect(),
    }
}

/// The capture of `csv` in `unit` under receipt `receipt`.
fn csv(receipt: u32, csv: &str, unit: UnitDefinition) -> CaptureBatch {
    let rows = u32::try_from(csv.lines().count() - 1).unwrap();
    let input = BoundedEvidence::new("synthetic.csv", csv.into(), context(receipt, rows));
    let profile = ParserProfile {
        format: ImportFormat::SyntheticCsv,
        parser_version: "1".into(),
        unit,
    };
    FileParser::parse(input.unwrap(), profile).unwrap()
}

/// The operation of the golden command `kind` in the contract fixtures.
pub fn golden(kind: &str) -> OperationV1 {
    let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../../fixtures/contracts/v1/specified-commands.json"
    ))
    .unwrap();
    let case = cases
        .into_iter()
        .find(|c| c["operation"]["kind"] == kind)
        .unwrap();
    decode::<CommandBodyV1>(&serde_json::to_vec(&case).unwrap())
        .unwrap()
        .operation
}

/// The golden reinvestment, with every leg, posting and bookkeeping date on
/// `day`.
fn reinvestment(day: &str) -> OperationV1 {
    let OperationV1::RecordReinvestment(mut request) = golden("RecordReinvestment") else {
        panic!("a reinvestment")
    };
    let date = fixture::date(day);
    let purchase = &mut request.purchase;
    let sides = purchase.cash.iter_mut().chain(&mut purchase.quantity);
    let legs = (request.dividend.legs.iter_mut()).chain(sides);
    for item in legs {
        item.leg.effective = date.clone();
        item.leg.posting = date.clone();
    }
    for terms in [request.dividend.terms_mut(), &mut request.purchase.terms] {
        terms.bookkeeping_date = date.clone();
        for posting in &mut terms.postings {
            posting.effective = date.clone();
            posting.posting = date.clone();
        }
    }
    OperationV1::RecordReinvestment(request)
}

/// The service that commits the history, and the serial of its last
/// command.
pub struct EveryVariant {
    pub f: support::Fixture,
    serial: u128,
}
impl EveryVariant {
    async fn run(&mut self, operation: OperationV1) {
        self.serial += 1;
        submit(&mut self.f, self.serial, operation).await;
    }
    async fn import(&mut self, evidence: ImportEvidence) {
        self.serial += 1;
        submit_import(&mut self.f, self.serial, evidence).await;
    }
    async fn declare(&mut self, requests: impl IntoIterator<Item = CatalogRequestV1>) {
        for request in requests {
            self.run(OperationV1::SetAccountCatalog(request)).await;
        }
    }
    async fn golden(&mut self, kind: &str) -> OperationV1 {
        let operation = golden(kind);
        self.run(operation.clone()).await;
        operation
    }

    /// The history, in a new service at `path`.
    pub async fn new(path: &Path) -> Self {
        let mut h = Self::through_loan(path).await;
        h.after_loan().await;
        h
    }

    /// The history's ledger families, through the loan family, in a new
    /// service at `path`. `after_loan` commits the rest.
    pub async fn through_loan(path: &Path) -> Self {
        use ObservationKind::{Balance, Movement};
        let evidence = [
            (2900, 3300, "2026-11-01", Balance),
            (3000, 4300, "2026-10-30", Balance),
            (3100, -1000, "2026-10-31", Movement),
            (DEPOSIT, 1200, "2026-11-03", Movement),
            // The bank row that pays the golden loan payment.
            (5000, -1000, "2026-11-15", Movement),
            // The purchase the organization family categorizes.
            (4000, -96, "2026-11-01", Movement),
            (EXPIRED, -96, "2026-11-01", Movement),
            (MATCHED, -96, "2027-02-03", Movement),
        ];
        let texts = evidence.map(|(n, value, day, _)| format!("Synthetic {n}: {value} on {day}"));
        let retained: Vec<_> = (evidence.iter().zip(&texts))
            .map(|(&(n, value, day, kind), text)| RetainedEvidence {
                n,
                value,
                day,
                kind,
                text,
            })
            .collect();
        // No route writes an alias record, so genesis declares account 90's
        // component with one, and a catalog revision follows.
        let genesis = account(90, 1, AccountClass::Asset, AccountOriginV1::External);
        let declared = CatalogEngine::set(&fixture::state(), &genesis).unwrap();
        let alias = AccountAliasV1 {
            id: fixture::id(95),
            account_id: genesis.catalog.account_id,
            alias: SourceAliasV1 {
                source: SourceIdentityV1 {
                    source: "synthetic".into(),
                    connection_id: fixture::id(102),
                    device_id: None,
                },
                original_id: "genesis-alias".into(),
            },
        };
        let mut declared: Vec<_> = (declared.records.into_iter())
            .filter(|r| matches!(r, AuthoritativeRecordV1::AccountComponent(_)))
            .collect();
        declared.push(AuthoritativeRecordV1::AccountAlias(alias));
        let (f, _) = bootstrap_genesis_with(
            path,
            &retained,
            |_, _, _| {},
            Arc::new(DomainPlanner),
            &[currency(EUR, "EUR")],
            Some("America/New_York"),
            declared,
        )
        .await;
        let mut h = Self { f, serial: 62_100 };
        declare_template(&mut h.f, &fixture::monetary_state()).await;
        h.declare([genesis]).await;
        h.segments().await;
        h.correction().await;
        h.expiry().await;
        h.investments().await;
        h.currencies().await;
        h.loan().await;
        h
    }

    /// The planning, reconciliation, organization, parse, review and policy
    /// families.
    pub async fn after_loan(&mut self) {
        self.planning().await;
        self.reconciliation().await;
        self.organization().await;
        self.relationship_parse().await;
        self.review_and_policy().await;
    }

    /// Savings opens at 3,300 USD on 2026-11-01 in segment 707. A transfer
    /// family holds C's receipt of 1,000 USD on 2026-11-02 through clearing.
    /// A replacement reopens savings at 4,300 USD on 2026-10-30 and
    /// backfills its send on 2026-10-31, which joins the family and emits
    /// C's recognition again.
    async fn segments(&mut self) {
        use AccountClass::*;
        let external = AccountOriginV1::External;
        self.declare([
            account(SAVINGS, 1, Asset, external.clone()),
            account(WAGES, 1, Income, internal(ControlRoleV1::IncomeFlow)),
            account(C, 1, Asset, external),
            account(CLEARING, 1, Asset, internal(ControlRoleV1::Clearing)),
        ])
        .await;
        let rows = transfer_fixtures::cross_account_rows();
        publish_relationship_rows(&mut self.f, 1500, rows.clone()).await;
        let capture = fixture::id(1501);
        let family = transfer_fixtures::clearing_family(capture, &rows, CROSS_FAMILY, &[(C, 1)]);
        self.run(OperationV1::AssociateLegs(family)).await;
        let opening = segments::opening_draft(
            segments::retained(2900, 3300),
            700,
            SAVINGS,
            707,
            "2026-11-01",
        );
        self.run(OperationV1::AdoptActivity(opening)).await;
        let mut replacement = segments::replacement_request(
            SAVINGS,
            3000,
            (4300, "2026-10-30"),
            (-1000, "2026-10-31", "2026-10-31"),
        );
        replacement.approved_accounts = [SAVINGS, EQUITY, CLEARING, C].map(fixture::id).to_vec();
        let backfill = replacement.movements_mut();
        backfill.movements[0].terms_mut().postings[1].account_id = fixture::id(CLEARING);
        backfill.transfers = vec![TransferJoinV1 {
            revision: fixture::id(3900),
            prior_revision: fixture::id(CROSS_FAMILY + 50),
            leg: fixture::id::<LegId>(3111),
            source: transfer_fixtures::row_fact(capture, "send-a"),
        }];
        let receipt = CROSS_FAMILY + 10;
        backfill.reemissions = vec![transfer_fixtures::reemission(
            &self.f.state(),
            receipt,
            3800,
        )];
        self.run(OperationV1::ReplaceAccountingSegment(replacement))
            .await;
    }

    /// A 1,200 USD deposit to checking against unresolved equity, which a
    /// correction reinterprets as wages.
    async fn correction(&mut self) {
        let day = "2026-11-03";
        let mut deposit = segments::dated_draft(
            segments::retained(DEPOSIT, 1200),
            DEPOSIT + 10,
            CHECKING,
            UNRESOLVED,
            day,
            day,
        );
        deposit.movement_mut().unresolved_account = Some(fixture::id(UNRESOLVED));
        let original: RecognitionId = deposit.terms().unwrap().recognition_id;
        let governing = deposit.governing_policy.clone();
        self.run(OperationV1::AdoptActivity(deposit)).await;
        let mut replacement = self.f.state().records().find(original).unwrap().clone();
        replacement.id = fixture::id(DEPOSIT + 20);
        for (posting, n) in replacement.postings.iter_mut().zip(DEPOSIT + 21..) {
            posting.id = fixture::id(n);
        }
        replacement.postings[1].account_id = fixture::id(WAGES);
        let revision: CorrectionRevisionId = fixture::id(DEPOSIT + 30);
        self.run(OperationV1::CorrectRecognition(CorrectionRequestV1 {
            revision,
            correction: CorrectionV1 {
                active_recognition: original,
                replacement: vec![replacement],
                remapping: vec![],
                reason: "The unexplained deposit is wages".into(),
            },
            change: CorrectionChangeV1::Reinterpretation(ReinterpretationV1 {
                governing_policy: governing,
                unresolved_account: None,
            }),
        }))
        .await;
    }

    /// A pending hold on checking that the owner expires.
    async fn expiry(&mut self) {
        let hold = fixture::pending(segments::retained(EXPIRED, -96), EXPIRED + 10);
        self.run(OperationV1::AdoptActivity(hold.clone())).await;
        self.run(OperationV1::ExpirePending(PendingExpiryV1 {
            id: fixture::id(EXPIRED + 20),
            pending_adoption: hold.adoption_id,
            interpretation: hold.interpretation.clone(),
            governing_policy: hold.governing_policy,
        }))
        .await;
    }

    /// The `cur_022_wire_investment_commands` route sequence, the `cur_021`
    /// dividend on checking that buys one more SECA share for P, and a
    /// holdings snapshot of Q.
    async fn investments(&mut self) {
        use AccountClass::*;
        let OperationV1::DeclareSecurity(security) = self.golden("DeclareSecurity").await else {
            panic!("a security declaration")
        };
        let external = AccountOriginV1::External;
        self.declare([
            account(Q, SECA_UNIT, Asset, external.clone()),
            account(Q2, SECA_UNIT, Asset, external),
            account(6110, 1, Asset, internal(ControlRoleV1::InvestmentCarrying)),
            account(K2, 1, Asset, internal(ControlRoleV1::InvestmentCarrying)),
            account(
                6120,
                SECA_UNIT,
                Equity,
                internal(ControlRoleV1::QuantityControl),
            ),
            account(6130, 1, Equity, internal(ControlRoleV1::DisposalClearing)),
            account(6160, 1, Income, internal(ControlRoleV1::RealizedGain)),
            account(6170, 1, Income, internal(ControlRoleV1::IncomeFlow)),
            account(T, SECA_UNIT, Asset, internal(ControlRoleV1::Clearing)),
        ])
        .await;
        let OperationV1::DeclarePosition(mut position) = self.golden("DeclarePosition").await
        else {
            panic!("a position declaration")
        };
        position.id = fixture::id(6210);
        position.quantity_account = fixture::id(Q2);
        position.carrying_account = fixture::id(K2);
        self.run(OperationV1::DeclarePosition(position)).await;
        let cash = "original_id,amount,unit,effective,description\n\
            buy,-45.00,USD,2026-02-02,synthetic buy of 3 SECA\n\
            cash-in-lieu,6.00,USD,2026-04-01,synthetic cash in lieu of 0.5 SECA\n";
        let cash = csv(8000, cash, currency(1, "USD"));
        self.import(ImportEvidence::new(cash).unwrap()).await;
        let quantity = "original_id,amount,unit,effective,description\n\
            buy,3,SCA,2026-02-02,synthetic buy of 3 SECA\n";
        let quantity = csv(8100, quantity, security.unit.clone());
        self.import(ImportEvidence::new(quantity).unwrap()).await;
        self.golden("RecordTrade").await;
        let rows = security_transfers::movement_rows(&[
            ("send-x", "2026-03-02", "-1", "SCA"),
            ("receipt-y", "2026-03-03", "1", "SCA"),
        ]);
        publish_relationship_rows(&mut self.f, TRANSFER_ROWS, rows.clone()).await;
        let family = security_transfers::security_family(
            fixture::id(TRANSFER_ROWS + 1),
            &rows,
            7800,
            &[(Q, 0, SECA_UNIT, T), (Q2, 1, SECA_UNIT, T)],
        );
        self.run(OperationV1::AssociateLegs(family)).await;
        for kind in [
            "TransferLots",
            "RecordCorporateAction",
            "AdoptDisposalBasis",
            "CorrectSplit",
        ] {
            self.golden(kind).await;
        }
        // The reinvestment follows the split, which already posted the
        // quantity held before it.
        let day = "2026-05-01";
        let cash = format!(
            "original_id,amount,unit,effective,description\n\
            dividend,15.00,USD,{day},synthetic SECA dividend\n\
            reinvest,-15.00,USD,{day},synthetic reinvested dividend\n"
        );
        let cash = csv(8300, &cash, currency(1, "USD"));
        self.import(ImportEvidence::new(cash).unwrap()).await;
        let quantity = format!(
            "original_id,amount,unit,effective,description\n\
            reinvest,1,SCA,{day},synthetic reinvested dividend\n"
        );
        let quantity = csv(8350, &quantity, security.unit.clone());
        self.import(ImportEvidence::new(quantity).unwrap()).await;
        self.run(reinvestment(day)).await;
        let holdings = include_bytes!("../../../../fixtures/fx/holdings-q-2026-11-29.json");
        let profile = HoldingsProfile {
            parser_version: "1".into(),
            currency: currency(1, "USD"),
            securities: vec![HoldingsSecurity {
                identifier: security.security.source_identifiers[0].clone(),
                security: security.security.id,
                unit: security.unit,
            }],
            snapshot: fixture::id(9590),
        };
        let input = BoundedEvidence::new("holdings.json", holdings.to_vec(), context(9500, 2));
        let capture = FileParser::parse_holdings(input.unwrap(), profile).unwrap();
        self.import(ImportEvidence::new(capture).unwrap()).await;
    }

    /// The `cur_023` exchange of 100.00 USD for 90.00 EUR, a rates file and
    /// the owner's declaration of GBP.
    async fn currencies(&mut self) {
        use AccountClass::*;
        self.declare([
            account(7010, EUR, Asset, AccountOriginV1::External),
            account(7020, 1, Equity, internal(ControlRoleV1::ExchangeControl)),
            account(7030, EUR, Equity, internal(ControlRoleV1::ExchangeControl)),
        ])
        .await;
        let (usd, eur) = (currency(1, "USD"), currency(EUR, "EUR"));
        let header = "original_id,amount,unit,effective,description\n";
        for (receipt, row, unit) in [
            (
                7100,
                "exchange,-100.00,USD,2026-11-10,synthetic USD paid",
                &usd,
            ),
            (
                7200,
                "exchange,90.00,EUR,2026-11-10,synthetic EUR received",
                &eur,
            ),
        ] {
            let capture = csv(receipt, &format!("{header}{row}\n"), unit.clone());
            self.import(ImportEvidence::new(capture).unwrap()).await;
        }
        self.golden("RecordFxExchange").await;
        let rates = include_bytes!("../../../../fixtures/fx/rates-2026-11.json");
        let profile = RatesProfile {
            parser_version: "1".into(),
            currencies: vec![usd, eur],
            rates: fixture::id(7590),
        };
        let input = BoundedEvidence::new("rates.json", rates.to_vec(), context(7500, 4));
        let capture = FileParser::parse_rates(input.unwrap(), profile).unwrap();
        self.import(ImportEvidence::new(capture).unwrap()).await;
        self.golden("DeclareCurrency").await;
    }

    /// The `cur_024` manual observation of half-owned house 5100, and the
    /// payment of mortgage 5110 from checking, with fees 5130 and an
    /// unresolved remainder on 5140.
    async fn loan(&mut self) {
        use AccountClass::*;
        let mut house = account(5100, 1, Asset, AccountOriginV1::External);
        house.ownership.share = Fraction::new(1, 2).unwrap();
        self.declare([
            house,
            account(5110, 1, Liability, AccountOriginV1::External),
            account(5120, 1, Expense, internal(ControlRoleV1::ExpenseFlow)),
            account(5130, 1, Expense, internal(ControlRoleV1::ExpenseFlow)),
            account(5140, 1, Equity, internal(ControlRoleV1::UnresolvedEquity)),
        ])
        .await;
        self.golden("RecordManualPosition").await;
        self.golden("RecordLoanPayment").await;
    }

    /// The gym membership's two generations, a hold matched to its first
    /// occurrence, an assumption, a scenario and a saved forecast.
    async fn planning(&mut self) {
        let mut hold = fixture::pending(segments::retained(MATCHED, -96), MATCHED + 10);
        for item in &mut hold.legs {
            item.leg.effective = fixture::date("2027-02-03");
            item.leg.posting = fixture::date("2027-02-03");
        }
        self.run(OperationV1::AdoptActivity(hold)).await;
        let OperationV1::SetCommitment(base) = golden("SetCommitment") else {
            panic!("a commitment")
        };
        let (first, second) = generations::gym(&base);
        self.run(OperationV1::SetCommitment(first.clone())).await;
        self.run(OperationV1::SetCommitment(second.clone())).await;
        self.run(OperationV1::SetOccurrenceMatch(OccurrenceMatchV1 {
            id: fixture::id(9850),
            occurrence: OccurrenceKeyV1 {
                commitment_id: first.id,
                series_generation: 1,
                ordinal: Ordinal(1),
            },
            planned_leg: first.legs[0].id,
            economic_leg: fixture::id(MATCHED + 11),
            allocation_version: 1,
            amount: fixture::amount(-40),
            inclusion: StartingInclusionV1::Unknown,
            pending: true,
        }))
        .await;
        let id = fixture::id(9710);
        self.run(OperationV1::SetForecastAssumption(ForecastAssumptionV1 {
            id,
            revision: RevisionV1::first(id),
            account: fixture::id(CHECKING),
            category: None,
            dates: DateScope {
                start: None,
                end: Some(generations::day("2026-10-31").0),
                basis: DateBasis::Effective,
            },
            exclusions: vec![],
            amounts: PlanningAmountsV1::Nominal(fixture::dollars(-50)),
            provenance: first.provenance.clone(),
        }))
        .await;
        self.serial += 1;
        generations::scenario(&mut self.f, self.serial, &[&second]).await;
        let run = generations::forecast(&self.f, &[&second]).await.unwrap();
        self.run(OperationV1::SaveForecast(run)).await;
    }

    /// A November claim on checking that the owner disputes.
    async fn reconciliation(&mut self) {
        let state = self.f.state();
        let request = claims::request(&state, fixture::id(CHECKING), "2026-11-01", "2026-11-30");
        let claim = ReconciliationEngine::evaluate(&state, &request).unwrap();
        self.run(OperationV1::EvaluateReconciliation(request)).await;
        self.run(OperationV1::DisputeReconciliation(
            DisputeReconciliationV1 {
                claim: claim.id,
                digest: claim.dependency_digest,
                reason: "synthetic statement omits a refund".into(),
            },
        ))
        .await;
    }

    /// The `cur_019` purchase on checking (leg 8051), the golden change that
    /// categorizes it, the golden rule and grant, and an agent's proposal of
    /// the golden category for it.
    async fn organization(&mut self) {
        let purchase = fixture::posted(segments::retained(4000, -96), 8050, EXPENSE);
        self.run(OperationV1::AdoptActivity(purchase)).await;
        for kind in ["SetOrganization", "SetRule", "SetRuleGrant"] {
            self.golden(kind).await;
        }
        let value = ProposedValueV1 {
            leg: fixture::id(8051),
            field: OrganizationFieldV1::Category,
            value: fixture::id(610),
        };
        self.run(OperationV1::ProposeOrganization(ProposeOrganizationV1 {
            legs: vec![value.leg],
            inputs: vec![],
            context: vec![],
            model: "synthetic-classifier".into(),
            model_version: "1".into(),
            outputs: vec![ProposalOutputV1::Value(value)],
            confidence: 9_000,
            note: "synthetic dining".into(),
        }))
        .await;
    }

    /// A parser correction of the transfer's receipt row.
    async fn relationship_parse(&mut self) {
        let Some(AuthoritativeRecordV1::RelationshipCapture(capture)) = (self.f.state().records())
            .get(&fixture::id(TRANSFER_ROWS + 1))
            .cloned()
        else {
            panic!("the transfer rows")
        };
        let profile = RelationshipCorrectionProfileV1 {
            source_record: "receipt-y".into(),
            source_revision: "original".into(),
            corrections: vec![RelationshipAmountCorrectionV1 {
                facet: "principal".into(),
                expected_amount: "1".into(),
                amount: "2".into(),
            }],
        };
        let mut context = context(7750, 0);
        context.source = capture.source.clone();
        context.captured_at = capture.original_capture_time.clone();
        let batch = RelationshipSourceParser::correct(
            &capture,
            None,
            serde_json::to_vec(&profile).unwrap(),
            context,
            fixture::id(7751),
        )
        .unwrap();
        self.import(ImportEvidence::new_relationship_parse(batch).unwrap())
            .await;
    }

    /// A review that flags the trade, a dataset policy revision and the
    /// owner's agent grant to read checking.
    async fn review_and_policy(&mut self) {
        self.run(OperationV1::SetReviewDisposition(ReviewDispositionV1 {
            // The golden trade.
            targets: vec![fixture::id(8200)],
            disposition: ReviewDisposition::Flagged,
            reason: "synthetic flagged trade".into(),
        }))
        .await;
        let head = self.f.state().through();
        self.run(OperationV1::SetDatasetPolicy(SetDatasetPolicyV1 {
            policy_id: fixture::id(104),
            prior_version: None,
            effective_scope: DateScope {
                start: None,
                end: None,
                basis: DateBasis::Effective,
            },
            ownership_perimeter: None,
            source_priority: None,
            freshness_thresholds: None,
            reporting_currency: Some(PolicyChangeV1 {
                value: SourceValue::Unknown,
                basis: generations::read_basis(head),
            }),
        }))
        .await;
        self.run(OperationV1::SetAgentAccess(SetAgentAccessV1 {
            prior_version: None,
            reads: AgentReadsV1::Accounts(vec![fixture::id(CHECKING)]),
            proposals: true,
        }))
        .await;
    }
}
