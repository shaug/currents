//! CUR-031: rotation and restore stage a new generation of a dataset under a
//! new key, verified by full replay while the old generation stays selected,
//! and activation switches the registry's marker to it. Each dataset is a
//! synthetic history one encrypted service commits into a registry's
//! generation.
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_protocol::{
    ArchivePathV1, ArchiveReportV1, ArchiveRequestV1, MaintenanceRequestV1, MaintenanceResponseV1,
    OperationV1, RequestContext, VerifyRequestV1,
};
// The lifecycle support names the service crate this way.
use currents_service::{
    self as service_api, ActivationReport, GenerationCoordinator, Service, SnapshotV1,
};
use currents_storage::{
    ArchiveContainer, ArchiveFaults, ArchiveLimits, EncryptedStore, GenerationId,
    GenerationMarkerV1, GenerationRegistry, KeyId, RecoveryKey,
};
use currents_types::{
    errors::{ErrorClass, SafeNextAction},
    ids::{CommitSeq, DatasetId, Digest, InstanceId},
    policy::{PolicyChangeV1, SetDatasetPolicyV1},
    records::ReviewDisposition,
    requests::ReviewDispositionV1,
    state::DomainState,
    time::{DateBasis, DateScope, SourceValue},
};
use std::path::{Path, PathBuf};

#[path = "support/claims.rs"]
#[allow(dead_code)]
mod claims;
#[path = "support/every_variant.rs"]
#[allow(dead_code)]
mod every_variant;
#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "support/generations.rs"]
#[allow(dead_code)]
mod generations;
#[path = "support/history_checks.rs"]
mod history_checks;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
#[path = "../../currents-domain/tests/support/security_transfers.rs"]
#[allow(dead_code)]
mod security_transfers;
#[path = "support/segments.rs"]
#[allow(dead_code)]
mod segments;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
#[path = "../../currents-domain/tests/support/transfers.rs"]
#[allow(dead_code)]
mod transfer_fixtures;
use history_checks::{assert_same_state, damage_link};
use refusal::refuses;
use support_financial::*;

/// The key every fixture's store opens with, and the keys rotation and
/// restore stage generations under.
const FIRST: u8 = 0x10;
const SECOND: u8 = 0x20;
const THIRD: u8 = 0x30;

fn key(name: u8) -> DatasetKey {
    DatasetKey::new([name; 32])
}
fn key_id(name: u8) -> KeyId {
    KeyId([name; 16])
}
fn recovery() -> RecoveryKey {
    RecoveryKey::new([0x31; 16], [0x62; 32])
}
fn dataset() -> DatasetId {
    support::id(1000)
}
/// The instance every fixture's service starts as.
fn source_instance() -> InstanceId {
    support::id(999)
}

/// Where a dataset registry lives, and the generation it first marks and
/// that generation's database.
struct Registry {
    root: PathBuf,
    database: PathBuf,
    first: GenerationMarkerV1,
}
impl Registry {
    /// A new registry in `dir` whose active generation is an empty store
    /// under the fixtures' key, for a fixture to commit into, and its handle.
    async fn new(dir: &Path) -> (Self, GenerationRegistry) {
        let root = dir.join("registry");
        let mut registry = GenerationRegistry::create(&root, dataset()).unwrap();
        let (staged, store) = registry
            .prepare(key(FIRST), key_id(FIRST), source_instance())
            .await
            .unwrap();
        store.close().await.unwrap();
        let first = registry.activate(staged).unwrap();
        let database = database(&root, first.generation);
        let r = Self {
            root,
            database,
            first,
        };
        (r, registry)
    }
    /// Drops `registry`'s handle and reads the registry again from disk.
    fn reopen(&self, registry: GenerationRegistry) -> GenerationRegistry {
        drop(registry);
        GenerationRegistry::open(&self.root, dataset()).unwrap()
    }
}
/// The head of the active generation's history, opened with key `name`.
async fn active_head(registry: &GenerationRegistry, name: u8) -> CommitSeq {
    let store = registry.open_active(key(name)).await.unwrap();
    let head = store.history().head().await.unwrap();
    store.close().await.unwrap();
    head
}
/// Each retained generation's ID, key ID and whether it is active.
fn retained(registry: &GenerationRegistry) -> Vec<(GenerationId, [u8; 16], bool)> {
    let mut found: Vec<_> = (registry.retained().unwrap().into_iter())
        .map(|r| (r.marker.generation, r.marker.key_id.0, r.active))
        .collect();
    found.sort();
    found
}
fn database(root: &Path, generation: GenerationId) -> PathBuf {
    root.join("generations")
        .join(generation.to_string())
        .join("dataset.db")
}

/// Launches `service` into a new encrypted shadow and returns what
/// `launch` returned.
async fn launch(service: &Service) -> Option<CommitSeq> {
    let dir = tempfile::tempdir().unwrap();
    let shadow = EncryptedStore::open(&dir.path().join("replay.db"), key(0x55), CipherProfileV1)
        .await
        .unwrap();
    service.launch(shadow).await.unwrap()
}

/// Rotates the registry's active generation from key `from` to key `to` and
/// activates it.
async fn rotate(
    registry: &mut GenerationRegistry,
    f: &support::Fixture,
    from: u8,
    to: u8,
) -> ActivationReport {
    let staged = GenerationCoordinator::rotate_data_key(
        registry,
        &f.service,
        key(from),
        key(to),
        key_id(to),
    )
    .await
    .unwrap();
    GenerationCoordinator::activate(registry, staged).unwrap()
}

/// Builds the fixture's service over the active generation, opened with key
/// `name`, as `report`'s instance, and launches it. Returns what `launch`
/// returned.
async fn relaunch(
    f: &mut support::Fixture,
    registry: &GenerationRegistry,
    name: u8,
    report: &ActivationReport,
) -> Option<CommitSeq> {
    let store = registry.open_active(key(name)).await.unwrap();
    f.service = f.with_store(store, report.instance_id).await;
    launch(&f.service).await
}

/// The service's verified projection and its snapshot's state hash.
fn projection(f: &support::Fixture) -> (DomainState, Digest) {
    let (state, trail) = f.service.verified_projection_and_trail().unwrap();
    let hash = SnapshotV1::of(dataset(), &state, &trail)
        .unwrap()
        .state_hash;
    (state, hash)
}

/// The posting and domain hashes of `store`'s whole history. Closes it.
async fn audited(store: EncryptedStore) -> (Digest, Digest) {
    let audit = store.history().audit_report().await.unwrap();
    store.close().await.unwrap();
    (audit.posting_hash, audit.domain_hash)
}

/// The answer to `request` with the recovery key, which must be a report.
async fn maintain(f: &support::Fixture, request: MaintenanceRequestV1) -> ArchiveReportV1 {
    match f
        .service
        .maintain(f.ctx(), request, Some(&recovery()))
        .await
    {
        MaintenanceResponseV1::Archive(report) => report,
        other => panic!("an archive report: {other:?}"),
    }
}
fn archive_path(path: &Path) -> ArchivePathV1 {
    ArchivePathV1::new(path.to_str().unwrap().into()).unwrap()
}
/// Exports the fixture's history through its head to `path`.
async fn export(f: &support::Fixture, path: &Path) -> ArchiveReportV1 {
    let request = MaintenanceRequestV1::Export(ArchiveRequestV1 {
        basis: generations::read_basis(f.state().through()),
        destination: archive_path(path),
    });
    maintain(f, request).await
}

/// A dataset policy revision at the fixture's head, which the household
/// history does not hold yet.
async fn revise_policy(f: &mut support::Fixture) {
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
        freshness_thresholds: None,
        reporting_currency: Some(PolicyChangeV1 {
            value: SourceValue::Unknown,
            basis: generations::read_basis(f.state().through()),
        }),
    };
    submit(f, 63_100, OperationV1::SetDatasetPolicy(policy)).await;
}

#[tokio::test]
async fn cur_031_2_rotate() {
    let dir = tempfile::tempdir().unwrap();
    let (r, mut registry) = Registry::new(dir.path()).await;
    let mut f = every_variant::EveryVariant::new(&r.database).await.f;
    let (before, hash) = projection(&f);
    let audit = audited(open(&r.database).await).await;

    let report = rotate(&mut registry, &f, FIRST, SECOND).await;
    assert_ne!(report.generation, r.first.generation);
    assert_eq!(
        report,
        ActivationReport {
            generation: report.generation,
            key_id: key_id(SECOND),
            instance_id: source_instance(),
            prior: Some(r.first.generation),
            through: before.through(),
        }
    );
    refuses(
        f.service.query(f.ctx(), f.query()).await,
        ErrorClass::Locked,
    );

    registry = r.reopen(registry);
    let active = registry.active().unwrap();
    assert_eq!(
        (active.generation, active.key_id),
        (report.generation, key_id(SECOND))
    );
    refuses(
        registry.open_active(key(FIRST)).await.map(drop),
        ErrorClass::IntegrityFailure,
    );
    assert_eq!(relaunch(&mut f, &registry, SECOND, &report).await, None);
    let (after, rehash) = projection(&f);
    assert_same_state(&after, &before);
    assert_eq!(rehash, hash);
    let rotated = registry.open_active(key(SECOND)).await.unwrap();
    assert_eq!(audited(rotated).await, audit);

    let reviewed = ReviewDispositionV1 {
        // The every-variant history's golden trade.
        targets: vec![fixture::id(8200)],
        disposition: ReviewDisposition::Reviewed,
        reason: "synthetic review after rotation".into(),
    };
    let result = submit(&mut f, 63_000, OperationV1::SetReviewDisposition(reviewed)).await;
    assert_eq!(result.commit, Some(CommitSeq(before.through().0 + 1)));
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_031_2_unactivated() {
    let dir = tempfile::tempdir().unwrap();
    let (r, mut registry) = Registry::new(dir.path()).await;
    let mut f = generations::household(&r.database).await;
    let head = f.state().through();
    let staged = GenerationCoordinator::rotate_data_key(
        &mut registry,
        &f.service,
        key(FIRST),
        key(SECOND),
        key_id(SECOND),
    )
    .await
    .unwrap();
    // The host failed to store the new key, so it never activates it.
    let unactivated = staged.marker().generation;

    registry = r.reopen(registry);
    assert_eq!(registry.active(), Some(&r.first));
    let first = ActivationReport {
        generation: r.first.generation,
        key_id: key_id(FIRST),
        instance_id: source_instance(),
        prior: None,
        through: head,
    };
    relaunch(&mut f, &registry, FIRST, &first).await;
    assert_eq!(f.state().through(), head);
    let mut expected = vec![
        (r.first.generation, key_id(FIRST).0, true),
        (unactivated, key_id(SECOND).0, false),
    ];
    expected.sort();
    assert_eq!(retained(&registry), expected);

    // A damaged link in the active history fails the replay before the
    // marker moves.
    f.service.close().await.unwrap();
    damage_link(&r.database, CommitSeq(1)).await;
    let failed = GenerationCoordinator::rotate_data_key(
        &mut registry,
        &f.service,
        key(FIRST),
        key(THIRD),
        key_id(THIRD),
    )
    .await;
    refuses(failed.map(drop), ErrorClass::IntegrityFailure);
    registry = r.reopen(registry);
    assert_eq!(registry.active(), Some(&r.first));
    assert_eq!(active_head(&registry, FIRST).await, head);
}

#[tokio::test]
async fn cur_031_3_restore() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = generations::household(&dir.path().join("source.db")).await;
    let archive = dir.path().join("full.archive");
    let exported = export(&f, &archive).await;
    let (before, hash) = projection(&f);

    let root = dir.path().join("restored");
    let mut registry = GenerationRegistry::create(&root, dataset()).unwrap();
    let staged = GenerationCoordinator::restore(
        &mut registry,
        None,
        &archive,
        &recovery(),
        key(SECOND),
        key_id(SECOND),
    )
    .await
    .unwrap();
    let report = GenerationCoordinator::activate(&mut registry, staged).unwrap();
    assert_ne!(report.instance_id, source_instance());
    assert_eq!(
        (report.key_id, report.prior, report.through),
        (key_id(SECOND), None, exported.cutoff)
    );

    let source = f.service.clone();
    let store = registry.open_active(key(SECOND)).await.unwrap();
    f.service = f.with_store(store, report.instance_id).await;
    assert_eq!(launch(&f.service).await, None);
    let (after, rehash) = projection(&f);
    assert_same_state(&after, &before);
    assert_eq!(rehash, hash);
    let query = f.review_query(after.through(), vec![support::id(700)]);
    f.service.query(f.ctx(), query.clone()).await.unwrap();
    let old = RequestContext {
        instance_id: source_instance(),
        ..f.ctx()
    };
    refuses(f.service.query(old, query).await, ErrorClass::Unauthorized);
    f.service.close().await.unwrap();
    source.close().await.unwrap();
}

#[tokio::test]
async fn cur_031_3_restore_over_running() {
    let dir = tempfile::tempdir().unwrap();
    let (r, mut registry) = Registry::new(dir.path()).await;
    let mut f = generations::household(&r.database).await;
    let archive = dir.path().join("older.archive");
    let exported = export(&f, &archive).await;
    revise_policy(&mut f).await;
    assert!(f.state().through() > exported.cutoff);

    let staged = GenerationCoordinator::restore(
        &mut registry,
        Some(&f.service),
        &archive,
        &recovery(),
        key(SECOND),
        key_id(SECOND),
    )
    .await
    .unwrap();
    refuses(
        f.service.query(f.ctx(), f.query()).await,
        ErrorClass::Locked,
    );
    let report = GenerationCoordinator::activate(&mut registry, staged).unwrap();
    assert_eq!(report.prior, Some(r.first.generation));

    registry = r.reopen(registry);
    let active = registry.active().unwrap();
    assert_eq!(active.generation, report.generation);
    assert_ne!(active.instance_id, source_instance());
    assert_eq!(relaunch(&mut f, &registry, SECOND, &report).await, None);
    assert_eq!(f.state().through(), exported.cutoff);
    let mut expected = vec![
        (r.first.generation, key_id(FIRST).0, false),
        (report.generation, key_id(SECOND).0, true),
    ];
    expected.sort();
    assert_eq!(retained(&registry), expected);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_031_3_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let (r, mut registry) = Registry::new(dir.path()).await;
    let f = generations::household(&r.database).await;
    let head = f.state().through();
    let archive = dir.path().join("full.archive");
    export(&f, &archive).await;

    // The archive is of the fixtures' dataset, which is another dataset to
    // this registry.
    let mut other =
        GenerationRegistry::create(&dir.path().join("other"), support::id(1001)).unwrap();
    let restored = GenerationCoordinator::restore(
        &mut other,
        Some(&f.service),
        &archive,
        &recovery(),
        key(SECOND),
        key_id(SECOND),
    )
    .await;
    refuses(restored.map(drop), ErrorClass::Unauthorized);
    assert_eq!(other.active(), None);
    assert_eq!(other.retained().unwrap(), vec![]);

    // An archive whose manifest records a domain hash its replay does not
    // produce.
    let source = open(&r.database).await;
    let damaged = dir.path().join("damaged.archive");
    let faults = ArchiveFaults {
        domain_hash: Some(Digest([0x77; 32])),
        ..ArchiveFaults::default()
    };
    ArchiveContainer::write_full_with_faults(
        &source.history(),
        &damaged,
        &recovery(),
        ArchiveLimits::default(),
        faults,
    )
    .await
    .unwrap();
    source.close().await.unwrap();
    ArchiveContainer::publish(&damaged).unwrap();
    let restored = GenerationCoordinator::restore(
        &mut registry,
        Some(&f.service),
        &damaged,
        &recovery(),
        key(SECOND),
        key_id(SECOND),
    )
    .await;
    let error = refuses(restored.map(drop), ErrorClass::IntegrityFailure);
    assert_eq!(error.next_action, SafeNextAction::Recover);

    registry = r.reopen(registry);
    assert_eq!(registry.active(), Some(&r.first));
    assert_eq!(active_head(&registry, FIRST).await, head);
}

#[tokio::test]
async fn cur_031_4_retention() {
    let dir = tempfile::tempdir().unwrap();
    let (r, mut registry) = Registry::new(dir.path()).await;
    let mut f = generations::household(&r.database).await;
    let head = f.state().through();
    let archive = dir.path().join("before.archive");
    let exported = export(&f, &archive).await;

    let mut expected = vec![(r.first.generation, key_id(FIRST).0, false)];
    for (from, to) in [(FIRST, SECOND), (SECOND, THIRD)] {
        let report = rotate(&mut registry, &f, from, to).await;
        relaunch(&mut f, &registry, to, &report).await;
        expected.push((report.generation, key_id(to).0, to == THIRD));
    }
    expected.sort();
    assert_eq!(retained(&registry), expected);

    // The first generation still opens with its own key.
    let first = open(&r.database).await;
    assert_eq!(first.history().head().await.unwrap(), head);
    first.close().await.unwrap();
    let verify = MaintenanceRequestV1::Verify(VerifyRequestV1 {
        archive: archive_path(&archive),
    });
    assert_eq!(maintain(&f, verify).await, exported);
    f.service.close().await.unwrap();
}
