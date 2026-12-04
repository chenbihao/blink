use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use blink_domain::{
    config_sync::{
        HeadInfo, SyncError, SyncHead, SyncStore, WebDavClient,
        engine::is_precondition_failed,
        model::{snapshot_digest, snapshot_name},
    },
    quick_panel::{
        Layout,
        sync::{FORMAT_VERSION, MAX_SNAPSHOT_BYTES, PortableLayout, readable_version},
    },
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::{Error, Result};
use crate::app::quick_panel::store::{Store, write_json};

#[cfg(test)]
mod tests;

#[async_trait::async_trait]
pub(super) trait Remote: SyncStore {
    async fn verifies_preconditions(&self, name: &str, bytes: &[u8]) -> Result<bool>;
}

#[async_trait::async_trait]
impl Remote for WebDavClient {
    async fn verifies_preconditions(&self, name: &str, bytes: &[u8]) -> Result<bool> {
        Ok(self.verify_snapshot_preconditions(name, bytes).await?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Link {
    pub revision: u64,
    pub digest: String,
}

impl Link {
    fn from_head(head: &SyncHead) -> Result<Self> {
        check_version(head.format_version)?;
        let link = Self {
            revision: head.revision,
            digest: head.sha256.clone(),
        };
        if !link.valid() || link.name() != head.snapshot {
            return Err(Error::RemoteInvalid);
        }
        Ok(link)
    }

    fn valid(&self) -> bool {
        self.revision > 0
            && self.digest.len() == 64
            && self
                .digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    }

    fn name(&self) -> String {
        snapshot_name(self.revision, &self.digest)
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    format_version: u32,
    parent: Option<Link>,
    layout: PortableLayout,
}

async fn read_snapshot(remote: &dyn Remote, link: &Link) -> Result<Snapshot> {
    if !link.valid() {
        return Err(Error::RemoteInvalid);
    }
    let bytes = remote.read_snapshot(&link.name()).await?;
    if bytes.len() > MAX_SNAPSHOT_BYTES || snapshot_digest(&bytes) != link.digest {
        return Err(Error::RemoteInvalid);
    }
    let revision = link.revision;
    work(move || {
        let envelope: Version = serde_json::from_slice(&bytes).map_err(|_| Error::RemoteInvalid)?;
        check_version(envelope.format_version)?;
        let snapshot: Snapshot =
            serde_json::from_slice(&bytes).map_err(|_| Error::RemoteInvalid)?;
        let valid_parent = if revision == 1 {
            snapshot.parent.is_none()
        } else {
            snapshot
                .parent
                .as_ref()
                .is_some_and(|p| p.valid() && p.revision == revision - 1)
        };
        if !valid_parent || snapshot.layout.validate().is_err() {
            return Err(Error::RemoteInvalid);
        }
        Ok(snapshot)
    })
    .await
}

fn check_version(version: u32) -> Result<()> {
    if readable_version(version) {
        return Ok(());
    }
    match version {
        version if version > FORMAT_VERSION => Err(SyncError::SchemaTooNew {
            format_version: version,
        }
        .into()),
        _ => Err(Error::RemoteInvalid),
    }
}

#[derive(Deserialize)]
struct Version {
    format_version: u32,
}

#[derive(Clone)]
pub(super) struct RemoteLayout {
    head: HeadInfo,
    link: Link,
    parent: Option<Link>,
    pub layout: PortableLayout,
}

impl RemoteLayout {
    pub fn revision(&self) -> u64 {
        self.link.revision
    }
}

async fn checked_head(remote: &dyn Remote) -> Result<Option<(HeadInfo, Link)>> {
    remote
        .read_head()
        .await?
        .map(|head| {
            let link = Link::from_head(&head.head)?;
            if head.etag.is_none() {
                return Err(Error::ConditionalWrite);
            }
            Ok((head, link))
        })
        .transpose()
}

async fn read_remote(remote: &dyn Remote) -> Result<Option<RemoteLayout>> {
    let Some((head, link)) = checked_head(remote).await? else {
        return Ok(None);
    };
    let Snapshot { parent, layout, .. } = read_snapshot(remote, &link).await?;
    Ok(Some(RemoteLayout {
        head,
        link,
        parent,
        layout,
    }))
}

#[derive(Clone, Serialize, Deserialize)]
struct Pending {
    operation: String,
    candidate: Link,
    revision: u64,
    before: PortableLayout,
    after: PortableLayout,
    #[serde(default)]
    recovery_base: Option<PortableLayout>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Journal {
    format_version: u32,
    baseline: Option<Link>,
    pending: Option<Pending>,
}

impl Default for Journal {
    fn default() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            baseline: None,
            pending: None,
        }
    }
}

impl Journal {
    fn load(path: &Path) -> Result<Self> {
        let mut journal = read::<Self>(path)?.unwrap_or_default();
        // A journal kept by an earlier build is just as valid. It is saved
        // again in the current format the next time anything is written.
        if !readable_version(journal.format_version)
            || journal.baseline.as_ref().is_some_and(|link| !link.valid())
            || journal.pending.as_ref().is_some_and(|p| {
                !p.candidate.valid()
                    || p.before.validate().is_err()
                    || p.after.validate().is_err()
                    || p.recovery_base
                        .as_ref()
                        .is_some_and(|base| base.validate().is_err())
            })
        {
            return Err(Error::Storage);
        }
        journal.format_version = FORMAT_VERSION;
        Ok(journal)
    }
}

#[derive(Clone)]
pub(super) struct Session {
    pub device: String,
    pub journal: PathBuf,
    pub store: Arc<Store>,
}

/// The revision a device last synced with a connection, or `None` before the
/// first sync and when the record cannot be read.
pub(super) fn synced_revision(path: &Path) -> Option<u64> {
    Journal::load(path).ok()?.baseline.map(|link| link.revision)
}

pub(super) struct Context {
    pub revision: u64,
    pub local: PortableLayout,
    pub remote: Option<RemoteLayout>,
    pub base: Option<PortableLayout>,
    pub recovered: bool,
    pub needs_recovery_review: bool,
    recovery_base: Option<PortableLayout>,
}

pub(super) async fn inspect(session: &Session, remote: &dyn Remote) -> Result<Context> {
    let (mut local, mut journal) = load_local(session).await?;
    let latest = read_remote(remote).await?;
    let mut recovered = false;
    let mut recovery_base = None;
    let mut needs_recovery_review = false;
    if let Some(pending) = journal.pending.clone() {
        if local.sync.stamp.as_deref() == Some(&pending.operation) {
            // Layout and its receipt share an atomic file. A failed journal write
            // cannot cause a second apply or supersede later device edits.
            journal.baseline = Some(pending.candidate);
            journal.pending = None;
            save_journal(session, &journal).await?;
            recovered = true;
        } else if let Some(latest) = &latest {
            let frozen_projection_matches = if pending.revision == local.revision {
                let input = local.clone();
                let device = session.device.clone();
                let before = pending.before.clone();
                work(move || Ok(PortableLayout::project(&input, &device)? == before)).await?
            } else {
                false
            };
            if latest.link == pending.candidate && frozen_projection_matches {
                if latest.layout != pending.after {
                    return Err(Error::Storage);
                }
                local = apply_pending(session, &pending).await?;
                journal.baseline = Some(pending.candidate);
                journal.pending = None;
                save_journal(session, &journal).await?;
                recovered = true;
            } else {
                needs_recovery_review = true;
                if includes(remote, latest, &pending.candidate).await? {
                    // The push is already in history. Replay only edits made
                    // since the frozen local projection onto the latest remote.
                    recovery_base = Some(pending.before);
                } else {
                    recovery_base = pending.recovery_base;
                }
            }
        } else {
            needs_recovery_review = true;
        }
    }

    let base = match (recovery_base.clone(), &journal.baseline, &latest) {
        (Some(base), _, _) => Some(base),
        (_, Some(base), Some(latest)) if *base == latest.link => Some(latest.layout.clone()),
        (_, Some(base), Some(_)) => Some(read_snapshot(remote, base).await?.layout),
        _ => None,
    };
    let device = session.device.clone();
    let revision = local.revision;
    let local = work(move || Ok(PortableLayout::project(&local, &device)?)).await?;
    Ok(Context {
        revision,
        local,
        remote: latest,
        base,
        recovered,
        needs_recovery_review,
        recovery_base,
    })
}

async fn includes(remote: &dyn Remote, latest: &RemoteLayout, candidate: &Link) -> Result<bool> {
    if latest.link.revision <= candidate.revision {
        return Ok(latest.link == *candidate);
    }
    let mut parent = latest.parent.clone();
    // If history is unusually long, leave the pending journal in place and
    // require a fresh preview against the last known baseline.
    for _ in 0..32 {
        let Some(link) = parent else { break };
        if link.revision == candidate.revision {
            return Ok(link == *candidate);
        }
        parent = read_snapshot(remote, &link).await?.parent;
    }
    Ok(false)
}

pub(super) async fn commit(
    session: &Session,
    remote: &dyn Remote,
    context: &Context,
    after: PortableLayout,
) -> Result<u64> {
    let expected = context.remote.as_ref().map(|remote| &remote.head);
    let check_head = |head: Option<(HeadInfo, Link)>| {
        if head.as_ref().map(|(head, _)| head) == expected {
            Ok(())
        } else {
            Err(Error::Stale)
        }
    };
    check_head(checked_head(remote).await?)?;
    let (local, mut journal) = load_local(session).await?;
    if local.revision != context.revision {
        return Err(Error::Stale);
    }
    let operation = super::new_id()?;
    let device = session.device.clone();
    let stamp = operation.clone();
    let parent = context.remote.as_ref().map(|remote| remote.link.clone());
    let upload = context
        .remote
        .as_ref()
        .is_none_or(|remote| remote.layout != after);
    let before = context.local.clone();
    let (after, candidate) = work(move || {
        // Validate against the actual local store before any data goes on the wire.
        if PortableLayout::project(&local, &device)? != before {
            return Err(Error::Stale);
        }
        after.into_local(&local, &device, Some(stamp))?;
        let candidate = if upload {
            Some(encode(parent, &after)?)
        } else {
            None
        };
        Ok((after, candidate))
    })
    .await?;

    let (link, put_head) = if let Some((link, bytes)) = candidate {
        let name = link.name();
        remote.ensure_layout().await?;
        remote.put_snapshot(&name, &bytes).await?;
        if !remote.verifies_preconditions(&name, &bytes).await? {
            return Err(Error::ConditionalWrite);
        }
        check_head(checked_head(remote).await?)?;
        let head = SyncHead {
            format_version: FORMAT_VERSION,
            revision: link.revision,
            snapshot: name,
            sha256: link.digest.clone(),
            device_id: session.device.clone(),
            updated_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs() as i64),
        };
        (link, Some(head))
    } else {
        (
            context.remote.as_ref().ok_or(Error::Stale)?.link.clone(),
            None,
        )
    };
    if load_revision(session).await? != context.revision {
        return Err(Error::Stale);
    }
    let pending = Pending {
        operation,
        candidate: link,
        revision: context.revision,
        before: context.local.clone(),
        after,
        recovery_base: context.recovery_base.clone(),
    };
    journal.pending = Some(pending.clone());
    save_journal(session, &journal).await?;
    if let Some(head) = put_head {
        tracing::debug!(
            revision = head.revision,
            "quick panel sync journal saved before CAS"
        );
        if let Err(error) = remote
            .put_head_conditional(expected.and_then(|head| head.etag.as_deref()), &head)
            .await
        {
            if is_precondition_failed(&error) {
                return Err(Error::Stale);
            }
            if matches!(
                error,
                SyncError::Auth { .. } | SyncError::Permission { .. } | SyncError::Quota { .. }
            ) {
                return Err(error.into());
            }
            return Err(Error::Recoverable);
        }
        // Check the outcome even on a 2xx. A newer head means the user must
        // see an updated preview before we apply anything to this device.
        match checked_head(remote).await {
            Ok(Some((_, current))) if current == pending.candidate => {}
            Ok(Some(_)) => return Err(Error::Stale),
            _ => return Err(Error::Recoverable),
        }
    } else {
        check_head(checked_head(remote).await?)?;
    }
    apply_pending(session, &pending).await?;
    let revision = pending.candidate.revision;
    journal.baseline = Some(pending.candidate);
    journal.pending = None;
    save_journal(session, &journal).await?;
    tracing::info!(
        revision,
        uploaded = upload,
        "quick panel layout synchronized"
    );
    Ok(revision)
}

fn encode(parent: Option<Link>, layout: &PortableLayout) -> Result<(Link, Vec<u8>)> {
    let revision = match &parent {
        Some(parent) => parent.revision.checked_add(1).ok_or(Error::RemoteInvalid)?,
        None => 1,
    };
    let snapshot = Snapshot {
        format_version: FORMAT_VERSION,
        parent,
        layout: layout.clone(),
    };
    let bytes = serde_json::to_vec(&snapshot).map_err(|_| Error::Storage)?;
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err(Error::TooLarge);
    }
    let digest = snapshot_digest(&bytes);
    Ok((Link { revision, digest }, bytes))
}

async fn apply_pending(session: &Session, pending: &Pending) -> Result<Layout> {
    let store = session.store.clone();
    let pending = pending.clone();
    let device = session.device.clone();
    work(move || {
        store
            .replace_layout(pending.revision, |local| {
                pending
                    .after
                    .into_local(local, &device, Some(pending.operation))
            })
            .map_err(|error| match error {
                super::StoreError::Layout(blink_domain::quick_panel::LayoutError::Conflict) => {
                    Error::Stale
                }
                _ => Error::Recoverable,
            })
    })
    .await
}

async fn load_local(session: &Session) -> Result<(Layout, Journal)> {
    let Session { store, journal, .. } = session.clone();
    work(move || Ok((store.writable_layout()?, Journal::load(&journal)?))).await
}

async fn load_revision(session: &Session) -> Result<u64> {
    let store = session.store.clone();
    work(move || Ok(store.writable_layout()?.revision)).await
}

async fn save_journal(session: &Session, journal: &Journal) -> Result<()> {
    let path = session.journal.clone();
    let journal = journal.clone();
    work(move || Ok(write_json(&path, &journal)?)).await
}

pub(super) async fn work<T: Send + 'static>(
    f: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|_| Error::Storage)?
}

pub(super) fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| Error::Storage),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Error::Storage),
    }
}
