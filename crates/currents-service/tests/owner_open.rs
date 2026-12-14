//! CUR-034: the owner host opens a dataset from its private root with the
//! dataset key held in memory. Each test runs under a temporary
//! `Library/Application Support` directory with a host that refuses every
//! request. All data is synthetic.
use currents_protocol::{
    AuthorizationEnvelope, CommandBodyV1, PreviewV1, QueryV1, RequestContext, decode,
};
use currents_service::{
    ApprovalChallenge, HostGrants, OpenMode, OwnerDataset, OwnerOpenV1, ReadScope, ResultAccess,
    SystemClock,
};
use currents_storage::{DatasetKey, KeyId};
use currents_types::{
    errors::{EngineError, ErrorClass, Health, SafeNextAction},
    ids::{DatasetId, InstanceId},
    time::OffsetDateTime,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use refusal::refuses;

/// Scratch directories carry only the process ID, so tests that launch a
/// service take turns.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const KEY: u8 = 0x10;
const OTHER_KEY: u8 = 0x20;

fn dataset() -> DatasetId {
    DatasetId::new(uuid::Uuid::from_u128(0x0340_0001)).unwrap()
}
fn key_id() -> KeyId {
    KeyId([KEY; 16])
}

/// A host that refuses every request.
struct Refuse;
fn refused<T>() -> Result<T, EngineError> {
    Err(EngineError {
        class: ErrorClass::Unauthorized,
        affected_scope: vec![],
        field: None,
        next_action: SafeNextAction::Authenticate,
        detail: None,
    })
}
impl HostGrants for Refuse {
    fn revoke_sessions(&self, _: DatasetId, _: InstanceId) {}
    fn revoke_agent_sessions(&self) {}
    fn authenticate(
        &self,
        _: &RequestContext,
        _: DatasetId,
        _: Option<&str>,
        _: OffsetDateTime,
    ) -> Result<(), EngineError> {
        refused()
    }
    fn authorize_command(&self, _: &RequestContext, _: &CommandBodyV1) -> Result<(), EngineError> {
        refused()
    }
    fn authorize_effects(&self, _: &RequestContext, _: &PreviewV1) -> Result<(), EngineError> {
        refused()
    }
    fn publish_challenge(&self, _: &ApprovalChallenge) -> Result<(), EngineError> {
        refused()
    }
    fn verify_approval(
        &self,
        _: &RequestContext,
        _: &AuthorizationEnvelope,
        _: &ApprovalChallenge,
        _: OffsetDateTime,
    ) -> Result<(), EngineError> {
        refused()
    }
    fn authorize_result(&self, _: &RequestContext, _: ResultAccess<'_>) -> Result<(), EngineError> {
        refused()
    }
    fn authorize_query(&self, _: &RequestContext, _: &QueryV1) -> Result<(), EngineError> {
        refused()
    }
    fn read_scope(&self, _: &RequestContext) -> Result<ReadScope, EngineError> {
        refused()
    }
    fn authorize_staging(&self, _: &RequestContext) -> Result<(), EngineError> {
        refused()
    }
    fn authorize_directory(&self, _: &RequestContext) -> Result<(), EngineError> {
        refused()
    }
}

/// A temporary home whose `Library/Application Support` is the private root.
struct Home {
    dir: tempfile::TempDir,
    support: PathBuf,
}
impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let support = dir.path().join("Library/Application Support");
        std::fs::create_dir_all(&support).unwrap();
        Self { dir, support }
    }
    /// Opens the dataset under this home's private root with key `key`.
    async fn open(&self, mode: OpenMode, key: u8) -> Result<OwnerDataset, EngineError> {
        open_at(&self.support, mode, key).await
    }
    /// The dataset's registry directory.
    fn registry(&self) -> PathBuf {
        std::fs::canonicalize(&self.support)
            .unwrap()
            .join("Currents")
            .join(dataset().to_string())
    }
}

/// Opens the dataset with `support` as the private root and key `key`.
async fn open_at(support: &Path, mode: OpenMode, key: u8) -> Result<OwnerDataset, EngineError> {
    let request = OwnerOpenV1 {
        application_support: support.to_str().unwrap().into(),
        dataset_id: dataset(),
        key_id: key_id(),
        mode,
    };
    OwnerDataset::open(
        &request,
        DatasetKey::new([key; 32]),
        Arc::new(Refuse),
        Arc::new(SystemClock),
    )
    .await
}

/// The scratch directories this process holds in the temporary directory.
fn scratch() -> Vec<String> {
    let prefix = format!("currents-scratch-{}-", std::process::id());
    std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .filter_map(|entry| entry.unwrap().file_name().into_string().ok())
        .filter(|name| name.starts_with(&prefix))
        .collect()
}

/// Every file under `dir`, by path, with its bytes.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.insert(path.clone(), std::fs::read(&path).unwrap());
        }
    }
    found
}

#[tokio::test]
async fn cur_034_owner_create_then_open() {
    let _serial = SERIAL.lock().await;
    let home = Home::new();
    assert!(scratch().is_empty());
    let created = home.open(OpenMode::Create, KEY).await.unwrap();
    assert!(scratch().is_empty());
    let marker = created.marker().clone();
    assert_eq!((marker.dataset_id, marker.key_id), (dataset(), key_id()));
    assert_eq!(created.service().replay_health().unwrap(), Health::Healthy);
    created.close().await.unwrap();

    let opened = home.open(OpenMode::Open, KEY).await.unwrap();
    assert!(scratch().is_empty());
    assert_eq!(opened.marker(), &marker);
    assert_eq!(opened.service().replay_health().unwrap(), Health::Healthy);
    opened.close().await.unwrap();
}

#[tokio::test]
async fn cur_034_owner_open_wrong_key() {
    let _serial = SERIAL.lock().await;
    let home = Home::new();
    let created = home.open(OpenMode::Create, KEY).await.unwrap();
    let generation =
        (home.registry().join("generations")).join(created.marker().generation.to_string());
    created.close().await.unwrap();
    let watched = [
        home.registry().join("CURRENT"),
        generation.join("GENERATION"),
        generation.join("dataset.db"),
    ];
    let before = watched.clone().map(|path| std::fs::read(path).unwrap());

    let opened = home.open(OpenMode::Open, OTHER_KEY).await;
    opened.err().expect("another key opened the dataset");
    assert_eq!(watched.map(|path| std::fs::read(path).unwrap()), before);

    // The refused open released the registry, and the right key still opens it.
    let opened = home.open(OpenMode::Open, KEY).await.unwrap();
    opened.close().await.unwrap();
}

#[tokio::test]
async fn cur_034_owner_single_writer() {
    let _serial = SERIAL.lock().await;
    let home = Home::new();
    let first = home.open(OpenMode::Create, KEY).await.unwrap();
    refuses(
        home.open(OpenMode::Open, KEY).await.map(drop),
        ErrorClass::Locked,
    );
    first.close().await.unwrap();

    let second = home.open(OpenMode::Open, KEY).await.unwrap();
    second.close().await.unwrap();
}

#[tokio::test]
async fn cur_034_owner_open_refusals() {
    let _serial = SERIAL.lock().await;
    let home = Home::new();
    let library = home.dir.path().join("Library");
    for support in [home.dir.path(), library.as_path()] {
        refuses(
            open_at(support, OpenMode::Create, KEY).await.map(drop),
            "dir",
        );
    }
    assert!(!library.join("Currents").exists());

    refuses(home.open(OpenMode::Open, KEY).await.map(drop), "dir");
    assert!(!home.registry().exists());

    let created = home.open(OpenMode::Create, KEY).await.unwrap();
    created.close().await.unwrap();
    let before = files(&home.registry());
    refuses(home.open(OpenMode::Create, KEY).await.map(drop), "dir");
    assert_eq!(files(&home.registry()), before);
}

#[test]
fn cur_034_owner_request_has_no_key() {
    let request = serde_json::json!({
        "application_support": "/Users/synthetic/Library/Application Support",
        "dataset_id": dataset(),
        "key_id": key_id(),
        "mode": "Open",
    });
    let decoded: OwnerOpenV1 = decode(&serde_json::to_vec(&request).unwrap()).unwrap();
    assert_eq!(
        (decoded.dataset_id, decoded.key_id, decoded.mode),
        (dataset(), key_id(), OpenMode::Open)
    );

    for (field, value) in [
        ("key", serde_json::json!("10".repeat(32))),
        ("dataset_key", serde_json::json!(vec![KEY; 32])),
        ("note", serde_json::json!("synthetic")),
    ] {
        let mut named = request.clone();
        named[field] = value;
        let bytes = serde_json::to_vec(&named).unwrap();
        refuses(
            decode::<OwnerOpenV1>(&bytes).map(drop),
            ErrorClass::InvalidReference,
        );
    }
}
