//! 内容动作集（0.31）：把图片、文本、音频、文件路径上可做的操作收敛为
//! 一张按内容种类组织的动作目录（0.31.0 图片；0.31.1 文本与文件；0.31.2 音频）。
//!
//! 三层分工（phase 0.31 §3.1）：
//! - **名词**（对什么做）：[`ContentSource`] 内容句柄——前端只传身份，内容字节
//!   留在所属存储（cache 库 / 面板 `images/` / 贴图会话），种类由后端派生。
//! - **动宾搭配表**：[`catalog`] 动作目录——纯数据表，每条指向一个 Capability
//!   并说明参数怎么绑；不带执行体，不新建 trait 或 Registry。插件经 manifest
//!   贡献的条目（0.31.3）是运行时数据，见 [`plugin`]。
//! - **动词**：Capability（`CapabilityRegistry::invoke`），本模块不新增执行体系。
//!
//! 目录只读各域已有开关（`disabled_builtin_actions` / `disabled_chord_actions` /
//! AI、STT 总开关），不保存任何开关状态；列表过滤与执行复核用同一个求值函数
//! [`catalog::availability`]。内容动作不落库、不跨设备同步。

pub mod catalog;
pub mod plugin;

use serde::{Deserialize, Serialize};

use crate::clipboard::history::{ClipboardEntryKind, ClipboardEntryRef};

pub use catalog::{
    ActionGate, BoundContent, BoundFile, BoundImage, ChordGate, ContentActionDef,
    ContentActionGroup, ContentActionInfo, ContentActionOutcome, ContentInput, ContentTarget,
    Precondition, PreconditionSnapshot, ResultPolicy, Unavailable, CONTENT_ACTIONS, actions_for,
    availability, find_action, project_result, project_with,
};
pub use plugin::{
    PluginContentAction, SettingBinding, actions_from_manifest, find_plugin_action, plugin_rows,
    text_condition_met,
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
    /// 文本；按形态细化，决定打开类动作是否适用。
    Text(TextForm),
    /// 单个文件路径；按类型细化，供动作集继承（文件条目继承图片 / 音频动作）。
    File(FileType),
    /// 多个路径：只提供整体动作，不派生单目标动作。
    Files,
}

/// 文本形态——URL 与文件路径互斥，由后端读条目原文判定（见 [`text_form_of`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextForm {
    Plain,
    Url,
    FilePath,
}

/// 全部文本形态——不依赖形态的文本动作对三者都适用。
pub const ANY_TEXT: &[ContentKind] = &[
    ContentKind::Text(TextForm::Plain),
    ContentKind::Text(TextForm::Url),
    ContentKind::Text(TextForm::FilePath),
];

/// 全部单文件类型——单路径才有的动作（打开、定位，以及按类型继承的动作集）。
pub const ANY_FILE: &[ContentKind] = &[
    ContentKind::File(FileType::Image),
    ContentKind::File(FileType::AnimatedImage),
    ContentKind::File(FileType::Audio),
    ContentKind::File(FileType::Text),
    ContentKind::File(FileType::Other),
];

/// 单文件与多文件——作用于整组路径的动作（复制路径、复制文件）。
pub const ANY_PATHS: &[ContentKind] = &[
    ContentKind::File(FileType::Image),
    ContentKind::File(FileType::AnimatedImage),
    ContentKind::File(FileType::Audio),
    ContentKind::File(FileType::Text),
    ContentKind::File(FileType::Other),
    ContentKind::Files,
];

/// 文件类型。先按扩展名判定（[`file_type_of`]），图片与音频类再经列表时的
/// 有界前检复核（[`refine_file_type`]）——扩展名可能名不副实，动态 WebP 只有读
/// 文件头才能识别，音频则要确认文件此刻还在、且没超出引用上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    /// 静态图片（PNG / JPEG / WebP）：继承图片动作集。
    Image,
    /// 动图（GIF / 动态 WebP）：仅预览，不提供需要静态解码的图片动作。
    AnimatedImage,
    /// 转写链路可解的音频（RIFF/WAVE）：继承音频动作集。
    Audio,
    Text,
    Other,
}

impl ContentSource {
    /// 不读存储即可知的种类；`None` 表示要读存储才能判定（文本的形态、
    /// 剪贴板文件条目是单路径还是多路径）。`Path` 只按扩展名判定，是否为
    /// 动图 / 此刻可转写由调用方前检后经 [`refine_file_type`] 复核。
    pub fn classify(&self) -> Option<ContentKind> {
        match self {
            Self::Clipboard { entry } => match entry.kind {
                ClipboardEntryKind::Text => None,
                ClipboardEntryKind::Image => Some(ContentKind::Image),
                ClipboardEntryKind::File => None,
            },
            Self::PanelImage { .. } | Self::Pin { .. } => Some(ContentKind::Image),
            Self::Path { path } => Some(ContentKind::File(file_type_of(path))),
            Self::Paths { .. } => Some(ContentKind::Files),
        }
    }
}

/// 按扩展名判定的文本文件：文档、配置、数据与常见源码。决定单文件条目是否出「问 AI」
///（文本附件）——签发路径另会校验 UTF-8 与大小，这里只管“像不像文本”，不含可能带
/// 密钥的 `.env*`。
const TEXT_EXTENSIONS: &[&str] = &[
    // 文档与数据
    "txt", "md", "csv", "log", "json", "toml", "yaml", "yml", "ini", "xml", "svg", "tex", "bib",
    "ipynb", "lock",
    // 配置惯例
    "cfg", "conf", "properties", "gradle", "cmake", "mk", "nix", "editorconfig", "gitignore",
    "gitattributes",
    // 源码：Rust / 脚本 / Web / 系统
    "rs", "py", "js", "mjs", "cjs", "jsx", "ts", "tsx", "html", "css", "vue",
    "c", "h", "cpp", "cc", "cxx", "hpp", "hh", "cs", "go", "java", "kt", "kts", "swift", "m", "mm",
    "rb", "php", "lua", "pl", "r", "scala", "sql",
    "sh", "bash", "zsh", "bat", "cmd", "ps1", "psm1",
];

/// 没有扩展名但按惯例是纯文本的文件名（小写比较）。
const TEXT_FILE_NAMES: &[&str] = &[
    "dockerfile", "makefile", "readme", "license", "changelog", "authors", "notice", "gemfile",
    "rakefile", "justfile",
];

/// 按扩展名判定文件类型（大小写不敏感；无扩展名或未知扩展名归 `Other`）。
///
/// 只认内容链路支持的格式：图片预览与转存的 magic 白名单是 PNG / JPEG /
/// GIF / WebP，BMP 不在其中，按图片判定只会给出必然失败的动作。GIF 一律
/// 归动图（GIF 仅预览，不转静态图入库）。音频同理：文件转写只解 RIFF/WAVE
/// （PCM / 浮点采样），MP3 等压缩格式按音频判定只会给出必然失败的动作。
pub fn file_type_of(path: &str) -> FileType {
    let name = path.rsplit(['\\', '/']).next().unwrap_or_default();
    let name_lower = name.to_ascii_lowercase();
    if TEXT_FILE_NAMES.contains(&name_lower.as_str()) {
        return FileType::Text;
    }
    let extension = name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    match extension.as_deref() {
        Some("png" | "jpg" | "jpeg" | "webp") => FileType::Image,
        Some("gif") => FileType::AnimatedImage,
        Some("wav") => FileType::Audio,
        Some(extension) if TEXT_EXTENSIONS.contains(&extension) => FileType::Text,
        _ => FileType::Other,
    }
}

/// 内容前检结论——列表时有界检查文件得到，不完整解码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderSniff {
    /// 受支持的静态图片。
    Static,
    /// 动图（GIF / 动态 WebP）。
    Animated,
    /// 此刻可转写的音频：常规文件、可读、未超引用上限，且 WAV 头过了解码器的
    /// 头部校验、在时长与样本预算内。
    Audio,
    /// 此刻可作文本附件：未超附件大小上限，文件开头不是二进制、不是非 UTF-8。
    Text,
    /// 不是受支持的内容，或按策略不读取其内容（受限路径、已删除、超限）。
    NotReadable,
    /// 本次没能完成检查（I/O 通道忙、等待超时，或文件头里还看不到结论）。
    Unknown,
}

/// 用前检结论复核扩展名判定的文件类型。
///
/// 明确读不到可用的内容时归 `Other`——菜单只提供此刻能执行的动作，而不是
/// 先给出图片 / 音频动作、点击后才报错。只有 `Unknown`（瞬时的忙 / 超时，或
/// 文件头里还看不到结论）回退扩展名，真实性留给执行时的重检。
pub fn refine_file_type(by_extension: FileType, sniff: HeaderSniff) -> FileType {
    match sniff {
        HeaderSniff::Static => FileType::Image,
        HeaderSniff::Animated => FileType::AnimatedImage,
        HeaderSniff::Audio => FileType::Audio,
        HeaderSniff::Text => FileType::Text,
        HeaderSniff::NotReadable => FileType::Other,
        HeaderSniff::Unknown => by_extension,
    }
}

/// 按条目原文判定文本形态：URL 优先，与文件路径互斥（沿用打开类候选的判定
/// 次序）。判定器自带长度上限，超长文本不截断后把前缀误当完整 URL / 路径。
pub fn text_form_of(text: &str) -> TextForm {
    let trimmed = text.trim();
    if crate::context::probe::is_url(trimmed) {
        TextForm::Url
    } else if crate::context::probe::is_file_path(trimmed) {
        TextForm::FilePath
    } else {
        TextForm::Plain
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
        // 文本的形态、文件条目是单路径还是多路径，都要读存储才能判定。
        for entry in [
            ClipboardEntryRef {
                kind: ClipboardEntryKind::Text,
                id: "t1".into(),
            },
            ClipboardEntryRef {
                kind: ClipboardEntryKind::File,
                id: "f1".into(),
            },
        ] {
            let source = ContentSource::Clipboard { entry };
            assert_eq!(source.classify(), None);
        }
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
            ("clip.GIF", FileType::AnimatedImage),
            ("recording.WAV", FileType::Audio),
            ("notes/README.md", FileType::Text),
            ("config.toml", FileType::Text),
            // 0.31.x 放宽的文本扩展名：常见源码 / 脚本 / 配置。
            ("server/main.go", FileType::Text),
            ("install/script.PS1", FileType::Text),
            ("run.sh", FileType::Text),
            // 无扩展名但按惯例是纯文本的文件名。
            ("Dockerfile", FileType::Text),
            ("deploy/Makefile", FileType::Text),
            (r"C:\repo\LICENSE", FileType::Text),
            // 内容链路不支持 BMP：按图片判定只会给出必然失败的动作。
            ("scan.bmp", FileType::Other),
            // 转写链路只解 RIFF/WAVE：压缩音频同理，不按音频判定。
            ("song.MP3", FileType::Other),
            ("album.flac", FileType::Other),
            ("podcast.m4a", FileType::Other),
            ("app.exe", FileType::Other),
            // 可能带密钥的文件不按文本判定；图片扩展名不受影响。
            (".env", FileType::Other),
            ("project/.env.local", FileType::Other),
            ("photo.png", FileType::Image),
            ("noextension", FileType::Other),
            (r"C:\dir.dotted\file", FileType::Other),
            ("", FileType::Other),
        ] {
            assert_eq!(file_type_of(path), expected, "{path}");
        }
    }

    #[test]
    fn header_sniff_overrides_the_extension_unless_unreadable_now() {
        let by_extension = file_type_of("clip.webp");
        assert_eq!(refine_file_type(by_extension, HeaderSniff::Static), FileType::Image);
        assert_eq!(
            refine_file_type(by_extension, HeaderSniff::Animated),
            FileType::AnimatedImage,
            "动态 WebP 只有读文件头才能识别"
        );
        assert_eq!(
            refine_file_type(by_extension, HeaderSniff::NotReadable),
            FileType::Other,
            "读不出可用的图片内容时不提供图片动作"
        );
        assert_eq!(
            refine_file_type(by_extension, HeaderSniff::Unknown),
            FileType::Image,
            "瞬时的忙 / 超时回退扩展名，真实性留给执行时重检"
        );
        assert_eq!(
            refine_file_type(file_type_of("clip.gif"), HeaderSniff::Unknown),
            FileType::AnimatedImage
        );
        // 音频同构：文件已删、读不出或超过引用上限时不给转写与发送到 AI 聊天。
        let audio = file_type_of("note.wav");
        assert_eq!(refine_file_type(audio, HeaderSniff::Audio), FileType::Audio);
        assert_eq!(refine_file_type(audio, HeaderSniff::NotReadable), FileType::Other);
        assert_eq!(refine_file_type(audio, HeaderSniff::Unknown), FileType::Audio);
    }

    /// 0.26.10 打开类派生的判定行为（原 `item_actions` 测试迁移保留）。
    #[test]
    fn text_form_is_url_first_then_file_path_and_mutually_exclusive() {
        assert_eq!(text_form_of("  https://example.com/page  "), TextForm::Url);
        assert_eq!(text_form_of(r"C:\Users\docs"), TextForm::FilePath);
        assert_eq!(text_form_of(r"\\server\share\file.txt"), TextForm::FilePath);
        assert_eq!(text_form_of("hello world"), TextForm::Plain);
        assert_eq!(text_form_of(""), TextForm::Plain);
        // 超过 is_url 2048 上限的长文本（前缀是 URL 形态）不得误判。
        let long_url_prefix = format!("https://example.com/{}", "a".repeat(3000));
        assert_eq!(text_form_of(&long_url_prefix), TextForm::Plain);
        // 多行 / 带引号文本不按路径派生（沿用判定器）。
        assert_eq!(text_form_of("C:\\a.txt\nC:\\b.txt"), TextForm::Plain);
        assert_eq!(text_form_of("\"C:\\a.txt\""), TextForm::Plain);
        assert_eq!(text_form_of(r".\relative\a.txt"), TextForm::Plain);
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
