use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use blink_domain::quick_panel::{Edit, Place, Target, sync::SharedPlace};

use super::*;

#[derive(Default)]
struct MockRemote {
    head: Mutex<Option<HeadInfo>>,
    snapshots: Mutex<BTreeMap<String, Vec<u8>>>,
    lose_ack: AtomicBool,
    reject_probe: AtomicBool,
    on_commit: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[async_trait::async_trait]
impl Remote for MockRemote {
    async fn verifies_preconditions(&self, _: &str, _: &[u8]) -> Result<bool> {
        Ok(!self.reject_probe.load(Ordering::Relaxed))
    }
}

#[async_trait::async_trait]
impl SyncStore for MockRemote {
    async fn ensure_layout(&self) -> std::result::Result<(), SyncError> {
        Ok(())
    }

    async fn read_head(&self) -> std::result::Result<Option<HeadInfo>, SyncError> {
        Ok(self.head.lock().unwrap().clone())
    }

    async fn read_snapshot(&self, name: &str) -> std::result::Result<Vec<u8>, SyncError> {
        Ok(self.snapshots.lock().unwrap()[name].clone())
    }

    async fn put_snapshot(&self, name: &str, bytes: &[u8]) -> std::result::Result<(), SyncError> {
        self.snapshots
            .lock()
            .unwrap()
            .entry(name.into())
            .or_insert_with(|| bytes.to_owned());
        Ok(())
    }

    async fn put_head_conditional(
        &self,
        etag: Option<&str>,
        head: &SyncHead,
    ) -> std::result::Result<(), SyncError> {
        {
            let mut current = self.head.lock().unwrap();
            if etag != current.as_ref().and_then(|info| info.etag.as_deref()) {
                return Err(SyncError::RemoteConflict {
                    message: blink_domain::config_sync::engine::PRECONDITION_FAILED.into(),
                });
            }
            *current = Some(HeadInfo {
                head: head.clone(),
                etag: Some(format!("\"{}\"", head.revision)),
            });
        }
        if let Some(hook) = self.on_commit.lock().unwrap().take() {
            hook();
        }
        if self.lose_ack.swap(false, Ordering::Relaxed) {
            return Err(SyncError::Network {
                message: "lost response after CAS".into(),
            });
        }
        Ok(())
    }
}

impl MockRemote {
    async fn advance(&self, edit: impl FnOnce(&mut PortableLayout)) {
        let before = read_remote(self).await.unwrap().unwrap();
        let mut layout = before.layout;
        edit(&mut layout);
        layout.validate().unwrap();
        let (link, bytes) = encode(Some(before.link), &layout).unwrap();
        let snapshot = link.name();
        self.put_snapshot(&snapshot, &bytes).await.unwrap();
        self.put_head_conditional(
            before.head.etag.as_deref(),
            &SyncHead {
                format_version: FORMAT_VERSION,
                snapshot,
                sha256: link.digest,
                revision: link.revision,
                device_id: "other".into(),
                updated_at: 0,
            },
        )
        .await
        .unwrap();
    }
}

fn setup(directory: &Path) -> Session {
    Session {
        device: "11111111111111111111111111111111".into(),
        journal: directory.join("journal.json"),
        store: Arc::new(Store::new(directory.join("layout"))),
    }
}

fn local_edit(session: &Session, edit: Edit, target: Option<Target>) -> Layout {
    let current = session.store.writable_layout().unwrap();
    session
        .store
        .edit(current.revision, edit, target)
        .unwrap()
        .layout
}

fn add(session: &Session, name: &str, x: u32) {
    local_edit(
        session,
        Edit::Add {
            selection: 0,
            title: name.into(),
            place: Place::Grid {
                group: None,
                x,
                y: 0,
            },
            duplicate: false,
        },
        Some(Target::File {
            path: std::env::temp_dir()
                .join(name)
                .to_string_lossy()
                .into_owned(),
        }),
    );
}

#[tokio::test]
async fn lost_cas_response_is_recovered_after_reopening_store() {
    let dir = tempfile::tempdir().unwrap();
    let session = setup(dir.path());
    let remote = MockRemote::default();
    add(&session, "Local file", 0);
    let context = inspect(&session, &remote).await.unwrap();
    remote.lose_ack.store(true, Ordering::Relaxed);
    let error = commit(&session, &remote, &context, context.local.clone())
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Recoverable));
    assert!(Journal::load(&session.journal).unwrap().pending.is_some());
    let recovered = setup(dir.path());
    let result = inspect(&recovered, &remote).await.unwrap();
    assert!(result.recovered);
    assert_eq!(result.revision, context.revision + 1);
    let journal = Journal::load(&session.journal).unwrap();
    assert!(journal.pending.is_none());
    assert_eq!(journal.baseline.unwrap().revision, 1);
    assert!(
        recovered
            .store
            .writable_layout()
            .unwrap()
            .launch_target(1)
            .is_ok()
    );
}

#[tokio::test]
async fn failed_layout_write_leaves_a_recoverable_journal() {
    let dir = tempfile::tempdir().unwrap();
    let session = setup(dir.path());
    let remote = MockRemote::default();
    add(&session, "Local file", 0);
    let before = inspect(&session, &remote).await.unwrap();
    let backup = dir.path().join("layout/state.previous.json");
    let obstruction = backup.clone();
    *remote.on_commit.lock().unwrap() =
        Some(Box::new(move || std::fs::create_dir(obstruction).unwrap()));
    assert!(matches!(
        commit(&session, &remote, &before, before.local.clone()).await,
        Err(Error::Recoverable)
    ));
    assert_eq!(
        session.store.writable_layout().unwrap().revision,
        before.revision
    );
    assert!(Journal::load(&session.journal).unwrap().pending.is_some());
    std::fs::remove_dir(backup).unwrap();
    let reopened = setup(dir.path());
    assert!(inspect(&reopened, &remote).await.unwrap().recovered);
    assert!(Journal::load(&session.journal).unwrap().pending.is_none());
}

#[tokio::test]
async fn newer_head_and_local_edits_are_rebased_after_uncertain_push() {
    let dir = tempfile::tempdir().unwrap();
    let session = setup(dir.path());
    let remote = MockRemote::default();
    add(&session, "First", 0);
    add(&session, "Second", 1);
    let initial = inspect(&session, &remote).await.unwrap();
    commit(&session, &remote, &initial, initial.local.clone())
        .await
        .unwrap();
    let first = format!("{}-1", session.device);
    let second = format!("{}-2", session.device);
    remote
        .advance(|layout| {
            layout.cards.get_mut(&first).unwrap().place = SharedPlace::Grid {
                group: None,
                x: 2,
                y: 0,
            };
        })
        .await;
    local_edit(
        &session,
        Edit::Rename {
            id: 2,
            title: "Before interruption".into(),
        },
        None,
    );
    let queued = inspect(&session, &remote).await.unwrap();
    let merge_context = |context: &Context| {
        blink_domain::quick_panel::sync::merge(
            context.base.as_ref().unwrap(),
            &context.local,
            &context.remote.as_ref().unwrap().layout,
            &BTreeMap::new(),
        )
        .layout
        .unwrap()
    };
    remote.lose_ack.store(true, Ordering::Relaxed);
    assert!(matches!(
        commit(&session, &remote, &queued, merge_context(&queued)).await,
        Err(Error::Recoverable)
    ));
    local_edit(
        &session,
        Edit::Rename {
            id: 2,
            title: "After interruption".into(),
        },
        None,
    );
    remote
        .advance(|layout| {
            layout.cards.get_mut(&first).unwrap().title = "From the other device".into();
        })
        .await;
    let reopened = setup(dir.path());
    let recovered = inspect(&reopened, &remote).await.unwrap();
    assert!(recovered.needs_recovery_review);
    let merged = merge_context(&recovered);
    assert_eq!(merged.cards[&first].title, "From the other device");
    assert_eq!(merged.cards[&second].title, "After interruption");
    assert!(matches!(
        merged.cards[&first].place,
        SharedPlace::Grid { x: 2, .. }
    ));
    commit(&reopened, &remote, &recovered, merged)
        .await
        .unwrap();
    assert!(
        reopened
            .store
            .writable_layout()
            .unwrap()
            .launch_target(2)
            .is_ok()
    );
}

#[tokio::test]
async fn stale_preview_and_unsupported_cas_cannot_replace_head_or_layout() {
    let dir = tempfile::tempdir().unwrap();
    let session = setup(dir.path());
    let remote = MockRemote::default();
    add(&session, "Local file", 0);
    let initial = inspect(&session, &remote).await.unwrap();
    remote.reject_probe.store(true, Ordering::Relaxed);
    assert!(matches!(
        commit(&session, &remote, &initial, initial.local.clone()).await,
        Err(Error::ConditionalWrite)
    ));
    assert!(remote.read_head().await.unwrap().is_none());
    assert_eq!(
        session.store.writable_layout().unwrap().revision,
        initial.revision
    );
    remote.reject_probe.store(false, Ordering::Relaxed);
    commit(&session, &remote, &initial, initial.local.clone())
        .await
        .unwrap();
    let outdated = inspect(&session, &remote).await.unwrap();
    remote
        .advance(|layout| {
            layout.cards.values_mut().next().unwrap().title = "Changed remotely".into()
        })
        .await;
    assert!(matches!(
        commit(&session, &remote, &outdated, outdated.local.clone()).await,
        Err(Error::Stale)
    ));
    assert_eq!(
        session.store.writable_layout().unwrap().revision,
        outdated.revision
    );

    remote.head.lock().unwrap().as_mut().unwrap().etag = None;
    assert!(matches!(
        inspect(&session, &remote).await,
        Err(Error::ConditionalWrite)
    ));
}
