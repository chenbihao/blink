use std::{fs::File, io::Read, path::Path};

use serde::{Deserialize, Serialize};
use url::Url;

use super::LayoutError;
use crate::search::{Action, ActionKind, AppEntry};

const APPS_FOLDER: &str = "shell:AppsFolder\\";
const MAX_SHORTCUT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    Application { path: String },
    File { path: String },
    Directory { path: String },
    ShellApplication { app_id: String },
    Web { url: String },
}

impl Target {
    pub fn from_path(path: &Path) -> Result<Self, LayoutError> {
        let value = path
            .to_str()
            .filter(|value| valid_path(value))
            .ok_or(LayoutError::InvalidTarget)?;
        let metadata = std::fs::metadata(path).map_err(|_| LayoutError::InvalidTarget)?;
        if metadata.is_dir() {
            return Ok(Self::Directory {
                path: value.to_owned(),
            });
        }
        if !metadata.is_file() {
            return Err(LayoutError::InvalidTarget);
        }
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
        if extension.eq_ignore_ascii_case("url") {
            return read_internet_shortcut(path);
        }
        if ["exe", "lnk"]
            .iter()
            .any(|ext| extension.eq_ignore_ascii_case(ext))
        {
            Ok(Self::Application {
                path: value.to_owned(),
            })
        } else {
            Ok(Self::File {
                path: value.to_owned(),
            })
        }
    }

    pub fn from_url(value: &str) -> Result<Self, LayoutError> {
        web_url(value)
            .map(|url| Self::Web { url: url.into() })
            .ok_or(LayoutError::InvalidTarget)
    }

    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Application { path } | Self::File { path } | Self::Directory { path } => {
                Some(path)
            }
            _ => None,
        }
    }

    pub(super) fn valid(&self) -> bool {
        match self {
            Self::ShellApplication { app_id } => valid_app_id(app_id),
            Self::Web { url } => web_url(url).is_some(),
            _ => self.path().is_some_and(valid_path),
        }
    }

    /// Existing file bindings are checked by kind so replacing a file with a directory
    /// (or changing an app shortcut) keeps the card available for explicit rebinding.
    pub fn available(&self) -> bool {
        match self {
            Self::File { path } => std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file()),
            Self::Directory { path } => {
                std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
            }
            Self::Application { path } => {
                std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
            }
            _ => self.valid(),
        }
    }

    /// The file this target is a shortcut in, if it is one. A shortcut stands for
    /// what it points to, and what that is has to be read from the file each
    /// time: the card keeps only the file.
    pub fn shortcut_path(&self) -> Option<&str> {
        let path = match self {
            Self::Application { path } | Self::File { path } => path,
            _ => return None,
        };
        Path::new(path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
            .then_some(path)
    }

    /// What this target's shortcut points to. `read` is what the shortcut file
    /// says, which is nothing when it points to a web address or a shell object
    /// rather than a path.
    ///
    /// `None` leaves the opening to the system: the target is not a shortcut, it
    /// names no path, or whether the path is there could not be told.
    pub fn shortcut_target(
        &self,
        read: impl FnOnce(&str) -> Option<String>,
    ) -> Option<ShortcutTarget> {
        let path = read(self.shortcut_path()?)?;
        match Path::new(&path).try_exists() {
            Ok(true) => Some(ShortcutTarget::Present(path)),
            Ok(false) => Some(ShortcutTarget::Missing(path)),
            Err(error) => {
                tracing::debug!(%path, kind = ?error.kind(), "快捷方式目标在不在无法判断");
                None
            }
        }
    }
}

/// What a shortcut points to on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutTarget {
    /// A file or folder that is on this device, by its path.
    Present(String),
    /// The path the shortcut names, which is not on this device now.
    Missing(String),
}

fn valid_path(value: &str) -> bool {
    !value.contains('\0') && Path::new(value).is_absolute()
}

fn valid_app_id(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= 256
        && !value
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | ':' | '"' | '<' | '>' | '|'))
}

pub fn shell_app_path(app_id: &str) -> String {
    format!("{APPS_FOLDER}{app_id}")
}

pub(super) fn web_url(value: &str) -> Option<Url> {
    let (scheme, authority) = value.split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || authority.starts_with(['/', '\\', '?', '#'])
        || value.len() > 8192
        || value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace() || ch == '\\')
    {
        return None;
    }
    Url::parse(value).ok().filter(|url| url.has_host())
}

fn read_internet_shortcut(path: &Path) -> Result<Target, LayoutError> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| {
            file.take((MAX_SHORTCUT_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
        })
        .map_err(|_| LayoutError::InvalidTarget)?;
    if bytes.len() > MAX_SHORTCUT_BYTES {
        return Err(LayoutError::InvalidTarget);
    }
    let text = match bytes.as_slice() {
        [0xff, 0xfe, data @ ..] | [0xfe, 0xff, data @ ..] if data.len().is_multiple_of(2) => {
            let decode = if bytes[0] == 0xff {
                u16::from_le_bytes
            } else {
                u16::from_be_bytes
            };
            let units: Vec<_> = data
                .chunks_exact(2)
                .map(|pair| decode([pair[0], pair[1]]))
                .collect();
            String::from_utf16(&units).map_err(|_| LayoutError::InvalidTarget)?
        }
        _ => String::from_utf8(bytes).map_err(|_| LayoutError::InvalidTarget)?,
    };
    let mut shortcut_section = false;
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.starts_with('[') {
            shortcut_section = line.eq_ignore_ascii_case("[InternetShortcut]");
        } else if shortcut_section
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("URL")
        {
            return Target::from_url(value.trim());
        }
    }
    Err(LayoutError::InvalidTarget)
}

/// Only persistent, host-owned sources can contribute targets. The action order
/// determines which supported open action represents a multi-action result.
#[derive(Debug, Deserialize)]
pub struct PinResult {
    pub name: String,
    pub source: String,
    pub lnk_path: String,
    pub actions: Vec<Action>,
}

impl PinResult {
    pub fn candidate(&self) -> Option<PinCandidate> {
        project(
            &self.name,
            &self.source,
            &self.lnk_path,
            &self.actions,
            None,
        )
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PinCandidate {
    pub title: String,
    pub location: String,
    pub icon_path: Option<String>,
    #[serde(skip)]
    allow_shell: bool,
}

impl PinCandidate {
    pub fn from_entry(entry: AppEntry) -> Option<Self> {
        if entry.is_placeholder || entry.is_error || entry.context_aware {
            return None;
        }
        project(
            &entry.name,
            &entry.source,
            &entry.lnk_path,
            &entry.actions,
            entry.icon_path,
        )
    }

    pub fn resolve(&self) -> Result<Target, LayoutError> {
        if self.allow_shell
            && let Some(app_id) = self.location.strip_prefix(APPS_FOLDER)
        {
            return Ok(Target::ShellApplication {
                app_id: app_id.to_owned(),
            });
        }
        if web_url(&self.location).is_some() {
            return Target::from_url(&self.location);
        }
        Target::from_path(Path::new(&self.location))
    }
}

fn project(
    name: &str,
    source: &str,
    path: &str,
    actions: &[Action],
    icon_path: Option<String>,
) -> Option<PinCandidate> {
    let (allow_path, allow_shell, allow_web) = match source {
        "start_menu" => (true, true, false),
        "file" | "file_local" => (true, false, false),
        "weblinks" | "bookmarks" => (false, false, true),
        _ => return None,
    };
    let location = actions.iter().find_map(|action| {
        let value = match action.kind {
            ActionKind::Open => path,
            ActionKind::Run => {
                let key = match action.run_id.as_deref()? {
                    "open_path" => "path",
                    "open_url" => "url",
                    _ => return None,
                };
                action.run_arg.as_ref()?.get(key)?.as_str()?
            }
            _ => return None,
        };
        ((allow_path && valid_path(value))
            || (allow_shell && value.strip_prefix(APPS_FOLDER).is_some_and(valid_app_id))
            || (allow_web && web_url(value).is_some()))
        .then_some(value)
    })?;
    let title = display_title(name);
    if title.is_empty() {
        return None;
    }
    let icon_path = icon_path.or_else(|| (!allow_web).then(|| location.to_owned()));
    Some(PinCandidate {
        title,
        location: location.to_owned(),
        icon_path,
        allow_shell,
    })
}

pub fn display_title(value: &str) -> String {
    value
        .chars()
        .filter(|ch| !ch.is_control())
        .take(128)
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_with_a_host_is_pinnable() {
        for bad in [
            "file:///a",
            "javascript:alert(1)",
            "https:///a",
            "https://",
            "https://a\nb",
        ] {
            assert_eq!(Target::from_url(bad), Err(LayoutError::InvalidTarget));
        }
        assert_eq!(
            Target::from_url("HTTPS://EXAMPLE.COM"),
            Target::from_url("https://example.com/")
        );
    }

    #[test]
    fn unicode_paths_keep_the_shortcut_and_url_files_resolve_to_links() {
        let dir = tempfile::tempdir().unwrap();
        let lnk = dir.path().join("工作 参数.lnk");
        let url = dir.path().join("测试.url");
        std::fs::write(&lnk, []).unwrap();
        assert_eq!(Target::from_path(&lnk).unwrap().path(), lnk.to_str());
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend(
            "[InternetShortcut]\r\nURL=https://example.com/文档\r\n"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        std::fs::write(&url, bytes).unwrap();
        assert_eq!(
            Target::from_path(&url),
            Target::from_url("https://example.com/文档")
        );
        std::fs::write(&url, "[InternetShortcut]\nURL=file:///example\n").unwrap();
        assert_eq!(Target::from_path(&url), Err(LayoutError::InvalidTarget));
    }

    #[test]
    fn only_a_shortcut_file_stands_for_something_else() {
        for (target, shortcut) in [
            (Target::Application { path: "C:\\a\\Tool.lnk".into() }, true),
            (Target::Application { path: "C:\\a\\tool.LNK".into() }, true),
            // A shortcut kept as a plain file is opened the same way, so it stands for its target too.
            (Target::File { path: "C:\\a\\old.lnk".into() }, true),
            (Target::Application { path: "C:\\a\\tool.exe".into() }, false),
            (Target::Directory { path: "C:\\a\\folder.lnk".into() }, false),
            (Target::ShellApplication { app_id: "P_p!App".into() }, false),
            (Target::Web { url: "https://b.test/tool.lnk".into() }, false),
        ] {
            assert_eq!(target.shortcut_path().is_some(), shortcut, "{target:?}");
        }
    }

    #[test]
    fn a_shortcut_whose_target_is_gone_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let kept = dir.path().join("kept.txt");
        std::fs::write(&kept, b"").unwrap();
        let gone = dir.path().join("gone.txt");
        let shortcut = Target::Application {
            path: dir.path().join("Tool.lnk").to_string_lossy().into_owned(),
        };
        assert_eq!(
            shortcut.shortcut_target(|_| Some(kept.to_string_lossy().into_owned())),
            Some(ShortcutTarget::Present(kept.to_string_lossy().into_owned()))
        );
        assert_eq!(
            shortcut.shortcut_target(|_| Some(gone.to_string_lossy().into_owned())),
            Some(ShortcutTarget::Missing(gone.to_string_lossy().into_owned()))
        );
        // A shortcut that names no path is left to the system, and anything that is
        // not a shortcut is not read at all.
        assert_eq!(shortcut.shortcut_target(|_| None), None);
        let program = Target::Application {
            path: "C:\\a\\tool.exe".into(),
        };
        assert_eq!(program.shortcut_target(|_| panic!("不是快捷方式就不读")), None);
    }

    #[test]
    fn projection_skips_secondary_operations_and_untrusted_sources() {
        let mut result = PinResult {
            name: "Example".into(),
            source: "bookmarks".into(),
            lnk_path: String::new(),
            actions: vec![
                Action {
                    kind: ActionKind::Copy,
                    ..Default::default()
                },
                Action {
                    kind: ActionKind::Run,
                    run_id: Some("open_url".into()),
                    run_arg: Some(serde_json::json!({"url": "https://example.com"})),
                    ..Default::default()
                },
            ],
        };
        assert_eq!(
            result.candidate().unwrap().resolve(),
            Target::from_url("https://example.com")
        );
        result.source = "builtin.plugin".into();
        assert!(result.candidate().is_none());
    }
}
