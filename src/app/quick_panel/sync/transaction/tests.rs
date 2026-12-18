use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use blink_domain::quick_panel::{DisplayMode, Edit, Place, Rect, Target, sync::SharedPlace};

use super::super::{Choice, Options, Plan, new_id, preview_json};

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

fn target(name: &str) -> Target {
    Target::File {
        path: std::env::temp_dir()
            .join(name)
            .to_string_lossy()
            .into_owned(),
    }
}

fn add(session: &Session, name: &str, x: u32) {
    local_edit(
        session,
        Edit::Add {
            selection: 0,
            title: name.into(),
            place: Place::Grid {
                workspace: 1,
                group: None,
                x,
                y: 0,
            },
            duplicate: false,
        },
        Some(target(name)),
    );
}

fn add_in(session: &Session, name: &str, workspace: u32) -> Layout {
    local_edit(
        session,
        Edit::Add {
            selection: 0,
            title: name.into(),
            place: Place::Grid {
                workspace,
                group: None,
                x: 0,
                y: 0,
            },
            duplicate: false,
        },
        Some(target(name)),
    )
}

/// A layout of three workspaces, with a card in each.
fn three_workspaces(session: &Session) -> Layout {
    let added = local_edit(session, Edit::CreateWorkspace { title: "Work".into() }, None);
    let work = added.workspaces[1].id;
    let added = local_edit(session, Edit::CreateWorkspace { title: "More".into() }, None);
    let more = added.workspaces[2].id;
    add_in(session, "One", 1);
    add_in(session, "Two", work);
    add_in(session, "Three", more)
}

/// What a preview would commit, made the way `Request::Preview` makes it, and
/// then with `direction` chosen the way `Request::Resolve` leaves it.
async fn first_plan(
    session: &Session,
    remote: &MockRemote,
    direction: Option<Choice>,
) -> (Option<PortableLayout>, Context) {
    let context = inspect(session, remote).await.unwrap();
    let (mut plan, _) = Plan::preview(new_id().unwrap(), String::new(), context).unwrap();
    if let Some(direction) = direction {
        plan.direction = Some(direction);
        preview_json(&mut plan).unwrap();
    }
    let Plan {
        candidate,
        context,
        ..
    } = plan;
    (candidate, context)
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

/// What a device running before folders wrote to the shared storage.
async fn put_earlier_format(remote: &MockRemote, layout: &PortableLayout) {
    let mut saved = serde_json::to_value(layout).unwrap();
    for group in saved["groups"].as_object_mut().unwrap().values_mut() {
        group.as_object_mut().unwrap().remove("display_mode");
    }
    let layout: PortableLayout = serde_json::from_value(saved).unwrap();
    let bytes =
        serde_json::to_vec(&Snapshot { format_version: 1, parent: None, layout }).unwrap();
    let digest = snapshot_digest(&bytes);
    let head = SyncHead {
        format_version: 1,
        revision: 1,
        snapshot: snapshot_name(1, &digest),
        sha256: digest,
        device_id: "earlier".into(),
        updated_at: 0,
    };
    remote
        .snapshots
        .lock()
        .unwrap()
        .insert(head.snapshot.clone(), bytes);
    *remote.head.lock().unwrap() = Some(HeadInfo {
        head,
        etag: Some("\"earlier\"".into()),
    });
}

#[tokio::test]
async fn an_earlier_format_is_read_and_the_next_upload_writes_the_current_one() {
    let dir = tempfile::tempdir().unwrap();
    let session = setup(dir.path());
    let remote = MockRemote::default();
    add(&session, "Local file", 0);
    // The other device shared an area back when every group was one.
    let shared = Layout::default()
        .edit(
            0,
            Edit::CreateGroup {
                workspace: 1,
                title: "Tools".into(),
                rect: Some(Rect {
                    x: 0,
                    y: 0,
                    w: 3,
                    h: 3,
                }),
            },
            None,
        )
        .unwrap()
        .0;
    put_earlier_format(
        &remote,
        &PortableLayout::project(&shared, &session.device).unwrap(),
    )
    .await;

    let context = inspect(&session, &remote).await.unwrap();
    assert!(context.base.is_none());
    let earlier = context.remote.as_ref().unwrap();
    assert_eq!(
        earlier.layout.groups[&format!("{}-1", session.device)].display_mode,
        DisplayMode::Expanded
    );

    // Keeping the local layout uploads it, in the current format.
    commit(&session, &remote, &context, context.local.clone())
        .await
        .unwrap();
    let head = remote.read_head().await.unwrap().unwrap().head;
    assert_eq!((head.format_version, head.revision), (FORMAT_VERSION, 2));
    let bytes = remote.read_snapshot(&head.snapshot).await.unwrap();
    let envelope: Version = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(envelope.format_version, FORMAT_VERSION);
    assert_eq!(
        Journal::load(&session.journal).unwrap().baseline.unwrap().revision,
        2
    );
}

#[tokio::test]
async fn a_format_this_build_cannot_write_stops_before_touching_anything() {
    let dir = tempfile::tempdir().unwrap();
    let session = setup(dir.path());
    let remote = MockRemote::default();
    add(&session, "Local file", 0);
    let context = inspect(&session, &remote).await.unwrap();
    commit(&session, &remote, &context, context.local.clone())
        .await
        .unwrap();
    for format in [FORMAT_VERSION + 1, 0] {
        let mut info = remote.head.lock().unwrap().take().unwrap();
        info.head.format_version = format;
        *remote.head.lock().unwrap() = Some(info);
        let error = inspect(&session, &remote).await.err().unwrap();
        if format > FORMAT_VERSION {
            assert!(matches!(
                error,
                Error::Remote(SyncError::SchemaTooNew { format_version })
                    if format_version == format
            ));
        } else {
            assert!(matches!(error, Error::RemoteInvalid), "{error:?}");
        }
    }
}

#[tokio::test]
async fn a_journal_and_options_kept_by_an_earlier_build_keep_working() {
    let dir = tempfile::tempdir().unwrap();
    let session = setup(dir.path());
    let mut journal = Journal::default();
    journal.format_version = 1;
    write_json(&session.journal, &journal).unwrap();
    assert_eq!(
        Journal::load(&session.journal).unwrap().format_version,
        FORMAT_VERSION
    );
    // The next write keeps it in the current format.
    let remote = MockRemote::default();
    add(&session, "Local file", 0);
    let context = inspect(&session, &remote).await.unwrap();
    commit(&session, &remote, &context, context.local.clone())
        .await
        .unwrap();
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&session.journal).unwrap()).unwrap();
    assert_eq!(saved["format_version"], FORMAT_VERSION);

    journal.format_version = FORMAT_VERSION + 1;
    write_json(&session.journal, &journal).unwrap();
    assert!(matches!(
        Journal::load(&session.journal),
        Err(Error::Storage)
    ));

    let options = dir.path().join("options.json");
    assert!(Options::load(&options).unwrap().is_none());
    for format in [1, FORMAT_VERSION] {
        write_json(
            &options,
            &serde_json::json!({"format_version": format, "enabled": true, "device": session.device}),
        )
        .unwrap();
        let loaded = Options::load(&options).unwrap().unwrap();
        assert!(loaded.enabled);
        assert_eq!(loaded.format_version, FORMAT_VERSION);
    }
    write_json(
        &options,
        &serde_json::json!({"format_version": FORMAT_VERSION + 1, "enabled": true, "device": session.device}),
    )
    .unwrap();
    assert!(matches!(Options::load(&options), Err(Error::Storage)));
}

/// A device with several workspaces turns syncing on while the remote is
/// empty. What goes up is all of it, and committing leaves it as it was.
#[tokio::test]
async fn a_first_upload_carries_every_workspace_and_changes_nothing_locally() {
    let dir = tempfile::tempdir().unwrap();
    let session = setup(dir.path());
    let remote = MockRemote::default();
    let before = three_workspaces(&session);
    let (candidate, context) = first_plan(&session, &remote, None).await;
    assert!(context.remote.is_none());
    let candidate = candidate.unwrap();
    assert_eq!(candidate.workspaces.order.len(), 3);
    commit(&session, &remote, &context, candidate)
        .await
        .unwrap();
    let after = session.store.writable_layout().unwrap();
    assert_eq!(
        (after.workspaces.clone(), after.cards.clone()),
        (before.workspaces, before.cards)
    );
    assert_eq!(after.launch_target(2), Ok(&target("Two")));
    let uploaded = read_remote(&remote).await.unwrap().unwrap();
    assert_eq!(uploaded.layout, context.local);
}

/// Another device was there first. Keeping the local layout is that choice all
/// the way: every workspace of this device replaces what was up there.
#[tokio::test]
async fn keeping_the_local_layout_on_a_first_sync_uploads_every_workspace() {
    let remote = MockRemote::default();
    let first = setup(tempfile::tempdir().unwrap().path());
    let first = Session {
        device: "22222222222222222222222222222222".into(),
        ..first
    };
    add(&first, "From the other device", 0);
    let context = inspect(&first, &remote).await.unwrap();
    commit(&first, &remote, &context, context.local.clone())
        .await
        .unwrap();

    let late = setup(tempfile::tempdir().unwrap().path());
    let before = three_workspaces(&late);
    let (candidate, context) = first_plan(&late, &remote, Some(Choice::Local)).await;
    assert!(context.remote.is_some() && context.base.is_none());
    commit(&late, &remote, &context, candidate.unwrap())
        .await
        .unwrap();
    let after = late.store.writable_layout().unwrap();
    assert_eq!(
        (after.workspaces.clone(), after.cards.clone()),
        (before.workspaces, before.cards)
    );
    assert_eq!(after.launch_target(3), Ok(&target("Three")));
    let uploaded = read_remote(&remote).await.unwrap().unwrap();
    assert_eq!(uploaded.layout, context.local);
    assert_eq!(uploaded.layout.workspaces.order.len(), 3);
}
