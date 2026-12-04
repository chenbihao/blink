mod geometry;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use super::{
    PortableLayout, SharedCard, SharedGroup, SharedPlace, SharedWorkspace, SharedWorkspaces,
};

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
    Workspace,
    WorkspaceOrder,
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
            Self::Workspace => "workspace",
            Self::WorkspaceOrder => "workspace_order",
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct LocatedGroup {
    workspace: Option<String>,
    group: SharedGroup,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct LocatedPlace {
    workspace: Option<String>,
    place: SharedPlace,
}

struct Normalized {
    order: Vec<String>,
    titles: BTreeMap<String, String>,
    groups: BTreeMap<String, LocatedGroup>,
    cards: BTreeMap<String, (Option<String>, SharedCard)>,
    dock: Vec<String>,
}

fn normalize(layout: &PortableLayout, fallback_ws: Option<&str>) -> Normalized {
    let mut order = Vec::new();
    let mut titles = BTreeMap::new();
    let mut groups = BTreeMap::new();
    let mut cards = BTreeMap::new();

    let primary_ws = layout
        .workspaces
        .order
        .first()
        .cloned()
        .or_else(|| fallback_ws.map(str::to_owned));

    if layout.workspaces.is_empty() {
        if let Some(ws) = &primary_ws {
            order.push(ws.clone());
            titles.insert(ws.clone(), crate::quick_panel::DEFAULT_WORKSPACE_TITLE.to_owned());
        }
    } else {
        for ws in &layout.workspaces.order {
            if let Some(item) = layout.workspaces.items.get(ws) {
                order.push(ws.clone());
                titles.insert(ws.clone(), item.title.clone());
            }
        }
    }

    for (id, group) in &layout.groups {
        groups.insert(
            id.clone(),
            LocatedGroup {
                workspace: primary_ws.clone(),
                group: group.clone(),
            },
        );
    }
    for (id, card) in &layout.cards {
        let ws = match card.place {
            SharedPlace::Dock => None,
            SharedPlace::Grid { .. } => primary_ws.clone(),
        };
        cards.insert(id.clone(), (ws, card.clone()));
    }
    for ws in layout.workspaces.order.iter().skip(1) {
        if let Some(item) = layout.workspaces.items.get(ws) {
            for (id, group) in &item.groups {
                groups.insert(
                    id.clone(),
                    LocatedGroup {
                        workspace: Some(ws.clone()),
                        group: group.clone(),
                    },
                );
            }
            for (id, card) in &item.cards {
                cards.insert(id.clone(), (Some(ws.clone()), card.clone()));
            }
        }
    }

    Normalized {
        order,
        titles,
        groups,
        cards,
        dock: layout.dock.clone(),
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
    let has_workspaces = !base.workspaces.is_empty()
        || !local.workspaces.is_empty()
        || !remote.workspaces.is_empty();
    let fallback_ws = if has_workspaces {
        base.workspaces
            .order
            .first()
            .or_else(|| local.workspaces.order.first())
            .or_else(|| remote.workspaces.order.first())
            .map(String::as_str)
    } else {
        None
    };
    let nb = normalize(base, fallback_ws);
    let nl = normalize(local, fallback_ws);
    let mut nr = normalize(remote, fallback_ws);

    // First-time sync between two independent single-workspace devices aligns
    // their default workspaces instead of creating a duplicate default tab.
    if base.workspaces.is_empty()
        && nl.order.len() == 1
        && nr.order.len() == 1
        && nl.order[0] != nr.order[0]
    {
        let target_ws = nl.order[0].clone();
        let old_ws = nr.order[0].clone();
        nr.order[0] = target_ws.clone();
        if let Some(title) = nr.titles.remove(&old_ws) {
            nr.titles.insert(target_ws.clone(), title);
        }
        for group in nr.groups.values_mut() {
            if group.workspace.as_deref() == Some(old_ws.as_str()) {
                group.workspace = Some(target_ws.clone());
            }
        }
        for (ws, _) in nr.cards.values_mut() {
            if ws.as_deref() == Some(old_ws.as_str()) {
                *ws = Some(target_ws.clone());
            }
        }
    }

    // 1. Merge workspaces (titles + membership + order).
    let mut merged_ws_titles = BTreeMap::new();
    if has_workspaces {
        for id in keys(&nb.titles, &nl.titles, &nr.titles) {
            let (b, l, r) = (nb.titles.get(id), nl.titles.get(id), nr.titles.get(id));
            let title = l.or(r).map(String::as_str);
            let resolved = match (b, l, r) {
                (Some(b), Some(l), Some(r)) => {
                    Some(decisions.value(id, Field::Title, title, b, l, r))
                }
                _ => decisions
                    .value(id, Field::Workspace, title, &b, &l, &r)
                    .cloned(),
            };
            if let Some(ws_title) = resolved {
                merged_ws_titles.insert(id.clone(), ws_title);
            }
        }
    }

    let mut ws_order = if has_workspaces {
        let surviving: BTreeSet<_> = merged_ws_titles.keys().collect();
        let filter_ws = |order: &[String]| -> Vec<String> {
            order
                .iter()
                .filter(|id| surviving.contains(id))
                .cloned()
                .collect()
        };
        let (bo, lo, ro) = (
            filter_ws(&nb.order),
            filter_ws(&nl.order),
            filter_ws(&nr.order),
        );
        let remote_set: HashSet<_> = ro.iter().collect();
        let common: HashSet<_> = lo.iter().filter(|id| remote_set.contains(id)).collect();
        let anchors = |order: &[String]| -> Vec<String> {
            order
                .iter()
                .filter(|id| common.contains(id))
                .cloned()
                .collect()
        };
        let (ba, la, ra) = (anchors(&bo), anchors(&lo), anchors(&ro));
        let primary = if la == ra || ra == ba {
            &lo
        } else if la == ba {
            &ro
        } else {
            let selected = decisions.choose("order", Field::WorkspaceOrder, None, &lo, &ro);
            if selected == ro { &ro } else { &lo }
        };
        let secondary = if std::ptr::eq(primary, &lo) { &ro } else { &lo };
        let mut order = combine_dock_orders(primary, secondary);
        for id in merged_ws_titles.keys() {
            if !order.contains(id) {
                order.push(id.clone());
            }
        }
        order
    } else {
        Vec::new()
    };

    // 2. Merge groups across workspaces.
    let mut merged_groups: BTreeMap<String, LocatedGroup> = BTreeMap::new();
    for id in keys(&nb.groups, &nl.groups, &nr.groups) {
        let (b, l, r) = (nb.groups.get(id), nl.groups.get(id), nr.groups.get(id));
        let title = l.or(r).map(|g| g.group.title.as_str());
        let group = match (b, l, r) {
            (Some(b), Some(l), Some(r)) => {
                let (ws, shape) = if b.workspace == l.workspace && l.workspace == r.workspace {
                    let shape = decisions.value(
                        id,
                        Field::GroupRect,
                        title,
                        &b.group.shape(),
                        &l.group.shape(),
                        &r.group.shape(),
                    );
                    (b.workspace.clone(), shape)
                } else {
                    let b_shape = (&b.workspace, b.group.shape());
                    let l_shape = (&l.workspace, l.group.shape());
                    let r_shape = (&r.workspace, r.group.shape());
                    let (ws, shape) = decisions.value(
                        id,
                        Field::GroupRect,
                        title,
                        &b_shape,
                        &l_shape,
                        &r_shape,
                    );
                    (ws.clone(), shape)
                };
                Some(LocatedGroup {
                    workspace: ws,
                    group: SharedGroup {
                        title: decisions.value(
                            id,
                            Field::Title,
                            title,
                            &b.group.title,
                            &l.group.title,
                            &r.group.title,
                        ),
                        rect: shape.rect,
                        display_mode: shape.display_mode,
                    },
                })
            }
            _ => decisions.value(id, Field::Group, title, &b, &l, &r).cloned(),
        };
        if let Some(group) = group {
            merged_groups.insert(id.clone(), group);
        }
    }

    // 3. Merge cards across workspaces & Dock.
    let local_reordered = reordered(&nb.dock, &nl.dock);
    let remote_reordered = reordered(&nb.dock, &nr.dock);
    let mut merged_cards: BTreeMap<String, (Option<String>, SharedCard)> = BTreeMap::new();
    for id in keys(&nb.cards, &nl.cards, &nr.cards) {
        let (b, l, r) = (nb.cards.get(id), nl.cards.get(id), nr.cards.get(id));
        let title = l.or(r).map(|(_, card)| card.title.as_str());
        let card = match (b, l, r) {
            (Some((bw, b)), Some((lw, l)), Some((rw, r))) => {
                let (ws, place) = if bw == lw && lw == rw {
                    let place =
                        decisions.value(id, Field::Place, title, &b.place, &l.place, &r.place);
                    (bw.clone(), place)
                } else {
                    let bp = LocatedPlace {
                        workspace: bw.clone(),
                        place: b.place.clone(),
                    };
                    let lp = LocatedPlace {
                        workspace: lw.clone(),
                        place: l.place.clone(),
                    };
                    let rp = LocatedPlace {
                        workspace: rw.clone(),
                        place: r.place.clone(),
                    };
                    let resolved = decisions.value(id, Field::Place, title, &bp, &lp, &rp);
                    (resolved.workspace, resolved.place)
                };
                Some((
                    ws,
                    SharedCard {
                        title: decisions.value(
                            id,
                            Field::Title,
                            title,
                            &b.title,
                            &l.title,
                            &r.title,
                        ),
                        span: decisions.value(id, Field::Span, title, &b.span, &l.span, &r.span),
                        place,
                        target: decisions.value(
                            id,
                            Field::Target,
                            title,
                            &b.target,
                            &l.target,
                            &r.target,
                        ),
                    },
                ))
            }
            _ => {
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
        if let Some((ws, card)) = card {
            merged_cards.insert(id.clone(), (ws, card));
        }
    }

    // 4. A group or card that stays takes its workspace along when a device
    // deleted that, so nothing the merge kept is dropped for where it lives.
    // The workspace returns where a device that still had it listed it.
    let kept_ws: BTreeSet<&String> = merged_groups
        .values()
        .filter_map(|group| group.workspace.as_ref())
        .chain(merged_cards.values().filter_map(|(ws, _)| ws.as_ref()))
        .collect();
    for ws in kept_ws {
        if merged_ws_titles.contains_key(ws) {
            continue;
        }
        let title = nl
            .titles
            .get(ws)
            .or_else(|| nr.titles.get(ws))
            .or_else(|| nb.titles.get(ws))
            .cloned();
        let Some(title) = title else {
            continue;
        };
        merged_ws_titles.insert(ws.clone(), title);
        let side = [&nl.order, &nr.order, &nb.order]
            .into_iter()
            .find(|side| side.iter().any(|id| id == ws));
        let at = side
            .and_then(|side| returning_position(&ws_order, side, ws))
            .unwrap_or(ws_order.len());
        ws_order.insert(at, ws.clone());
    }
    let primary_ws = ws_order.first().cloned();

    // 5. Merge global Dock order.
    let dock_ids: BTreeSet<_> = merged_cards
        .iter()
        .filter(|(_, (_, card))| card.place == SharedPlace::Dock)
        .map(|(id, _)| id)
        .collect();
    let filtered = |order: &[String]| {
        order
            .iter()
            .filter(|id| dock_ids.contains(id))
            .cloned()
            .collect::<Vec<_>>()
    };
    let (b, l, r) = (filtered(&nb.dock), filtered(&nl.dock), filtered(&nr.dock));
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
    let primary = if la == ra || ra == ba {
        &l
    } else if la == ba {
        &r
    } else {
        let selected = decisions.choose("order", Field::Dock, None, &l, &r);
        if selected == r { &r } else { &l }
    };
    let secondary = if std::ptr::eq(primary, &l) { &r } else { &l };
    let merged_dock = combine_dock_orders(primary, secondary);

    // 6. Reassemble into PortableLayout and settle/resolve geometry per workspace.
    let mut layout = PortableLayout {
        groups: BTreeMap::new(),
        cards: BTreeMap::new(),
        dock: merged_dock,
        workspaces: if has_workspaces {
            SharedWorkspaces {
                order: ws_order.clone(),
                items: ws_order
                    .iter()
                    .map(|id| {
                        (
                            id.clone(),
                            SharedWorkspace {
                                title: merged_ws_titles.get(id).cloned().unwrap_or_default(),
                                groups: BTreeMap::new(),
                                cards: BTreeMap::new(),
                            },
                        )
                    })
                    .collect(),
            }
        } else {
            SharedWorkspaces::default()
        },
    };

    for (id, lg) in merged_groups {
        if !has_workspaces || lg.workspace == primary_ws {
            layout.groups.insert(id, lg.group);
        } else if let Some(ws) = lg.workspace
            && let Some(item) = layout.workspaces.items.get_mut(&ws)
        {
            item.groups.insert(id, lg.group);
        }
    }
    for (id, (ws, card)) in merged_cards {
        if card.place == SharedPlace::Dock || !has_workspaces || ws == primary_ws {
            layout.cards.insert(id, card);
        } else if let Some(ws) = ws
            && let Some(item) = layout.workspaces.items.get_mut(&ws)
        {
            item.cards.insert(id, card);
        }
    }

    // Settle and resolve geometry per workspace independently.
    let settle_and_resolve = |slice: &mut PortableLayout,
                              local_slice: &PortableLayout,
                              remote_slice: &PortableLayout,
                              conflict_key: &str,
                              title: Option<&str>,
                              decisions: &mut Decisions<'_>| {
        geometry::settle(slice);
        if decisions.conflicts.is_empty() && slice.validate().is_err() {
            let local_res = geometry::resolve(slice, local_slice);
            let remote_res = geometry::resolve(slice, remote_slice);
            let availability = (local_res.is_some(), remote_res.is_some());
            let resolved = match decisions.choices.get(conflict_key) {
                Some(Choice::Local) => local_res,
                Some(Choice::Remote) => remote_res,
                None => None,
            };
            if let Some(resolved) = resolved {
                *slice = resolved;
            } else {
                decisions.conflicts.push(Conflict {
                    key: conflict_key.to_owned(),
                    field: Field::Geometry,
                    title: title.map(str::to_owned),
                    local: serde_json::Value::Bool(availability.0),
                    remote: serde_json::Value::Bool(availability.1),
                });
            }
        }
    };

    // Primary workspace (top-level groups/cards + Dock).
    let mut primary_slice = PortableLayout {
        groups: std::mem::take(&mut layout.groups),
        cards: std::mem::take(&mut layout.cards),
        dock: std::mem::take(&mut layout.dock),
        workspaces: SharedWorkspaces::default(),
    };
    let local_primary = workspace_slice(&nl, primary_ws.as_deref(), true);
    let remote_primary = workspace_slice(&nr, primary_ws.as_deref(), true);
    let primary_key = if ws_order.len() > 1 {
        format!("geometry:{}", ws_order[0])
    } else {
        "geometry:layout".to_owned()
    };
    let primary_title = primary_ws
        .as_ref()
        .and_then(|id| merged_ws_titles.get(id))
        .map(String::as_str);
    settle_and_resolve(
        &mut primary_slice,
        &local_primary,
        &remote_primary,
        &primary_key,
        if ws_order.len() > 1 { primary_title } else { None },
        &mut decisions,
    );
    layout.groups = primary_slice.groups;
    layout.cards = primary_slice.cards;
    layout.dock = primary_slice.dock;

    // Extra workspaces.
    for ws_id in ws_order.iter().skip(1) {
        if let Some(item) = layout.workspaces.items.get_mut(ws_id) {
            let mut ws_slice = PortableLayout {
                groups: std::mem::take(&mut item.groups),
                cards: std::mem::take(&mut item.cards),
                dock: Vec::new(),
                workspaces: SharedWorkspaces::default(),
            };
            let local_ws = workspace_slice(&nl, Some(ws_id.as_str()), false);
            let remote_ws = workspace_slice(&nr, Some(ws_id.as_str()), false);
            let key = format!("geometry:{ws_id}");
            settle_and_resolve(
                &mut ws_slice,
                &local_ws,
                &remote_ws,
                &key,
                Some(item.title.as_str()),
                &mut decisions,
            );
            item.groups = ws_slice.groups;
            item.cards = ws_slice.cards;
        }
    }

    Merge {
        layout: decisions.conflicts.is_empty().then_some(layout),
        conflicts: decisions.conflicts,
    }
}

fn workspace_slice(norm: &Normalized, ws: Option<&str>, include_dock: bool) -> PortableLayout {
    let mut slice = PortableLayout::default();
    for (id, lg) in &norm.groups {
        if lg.workspace.as_deref() == ws {
            slice.groups.insert(id.clone(), lg.group.clone());
        }
    }
    for (id, (card_ws, card)) in &norm.cards {
        if (include_dock && card.place == SharedPlace::Dock) || card_ws.as_deref() == ws {
            slice.cards.insert(id.clone(), card.clone());
        }
    }
    if include_dock {
        slice.dock = norm.dock.clone();
    }
    slice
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

/// Where `ws` returns in `order`: after the nearest one before it on `side`
/// that remains, or else before the nearest one after it that remains.
fn returning_position(order: &[String], side: &[String], ws: &str) -> Option<usize> {
    let at = side.iter().position(|id| id == ws)?;
    side[..at]
        .iter()
        .rev()
        .find_map(|id| {
            order
                .iter()
                .position(|kept| kept == id)
                .map(|index| index + 1)
        })
        .or_else(|| {
            side[at + 1..]
                .iter()
                .find_map(|id| order.iter().position(|kept| kept == id))
        })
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
