use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::{PortableLayout, SharedGroup, SharedPlace, combine_dock_orders};
use crate::quick_panel::{MAX_COLUMNS, MAX_ROWS, Rect};

pub(super) fn resolve(
    merged: &PortableLayout,
    preferred: &PortableLayout,
) -> Option<PortableLayout> {
    let mut layout = merged.clone();
    loop {
        let grid = scan(&layout, None);
        let conflicts: Vec<_> = grid
            .conflicts
            .union(&grid.constrained_groups)
            .map(|id| (*id).to_owned())
            .collect();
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
                preferred
                    .cards
                    .get(*id)
                    .is_none_or(|card| bounds(&layout.groups, &card.place).is_none())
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
                grid.find_space(Some(group), (frame.w, frame.h - 1), rect)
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

fn bounds(groups: &BTreeMap<String, SharedGroup>, place: &SharedPlace) -> Option<(u32, u32)> {
    if let SharedPlace::Grid {
        group: Some(id), ..
    } = place
    {
        let rect = groups.get(id)?.rect;
        return Some((rect.w, rect.h - 1));
    }
    Some((MAX_COLUMNS, MAX_ROWS))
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
