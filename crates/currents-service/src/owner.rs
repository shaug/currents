//! C14 owner open: the owner host creates or opens a dataset under its
//! private root with the dataset key held in memory, and gets back the
//! running service with the registry's lock held until close.
use crate::{BackupCoordinator, DomainPlanner, HostGrants, Service, ServiceProfile};
use currents_protocol::{PreviewV1, RequestContext, TrustedClock};
use currents_storage::{
    BackupPolicy, DatasetKey, GenerationMarkerV1, GenerationRegistry, KeyId, PrivateRoot,
    ProtectionReport, RecoveryKey, ScratchDirectory,
};
use currents_types::{
    errors::EngineError,
    ids::{AccountId, ClientId, CommandId, DatasetId, Digest, GrantId, InstanceId, SessionId},
    policy::{AgentAccessV1, AgentReadsV1},
    time::{
        DateBasis, DateScope, OffsetDateTime, QUERY_SEMANTICS_VERSION, ReadBasis,
        SELECTION_POLICY_VERSION,
    },
};
use std::{path::Path, sync::Arc};
use tokio::sync::Mutex;

/// The owner host's open request. It names no key: the key travels apart
/// from it, and a request that adds a field fails to decode. It has no
/// `Debug`, so a log line cannot print the owner's path.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerOpenV1 {
    /// The owner's `Library/Application Support` directory.
    pub application_support: String,
    pub dataset_id: DatasetId,
    /// The host's nonsecret name for the key, which `Create` records.
    pub key_id: KeyId,
    pub mode: OpenMode,
}

/// The owner host's request for a dataset's active key ID. Like
/// `OwnerOpenV1`, it refuses unknown fields and has no `Debug`.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerKeyIdV1 {
    /// The owner's `Library/Application Support` directory.
    pub application_support: String,
    pub dataset_id: DatasetId,
}

/// Whether an open makes a new dataset or opens an existing one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
pub enum OpenMode {
    /// Makes the dataset's registry and its first generation. Refuses a
    /// registry directory that exists and is not empty.
    Create,
    /// Opens the registry's active generation.
    Open,
}

/// The session the owner host binds from a client identity it has
/// verified. A request names none of these fields: the host supplies them,
/// and a context that adds a field fails to decode.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostSessionV1 {
    pub authenticated_client: ClientId,
    pub session: SessionId,
    pub grant_id: GrantId,
    pub scope: HostScopeV1,
}

/// The scope a host binds a session with: `Agent`, which the bind replaces
/// with the scope the owner's current agent grant names, or a scope the host
/// states.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub enum HostScopeV1 {
    Agent,
    #[serde(untagged)]
    Stated(SessionScopeV1),
}

/// What a session may send: queries when `reads` is set, over the accounts
/// `accounts` names, and the commands `operations` lists. Only a session
/// with `approves` may read and approve another session's pending command.
/// A scope that adds a field fails to decode.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionScopeV1 {
    pub reads: bool,
    pub accounts: AccountsV1,
    pub operations: OperationScopeV1,
    pub approves: bool,
}

impl SessionScopeV1 {
    /// The scope `grant` names: its accounts when it reads any, and only
    /// `ProposeOrganization` when it allows proposals. Without a grant the
    /// scope reads and sends nothing. It never approves.
    pub fn agent(grant: Option<&AgentAccessV1>) -> Self {
        let accounts = match grant.map(|grant| &grant.reads) {
            Some(AgentReadsV1::Accounts(accounts)) => Some(accounts.clone()),
            Some(AgentReadsV1::Off) | None => None,
        };
        let proposals = grant.is_some_and(|grant| grant.proposals);
        Self {
            reads: accounts.is_some(),
            accounts: AccountsV1::Only(accounts.unwrap_or_default()),
            operations: OperationScopeV1::Only(
                (proposals.then(|| "ProposeOrganization".to_owned()))
                    .into_iter()
                    .collect(),
            ),
            approves: false,
        }
    }
}

/// The accounts a session reads. A session limited to `Only` reads the
/// household as if it held only those accounts.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub enum AccountsV1 {
    /// Every account.
    Every,
    /// Only the accounts the list names.
    Only(Vec<AccountId>),
}

/// The authorization helper's request for the challenge the service
/// published for `session`'s preview of `command_id`. It and the two
/// approval DTOs below are host-only and refuse an added field.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalLookupV1 {
    pub session: SessionId,
    pub command_id: CommandId,
}

/// A challenge awaiting approval: the preview the helper shows the owner
/// and the nonce its approval names.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct PendingApprovalV1 {
    pub dataset_id: DatasetId,
    pub instance_id: InstanceId,
    pub session: SessionId,
    pub command_id: CommandId,
    pub nonce: uuid::Uuid,
    #[serde(with = "currents_types::time::instant")]
    pub issued_at: OffsetDateTime,
    pub preview: PreviewV1,
}

/// The helper's approval of the challenge with `nonce` for `session`'s
/// `command_id`, whose preview has `digest`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalV1 {
    pub session: SessionId,
    pub command_id: CommandId,
    pub nonce: uuid::Uuid,
    pub digest: Digest,
}

/// The commands a session may preview and submit.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub enum OperationScopeV1 {
    /// Every operation a client may send.
    Every,
    /// Only the operations whose JSON `kind` the list names.
    Only(Vec<String>),
}
impl OperationScopeV1 {
    /// Whether the scope lists the operation whose `kind` is `kind`.
    pub fn lists(&self, kind: &str) -> bool {
        match self {
            Self::Every => true,
            Self::Only(kinds) => kinds.iter().any(|listed| listed == kind),
        }
    }
    /// Whether the scope lists any operation.
    pub fn lists_any(&self) -> bool {
        match self {
            Self::Every => true,
            Self::Only(kinds) => !kinds.is_empty(),
        }
    }
}

/// A launched service and the registry whose exclusive lock it runs under.
/// A second open of the same dataset answers `Locked` until `close` returns.
/// Its backup calls (C13) take turns on the registry.
pub struct OwnerDataset {
    service: Service,
    registry: Mutex<GenerationRegistry>,
    marker: GenerationMarkerV1,
}
impl OwnerDataset {
    /// Creates or opens the dataset `request` names under its private root,
    /// opens the active generation's store with `key` and launches the
    /// synthetic-profile service from its snapshot or by full replay into a
    /// scratch store, which is removed before this returns. The service
    /// samples `clock` for every authorization. A failed launch closes the
    /// service and returns the launch's error.
    pub async fn open(
        request: &OwnerOpenV1,
        key: DatasetKey,
        host: Arc<dyn HostGrants>,
        clock: Arc<dyn TrustedClock + Send + Sync>,
    ) -> Result<Self, EngineError> {
        let root = PrivateRoot::new(Path::new(&request.application_support))?;
        let dir = root.registry(request.dataset_id)?;
        let (registry, store) = match request.mode {
            OpenMode::Create => {
                let mut registry = GenerationRegistry::create(&dir, request.dataset_id)?;
                let instance =
                    InstanceId::new(uuid::Uuid::new_v4()).ok_or_else(EngineError::unavailable)?;
                // The key cannot be copied, so the service runs on the store
                // `prepare` opened. That store holds only its schema, which
                // WAL with full sync has made durable, and `activate`
                // flushes the WAL beside `dataset.db`.
                let (staged, store) = registry.prepare(key, request.key_id, instance).await?;
                if let Err(failed) = registry.activate(staged) {
                    let _ = store.close().await;
                    return Err(failed);
                }
                (registry, store)
            }
            OpenMode::Open => {
                let registry = GenerationRegistry::open(&dir, request.dataset_id)?;
                let store = registry.open_active(key).await?;
                (registry, store)
            }
        };
        let marker = registry
            .active()
            .cloned()
            .ok_or_else(|| EngineError::refused("registry"))?;
        let service = Service::new(
            store,
            request.dataset_id,
            marker.instance_id,
            ServiceProfile::Synthetic,
            host,
            Arc::new(DomainPlanner),
            clock,
        )
        .await?;
        if let Err(failed) = launch(&service).await {
            let _ = service.close().await;
            return Err(failed);
        }
        Ok(Self {
            service,
            registry: Mutex::new(registry),
            marker,
        })
    }

    /// The key ID that the `CURRENT` marker of the dataset `request` names
    /// records. It takes no lock and writes nothing, so it answers while
    /// the dataset is open. Refuses a dataset with no registry or no active
    /// generation with `dataset_id`.
    pub fn active_key_id(request: &OwnerKeyIdV1) -> Result<KeyId, EngineError> {
        PrivateRoot::new(Path::new(&request.application_support))?.active_key_id(request.dataset_id)
    }

    /// The running service.
    pub fn service(&self) -> &Service {
        &self.service
    }

    /// The active generation's marker, which names the instance every
    /// request context must carry.
    pub fn marker(&self) -> &GenerationMarkerV1 {
        &self.marker
    }

    /// The context of a request on `session`, which names this dataset's
    /// active instance.
    pub fn context(&self, session: &HostSessionV1) -> RequestContext {
        RequestContext {
            authenticated_client: session.authenticated_client,
            session: session.session,
            grant_id: session.grant_id,
            instance_id: self.marker.instance_id,
        }
    }

    /// Records `dir` as the backup destination.
    pub async fn set_backup_destination(&self, dir: &Path) -> Result<(), EngineError> {
        self.registry.lock().await.set_backup_destination(dir)
    }

    /// Judges the dataset's protection at its verified head and the system
    /// clock's time, with whether the host stores the recovery key.
    pub async fn protection_report(
        &self,
        recovery_key_stored: bool,
    ) -> Result<ProtectionReport, EngineError> {
        let state = (self.registry.lock().await)
            .protection_state(self.service.head()?, recovery_key_stored)?;
        Ok(BackupPolicy::evaluate(&state, OffsetDateTime::now_utc()))
    }

    /// Backs the dataset up at its verified head under `key`.
    pub async fn back_up(&self, ctx: RequestContext, key: &RecoveryKey) -> Result<(), EngineError> {
        let now = OffsetDateTime::now_utc();
        // An export reads only the basis's dataset and commit.
        let basis = ReadBasis {
            dataset_id: self.marker.dataset_id,
            through_commit: self.service.head()?,
            effective_scope: DateScope {
                start: None,
                end: None,
                basis: DateBasis::Effective,
            },
            evaluation_instant: now,
            query_semantics_version: QUERY_SEMANTICS_VERSION,
            selection_policy_version: SELECTION_POLICY_VERSION,
            unit_catalog_version: 1,
        };
        let mut registry = self.registry.lock().await;
        BackupCoordinator::back_up(&mut registry, &self.service, ctx, basis, key, now).await?;
        Ok(())
    }

    /// Checks that the active instance's latest backup restores under
    /// `key`, with `BackupCoordinator::check_restore`'s answers. Without a
    /// backup it answers `InvalidReference` naming `archive`.
    pub async fn check_restore(&self, key: &RecoveryKey) -> Result<(), EngineError> {
        let now = OffsetDateTime::now_utc();
        let mut registry = self.registry.lock().await;
        let state = registry.protection_state(self.service.head()?, true)?;
        let latest = (BackupPolicy::evaluate(&state, now).current)
            .ok_or_else(|| EngineError::refused("archive"))?;
        BackupCoordinator::check_restore(&mut registry, &latest, key, now).await?;
        Ok(())
    }

    /// Closes the service, then releases the registry's lock.
    pub async fn close(self) -> Result<(), EngineError> {
        let closed = self.service.close().await;
        drop(self.registry);
        closed
    }
}

/// Launches `service` by full replay into a store in a new scratch
/// directory, which is removed when this returns.
async fn launch(service: &Service) -> Result<(), EngineError> {
    let scratch = ScratchDirectory::create()?;
    service.launch(scratch.store("replay.db").await?).await?;
    Ok(())
}

/// The system wall clock.
pub struct SystemClock;
impl TrustedClock for SystemClock {
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::now_utc()
    }
}
