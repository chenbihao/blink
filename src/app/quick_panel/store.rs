use blink_domain::quick_panel::{
    DropItem, DropPlacement, DropRow, Edit, Layout, LayoutError, Place, Rect, SCHEMA_VERSION,
    Target, Undo, UndoInfo, UndoKind,
};
use serde::Serialize;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use thiserror::Error;

use super::usage::{Density, SortMode, Usage, UsageStore};

#[derive(Debug, Error)]
pub(super) enum StoreError {
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error("storage_error")]
    Io(#[from] io::Error),
    #[error("storage_error")]
    Json(#[from] serde_json::Error),
    #[error("recovery_required")]
    RecoveryRequired,
    #[error("nothing_to_undo")]
    NothingToUndo,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Recovery {
    Backup,
    Unreadable,
    NewerVersion,
}

#[derive(Serialize)]
pub(crate) struct Snapshot {
    layout: Option<Layout>,
    recovery: Option<Recovery>,
    /// The edit `Ctrl+Z` reverses next.
    undo: Option<UndoInfo>,
    /// Launch counts and sort orders, kept apart from the layout.
    usage: Usage,
}

#[derive(Serialize)]
pub(crate) struct Commit {
    pub(super) layout: Layout,
    pub(super) focus: Option<u32>,
    pub(super) undo: Option<UndoInfo>,
    /// Set only when this commit was itself an undo.
    pub(super) reverted: Option<UndoInfo>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum PinOutcome {
    Added { id: u32, place: Place },
    Existing { id: u32 },
    NeedsPlace,
}

enum Loaded {
    Writable(Writable),
    Blocked(Recovery, Option<Layout>),
}

/// The live layout, whether a previous copy exists for recovery, and the
/// edits `Ctrl+Z` can still reverse.
struct Writable {
    layout: Layout,
    on_disk: bool,
    undo: Undo,
}

/// How a commit relates to the undo history.
enum History {
    /// A structural edit, or a batch of bindings: remember the content that
    /// preceded it.
    Record(UndoInfo),
    /// Bindings and sharing have their own reverse operations.
    Break,
    /// Locking and undoing leave the history alone.
    Keep,
}

pub(super) struct Store {
    directory: PathBuf,
    loaded: Mutex<Option<Loaded>>,
    usage: UsageStore,
}

impl Store {
    pub(super) fn new(directory: PathBuf) -> Self {
        Self {
            usage: UsageStore::new(directory.join("usage.json")),
            directory,
            loaded: Mutex::new(None),
        }
    }

    pub(super) fn sync_directory(&self) -> PathBuf {
        self.directory.join("sync")
    }

    pub(super) fn writable_layout(&self) -> Result<Layout, StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        match cell.get_or_insert_with(|| self.load()) {
            Loaded::Writable(state) => Ok(state.layout.clone()),
            _ => Err(StoreError::RecoveryRequired),
        }
    }

    /// Used for shared layouts and approvals. They replace or re-decide local
    /// content, so nothing recorded before them may be replayed over the result.
    pub(super) fn replace_layout(
        &self,
        revision: u64,
        replace: impl FnOnce(&Layout) -> Result<Layout, LayoutError>,
    ) -> Result<Layout, StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Writable(state) = cell.get_or_insert_with(|| self.load()) else {
            return Err(StoreError::RecoveryRequired);
        };
        if state.layout.revision != revision {
            return Err(LayoutError::Conflict.into());
        }
        let candidate = replace(&state.layout)?;
        state
            .commit(&self.directory, candidate, None, History::Break)
            .map(|commit| commit.layout)
    }

    fn load(&self) -> Loaded {
        let primary = read(&self.directory.join("state.json"));
        if let Ok(Some(value)) = &primary {
            if value
                .get("schema_version")
                .and_then(serde_json::Value::as_u64)
                .is_some_and(|v| v > u64::from(SCHEMA_VERSION))
            {
                return Loaded::Blocked(Recovery::NewerVersion, None);
            }
            if let Some(layout) = valid_layout(value.clone()) {
                return Loaded::Writable(Writable {
                    layout,
                    on_disk: true,
                    undo: Undo::default(),
                });
            }
        }
        match read(&self.directory.join("state.previous.json")) {
            Ok(Some(backup)) => match valid_layout(backup) {
                Some(layout) => Loaded::Blocked(Recovery::Backup, Some(layout)),
                None => Loaded::Blocked(Recovery::Unreadable, None),
            },
            Ok(None) if matches!(primary, Ok(None)) => Loaded::Writable(Writable {
                layout: Layout::default(),
                on_disk: false,
                undo: Undo::default(),
            }),
            _ => Loaded::Blocked(Recovery::Unreadable, None),
        }
    }

    pub(super) fn snapshot(&self) -> Snapshot {
        let mut cell = self.loaded.lock().unwrap();
        let mut next_id = u32::MAX;
        let (layout, recovery, undo) = match cell.get_or_insert_with(|| self.load()) {
            Loaded::Writable(state) => {
                next_id = state.layout.next_id();
                (
                    Some(state.layout.clone()),
                    None,
                    state.undo.latest(),
                )
            }
            Loaded::Blocked(reason, layout) => {
                next_id = layout.as_ref().map_or(next_id, Layout::next_id);
                (layout.clone(), Some(*reason), None)
            }
        };
        Snapshot {
            layout,
            recovery,
            undo,
            usage: self.usage.view(next_id),
        }
    }

    /// Count one opening of a shortcut. It changes no layout revision.
    pub(super) fn record_launch(&self, card: u32) {
        let next_id = match self.writable_layout() {
            Ok(layout) => layout.next_id(),
            Err(error) => {
                tracing::debug!(card, %error, "quick panel launch not counted");
                return;
            }
        };
        self.usage.record(card, next_id);
    }

    /// Choose how a folder orders its members.
    pub(super) fn set_sort_mode(&self, folder: u32, mode: SortMode) -> Result<Usage, StoreError> {
        let next_id = self.writable_layout()?.next_id();
        self.usage.set_sort_mode(folder, mode);
        tracing::debug!(folder, ?mode, "quick panel folder sort order changed");
        Ok(self.usage.view(next_id))
    }

    pub(super) fn edit(
        &self,
        revision: u64,
        edit: Edit,
        target: Option<Target>,
    ) -> Result<Commit, StoreError> {
        let history = match UndoKind::for_edit(&edit) {
            Some(kind) => History::Record(UndoInfo { kind, count: 1 }),
            None if matches!(edit, Edit::Lock { .. }) => History::Keep,
            None => History::Break,
        };
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Writable(state) = cell.get_or_insert_with(|| self.load()) else {
            return Err(StoreError::RecoveryRequired);
        };
        let (candidate, focus) = state.layout.edit(revision, edit, target)?;
        state.commit(&self.directory, candidate, focus, history)
    }

    pub(super) fn undo(&self, revision: u64) -> Result<Commit, StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Writable(state) = cell.get_or_insert_with(|| self.load()) else {
            return Err(StoreError::RecoveryRequired);
        };
        if state.layout.revision != revision {
            return Err(LayoutError::Conflict.into());
        }
        let (candidate, focus, reverted) = state
            .undo
            .restore(&state.layout)
            .map_err(|error| match error {
                LayoutError::Invalid => StoreError::NothingToUndo,
                error => error.into(),
            })?;
        let mut commit = state.commit(&self.directory, candidate, focus, History::Keep)?;
        state.undo.pop();
        commit.reverted = Some(reverted);
        // Report what the next Ctrl+Z reverses, not the edit just undone.
        commit.undo = state.undo.latest();
        Ok(commit)
    }

    /// Bind a batch of cards in one commit. Unlike a single rebinding, which
    /// has its own way back, the batch was confirmed as one list: it is one
    /// edit, so one step takes all of it back.
    pub(super) fn rebind_batch(
        &self,
        revision: u64,
        bindings: Vec<(u32, Target)>,
    ) -> Result<Commit, StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Writable(state) = cell.get_or_insert_with(|| self.load()) else {
            return Err(StoreError::RecoveryRequired);
        };
        let count = u32::try_from(bindings.len()).map_err(|_| LayoutError::Invalid)?;
        let (candidate, focus) = state.layout.rebind_batch(revision, bindings)?;
        state.commit(
            &self.directory,
            candidate,
            focus,
            History::Record(UndoInfo {
                kind: UndoKind::Rebind,
                count,
            }),
        )
    }

    pub(super) fn set_active_workspace(&self, workspace: u32) -> Result<(), StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Writable(state) = cell.get_or_insert_with(|| self.load()) else {
            return Err(StoreError::RecoveryRequired);
        };
        if state.layout.workspace(workspace).is_none() {
            return Err(LayoutError::Invalid.into());
        }
        self.usage.set_active_workspace(workspace)?;
        Ok(())
    }

    /// How large the panel draws its cells. A preference of this device, so it
    /// is read whether or not a layout can be.
    pub(super) fn density(&self) -> Density {
        self.usage.density()
    }

    pub(super) fn set_density(&self, density: Density) -> Result<(), StoreError> {
        tracing::debug!(?density, "quick panel density changed");
        self.usage.set_density(density)?;
        Ok(())
    }

    pub(super) fn pin_default(
        &self,
        viewport: Rect,
        title: String,
        target: Target,
    ) -> Result<PinOutcome, StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Writable(state) = cell.get_or_insert_with(|| self.load()) else {
            return Err(StoreError::RecoveryRequired);
        };
        let active_ws = self
            .usage
            .active_workspace()
            .filter(|id| state.layout.workspace(*id).is_some())
            .unwrap_or_else(|| state.layout.default_workspace_id());
        if let Some(id) = state.layout.find_duplicate_in_workspace(active_ws, &target) {
            return Ok(PinOutcome::Existing { id });
        }
        if state.layout.locked {
            return Err(LayoutError::Locked.into());
        }
        let Some(place) = state.layout.first_visible_grid_place(active_ws, viewport) else {
            return Ok(PinOutcome::NeedsPlace);
        };
        let (candidate, focus) = state.layout.edit(
            state.layout.revision,
            Edit::Add {
                selection: 0,
                title,
                place,
                duplicate: false,
            },
            Some(target),
        )?;
        let id = focus.ok_or(LayoutError::Invalid)?;
        state.commit(
            &self.directory,
            candidate,
            None,
            History::Record(UndoInfo {
                kind: UndoKind::Add,
                count: 1,
            }),
        )?;
        Ok(PinOutcome::Added { id, place })
    }

    pub(super) fn plan_drop(
        &self,
        revision: u64,
        viewport: Rect,
        anchor: Place,
        items: Vec<DropItem>,
    ) -> Result<Vec<DropRow>, StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Writable(state) = cell.get_or_insert_with(|| self.load()) else {
            return Err(StoreError::RecoveryRequired);
        };
        if state.layout.revision != revision {
            return Err(LayoutError::Conflict.into());
        }
        Ok(state.layout.plan_drop(viewport, anchor, items)?)
    }

    pub(super) fn commit_drop(
        &self,
        revision: u64,
        anchor: Place,
        placements: Vec<DropPlacement>,
        allow_duplicates: bool,
    ) -> Result<Commit, StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Writable(state) = cell.get_or_insert_with(|| self.load()) else {
            return Err(StoreError::RecoveryRequired);
        };
        let count = u32::try_from(placements.len()).map_err(|_| LayoutError::Invalid)?;
        let (candidate, focus) = state.layout.commit_drop(
            revision,
            placements,
            anchor,
            allow_duplicates,
        )?;
        state.commit(
            &self.directory,
            candidate,
            Some(focus),
            History::Record(UndoInfo {
                kind: UndoKind::Drop,
                count,
            }),
        )
    }

    pub(super) fn recover(&self) -> Result<Snapshot, StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Blocked(Recovery::Backup, Some(backup)) =
            cell.get_or_insert_with(|| self.load())
        else {
            return Err(StoreError::RecoveryRequired);
        };
        let damaged = self.directory.join("state.json");
        match std::fs::read(&damaged) {
            Ok(bytes) => write_bytes(
                &self
                    .directory
                    .join(format!("state.damaged-{}.json", timestamp())),
                &bytes,
            )?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        write_json(&damaged, backup)?;
        let layout = backup.clone();
        *cell = Some(Loaded::Writable(Writable {
            layout: layout.clone(),
            on_disk: true,
            undo: Undo::default(),
        }));
        let next_id = layout.next_id();
        Ok(Snapshot {
            layout: Some(layout),
            recovery: None,
            undo: None,
            usage: self.usage.view(next_id),
        })
    }

    pub(super) fn target(&self, revision: u64, id: u32) -> Result<Target, StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        let layout = match cell.get_or_insert_with(|| self.load()) {
            Loaded::Writable(state) => &state.layout,
            _ => return Err(StoreError::RecoveryRequired),
        };
        if layout.revision != revision {
            return Err(LayoutError::Conflict.into());
        }
        Ok(layout.launch_target(id)?.clone())
    }
}

impl Writable {
    /// The history changes only after the candidate is safely on disk, so a
    /// failed write neither records an edit nor consumes one.
    fn commit(
        &mut self,
        directory: &Path,
        candidate: Layout,
        focus: Option<u32>,
        history: History,
    ) -> Result<Commit, StoreError> {
        persist(directory, &self.layout, &mut self.on_disk, &candidate)?;
        match history {
            History::Record(info) => self.undo.push(info, &self.layout),
            History::Break => self.undo.clear(),
            History::Keep => {}
        }
        self.layout = candidate.clone();
        Ok(Commit {
            layout: candidate,
            focus,
            undo: self.undo.latest(),
            reverted: None,
        })
    }
}

fn persist(
    directory: &Path,
    layout: &Layout,
    on_disk: &mut bool,
    candidate: &Layout,
) -> Result<(), StoreError> {
    if *on_disk {
        write_json(&directory.join("state.previous.json"), layout)?;
    }
    write_json(&directory.join("state.json"), candidate)?;
    *on_disk = true;
    tracing::debug!(
        revision = candidate.revision,
        "quick panel layout committed"
    );
    Ok(())
}

fn read(path: &Path) -> Result<Option<serde_json::Value>, StoreError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn valid_layout(value: serde_json::Value) -> Option<Layout> {
    let mut layout: Layout = serde_json::from_value(value).ok()?;
    layout.migrate().ok()?;
    layout.validate().ok()?;
    Some(layout)
}

pub(super) fn write_json(path: &Path, value: &impl Serialize) -> Result<(), StoreError> {
    write_bytes(path, &serde_json::to_vec_pretty(value)?)?;
    Ok(())
}

pub(super) fn write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    std::fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(
        ".quick-panel-{}-{}.tmp",
        std::process::id(),
        timestamp()
    ));
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temporary)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| blink_infra::utils::fs::commit_file(&temporary, path, true));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

fn timestamp() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

#[cfg(test)]
mod tests {
    use super::*;
    use blink_domain::quick_panel::{DisplayMode, sync::PortableLayout};

    const DEVICE: &str = "0123456789abcdef0123456789abcdef";

    fn file(name: &str) -> Target {
        Target::File {
            path: format!("C:/tools/{name}.txt"),
        }
    }

    fn add(store: &Store, revision: u64, name: &str, place: Place) -> Layout {
        store
            .edit(
                revision,
                Edit::Add {
                    selection: 0,
                    title: name.into(),
                    place,
                    duplicate: true,
                },
                Some(file(name)),
            )
            .unwrap()
            .layout
    }

    fn failure(result: Result<Commit, StoreError>) -> String {
        result.err().expect("expected a failure").to_string()
    }

    #[test]
    fn corrupt_primary_blocks_edits_and_can_restore_backup() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let store = Store::new(root.into());
        store.edit(0, Edit::Lock { locked: true }, None).unwrap();
        store.edit(1, Edit::Lock { locked: false }, None).unwrap();
        std::fs::write(root.join("state.json"), b"truncated").unwrap();
        let reopened = Store::new(root.into());
        assert!(matches!(
            reopened.snapshot().recovery,
            Some(Recovery::Backup)
        ));
        assert!(
            reopened
                .edit(1, Edit::Lock { locked: false }, None)
                .is_err()
        );
        assert!(reopened.recover().unwrap().layout.unwrap().locked);
        assert!(std::fs::read_dir(root).unwrap().flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("state.damaged-")
                && std::fs::read(entry.path()).unwrap() == b"truncated"
        }));
    }

    #[test]
    fn future_primary_is_preserved_even_with_a_valid_backup() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        write_json(&root.join("state.previous.json"), &Layout::default()).unwrap();
        let future = serde_json::to_vec(&serde_json::json!({"schema_version": SCHEMA_VERSION + 1})).unwrap();
        std::fs::write(root.join("state.json"), &future).unwrap();
        let store = Store::new(root.into());
        assert!(matches!(
            store.snapshot().recovery,
            Some(Recovery::NewerVersion)
        ));
        assert!(store.recover().is_err());
        assert_eq!(std::fs::read(root.join("state.json")).unwrap(), future);
    }

    #[test]
    fn previous_layout_schema_keeps_targets_and_drops_its_undo_record() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::new(directory.path().into());
        let target = Target::from_url("https://example.test").unwrap();
        store.edit(0, Edit::Add {
            selection: 0,
            title: "Website".into(),
            place: Place::Dock { index: 0 },
            duplicate: false,
        }, Some(target.clone())).unwrap();
        store.edit(1, Edit::Add {
            selection: 0,
            title: "Kept".into(),
            place: Place::Grid { workspace: 1, group: None, x: 0, y: 0 },
            duplicate: false,
        }, Some(file("kept"))).unwrap();
        let removed = store.edit(2, Edit::Remove { id: 1 }, None).unwrap().layout;
        // Builds before 0.30.7 persisted the last removal beside the layout.
        let mut legacy = serde_json::to_value(&removed).unwrap();
        legacy["schema_version"] = serde_json::json!(2);
        legacy["removed"] = serde_json::json!({"card": {"id": 1}, "target": null});
        write_json(&directory.path().join("state.json"), &legacy).unwrap();
        let reopened = Store::new(directory.path().into());
        let snapshot = reopened.snapshot();
        assert_eq!(snapshot.undo, None);
        let layout = snapshot.layout.unwrap();
        assert_eq!(layout.schema_version, SCHEMA_VERSION);
        assert_eq!(layout.cards.len(), 1);
        assert!(matches!(
            reopened.undo(3),
            Err(StoreError::NothingToUndo)
        ));
        let kept = reopened.edit(3, Edit::Rename { id: 2, title: "Name".into() }, None).unwrap().layout;
        assert_eq!(kept.launch_target(2), Ok(&file("kept")));
    }

    #[test]
    fn undo_walks_back_through_edits_and_restores_bindings_with_sync_bookkeeping() {
        let store = Store::new(tempfile::tempdir().unwrap().path().into());
        let first = add(&store, 0, "one", Place::Grid { workspace: 1, group: None, x: 0, y: 0 });
        // A sync merge pins the stable identity and clears the history.
        let portable = PortableLayout::project(&first, DEVICE).unwrap();
        store.replace_layout(first.revision, |local| {
            portable.into_local(local, DEVICE, None)
        }).unwrap();
        let synced = store.writable_layout().unwrap();
        assert_eq!(store.snapshot().undo, None);
        let bookkeeping = serde_json::to_value(&synced.sync).unwrap();

        let anchor = Place::Grid { workspace: 1, group: None, x: 1, y: 0 };
        let rows = store.plan_drop(synced.revision, Rect { x: 0, y: 0, w: 6, h: 4 }, anchor, vec![
            DropItem { source: "two".into(), resolution: Some((file("two"), "two".into())) },
            DropItem { source: "three".into(), resolution: Some((file("three"), "three".into())) },
        ]).unwrap();
        let dropped = store.commit_drop(
            synced.revision,
            anchor,
            rows.iter().filter_map(|row| row.placement.clone()).collect(),
            false,
        ).unwrap();
        assert_eq!(
            (dropped.undo, dropped.reverted),
            (Some(UndoInfo { kind: UndoKind::Drop, count: 2 }), None)
        );
        let dropped = dropped.layout;
        assert_eq!(dropped.cards.len(), 3);

        let removed = store.edit(dropped.revision, Edit::Remove { id: 1 }, None)
            .unwrap()
            .layout;
        assert_eq!(removed.launch_target(1), Err(LayoutError::InvalidTarget));
        let renamed = store.edit(removed.revision, Edit::Rename { id: 2, title: "TWO".into() }, None)
            .unwrap()
            .layout;
        assert_eq!(failure(store.undo(removed.revision)), "layout_conflict");

        let commit = store.undo(renamed.revision).unwrap();
        assert_eq!(commit.reverted, Some(UndoInfo { kind: UndoKind::Rename, count: 1 }));
        assert_eq!(commit.undo, Some(UndoInfo { kind: UndoKind::Remove, count: 1 }));
        assert_eq!(commit.layout.cards.iter().find(|card| card.id == 2).unwrap().title, "two");

        // The archived binding and the shared-target state come back together.
        let commit = store.undo(commit.layout.revision).unwrap();
        assert_eq!(commit.reverted, Some(UndoInfo { kind: UndoKind::Remove, count: 1 }));
        assert_eq!(commit.focus, Some(1));
        assert_eq!(commit.layout.launch_target(1).unwrap(), &file("one"));
        assert_eq!(commit.layout.cards, dropped.cards);
        assert_eq!(commit.layout.bindings, dropped.bindings);
        assert_eq!(serde_json::to_value(&commit.layout.sync).unwrap(), bookkeeping);

        let commit = store.undo(commit.layout.revision).unwrap();
        assert_eq!(commit.reverted, Some(UndoInfo { kind: UndoKind::Drop, count: 2 }));
        assert_eq!((commit.undo, commit.layout.cards.len()), (None, 1));
        assert!(matches!(
            store.undo(commit.layout.revision),
            Err(StoreError::NothingToUndo)
        ));
    }

    #[test]
    fn preview_collapse_and_expand_each_undo_in_one_step_with_the_same_bindings() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().into());
        let rect = Rect { x: 2, y: 1, w: 4, h: 3 };
        store.edit(0, Edit::CreateGroup {
            workspace: 1, title: "Work".into(), rect: Some(rect),
        }, None).unwrap();
        let cell = |x, y| Place::Grid { workspace: 1, group: Some(1), x, y };
        // Add out of order, leaving empty cells between members.
        add(&store, 1, "last", cell(3, 2));
        let before = add(&store, 2, "first", cell(0, 0));
        let preview = store.edit(before.revision, Edit::SetGroupMode {
            id: 1, mode: DisplayMode::Large, rect: Rect { w: 2, h: 2, ..rect },
        }, None).unwrap().layout;
        assert_eq!(preview.cards[0].place, cell(1, 0));
        assert_eq!(preview.cards[1].place, cell(0, 0));
        assert_eq!(preview.bindings, before.bindings);
        let collapsed = store.edit(preview.revision, Edit::SetGroupMode {
            id: 1, mode: DisplayMode::Compact, rect: Rect { w: 1, h: 1, ..rect },
        }, None).unwrap().layout;
        assert_eq!(collapsed.groups[0].last_expanded, preview.groups[0].last_expanded);
        assert_eq!(collapsed.cards, preview.cards);
        let expanded = store.edit(collapsed.revision, Edit::ExpandGroup {
            id: 1, rect: Some(rect),
        }, None).unwrap().layout;
        assert_eq!(expanded.groups, before.groups);
        assert_eq!(expanded.cards, before.cards);
        assert_eq!(expanded.bindings, before.bindings);
        let mut revision = expanded.revision;
        for expected in [collapsed, preview, before] {
            let restored = store.undo(revision).unwrap().layout;
            assert_eq!(restored.groups, expected.groups);
            assert_eq!(restored.cards, expected.cards);
            assert_eq!(restored.bindings, expected.bindings);
            revision = restored.revision;
        }
    }

    #[test]
    fn dissolving_a_group_is_a_single_undo_step() {
        let store = Store::new(tempfile::tempdir().unwrap().path().into());
        store.edit(0, Edit::CreateGroup {
            workspace: 1,
            title: "Work".into(),
            rect: Some(Rect { x: 4, y: 0, w: 2, h: 2 }),
        }, None).unwrap();
        let placed = store.edit(1, Edit::Add {
            selection: 0,
            title: "Inside".into(),
            place: Place::Grid { workspace: 1, group: Some(1), x: 0, y: 0 },
            duplicate: false,
        }, Some(file("inside"))).unwrap().layout;
        let dissolved = store.edit(2, Edit::Dissolve { id: 1 }, None).unwrap().layout;
        assert!(dissolved.groups.is_empty());
        let commit = store.undo(dissolved.revision).unwrap();
        assert_eq!(commit.reverted, Some(UndoInfo { kind: UndoKind::Dissolve, count: 1 }));
        assert_eq!(commit.undo, Some(UndoInfo { kind: UndoKind::Add, count: 1 }));
        assert_eq!((commit.layout.groups, commit.layout.cards), (placed.groups, placed.cards));
    }

    #[test]
    fn binding_edits_and_merges_break_the_history_while_locking_does_not() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::new(directory.path().into());
        let added = add(&store, 0, "one", Place::Grid { workspace: 1, group: None, x: 0, y: 0 });
        let recorded = Some(UndoInfo { kind: UndoKind::Add, count: 1 });
        let locked = store.edit(added.revision, Edit::Lock { locked: true }, None).unwrap();
        assert_eq!((locked.undo, locked.layout.locked), (recorded, true));
        assert_eq!(failure(store.undo(locked.layout.revision)), "layout_locked");
        let unlocked = store.edit(locked.layout.revision, Edit::Lock { locked: false }, None).unwrap();
        assert_eq!(unlocked.undo, recorded);

        let rebound = store.edit(unlocked.layout.revision, Edit::Rebind { id: 1, selection: 0 }, Some(file("other")))
            .unwrap();
        assert_eq!(rebound.undo, None);
        assert!(matches!(
            store.undo(rebound.layout.revision),
            Err(StoreError::NothingToUndo)
        ));

        let added = add(&store, rebound.layout.revision, "two", Place::Grid { workspace: 1, group: None, x: 1, y: 0 });
        let merged = store
            .replace_layout(added.revision, |layout| Ok(layout.clone()))
            .unwrap();
        assert_eq!(store.snapshot().undo, None);
        assert_eq!(merged.cards.len(), 2);
        let state = std::fs::read_to_string(directory.path().join("state.json")).unwrap();
        assert!(!state.contains("removed") && !state.contains("undo"));
    }

    #[test]
    fn a_batch_of_bindings_goes_back_in_one_step() {
        let store = Store::new(tempfile::tempdir().unwrap().path().into());
        let one = add(&store, 0, "one", Place::Grid { workspace: 1, group: None, x: 0, y: 0 });
        let two = add(&store, one.revision, "two", Place::Grid { workspace: 1, group: None, x: 1, y: 0 });
        let recorded = Some(UndoInfo { kind: UndoKind::Add, count: 1 });
        let batch = UndoInfo { kind: UndoKind::Rebind, count: 2 };

        let bound = store
            .rebind_batch(two.revision, vec![(2, file("moved")), (1, file("other"))])
            .unwrap();
        assert_eq!((bound.undo, bound.focus, bound.reverted), (Some(batch), Some(2), None));
        assert_eq!(bound.layout.cards, two.cards);
        assert_eq!(bound.layout.revision, two.revision + 1);
        assert_eq!(bound.layout.launch_target(1), Ok(&file("other")));
        assert_eq!(bound.layout.launch_target(2), Ok(&file("moved")));
        // Nothing is bound by a batch that cannot be committed.
        assert_eq!(
            failure(store.rebind_batch(two.revision, vec![(1, file("stale"))])),
            "layout_conflict"
        );
        assert_eq!(
            failure(store.rebind_batch(
                bound.layout.revision,
                vec![(1, file("a")), (1, file("b"))]
            )),
            "invalid_layout"
        );
        assert_eq!(
            failure(store.rebind_batch(bound.layout.revision, vec![(9, file("missing"))])),
            "invalid_layout"
        );
        assert_eq!(store.snapshot().undo, Some(batch));
        assert_eq!(store.writable_layout().unwrap().launch_target(1), Ok(&file("other")));

        // One step takes the whole batch back, and the edits before it follow.
        let undone = store.undo(bound.layout.revision).unwrap();
        assert_eq!((undone.reverted, undone.focus), (Some(batch), Some(1)));
        assert_eq!(undone.undo, recorded);
        assert_eq!(undone.layout.bindings, two.bindings);
        assert_eq!(undone.layout.launch_target(1), Ok(&file("one")));
        let back = store.undo(undone.layout.revision).unwrap();
        assert_eq!(back.reverted, recorded);

        // A binding changed by hand afterwards leaves nothing to replay over it.
        let bound = store
            .rebind_batch(back.layout.revision, vec![(1, file("again"))])
            .unwrap();
        let rebound = store
            .edit(bound.layout.revision, Edit::Rebind { id: 1, selection: 0 }, Some(file("hand")))
            .unwrap();
        assert_eq!(rebound.undo, None);
        assert!(matches!(
            store.undo(rebound.layout.revision),
            Err(StoreError::NothingToUndo)
        ));
    }

    #[test]
    fn a_layout_saved_before_folders_existed_opens_as_it_was() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::new(directory.path().into());
        store.edit(0, Edit::CreateGroup {
            workspace: 1,
            title: "Work".into(),
            rect: Some(Rect { x: 0, y: 0, w: 2, h: 2 }),
        }, None).unwrap();
        let placed = store.edit(1, Edit::Add {
            selection: 0,
            title: "Inside".into(),
            place: Place::Grid { workspace: 1, group: Some(1), x: 0, y: 0 },
            duplicate: false,
        }, Some(file("inside"))).unwrap().layout;
        // What 0.30.7 wrote down: no group had a display mode.
        let mut legacy = serde_json::to_value(&placed).unwrap();
        legacy["schema_version"] = serde_json::json!(3);
        for group in legacy["groups"].as_array_mut().unwrap() {
            group.as_object_mut().unwrap().remove("display_mode");
        }
        write_json(&directory.path().join("state.json"), &legacy).unwrap();
        let reopened = Store::new(directory.path().into());
        let snapshot = reopened.snapshot();
        assert!(snapshot.recovery.is_none());
        let layout = snapshot.layout.unwrap();
        assert_eq!(layout.schema_version, SCHEMA_VERSION);
        assert_eq!(layout.groups[0].display_mode, DisplayMode::Expanded);
        assert_eq!((layout.cards, layout.bindings), (placed.cards, placed.bindings));
        // A folder is a shape an older build cannot read, so it moves the schema on.
        let folded = reopened.edit(layout.revision, Edit::SetGroupMode {
            id: 1,
            mode: DisplayMode::Compact,
            rect: Rect { x: 0, y: 0, w: 1, h: 1 },
        }, None).unwrap().layout;
        assert_eq!(folded.schema_version, SCHEMA_VERSION);
        let saved = std::fs::read_to_string(directory.path().join("state.json")).unwrap();
        assert!(saved.contains("\"display_mode\": \"compact\""));
    }

    #[test]
    fn an_old_whole_rect_layout_migrates_without_moving_any_card() {
        // What a build before whole-cell groups wrote: a 4x3 group whose members
        // sit in the rows below its heading, and a card outside it.
        let directory = tempfile::tempdir().unwrap();
        let store = Store::new(directory.path().into());
        let target = file("inside");
        store.edit(0, Edit::CreateGroup {
            workspace: 1,
            title: "Work".into(),
            rect: Some(Rect { x: 2, y: 1, w: 4, h: 3 }),
        }, None).unwrap();
        for (x, y) in [(0, 0), (1, 0), (0, 1)] {
            let revision = store.snapshot().layout.as_ref().unwrap().revision;
            store.edit(revision, Edit::Add {
                selection: 0,
                title: "Inside".into(),
                place: Place::Grid { workspace: 1, group: Some(1), x, y },
                duplicate: true,
            }, Some(target.clone())).unwrap();
        }
        let revision = store.snapshot().layout.as_ref().unwrap().revision;
        store.edit(revision, Edit::Add {
            selection: 0,
            title: "Outside".into(),
            place: Place::Grid { workspace: 1, group: None, x: 0, y: 0 },
            duplicate: true,
        }, Some(file("outside"))).unwrap();
        let before = store.snapshot().layout.clone().unwrap();
        // Save it the way the older build did: v5, with the heading's row.
        let mut legacy = serde_json::to_value(&before).unwrap();
        legacy["schema_version"] = serde_json::json!(5);
        write_json(&directory.path().join("state.json"), &legacy).unwrap();
        let backup = directory.path().join("state.previous.json");
        write_json(&backup, &legacy).unwrap();

        let reopened = Store::new(directory.path().into());
        let layout = reopened.snapshot().layout.clone().unwrap();
        assert_eq!(layout.schema_version, SCHEMA_VERSION);
        // The members keep their relative cells; nothing is moved or reflowed.
        assert_eq!(layout.cards[0].place, Place::Grid { workspace: 1, group: Some(1), x: 0, y: 0 });
        assert_eq!(layout.cards[1].place, Place::Grid { workspace: 1, group: Some(1), x: 1, y: 0 });
        assert_eq!(layout.cards[2].place, Place::Grid { workspace: 1, group: Some(1), x: 0, y: 1 });
        assert_eq!(layout.cards[3].place, Place::Grid { workspace: 1, group: None, x: 0, y: 0 });
        assert_eq!(layout.groups[0].rect, Rect { x: 2, y: 1, w: 4, h: 3 });
        // The rows the heading used to take are free again: the third row of
        // the group holds a card now.
        let third = reopened.edit(layout.revision, Edit::Add {
            selection: 0,
            title: "Fits".into(),
            place: Place::Grid { workspace: 1, group: Some(1), x: 0, y: 2 },
            duplicate: true,
        }, Some(target)).unwrap().layout;
        assert_eq!(third.cards.last().unwrap().place, Place::Grid { workspace: 1, group: Some(1), x: 0, y: 2 });
        third.validate().unwrap();
        // What is on disk is the current version, and so is the backup copy.
        let saved = std::fs::read_to_string(directory.path().join("state.json")).unwrap();
        assert!(saved.contains("\"schema_version\": 6"));
    }

    #[test]
    fn launch_counts_and_sort_orders_never_change_the_layout() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::new(directory.path().into());
        store.edit(0, Edit::CreateGroup {
            workspace: 1,
            title: "Work".into(),
            rect: Some(Rect { x: 4, y: 0, w: 2, h: 2 }),
        }, None).unwrap();
        let placed = add(&store, 1, "one", Place::Grid { workspace: 1, group: None, x: 0, y: 0 });
        store.record_launch(2);
        store.record_launch(2);
        let usage = store.set_sort_mode(1, SortMode::Frequent).unwrap();
        assert_eq!(usage.cards[&2].hit_count, 2);
        assert_eq!(usage.folders[&1], SortMode::Frequent);
        let snapshot = store.snapshot();
        assert_eq!(snapshot.layout.unwrap().revision, placed.revision);
        assert_eq!(serde_json::to_value(&snapshot.usage).unwrap(), serde_json::to_value(&usage).unwrap());

        // Both outlive a restart, in a file of their own.
        let reopened = Store::new(directory.path().into());
        let snapshot = reopened.snapshot();
        assert_eq!(snapshot.usage, usage);
        let names: Vec<_> = std::fs::read_dir(directory.path()).unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.contains(&"usage.json".to_owned()), "{names:?}");
        let state = std::fs::read_to_string(directory.path().join("state.json")).unwrap();
        assert!(!state.contains("hit_count") && !state.contains("sort_mode"));
    }

    #[test]
    fn active_workspace_persists_locally_and_pins_into_active_workspace() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::new(directory.path().into());
        let created = store
            .edit(0, Edit::CreateWorkspace { title: "Work".into() }, None)
            .unwrap();
        let ws2 = created.focus.unwrap();
        let rev_before = created.layout.revision;

        store.set_active_workspace(ws2).unwrap();
        let snap = store.snapshot();
        assert_eq!(snap.usage.active_workspace, Some(ws2));
        assert_eq!(snap.layout.as_ref().unwrap().revision, rev_before);

        // Pinning lands in the active workspace and deduplicates within it only.
        let outcome = store
            .pin_default(Rect { x: 0, y: 0, w: 6, h: 4 }, "Doc".into(), file("doc"))
            .unwrap();
        match outcome {
            PinOutcome::Added { place: Place::Grid { workspace, .. }, .. } => assert_eq!(workspace, ws2),
            _ => panic!("expected added in active workspace"),
        }
        // Switching back to workspace 1 allows pinning the same target there.
        store.set_active_workspace(1).unwrap();
        let outcome2 = store
            .pin_default(Rect { x: 0, y: 0, w: 6, h: 4 }, "Doc".into(), file("doc"))
            .unwrap();
        assert!(matches!(outcome2, PinOutcome::Added { place: Place::Grid { workspace: 1, .. }, .. }));
    }

    #[test]
    fn the_density_stays_on_the_device_and_leaves_the_layout_alone() {
        // It is read with no layout at all.
        assert_eq!(Store::new(tempfile::tempdir().unwrap().path().into()).density(), Density::Small);
        let directory = tempfile::tempdir().unwrap();
        let store = Store::new(directory.path().into());
        let placed = add(&store, 0, "one", Place::Grid { workspace: 1, group: None, x: 0, y: 0 });
        store.set_density(Density::Medium).unwrap();
        let snapshot = store.snapshot();
        assert_eq!(snapshot.usage.density, Density::Medium);
        assert_eq!(snapshot.layout.unwrap().revision, placed.revision);

        let reopened = Store::new(directory.path().into());
        assert_eq!(reopened.density(), Density::Medium);
        assert_eq!(reopened.snapshot().usage.density, Density::Medium);
        let state = std::fs::read_to_string(directory.path().join("state.json")).unwrap();
        assert!(!state.contains("density"), "the layout does not carry the density");
    }
}
