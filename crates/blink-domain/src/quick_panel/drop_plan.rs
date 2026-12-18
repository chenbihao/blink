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
    pub fn first_visible_grid_place(&self, workspace: u32, viewport: Rect) -> Option<Place> {
        let workspace = self.resolve_workspace(workspace).ok()?;
        self.free_grid_places(workspace, viewport, None, viewport.x, viewport.y, 1)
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
        let anchor = self.normalize_place(anchor)?;
        let mut positions = match anchor {
            Place::Dock { index } if index <= self.dock_len() => (index..index + items.len())
                .map(|index| Place::Dock { index })
                .collect(),
            Place::Dock { .. } => return Err(LayoutError::NoSpace),
            Place::Grid {
                workspace,
                group,
                x,
                y,
            } => self.free_grid_places(workspace, viewport, group, x, y, items.len())?,
        };
        let mut seen: HashSet<_> = match anchor {
            Place::Grid { workspace, .. } => self
                .cards
                .iter()
                .filter_map(|card| match card.place {
                    Place::Grid { workspace: ws, .. } if ws == workspace => {
                        self.bindings.get(&card.id).cloned()
                    }
                    _ => None,
                })
                .collect(),
            Place::Dock { .. } => self
                .cards
                .iter()
                .filter_map(|card| match card.place {
                    Place::Dock { .. } => self.bindings.get(&card.id).cloned(),
                    _ => None,
                })
                .collect(),
        };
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
                    row.existing = self.find_duplicate_for_place(anchor, &target);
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
        workspace: u32,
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
                    .map(|x| Place::Grid {
                        workspace: target.workspace,
                        group: Some(group),
                        x,
                        y: 0,
                    })
                    .collect());
            }
            let rect = target.rect;
            Rect {
                x: 0,
                y: 0,
                w: rect.w,
                // An area's whole rect is cells: the heading is drawn inside
                // the first row, so the last row is a place to drop too.
                h: rect.h,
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
            Place::Grid {
                workspace: ws,
                group: owner,
                x,
                y,
            } if ws == workspace && owner == group => Some(card.span.rect(x, y)),
            _ => None,
        });
        let group_rects = self
            .groups
            .iter()
            .filter(|g| group.is_none() && g.workspace == workspace)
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
                        workspace,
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
