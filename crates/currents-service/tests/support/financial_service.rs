//! Shared real encrypted service setup for synthetic financial integration
//! tests. Commands plan through the service's `DomainPlanner`.
use super::{fixture, support};
use currents_accounting::AccountingAdapter;
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_service::{CommandPlanner, DomainPlanner, ImportEvidence};
use currents_storage::{EncryptedStore, HistoryAppend};
use currents_types::{
    accounting::AccountingIndex,
    associations::RelationshipSourceRowV1,
    evidence::{
        AddressedParseProductV1, BalanceFacetKindV1, BalanceKindV1, CaptureBatch,
        ContentReferenceV1, CoverageV1, ImportContext, ImportFormat, ImportReceiptV1, ImportResult,
        ImportRowIds, ObservationKind, ObservationVersionV1, ParserProfile, SourceIdentityV1,
    },
    ids::{AccountId, CommandId, CommitSeq, Count, DatasetId, Digest, UnitId},
    ledger::{UnitCatalogV1, UnitDefinition, UnitKind},
    recognition::{CatalogRequestV1, SourceFacetBindingV1},
    records::{AuthoritativeRecordV1, RevisionV1},
    results::{
        AccountingIntent, CommandResultV1, CommandState, EffectsV1, MetadataDeclarationV1,
        NativeHead,
    },
    state::DomainState,
    time::SourceValue,
};
use std::{path::Path, sync::Arc};
use support::Fixture;

pub(super) async fn open(path: &Path) -> EncryptedStore {
    EncryptedStore::open(path, DatasetKey::new([0x10; 32]), CipherProfileV1)
        .await
        .unwrap()
}
pub(super) async fn submit(
    f: &mut Fixture,
    n: u128,
    operation: currents_protocol::OperationV1,
) -> CommandResultV1 {
    submit_with(f, n, operation, None).await
}
/// Publishes `evidence` as command `n`.
pub(super) async fn submit_import(
    f: &mut Fixture,
    n: u128,
    evidence: ImportEvidence,
) -> CommandResultV1 {
    let operation = currents_protocol::OperationV1::PublishImport(evidence.request());
    submit_with(f, n, operation, Some(evidence)).await
}
async fn submit_with(
    f: &mut Fixture,
    n: u128,
    operation: currents_protocol::OperationV1,
    import: Option<ImportEvidence>,
) -> CommandResultV1 {
    let mut body = f.body(n);
    // The service's verified head follows every commit it makes and is
    // replayed after a reopen, so it saves auditing the whole history for
    // each command. The writer still refuses a head that disagrees with the file.
    body.expected_head = match f.service.verified_projection() {
        Ok(state) => state.through(),
        Err(_) => f.prefix().await.through,
    };
    body.operation = operation;
    let preview = match import {
        Some(evidence) => {
            f.service
                .preview_import(f.ctx(), body.clone(), evidence)
                .await
        }
        None => f.service.preview(f.ctx(), body.clone()).await,
    }
    .unwrap_or_else(|e| panic!("synthetic preview command {n}: {e:?}"));
    if matches!(
        body.operation,
        currents_protocol::OperationV1::ExpirePending(_)
    ) {
        assert_eq!(
            preview.effects.accounts,
            vec![fixture::id::<AccountId>(10)],
            "expiry must disclose its affected account despite no native operation"
        );
    }
    if let currents_protocol::OperationV1::SetAccountCatalog(ref request) = body.operation {
        assert!(
            preview
                .effects
                .accounts
                .contains(&request.catalog.account_id),
            "catalog-only changes retain their account authorization scope"
        );
    }
    f.service
        .submit(f.ctx(), body.clone(), f.approval(&body))
        .await
        .unwrap_or_else(|e| panic!("synthetic submit command {n}: {e:?}"))
}

pub(super) async fn bootstrap(path: &Path) -> (Fixture, NativeHead) {
    bootstrap_with_balance(path, false).await
}
pub(super) async fn bootstrap_with_balance(path: &Path, balance: bool) -> (Fixture, NativeHead) {
    let opening = [RetainedEvidence {
        n: 250,
        value: -96,
        day: "2026-11-01",
        kind: ObservationKind::Balance,
        text: "synthetic opening balance",
    }];
    bootstrap_with_evidence(path, if balance { &opening } else { &[] }).await
}
/// One synthetic observation with a dated facet and retained content.
pub(super) struct RetainedEvidence<'a> {
    pub(super) n: u32,
    pub(super) value: i128,
    pub(super) day: &'a str,
    pub(super) kind: ObservationKind,
    pub(super) text: &'a str,
}
/// The genesis commit also retains each observation, its parse product and its
/// content. Observations with the same text share one content and the import
/// receipt of the first of them. Trusted synthetic history, as in CUR013; the
/// file adapter only emits movements.
pub(super) async fn bootstrap_with_evidence(
    path: &Path,
    evidence: &[RetainedEvidence<'_>],
) -> (Fixture, NativeHead) {
    bootstrap_genesis(path, evidence, |_, _, _| {}, Arc::new(DomainPlanner), &[]).await
}
/// The genesis commit, with `shape` applied to each observation and its parse
/// product before its receipt takes the observation's source, and `units`
/// declared beside the fixture's USD, under a service that plans with
/// `planner`.
pub(super) async fn bootstrap_genesis(
    path: &Path,
    evidence: &[RetainedEvidence<'_>],
    shape: impl Fn(u32, &mut ObservationVersionV1, &mut AddressedParseProductV1),
    planner: Arc<dyn CommandPlanner>,
    units: &[UnitDefinition],
) -> (Fixture, NativeHead) {
    bootstrap_genesis_in(path, evidence, shape, planner, units, None).await
}
/// `bootstrap_genesis`, with the dataset in `zone`, when one is given, and
/// that zone's bundled TZif bytes retained under import receipt 992, so a
/// commitment can name the calendar they hold.
pub(super) async fn bootstrap_genesis_in(
    path: &Path,
    evidence: &[RetainedEvidence<'_>],
    shape: impl Fn(u32, &mut ObservationVersionV1, &mut AddressedParseProductV1),
    planner: Arc<dyn CommandPlanner>,
    units: &[UnitDefinition],
    zone: Option<&str>,
) -> (Fixture, NativeHead) {
    bootstrap_genesis_with(path, evidence, shape, planner, units, zone, vec![]).await
}
/// `bootstrap_genesis_in`, with `declared` in the genesis commit too. Its
/// metadata declaration declares each account component `declared` holds.
pub(super) async fn bootstrap_genesis_with(
    path: &Path,
    evidence: &[RetainedEvidence<'_>],
    shape: impl Fn(u32, &mut ObservationVersionV1, &mut AddressedParseProductV1),
    planner: Arc<dyn CommandPlanner>,
    units: &[UnitDefinition],
    zone: Option<&str>,
    declared: Vec<AuthoritativeRecordV1>,
) -> (Fixture, NativeHead) {
    // Genesis goes in before any service opens the file, so the service
    // replays once, from genesis, instead of first recovering an empty file.
    let store = open(path).await;
    let empty = store.writer().audited_prefix().await.unwrap().native_head;
    let mut fixture = fixture::monetary_state();
    let mut records = declared;
    for (_, r) in std::mem::take(fixture.records_mut()) {
        match r {
            AuthoritativeRecordV1::Dataset(mut d) => {
                d.id = support::id::<DatasetId>(1000);
                if let Some(zone) = zone {
                    d.household_timezone = SourceValue::Known(zone.into());
                }
                records.push(AuthoritativeRecordV1::Dataset(d));
            }
            AuthoritativeRecordV1::DatasetPolicy(_)
            | AuthoritativeRecordV1::UnitCatalog(_)
            | AuthoritativeRecordV1::DateConversionPolicy(_) => records.push(r),
            _ => {}
        }
    }
    if !units.is_empty() {
        records.push(AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: fixture::id(991),
            revision: RevisionV1::first(fixture::id(991)),
            units: units.to_vec(),
        }));
    }
    let mut staged = Vec::new();
    let mut digests = std::collections::BTreeMap::new();
    for item in evidence {
        let n = item.n;
        fixture::evidence(&mut fixture, n, item.value, None);
        let bytes = item.text;
        let first = !digests.contains_key(bytes);
        if first {
            let content = store.stage(bytes.as_bytes()).await.unwrap();
            digests.insert(bytes, content.digest());
            staged.push(content);
        }
        let digest = digests[bytes];
        let Some(AuthoritativeRecordV1::ObservationVersion(mut o)) =
            fixture.records_mut().remove(&fixture::id(n))
        else {
            panic!()
        };
        let Some(AuthoritativeRecordV1::AddressedParseProduct(mut p)) =
            fixture.records_mut().remove(&fixture::id(n + 1))
        else {
            panic!()
        };
        o.content_digest = digest;
        o.sanitized_representation = bytes.into();
        o.semantic_kind = item.kind;
        o.temporal = fixture::date(item.day);
        p.product.facets[0].kind = item.kind;
        p.product.facets[0].temporal = fixture::date(item.day);
        if item.kind == ObservationKind::Balance {
            p.balance_kinds = vec![BalanceFacetKindV1 {
                facet: p.product.facets[0].lineage_key,
                kind: BalanceKindV1::Unknown,
            }];
        }
        shape(n, &mut o, &mut p);
        let receipt = AuthoritativeRecordV1::ImportReceipt(ImportReceiptV1 {
            id: fixture::id(n + 2),
            source: o.source.clone(),
            adapter_version: "cur015-synthetic-history/1".into(),
            parser_version: "1".into(),
            requested_coverage: vec![],
            reported_coverage: vec![],
            received_time: serde_json::from_str("\"2026-11-01T12:00:00Z\"").unwrap(),
            result: ImportResult::Complete,
            cursor: SourceValue::Absent,
            contents: vec![ContentReferenceV1 {
                digest,
                byte_count: Count(bytes.len() as u64),
                media_type: "text/plain".into(),
            }],
        });
        if first {
            records.push(receipt);
        }
        records.push(AuthoritativeRecordV1::ObservationVersion(o));
        records.push(AuthoritativeRecordV1::AddressedParseProduct(p));
    }
    if let Some(zone) = zone {
        let (_, tzif) = jiff_tzdb::get(zone).unwrap();
        let content = store.stage(tzif).await.unwrap();
        records.push(AuthoritativeRecordV1::ImportReceipt(ImportReceiptV1 {
            id: fixture::id(992),
            source: SourceIdentityV1 {
                source: "synthetic".into(),
                connection_id: fixture::id(993),
                device_id: None,
            },
            adapter_version: "synthetic-timezone/1".into(),
            parser_version: "1".into(),
            requested_coverage: vec![],
            reported_coverage: vec![],
            received_time: serde_json::from_str("\"2026-11-01T12:00:00Z\"").unwrap(),
            result: ImportResult::Complete,
            cursor: SourceValue::Absent,
            contents: vec![ContentReferenceV1 {
                digest: content.digest(),
                byte_count: Count(tzif.len() as u64),
                media_type: "application/tzif".into(),
            }],
        }));
        staged.push(content);
    }
    let units = records
        .iter()
        .filter_map(|r| match r {
            AuthoritativeRecordV1::UnitCatalog(c) => Some(c.units.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    let native_state = DomainState::new(AccountingIndex::empty(empty.clone()));
    let batch = AccountingAdapter::freeze(
        &AccountingIntent::MetadataDeclaration(MetadataDeclarationV1 {
            accounts: (records.iter())
                .filter_map(|r| match r {
                    AuthoritativeRecordV1::AccountComponent(c) => Some(c.clone()),
                    _ => None,
                })
                .collect(),
            units,
        }),
        &native_state,
    )
    .unwrap();
    staged.push(
        store
            .stage(&AccountingAdapter::instruction_bytes(&batch).unwrap())
            .await
            .unwrap(),
    );
    records.push(AuthoritativeRecordV1::FrozenAccountingManifest(
        AccountingAdapter::manifest(fixture::id(990), &batch).unwrap(),
    ));
    store
        .writer()
        .synthetic_append(
            HistoryAppend {
                prior_head: CommitSeq(0),
                records,
                decisions: vec![],
                staged,
                result: CommandResultV1 {
                    command_id: support::id::<CommandId>(100_001),
                    digest: Digest([13; 32]),
                    state: CommandState::Committed,
                    commit: None,
                    effects: EffectsV1 {
                        records: vec![],
                        accounts: vec![],
                        amounts: vec![],
                        invalidations: vec![],
                    },
                    health: vec![],
                    rule_runs: vec![],
                },
            },
            AccountingAdapter::prepare_closure(&batch).unwrap(),
            &currents_accounting::ClosureControl::default(),
        )
        .await
        .unwrap();
    store.close().await.unwrap();
    // The fixture's service replays genesis.
    let f = Fixture::at_path_with_planner(path.to_path_buf(), planner).await;
    (f, empty)
}

pub(super) fn template_catalog_commands(
    template: &DomainState,
) -> impl Iterator<Item = (u128, currents_protocol::OperationV1)> + '_ {
    use currents_protocol::OperationV1;
    template
        .records()
        .values()
        .filter_map(|record| {
            let AuthoritativeRecordV1::AccountCatalogRevision(r) = record else {
                return None;
            };
            let Some(AuthoritativeRecordV1::AccountComponent(root)) =
                template.records().get(&r.component_id.into())
            else {
                panic!()
            };
            Some(OperationV1::SetAccountCatalog(CatalogRequestV1 {
                revision_id: r.id,
                prior_revision: r.revision.prior,
                catalog: r.catalog.clone(),
                ownership: root.ownership.clone(),
                origin: r.origin.clone(),
                overlaps: vec![],
            }))
        })
        .zip(11000..)
        .map(|(operation, serial)| (serial, operation))
}

pub(super) async fn declare_template(f: &mut Fixture, template: &DomainState) {
    for (serial, operation) in template_catalog_commands(template) {
        submit(f, serial, operation).await;
    }
}

fn csv_capture(n: u32, version: &str, effective: &str, coverage: Vec<CoverageV1>) -> CaptureBatch {
    let context = ImportContext {
        receipt_id: fixture::id(n + if version == "1" { 2 } else { 20_000 }),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: fixture::id(102),
            device_id: None,
        },
        captured_at: serde_json::from_str("\"2026-11-01T12:00:00Z\"").unwrap(),
        received_at: serde_json::from_str("\"2026-11-02T12:00:00Z\"").unwrap(),
        coverage,
        row_ids: vec![ImportRowIds {
            observation: fixture::id(n),
            product: fixture::id(n + if version == "1" { 1 } else { 10_000 }),
            facet: fixture::id(900),
        }],
    };
    let bytes=format!("original_id,amount,unit,effective,description\nsynthetic-{n},-96,USD,{effective},synthetic independent observation\n").into_bytes();
    currents_acquisition::parse::FileParser::parse(
        currents_acquisition::capture::BoundedEvidence::new("duplicate.csv", bytes, context)
            .unwrap(),
        ParserProfile {
            format: ImportFormat::SyntheticCsv,
            parser_version: version.into(),
            unit: UnitDefinition {
                id: fixture::id::<UnitId>(1),
                exponent: 2,
                native_code: "USD".into(),
                kind: UnitKind::Currency,
            },
        },
    )
    .unwrap()
}
pub(super) async fn publish_csv(f: &mut Fixture, n: u32, version: &str, effective: &str) {
    publish_csv_covering(f, n, version, effective, vec![]).await;
}
/// `publish_csv`, with a receipt that reports `coverage`.
pub(super) async fn publish_csv_covering(
    f: &mut Fixture,
    n: u32,
    version: &str,
    effective: &str,
    coverage: Vec<CoverageV1>,
) {
    let evidence = ImportEvidence::new(csv_capture(n, version, effective, coverage)).unwrap();
    let serial = 20000 + u128::from(n) + if version == "1" { 0 } else { 50000 };
    submit_import(f, serial, evidence).await;
}
pub(super) fn csv_binding(n: u32) -> SourceFacetBindingV1 {
    SourceFacetBindingV1 {
        observation: fixture::id(n),
        parse_product: fixture::id(n + 1),
        facet: fixture::id(900),
        amount: fixture::amount(-96),
    }
}
/// Publishes `rows` as a retained relationship capture, receipt `n`.
pub(super) async fn publish_relationship_rows(
    f: &mut Fixture,
    n: u32,
    rows: Vec<RelationshipSourceRowV1>,
) {
    let context = ImportContext {
        receipt_id: fixture::id(n),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: fixture::id(900),
            device_id: None,
        },
        captured_at: serde_json::from_str("\"2026-11-01T00:00:00Z\"").unwrap(),
        received_at: serde_json::from_str("\"2026-11-02T00:00:00Z\"").unwrap(),
        coverage: vec![],
        row_ids: vec![],
    };
    let capture = currents_acquisition::identity::RelationshipSourceParser::capture(
        currents_acquisition::capture::BoundedEvidence::new(
            "relationship.json",
            serde_json::to_vec(&rows).unwrap(),
            context,
        )
        .unwrap(),
        fixture::id(n + 1),
    )
    .unwrap();
    let evidence = ImportEvidence::new_relationship(capture).unwrap();
    submit_import(f, 12000 + u128::from(n), evidence).await;
}
