use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use thiserror::Error;

mod drop_plan;
mod folder;
pub mod matching;
pub mod sync;
mod target;
mod undo;
pub use drop_plan::{DropItem, DropPlacement, DropRow, DropStatus};
pub use folder::{DisplayMode, ExpandedMemory, plan_expand};
pub use matching::{Confidence, confidence, same_kind};
pub use target::{PinCandidate, PinResult, ShortcutTarget, Target, display_title, shell_app_path};
pub use undo::{Undo, UndoInfo, UndoKind};

/// Version 6 gave an expanded group its whole rect as member cells: the
/// heading is drawn inside the first row of cells instead of taking a row of
/// its own, so a 2ￗ2 group holds four cards where 5 held three.
pub const SCHEMA_VERSION: u32 = 6;
pub const OPEN_CAPABILITY: &str = "open_quick_panel";
pub const CHORD_ID: &str = "quick_panel";
pub const MAX_WORKSPACES: usize = 16;
const DEFAULT_WORKSPACE_TITLE: &str = "默认";
const MAX_COLUMNS: u32 = 128;
const MAX_ROWS: u32 = 512;
const MAX_REVISION: u64 = (1 << 53) - 1;

/// 依赖快捷面板的入口（桌面便签的「收纳进快捷面板」）此刻是否可用：Chord 总开关
/// 开着，且快捷面板条目没有被停用。
///
/// 快捷面板只经 Chord 进入，收纳的去处正是面板本身，所以两个开关都看。菜单显示
/// 与点击执行各问一次：菜单打开后开关变了，迟到的点击按这次的结果执行或拒绝。
pub fn stash_enabled(chord_enabled: bool, disabled_chord_actions: &[String]) -> bool {
    chord_enabled && !disabled_chord_actions.iter().any(|id| id == CHORD_ID)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    fn fits(self, w: u32, h: u32) -> bool {
        self.w > 0
            && self.h > 0
            && self.x.saturating_add(self.w) <= w
            && self.y.saturating_add(self.h) <= h
    }

    fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Span {
    pub w: u32,
    pub h: u32,
}

impl Span {
    const SINGLE: Self = Self { w: 1, h: 1 };

    fn valid(self) -> bool {
        matches!((self.w, self.h), (1, 1) | (2, 1) | (2, 2))
    }

    fn rect(self, x: u32, y: u32) -> Rect {
        Rect {
            x,
            y,
            w: self.w,
            h: self.h,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Place {
    /// Inside a folder `x` is the member's position in its list and `y` is 0.
    Grid {
        /// Owning workspace. Zero in legacy JSON migrates to the default workspace.
        #[serde(default)]
        workspace: u32,
        group: Option<u32>,
        x: u32,
        y: u32,
    },
    Dock { index: usize },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Workspace {
    pub id: u32,
    pub title: String,
    pub columns: u32,
    pub rows: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Card {
    pub id: u32,
    pub title: String,
    pub span: Span,
    pub place: Place,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Group {
    pub id: u32,
    /// Owning workspace. Zero in legacy JSON migrates to the default workspace.
    #[serde(default)]
    pub workspace: u32,
    pub title: String,
    pub rect: Rect,
    /// Groups saved before folders existed are expanded areas.
    #[serde(default)]
    pub display_mode: DisplayMode,
    /// Local-only record of how this group stood while expanded: its outer size
    /// and each member's relative cell `(x, y)` at that time. Never uploaded;
    /// reused after a sync only for members that still belong to the folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_expanded: Option<ExpandedMemory>,
}

fn default_next_workspace_id() -> u32 {
    2
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Layout {
    pub schema_version: u32,
    pub revision: u64,
    pub locked: bool,
    pub columns: u32,
    pub rows: u32,
    #[serde(default)]
    pub workspaces: Vec<Workspace>,
    pub groups: Vec<Group>,
    pub cards: Vec<Card>,
    pub bindings: HashMap<u32, Target>,
    #[serde(default, skip_serializing_if = "sync::LocalSync::is_empty")]
    pub sync: sync::LocalSync,
    next_id: u32,
    #[serde(default = "default_next_workspace_id")]
    next_workspace_id: u32,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            revision: 0,
            locked: false,
            columns: 12,
            rows: 6,
            workspaces: vec![Workspace {
                id: 1,
                title: DEFAULT_WORKSPACE_TITLE.to_owned(),
                columns: 12,
                rows: 6,
            }],
            groups: Vec::new(),
            cards: Vec::new(),
            bindings: HashMap::new(),
            sync: sync::LocalSync::default(),
            next_id: 1,
            next_workspace_id: 2,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum LayoutError {
    #[error("invalid_layout")]
    Invalid,
    #[error("layout_conflict")]
    Conflict,
    #[error("layout_locked")]
    Locked,
    #[error("no_space")]
    NoSpace,
    #[error("invalid_target")]
    InvalidTarget,
    #[error("target_exists")]
    Duplicate,
    #[error("target_pending")]
    TargetPending,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Edit {
    Lock {
        locked: bool,
    },
    Add {
        selection: u32,
        title: String,
        place: Place,
        duplicate: bool,
    },
    Rebind {
        id: u32,
        selection: u32,
    },
    ShareUrl {
        id: u32,
        url: Option<String>,
    },
    RestoreBinding {
        id: u32,
    },
    Rename {
        id: u32,
        title: String,
    },
    Move {
        id: u32,
        place: Place,
    },
    Resize {
        id: u32,
        span: Span,
    },
    Remove {
        id: u32,
    },
    /// Make a 2×2 area in the current workspace. Where to put it is worked out
    /// from the board as it stands: the cell a right-click asked for, else the
    /// first whole 2×2 the viewport offers, else the first one the workspace
    /// has. A title is optional — an unnamed group is a place to drop things
    /// into, and naming it can wait.
    CreateGroup {
        #[serde(default)]
        workspace: u32,
        #[serde(default)]
        title: String,
        #[serde(default)]
        rect: Option<Rect>,
    },
    SetGroupRect {
        id: u32,
        rect: Rect,
    },
    /// Fold an area into a small folder where it stands, keeping the shape it
    /// had while it was open in `last_expanded` so it can come back to it.
    FoldGroup {
        id: u32,
    },
    /// Open a folder back into the area it remembers, or into one its members
    /// fit when it remembers none. Where that is, `rect` says; left out, the
    /// remembered shape is used, and when even that will not hold them a
    /// shape is found from their spans.
    ExpandGroup {
        id: u32,
        #[serde(default)]
        rect: Option<Rect>,
    },
    /// Gather existing cards into a new folder, in the given order.
    CreateFolder {
        #[serde(default)]
        workspace: u32,
        title: String,
        mode: DisplayMode,
        rect: Rect,
        members: Vec<u32>,
    },
    /// Turn an area into a folder or back. Members keep their order.
    SetGroupMode {
        id: u32,
        mode: DisplayMode,
        rect: Rect,
    },
    /// Remove a group and place every member on the grid in one edit.
    Dissolve {
        id: u32,
    },
    CreateWorkspace {
        title: String,
    },
    RenameWorkspace {
        id: u32,
        title: String,
    },
    ReorderWorkspaces {
        order: Vec<u32>,
    },
    RemoveWorkspace {
        id: u32,
        target: Option<u32>,
    },
    MoveGroupWorkspace {
        id: u32,
        workspace: u32,
        rect: Option<Rect>,
    },
    MoveCardToWorkspace {
        id: u32,
        workspace: u32,
    },
}

impl Layout {
    /// One past the largest identity handed out. Identities never come back.
    pub fn next_id(&self) -> u32 {
        self.next_id
    }

    pub fn default_workspace_id(&self) -> u32 {
        self.workspaces.first().map_or(1, |workspace| workspace.id)
    }

    pub fn workspace(&self, id: u32) -> Option<&Workspace> {
        self.workspaces.iter().find(|workspace| workspace.id == id)
    }

    fn workspace_mut(&mut self, id: u32) -> Option<&mut Workspace> {
        self.workspaces.iter_mut().find(|workspace| workspace.id == id)
    }

    pub fn resolve_workspace(&self, id: u32) -> Result<u32, LayoutError> {
        if id == 0 {
            return self
                .workspaces
                .first()
                .map(|workspace| workspace.id)
                .ok_or(LayoutError::Invalid);
        }
        self.workspace(id)
            .map(|workspace| workspace.id)
            .ok_or(LayoutError::Invalid)
    }

    pub fn card_workspace(&self, id: u32) -> Option<u32> {
        self.cards.iter().find(|card| card.id == id).and_then(|card| match card.place {
            Place::Grid { workspace, .. } => Some(workspace),
            Place::Dock { .. } => None,
        })
    }

    /// Upgrade a schema v1..=v5 layout in place to v6. Everything the older
    /// versions hold is kept as it is: a group's members keep their relative
    /// cells, and the rows its heading used to take are simply free again —
    /// nothing is moved, and an old layout opens with a little spare room
    /// under each group.
    pub fn migrate(&mut self) -> Result<(), LayoutError> {
        if matches!(self.schema_version, 1..=5) {
            let ws_id = if let Some(first) = self.workspaces.first() {
                first.id
            } else {
                self.workspaces.push(Workspace {
                    id: 1,
                    title: DEFAULT_WORKSPACE_TITLE.to_owned(),
                    columns: self.columns.clamp(12, MAX_COLUMNS),
                    rows: self.rows.clamp(6, MAX_ROWS),
                });
                self.next_workspace_id = self.next_workspace_id.max(2);
                1
            };
            for group in &mut self.groups {
                if group.workspace == 0 {
                    group.workspace = ws_id;
                }
            }
            for card in &mut self.cards {
                if let Place::Grid { workspace, .. } = &mut card.place
                    && *workspace == 0
                {
                    *workspace = ws_id;
                }
            }
            self.schema_version = SCHEMA_VERSION;
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), LayoutError> {
        if self.schema_version != SCHEMA_VERSION
            || self.revision > MAX_REVISION
            || !(12..=MAX_COLUMNS).contains(&self.columns)
            || !(6..=MAX_ROWS).contains(&self.rows)
            || self.workspaces.is_empty()
            || self.workspaces.len() > MAX_WORKSPACES
            || self.next_id == 0
            || self.next_workspace_id == 0
            || !self.sync.valid(self.next_id, self.next_workspace_id)
            || self.bindings.len() > self.cards.len()
        {
            return Err(LayoutError::Invalid);
        }
        let valid_id = |id| id > 0 && id < self.next_id;
        let valid_ws_id = |id| id > 0 && id < self.next_workspace_id;
        let mut ws_ids = std::collections::HashSet::new();
        let mut workspace_bounds = HashMap::new();
        for workspace in &self.workspaces {
            if !valid_ws_id(workspace.id)
                || !ws_ids.insert(workspace.id)
                || !valid_title(&workspace.title)
                || !(12..=MAX_COLUMNS).contains(&workspace.columns)
                || !(6..=MAX_ROWS).contains(&workspace.rows)
            {
                return Err(LayoutError::Invalid);
            }
            workspace_bounds.insert(workspace.id, (workspace.columns, workspace.rows));
        }
        let mut ids = std::collections::HashSet::new();
        let mut groups = HashMap::new();
        let mut cells = std::collections::HashSet::new();
        let mut dock = std::collections::HashSet::new();
        // Positions taken in each folder. They have to add up to a dense list.
        let mut positions: HashMap<u32, Vec<u32>> = HashMap::new();
        for group in &self.groups {
            let Some(&(ws_w, ws_h)) = workspace_bounds.get(&group.workspace) else {
                return Err(LayoutError::Invalid);
            };
            let rect = group.rect;
            // A folder is exactly as large as its mode. An area's whole rect
            // is cells: its heading is drawn inside the first row, so even a
            // 1ￗ1 area holds one card.
            let shaped = group
                .display_mode
                .size()
                .is_none_or(|size| (rect.w, rect.h) == size);
            if !valid_id(group.id)
                || !ids.insert(group.id)
                || !valid_group_title(&group.title)
                || !shaped
                || !rect.fits(ws_w, ws_h)
            {
                return Err(LayoutError::Invalid);
            }
            if let Some(memory) = &group.last_expanded {
                let valid_memory = group.display_mode.folded()
                    && memory.w > 0
                    && memory.h > 0
                    && memory.w <= MAX_COLUMNS
                    && memory.h <= MAX_ROWS
                    && memory
                        .cells
                        .iter()
                        .all(|(card_id, &(cx, cy))| valid_id(*card_id) && cx < memory.w && cy < memory.h);
                if !valid_memory {
                    return Err(LayoutError::Invalid);
                }
            }
            groups.insert(group.id, (group.workspace, rect, group.display_mode));
            occupy(&mut cells, group.workspace, None, rect)?;
        }
        for card in &self.cards {
            if !valid_id(card.id)
                || !ids.insert(card.id)
                || !valid_title(&card.title)
                || !card.span.valid()
                || self.bindings.get(&card.id).map_or_else(
                    || !self.sync.targets.contains_key(&card.id),
                    |target| !target.valid() || self.sync.is_pending(card.id),
                )
            {
                return Err(LayoutError::Invalid);
            }
            match card.place {
                Place::Dock { index } if dock.insert(index) => {}
                Place::Dock { .. } => return Err(LayoutError::NoSpace),
                Place::Grid {
                    workspace,
                    group,
                    x,
                    y,
                } => {
                    let Some(&(ws_w, ws_h)) = workspace_bounds.get(&workspace) else {
                        return Err(LayoutError::Invalid);
                    };
                    let (w, h) = match group {
                        Some(id) => {
                            let (group_ws, rect, mode) =
                                groups.get(&id).ok_or(LayoutError::NoSpace)?;
                            if *group_ws != workspace {
                                return Err(LayoutError::Invalid);
                            }
                            if mode.folded() {
                                if y != 0 {
                                    return Err(LayoutError::Invalid);
                                }
                                positions.entry(id).or_default().push(x);
                                continue;
                            }
                            // An area's whole rect is cells, so its members
                            // may start in any row of it, including the first.
                            (rect.w, rect.h)
                        }
                        None => (ws_w, ws_h),
                    };
                    let rect = card.span.rect(x, y);
                    if !rect.fits(w, h) {
                        return Err(LayoutError::NoSpace);
                    }
                    occupy(&mut cells, workspace, group, rect)?;
                }
            }
        }
        for taken in positions.values() {
            let mut sorted = taken.clone();
            sorted.sort_unstable();
            if sorted != (0..sorted.len() as u32).collect::<Vec<_>>() {
                return Err(LayoutError::Invalid);
            }
        }
        // A folder exists to hold something.
        if groups
            .iter()
            .any(|(id, (_, _, mode))| mode.folded() && !positions.contains_key(id))
        {
            return Err(LayoutError::Invalid);
        }
        if !(0..dock.len()).all(|i| dock.contains(&i)) {
            return Err(LayoutError::Invalid);
        }
        if self.bindings.keys().any(|id| !ids.contains(id) || groups.contains_key(id)) {
            return Err(LayoutError::Invalid);
        }
        Ok(())
    }

    /// Rebuild the content that preceded an edit. The lock, revision and identity
    /// counters keep their current values: nothing is reused and no stable identity
    /// or sync receipt is rolled back.
    pub fn restored(&self, before: &Self) -> Result<(Self, Option<u32>), LayoutError> {
        if self.locked {
            return Err(LayoutError::Locked);
        }
        let current_cards: HashMap<u32, &Card> =
            self.cards.iter().map(|card| (card.id, card)).collect();
        let focus = before
            .cards
            .iter()
            .find(|card| current_cards.get(&card.id).copied() != Some(card))
            .map(|card| card.id)
            // A batch of bindings changes no card: the first card that got
            // another target is where to return to.
            .or_else(|| {
                before
                    .cards
                    .iter()
                    .find(|card| {
                        current_cards.contains_key(&card.id)
                            && self.bindings.get(&card.id) != before.bindings.get(&card.id)
                    })
                    .map(|card| card.id)
            })
            .or_else(|| {
                before
                    .groups
                    .iter()
                    .find(|group| !self.groups.contains(group))
                    .map(|group| group.id)
            });
        let mut next = before.clone();
        next.revision = self.revision;
        next.locked = self.locked;
        next.next_id = self.next_id;
        next.next_workspace_id = self.next_workspace_id;
        next.sync.ids.extend(self.sync.ids.clone());
        next.sync.workspace_ids.extend(self.sync.workspace_ids.clone());
        next.sync.stamp = self.sync.stamp.clone();
        next.finish_edit()?;
        Ok((next, focus))
    }

    /// Returns a validated next revision. Failed edits leave the caller's snapshot intact.
    pub fn edit(
        &self,
        revision: u64,
        edit: Edit,
        target: Option<Target>,
    ) -> Result<(Self, Option<u32>), LayoutError> {
        if self.revision != revision {
            return Err(LayoutError::Conflict);
        }
        if self.locked && !matches!(edit, Edit::Lock { .. } | Edit::Rebind { .. }
            | Edit::ShareUrl { .. } | Edit::RestoreBinding { .. }) {
            return Err(LayoutError::Locked);
        }
        let mut next = self.clone();
        let focus = match edit {
            Edit::Lock { locked } => {
                next.locked = locked;
                None
            }
            Edit::Add {
                title,
                place,
                duplicate,
                ..
            } => {
                let target = target.ok_or(LayoutError::InvalidTarget)?;
                Some(next.add_card(target, title, place, duplicate)?)
            }
            Edit::Rebind { id, .. } => {
                next.card_mut(id)?;
                let target = target.ok_or(LayoutError::InvalidTarget)?;
                next.rebind(id, target)?;
                Some(id)
            }
            Edit::ShareUrl { id, url } => {
                next.card_mut(id)?;
                next.set_shared_url(id, url)?;
                Some(id)
            }
            Edit::RestoreBinding { id } => {
                next.card_mut(id)?;
                let previous = next.sync.previous.remove(&id).ok_or(LayoutError::InvalidTarget)?;
                if let Some(current) = next.bindings.insert(id, previous) {
                    next.sync.previous.insert(id, current);
                }
                if let Some(shared) = next.sync.targets.get_mut(&id) {
                    shared.pending = false;
                }
                Some(id)
            }
            Edit::Rename { id, title } => {
                // A group may be named to nothing: an unnamed group keeps its
                // cells and its handles. A card or workspace must keep a name.
                let group = next.groups.iter_mut().find(|g| g.id == id);
                if let Some(group) = group {
                    group.title = title.trim().to_owned();
                } else {
                    next.card_mut(id)?.title = title;
                }
                Some(id)
            }
            Edit::Move { id, place } => {
                next.move_card(id, place)?;
                Some(id)
            }
            Edit::Resize { id, span } => {
                next.card_mut(id)?.span = span;
                Some(id)
            }
            Edit::Remove { id } => {
                let index = next
                    .cards
                    .iter()
                    .position(|c| c.id == id)
                    .ok_or(LayoutError::Invalid)?;
                let card = next.cards.remove(index);
                next.close_dock_gap(card.place);
                if let Place::Grid { group: Some(group), .. } = card.place {
                    next.compact(group);
                    next.drop_empty_folder(group);
                }
                next.archive_synced_binding(id);
                next.bindings.remove(&id);
                None
            }
            Edit::CreateGroup {
                workspace,
                title,
                rect,
            } => {
                let workspace = next.resolve_workspace(workspace)?;
                let rect = rect.unwrap_or_else(|| {
                    next.first_free_rect(workspace, 2, 2).unwrap_or(Rect { x: 0, y: 0, w: 2, h: 2 })
                });
                let id = next.allocate()?;
                next.groups.push(Group {
                    id,
                    workspace,
                    title: title.trim().to_owned(),
                    rect,
                    display_mode: DisplayMode::Expanded,
                    last_expanded: None,
                });
                Some(id)
            }
            Edit::FoldGroup { id } => {
                if next.group(id).map_or(true, |group| {
                    group.display_mode != DisplayMode::Expanded || next.order(id).is_empty()
                }) {
                    return Err(LayoutError::Invalid);
                }
                let order = next.order(id);
                next.fold_expanded(id, &order)?;
                Some(id)
            }
            Edit::ExpandGroup { id, rect } => {
                if next.group(id).map_or(true, |group| {
                    !group.display_mode.folded() || next.order(id).is_empty()
                }) {
                    return Err(LayoutError::Invalid);
                }
                next.expand_remembered(id, rect)?;
                Some(id)
            }
            Edit::SetGroupRect { id, rect } => {
                next.groups
                    .iter_mut()
                    .find(|g| g.id == id)
                    .ok_or(LayoutError::Invalid)?
                    .rect = rect;
                Some(id)
            }
            Edit::CreateFolder {
                workspace,
                title,
                mode,
                rect,
                members,
            } => {
                if !mode.folded() || members.is_empty() {
                    return Err(LayoutError::Invalid);
                }
                let workspace = next.resolve_workspace(workspace)?;
                let unique: std::collections::HashSet<_> = members.iter().collect();
                if unique.len() != members.len() {
                    return Err(LayoutError::Invalid);
                }
                let id = next.allocate()?;
                next.groups.push(Group {
                    id,
                    workspace,
                    title: title.trim().to_owned(),
                    rect,
                    display_mode: mode,
                    last_expanded: None,
                });
                for (x, member) in members.into_iter().enumerate() {
                    next.move_card(
                        member,
                        Place::Grid {
                            workspace,
                            group: Some(id),
                            x: x as u32,
                            y: 0,
                        },
                    )?;
                }
                Some(id)
            }
            Edit::SetGroupMode { id, mode, rect } => {
                let current = next
                    .groups
                    .iter()
                    .find(|g| g.id == id)
                    .ok_or(LayoutError::Invalid)?
                    .display_mode;
                if current != mode {
                    let order = next.order(id);
                    let was_expanded = !current.folded();
                    if mode.folded() {
                        if order.is_empty() {
                            return Err(LayoutError::Invalid);
                        }
                        if was_expanded {
                            next.fold_expanded(id, &order)?;
                        }
                        next.groups
                            .iter_mut()
                            .find(|g| g.id == id)
                            .ok_or(LayoutError::Invalid)?
                            .display_mode = mode;
                        next.write_order(id, &order);
                    } else {
                        next.expand_remembered(id, Some(rect))?;
                    }
                }
                let group = next
                    .groups
                    .iter_mut()
                    .find(|g| g.id == id)
                    .ok_or(LayoutError::Invalid)?;
                group.rect = rect;
                group.display_mode = mode;
                if !mode.folded() {
                    group.last_expanded = None;
                }
                Some(id)
            }
            Edit::Dissolve { id } => {
                next.dissolve_group(id)?
            }
            Edit::CreateWorkspace { title } => {
                if next.workspaces.len() >= MAX_WORKSPACES {
                    return Err(LayoutError::NoSpace);
                }
                let id = next.allocate_workspace()?;
                next.workspaces.push(Workspace {
                    id,
                    title,
                    columns: 12,
                    rows: 6,
                });
                Some(id)
            }
            Edit::RenameWorkspace { id, title } => {
                next.workspace_mut(id).ok_or(LayoutError::Invalid)?.title = title;
                Some(id)
            }
            Edit::ReorderWorkspaces { order } => {
                if order.len() != next.workspaces.len() {
                    return Err(LayoutError::Invalid);
                }
                let mut reordered = Vec::with_capacity(order.len());
                let mut seen = std::collections::HashSet::with_capacity(order.len());
                for id in order {
                    if !seen.insert(id) {
                        return Err(LayoutError::Invalid);
                    }
                    let ws = next
                        .workspace(id)
                        .cloned()
                        .ok_or(LayoutError::Invalid)?;
                    reordered.push(ws);
                }
                next.workspaces = reordered;
                None
            }
            Edit::RemoveWorkspace { id, target } => {
                if next.workspaces.len() <= 1 || next.workspace(id).is_none() {
                    return Err(LayoutError::Invalid);
                }
                if let Some(dest) = target {
                    if dest == id || next.workspace(dest).is_none() {
                        return Err(LayoutError::Invalid);
                    }
                    next.move_workspace_contents(id, dest)?;
                } else {
                    let removed_cards: Vec<u32> = next
                        .cards
                        .iter()
                        .filter_map(|card| match card.place {
                            Place::Grid { workspace, .. } if workspace == id => Some(card.id),
                            _ => None,
                        })
                        .collect();
                    next.groups.retain(|group| group.workspace != id);
                    next.cards.retain(|card| !removed_cards.contains(&card.id));
                    for card_id in removed_cards {
                        next.archive_synced_binding(card_id);
                        next.bindings.remove(&card_id);
                    }
                }
                next.workspaces.retain(|workspace| workspace.id != id);
                None
            }
            Edit::MoveGroupWorkspace {
                id,
                workspace,
                rect,
            } => {
                let target_ws = next.resolve_workspace(workspace)?;
                let group_rect = next
                    .groups
                    .iter()
                    .find(|g| g.id == id)
                    .ok_or(LayoutError::Invalid)?
                    .rect;
                let dest_rect = match rect {
                    Some(rect) => rect,
                    None => next.find_free_rect(target_ws, group_rect.w, group_rect.h)?,
                };
                let group = next
                    .groups
                    .iter_mut()
                    .find(|g| g.id == id)
                    .ok_or(LayoutError::Invalid)?;
                group.workspace = target_ws;
                group.rect = dest_rect;
                for card in &mut next.cards {
                    if let Place::Grid {
                        workspace: card_ws,
                        group: Some(owner),
                        ..
                    } = &mut card.place
                        && *owner == id
                    {
                        *card_ws = target_ws;
                    }
                }
                Some(id)
            }
            Edit::MoveCardToWorkspace { id, workspace } => {
                let target_ws = next.resolve_workspace(workspace)?;
                let span = next.card_mut(id)?.span;
                let dest = next.find_free_rect(target_ws, span.w, span.h)?;
                next.move_card(
                    id,
                    Place::Grid {
                        workspace: target_ws,
                        group: None,
                        x: dest.x,
                        y: dest.y,
                    },
                )?;
                Some(id)
            }
        };
        next.finish_edit()?;
        Ok((next, focus))
    }

    /// Cards that share something this device has not bound yet. A card whose
    /// shared target waits for the user's review is not among them: the review
    /// comes first and may bind it.
    pub fn unbound(&self) -> impl Iterator<Item = &Card> {
        self.cards.iter().filter(|card| {
            self.bindings.get(&card.id).is_none() && !self.sync.is_pending(card.id)
        })
    }

    /// Bind each of these cards on this device. They are confirmed as one
    /// decision, so they are applied as one edit: all of them or none, and one
    /// step takes them all back. Like any binding this is allowed under a lock.
    pub fn rebind_batch(
        &self,
        revision: u64,
        bindings: impl IntoIterator<Item = (u32, Target)>,
    ) -> Result<(Self, Option<u32>), LayoutError> {
        if self.revision != revision {
            return Err(LayoutError::Conflict);
        }
        let mut next = self.clone();
        let mut focus = None;
        let mut seen = std::collections::HashSet::new();
        for (id, target) in bindings {
            if !seen.insert(id) {
                return Err(LayoutError::Invalid);
            }
            next.rebind(id, target)?;
            focus.get_or_insert(id);
        }
        let focus = focus.ok_or(LayoutError::Invalid)?;
        next.finish_edit()?;
        Ok((next, Some(focus)))
    }

    /// Give a card a target of this device. Choosing one is also how a shared
    /// target waiting for review is settled.
    fn rebind(&mut self, id: u32, target: Target) -> Result<(), LayoutError> {
        self.card_mut(id)?;
        self.remember_shared_target(id);
        if let Some(shared) = self.sync.targets.get_mut(&id) {
            shared.pending = false;
        }
        self.bindings.insert(id, target);
        Ok(())
    }

    fn normalize_place(&self, place: Place) -> Result<Place, LayoutError> {
        match place {
            Place::Dock { .. } => Ok(place),
            Place::Grid {
                workspace,
                group,
                x,
                y,
            } => {
                let workspace = match group {
                    Some(group_id) => {
                        let group_ws = self.group(group_id).ok_or(LayoutError::NoSpace)?.workspace;
                        if workspace != 0 && workspace != group_ws {
                            return Err(LayoutError::Invalid);
                        }
                        group_ws
                    }
                    None => self.resolve_workspace(workspace)?,
                };
                Ok(Place::Grid {
                    workspace,
                    group,
                    x,
                    y,
                })
            }
        }
    }

    pub fn find_duplicate_in_workspace(&self, workspace: u32, target: &Target) -> Option<u32> {
        self.cards.iter().find_map(|card| match card.place {
            Place::Grid { workspace: ws, .. }
                if ws == workspace && self.bindings.get(&card.id) == Some(target) =>
            {
                Some(card.id)
            }
            _ => None,
        })
    }

    fn find_duplicate_for_place(&self, place: Place, target: &Target) -> Option<u32> {
        match place {
            Place::Grid { workspace, .. } => self.find_duplicate_in_workspace(workspace, target),
            Place::Dock { .. } => self.cards.iter().find_map(|card| match card.place {
                Place::Dock { .. } if self.bindings.get(&card.id) == Some(target) => Some(card.id),
                _ => None,
            }),
        }
    }

    fn add_card(
        &mut self,
        target: Target,
        title: String,
        place: Place,
        duplicate: bool,
    ) -> Result<u32, LayoutError> {
        let place = self.normalize_place(place)?;
        if !duplicate && self.find_duplicate_for_place(place, &target).is_some() {
            return Err(LayoutError::Duplicate);
        }
        let id = self.allocate()?;
        let place = self.enter(id, place)?;
        self.cards.push(Card {
            id,
            title,
            span: Span::SINGLE,
            place,
        });
        self.bindings.insert(id, target);
        Ok(id)
    }

    fn finish_edit(&mut self) -> Result<(), LayoutError> {
        self.include_occupied_cells();
        self.revision = self.revision.checked_add(1).ok_or(LayoutError::Invalid)?;
        self.validate()
    }

    fn include_occupied_cells(&mut self) {
        // Resizing the viewport does not edit the layout. A committed placement can
        // extend the scrollable canvas, preserving its coordinates in smaller windows.
        for workspace in &mut self.workspaces {
            let group_rects = self
                .groups
                .iter()
                .filter(|group| group.workspace == workspace.id)
                .map(|group| group.rect);
            let card_rects = self.cards.iter().filter_map(|card| match card.place {
                Place::Grid {
                    workspace: ws,
                    group: None,
                    x,
                    y,
                } if ws == workspace.id => Some(card.span.rect(x, y)),
                _ => None,
            });
            for rect in group_rects.chain(card_rects) {
                workspace.columns = workspace
                    .columns
                    .max(rect.x.saturating_add(rect.w).min(MAX_COLUMNS));
                workspace.rows = workspace
                    .rows
                    .max(rect.y.saturating_add(rect.h).min(MAX_ROWS));
            }
        }
        if let Some(first) = self.workspaces.first() {
            self.columns = first.columns;
            self.rows = first.rows;
        }
    }

    fn find_free_rect(&self, workspace: u32, w: u32, h: u32) -> Result<Rect, LayoutError> {
        self.first_free_rect(workspace, w, h).ok_or(LayoutError::NoSpace)
    }

    fn move_workspace_contents(&mut self, from: u32, dest: u32) -> Result<(), LayoutError> {
        let group_ids: Vec<(u32, u32, u32)> = self
            .groups
            .iter()
            .filter(|g| g.workspace == from)
            .map(|g| (g.id, g.rect.w, g.rect.h))
            .collect();
        for (group_id, w, h) in group_ids {
            let rect = self.find_free_rect(dest, w, h)?;
            if let Some(group) = self.groups.iter_mut().find(|g| g.id == group_id) {
                group.workspace = dest;
                group.rect = rect;
            }
            for card in &mut self.cards {
                if let Place::Grid {
                    workspace,
                    group: Some(owner),
                    ..
                } = &mut card.place
                    && *owner == group_id
                {
                    *workspace = dest;
                }
            }
        }
        let loose_cards: Vec<(u32, Span)> = self
            .cards
            .iter()
            .filter_map(|card| match card.place {
                Place::Grid {
                    workspace,
                    group: None,
                    ..
                } if workspace == from => Some((card.id, card.span)),
                _ => None,
            })
            .collect();
        for (card_id, span) in loose_cards {
            let rect = self.find_free_rect(dest, span.w, span.h)?;
            if let Some(card) = self.cards.iter_mut().find(|c| c.id == card_id) {
                card.place = Place::Grid {
                    workspace: dest,
                    group: None,
                    x: rect.x,
                    y: rect.y,
                };
            }
        }
        Ok(())
    }

    fn allocate(&mut self) -> Result<u32, LayoutError> {
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or(LayoutError::Invalid)?;
        Ok(id)
    }

    fn allocate_workspace(&mut self) -> Result<u32, LayoutError> {
        let id = self.next_workspace_id;
        self.next_workspace_id = id.checked_add(1).ok_or(LayoutError::Invalid)?;
        Ok(id)
    }

    fn card_mut(&mut self, id: u32) -> Result<&mut Card, LayoutError> {
        self.cards
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or(LayoutError::Invalid)
    }

    fn dock_len(&self) -> usize {
        self.cards
            .iter()
            .filter(|c| matches!(c.place, Place::Dock { .. }))
            .count()
    }

    /// The place a card takes among the Dock entries or a folder's members.
    /// `x` is the position it is inserted at; later ones move down.
    fn enter(&mut self, id: u32, place: Place) -> Result<Place, LayoutError> {
        match place {
            Place::Dock { index } => {
                if index > self.dock_len() {
                    return Err(LayoutError::NoSpace);
                }
                for card in &mut self.cards {
                    if let Place::Dock { index: slot } = &mut card.place
                        && *slot >= index
                    {
                        *slot += 1;
                    }
                }
                Ok(place)
            }
            Place::Grid {
                workspace,
                group: Some(group),
                x,
                y,
            } if self.is_folded(Some(group)) => {
                if y != 0 {
                    return Err(LayoutError::NoSpace);
                }
                let mut order = self.order(group);
                let at = usize::try_from(x).map_err(|_| LayoutError::NoSpace)?;
                if at > order.len() {
                    return Err(LayoutError::NoSpace);
                }
                order.insert(at, id);
                self.write_order(group, &order);
                Ok(Place::Grid {
                    workspace,
                    group: Some(group),
                    x,
                    y: 0,
                })
            }
            _ => Ok(place),
        }
    }

    fn close_dock_gap(&mut self, before: Place) {
        if let Place::Dock { index } = before {
            for card in &mut self.cards {
                if let Place::Dock { index: slot } = &mut card.place
                    && *slot > index
                {
                    *slot -= 1;
                }
            }
        }
    }

    fn move_card(&mut self, id: u32, place: Place) -> Result<(), LayoutError> {
        let mut place = self.normalize_place(place)?;
        let index = self
            .cards
            .iter()
            .position(|c| c.id == id)
            .ok_or(LayoutError::Invalid)?;
        let mut card = self.cards.remove(index);
        let before = card.place;
        // A cell is a free position on the grid or inside an expanded group.
        // A folder only offers a position in its list, so nothing swaps into it.
        let cell = match place {
            Place::Grid { group, .. } => !self.is_folded(group),
            Place::Dock { .. } => false,
        };
        if let Place::Grid {
            workspace,
            group,
            x,
            y,
        } = place
            && cell
            && matches!(before, Place::Grid { .. })
            && card.span.rect(x, y).fits(MAX_COLUMNS, MAX_ROWS)
        {
            let mut collisions = self.cards.iter_mut().filter(|other| {
                matches!(other.place, Place::Grid { workspace: ows, group: g, x: ox, y: oy }
                    if ows == workspace && g == group && other.span.rect(ox, oy).overlaps(card.span.rect(x, y)))
            });
            if let Some(other) = collisions.next()
                && other.span == card.span
                && collisions.next().is_none()
            {
                place = other.place;
                // The other card takes the place being vacated. In a folder
                // that is the same position, which is free again.
                other.place = before;
            }
        }
        if let (Place::Dock { index: old }, Place::Dock { index: new }) = (before, &mut place)
            && *new > old
        {
            *new -= 1;
        }
        self.close_dock_gap(before);
        if let Place::Grid {
            group: Some(group), ..
        } = before
        {
            self.compact(group);
        }
        card.place = self.enter(id, place)?;
        self.cards.insert(index, card);
        if let Place::Grid {
            group: Some(group), ..
        } = before
        {
            self.drop_empty_folder(group);
        }
        Ok(())
    }
}

/// A card's or workspace's title: it must say something, and stay printable
/// and short.
fn valid_title(title: &str) -> bool {
    !title.trim().is_empty()
        && title.chars().count() <= 128
        && !title.chars().any(char::is_control)
}

/// A group's title may be empty (a group the user has not named yet). It still
/// stays printable and short when it says something.
fn valid_group_title(title: &str) -> bool {
    title.chars().count() <= 128 && !title.chars().any(char::is_control)
}

fn occupy(
    cells: &mut std::collections::HashSet<(u32, Option<u32>, u32, u32)>,
    workspace: u32,
    group: Option<u32>,
    rect: Rect,
) -> Result<(), LayoutError> {
    for y in rect.y..rect.y + rect.h {
        for x in rect.x..rect.x + rect.w {
            if !cells.insert((workspace, group, x, y)) {
                return Err(LayoutError::NoSpace);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
