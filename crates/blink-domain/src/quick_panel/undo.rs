//! Shallow in-memory undo history for layout edits.
//!
//! The history never persists: a restart, a recovery and a sync merge all start
//! with nothing to undo.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use super::{Edit, Layout, LayoutError};

/// Each entry keeps a copy of the layout content, so the history stays small.
const LIMIT: usize = 10;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UndoKind {
    Add,
    Drop,
    Remove,
    Dissolve,
    Move,
    Resize,
    Rename,
    Group,
    Folder,
    Fold,
    Expand,
    Mode,
    Workspace,
    /// A batch of bindings confirmed together. A single binding has its own
    /// way back (restoring the previous one), so it is never recorded here.
    Rebind,
}

impl UndoKind {
    /// Structural edits can be undone. Bindings and sharing have their own
    /// reverse operations and never ride on an older snapshot; the one
    /// exception is a batch of bindings, which is recorded by the store as a
    /// single decision the user made.
    pub fn for_edit(edit: &Edit) -> Option<Self> {
        match edit {
            Edit::Add { .. } => Some(Self::Add),
            Edit::Remove { .. } => Some(Self::Remove),
            Edit::Move { .. }
            | Edit::MoveGroupWorkspace { .. }
            | Edit::MoveCardToWorkspace { .. } => Some(Self::Move),
            Edit::Resize { .. } => Some(Self::Resize),
            Edit::Rename { .. } | Edit::RenameWorkspace { .. } => Some(Self::Rename),
            Edit::CreateGroup { .. } | Edit::SetGroupRect { .. } => Some(Self::Group),
            Edit::CreateFolder { .. } => Some(Self::Folder),
            Edit::FoldGroup { .. } => Some(Self::Fold),
            Edit::ExpandGroup { .. } => Some(Self::Expand),
            Edit::SetGroupMode { .. } => Some(Self::Mode),
            Edit::Dissolve { .. } => Some(Self::Dissolve),
            Edit::CreateWorkspace { .. }
            | Edit::ReorderWorkspaces { .. }
            | Edit::RemoveWorkspace { .. } => Some(Self::Workspace),
            Edit::Lock { .. }
            | Edit::Rebind { .. }
            | Edit::ShareUrl { .. }
            | Edit::RestoreBinding { .. } => None,
        }
    }
}

/// The edit `Ctrl+Z` would reverse next.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct UndoInfo {
    pub kind: UndoKind,
    pub count: u32,
}

#[derive(Debug)]
struct Entry {
    info: UndoInfo,
    before: Layout,
}

#[derive(Debug, Default)]
pub struct Undo {
    entries: VecDeque<Entry>,
}

impl Undo {
    /// Record the content that precedes a structural edit.
    pub fn push(&mut self, info: UndoInfo, before: &Layout) {
        if self.entries.len() == LIMIT {
            self.entries.pop_front();
        }
        self.entries.push_back(Entry {
            info,
            before: before.clone(),
        });
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn latest(&self) -> Option<UndoInfo> {
        self.entries.back().map(|entry| entry.info)
    }

    /// Reverse the most recent edit. The entry stays until the caller commits
    /// the result, so a failed write does not consume it.
    pub fn restore(
        &self,
        current: &Layout,
    ) -> Result<(Layout, Option<u32>, UndoInfo), LayoutError> {
        let entry = self.entries.back().ok_or(LayoutError::Invalid)?;
        let (layout, focus) = current.restored(&entry.before)?;
        Ok((layout, focus, entry.info))
    }

    pub fn pop(&mut self) {
        self.entries.pop_back();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quick_panel::{Edit, Place, Target};

    fn target(name: &str) -> Target {
        Target::File {
            path: format!("C:\\tools\\{name}.exe"),
        }
    }

    fn add(layout: &Layout, name: &str, x: u32) -> Layout {
        layout
            .edit(
                layout.revision,
                Edit::Add {
                    selection: 1,
                    title: name.into(),
                    place: Place::Grid { workspace: 1, group: None, x, y: 0 },
                    duplicate: true,
                },
                Some(target(name)),
            )
            .unwrap()
            .0
    }

    #[test]
    fn walking_back_restores_content_and_keeps_identity_monotonic() {
        let first = add(&Layout::default(), "one", 0);
        let second = add(&first, "two", 1);
        let mut undo = Undo::default();
        undo.push(
            UndoInfo { kind: UndoKind::Add, count: 1 },
            &first,
        );
        let removed = second
            .edit(second.revision, Edit::Remove { id: 1 }, None)
            .unwrap()
            .0;
        undo.push(
            UndoInfo { kind: UndoKind::Remove, count: 1 },
            &second,
        );

        let (restored, focus, info) = undo.restore(&removed).unwrap();
        assert_eq!(info.kind, UndoKind::Remove);
        assert_eq!(focus, Some(1));
        assert_eq!(restored.cards, second.cards);
        assert_eq!(restored.bindings, second.bindings);
        assert_eq!((restored.revision, restored.next_id), (removed.revision + 1, removed.next_id));
        assert!(restored.launch_target(1).is_ok());

        undo.pop();
        let (restored, _, info) = undo.restore(&restored).unwrap();
        assert_eq!(info.kind, UndoKind::Add);
        assert_eq!(restored.cards, first.cards);
        assert_eq!(restored.next_id, removed.next_id);
        undo.pop();
        assert_eq!(undo.restore(&restored).unwrap_err(), LayoutError::Invalid);
    }

    #[test]
    fn undo_keeps_the_lock_pinned_identities_and_the_sync_stamp() {
        let layout = add(&Layout::default(), "one", 0);
        let mut undo = Undo::default();
        undo.push(UndoInfo { kind: UndoKind::Add, count: 1 }, &layout);
        let mut current = add(&layout, "two", 1)
            .edit(layout.revision + 1, Edit::Lock { locked: true }, None)
            .unwrap()
            .0;
        assert_eq!(
            undo.restore(&current).unwrap_err(),
            LayoutError::Locked
        );
        current.locked = false;
        current.sync.ids.insert(2, "0123456789abcdef0123456789abcdef-2".into());
        current.sync.stamp = Some("operation".into());
        let (restored, _, _) = undo.restore(&current).unwrap();
        assert!(restored.sync.ids.contains_key(&2));
        assert_eq!(restored.sync.stamp.as_deref(), Some("operation"));
    }

    #[test]
    fn history_is_bounded_and_binding_edits_are_not_undoable() {
        let mut undo = Undo::default();
        let layout = Layout::default();
        for _ in 0..LIMIT + 3 {
            undo.push(UndoInfo { kind: UndoKind::Move, count: 1 }, &layout);
        }
        assert_eq!(undo.entries.len(), LIMIT);
        assert_eq!(
            UndoKind::for_edit(&Edit::Rename { id: 1, title: "x".into() }),
            Some(UndoKind::Rename)
        );
        for edit in [
            Edit::Lock { locked: true },
            Edit::Rebind { id: 1, selection: 1 },
            Edit::ShareUrl { id: 1, url: None },
            Edit::RestoreBinding { id: 1 },
        ] {
            assert_eq!(UndoKind::for_edit(&edit), None);
        }
    }
}
