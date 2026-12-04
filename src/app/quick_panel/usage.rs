//! How often each shortcut opens, how each folder sorts its members, and the
//! other preferences that stay on this device.
//!
//! All of them stay here. Opening a shortcut never touches the layout, so it
//! produces no revision and nothing for a sync to preview.

use std::{collections::BTreeMap, io, path::PathBuf, sync::Mutex};

use serde::{Deserialize, Serialize};

use super::store::write_json;

const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SortMode {
    /// Members keep the order they were given by hand.
    #[default]
    Manual,
    /// The most opened members come first. Equal counts keep the manual order.
    Frequent,
}

/// How large the panel draws a cell, and with it its icons. Small is the size
/// the panel has always had.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Density {
    #[default]
    Small,
    Medium,
    Large,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Launches {
    pub hit_count: u32,
    /// Unix seconds.
    pub last_used_at: u64,
}

/// What the panel reads: the counts, the sort order of every folder, and the
/// last active workspace and density on this device.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Usage {
    pub cards: BTreeMap<u32, Launches>,
    pub folders: BTreeMap<u32, SortMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_workspace: Option<u32>,
    pub density: Density,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    format_version: u32,
    cards: BTreeMap<u32, Launches>,
    folders: BTreeMap<u32, SortMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_workspace: Option<u32>,
    /// Missing from files saved before the tiers existed, which drew small.
    density: Density,
}

impl Saved {
    /// Identities never come back, so nothing can read an entry again once
    /// the layout has handed out larger ones. That also covers restoring an
    /// older layout, the one case where later identities are handed out twice.
    fn forget(&mut self, next_id: u32) -> bool {
        let before = (self.cards.len(), self.folders.len());
        self.cards.retain(|id, _| *id < next_id);
        self.folders.retain(|id, _| *id < next_id);
        (self.cards.len(), self.folders.len()) != before
    }
}

pub(super) struct UsageStore {
    path: PathBuf,
    state: Mutex<Option<Saved>>,
}

impl UsageStore {
    pub(super) fn new(path: PathBuf) -> Self {
        Self {
            path,
            state: Mutex::new(None),
        }
    }

    pub(super) fn active_workspace(&self) -> Option<u32> {
        let mut state = self.state.lock().unwrap();
        self.loaded(&mut state).active_workspace
    }

    pub(super) fn set_active_workspace(&self, workspace: u32) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        let saved = self.loaded(&mut state);
        if saved.active_workspace == Some(workspace) {
            return Ok(());
        }
        saved.active_workspace = Some(workspace);
        saved.format_version = FORMAT_VERSION;
        write_json(&self.path, saved).map_err(|e| io::Error::other(e.to_string()))
    }

    pub(super) fn density(&self) -> Density {
        self.loaded(&mut self.state.lock().unwrap()).density
    }

    /// Choose how large the panel draws its cells.
    pub(super) fn set_density(&self, density: Density) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        let saved = self.loaded(&mut state);
        if saved.density == density {
            return Ok(());
        }
        saved.density = density;
        write_json(&self.path, saved).map_err(|e| io::Error::other(e.to_string()))
    }

    /// Counts and sort orders, without entries no layout can refer to again.
    /// `next_id` is [`u32::MAX`] when no layout is loaded.
    pub(super) fn view(&self, next_id: u32) -> Usage {
        let mut state = self.state.lock().unwrap();
        let forgotten = self.loaded(&mut state).forget(next_id);
        let usage = Usage {
            cards: self.loaded(&mut state).cards.clone(),
            folders: self.loaded(&mut state).folders.clone(),
            active_workspace: self.loaded(&mut state).active_workspace,
            density: self.loaded(&mut state).density,
        };
        // Keep the file from growing with entries nobody can read.
        if forgotten {
            self.save(&mut state);
        }
        usage
    }

    /// Count one opening of a shortcut.
    pub(super) fn record(&self, card: u32, next_id: u32) {
        let mut state = self.state.lock().unwrap();
        {
            let saved = self.loaded(&mut state);
            saved.forget(next_id);
            let launches = saved.cards.entry(card).or_default();
            launches.hit_count = launches.hit_count.saturating_add(1);
            launches.last_used_at = now();
        }
        self.save(&mut state);
    }

    pub(super) fn set_sort_mode(&self, folder: u32, mode: SortMode) {
        let mut state = self.state.lock().unwrap();
        self.loaded(&mut state).folders.insert(folder, mode);
        self.save(&mut state);
    }

    fn loaded<'a>(&self, state: &'a mut Option<Saved>) -> &'a mut Saved {
        if state.is_none() {
            *state = Some(self.read());
        }
        state.as_mut().expect("the usage file was just read")
    }

    /// Counts are a convenience. A file this build cannot read starts over
    /// rather than blocking the panel.
    fn read(&self) -> Saved {
        let saved = match std::fs::read(&self.path) {
            Ok(bytes) => match serde_json::from_slice::<Saved>(&bytes) {
                Ok(saved) if saved.format_version <= FORMAT_VERSION => saved,
                Ok(_) => {
                    tracing::warn!(path = %self.path.display(), "quick panel usage was saved by a newer build; counting starts over");
                    Saved::default()
                }
                Err(error) => {
                    tracing::warn!(path = %self.path.display(), %error, "quick panel usage is unreadable; counting starts over");
                    Saved::default()
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => Saved::default(),
            Err(error) => {
                tracing::warn!(path = %self.path.display(), %error, "quick panel usage could not be read; counting starts over");
                Saved::default()
            }
        };
        Saved {
            format_version: FORMAT_VERSION,
            ..saved
        }
    }

    fn save(&self, state: &mut Option<Saved>) {
        if let Err(error) = write_json(&self.path, self.loaded(state)) {
            // The count stays in memory, so this session still shows it.
            tracing::warn!(path = %self.path.display(), %error, "quick panel usage could not be saved");
        }
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_accumulate_and_survive_reopening() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("usage.json");
        let store = UsageStore::new(path.clone());
        assert_eq!(store.view(10), Usage::default());
        store.record(3, 10);
        store.record(3, 10);
        store.record(4, 10);
        let usage = store.view(10);
        assert_eq!(usage.cards[&3].hit_count, 2);
        assert_eq!(usage.cards[&4].hit_count, 1);
        assert!(usage.cards[&3].last_used_at > 0);
        // The file is written for each opening, so nothing is lost on exit.
        assert_eq!(UsageStore::new(path).view(10), usage);
    }

    #[test]
    fn entries_no_layout_can_refer_to_again_are_forgotten() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("usage.json");
        let store = UsageStore::new(path.clone());
        store.record(50, 60);
        store.set_sort_mode(51, SortMode::Frequent);
        // A layout that never handed out those identities cannot be reading them.
        assert_eq!(store.view(10), Usage::default());
        // Forgetting is kept, so it holds on a later launch.
        assert_eq!(UsageStore::new(path.clone()).view(60), Usage::default());

        let store = UsageStore::new(path);
        store.record(50, 60);
        store.record(51, 60);
        assert_eq!(store.view(60).cards.len(), 2);
        // Identities the layout still could hold stay, such as a removed card
        // that an undo brings back.
        assert_eq!(store.view(52).cards.len(), 2);
        assert_eq!(store.view(51).cards.len(), 1);
    }

    #[test]
    fn folders_sort_by_hand_until_told_otherwise() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("usage.json");
        let store = UsageStore::new(path.clone());
        store.set_sort_mode(7, SortMode::Frequent);
        store.set_sort_mode(8, SortMode::Manual);
        assert_eq!(UsageStore::new(path).view(100).folders,
            BTreeMap::from([(7, SortMode::Frequent), (8, SortMode::Manual)]));
    }

    #[test]
    fn the_density_is_small_until_chosen_and_then_outlives_a_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("usage.json");
        // A file from before the tiers existed drew small, and still does.
        std::fs::write(&path, r#"{"format_version": 1, "cards": {}}"#).unwrap();
        let store = UsageStore::new(path.clone());
        assert_eq!(store.density(), Density::Small);

        store.set_density(Density::Large).unwrap();
        assert_eq!(UsageStore::new(path.clone()).density(), Density::Large);
        assert_eq!(
            serde_json::to_value(store.view(100)).unwrap()["density"],
            "large"
        );
        // Counting a launch keeps the choice.
        UsageStore::new(path.clone()).record(1, 100);
        assert_eq!(UsageStore::new(path).density(), Density::Large);
    }

    #[test]
    fn an_unreadable_or_newer_file_starts_over_without_failing() {
        for content in [
            "truncated".to_owned(),
            r#"{"format_version": 99, "cards": {"1": {"hit_count": 5}}}"#.to_owned(),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("usage.json");
            std::fs::write(&path, &content).unwrap();
            let store = UsageStore::new(path.clone());
            assert_eq!(store.view(100), Usage::default());
            store.record(1, 100);
            assert_eq!(UsageStore::new(path).view(100).cards[&1].hit_count, 1);
        }
        // Fields added later, and a file from before a field existed, both read.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("usage.json");
        std::fs::write(&path, r#"{"format_version": 1, "cards": {"1": {"hit_count": 5, "last_used_at": 7, "note": "x"}}, "later": true}"#).unwrap();
        assert_eq!(UsageStore::new(path).view(100).cards[&1], Launches { hit_count: 5, last_used_at: 7 });
    }
}
