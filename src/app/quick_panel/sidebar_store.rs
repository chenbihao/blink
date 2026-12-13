use super::store::{StoreError, write_bytes, write_json};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};
use thiserror::Error;

const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Tab {
    #[default]
    Images,
    Notes,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
pub(super) struct ImagePlacement {
    pub x: i32,
    pub y: i32,
    pub width_dip: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct StagedImage {
    pub id: u64,
    pub version: u64,
    pub saved_at: i64,
    pub width: u32,
    pub height: u32,
    pub placement: ImagePlacement,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Sidebar {
    schema_version: u32,
    pub revision: u64,
    next_image_id: u64,
    pub tab: Tab,
    pub images: Vec<StagedImage>,
    /// 固定到侧栏的便签 id。0.31.9 起便签栏按 SQLite 列出全部便签，这个列表不再
    /// 使用；只为降级到旧版后侧栏文件仍读得出来而写回一个空数组（读取时忽略）。
    #[serde(default, serialize_with = "empty_notes")]
    notes: Vec<String>,
}

/// 写出一个空的便签固定列表：字段留给旧版，内容不再有意义。
fn empty_notes<S: serde::Serializer>(_: &Vec<String>, serializer: S) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeSeq;
    serializer.serialize_seq(Some(0))?.end()
}

impl Default for Sidebar {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            revision: 0,
            next_image_id: 1,
            tab: Tab::Images,
            images: Vec::new(),
            notes: Vec::new(),
        }
    }
}

#[derive(Debug, Error)]
pub(super) enum SidebarError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("storage_error")]
    Io(#[from] io::Error),
    #[error("recovery_required")]
    RecoveryRequired,
    #[error("sidebar_conflict")]
    Conflict,
    #[error("sidebar_missing")]
    Missing,
}

enum Loaded {
    Writable { sidebar: Sidebar, on_disk: bool },
    Blocked { backup: Option<Sidebar> },
}

pub(super) struct SidebarStore {
    root: PathBuf,
    loaded: Mutex<Option<Loaded>>,
}

impl SidebarStore {
    pub(super) fn new(root: PathBuf) -> Self {
        Self {
            root,
            loaded: Mutex::new(None),
        }
    }

    fn load(&self) -> Loaded {
        let primary = read(&self.root.join("sidebar.json"));
        if let Ok(Some(value)) = &primary {
            if let Some(sidebar) = validated(value.clone()) {
                return Loaded::Writable {
                    sidebar,
                    on_disk: true,
                };
            }
            if value
                .get("schema_version")
                .and_then(serde_json::Value::as_u64)
                .is_some_and(|version| version > u64::from(SCHEMA_VERSION))
            {
                return Loaded::Blocked { backup: None };
            }
        }
        match read(&self.root.join("sidebar.previous.json")) {
            Ok(None) if matches!(primary, Ok(None)) => Loaded::Writable {
                sidebar: Sidebar::default(),
                on_disk: false,
            },
            Ok(Some(backup)) => Loaded::Blocked {
                backup: validated(backup),
            },
            _ => Loaded::Blocked { backup: None },
        }
    }

    pub(super) fn snapshot(&self) -> (Option<Sidebar>, bool) {
        let mut cell = self.loaded.lock().unwrap();
        match cell.get_or_insert_with(|| self.load()) {
            Loaded::Writable { sidebar, .. } => (Some(sidebar.clone()), false),
            Loaded::Blocked { backup } => (backup.clone(), true),
        }
    }

    pub(super) fn recover(&self) -> Result<(), SidebarError> {
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Blocked {
            backup: Some(backup),
        } = cell.get_or_insert_with(|| self.load())
        else {
            return Err(SidebarError::RecoveryRequired);
        };
        let primary = self.root.join("sidebar.json");
        match std::fs::read(&primary) {
            Ok(bytes) => {
                let suffix = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
                write_bytes(
                    &self.root.join(format!("sidebar.damaged-{suffix}.json")),
                    &bytes,
                )?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        write_json(&primary, backup)?;
        *cell = Some(Loaded::Writable {
            sidebar: backup.clone(),
            on_disk: true,
        });
        Ok(())
    }

    pub(super) fn set_tab(&self, tab: Tab) -> Result<(), SidebarError> {
        self.mutate(None, |sidebar| {
            let changed = sidebar.tab != tab;
            sidebar.tab = tab;
            Ok(((), changed))
        })
    }

    pub(super) fn save_image(
        &self,
        expected: Option<(u64, u64)>,
        placement: ImagePlacement,
        dimensions: (u32, u32),
        original: &[u8],
        thumbnail: &[u8],
    ) -> Result<StagedImage, SidebarError> {
        self.mutate(None, |sidebar| {
            let id = if let Some((id, version)) = expected {
                let previous = sidebar
                    .images
                    .iter()
                    .find(|image| image.id == id)
                    .ok_or(SidebarError::Missing)?;
                if previous.version != version {
                    return Err(SidebarError::Conflict);
                }
                id
            } else {
                let id = sidebar.next_image_id;
                sidebar.next_image_id += 1;
                id
            };
            let image = StagedImage {
                id,
                version: sidebar.revision + 1,
                saved_at: chrono::Utc::now().timestamp_millis(),
                width: dimensions.0,
                height: dimensions.1,
                placement,
            };
            // Data and thumbnail must both be durable before publishing their generation.
            write_bytes(&self.image_path(&image, false), original)?;
            write_bytes(&self.image_path(&image, true), thumbnail)?;
            sidebar.images.retain(|item| item.id != id);
            sidebar.images.insert(0, image.clone());
            Ok((image, true))
        })
    }

    /// 编辑确认后的原位更新（0.31.8）：同一条目提升版本，卡片顺序与钉回位置都
    /// 不变。与重新暂存（[`Self::save_image`]）不同——那是“又放进来一次”，条目
    /// 回到最前，钉回位置取贴图当前的几何。条目已删或版本已变时不动任何数据。
    pub(super) fn replace_image(
        &self,
        id: u64,
        expected_version: u64,
        dimensions: (u32, u32),
        original: &[u8],
        thumbnail: &[u8],
    ) -> Result<StagedImage, SidebarError> {
        self.mutate(None, |sidebar| {
            let index = sidebar
                .images
                .iter()
                .position(|image| image.id == id)
                .ok_or(SidebarError::Missing)?;
            if sidebar.images[index].version != expected_version {
                return Err(SidebarError::Conflict);
            }
            let mut image = sidebar.images[index].clone();
            image.version = sidebar.revision + 1;
            image.saved_at = chrono::Utc::now().timestamp_millis();
            image.width = dimensions.0;
            image.height = dimensions.1;
            // Data and thumbnail must both be durable before publishing their generation.
            write_bytes(&self.image_path(&image, false), original)?;
            write_bytes(&self.image_path(&image, true), thumbnail)?;
            // 原位换掉：条目留在原来的位置，钉回位置沿用打开编辑器时的那一个。
            sidebar.images[index] = image.clone();
            Ok((image, true))
        })
    }

    pub(super) fn remove_image(&self, id: u64, version: u64) -> Result<(), SidebarError> {
        self.mutate(None, |sidebar| {
            let index = sidebar
                .images
                .iter()
                .position(|image| image.id == id)
                .ok_or(SidebarError::Missing)?;
            if sidebar.images[index].version != version {
                return Err(SidebarError::Conflict);
            }
            sidebar.images.remove(index);
            Ok(((), true))
        })
    }

    pub(super) fn image_bytes(
        &self,
        id: u64,
        version: u64,
        thumbnail: bool,
    ) -> Result<(StagedImage, Vec<u8>), SidebarError> {
        let mut cell = self.loaded.lock().unwrap();
        let sidebar = match cell.get_or_insert_with(|| self.load()) {
            Loaded::Writable { sidebar, .. } => sidebar,
            Loaded::Blocked {
                backup: Some(backup),
            } => backup,
            Loaded::Blocked { backup: None } => return Err(SidebarError::RecoveryRequired),
        };
        let image = sidebar
            .images
            .iter()
            .find(|image| image.id == id)
            .ok_or(SidebarError::Missing)?;
        if image.version != version {
            return Err(SidebarError::Conflict);
        }
        // Hold the metadata lock until the read owns its bytes so cleanup can't race it.
        Ok((
            image.clone(),
            std::fs::read(self.image_path(image, thumbnail))?,
        ))
    }

    fn mutate<T>(
        &self,
        expected_revision: Option<u64>,
        apply: impl FnOnce(&mut Sidebar) -> Result<(T, bool), SidebarError>,
    ) -> Result<T, SidebarError> {
        let mut cell = self.loaded.lock().unwrap();
        let Loaded::Writable { sidebar, on_disk } = cell.get_or_insert_with(|| self.load()) else {
            return Err(SidebarError::RecoveryRequired);
        };
        if expected_revision.is_some_and(|expected| sidebar.revision != expected) {
            return Err(SidebarError::Conflict);
        }
        let mut candidate = sidebar.clone();
        let (result, changed) = apply(&mut candidate)?;
        if changed {
            candidate.revision += 1;
            if *on_disk {
                write_json(&self.root.join("sidebar.previous.json"), sidebar)?;
            }
            write_json(&self.root.join("sidebar.json"), &candidate)?;
            self.cleanup_images(&candidate, sidebar);
            *sidebar = candidate;
            *on_disk = true;
            tracing::debug!(revision = sidebar.revision, "quick panel sidebar committed");
        }
        Ok(result)
    }

    fn image_path(&self, image: &StagedImage, thumbnail: bool) -> PathBuf {
        self.root.join("images").join(image_name(image, thumbnail))
    }

    fn cleanup_images(&self, current: &Sidebar, previous: &Sidebar) {
        let keep: HashSet<_> = current
            .images
            .iter()
            .chain(&previous.images)
            .flat_map(|image| [image_name(image, false), image_name(image, true)])
            .collect();
        let Ok(files) = std::fs::read_dir(self.root.join("images")) else {
            return;
        };
        for file in files.flatten() {
            let name = file.file_name();
            let Some(name) = name.to_str() else { continue };
            let managed = name
                .strip_suffix(".png")
                .map(|stem| stem.trim_end_matches("-thumb"))
                .and_then(|stem| stem.split_once('-'))
                .is_some_and(|(id, version)| {
                    id.parse::<u64>().is_ok() && version.parse::<u64>().is_ok()
                });
            if managed
                && !keep.contains(name)
                && let Err(error) = std::fs::remove_file(file.path())
            {
                tracing::warn!(kind = ?error.kind(), "quick panel image cleanup failed");
            }
        }
    }
}

fn image_name(image: &StagedImage, thumbnail: bool) -> String {
    let suffix = if thumbnail { "-thumb" } else { "" };
    format!("{}-{}{suffix}.png", image.id, image.version)
}

fn read(path: &Path) -> Result<Option<serde_json::Value>, StoreError> {
    match std::fs::read(path) {
        Ok(data) => Ok(Some(serde_json::from_slice(&data)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn validated(value: serde_json::Value) -> Option<Sidebar> {
    let sidebar: Sidebar = serde_json::from_value(value).ok()?;
    let mut ids = HashSet::new();
    (sidebar.schema_version == SCHEMA_VERSION
        && sidebar.next_image_id > 0
        && sidebar.images.iter().all(|image| {
            image.id > 0
                && image.id < sidebar.next_image_id
                && ids.insert(image.id)
                && image.version > 0
                && image.version <= sidebar.revision
                && image.width > 0
                && image.height > 0
                && image.placement.width_dip.is_finite()
                && image.placement.width_dip > 0.0
        }))
    .then_some(sidebar)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACEMENT: ImagePlacement = ImagePlacement {
        x: -100,
        y: 50,
        width_dip: 260.0,
    };

    #[test]
    fn restaging_keeps_id_and_previous_bytes_until_backup_advances() {
        let dir = tempfile::tempdir().unwrap();
        let store = SidebarStore::new(dir.path().into());
        let first = store
            .save_image(None, PLACEMENT, (260, 600), b"original", b"thumb")
            .unwrap();
        let second = store
            .save_image(
                Some((first.id, first.version)),
                PLACEMENT,
                (260, 600),
                b"edited",
                b"thumb",
            )
            .unwrap();
        assert_eq!(first.id, second.id);
        assert!(store.image_path(&first, false).exists());
        assert!(matches!(
            store.remove_image(first.id, first.version),
            Err(SidebarError::Conflict)
        ));
        assert_eq!(
            store
                .image_bytes(second.id, second.version, false)
                .unwrap()
                .1,
            b"edited"
        );
        store.remove_image(second.id, second.version).unwrap();
        assert!(!store.image_path(&first, false).exists());
        assert!(store.image_path(&second, false).exists());
        assert!(
            SidebarStore::new(dir.path().into())
                .snapshot()
                .0
                .unwrap()
                .images
                .is_empty()
        );
    }

    #[test]
    fn failed_publish_keeps_current_image_and_corrupt_primary_can_recover() {
        let dir = tempfile::tempdir().unwrap();
        let store = SidebarStore::new(dir.path().into());
        let first = store
            .save_image(None, PLACEMENT, (260, 600), b"original", b"thumb")
            .unwrap();
        let primary = dir.path().join("sidebar.json");
        std::fs::remove_file(&primary).unwrap();
        std::fs::create_dir(&primary).unwrap();
        assert!(
            store
                .save_image(
                    Some((first.id, first.version)),
                    PLACEMENT,
                    (260, 600),
                    b"edited",
                    b"thumb"
                )
                .is_err()
        );
        assert_eq!(
            store.image_bytes(first.id, first.version, false).unwrap().1,
            b"original"
        );
        std::fs::remove_dir(&primary).unwrap();
        std::fs::write(primary, b"broken").unwrap();
        let reopened = SidebarStore::new(dir.path().into());
        assert!(reopened.snapshot().1);
        assert!(reopened.set_tab(Tab::Notes).is_err());
        reopened.recover().unwrap();
        reopened.set_tab(Tab::Notes).unwrap();
        assert_eq!(
            reopened
                .image_bytes(first.id, first.version, false)
                .unwrap()
                .1,
            b"original"
        );
    }

    #[test]
    fn editing_keeps_the_card_where_it_is_and_its_way_back() {
        let dir = tempfile::tempdir().unwrap();
        let store = SidebarStore::new(dir.path().into());
        let first = store
            .save_image(None, PLACEMENT, (260, 600), b"first", b"thumb")
            .unwrap();
        let way_back = ImagePlacement {
            x: -100,
            y: 77,
            width_dip: 300.0,
        };
        let second = store
            .save_image(None, way_back, (80, 60), b"second", b"thumb")
            .unwrap();
        let edited = store
            .replace_image(second.id, second.version, (120, 90), b"edited", b"new-thumb")
            .unwrap();
        // 同一条目、新版本；顺序、钉回位置都不动，尺寸随编辑结果走。
        assert_eq!(edited.id, second.id);
        assert!(edited.version > second.version);
        assert_eq!(edited.placement, way_back);
        assert_eq!((edited.width, edited.height), (120, 90));
        let images = store.snapshot().0.unwrap().images;
        assert_eq!(
            images.iter().map(|image| (image.id, image.version)).collect::<Vec<_>>(),
            [(second.id, edited.version), (first.id, first.version)],
            "被编辑的卡片不挪到最前"
        );
        assert_eq!(store.image_bytes(second.id, edited.version, false).unwrap().1, b"edited");
        assert_eq!(store.image_bytes(second.id, edited.version, true).unwrap().1, b"new-thumb");
        // 旧版本不再可读；条目已删或版本已变时不动任何数据。
        assert!(matches!(
            store.image_bytes(second.id, second.version, false),
            Err(SidebarError::Conflict)
        ));
        assert!(matches!(
            store.replace_image(second.id, second.version, (1, 1), b"late", b"t"),
            Err(SidebarError::Conflict)
        ));
        assert!(matches!(
            store.replace_image(99, 1, (1, 1), b"gone", b"t"),
            Err(SidebarError::Missing)
        ));
        assert_eq!(
            store.image_bytes(second.id, edited.version, false).unwrap().1,
            b"edited"
        );
        // 新旧两版的文件都还在，直到下一次提交把备份推进。
        assert!(store.image_path(&second, false).exists());
        assert!(store.image_path(&edited, false).exists());
    }

    #[test]
    fn a_failed_replace_publishes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = SidebarStore::new(dir.path().into());
        let first = store
            .save_image(None, PLACEMENT, (260, 600), b"original", b"thumb")
            .unwrap();
        let primary = dir.path().join("sidebar.json");
        std::fs::remove_file(&primary).unwrap();
        std::fs::create_dir(&primary).unwrap();
        assert!(store.replace_image(first.id, first.version, (1, 1), b"edited", b"t").is_err());
        std::fs::remove_dir(&primary).unwrap();
        assert_eq!(
            store.image_bytes(first.id, first.version, false).unwrap().1,
            b"original",
            "写盘失败后条目仍是原来那一版"
        );
    }

    #[test]
    fn a_sidebar_from_before_notes_were_retired_keeps_its_images_and_tab() {
        let dir = tempfile::tempdir().unwrap();
        // 0.31.8 写出的侧栏：固定了几条便签（其中一条已不存在），停在便签页。
        let legacy = serde_json::json!({
            "schema_version": 1, "revision": 4, "next_image_id": 2, "tab": "notes",
            "images": [{"id": 1, "version": 3, "saved_at": 1764573600000i64, "width": 260, "height": 600,
                        "placement": {"x": -100, "y": 50, "width_dip": 260.0}}],
            "notes": ["sticky_a", "sticky_gone"],
        });
        std::fs::write(
            dir.path().join("sidebar.json"),
            serde_json::to_vec(&legacy).unwrap(),
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("images")).unwrap();
        std::fs::write(dir.path().join("images").join("1-3.png"), b"original").unwrap();
        let store = SidebarStore::new(dir.path().into());
        let sidebar = store.snapshot().0.unwrap();
        assert_eq!(sidebar.tab, Tab::Notes);
        assert_eq!(sidebar.images.len(), 1);
        assert_eq!(
            store.image_bytes(1, 3, false).unwrap().1,
            b"original",
            "面板图片继续读取原数据"
        );

        // 一次写入之后：图片与布局不变；固定的便签 id 不再保存，字段留空给旧版。
        store.set_tab(Tab::Images).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("sidebar.json")).unwrap())
                .unwrap();
        assert_eq!(written["notes"], serde_json::json!([]));
        assert_eq!(written["tab"], "images");
        assert_eq!(written["images"].as_array().unwrap().len(), 1);
        assert_eq!(written["revision"], 5);
        assert_eq!(
            store.image_bytes(1, 3, false).unwrap().1,
            b"original",
            "写回没有动图片文件"
        );
    }
}
