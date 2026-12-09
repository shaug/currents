//! CUR-029: full archives exported and verified through replay, from a
//! synthetic household history that one encrypted service commits: a
//! retained balance and time-zone data, a commitment and its revision, and a
//! dataset policy revision.
use currents_protocol::{
    ArchivePathV1, ArchiveReportV1, ArchiveRequestV1, CommandBodyV1, MaintenanceRequestV1,
    MaintenanceResponseV1, MigrateRequestV1, OperationV1, RebuildRequestV1, VerifyRequestV1,
    decode,
};
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, ArchiveCoordinator, ArchiveReport};
use currents_storage::{
    ArchiveContainer, ArchiveFaults, ArchiveKindV1, ArchiveLimits, ArchiveOmission, EncryptedStore,
    RecoveryKey,
};
use currents_types::{
    errors::{EngineError, ErrorClass, SafeNextAction},
    ids::{CommitSeq, DatasetId, Digest},
    policy::{PolicyChangeV1, SetDatasetPolicyV1},
    records::AuthoritativeRecordV1,
    time::{DateBasis, DateScope, ReadBasis, SourceValue},
};
use sha2::{Digest as _, Sha256};
use std::path::{Path, PathBuf};

#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "support/generations.rs"]
#[allow(dead_code)]
mod generations;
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

/// The genesis balance observation, whose retained content is an evidence
/// blob.
const BALANCE: u32 = 3000;
/// The genesis dataset policy.
const POLICY: u32 = 104;
/// The gym commitment's first revision and the revision that replaces it.
const GYM: u32 = 9750;
const GYM_REVISED: u32 = 9752;

/// Tests in one process share the temporary directory, so each holds this
/// while it runs and `cur_029_1_scratch` sees only its own scratch.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn key() -> RecoveryKey {
    RecoveryKey::new([0x29; 16], [0x61; 32])
}

/// The faults that leave `omit` out of an archive.
fn omitting(omit: ArchiveOmission) -> ArchiveFaults {
    ArchiveFaults {
        omit: Some(omit),
        ..ArchiveFaults::default()
    }
}

/// The faults that give the manifest a domain hash no replay matches, with
/// the archive's content intact.
fn wrong_domain_hash() -> ArchiveFaults {
    ArchiveFaults {
        domain_hash: Some(Digest([0x77; 32])),
        ..ArchiveFaults::default()
    }
}

/// The operation of the golden command `kind` in the contract fixtures.
fn golden(kind: &str) -> OperationV1 {
    let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../fixtures/contracts/v1/specified-commands.json"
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

/// The household history, committed through one service, and a second
/// handle on its store for the archive coordinator to read.
struct Household {
    dir: tempfile::TempDir,
    f: support::Fixture,
    source: EncryptedStore,
}
impl Household {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("household.db");
        let mut f = generations::household(&path).await;
        let OperationV1::SetCommitment(base) = golden("SetCommitment") else {
            panic!("a commitment")
        };
        let (first, second) = generations::gym(&base);
        submit(&mut f, 62_001, OperationV1::SetCommitment(first)).await;
        submit(&mut f, 62_002, OperationV1::SetCommitment(second)).await;
        let head = f.state().through();
        let policy = SetDatasetPolicyV1 {
            policy_id: fixture::id(POLICY),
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
        };
        submit(&mut f, 62_003, OperationV1::SetDatasetPolicy(policy)).await;
        let source = open(&path).await;
        Self { dir, f, source }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
    /// The digest of the balance observation's retained content.
    fn balance_blob(&self) -> ArchiveOmission {
        let state = self.f.state();
        let Some(AuthoritativeRecordV1::ObservationVersion(balance)) =
            state.records().get(&fixture::id(BALANCE))
        else {
            panic!("the balance observation")
        };
        ArchiveOmission::Blob(balance.content_digest)
    }
    /// Writes an unpublished archive for `destination` with `faults`, and
    /// returns its path.
    async fn faulty(&self, destination: &str, faults: ArchiveFaults) -> PathBuf {
        let destination = self.path(destination);
        ArchiveContainer::write_full_with_faults(
            &self.source.history(),
            &destination,
            &key(),
            ArchiveLimits::default(),
            faults,
        )
        .await
        .unwrap();
        ArchiveContainer::partial(&destination)
    }
    async fn export(&self, destination: &str) -> (PathBuf, ArchiveReport) {
        let destination = self.path(destination);
        let report = ArchiveCoordinator::export_full(
            &self.source.history(),
            &destination,
            &key(),
            ArchiveLimits::default(),
        )
        .await
        .unwrap();
        (destination, report)
    }
    async fn close(self) {
        self.source.close().await.unwrap();
        self.f.service.close().await.unwrap();
    }
}

/// Runs `verify_full` of `path`, which must refuse it as damaged.
async fn refused(path: &Path) -> EngineError {
    let verified = ArchiveCoordinator::verify_full(path, &key()).await;
    let error = refuses(
        verified.map(|v| v.report().clone()),
        ErrorClass::IntegrityFailure,
    );
    assert_eq!(error.next_action, SafeNextAction::Recover);
    error
}

/// The names in `directory`, sorted.
fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .unwrap()
        .filter_map(|entry| entry.unwrap().file_name().into_string().ok())
        .collect();
    names.sort();
    names
}
/// The scratch directories this process holds in the temporary directory.
fn scratch() -> Vec<String> {
    let prefix = format!("currents-scratch-{}-", std::process::id());
    let mut all = names(&std::env::temp_dir());
    all.retain(|name| name.starts_with(&prefix));
    all
}

#[tokio::test]
async fn cur_029_1() {
    let _serial = SERIAL.lock().await;
    let h = Household::new().await;
    let history = h.source.history();
    let head = history.head().await.unwrap();
    let audit = history.audit_report().await.unwrap();
    let (destination, exported) = h.export("full.archive").await;
    assert!(!ArchiveContainer::partial(&destination).exists());
    let verified = ArchiveCoordinator::verify_full(&destination, &key())
        .await
        .unwrap();
    let report = verified.report();
    assert_eq!(*report, exported);
    assert_eq!(report.kind, ArchiveKindV1::Full);
    assert_eq!(report.dataset_id, Some(support::id::<DatasetId>(1000)));
    assert_eq!((report.cutoff, report.records), (head, head.0));
    assert_eq!(
        (report.journal_hash, report.domain_hash),
        (audit.posting_hash, audit.domain_hash)
    );
    // Verification requires the replay's native head and leaf hash to equal
    // the manifest's.
    let manifest = verified.source().manifest();
    assert_eq!(
        (&manifest.native_head, manifest.native_leaf_hash),
        (&audit.native_head, audit.native_leaf_hash)
    );
    let bytes = std::fs::read(&destination).unwrap();
    assert_eq!(report.encrypted_bytes, bytes.len() as u64);
    assert_eq!(
        report.archive_digest.0,
        <[u8; 32]>::from(Sha256::digest(&bytes))
    );
    verified.close().await;
    // The export leaves the source's history and native ledger unchanged.
    assert_eq!(history.audit_report().await.unwrap(), audit);
    h.close().await;
}

#[tokio::test]
async fn cur_029_1_omissions() {
    let _serial = SERIAL.lock().await;
    let h = Household::new().await;
    let state = h.f.state();
    let records = state.records();
    assert!(matches!(
        records.get(&fixture::id(POLICY)),
        Some(AuthoritativeRecordV1::DatasetPolicy(_))
    ));
    let Some(AuthoritativeRecordV1::Commitment(revised)) = records.get(&fixture::id(GYM_REVISED))
    else {
        panic!("the revised commitment")
    };
    assert_eq!(revised.revision.prior, Some(fixture::id(GYM)));
    // A blob that a record names but the archive lacks fails `open_full`'s
    // relation checks, so `write_full` refuses it before any replay.
    let missing = ArchiveContainer::write_full_with_faults(
        &h.source.history(),
        &h.path("omitted-blob.archive"),
        &key(),
        ArchiveLimits::default(),
        omitting(h.balance_blob()),
    )
    .await;
    let error = refuses(missing, ErrorClass::IntegrityFailure);
    assert_eq!(error.next_action, SafeNextAction::Recover);
    let omissions = [
        ArchiveOmission::Record(fixture::id(POLICY)),
        ArchiveOmission::Record(fixture::id(GYM_REVISED)),
        ArchiveOmission::Record(fixture::id(GYM)),
    ];
    for (n, omit) in omissions.into_iter().enumerate() {
        let archive = h
            .faulty(&format!("omitted-{n}.archive"), omitting(omit))
            .await;
        refused(&archive).await;
    }
    // An archive whose content is whole but whose manifest disagrees with
    // the replay is refused once the replay ends.
    refused(&h.faulty("mismatched.archive", wrong_domain_hash()).await).await;
    h.close().await;
}

#[tokio::test]
async fn cur_029_1_unpublished() {
    let _serial = SERIAL.lock().await;
    let h = Household::new().await;
    let before = names(h.dir.path());
    let destination = h.path("unpublished.archive");
    for faults in [omitting(h.balance_blob()), wrong_domain_hash()] {
        let error = ArchiveCoordinator::export_full_with_faults(
            &h.source.history(),
            &destination,
            &key(),
            ArchiveLimits::default(),
            faults,
        )
        .await
        .unwrap_err();
        assert_eq!(
            (error.class, error.next_action),
            (ErrorClass::IntegrityFailure, SafeNextAction::Recover)
        );
        assert!(!destination.exists());
        assert!(!ArchiveContainer::partial(&destination).exists());
        assert_eq!(names(h.dir.path()), before);
    }
    h.close().await;
}

#[tokio::test]
async fn cur_029_1_scratch() {
    let _serial = SERIAL.lock().await;
    let h = Household::new().await;
    let before = scratch();
    assert_eq!(before, Vec::<String>::new());
    let (archive, _) = h.export("full.archive").await;
    let damaged = h
        .faulty(
            "damaged.archive",
            omitting(ArchiveOmission::Record(fixture::id(POLICY))),
        )
        .await;
    let verified = ArchiveCoordinator::verify_full(&archive, &key()).await;
    verified.unwrap().close().await;
    refused(&damaged).await;
    let destination = open(&h.path("verified.db")).await;
    let verified = ArchiveCoordinator::verify_into(&archive, &key(), destination).await;
    verified.unwrap().close().await;
    let destination = open(&h.path("refused.db")).await;
    let outcome = ArchiveCoordinator::verify_into(&damaged, &key(), destination).await;
    let error = refuses(
        outcome.map(|v| v.report().clone()),
        ErrorClass::IntegrityFailure,
    );
    assert_eq!(error.next_action, SafeNextAction::Recover);
    assert_eq!(scratch(), before);
    h.close().await;
}

/// The report in a maintenance answer, or the refusal.
fn answered(response: MaintenanceResponseV1) -> Result<ArchiveReportV1, EngineError> {
    match response {
        MaintenanceResponseV1::Archive(report) => Ok(report),
        MaintenanceResponseV1::Error(error) => Err(error),
    }
}

#[tokio::test]
async fn cur_029_7() {
    let _serial = SERIAL.lock().await;
    let h = Household::new().await;
    let head = h.source.history().head().await.unwrap();
    let maintain = async |request| answered(h.f.service.maintain(h.f.ctx(), request, &key()).await);
    let path = |name: &str| ArchivePathV1::new(h.path(name).to_str().unwrap().into()).unwrap();
    let export = |basis: ReadBasis, name: &str| {
        MaintenanceRequestV1::Export(ArchiveRequestV1 {
            basis,
            destination: path(name),
        })
    };
    let before = names(h.dir.path());
    // A basis behind the head is stale, and another dataset's is not the
    // host's to export. Neither writes a file.
    let behind = generations::read_basis(CommitSeq(head.0 - 1));
    refuses(
        maintain(export(behind, "stale.archive")).await,
        ErrorClass::StaleBasis,
    );
    let other = ReadBasis {
        dataset_id: support::id(1001),
        ..generations::read_basis(head)
    };
    refuses(
        maintain(export(other, "other.archive")).await,
        ErrorClass::Unauthorized,
    );
    assert_eq!(names(h.dir.path()), before);
    // Backup, rebuild and migration have no owner yet.
    let dataset_id = support::id::<DatasetId>(1000);
    for request in [
        MaintenanceRequestV1::Backup(ArchiveRequestV1 {
            basis: generations::read_basis(head),
            destination: path("backup.archive"),
        }),
        MaintenanceRequestV1::Rebuild(RebuildRequestV1 { dataset_id }),
        MaintenanceRequestV1::Migrate(MigrateRequestV1 {
            dataset_id,
            target_version: 2,
        }),
    ] {
        let error = refuses(maintain(request).await, ErrorClass::UnsupportedVersion);
        assert_eq!(error.next_action, SafeNextAction::Upgrade);
    }
    assert_eq!(names(h.dir.path()), before);
    let exported = maintain(export(generations::read_basis(head), "full.archive"))
        .await
        .unwrap();
    assert_eq!(exported.kind, ArchiveKindV1::Full);
    assert_eq!(exported.dataset_id, Some(dataset_id));
    assert_eq!(exported.cutoff, head);
    assert!(h.path("full.archive").exists());
    let verify = MaintenanceRequestV1::Verify(VerifyRequestV1 {
        archive: path("full.archive"),
    });
    assert_eq!(maintain(verify).await.unwrap(), exported);
    h.close().await;
}
