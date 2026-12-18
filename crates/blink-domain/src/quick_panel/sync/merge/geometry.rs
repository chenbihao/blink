use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::{PortableLayout, SharedCard, SharedGroup, SharedPlace, combine_dock_orders};
use crate::quick_panel::{MAX_COLUMNS, MAX_ROWS, Rect, folder::stream};

/// Repair what a merge leaves behind without looking at either side: folder
/// lists become dense again, emptied folders go, and an area that received
/// list entries is laid out once more.
pub(super) fn settle(layout: &mut PortableLayout) {
    loop {
        let changed = tidy_folders(layout);
        if !(reflow(layout) || changed) {
            break;
        }
    }
}

pub(super) fn resolve(
    merged: &PortableLayout,
    preferred: &PortableLayout,
) -> Option<PortableLayout> {
    let mut layout = merged.clone();
    settle(&mut layout);
    loop {
        let grid = scan(&layout, None);
        let conflicts: Vec<_> = grid
            .conflicts
            .union(&grid.constrained_groups)
            .map(|id| (*id).to_owned())
            .collect();
        if conflicts.is_empty() {
            break;
        }
        let mut changed = false;
        for id in conflicts {
            if let Some(group) = layout.groups.get_mut(&id)
                && let Some(source) = preferred.groups.get(&id)
                && group.rect != source.rect
            {
                group.rect = source.rect;
                changed = true;
            }
            if let Some(card) = layout.cards.get_mut(&id)
                && let Some(source) = preferred.cards.get(&id)
                && bounds(&layout.groups, &source.place).is_some()
                && (card.place != source.place || card.span != source.span)
            {
                card.place = source.place.clone();
                card.span = source.span;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // A one-sided addition can still overlap, and a card can outlive its
    // group. Give displaced items free space while keeping their identity.
    loop {
        let conflicts = scan(&layout, None).conflicts;
        if conflicts.is_empty() {
            break;
        }
        let id = conflicts
            .into_iter()
            .find(|id| {
                if layout.groups.contains_key(*id) {
                    return !preferred.groups.contains_key(*id);
                }
                // A card keeps the place its side gave it as long as that
                // place still has room in the merged groups.
                preferred
                    .cards
                    .get(*id)
                    .is_none_or(|card| !has_room(&layout.groups, card))
            })?
            .to_owned();
        let grid = scan(&layout, Some(&id));
        if let Some(group) = layout.groups.get(&id) {
            let rect = grid.find_space(None, (MAX_COLUMNS, MAX_ROWS), group.rect)?;
            layout.groups.get_mut(&id)?.rect = rect;
        } else {
            let card = layout.cards.get(&id)?;
            let SharedPlace::Grid { group, x, y } = &card.place else {
                return None;
            };
            let rect = card.span.rect(*x, *y);
            let nested = group.as_deref().and_then(|group| {
                let frame = layout.groups.get(group)?.rect;
                // An area's whole rect is cells, so a member may sit in any
                // row of it, including the first.
                grid.find_space(Some(group), (frame.w, frame.h), rect)
                    .map(|free| (Some(group.to_owned()), free))
            });
            let (group, rect) = nested.or_else(|| {
                grid.find_space(None, (MAX_COLUMNS, MAX_ROWS), rect)
                    .map(|free| (None, free))
            })?;
            layout.cards.get_mut(&id)?.place = SharedPlace::Grid {
                group,
                x: rect.x,
                y: rect.y,
            };
        }
    }

    let dock = |id: &String| {
        layout
            .cards
            .get(id)
            .is_some_and(|card| card.place == SharedPlace::Dock)
    };
    let order: Vec<_> = layout.dock.iter().filter(|id| dock(id)).cloned().collect();
    let fallback: Vec<_> = preferred
        .dock
        .iter()
        .filter(|id| dock(id))
        .cloned()
        .collect();
    layout.dock = combine_dock_orders(&order, &fallback);
    layout.validate().ok()?;
    Some(layout)
}

fn in_group(place: &SharedPlace, group: &str) -> bool {
    matches!(place, SharedPlace::Grid { group: Some(owner), .. } if owner == group)
}

fn members(layout: &PortableLayout, group: &str) -> Vec<String> {
    layout
        .cards
        .iter()
        .filter(|(_, card)| in_group(&card.place, group))
        .map(|(id, _)| id.clone())
        .collect()
}

/// The row and column a member has now, wherever it came from.
fn position(layout: &PortableLayout, id: &str) -> (u32, u32) {
    match &layout.cards[id].place {
        SharedPlace::Grid { x, y, .. } => (*y, *x),
        _ => (u32::MAX, u32::MAX),
    }
}

/// A folder holds a dense list and exists only while something is in it. A
/// merge can leave a gap in the list, give a member the cell it had where the
/// group was still an area, or take its last member.
fn tidy_folders(layout: &mut PortableLayout) -> bool {
    let mut changed = false;
    let folders: Vec<String> = layout
        .groups
        .iter()
        .filter(|(_, group)| group.display_mode.folded())
        .map(|(id, _)| id.clone())
        .collect();
    for id in folders {
        let mut list = members(layout, &id);
        if list.is_empty() {
            layout.groups.remove(&id);
            changed = true;
            continue;
        }
        list.sort_by(|a, b| position(layout, a).cmp(&position(layout, b)));
        for (index, key) in list.iter().enumerate() {
            let place = SharedPlace::Grid {
                group: Some(id.clone()),
                x: index as u32,
                y: 0,
            };
            let card = layout.cards.get_mut(key).expect("a member exists");
            if card.place != place {
                card.place = place;
                changed = true;
            }
        }
    }
    changed
}

/// A device that folded a group adds members as list entries. Where the merged
/// group is an area again, lay the whole group out once more in row order
/// before moving anyone out of it.
fn reflow(layout: &mut PortableLayout) -> bool {
    let mut changed = false;
    let areas: Vec<(String, (u32, u32))> = layout
        .groups
        .iter()
        .filter(|(_, group)| !group.display_mode.folded())
        .map(|(id, group)| (id.clone(), (group.rect.w, group.rect.h)))
        .collect();
    for (id, body) in areas {
        let list: Vec<_> = members(layout, &id);
        let settled = list.iter().all(|key| {
            let card = &layout.cards[key];
            matches!(&card.place, SharedPlace::Grid { x, y, .. } if card.span.rect(*x, *y).fits(body.0, body.1))
        });
        if settled {
            continue;
        }
        let mut ordered = list;
        ordered.sort_by_key(|key| position(layout, key));
        let sizes: Vec<_> = ordered
            .iter()
            .map(|key| (key.clone(), layout.cards[key].span))
            .collect();
        // A list entry has no row of its own, so it follows the cells in its order.
        let Some(placed) = stream(&sizes, body) else {
            continue;
        };
        for (key, x, y) in placed {
            let place = SharedPlace::Grid {
                group: Some(id.clone()),
                x,
                y,
            };
            let card = layout.cards.get_mut(&key).expect("a member exists");
            if card.place != place {
                card.place = place;
                changed = true;
            }
        }
    }
    changed
}

fn bounds(groups: &BTreeMap<String, SharedGroup>, place: &SharedPlace) -> Option<(u32, u32)> {
    if let SharedPlace::Grid {
        group: Some(id), ..
    } = place
    {
        // An area's whole rect is cells; a folder's is its mode's own box.
        let rect = groups.get(id)?.rect;
        return Some((rect.w, rect.h));
    }
    Some((MAX_COLUMNS, MAX_ROWS))
}

/// Whether a card still fits where its side put it.
fn has_room(groups: &BTreeMap<String, SharedGroup>, card: &SharedCard) -> bool {
    match &card.place {
        SharedPlace::Grid { x, y, .. } => bounds(groups, &card.place)
            .is_some_and(|(w, h)| card.span.rect(*x, *y).fits(w, h)),
        SharedPlace::Dock => true,
    }
}

#[derive(Default)]
struct Grid<'a> {
    owners: HashMap<(Option<&'a str>, u32, u32), &'a str>,
    conflicts: BTreeSet<&'a str>,
    constrained_groups: BTreeSet<&'a str>,
}

fn scan<'a>(layout: &'a PortableLayout, omitted: Option<&str>) -> Grid<'a> {
    let mut grid = Grid::default();
    for (id, group) in &layout.groups {
        if Some(id.as_str()) != omitted {
            grid.occupy(id, None, group.rect);
        }
    }
    for (id, card) in &layout.cards {
        if Some(id.as_str()) == omitted {
            continue;
        }
        if let SharedPlace::Grid { group, x, y } = &card.place {
            // A folder's members take a position in its list, not a cell.
            let folded = group
                .as_deref()
                .and_then(|group| layout.groups.get(group))
                .is_some_and(|group| group.display_mode.folded());
            if folded {
                continue;
            }
            let rect = card.span.rect(*x, *y);
            if bounds(&layout.groups, &card.place).is_some_and(|(w, h)| rect.fits(w, h)) {
                grid.occupy(id, group.as_deref(), rect);
            } else {
                grid.conflicts.insert(id);
                if let Some(group) = group
                    && layout.groups.contains_key(group)
                {
                    grid.constrained_groups.insert(group);
                }
            }
        }
    }
    grid
}

fn cells(rect: Rect) -> impl Iterator<Item = (u32, u32)> {
    (rect.y..rect.y + rect.h).flat_map(move |y| (rect.x..rect.x + rect.w).map(move |x| (x, y)))
}

impl<'a> Grid<'a> {
    fn occupy(&mut self, id: &'a str, group: Option<&'a str>, rect: Rect) {
        for (x, y) in cells(rect) {
            if let Some(other) = self.owners.insert((group, x, y), id) {
                self.conflicts.insert(other);
                self.conflicts.insert(id);
            }
        }
    }

    fn find_space(&self, group: Option<&str>, (w, h): (u32, u32), rect: Rect) -> Option<Rect> {
        let is_free =
            |rect: Rect| cells(rect).all(|(x, y)| !self.owners.contains_key(&(group, x, y)));
        if rect.fits(w, h) && is_free(rect) {
            return Some(rect);
        }
        let last_x = w.checked_sub(rect.w)?;
        let last_y = h.checked_sub(rect.h)?;
        for y in 0..=last_y {
            for x in 0..=last_x {
                let candidate = Rect { x, y, ..rect };
                if is_free(candidate) {
                    return Some(candidate);
                }
            }
        }
        None
    }
}
