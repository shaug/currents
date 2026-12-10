//! C14 owner open: the owner host creates or opens a dataset under its
//! private root with the dataset key held in memory, and gets back the
//! running service with the registry's lock held until close.
use crate::{DomainPlanner, HostGrants, Service, ServiceProfile};
use currents_protocol::{RequestContext, TrustedClock};
use currents_storage::{
    DatasetKey, GenerationMarkerV1, GenerationRegistry, KeyId, PrivateRoot, ScratchDirectory,
};
use currents_types::{
    errors::EngineError,
    ids::{ClientId, DatasetId, GrantId, InstanceId, SessionId},
    time::OffsetDateTime,
};
use std::{path::Path, sync::Arc};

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
}

/// A launched service and the registry whose exclusive lock it runs under.
/// A second open of the same dataset answers `Locked` until `close` returns.
pub struct OwnerDataset {
    service: Service,
    registry: GenerationRegistry,
    marker: GenerationMarkerV1,
}
impl OwnerDataset {
    /// Creates or opens the dataset `request` names under its private root,
    /// opens the active generation's store with `key` and launches the
    /// synthetic-profile service from its snapshot or by full replay into a
    /// scratch store, which is removed before this returns. A failed launch
    /// closes the service and returns the launch's error.
    pub async fn open(
        request: &OwnerOpenV1,
        key: DatasetKey,
        host: Arc<dyn HostGrants>,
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
            Arc::new(SystemClock),
        )
        .await?;
        if let Err(failed) = launch(&service).await {
            let _ = service.close().await;
            return Err(failed);
        }
        Ok(Self {
            service,
            registry,
            marker,
        })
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
