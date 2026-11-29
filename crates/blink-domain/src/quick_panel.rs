use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use thiserror::Error;

pub const SCHEMA_VERSION: u32 = 1;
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    Application { path: String },
    File { path: String },
    Directory { path: String },
}

impl Target {
    pub fn path(&self) -> &str {
        match self {
            Self::Application { path } | Self::File { path } | Self::Directory { path } => path,
        }
    }

    pub fn from_path(path: &std::path::Path) -> Result<Self, LayoutError> {
        let value = path
            .to_str()
            .filter(|_| path.is_absolute())
            .ok_or(LayoutError::Invalid)?;
        let path = value.to_owned();
        let metadata = std::fs::metadata(&path).map_err(|_| LayoutError::InvalidTarget)?;
        if metadata.is_dir() {
            Ok(Self::Directory { path })
        } else if metadata.is_file() {
            let extension = std::path::Path::new(&path)
                .extension()
                .and_then(|e| e.to_str());
            if extension
                .is_some_and(|ext| ["exe", "lnk"].iter().any(|e| ext.eq_ignore_ascii_case(e)))
            {
                Ok(Self::Application { path })
            } else {
                Ok(Self::File { path })
            }
        } else {
            Err(LayoutError::InvalidTarget)
        }
    }

    fn valid(&self) -> bool {
        std::path::Path::new(self.path()).is_absolute() && !self.path().contains('\0')
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Place {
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Removed {
    pub card: Card,
    pub target: Target,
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
    pub removed: Option<Removed>,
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
            removed: None,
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
    Undo {
        place: Option<Place>,
    },
    CreateGroup {
        title: String,
        rect: Rect,
    },
    SetGroupRect {
        id: u32,
        rect: Rect,
    },
    Dissolve {
        id: u32,
        placements: HashMap<u32, Place>,
    },
}

impl Layout {
    pub fn validate(&self) -> Result<(), LayoutError> {
        if self.schema_version != SCHEMA_VERSION
            || self.revision > MAX_REVISION
            || !(12..=MAX_COLUMNS).contains(&self.columns)
            || !(6..=MAX_ROWS).contains(&self.rows)
            || self.next_id == 0
            || self.bindings.len() != self.cards.len()
        {
            return Err(LayoutError::Invalid);
        }
        let valid_id = |id| id > 0 && id < self.next_id;
        let mut ids = std::collections::HashSet::new();
        let mut groups = HashMap::new();
        let mut cells = std::collections::HashSet::new();
        let mut dock = std::collections::HashSet::new();
        for group in &self.groups {
            let rect = group.rect;
            if !valid_id(group.id)
                || !ids.insert(group.id)
                || !valid_title(&group.title)
                || rect.h < 2
                || !rect.fits(self.columns, self.rows)
            {
                return Err(LayoutError::Invalid);
            }
            groups.insert(group.id, rect);
            occupy(&mut cells, None, rect)?;
        }
        for card in &self.cards {
            if !valid_id(card.id)
                || !ids.insert(card.id)
                || !valid_title(&card.title)
                || !card.span.valid()
                || !self.bindings.get(&card.id).is_some_and(Target::valid)
            {
                return Err(LayoutError::Invalid);
            }
            match card.place {
                Place::Dock { index } if dock.insert(index) => {}
                Place::Dock { .. } => return Err(LayoutError::NoSpace),
                Place::Grid { group, x, y } => {
                    let (w, h) = match group {
                        Some(id) => {
                            let rect = groups.get(&id).ok_or(LayoutError::NoSpace)?;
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
        if !(0..dock.len()).all(|i| dock.contains(&i)) {
            return Err(LayoutError::Invalid);
        }
        if let Some(removed) = &self.removed
            && (!valid_id(removed.card.id)
                || ids.contains(&removed.card.id)
                || !valid_title(&removed.card.title)
                || !removed.card.span.valid()
                || !removed.target.valid())
        {
            return Err(LayoutError::Invalid);
        }
        Ok(())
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
        if self.locked && !matches!(edit, Edit::Lock { .. } | Edit::Rebind { .. }) {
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
                if !duplicate && next.bindings.values().any(|existing| existing == &target) {
                    return Err(LayoutError::Duplicate);
                }
                let id = next.allocate()?;
                let place = next.insert_place(place)?;
                next.cards.push(Card {
                    id,
                    title,
                    span: Span::SINGLE,
                    place,
                });
                next.bindings.insert(id, target);
                Some(id)
            }
            Edit::Rebind { id, .. } => {
                next.card_mut(id)?;
                next.bindings
                    .insert(id, target.ok_or(LayoutError::InvalidTarget)?);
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
                let target = next.bindings.remove(&id).ok_or(LayoutError::Invalid)?;
                next.removed = Some(Removed { card, target });
                None
            }
            Edit::Undo { place } => {
                let Removed { mut card, target } =
                    next.removed.take().ok_or(LayoutError::Invalid)?;
                let place = place.unwrap_or_else(|| match card.place {
                    Place::Dock { index } => Place::Dock {
                        index: index.min(next.dock_len()),
                    },
                    place => place,
                });
                card.place = next.insert_place(place)?;
                let id = card.id;
                next.cards.push(card);
                next.bindings.insert(id, target);
                Some(id)
            }
            Edit::CreateGroup { title, rect } => {
                let id = next.allocate()?;
                next.groups.push(Group { id, title, rect });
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
        next.include_occupied_cells();
        next.revision = next.revision.checked_add(1).ok_or(LayoutError::Invalid)?;
        next.validate()?;
        Ok((next, focus))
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

    fn insert_place(&mut self, place: Place) -> Result<Place, LayoutError> {
        if let Place::Dock { index } = place {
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
        }
        Ok(place)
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
        let index = self
            .cards
            .iter()
            .position(|c| c.id == id)
            .ok_or(LayoutError::Invalid)?;
        let mut card = self.cards.remove(index);
        let before = card.place;
        if let Place::Grid { group, x, y } = place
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
                other.place = before;
            }
        }
        if let (Place::Dock { index: old }, Place::Dock { index: new }) = (before, &mut place)
            && *new > old
        {
            *new -= 1;
        }
        self.close_dock_gap(before);
        card.place = self.insert_place(place)?;
        self.cards.insert(index, card);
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
