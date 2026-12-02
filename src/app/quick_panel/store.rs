use blink_domain::quick_panel::{
    DropItem, DropPlacement, DropRow, Edit, Layout, LayoutError, Place, Rect, SCHEMA_VERSION,
    Target,
};
use serde::Serialize;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use thiserror::Error;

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
}

#[derive(Serialize)]
pub(crate) struct Commit {
    pub(super) layout: Layout,
    pub(super) focus: Option<u32>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum PinOutcome {
    Added { id: u32, place: Place },
    Existing { id: u32 },
    NeedsPlace,
}

enum Loaded {
    Writable { layout: Layout, on_disk: bool },
    Blocked(Recovery, Option<Layout>),
}

pub(super) struct Store {
    directory: PathBuf,
    loaded: Mutex<Option<Loaded>>,
}

impl Store {
    pub(super) fn new(directory: PathBuf) -> Self {
        Self {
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
            Loaded::Writable { layout, .. } => Ok(layout.clone()),
            _ => Err(StoreError::RecoveryRequired),
        }
    }

    pub(super) fn replace_layout(
        &self,
        revision: u64,
        replace: impl FnOnce(&Layout) -> Result<Layout, LayoutError>,
    ) -> Result<Layout, StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Writable { layout, on_disk } = cell.get_or_insert_with(|| self.load()) else {
            return Err(StoreError::RecoveryRequired);
        };
        if layout.revision != revision {
            return Err(LayoutError::Conflict.into());
        }
        let candidate = replace(layout)?;
        self.persist(layout, on_disk, &candidate)?;
        Ok(candidate)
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
                return Loaded::Writable {
                    layout,
                    on_disk: true,
                };
            }
        }
        match read(&self.directory.join("state.previous.json")) {
            Ok(Some(backup)) => match valid_layout(backup) {
                Some(layout) => Loaded::Blocked(Recovery::Backup, Some(layout)),
                None => Loaded::Blocked(Recovery::Unreadable, None),
            },
            Ok(None) if matches!(primary, Ok(None)) => Loaded::Writable {
                layout: Layout::default(),
                on_disk: false,
            },
            _ => Loaded::Blocked(Recovery::Unreadable, None),
        }
    }

    pub(super) fn snapshot(&self) -> Snapshot {
        let mut cell = self.loaded.lock().unwrap();
        match cell.get_or_insert_with(|| self.load()) {
            Loaded::Writable { layout, .. } => Snapshot {
                layout: Some(layout.clone()),
                recovery: None,
            },
            Loaded::Blocked(reason, layout) => Snapshot {
                layout: layout.clone(),
                recovery: Some(*reason),
            },
        }
    }

    pub(super) fn edit(
        &self,
        revision: u64,
        edit: Edit,
        target: Option<Target>,
    ) -> Result<Commit, StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Writable { layout, on_disk } = cell.get_or_insert_with(|| self.load()) else {
            return Err(StoreError::RecoveryRequired);
        };
        let (candidate, focus) = layout.edit(revision, edit, target)?;
        self.persist(layout, on_disk, &candidate)?;
        Ok(Commit {
            layout: candidate,
            focus,
        })
    }

    pub(super) fn pin_default(
        &self,
        viewport: Rect,
        title: String,
        target: Target,
    ) -> Result<PinOutcome, StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Writable { layout, on_disk } = cell.get_or_insert_with(|| self.load()) else {
            return Err(StoreError::RecoveryRequired);
        };
        if let Some(card) = layout
            .cards
            .iter()
            .find(|card| layout.bindings.get(&card.id) == Some(&target))
        {
            return Ok(PinOutcome::Existing { id: card.id });
        }
        if layout.locked {
            return Err(LayoutError::Locked.into());
        }
        let Some(place) = layout.first_visible_grid_place(viewport) else {
            return Ok(PinOutcome::NeedsPlace);
        };
        let (candidate, focus) = layout.edit(
            layout.revision,
            Edit::Add {
                selection: 0,
                title,
                place,
                duplicate: false,
            },
            Some(target),
        )?;
        let id = focus.ok_or(LayoutError::Invalid)?;
        self.persist(layout, on_disk, &candidate)?;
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
        let Loaded::Writable { layout, .. } = cell.get_or_insert_with(|| self.load()) else {
            return Err(StoreError::RecoveryRequired);
        };
        if layout.revision != revision {
            return Err(LayoutError::Conflict.into());
        }
        Ok(layout.plan_drop(viewport, anchor, items)?)
    }

    pub(super) fn commit_drop(
        &self,
        revision: u64,
        anchor: Place,
        placements: Vec<DropPlacement>,
    ) -> Result<Commit, StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Writable { layout, on_disk } = cell.get_or_insert_with(|| self.load()) else {
            return Err(StoreError::RecoveryRequired);
        };
        let (candidate, focus) = layout.commit_drop(revision, placements, anchor)?;
        self.persist(layout, on_disk, &candidate)?;
        Ok(Commit {
            layout: candidate,
            focus: Some(focus),
        })
    }

    fn persist(
        &self,
        layout: &mut Layout,
        on_disk: &mut bool,
        candidate: &Layout,
    ) -> Result<(), StoreError> {
        if *on_disk {
            write_json(&self.directory.join("state.previous.json"), layout)?;
        }
        write_json(&self.directory.join("state.json"), candidate)?;
        *layout = candidate.clone();
        *on_disk = true;
        tracing::debug!(
            revision = candidate.revision,
            "quick panel layout committed"
        );
        Ok(())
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
        *cell = Some(Loaded::Writable {
            layout: layout.clone(),
            on_disk: true,
        });
        Ok(Snapshot {
            layout: Some(layout),
            recovery: None,
        })
    }

    pub(super) fn target(&self, revision: u64, id: u32) -> Result<Target, StoreError> {
        let mut cell = self.loaded.lock().unwrap();
        let layout = match cell.get_or_insert_with(|| self.load()) {
            Loaded::Writable { layout, .. } => layout,
            _ => return Err(StoreError::RecoveryRequired),
        };
        if layout.revision != revision {
            return Err(LayoutError::Conflict.into());
        }
        Ok(layout.launch_target(id)?.clone())
    }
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
    if matches!(layout.schema_version, 1 | 2) {
        layout.schema_version = SCHEMA_VERSION;
    }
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
    fn previous_layout_schema_keeps_targets_and_undo() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::new(directory.path().into());
        let target = Target::from_url("https://example.test").unwrap();
        store.edit(0, Edit::Add {
            selection: 0,
            title: "Website".into(),
            place: Place::Dock { index: 0 },
            duplicate: false,
        }, Some(target.clone())).unwrap();
        let layout = store.edit(1, Edit::Remove { id: 1 }, None).unwrap().layout;
        let mut legacy = serde_json::to_value(layout).unwrap();
        legacy["schema_version"] = serde_json::json!(2);
        write_json(&directory.path().join("state.json"), &legacy).unwrap();
        let reopened = Store::new(directory.path().into());
        let restored = reopened.edit(2, Edit::Undo { place: None }, None).unwrap().layout;
        assert_eq!(restored.schema_version, SCHEMA_VERSION);
        assert_eq!(restored.launch_target(1), Ok(&target));
    }
}
