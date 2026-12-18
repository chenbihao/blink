//! Folders: groups whose members form one ordered list instead of a 2D area.

use serde::{Deserialize, Serialize};

use super::{Card, Layout, LayoutError, Place, Rect, Span, MAX_COLUMNS, MAX_ROWS};

/// How a group presents its members.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayMode {
    /// A titled area. Members keep their cells below the heading.
    #[default]
    Expanded,
    /// A 2×2 folder. The first members open in place; the rest wait in a flyout.
    Large,
    /// A 1×1 folder that opens a flyout listing every member.
    Compact,
}

impl DisplayMode {
    /// Whether members are a list rather than cells.
    pub fn folded(self) -> bool {
        !matches!(self, Self::Expanded)
    }

    /// The only size a folded group can have, as `(width, height)` in cells.
    pub fn size(self) -> Option<(u32, u32)> {
        match self {
            Self::Large => Some((2, 2)),
            Self::Compact => Some((1, 1)),
            Self::Expanded => None,
        }
    }
}

/// Lay members out in order, row by row: each takes the first free position its
/// size fits in. For 1×1 members this is exactly row-major order, which makes
/// it the mapping between a folder's list and an expanded group's cells.
pub fn stream<T: Clone + Eq>(
    members: &[(T, Span)],
    (w, h): (u32, u32),
) -> Option<Vec<(T, u32, u32)>> {
    if w == 0 || h == 0 || w > MAX_COLUMNS || h > MAX_ROWS {
        return None;
    }
    let (w, h) = (w as usize, h as usize);
    let mut free = vec![true; w * h];
    let mut placed = Vec::with_capacity(members.len());
    for (id, span) in members {
        let (sw, sh) = (span.w as usize, span.h as usize);
        let fits = |x: usize, y: usize| {
            (y..y + sh).all(|dy| (x..x + sw).all(|dx| free[dy * w + dx]))
        };
        // The last row and column a member of this size can start at.
        let (last_y, last_x) = (h.checked_sub(sh)?, w.checked_sub(sw)?);
        let found = (0..=last_y)
            .flat_map(|y| (0..=last_x).map(move |x| (x, y)))
            .find(|&(x, y)| fits(x, y));
        let (x, y) = found?;
        for dy in y..y + sh {
            free[dy * w + x..dy * w + x + sw].fill(false);
        }
        placed.push((id.clone(), x as u32, y as u32));
    }
    Some(placed)
}

impl Layout {
    pub(super) fn group(&self, id: u32) -> Option<&super::Group> {
        self.groups.iter().find(|group| group.id == id)
    }

    pub(super) fn is_folded(&self, group: Option<u32>) -> bool {
        group.is_some_and(|id| self.group(id).is_some_and(|g| g.display_mode.folded()))
    }

    /// Whether a group is a folder, whose members form a list.
    pub fn is_folder(&self, group: u32) -> bool {
        self.is_folded(Some(group))
    }

    /// Members of a group in the order it shows them: a folder by position, an
    /// expanded group row by row.
    pub fn members(&self, group: u32) -> Vec<&Card> {
        let folded = self.is_folded(Some(group));
        let mut members: Vec<_> = self
            .cards
            .iter()
            .filter(|card| matches!(card.place, Place::Grid { group: Some(owner), .. } if owner == group))
            .collect();
        members.sort_by_key(|card| match card.place {
            Place::Grid { x, .. } if folded => (0, x),
            Place::Grid { x, y, .. } => (y, x),
            _ => (0, 0),
        });
        members
    }

    /// A folder's members, by position.
    pub(super) fn order(&self, group: u32) -> Vec<u32> {
        self.members(group).iter().map(|card| card.id).collect()
    }

    /// Write a folder's member list back onto its cards. Other groups keep
    /// their cells.
    pub(super) fn write_order(&mut self, group: u32, order: &[u32]) {
        let Some(ws) = self.group(group).filter(|g| g.display_mode.folded()).map(|g| g.workspace) else {
            return;
        };
        for card in &mut self.cards {
            if matches!(card.place, Place::Grid { group: Some(owner), .. } if owner == group)
                && let Some(x) = order.iter().position(|id| *id == card.id)
            {
                card.place = Place::Grid {
                    workspace: ws,
                    group: Some(group),
                    x: x as u32,
                    y: 0,
                };
            }
        }
    }

    /// Close the gap a departing member leaves in a folder.
    pub(super) fn compact(&mut self, group: u32) {
        let order = self.order(group);
        self.write_order(group, &order);
    }

    /// A folder with nothing left in it goes away.
    pub(super) fn drop_empty_folder(&mut self, group: u32) {
        if self.is_folded(Some(group)) && self.order(group).is_empty() {
            self.groups.retain(|item| item.id != group);
        }
    }

    /// Move a group's members into the cells of an expanded body, keeping
    /// their order. The whole rect is cells, so even a 1ￗ1 body holds one
    /// member.
    pub(super) fn expand(&mut self, group: u32, order: &[u32], rect: super::Rect) -> Result<(), super::LayoutError> {
        use super::LayoutError;
        if !rect.fits(MAX_COLUMNS, MAX_ROWS) {
            return Err(LayoutError::NoSpace);
        }
        let members = order
            .iter()
            .map(|id| {
                self.cards
                    .iter()
                    .find(|card| card.id == *id)
                    .map(|card| (*id, card.span))
                    .ok_or(LayoutError::Invalid)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let workspace = self.group(group).ok_or(LayoutError::Invalid)?.workspace;
        let placed = stream(&members, (rect.w, rect.h)).ok_or(LayoutError::NoSpace)?;
        for (id, x, y) in placed {
            self.card_mut(id)?.place = Place::Grid {
                workspace,
                group: Some(group),
                x,
                y,
            };
        }
        Ok(())
    }

    /// Remove a group and place every member on the grid in one edit.
    ///
    /// An expanded group's members keep the cells they occupied (converted to
    /// workspace coordinates). A folder's members stream out from where it
    /// stood: largest first, then by manual list order, each at its own size,
    /// nearest first by Manhattan distance from the folder's top-left.
    ///
    /// The group's original area is freed before placing members, so a folder
    /// can reclaim its own space. The workspace grows downward as needed to
    /// fit members, up to MAX_ROWS. On failure the layout is left untouched
    /// and the undo stack is not polluted.
    pub(super) fn dissolve_group(&mut self, id: u32) -> Result<Option<u32>, super::LayoutError> {
        use super::LayoutError;
        let group = self.group(id).ok_or(LayoutError::Invalid)?;
        let group_ws = group.workspace;
        let is_folded = group.display_mode.folded();
        let group_rect = group.rect;

        // Collect members in placement order: largest first, then manual list
        // order for folders (which is the list position).
        let mut members: Vec<(u32, Span)> = self
            .members(id)
            .into_iter()
            .map(|card| (card.id, card.span))
            .collect();
        if !is_folded {
            // Expanded: members keep their relative cells; no reordering needed.
            // (members() already returns row-major for expanded groups.)
        } else {
            // Folder: largest first, then by list order (stable sort keeps order).
            members.sort_by_key(|(_, span)| std::cmp::Reverse(span.w * span.h));
        }

        // Remove the group from the layout so its area is free.
        self.groups.retain(|g| g.id != id);

        // Build the occupied set for the workspace, excluding the group's
        // members (which are about to move) but including everything else.
        let mut occupied: std::collections::HashSet<(u32, u32)> = std::collections::HashSet::new();
        for card in &self.cards {
            // The group's own members are heading for new cells, so their old
            // list positions are not occupied for this pass.
            if let Place::Grid { group: Some(owner), .. } = card.place
                && owner == id
            {
                continue;
            }
            if let Place::Grid {
                workspace: ws,
                group: None,
                x,
                y,
            } = card.place
                && ws == group_ws
            {
                let rect = card.span.rect(x, y);
                for dy in rect.y..rect.y + rect.h {
                    for dx in rect.x..rect.x + rect.w {
                        occupied.insert((dx, dy));
                    }
                }
            }
        }
        // Other groups in the same workspace still occupy their cells.
        for other in &self.groups {
            if other.workspace == group_ws {
                for dy in other.rect.y..other.rect.y + other.rect.h {
                    for dx in other.rect.x..other.rect.x + other.rect.w {
                        occupied.insert((dx, dy));
                    }
                }
            }
        }

        // Place each member. For expanded groups, convert relative → workspace
        // coordinates. For folders, find the nearest free rect.
        let mut placements: Vec<(u32, Place)> = Vec::with_capacity(members.len());
        for (card_id, span) in &members {
            let place = if !is_folded {
                // Expanded: group.x + card.x, group.y + card.y — the group's
                // whole rect is cells, so the heading adds no offset.
                let card = self.cards.iter().find(|c| c.id == *card_id).unwrap();
                let Place::Grid { x, y, .. } = card.place else {
                    return Err(LayoutError::Invalid);
                };
                let wx = group_rect.x + x;
                let wy = group_rect.y + y;
                let rect = span.rect(wx, wy);
                // Check the rect is free (it should be, since we freed the group).
                let mut free = true;
                for dy in rect.y..rect.y + rect.h {
                    for dx in rect.x..rect.x + rect.w {
                        if occupied.contains(&(dx, dy)) {
                            free = false;
                            break;
                        }
                    }
                    if !free { break; }
                }
                if !free {
                    // The original cell is occupied by something else; fall back
                    // to nearest free rect.
                    let fallback = self.find_nearest_free_rect(
                        group_ws, *span, group_rect.x, group_rect.y, &occupied,
                    )?;
                    for dy in fallback.y..fallback.y + fallback.h {
                        for dx in fallback.x..fallback.x + fallback.w {
                            occupied.insert((dx, dy));
                        }
                    }
                    Place::Grid { workspace: group_ws, group: None, x: fallback.x, y: fallback.y }
                } else {
                    for dy in rect.y..rect.y + rect.h {
                        for dx in rect.x..rect.x + rect.w {
                            occupied.insert((dx, dy));
                        }
                    }
                    Place::Grid { workspace: group_ws, group: None, x: wx, y: wy }
                }
            } else {
                // Folder: find nearest free rect by Manhattan distance from
                // the folder's top-left, preferring the folder's own area.
                let rect = self.find_nearest_free_rect(
                    group_ws, *span, group_rect.x, group_rect.y, &occupied,
                )?;
                for dy in rect.y..rect.y + rect.h {
                    for dx in rect.x..rect.x + rect.w {
                        occupied.insert((dx, dy));
                    }
                }
                Place::Grid { workspace: group_ws, group: None, x: rect.x, y: rect.y }
            };
            placements.push((*card_id, place));
        }

        // Apply placements and return focus on the first member.
        let mut focus = None;
        for (card_id, place) in placements {
            if let Some(card) = self.cards.iter_mut().find(|c| c.id == card_id) {
                card.place = place;
                focus.get_or_insert(card_id);
            }
        }

        Ok(focus)
    }

    /// Find the nearest free rect of size (w, h) in `workspace`, scanning by
    /// Manhattan distance from `(origin_x, origin_y)`, preferring the origin's
    /// own area first. The workspace grows downward as needed, up to MAX_ROWS.
    fn find_nearest_free_rect(
        &self,
        workspace: u32,
        span: Span,
        origin_x: u32,
        origin_y: u32,
        occupied: &std::collections::HashSet<(u32, u32)>,
    ) -> Result<Rect, LayoutError> {
        let ws = self.workspace(workspace).ok_or(LayoutError::Invalid)?;
        let w = span.w;
        let h = span.h;
        if w == 0 || h == 0 || w > MAX_COLUMNS || h > MAX_ROWS {
            return Err(LayoutError::NoSpace);
        }

        // The search area: from column 0 to ws.columns, rows grow as needed.
        // Start from the workspace's current rows and extend downward.
        let max_x = ws.columns.saturating_sub(w).min(MAX_COLUMNS);
        // Rows: start from 0, extend to MAX_ROWS if needed.
        let max_y = MAX_ROWS.saturating_sub(h);

        // Try positions in order of Manhattan distance from origin.
        // Group candidates by distance, process from near to far.
        // Within the same distance, prefer rows before columns (row-first).
        // The origin's own area is tried first (distance 0).
        let mut best: Option<(u32, Rect)> = None; // (distance, rect)
        for y in 0..=max_y {
            for x in 0..=max_x {
                let rect = Rect { x, y, w, h };
                // Check if the rect is free.
                let free = (y..y + h).all(|dy| (x..x + w).all(|dx| !occupied.contains(&(dx, dy))));
                if !free {
                    continue;
                }
                let dist = (x.abs_diff(origin_x)).saturating_add(y.abs_diff(origin_y));
                match best {
                    None => best = Some((dist, rect)),
                    Some((bd, _)) if dist < bd => best = Some((dist, rect)),
                    Some((bd, br)) if dist == bd => {
                        // Same distance: prefer row-first (smaller y first, then smaller x).
                        if y < br.y || (y == br.y && x < br.x) {
                            best = Some((dist, rect));
                        }
                    }
                    _ => {}
                }
            }
        }
        best.map(|(_, rect)| rect).ok_or(LayoutError::NoSpace)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(w: u32, h: u32) -> Span {
        Span { w, h }
    }

    #[test]
    fn single_cells_fill_row_by_row_and_larger_ones_take_the_first_gap_that_fits() {
        let singles: Vec<_> = (0..5).map(|id| (id, span(1, 1))).collect();
        assert_eq!(
            stream(&singles, (2, 3)).unwrap(),
            vec![(0, 0, 0), (1, 1, 0), (2, 0, 1), (3, 1, 1), (4, 0, 2)]
        );
        assert_eq!(stream(&singles, (2, 2)), None);
        // The wide card skips the first column, which only has one cell free.
        assert_eq!(
            stream(&[(1, span(1, 1)), (2, span(2, 1)), (3, span(1, 1))], (3, 2)).unwrap(),
            vec![(1, 0, 0), (2, 1, 0), (3, 0, 1)]
        );
        assert_eq!(stream(&[(1, span(2, 2))], (2, 1)), None);
        assert_eq!(stream(&singles, (0, 3)), None);
    }
}
