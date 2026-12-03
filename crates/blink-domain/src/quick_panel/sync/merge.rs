mod geometry;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use super::{PortableLayout, SharedCard, SharedGroup, SharedPlace};

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Local,
    Remote,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Card,
    Group,
    Title,
    Place,
    Span,
    Target,
    GroupRect,
    Dock,
    Geometry,
}

impl Field {
    fn key(self) -> &'static str {
        match self {
            Self::Card => "card",
            Self::Group => "group",
            Self::Title => "title",
            Self::Place => "place",
            Self::Span => "span",
            Self::Target => "target",
            Self::GroupRect => "group_rect",
            Self::Dock => "dock",
            Self::Geometry => "geometry",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Conflict {
    pub key: String,
    pub field: Field,
    pub title: Option<String>,
    pub local: serde_json::Value,
    pub remote: serde_json::Value,
}

pub struct Merge {
    pub layout: Option<PortableLayout>,
    pub conflicts: Vec<Conflict>,
}

struct Decisions<'a> {
    choices: &'a BTreeMap<String, Choice>,
    conflicts: Vec<Conflict>,
}

impl Decisions<'_> {
    fn choose<T: Clone + Serialize>(
        &mut self,
        id: &str,
        field: Field,
        title: Option<&str>,
        local: &T,
        remote: &T,
    ) -> T {
        let key = format!("{}:{id}", field.key());
        match self.choices.get(&key) {
            Some(Choice::Local) => local.clone(),
            Some(Choice::Remote) => remote.clone(),
            None => {
                self.conflicts.push(Conflict {
                    key,
                    field,
                    title: title.map(str::to_owned),
                    local: serde_json::to_value(local).expect("portable value"),
                    remote: serde_json::to_value(remote).expect("portable value"),
                });
                local.clone()
            }
        }
    }

    fn value<T: Clone + Eq + Serialize>(
        &mut self,
        id: &str,
        field: Field,
        title: Option<&str>,
        base: &T,
        local: &T,
        remote: &T,
    ) -> T {
        if local == base {
            remote.clone()
        } else if local == remote || remote == base {
            local.clone()
        } else {
            self.choose(id, field, title, local, remote)
        }
    }
}

pub fn merge(
    base: &PortableLayout,
    local: &PortableLayout,
    remote: &PortableLayout,
    choices: &BTreeMap<String, Choice>,
) -> Merge {
    let mut decisions = Decisions {
        choices,
        conflicts: Vec::new(),
    };
    let mut layout = PortableLayout {
        // Workspaces belong to a later build. This build has none of its own,
        // so the remote ones are kept as they are; only a snapshot that never
        // knew about them leaves the shared baseline in place.
        workspaces: if remote.workspaces.is_empty() {
            base.workspaces.clone()
        } else {
            remote.workspaces.clone()
        },
        ..PortableLayout::default()
    };
    for id in keys(&base.groups, &local.groups, &remote.groups) {
        let (b, l, r) = (
            base.groups.get(id),
            local.groups.get(id),
            remote.groups.get(id),
        );
        let title = l.or(r).map(|group| group.title.as_str());
        let group = match (b, l, r) {
            (Some(b), Some(l), Some(r)) => {
                let shape = decisions.value(id, Field::GroupRect, title, &b.shape(), &l.shape(), &r.shape());
                Some(SharedGroup {
                    title: decisions.value(id, Field::Title, title, &b.title, &l.title, &r.title),
                    rect: shape.rect,
                    display_mode: shape.display_mode,
                })
            }
            _ => decisions
                .value(id, Field::Group, title, &b, &l, &r)
                .cloned(),
        };
        if let Some(group) = group {
            layout.groups.insert(id.clone(), group);
        }
    }
    let local_reordered = reordered(&base.dock, &local.dock);
    let remote_reordered = reordered(&base.dock, &remote.dock);
    for id in keys(&base.cards, &local.cards, &remote.cards) {
        let (b, l, r) = (
            base.cards.get(id),
            local.cards.get(id),
            remote.cards.get(id),
        );
        let title = l.or(r).map(|card| card.title.as_str());
        let card = match (b, l, r) {
            (Some(b), Some(l), Some(r)) => Some(SharedCard {
                title: decisions.value(id, Field::Title, title, &b.title, &l.title, &r.title),
                span: decisions.value(id, Field::Span, title, &b.span, &l.span, &r.span),
                place: decisions.value(id, Field::Place, title, &b.place, &l.place, &r.place),
                target: decisions.value(id, Field::Target, title, &b.target, &l.target, &r.target),
            }),
            _ => {
                // A Dock reorder changes placement even though the card's wire
                // placement only names the Dock. Treat deletion vs reorder as edit.
                if b.is_some()
                    && ((l.is_none() && r == b && remote_reordered.contains(id))
                        || (r.is_none() && l == b && local_reordered.contains(id)))
                {
                    decisions.choose(id, Field::Card, title, &l, &r).cloned()
                } else {
                    decisions.value(id, Field::Card, title, &b, &l, &r).cloned()
                }
            }
        };
        if let Some(card) = card {
            layout.cards.insert(id.clone(), card);
        }
    }

    let dock_ids: BTreeSet<_> = layout
        .cards
        .iter()
        .filter(|(_, card)| card.place == SharedPlace::Dock)
        .map(|(id, _)| id)
        .collect();
    let filtered = |layout: &PortableLayout| {
        layout
            .dock
            .iter()
            .filter(|id| dock_ids.contains(id))
            .cloned()
            .collect::<Vec<_>>()
    };
    let (b, l, r) = (filtered(base), filtered(local), filtered(remote));
    let remote_ids: HashSet<_> = r.iter().collect();
    let common: HashSet<_> = l.iter().filter(|id| remote_ids.contains(id)).collect();
    let anchors = |order: &[String]| {
        order
            .iter()
            .filter(|id| common.contains(id))
            .cloned()
            .collect::<Vec<_>>()
    };
    let (ba, la, ra) = (anchors(&b), anchors(&l), anchors(&r));
    // One-sided additions retain their position relative to the next surviving
    // anchor. Conflicting relative orders of shared cards require a decision.
    let primary = if la == ra || ra == ba {
        &l
    } else if la == ba {
        &r
    } else {
        let selected = decisions.choose("order", Field::Dock, None, &l, &r);
        if selected == r { &r } else { &l }
    };
    let secondary = if std::ptr::eq(primary, &l) { &r } else { &l };
    layout.dock = combine_dock_orders(primary, secondary);

    // A folder's list and the cells of an area follow from the merge itself.
    // Only what still does not fit afterwards is a placement to decide on.
    geometry::settle(&mut layout);
    if decisions.conflicts.is_empty() && layout.validate().is_err() {
        let local = geometry::resolve(&layout, local);
        let remote = geometry::resolve(&layout, remote);
        let key = "geometry:layout";
        let availability = (local.is_some(), remote.is_some());
        let resolved = match choices.get(key) {
            Some(Choice::Local) => local,
            Some(Choice::Remote) => remote,
            None => None,
        };
        if let Some(resolved) = resolved {
            layout = resolved;
        } else {
            decisions.conflicts.push(Conflict {
                key: key.into(),
                field: Field::Geometry,
                title: None,
                local: serde_json::Value::Bool(availability.0),
                remote: serde_json::Value::Bool(availability.1),
            });
        }
    }
    Merge {
        layout: decisions.conflicts.is_empty().then_some(layout),
        conflicts: decisions.conflicts,
    }
}

fn combine_dock_orders(primary: &[String], secondary: &[String]) -> Vec<String> {
    let present: HashSet<_> = primary.iter().collect();
    let mut additions = BTreeMap::<_, Vec<_>>::new();
    let mut anchor = None;
    for id in secondary.iter().rev() {
        if present.contains(id) {
            anchor = Some(id);
        } else {
            additions.entry(anchor).or_default().push(id.clone());
        }
    }
    let mut order = Vec::new();
    for id in primary {
        order.extend(additions.remove(&Some(id)).into_iter().flatten().rev());
        order.push(id.clone());
    }
    order.extend(additions.remove(&None).into_iter().flatten().rev());
    order
}

fn reordered<'a>(base: &[String], side: &'a [String]) -> HashSet<&'a String> {
    let positions: BTreeMap<_, _> = base
        .iter()
        .enumerate()
        .map(|(index, id)| (id, index))
        .collect();
    let common: Vec<_> = side
        .iter()
        .filter_map(|id| positions.get(id).map(|index| (id, *index)))
        .collect();
    let mut moved = HashSet::new();
    let mut greatest = 0;
    for (id, index) in &common {
        if *index < greatest {
            moved.insert(*id);
        }
        greatest = greatest.max(*index);
    }
    let mut least = usize::MAX;
    for (id, index) in common.into_iter().rev() {
        if index > least {
            moved.insert(id);
        }
        least = least.min(index);
    }
    moved
}

fn keys<'a, T>(
    base: &'a BTreeMap<String, T>,
    local: &'a BTreeMap<String, T>,
    remote: &'a BTreeMap<String, T>,
) -> BTreeSet<&'a String> {
    base.keys()
        .chain(local.keys())
        .chain(remote.keys())
        .collect()
}
