use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use thiserror::Error;

mod drop_plan;
mod folder;
pub mod sync;
mod target;
mod undo;
pub use drop_plan::{DropItem, DropPlacement, DropRow, DropStatus};
pub use folder::DisplayMode;
pub use target::{PinCandidate, PinResult, Target, display_title, shell_app_path};
pub use undo::{Undo, UndoInfo, UndoKind};

/// Version 4 gave groups a display mode: an area, or a folder holding a list.
pub const SCHEMA_VERSION: u32 = 4;
pub const OPEN_CAPABILITY: &str = "open_quick_panel";
pub const CHORD_ID: &str = "quick_panel";
const MAX_COLUMNS: u32 = 128;
const MAX_ROWS: u32 = 512;
const MAX_REVISION: u64 = (1 << 53) - 1;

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
    Grid { group: Option<u32>, x: u32, y: u32 },
    Dock { index: usize },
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
    pub title: String,
    pub rect: Rect,
    /// Groups saved before folders existed are expanded areas.
    #[serde(default)]
    pub display_mode: DisplayMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Layout {
    pub schema_version: u32,
    pub revision: u64,
    pub locked: bool,
    pub columns: u32,
    pub rows: u32,
    pub groups: Vec<Group>,
    pub cards: Vec<Card>,
    pub bindings: HashMap<u32, Target>,
    #[serde(default, skip_serializing_if = "sync::LocalSync::is_empty")]
    pub sync: sync::LocalSync,
    next_id: u32,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            revision: 0,
            locked: false,
            columns: 12,
            rows: 6,
            groups: Vec::new(),
            cards: Vec::new(),
            bindings: HashMap::new(),
            sync: sync::LocalSync::default(),
            next_id: 1,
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
    CreateGroup {
        title: String,
        rect: Rect,
    },
    SetGroupRect {
        id: u32,
        rect: Rect,
    },
    /// Gather existing cards into a new folder, in the given order.
    CreateFolder {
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
    Dissolve {
        id: u32,
        placements: HashMap<u32, Place>,
    },
}

impl Layout {
    /// One past the largest identity handed out. Identities never come back.
    pub fn next_id(&self) -> u32 {
        self.next_id
    }

    pub fn validate(&self) -> Result<(), LayoutError> {
        if self.schema_version != SCHEMA_VERSION
            || self.revision > MAX_REVISION
            || !(12..=MAX_COLUMNS).contains(&self.columns)
            || !(6..=MAX_ROWS).contains(&self.rows)
            || self.next_id == 0
            || !self.sync.valid(self.next_id)
            || self.bindings.len() > self.cards.len()
        {
            return Err(LayoutError::Invalid);
        }
        let valid_id = |id| id > 0 && id < self.next_id;
        let mut ids = std::collections::HashSet::new();
        let mut groups = HashMap::new();
        let mut cells = std::collections::HashSet::new();
        let mut dock = std::collections::HashSet::new();
        // Positions taken in each folder. They have to add up to a dense list.
        let mut positions: HashMap<u32, Vec<u32>> = HashMap::new();
        for group in &self.groups {
            let rect = group.rect;
            // A folder is exactly as large as its mode. An area needs a
            // heading row and at least one row below it.
            let shaped = group
                .display_mode
                .size()
                .map_or(rect.h >= 2, |size| (rect.w, rect.h) == size);
            if !valid_id(group.id)
                || !ids.insert(group.id)
                || !valid_title(&group.title)
                || !shaped
                || !rect.fits(self.columns, self.rows)
            {
                return Err(LayoutError::Invalid);
            }
            groups.insert(group.id, (rect, group.display_mode));
            occupy(&mut cells, None, rect)?;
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
                Place::Grid { group, x, y } => {
                    let (w, h) = match group {
                        Some(id) => {
                            let (rect, mode) = groups.get(&id).ok_or(LayoutError::NoSpace)?;
                            if mode.folded() {
                                if y != 0 {
                                    return Err(LayoutError::Invalid);
                                }
                                positions.entry(id).or_default().push(x);
                                continue;
                            }
                            (rect.w, rect.h - 1)
                        }
                        None => (self.columns, self.rows),
                    };
                    let rect = card.span.rect(x, y);
                    if !rect.fits(w, h) {
                        return Err(LayoutError::NoSpace);
                    }
                    occupy(&mut cells, group, rect)?;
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
            .any(|(id, (_, mode))| mode.folded() && !positions.contains_key(id))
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
        next.sync.ids.extend(self.sync.ids.clone());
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
                next.remember_shared_target(id);
                if let Some(shared) = next.sync.targets.get_mut(&id) {
                    shared.pending = false;
                }
                next.bindings
                    .insert(id, target.ok_or(LayoutError::InvalidTarget)?);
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
                if let Some(group) = next.groups.iter_mut().find(|g| g.id == id) {
                    group.title = title;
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
            Edit::CreateGroup { title, rect } => {
                let id = next.allocate()?;
                next.groups.push(Group {
                    id,
                    title,
                    rect,
                    display_mode: DisplayMode::Expanded,
                });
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
                title,
                mode,
                rect,
                members,
            } => {
                if !mode.folded() || members.is_empty() {
                    return Err(LayoutError::Invalid);
                }
                let unique: std::collections::HashSet<_> = members.iter().collect();
                if unique.len() != members.len() {
                    return Err(LayoutError::Invalid);
                }
                let id = next.allocate()?;
                next.groups.push(Group {
                    id,
                    title,
                    rect,
                    display_mode: mode,
                });
                for (x, member) in members.into_iter().enumerate() {
                    next.move_card(
                        member,
                        Place::Grid {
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
                    if mode.folded() {
                        if order.is_empty() {
                            return Err(LayoutError::Invalid);
                        }
                        // From here on the members are a list, so say so
                        // before giving them their positions.
                        next.groups
                            .iter_mut()
                            .find(|g| g.id == id)
                            .ok_or(LayoutError::Invalid)?
                            .display_mode = mode;
                        next.write_order(id, &order);
                    } else {
                        next.expand(id, &order, rect)?;
                    }
                }
                let group = next
                    .groups
                    .iter_mut()
                    .find(|g| g.id == id)
                    .ok_or(LayoutError::Invalid)?;
                group.rect = rect;
                group.display_mode = mode;
                Some(id)
            }
            Edit::Dissolve { id, placements } => {
                let index = next
                    .groups
                    .iter()
                    .position(|g| g.id == id)
                    .ok_or(LayoutError::Invalid)?;
                next.groups.remove(index);
                let mut updated = 0;
                for card in &mut next.cards {
                    if matches!(card.place, Place::Grid { group: Some(group), .. } if group == id) {
                        let place = *placements.get(&card.id).ok_or(LayoutError::Invalid)?;
                        if !matches!(place, Place::Grid { group: None, .. }) {
                            return Err(LayoutError::Invalid);
                        }
                        card.place = place;
                        updated += 1;
                    }
                }
                if updated != placements.len() {
                    return Err(LayoutError::Invalid);
                }
                None
            }
        };
        next.finish_edit()?;
        Ok((next, focus))
    }

    fn add_card(
        &mut self,
        target: Target,
        title: String,
        place: Place,
        duplicate: bool,
    ) -> Result<u32, LayoutError> {
        if !duplicate && self.bindings.values().any(|existing| existing == &target) {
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
        let group_rects = self.groups.iter().map(|group| group.rect);
        let card_rects = self.cards.iter().filter_map(|card| match card.place {
            Place::Grid { group: None, x, y } => Some(card.span.rect(x, y)),
            _ => None,
        });
        for rect in group_rects.chain(card_rects) {
            self.columns = self
                .columns
                .max(rect.x.saturating_add(rect.w).min(MAX_COLUMNS));
            self.rows = self.rows.max(rect.y.saturating_add(rect.h).min(MAX_ROWS));
        }
    }

    fn allocate(&mut self) -> Result<u32, LayoutError> {
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or(LayoutError::Invalid)?;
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

    fn move_card(&mut self, id: u32, mut place: Place) -> Result<(), LayoutError> {
        if let Place::Grid {
            group: Some(group), ..
        } = place
            && self.group(group).is_none()
        {
            return Err(LayoutError::NoSpace);
        }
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
        if let Place::Grid { group, x, y } = place
            && cell
            && matches!(before, Place::Grid { .. })
            && card.span.rect(x, y).fits(MAX_COLUMNS, MAX_ROWS)
        {
            let mut collisions = self.cards.iter_mut().filter(|other| {
                matches!(other.place, Place::Grid { group: g, x: ox, y: oy }
                    if g == group && other.span.rect(ox, oy).overlaps(card.span.rect(x, y)))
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

fn valid_title(title: &str) -> bool {
    !title.trim().is_empty() && title.chars().count() <= 128 && !title.chars().any(char::is_control)
}

fn occupy(
    cells: &mut std::collections::HashSet<(Option<u32>, u32, u32)>,
    group: Option<u32>,
    rect: Rect,
) -> Result<(), LayoutError> {
    for y in rect.y..rect.y + rect.h {
        for x in rect.x..rect.x + rect.w {
            if !cells.insert((group, x, y)) {
                return Err(LayoutError::NoSpace);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
