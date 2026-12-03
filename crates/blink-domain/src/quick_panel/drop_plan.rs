use std::collections::{HashSet, VecDeque};

use serde::Serialize;

use super::{Layout, LayoutError, MAX_COLUMNS, MAX_ROWS, Place, Rect, Target};

pub struct DropItem {
    pub source: String,
    pub resolution: Option<(Target, String)>,
}

#[derive(Clone)]
pub struct DropPlacement {
    pub place: Place,
    target: Target,
    title: String,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DropStatus {
    Ready,
    Duplicate,
    InvalidTarget,
    NoSpace,
}

#[derive(Serialize)]
pub struct DropRow {
    pub source: String,
    pub title: Option<String>,
    pub status: DropStatus,
    pub place: Option<Place>,
    /// The card that already holds this target.
    pub existing: Option<u32>,
    #[serde(skip)]
    pub placement: Option<DropPlacement>,
}

impl Layout {
    pub fn first_visible_grid_place(&self, viewport: Rect) -> Option<Place> {
        self.free_grid_places(viewport, None, viewport.x, viewport.y, 1)
            .ok()?
            .pop_front()
    }

    pub fn plan_drop(
        &self,
        viewport: Rect,
        anchor: Place,
        items: Vec<DropItem>,
    ) -> Result<Vec<DropRow>, LayoutError> {
        if self.locked {
            return Err(LayoutError::Locked);
        }
        let mut positions = match anchor {
            Place::Dock { index } if index <= self.dock_len() => (index..index + items.len())
                .map(|index| Place::Dock { index })
                .collect(),
            Place::Dock { .. } => return Err(LayoutError::NoSpace),
            Place::Grid { group, x, y } => {
                self.free_grid_places(viewport, group, x, y, items.len())?
            }
        };
        let mut seen: HashSet<_> = self.bindings.values().cloned().collect();
        let mut duplicates = Vec::new();
        let mut rows = Vec::with_capacity(items.len());
        for (index, item) in items.into_iter().enumerate() {
            let mut row = DropRow {
                source: item.source,
                title: None,
                status: DropStatus::InvalidTarget,
                place: None,
                existing: None,
                placement: None,
            };
            if let Some((target, title)) = item.resolution {
                row.title = Some(title.clone());
                if !seen.insert(target.clone()) {
                    row.status = DropStatus::Duplicate;
                    row.existing = self
                        .bindings
                        .iter()
                        .find_map(|(id, binding)| (binding == &target).then_some(*id));
                    duplicates.push((index, target, title));
                } else if let Some(place) = positions.pop_front() {
                    row.status = DropStatus::Ready;
                    row.place = Some(place);
                    row.placement = Some(DropPlacement {
                        place,
                        target,
                        title,
                    });
                } else {
                    row.status = DropStatus::NoSpace;
                }
            }
            rows.push(row);
        }
        // A duplicate is only added on request. Its cell follows the ready rows,
        // so their preview never moves.
        for (index, target, title) in duplicates {
            if let Some(place) = positions.pop_front() {
                rows[index].place = Some(place);
                rows[index].placement = Some(DropPlacement {
                    place,
                    target,
                    title,
                });
            }
        }
        Ok(rows)
    }

    fn free_grid_places(
        &self,
        viewport: Rect,
        group: Option<u32>,
        x: u32,
        y: u32,
        limit: usize,
    ) -> Result<VecDeque<Place>, LayoutError> {
        let area = if let Some(group) = group {
            let target = self
                .groups
                .iter()
                .find(|g| g.id == group)
                .ok_or(LayoutError::Invalid)?;
            if target.display_mode.folded() {
                // A folder holds a list, so every row simply takes the next position.
                let taken = self.members(group).len();
                if y != 0 || x > taken as u32 {
                    return Err(LayoutError::NoSpace);
                }
                return Ok((x..x.saturating_add(limit as u32))
                    .map(|x| Place::Grid { group: Some(group), x, y: 0 })
                    .collect());
            }
            let rect = target.rect;
            Rect {
                x: 0,
                y: 0,
                w: rect.w,
                h: rect.h - 1,
            }
        } else {
            viewport
        };
        let end_x = area.x.saturating_add(area.w).min(MAX_COLUMNS);
        let end_y = area.y.saturating_add(area.h).min(MAX_ROWS);
        if !(area.x..end_x).contains(&x) || !(area.y..end_y).contains(&y) {
            return Err(LayoutError::NoSpace);
        }
        if limit == 0 {
            return Ok(VecDeque::new());
        }
        let mut occupied = HashSet::new();
        let rects = self.cards.iter().filter_map(|card| match card.place {
            Place::Grid { group: owner, x, y } if owner == group => Some(card.span.rect(x, y)),
            _ => None,
        });
        let group_rects = self
            .groups
            .iter()
            .filter(|_| group.is_none())
            .map(|g| g.rect);
        for rect in rects.chain(group_rects) {
            for dy in rect.y..rect.y + rect.h {
                for dx in rect.x..rect.x + rect.w {
                    occupied.insert((dx, dy));
                }
            }
        }
        let mut places = VecDeque::new();
        for row in y..end_y {
            let start = if row == y { x } else { area.x };
            for column in start..end_x {
                if !occupied.contains(&(column, row)) {
                    places.push_back(Place::Grid {
                        group,
                        x: column,
                        y: row,
                    });
                    if places.len() == limit {
                        return Ok(places);
                    }
                }
            }
        }
        Ok(places)
    }

    /// `allow_duplicates` adds the rows planned as duplicates, which is the
    /// user's explicit "add anyway".
    pub fn commit_drop(
        &self,
        revision: u64,
        placements: Vec<DropPlacement>,
        anchor: Place,
        allow_duplicates: bool,
    ) -> Result<(Self, u32), LayoutError> {
        if self.revision != revision {
            return Err(LayoutError::Conflict);
        }
        if self.locked {
            return Err(LayoutError::Locked);
        }
        let mut next = self.clone();
        let mut focus = None;
        for (offset, item) in placements.into_iter().enumerate() {
            // When unchecked rows are omitted, the chosen Dock entries still
            // insert together and in their original source order.
            let place = match anchor {
                Place::Dock { index } => Place::Dock {
                    index: index + offset,
                },
                _ => item.place,
            };
            let id = next.add_card(item.target, item.title, place, allow_duplicates)?;
            focus.get_or_insert(id);
        }
        next.finish_edit()?;
        Ok((next, focus.ok_or(LayoutError::Invalid)?))
    }
}
