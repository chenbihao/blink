//! Folders: groups whose members form one ordered list instead of a 2D area.

use serde::{Deserialize, Serialize};

use super::{Card, Layout, Place, Span, MAX_COLUMNS, MAX_ROWS};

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
    /// their order.
    pub(super) fn expand(&mut self, group: u32, order: &[u32], rect: super::Rect) -> Result<(), super::LayoutError> {
        use super::LayoutError;
        if !rect.fits(MAX_COLUMNS, MAX_ROWS) || rect.h < 2 {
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
        let placed = stream(&members, (rect.w, rect.h - 1)).ok_or(LayoutError::NoSpace)?;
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
