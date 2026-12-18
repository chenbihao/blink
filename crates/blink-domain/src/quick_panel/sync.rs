//! Portable layout and its projection into a device's existing layout store.

mod merge;
#[cfg(test)]
mod tests;
pub use merge::{Choice, Conflict, Field, Merge, merge};

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::{
    Card, DisplayMode, Group, Layout, LayoutError, MAX_WORKSPACES, Place, Rect, Span, Target,
    Workspace, target,
};

/// Version 3 gave an expanded group its whole rect as cells, so its members
/// may fill every row of it. Devices still share the older formats: v1/v2 are
/// read and their groups simply open with the rows their headings used to take
/// free again, and rewritten in this format at the next upload.
pub const FORMAT_VERSION: u32 = 3;
/// Snapshots written before folders existed. They upgrade in memory and are
/// rewritten in the current format at the next upload.
pub const FIRST_FORMAT_VERSION: u32 = 1;
pub const MAX_SNAPSHOT_BYTES: usize = 4 * 1024 * 1024;

/// `true` for a format this build can read. Anything newer must stop a write.
pub fn readable_version(version: u32) -> bool {
    (FIRST_FORMAT_VERSION..=FORMAT_VERSION).contains(&version)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SharedTarget {
    Application { app_id: Option<String> },
    File,
    Directory,
    Web { url: Option<String> },
}

impl SharedTarget {
    fn from_local(target: &Target) -> Self {
        match target {
            Target::ShellApplication { app_id } if packaged_app_id(app_id) => Self::Application {
                app_id: Some(app_id.clone()),
            },
            Target::Application { .. } | Target::ShellApplication { .. } => {
                Self::Application { app_id: None }
            }
            Target::File { .. } => Self::File,
            Target::Directory { .. } => Self::Directory,
            Target::Web { .. } => Self::Web { url: None },
        }
    }

    fn valid(&self) -> bool {
        match self {
            Self::Application { app_id: Some(id) } => packaged_app_id(id),
            Self::Web { url: Some(url) } => shareable_url(url),
            _ => true,
        }
    }

    fn has_identity(&self) -> bool {
        matches!(
            self,
            Self::Application { app_id: Some(_) } | Self::Web { url: Some(_) }
        )
    }

    /// Only an exact, unique match in the current device's installed Shell inventory
    /// can turn an imported identity into a launchable application.
    pub fn resolve_application<'a>(
        &self,
        installed: impl IntoIterator<Item = &'a str>,
    ) -> Option<Target> {
        let Self::Application {
            app_id: Some(app_id),
        } = self
        else {
            return None;
        };
        let expected = super::shell_app_path(app_id);
        let mut matches = installed
            .into_iter()
            .filter(|path| path.eq_ignore_ascii_case(&expected));
        let path = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(Target::ShellApplication {
            app_id: path.split_once('\\')?.1.to_owned(),
        })
    }
}

fn packaged_app_id(id: &str) -> bool {
    let Some((family, app)) = id.split_once('!') else {
        return false;
    };
    let Some((package, publisher)) = family.rsplit_once('_') else {
        return false;
    };
    let name_char = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-');
    (3..=50).contains(&package.len())
        && package.bytes().all(name_char)
        && publisher.len() == 13
        && publisher
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && (1..=64).contains(&app.len())
        && app.bytes().all(name_char)
}

fn shareable_url(value: &str) -> bool {
    let authority = value
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or(""));
    authority.is_some_and(|authority| !authority.contains('@'))
        && target::web_url(value).is_some_and(|url| {
            url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalTarget {
    pub(crate) shared: SharedTarget,
    pub pending: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalSync {
    pub(super) ids: HashMap<u32, String>,
    pub(super) workspace_ids: HashMap<u32, String>,
    pub(super) targets: HashMap<u32, LocalTarget>,
    pub(super) previous: HashMap<u32, Target>,
    detached: HashMap<u32, Target>,
    pub stamp: Option<String>,
}

impl LocalSync {
    pub(super) fn is_empty(&self) -> bool {
        self.ids.is_empty()
            && self.workspace_ids.is_empty()
            && self.targets.is_empty()
            && self.previous.is_empty()
            && self.detached.is_empty()
            && self.stamp.is_none()
    }

    pub(super) fn valid(&self, next_id: u32, next_workspace_id: u32) -> bool {
        let valid_id = |id: &u32| *id > 0 && *id < next_id;
        let valid_ws_id = |id: &u32| *id > 0 && *id < next_workspace_id;
        let mut unique = HashSet::new();
        let mut unique_ws = HashSet::new();
        self.ids
            .iter()
            .all(|(id, stable)| valid_id(id) && valid_stable_id(stable) && unique.insert(stable))
            && self.workspace_ids.iter().all(|(id, stable)| {
                valid_ws_id(id) && valid_stable_id(stable) && unique_ws.insert(stable)
            })
            && self
                .targets
                .iter()
                .all(|(id, target)| valid_id(id) && target.shared.valid())
            && self
                .previous
                .iter()
                .chain(&self.detached)
                .all(|(id, target)| valid_id(id) && target.valid())
    }

    pub fn is_pending(&self, id: u32) -> bool {
        self.targets.get(&id).is_some_and(|target| target.pending)
    }

    pub fn pending_target(&self, id: u32) -> Option<&SharedTarget> {
        self.targets
            .get(&id)
            .filter(|target| target.pending)
            .map(|target| &target.shared)
    }

    fn stable_id(&self, device: &str, id: u32) -> String {
        self.ids
            .get(&id)
            .cloned()
            .unwrap_or_else(|| format!("{device}-{id}"))
    }

    fn workspace_stable_id(&self, device: &str, id: u32) -> String {
        self.workspace_ids
            .get(&id)
            .cloned()
            .unwrap_or_else(|| format!("{device}-{id}"))
    }
}

impl Layout {
    /// What a card shares with other devices, whether or not this device has
    /// synced: the shared target it was last given, or what its own binding is.
    pub fn shared_target(&self, id: u32) -> Option<SharedTarget> {
        self.sync
            .targets
            .get(&id)
            .map(|target| target.shared.clone())
            .or_else(|| self.bindings.get(&id).map(SharedTarget::from_local))
    }

    pub fn remember_shared_target(&mut self, id: u32) {
        if !self.sync.targets.contains_key(&id)
            && let Some(shared) = self.shared_target(id)
        {
            self.sync.targets.insert(
                id,
                LocalTarget {
                    shared,
                    pending: false,
                },
            );
        }
    }

    pub(super) fn archive_synced_binding(&mut self, id: u32) {
        if self.sync.ids.contains_key(&id)
            && let Some(binding) = self.bindings.get(&id).cloned()
        {
            self.remember_shared_target(id);
            self.sync.detached.insert(id, binding);
        }
    }

    pub(super) fn set_shared_url(
        &mut self,
        id: u32,
        url: Option<String>,
    ) -> Result<(), LayoutError> {
        if !matches!(self.shared_target(id), Some(SharedTarget::Web { .. })) {
            if !matches!(self.bindings.get(&id), Some(Target::Web { .. })) {
                return Err(LayoutError::InvalidTarget);
            }
            if url.is_none() {
                return Ok(());
            }
        }
        let shared = SharedTarget::Web { url };
        if !shared.valid() || self.sync.is_pending(id) {
            return Err(LayoutError::InvalidTarget);
        }
        self.sync.targets.insert(
            id,
            LocalTarget {
                shared,
                pending: false,
            },
        );
        Ok(())
    }

    pub fn launch_target(&self, id: u32) -> Result<&Target, LayoutError> {
        if self.sync.is_pending(id) {
            return Err(LayoutError::TargetPending);
        }
        self.bindings.get(&id).ok_or(LayoutError::InvalidTarget)
    }

    pub fn approve_shared_target(
        &self,
        id: u32,
        application: Option<Target>,
    ) -> Result<Self, LayoutError> {
        let target = self
            .sync
            .pending_target(id)
            .ok_or(LayoutError::InvalidTarget)?;
        let binding = match target {
            SharedTarget::Web { url: Some(url) } => Some(Target::from_url(url)?),
            SharedTarget::Application { app_id: Some(expected) } => application.filter(|target| {
                matches!(target, Target::ShellApplication { app_id } if app_id.eq_ignore_ascii_case(expected))
            }),
            _ => None,
        };
        let mut next = self.clone();
        next.card_mut(id)?;
        next.sync
            .targets
            .get_mut(&id)
            .ok_or(LayoutError::InvalidTarget)?
            .pending = false;
        if let Some(binding) = binding {
            next.bindings.insert(id, binding);
        }
        next.finish_edit()?;
        Ok(next)
    }
}

fn valid_stable_id(value: &str) -> bool {
    value.split_once('-').is_some_and(|(device, id)| {
        device.len() == 32
            && device
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && id.parse::<u32>().is_ok_and(|id| id > 0)
            && !id.starts_with('0')
            && id.bytes().all(|b| b.is_ascii_digit())
    })
}

/// What a card is called when its own title is a path or a URL, which do not
/// travel between devices.
const LOCAL_TITLE: &str = "Local shortcut";
const WEB_TITLE: &str = "Website";

/// Whether a title is one of the two that stand in for a path or a URL. Such
/// a title says nothing a search could use.
pub fn is_placeholder_title(title: &str) -> bool {
    title == LOCAL_TITLE || title == WEB_TITLE
}

// Titles can be user-defined, but a picker or browser may use a raw path or URL as
// the default title. Keep those defaults on this device, including truncated URLs.
fn portable_title(title: &str) -> String {
    let value = title.trim();
    let drive = value.as_bytes().get(1) == Some(&b':')
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic);
    if drive || value.starts_with(['/', '\\']) {
        LOCAL_TITLE.into()
    } else if value.to_ascii_lowercase().starts_with("http://")
        || value.to_ascii_lowercase().starts_with("https://")
    {
        WEB_TITLE.into()
    } else {
        title.to_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SharedPlace {
    Grid {
        group: Option<String>,
        x: u32,
        y: u32,
    },
    Dock,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedCard {
    pub title: String,
    pub span: Span,
    pub place: SharedPlace,
    pub target: SharedTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedGroup {
    pub title: String,
    pub rect: Rect,
    #[serde(default)]
    pub display_mode: DisplayMode,
}

impl SharedGroup {
    /// A folder is exactly as large as its mode, so the two merge as one value.
    pub fn shape(&self) -> GroupShape {
        GroupShape {
            display_mode: self.display_mode,
            rect: self.rect,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupShape {
    pub display_mode: DisplayMode,
    pub rect: Rect,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedWorkspace {
    pub title: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, SharedGroup>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cards: BTreeMap<String, SharedCard>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedWorkspaces {
    #[serde(default)]
    pub order: Vec<String>,
    #[serde(default)]
    pub items: BTreeMap<String, SharedWorkspace>,
}

impl SharedWorkspaces {
    pub fn is_empty(&self) -> bool {
        self.order.is_empty() && self.items.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableLayout {
    pub groups: BTreeMap<String, SharedGroup>,
    pub cards: BTreeMap<String, SharedCard>,
    pub dock: Vec<String>,
    /// Named workspaces. The primary workspace (`order[0]`) stores its groups
    /// and cards at the top level for forward compatibility with 0.30.8; extra
    /// workspaces store theirs under `workspaces.items[id]`.
    #[serde(default, skip_serializing_if = "SharedWorkspaces::is_empty")]
    pub workspaces: SharedWorkspaces,
}

impl PortableLayout {
    pub fn project(layout: &Layout, device: &str) -> Result<Self, LayoutError> {
        let mut portable = Self::default();
        let stable = |id| layout.sync.stable_id(device, id);
        let ws_stable_of = |id| layout.sync.workspace_stable_id(device, id);
        let primary_ws = layout.default_workspace_id();
        for workspace in &layout.workspaces {
            let ws_stable = ws_stable_of(workspace.id);
            if portable.workspaces.items.contains_key(&ws_stable) {
                return Err(LayoutError::Invalid);
            }
            portable.workspaces.order.push(ws_stable.clone());
            portable.workspaces.items.insert(
                ws_stable,
                SharedWorkspace {
                    title: portable_title(&workspace.title),
                    groups: BTreeMap::new(),
                    cards: BTreeMap::new(),
                },
            );
        }
        let mut dock = Vec::new();
        for group in &layout.groups {
            // The memory of an expanded shape is local-only and never travels.
            let shared_group = SharedGroup {
                title: portable_title(&group.title),
                rect: group.rect,
                display_mode: group.display_mode,
            };
            let target_groups = if group.workspace == primary_ws {
                &mut portable.groups
            } else {
                let ws_stable = ws_stable_of(group.workspace);
                &mut portable
                    .workspaces
                    .items
                    .get_mut(&ws_stable)
                    .ok_or(LayoutError::Invalid)?
                    .groups
            };
            if target_groups.insert(stable(group.id), shared_group).is_some() {
                return Err(LayoutError::Invalid);
            }
        }
        for card in &layout.cards {
            let id = stable(card.id);
            let target = layout
                .shared_target(card.id)
                .ok_or(LayoutError::InvalidTarget)?;
            match card.place {
                Place::Grid {
                    workspace,
                    group,
                    x,
                    y,
                } => {
                    let shared_card = SharedCard {
                        title: portable_title(&card.title),
                        span: card.span,
                        place: SharedPlace::Grid {
                            group: group.map(stable),
                            x,
                            y,
                        },
                        target,
                    };
                    let target_cards = if workspace == primary_ws {
                        &mut portable.cards
                    } else {
                        let ws_stable = ws_stable_of(workspace);
                        &mut portable
                            .workspaces
                            .items
                            .get_mut(&ws_stable)
                            .ok_or(LayoutError::Invalid)?
                            .cards
                    };
                    if target_cards.insert(id, shared_card).is_some() {
                        return Err(LayoutError::Invalid);
                    }
                }
                Place::Dock { index } => {
                    dock.push((index, id.clone()));
                    if portable
                        .cards
                        .insert(
                            id,
                            SharedCard {
                                title: portable_title(&card.title),
                                span: card.span,
                                place: SharedPlace::Dock,
                                target,
                            },
                        )
                        .is_some()
                    {
                        return Err(LayoutError::Invalid);
                    }
                }
            }
        }
        dock.sort_unstable_by_key(|(index, _)| *index);
        portable.dock = dock.into_iter().map(|(_, id)| id).collect();
        Ok(portable)
    }

    pub fn validate(&self) -> Result<(), LayoutError> {
        if self
            .groups
            .values()
            .any(|group| group.title != portable_title(&group.title))
            || self
                .cards
                .values()
                .any(|card| card.title != portable_title(&card.title))
            || self.workspaces.items.values().any(|ws| {
                ws.title != portable_title(&ws.title)
                    || ws
                        .groups
                        .values()
                        .any(|group| group.title != portable_title(&group.title))
                    || ws
                        .cards
                        .values()
                        .any(|card| card.title != portable_title(&card.title))
            })
        {
            return Err(LayoutError::Invalid);
        }
        self.into_local(&Layout::default(), "00000000000000000000000000000000", None)
            .map(|_| ())
    }

    /// Build a complete candidate and run the same geometry validation as local edits.
    /// Only shared layout fields are replaced. Binding history stays keyed by local ID.
    pub fn into_local(
        &self,
        current: &Layout,
        device: &str,
        stamp: Option<String>,
    ) -> Result<Layout, LayoutError> {
        let mut next = current.clone();
        let mut known = HashMap::new();
        for (id, stable) in &next.sync.ids {
            known.insert(stable.clone(), *id);
        }
        let existing_ids = current
            .groups
            .iter()
            .map(|group| group.id)
            .chain(current.cards.iter().map(|card| card.id))
            .chain(current.sync.targets.keys().copied());
        for id in existing_ids {
            known.insert(current.sync.stable_id(device, id), id);
        }

        let mut known_ws = HashMap::new();
        for (id, stable) in &next.sync.workspace_ids {
            known_ws.insert(stable.clone(), *id);
        }
        let unsynced_default = current.sync.workspace_ids.is_empty() && current.workspaces.len() == 1;
        if unsynced_default {
            if let Some(primary) = self.workspaces.order.first() {
                known_ws.insert(primary.clone(), current.workspaces[0].id);
            }
        } else {
            for ws in &current.workspaces {
                known_ws.insert(current.sync.workspace_stable_id(device, ws.id), ws.id);
            }
        }

        let mut ids = HashMap::new();
        let mut register = |stable: &str, next: &mut Layout| -> Result<u32, LayoutError> {
            if !valid_stable_id(stable) || ids.contains_key(stable) {
                return Err(LayoutError::Invalid);
            }
            let id = if let Some(id) = known.get(stable) {
                *id
            } else {
                let id = next.allocate()?;
                next.sync.ids.insert(id, stable.to_owned());
                id
            };
            ids.insert(stable.to_owned(), id);
            Ok(id)
        };

        let mut ws_ids = HashMap::new();
        let mut register_ws = |stable: &str, next: &mut Layout| -> Result<u32, LayoutError> {
            if !valid_stable_id(stable) || ws_ids.contains_key(stable) {
                return Err(LayoutError::Invalid);
            }
            let id = if let Some(id) = known_ws.get(stable) {
                *id
            } else {
                let id = next.allocate_workspace()?;
                next.sync.workspace_ids.insert(id, stable.to_owned());
                id
            };
            ws_ids.insert(stable.to_owned(), id);
            Ok(id)
        };

        let current_workspaces: HashMap<_, _> = current
            .workspaces
            .iter()
            .map(|ws| (ws.id, ws))
            .collect();
        let current_cards: HashMap<_, _> =
            current.cards.iter().map(|card| (card.id, card)).collect();
        let current_groups: HashMap<_, _> = current
            .groups
            .iter()
            .map(|group| (group.id, group))
            .collect();
        let title = |incoming: &str, local: Option<&str>| {
            local
                .filter(|local| portable_title(local) == incoming)
                .unwrap_or(incoming)
                .to_owned()
        };

        let mut ws_entries: Vec<(u32, Option<&str>)> = Vec::new();
        if self.workspaces.is_empty() {
            let default_ws = current
                .workspaces
                .first()
                .cloned()
                .unwrap_or_else(|| Workspace {
                    id: 1,
                    title: super::DEFAULT_WORKSPACE_TITLE.to_owned(),
                    columns: 12,
                    rows: 6,
                });
            next.workspaces = vec![Workspace {
                id: default_ws.id,
                title: default_ws.title,
                columns: 12,
                rows: 6,
            }];
            ws_entries.push((default_ws.id, None));
        } else {
            if self.workspaces.order.is_empty()
                || self.workspaces.order.len() > MAX_WORKSPACES
                || self.workspaces.order.len() != self.workspaces.items.len()
            {
                return Err(LayoutError::Invalid);
            }
            next.workspaces.clear();
            for (index, ws_stable) in self.workspaces.order.iter().enumerate() {
                let ws_data = self
                    .workspaces
                    .items
                    .get(ws_stable)
                    .ok_or(LayoutError::Invalid)?;
                if index == 0 && (!ws_data.groups.is_empty() || !ws_data.cards.is_empty()) {
                    return Err(LayoutError::Invalid);
                }
                let ws_id = register_ws(ws_stable, &mut next)?;
                next.workspaces.push(Workspace {
                    id: ws_id,
                    title: title(
                        &ws_data.title,
                        current_workspaces.get(&ws_id).map(|w| w.title.as_str()),
                    ),
                    columns: 12,
                    rows: 6,
                });
                ws_entries.push((ws_id, Some(ws_stable.as_str())));
            }
        }

        let primary_ws_id = ws_entries[0].0;
        let mut all_groups: Vec<(u32, &String, &SharedGroup)> = Vec::new();
        let mut all_cards: Vec<(u32, &String, &SharedCard)> = Vec::new();

        for (stable, group) in &self.groups {
            register(stable, &mut next)?;
            all_groups.push((primary_ws_id, stable, group));
        }
        for (stable, card) in &self.cards {
            register(stable, &mut next)?;
            all_cards.push((primary_ws_id, stable, card));
        }
        for &(ws_id, ws_stable) in ws_entries.iter().skip(1) {
            if let Some(ws_stable) = ws_stable
                && let Some(ws_data) = self.workspaces.items.get(ws_stable)
            {
                for (stable, group) in &ws_data.groups {
                    register(stable, &mut next)?;
                    all_groups.push((ws_id, stable, group));
                }
                for (stable, card) in &ws_data.cards {
                    if card.place == SharedPlace::Dock {
                        return Err(LayoutError::Invalid);
                    }
                    register(stable, &mut next)?;
                    all_cards.push((ws_id, stable, card));
                }
            }
        }

        // Pin the stable identity of shared objects, including ones removed by the
        // incoming snapshot. Reappearing objects can reclaim their device binding.
        for (stable, id) in known {
            next.sync.ids.insert(id, stable);
        }
        for (stable, id) in known_ws {
            next.sync.workspace_ids.insert(id, stable);
        }
        let dock: HashMap<_, _> = self
            .dock
            .iter()
            .enumerate()
            .map(|(index, id)| (id, index))
            .collect();
        if dock.len() != self.dock.len()
            || self.dock.iter().any(|id| {
                self.cards
                    .get(id)
                    .is_none_or(|card| card.place != SharedPlace::Dock)
            })
        {
            return Err(LayoutError::Invalid);
        }

        let mut local_group_members: HashMap<u32, HashSet<u32>> = HashMap::new();
        for card in &current.cards {
            if let Place::Grid { group: Some(owner), .. } = card.place {
                local_group_members.entry(owner).or_default().insert(card.id);
            }
        }

        let incoming_card_stables: HashSet<&str> = all_cards
            .iter()
            .map(|(_, stable, _)| stable.as_str())
            .collect();

        next.cards.clear();
        next.bindings.clear();
        for (ws_id, stable, data) in all_cards {
            if !data.target.valid() {
                return Err(LayoutError::InvalidTarget);
            }
            let id = ids[stable];
            let place = match &data.place {
                SharedPlace::Grid { group, x, y } => Place::Grid {
                    workspace: ws_id,
                    group: group
                        .as_ref()
                        .map(|id| ids.get(id).copied().ok_or(LayoutError::NoSpace))
                        .transpose()?,
                    x: *x,
                    y: *y,
                },
                SharedPlace::Dock => Place::Dock {
                    index: *dock.get(stable).ok_or(LayoutError::Invalid)?,
                },
            };
            // A card removed on this device keeps its binding in `detached`, so a
            // snapshot that brings it back can launch it again.
            let binding = current
                .bindings
                .get(&id)
                .or_else(|| current.sync.detached.get(&id));
            let prior = current
                .shared_target(id)
                .or_else(|| binding.map(SharedTarget::from_local));
            let changed = prior.as_ref().is_some_and(|prior| *prior != data.target);
            let pending = changed
                || (prior.is_none() && data.target.has_identity())
                || current.sync.is_pending(id);
            if let Some(binding) = binding {
                if pending {
                    next.sync.previous.insert(id, binding.clone());
                } else {
                    next.bindings.insert(id, binding.clone());
                }
            }
            next.sync.detached.remove(&id);
            next.sync.targets.insert(
                id,
                LocalTarget {
                    shared: data.target.clone(),
                    pending,
                },
            );
            next.cards.push(Card {
                id,
                title: title(
                    &data.title,
                    current_cards.get(&id).map(|c| c.title.as_str()),
                ),
                span: data.span,
                place,
            });
        }
        let mut merged_group_members: HashMap<u32, HashSet<u32>> = HashMap::new();
        for card in &next.cards {
            if let Place::Grid { group: Some(owner), .. } = card.place {
                merged_group_members.entry(owner).or_default().insert(card.id);
            }
        }
        next.groups = all_groups
            .into_iter()
            .map(|(ws_id, stable, group)| {
                let id = ids[stable];
                // Local expanded memory is reused only when the merged group is
                // still a folder on this device and at least one remembered
                // member still belongs to it; stale member entries are dropped.
                let last_expanded = if group.display_mode.folded() {
                    current_groups
                        .get(&id)
                        .filter(|local| local.display_mode.folded())
                        .and_then(|local| local.last_expanded.as_ref())
                        .and_then(|memory| {
                            let members = merged_group_members.get(&id)?;
                            let cells: HashMap<u32, (u32, u32)> = memory
                                .cells
                                .iter()
                                .filter(|(card_id, _)| {
                                    members.contains(card_id)
                                        && local_group_members
                                            .get(&id)
                                            .is_some_and(|lm| lm.contains(card_id))
                                })
                                .map(|(&card_id, &cell)| (card_id, cell))
                                .collect();
                            (!cells.is_empty()).then_some(super::ExpandedMemory {
                                w: memory.w,
                                h: memory.h,
                                cells,
                            })
                        })
                } else {
                    None
                };
                Group {
                    id,
                    workspace: ws_id,
                    title: title(
                        &group.title,
                        current_groups.get(&id).map(|g| g.title.as_str()),
                    ),
                    rect: group.rect,
                    display_mode: group.display_mode,
                    last_expanded,
                }
            })
            .collect();
        for card in &current.cards {
            let stable = current.sync.stable_id(device, card.id);
            if !incoming_card_stables.contains(stable.as_str())
                && let Some(binding) = current.bindings.get(&card.id)
            {
                next.sync.detached.insert(card.id, binding.clone());
                next.remember_deleted_target(current, card.id);
            }
        }
        next.sync.stamp = stamp;
        next.finish_edit()?;
        Ok(next)
    }
}

impl Layout {
    fn remember_deleted_target(&mut self, prior: &Layout, id: u32) {
        if let Some(shared) = prior.shared_target(id) {
            self.sync.targets.insert(
                id,
                LocalTarget {
                    shared,
                    pending: false,
                },
            );
        }
    }
}
