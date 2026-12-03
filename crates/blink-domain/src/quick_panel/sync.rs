//! Portable layout and its projection into a device's existing layout store.

mod merge;
#[cfg(test)]
mod tests;
pub use merge::{Choice, Conflict, Field, Merge, merge};

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::{Card, DisplayMode, Group, Layout, LayoutError, Place, Rect, Span, Target, target};

/// Version 2 added a group's display mode. Devices still share it with the
/// builds that add workspaces, so it must stay readable across them.
pub const FORMAT_VERSION: u32 = 2;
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
    pub(super) targets: HashMap<u32, LocalTarget>,
    pub(super) previous: HashMap<u32, Target>,
    detached: HashMap<u32, Target>,
    pub stamp: Option<String>,
}

impl LocalSync {
    pub(super) fn is_empty(&self) -> bool {
        self.ids.is_empty()
            && self.targets.is_empty()
            && self.previous.is_empty()
            && self.detached.is_empty()
            && self.stamp.is_none()
    }

    pub(super) fn valid(&self, next_id: u32) -> bool {
        let valid_id = |id: &u32| *id > 0 && *id < next_id;
        let mut unique = HashSet::new();
        self.ids
            .iter()
            .all(|(id, stable)| valid_id(id) && valid_stable_id(stable) && unique.insert(stable))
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
}

impl Layout {
    fn shared_target(&self, id: u32) -> Option<SharedTarget> {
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
        "Local shortcut".into()
    } else if value.to_ascii_lowercase().starts_with("http://")
        || value.to_ascii_lowercase().starts_with("https://")
    {
        "Website".into()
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
pub struct PortableLayout {
    pub groups: BTreeMap<String, SharedGroup>,
    pub cards: BTreeMap<String, SharedCard>,
    pub dock: Vec<String>,
    /// Named workspaces, reserved for a later build. This build neither reads
    /// nor changes them: a merge passes them through, so a device running it
    /// cannot drop what a newer device stored. A build that writes them should
    /// always write the section, even when it holds no workspace, because an
    /// absent section is read as "written before workspaces existed".
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub workspaces: serde_json::Map<String, serde_json::Value>,
}

impl PortableLayout {
    pub fn project(layout: &Layout, device: &str) -> Result<Self, LayoutError> {
        let mut portable = Self::default();
        let stable = |id| layout.sync.stable_id(device, id);
        let mut dock = Vec::new();
        for group in &layout.groups {
            if portable
                .groups
                .insert(
                    stable(group.id),
                    SharedGroup {
                        title: portable_title(&group.title),
                        rect: group.rect,
                        display_mode: group.display_mode,
                    },
                )
                .is_some()
            {
                return Err(LayoutError::Invalid);
            }
        }
        for card in &layout.cards {
            let id = stable(card.id);
            let place = match card.place {
                Place::Grid { group, x, y } => SharedPlace::Grid {
                    group: group.map(stable),
                    x,
                    y,
                },
                Place::Dock { index } => {
                    dock.push((index, id.clone()));
                    SharedPlace::Dock
                }
            };
            let target = layout
                .shared_target(card.id)
                .ok_or(LayoutError::InvalidTarget)?;
            if portable
                .cards
                .insert(
                    id,
                    SharedCard {
                        title: portable_title(&card.title),
                        span: card.span,
                        place,
                        target,
                    },
                )
                .is_some()
            {
                return Err(LayoutError::Invalid);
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
        let mut ids = HashMap::new();
        for stable in self.groups.keys().chain(self.cards.keys()) {
            if !valid_stable_id(stable) || ids.contains_key(stable) {
                return Err(LayoutError::Invalid);
            }
            let id = if let Some(id) = known.get(stable) {
                *id
            } else {
                let id = next.allocate()?;
                next.sync.ids.insert(id, stable.clone());
                id
            };
            ids.insert(stable.clone(), id);
        }
        // Pin the stable identity of shared objects, including ones removed by the
        // incoming snapshot. Reappearing objects can reclaim their device binding.
        for (stable, id) in known {
            next.sync.ids.insert(id, stable);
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
        next.groups = self
            .groups
            .iter()
            .map(|(stable, group)| {
                let id = ids[stable];
                Group {
                    id,
                    title: title(
                        &group.title,
                        current_groups.get(&id).map(|g| g.title.as_str()),
                    ),
                    rect: group.rect,
                    display_mode: group.display_mode,
                }
            })
            .collect();
        next.cards.clear();
        next.bindings.clear();
        for (stable, data) in &self.cards {
            if !data.target.valid() {
                return Err(LayoutError::InvalidTarget);
            }
            let id = ids[stable];
            let place = match &data.place {
                SharedPlace::Grid { group, x, y } => Place::Grid {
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
        for card in &current.cards {
            if !self
                .cards
                .contains_key(&current.sync.stable_id(device, card.id))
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
