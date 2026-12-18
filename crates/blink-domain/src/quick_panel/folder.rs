//! Folders: groups whose members form one ordered list instead of a 2D area.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::{Card, Layout, LayoutError, Place, Rect, Span, MAX_COLUMNS, MAX_ROWS};

/// Local-only memory of an expanded group's shape and its members' relative
/// cells `(x, y)` right before it was folded. Never synced; the origin is
/// always the folder's current top-left cell when expanded again.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExpandedMemory {
    pub w: u32,
    pub h: u32,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub cells: HashMap<u32, (u32, u32)>,
}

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

/// Lay out `members` (in hand order) using `memory` when available, keeping
/// every remembered member on its original relative cell and preserving holes.
///
/// With `memory`:
/// 1. Restores members still present in `memory.cells` to their exact relative
///    `(x, y)` inside `(mem.w, mem.h)` (skipping any that no longer fit).
/// 2. Places remaining members (added while folded, or conflicting) into the
///    first free cell in row-major order.
/// 3. When a member still needs more room, grows downward at the current width
///    first, widening only if the member cannot fit within `max_w`/`max_h` —
///    never compacting already-placed members or erasing holes.
///
/// Without `memory`: chooses a near-square width at least as wide as the
/// widest member and streams in hand order.
pub fn plan_expand(
    members: &[(u32, Span)],
    memory: Option<&ExpandedMemory>,
    max_w: u32,
    max_h: u32,
) -> Option<(u32, u32, Vec<(u32, u32, u32)>)> {
    if members.is_empty() || max_w == 0 || max_h == 0 {
        return None;
    }
    let widest = members.iter().map(|(_, span)| span.w).max()?.max(1);
    let tallest = members.iter().map(|(_, span)| span.h).max()?.max(1);
    if widest > max_w || tallest > max_h {
        return None;
    }

    if let Some(mem) = memory.filter(|m| m.w > 0 && m.h > 0) {
        let mut w = mem.w.max(widest).min(max_w);
        let mut h = mem.h.max(tallest).min(max_h);
        let mut taken: HashSet<(u32, u32)> = HashSet::new();
        let mut placed: HashMap<u32, (u32, u32)> = HashMap::with_capacity(members.len());
        let mut deferred: Vec<(u32, Span)> = Vec::new();

        let fits_at = |taken: &HashSet<(u32, u32)>, x: u32, y: u32, span: Span| {
            (y..y + span.h).all(|dy| (x..x + span.w).all(|dx| !taken.contains(&(dx, dy))))
        };
        let occupy = |taken: &mut HashSet<(u32, u32)>, x: u32, y: u32, span: Span| {
            for dy in y..y + span.h {
                for dx in x..x + span.w {
                    taken.insert((dx, dy));
                }
            }
        };

        for &(id, span) in members {
            if let Some(&(mx, my)) = mem.cells.get(&id)
                && mx + span.w <= w
                && my + span.h <= h
                && fits_at(&taken, mx, my, span)
            {
                occupy(&mut taken, mx, my, span);
                placed.insert(id, (mx, my));
            } else {
                deferred.push((id, span));
            }
        }

        for (id, span) in deferred {
            let existing = (0..=h.saturating_sub(span.h))
                .flat_map(|y| (0..=w.saturating_sub(span.w)).map(move |x| (x, y)))
                .find(|&(x, y)| fits_at(&taken, x, y, span));
            if let Some((x, y)) = existing {
                occupy(&mut taken, x, y, span);
                placed.insert(id, (x, y));
                continue;
            }
            if span.w <= w {
                let grown = (0..=max_h.saturating_sub(span.h))
                    .flat_map(|y| (0..=w - span.w).map(move |x| (x, y)))
                    .find(|&(x, y)| fits_at(&taken, x, y, span));
                if let Some((x, y)) = grown {
                    h = h.max(y + span.h);
                    occupy(&mut taken, x, y, span);
                    placed.insert(id, (x, y));
                    continue;
                }
            }
            let target_w = w.max(span.w).min(max_w);
            let widened = (0..=max_h.saturating_sub(span.h))
                .flat_map(|y| (0..=target_w - span.w).map(move |x| (x, y)))
                .find(|&(x, y)| fits_at(&taken, x, y, span));
            let (x, y) = widened?;
            w = w.max(target_w);
            h = h.max(y + span.h);
            occupy(&mut taken, x, y, span);
            placed.insert(id, (x, y));
        }

        let ordered = members
            .iter()
            .map(|(id, _)| {
                let (x, y) = placed[id];
                (*id, x, y)
            })
            .collect();
        return Some((w, h, ordered));
    }

    let near_square = (members.len() as f64).sqrt().ceil() as u32;
    let near_square = near_square.max(widest).min(6.min(max_w));
    let mut widths = Vec::new();
    for candidate in [near_square, widest, 1, 2, 3, 4, 6, 8, max_w] {
        let cw = candidate.min(max_w);
        if cw >= widest && !widths.contains(&cw) {
            widths.push(cw);
        }
    }
    for cw in widths {
        if let Some(placed) = stream(members, (cw, max_h)) {
            let rows = placed
                .iter()
                .zip(members.iter())
                .map(|((_, _, y), (_, span))| y.saturating_add(span.h))
                .max()
                .unwrap_or(1);
            if rows <= max_h {
                return Some((cw, rows, placed));
            }
        }
    }
    None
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

    /// Capture an expanded group's outer size and every member's relative cell
    /// before folding it to a 1×1 folder at its current top-left.
    pub(super) fn fold_expanded(&mut self, id: u32, order: &[u32]) -> Result<(), LayoutError> {
        let Some(group) = self.group(id) else {
            return Err(LayoutError::Invalid);
        };
        if group.display_mode != DisplayMode::Expanded || order.is_empty() {
            return Err(LayoutError::Invalid);
        }
        let (x, y, w, h) = (group.rect.x, group.rect.y, group.rect.w, group.rect.h);
        let cells: HashMap<u32, (u32, u32)> = self
            .cards
            .iter()
            .filter_map(|card| match card.place {
                Place::Grid { group: Some(owner), x, y, .. } if owner == id => Some((card.id, (x, y))),
                _ => None,
            })
            .collect();
        let group = self
            .groups
            .iter_mut()
            .find(|group| group.id == id)
            .ok_or(LayoutError::Invalid)?;
        group.last_expanded = Some(ExpandedMemory { w, h, cells });
        group.rect = Rect { x, y, w: 1, h: 1 };
        group.display_mode = DisplayMode::Compact;
        self.write_order(id, order);
        Ok(())
    }

    /// Expand a folded folder into an area, preserving remembered cells and
    /// holes whenever local memory exists. When `target` is `None`, the area is
    /// placed at the folder's current top-left and must stand free of other
    /// items in the same workspace.
    pub(super) fn expand_remembered(
        &mut self,
        id: u32,
        target: Option<Rect>,
    ) -> Result<(), LayoutError> {
        let Some(group) = self.group(id) else {
            return Err(LayoutError::Invalid);
        };
        if !group.display_mode.folded() {
            return Err(LayoutError::Invalid);
        }
        let workspace = group.workspace;
        let origin = group.rect;
        let memory = group.last_expanded.clone();
        let members: Vec<(u32, Span)> = self
            .order(id)
            .into_iter()
            .map(|card_id| {
                self.cards
                    .iter()
                    .find(|card| card.id == card_id)
                    .map(|card| (card.id, card.span))
                    .ok_or(LayoutError::Invalid)
            })
            .collect::<Result<Vec<_>, _>>()?;
        if members.is_empty() {
            return Err(LayoutError::Invalid);
        }
        let rect = match target {
            Some(rect) => {
                if !rect.fits(MAX_COLUMNS, MAX_ROWS) {
                    return Err(LayoutError::NoSpace);
                }
                rect
            }
            None => {
                let Some((w, h, _)) = plan_expand(&members, memory.as_ref(), MAX_COLUMNS, MAX_ROWS) else {
                    return Err(LayoutError::NoSpace);
                };
                let candidate = Rect { x: origin.x, y: origin.y, w, h };
                if !self.valid_group_rect(id, candidate) {
                    return Err(LayoutError::NoSpace);
                }
                candidate
            }
        };
        let placed = if let Some(mem) = memory.as_ref() {
            plan_expand(&members, Some(mem), rect.w, rect.h)
                .ok_or(LayoutError::NoSpace)?
                .2
        } else {
            stream(&members, (rect.w, rect.h)).ok_or(LayoutError::NoSpace)?
        };
        for (card_id, x, y) in placed {
            self.card_mut(card_id)?.place = Place::Grid {
                workspace,
                group: Some(id),
                x,
                y,
            };
        }
        let group = self
            .groups
            .iter_mut()
            .find(|group| group.id == id)
            .ok_or(LayoutError::Invalid)?;
        group.rect = rect;
        group.display_mode = DisplayMode::Expanded;
        group.last_expanded = None;
        Ok(())
    }

    /// The first rect of `w`×`h` that holds no group or loose card in
    /// `workspace`, reading row by row and growing rows downward as needed.
    /// Requires `w <= ws.columns` so callers moving items into an existing
    /// workspace respect its width.
    pub(super) fn first_free_rect(&self, workspace: u32, w: u32, h: u32) -> Option<Rect> {
        let ws = self.workspace(workspace)?;
        if w == 0 || h == 0 || w > ws.columns || h > MAX_ROWS {
            return None;
        }
        let mut occupied: HashSet<(u32, u32)> = HashSet::new();
        for group in self.groups.iter().filter(|group| group.workspace == workspace) {
            for dy in group.rect.y..group.rect.y + group.rect.h {
                for dx in group.rect.x..group.rect.x + group.rect.w {
                    occupied.insert((dx, dy));
                }
            }
        }
        for card in &self.cards {
            if let Place::Grid {
                workspace: card_ws,
                group: None,
                x,
                y,
            } = card.place
                && card_ws == workspace
            {
                let rect = card.span.rect(x, y);
                for dy in rect.y..rect.y + rect.h {
                    for dx in rect.x..rect.x + rect.w {
                        occupied.insert((dx, dy));
                    }
                }
            }
        }
        let max_x = ws.columns - w;
        let max_y = MAX_ROWS - h;
        for y in 0..=max_y {
            for x in 0..=max_x {
                if (y..y + h).all(|dy| (x..x + w).all(|dx| !occupied.contains(&(dx, dy)))) {
                    return Some(Rect { x, y, w, h });
                }
            }
        }
        None
    }

    /// Whether a rect stands free of everything but its own group in the same
    /// workspace: the members it will hold are laid out into it afterwards, so
    /// their list positions say nothing yet.
    pub(super) fn valid_group_rect(&self, id: u32, rect: Rect) -> bool {
        let Some(group) = self.group(id) else {
            return false;
        };
        let ws_id = group.workspace;
        if self.workspace(ws_id).is_none() || !rect.fits(MAX_COLUMNS, MAX_ROWS) {
            return false;
        }
        if self
            .groups
            .iter()
            .any(|other| other.id != id && other.workspace == ws_id && other.rect.overlaps(rect))
        {
            return false;
        }
        self.cards.iter().all(|card| match card.place {
            Place::Grid {
                workspace,
                group: None,
                x,
                y,
            } if workspace == ws_id => !card.span.rect(x, y).overlaps(rect),
            _ => true,
        })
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

    #[test]
    fn plan_expand_keeps_holes_and_grows_only_when_needed() {
        let mem = ExpandedMemory {
            w: 3,
            h: 3,
            cells: HashMap::from([(1, (0, 0)), (2, (2, 1))]),
        };
        let members = vec![
            (1, span(1, 1)),
            (2, span(1, 1)),
            (3, span(2, 1)),
            (4, span(1, 1)),
        ];
        let (w, h, placed) = plan_expand(&members, Some(&mem), MAX_COLUMNS, MAX_ROWS).unwrap();
        // Original holes stay open; 3 takes (1, 0) (a 2-wide hole on row 0), 4 takes (0, 1).
        assert_eq!((w, h), (3, 3));
        assert_eq!(placed, vec![(1, 0, 0), (2, 2, 1), (3, 1, 0), (4, 0, 1)]);

        // Adding a 2×2 card that cannot fit in 3×3 grows downward keeping existing cells.
        let mut more = members;
        more.push((5, span(2, 2)));
        let (w2, h2, placed2) = plan_expand(&more, Some(&mem), MAX_COLUMNS, MAX_ROWS).unwrap();
        assert_eq!((w2, h2), (3, 4));
        assert_eq!(placed2[0], (1, 0, 0));
        assert_eq!(placed2[1], (2, 2, 1));
        assert_eq!(placed2[4], (5, 0, 2));
    }
}



