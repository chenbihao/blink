//! 内容动作集（0.31.0）：把图片、文本、音频、文件路径上可做的操作收敛为
//! 一张按内容种类组织的动作目录。
//!
//! 三层分工（phase 0.31 §3.1）：
//! - **名词**（对什么做）：[`ContentSource`] 内容句柄——前端只传身份，内容字节
//!   留在所属存储（cache 库 / 面板 `images/` / 贴图会话），种类由后端派生。
//! - **动宾搭配表**：[`catalog`] 动作目录——纯数据表，每条指向一个 Capability
//!   并说明参数怎么绑；不带执行体，不新建 trait 或 Registry。
//! - **动词**：Capability（`CapabilityRegistry::invoke`），本模块不新增执行体系。
//!
//! 目录只读各域已有开关（`disabled_builtin_actions` / `disabled_chord_actions` /
//! AI、STT 总开关），不保存任何开关状态；列表过滤与执行复核用同一个求值函数
//! [`catalog::availability`]。内容动作不落库、不跨设备同步。

pub mod catalog;

use serde::{Deserialize, Serialize};

use crate::clipboard::history::{ClipboardEntryKind, ClipboardEntryRef};

pub use catalog::{
    BoundContent, BoundImage, ChordGate, ContentActionDef, ContentActionGroup,
    ContentActionInfo, ContentActionOutcome, Precondition, PreconditionSnapshot,
    ResultPolicy, Unavailable, CONTENT_ACTIONS, actions_for, availability, find_action,
    project_result,
};

// ── 内容句柄 ─────────────────────────────────────────────────────────────────

/// 内容句柄——封闭枚举，前端只传身份。
///
/// wire 为 `kind` 标签 + 各自字段（snake_case）：
/// `{"kind":"clipboard","entry":{"kind":"image","id":"…"}}`、
/// `{"kind":"panel_image","id":1,"version":3}`、`{"kind":"pin","label":"pin-1","version":2}`、
/// `{"kind":"path","path":"C:\\a.png"}`、`{"kind":"paths","paths":[…]}`。
///
/// 图片字节不进句柄，也不经前端周转：剪贴板图片读 cache 库，面板图片读
/// `images/`，贴图读会话快照。会话型来源（面板图片、贴图）带版本，执行时复核，
/// 版本已变返回结构化的“内容已变化”，不作用于新内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContentSource {
    /// 剪贴板历史条目（复用现有类型化身份）。
    Clipboard { entry: ClipboardEntryRef },
    /// 快捷面板右栏暂存的图片。
    PanelImage { id: u64, version: u64 },
    /// 桌面贴图窗口当前显示的图片。
    Pin { label: String, version: u64 },
    /// 单个文件路径。
    Path { path: String },
    /// 多个文件路径：不派生单目标动作。
    Paths { paths: Vec<String> },
}

// ── 内容种类 ─────────────────────────────────────────────────────────────────

/// 内容种类——由后端根据句柄派生，前端不传。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentKind {
    Image,
    Text,
    /// 单个文件路径；按扩展名细化的类型供动作集继承（文件条目继承图片 / 音频动作）。
    File(FileType),
    /// 多个路径：只提供整体动作，不派生单目标动作。
    Files,
}

/// 文件按扩展名判定的类型（只看扩展名，不读文件头）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    Image,
    Audio,
    Text,
    Other,
}

impl ContentSource {
    /// 不读库即可知的种类；`None` 表示要读存储才能判定
    /// （剪贴板文件条目是单路径还是多路径存在库里）。
    pub fn classify(&self) -> Option<ContentKind> {
        match self {
            Self::Clipboard { entry } => match entry.kind {
                ClipboardEntryKind::Text => Some(ContentKind::Text),
                ClipboardEntryKind::Image => Some(ContentKind::Image),
                ClipboardEntryKind::File => None,
            },
            Self::PanelImage { .. } | Self::Pin { .. } => Some(ContentKind::Image),
            Self::Path { path } => Some(ContentKind::File(file_type_of(path))),
            Self::Paths { .. } => Some(ContentKind::Files),
        }
    }
}

/// 按扩展名判定文件类型（大小写不敏感；无扩展名或未知扩展名归 `Other`）。
pub fn file_type_of(path: &str) -> FileType {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    let extension = name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    match extension.as_deref() {
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp") => FileType::Image,
        Some("mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "opus" | "wma") => FileType::Audio,
        Some(
            "txt" | "md" | "json" | "toml" | "yaml" | "yml" | "csv" | "log" | "ini" | "xml"
            | "rs" | "py" | "js" | "ts" | "html" | "css",
        ) => FileType::Text,
        _ => FileType::Other,
    }
}

// ── 调用 surface ─────────────────────────────────────────────────────────────

/// 发起右键的窗口面。目录条目可声明自己不在哪些 surface 出现。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentSurface {
    Main,
    QuickPanel,
    Pin,
}

impl ContentSurface {
    /// 由调用窗口标签派生：surface 不接受前端传参，避免一个窗口冒充另一个
    /// surface 取到不该出现的动作。主窗、快捷面板与 `pin-` 前缀的贴图窗口之外
    /// 一律 `None`。
    pub fn from_window_label(label: &str) -> Option<Self> {
        match label {
            "main" => Some(Self::Main),
            "quick-panel" => Some(Self::QuickPanel),
            label if label.starts_with("pin-") => Some(Self::Pin),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_source_flattens_the_typed_entry_ref() {
        let source = ContentSource::Clipboard {
            entry: ClipboardEntryRef {
                kind: ClipboardEntryKind::Image,
                id: "img-1".into(),
            },
        };
        let wire = serde_json::to_value(&source).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({"kind": "clipboard", "entry": {"kind": "image", "id": "img-1"}})
        );
        assert_eq!(source.classify(), Some(ContentKind::Image));
        let restored: ContentSource = serde_json::from_value(wire).unwrap();
        assert_eq!(restored, source);
    }

    #[test]
    fn handles_carry_identity_only_and_reject_unknown_fields() {
        let panel: ContentSource =
            serde_json::from_value(serde_json::json!({"kind": "panel_image", "id": 3, "version": 7}))
                .unwrap();
        assert_eq!(
            panel,
            ContentSource::PanelImage {
                id: 3,
                version: 7
            }
        );
        assert_eq!(panel.classify(), Some(ContentKind::Image));
        assert_eq!(
            serde_json::to_value(&panel).unwrap(),
            serde_json::json!({"kind": "panel_image", "id": 3, "version": 7})
        );
        // 多出的字段（例如把图片字节塞进句柄）直接拒绝，不静默丢弃。
        assert!(
            serde_json::from_value::<ContentSource>(
                serde_json::json!({"kind": "panel_image", "id": 3, "version": 7, "png": [1]})
            )
            .is_err()
        );
        assert!(
            serde_json::from_value::<ContentSource>(
                serde_json::json!({"kind": "screenshot", "session": 1})
            )
            .is_err(),
            "封闭枚举：未知来源种类不得被接受"
        );
    }

    #[test]
    fn stored_kinds_classify_without_storage_and_file_entries_defer() {
        let pin = ContentSource::Pin {
            label: "pin-1".into(),
            version: 2,
        };
        assert_eq!(pin.classify(), Some(ContentKind::Image));
        let file = ContentSource::Clipboard {
            entry: ClipboardEntryRef {
                kind: ClipboardEntryKind::File,
                id: "f1".into(),
            },
        };
        assert_eq!(file.classify(), None, "单路径还是多路径要读库");
        assert_eq!(
            ContentSource::Path {
                path: r"C:\pics\a.PNG".into()
            }
            .classify(),
            Some(ContentKind::File(FileType::Image))
        );
        assert_eq!(
            ContentSource::Paths {
                paths: vec![r"C:\a.png".into()]
            }
            .classify(),
            Some(ContentKind::Files),
            "即使只有一个路径，多路径句柄也不派生单目标动作"
        );
    }

    #[test]
    fn file_type_follows_the_extension_case_insensitively() {
        for (path, expected) in [
            (r"C:\pics\photo.Jpeg", FileType::Image),
            ("relative/pic.webp", FileType::Image),
            ("song.MP3", FileType::Audio),
            ("notes/README.md", FileType::Text),
            ("config.toml", FileType::Text),
            ("app.exe", FileType::Other),
            ("noextension", FileType::Other),
            (r"C:\dir.dotted\file", FileType::Other),
            ("", FileType::Other),
        ] {
            assert_eq!(file_type_of(path), expected, "{path}");
        }
    }

    #[test]
    fn surface_is_derived_from_the_calling_window_label() {
        assert_eq!(ContentSurface::from_window_label("main"), Some(ContentSurface::Main));
        assert_eq!(
            ContentSurface::from_window_label("quick-panel"),
            Some(ContentSurface::QuickPanel)
        );
        assert_eq!(ContentSurface::from_window_label("pin-1"), Some(ContentSurface::Pin));
        assert_eq!(
            ContentSurface::from_window_label("pin-spare-2"),
            Some(ContentSurface::Pin)
        );
        // 对话窗、设置页、便签、插件页、右键菜单窗口都不是内容动作的调用方。
        for label in ["chat", "settings", "sticky-1", "chord-pin", "context-menu", "", "pin"] {
            assert_eq!(ContentSurface::from_window_label(label), None, "{label}");
        }
        assert_eq!(
            serde_json::to_value(ContentSurface::QuickPanel).unwrap(),
            "quick_panel"
        );
    }
}
