//! 内容动作目录（0.31）——纯数据表，不新建执行体系。
//!
//! 每条动作含稳定 id、中英文标题、Lucide 图标名、分组、适用种类、不适用的
//! surface、目标（Capability 调用或 Interaction 启动）、绑参函数、前置条件和
//! 结果策略。它不带执行体：能力调用仍经 `CapabilityRegistry::invoke`（0.21 刚
//! 删除 Action 双轨，带执行体的目录等于把它请回来）。已并入图片（0.31.0）、
//! 文本与文件（0.31.1）、音频（0.31.2）、贴图窗口与翻译贴图（0.31.3）；0.31.3
//! 起插件可经 manifest 贡献条目（见 [`super::plugin`]），与内置条目过同一套闸、
//! 走同一条执行路径，排在独立的插件分组。
//!
//! **可用性四道闸**（phase 0.31 §3.6）——不满足即不出现、不置灰；列表过滤与
//! 执行复核共用 [`availability`]：
//! 1. 目标能力已注册且本地 surface 可调用（没有归属能力的 Interaction 启动型
//!    由执行器复核领域服务是否可用）；
//! 2. `disabled_builtin_actions` 未禁用该动作（按目标或归属能力 id 判定）；
//! 3. 前置条件全部满足（[`Precondition`]）；
//! 4. 内容种类与 surface 匹配。
//!
//! **Chord 启停**（§3.7）：Chord 启用 = 对应条目不在 `disabled_chord_actions` 中，
//! **不受 `chord_enabled` 全局开关影响**（快照里没有这个字段）——全局开关关的是
//! `Alt+字母` 触发机制，不是功能。这是 0.21“chord 禁用不等于功能不可用”的有意
//! 例外，范围仅限内容动作集。

use serde::Serialize;
use serde_json::{Value, json};

use super::{ANY_FILE, ANY_PATHS, ANY_TEXT, ContentKind, ContentSurface, FileType, TextForm};
use crate::capability::{
    CapabilityError, CapabilityRegistry, CapabilityResult, InvocationOrigin, RuntimeRequirement,
};
use crate::chord::{ChordRegistry, ChordTarget};
use crate::resource::ResourceUse;

// ── 分组 ─────────────────────────────────────────────────────────────────────

/// 菜单分组，声明序即呈现序；空组不产生分隔线。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentActionGroup {
    /// 打开（打开链接 / 路径、定位、进入编辑器）。
    Open,
    /// 识别与转换。
    Transform,
    /// 去处（钉图、暂存、问 AI、发送到 AI 聊天）。
    Destinations,
    /// 输出（复制、保存到剪贴板、另存为）。
    Output,
    /// 插件经 manifest 贡献的动作：排在内置条目之后，各自成组。
    Plugins,
}

// ── 目标 ─────────────────────────────────────────────────────────────────────

/// 动作的目标（phase 0.31 §3.4）：绑参后调用的能力，或由应用层启动的 Interaction。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentTarget {
    /// 绑参后经 `CapabilityRegistry::invoke` 执行。
    Capability(&'static str),
    /// 带来源打开内容编辑器：Interaction 启动型，由应用层经编辑器领域服务
    /// （`EditorSessionService`）启动。
    /// 打开内容编辑器必须携带来源描述符（否则无法写回），而 `start_content_editor`
    /// 能力只收正文与标题——把这类动作硬塞进 Capability 会造出空壳。不经
    /// `SurfacePort::start_content_editor`：端口把 `EditorError` 摊平成无结构的
    /// `Unavailable`，会丢掉 `editor_busy` 等前端按码提示的错误码。
    ContentEditor,
    /// 按内容句柄打开图片编辑器（0.31.8）：Interaction 启动型，由应用层图片编辑
    /// 服务启动，打开时按句柄绑定类型化提交目标——复制到剪贴板、应用到贴图，
    /// 或更新面板图片。通用图片编辑能力只拿得到图片字节、拿不到来源身份，
    /// 绑不出原位写回的目标。
    ///
    /// `capability` 是这条入口的归属能力：编辑器的启动不属于它，但条目照旧受
    /// 它的注册、本地可调用与「禁用内置动作」约束，功能目录把它投影为该能力
    /// 的「内容右键」。
    ImageEditor { capability: &'static str },
    /// 以翻译贴图打开：贴出原图并显示“翻译中”，翻译覆盖（OCR → 翻译 → 嵌图
    /// 渲染 → 原地替换）由贴图窗口在自己的会话里完成——图上文字层与译文原地
    /// 替换是贴图窗口自己的 Interaction 呈现，留在贴图窗口。贴图窗口自身发起
    /// 时不经这里，由窗口覆盖为原地翻译。
    PinTranslate,
}

// ── 绑参 ─────────────────────────────────────────────────────────────────────

/// 绑参输入：解析器把句柄解析成引用或取料结果后，交给绑参函数的全部材料。
/// 图片字节不进这里——能力经 `image_ref` 从 ResourceStore 取。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundContent {
    Image(BoundImage),
    /// 条目原文。
    Text(String),
    File(BoundFile),
    /// 一组文件路径（单路径即一元列表）——整体动作的输入。
    Paths(Vec<String>),
}

/// 已签发的图片引用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundImage {
    /// `rref_` 引用，只授予该动作所需的 `ResourceUse`。
    pub image_ref: String,
    /// 展示名（跨窗口流转的附件用）。
    pub display: String,
}

/// 单个文件路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundFile {
    pub path: String,
    /// 文件名（附件展示名）。
    pub display: String,
    /// 已按条目声明的用途签发的本地文件引用——文本附件（“问 AI”）、一次性
    /// 转写引用与音频附件（音频动作集）；无需引用的动作为 `None`。
    pub file_ref: Option<String>,
}

impl BoundContent {
    fn shape(&self) -> &'static str {
        match self {
            Self::Image(_) => "image",
            Self::Text(_) => "text",
            Self::File(_) => "file",
            Self::Paths(_) => "paths",
        }
    }

    /// 图片输入；条目的 `input` 已保证形态匹配，不符属目录编写错误
    ///（单测遍历目录按声明的输入逐条绑参）。
    pub fn image(&self) -> &BoundImage {
        match self {
            Self::Image(image) => image,
            other => panic!("内容动作绑参形态不符：期待 image，得到 {}", other.shape()),
        }
    }

    /// 文本输入（完整原文，不 trim）。
    pub fn text(&self) -> &str {
        match self {
            Self::Text(text) => text,
            other => panic!("内容动作绑参形态不符：期待 text，得到 {}", other.shape()),
        }
    }

    /// 单文件输入。
    pub fn file(&self) -> &BoundFile {
        match self {
            Self::File(file) => file,
            other => panic!("内容动作绑参形态不符：期待 file，得到 {}", other.shape()),
        }
    }

    /// 已签发的本地文件引用（条目的 `resource_use` 已保证签发，缺失属目录编写
    /// 错误）。
    pub fn file_ref(&self) -> &str {
        self.file().file_ref.as_deref().unwrap_or_else(|| {
            panic!("内容动作绑参形态不符：期待已签发的文件引用，得到 {}", self.shape())
        })
    }

    /// 路径列表输入。
    pub fn paths(&self) -> &[String] {
        match self {
            Self::Paths(paths) => paths,
            other => panic!("内容动作绑参形态不符：期待 paths，得到 {}", other.shape()),
        }
    }
}

/// 绑参函数期待的输入形态；解析器据此决定把句柄解析成哪一种 [`BoundContent`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentInput {
    Image,
    Text,
    File,
    Paths,
}

// ── 前置条件 ─────────────────────────────────────────────────────────────────

/// Chord 条目门禁的两种来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChordGate {
    /// 显式声明所属功能族的 chord 条目（“截图功能族”→ `screenshot`）。
    Explicit(&'static str),
    /// 跟随以某能力为目标的 chord 条目——关系由 `ChordRegistry` 的
    /// `ChordTarget::Capability` 推导，不手写 chord id；没有 chord 指向该能力
    /// 时无门禁。
    Follows(&'static str),
}

/// 前置条件——封闭枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precondition {
    Chord(ChordGate),
    AiEnabled,
    SttEnabled,
    /// 本地 STT 模式且已选择模型——文件转写只走本地引擎，云端文件转写尚未
    /// 实现（`transcribe_audio` 返回 `Unsupported`）。
    LocalSttSelected,
    Plugin(&'static str),
}

/// 前置条件求值所读的开关快照，由调用方从各域真源取（设置页保存后下一次
/// 右键即生效，目录不缓存）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreconditionSnapshot {
    pub disabled_builtin_actions: Vec<String>,
    pub disabled_chord_actions: Vec<String>,
    pub ai_enabled: bool,
    pub stt_enabled: bool,
    pub local_stt_selected: bool,
}

// ── 结果策略 ─────────────────────────────────────────────────────────────────

/// 文本结果里正文的取法——按条目声明，不靠猜。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextExtract {
    /// 能力返回的整段内容即正文（翻译）。
    Plain,
    /// 能力以 JSON 对象承载正文：取 `text`，另有引擎降级提示
    /// `backend_degrade_hint`（`ocr_image`）；不是 JSON 对象时整段即正文。
    OcrJson,
    /// 能力以单项 `Items` 承载正文：取首项 `data.text`（`transcribe_audio`——
    /// 同项还带时长、引擎等诊断字段，菜单只要正文）。
    ItemText,
}

/// 目录条目声明的结果策略（phase 0.31 §3.8）；提示文案随条目下发。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultPolicy {
    /// 调用 surface 让位，后续由别处接管：结果呈现在别的窗口或桌面（编辑器、
    /// 对话窗、贴图、打开的外部窗口），或已进系统剪贴板、用户接下来去别处粘贴。
    Handoff,
    /// 完成即给轻提示。
    Done {
        message: (&'static str, &'static str),
    },
    /// 完成型结果：提示语取能力的 `Done.summary`，为空时回退到 `fallback`。
    DoneWithSummary {
        fallback: (&'static str, &'static str),
    },
    /// 产出文本：写入剪贴板，并给出带预览与编辑入口的轻提示。
    Text {
        message: (&'static str, &'static str),
        extract: TextExtract,
    },
}

// ── 目录条目 ─────────────────────────────────────────────────────────────────

/// 一条内容动作的完整描述。
#[derive(Debug, Clone, Copy)]
pub struct ContentActionDef {
    /// 稳定 id（如 `image.ocr`），执行时原样回传。
    pub id: &'static str,
    /// 中英文标题。
    pub title: (&'static str, &'static str),
    /// Lucide 图标名（须在前端 sprite 的 `manifest.json` 中，单测守卫）。
    pub icon: &'static str,
    pub group: ContentActionGroup,
    /// 适用种类。
    pub kinds: &'static [ContentKind],
    /// 绑参期待的输入形态。
    pub input: ContentInput,
    /// 解析句柄时签发引用授予的唯一用途（最小授权）；无需引用的动作为 `None`。
    pub resource_use: Option<ResourceUse>,
    /// 引用是否在本次执行后继续有效：`true` 表示引用随结果交给别的窗口接管
    /// （问 AI 的附件由对话窗采纳），解析器不撤销；`false` 表示能力返回即撤销。
    pub keeps_ref: bool,
    /// 菜单行是否附作用对象摘要——打开类动作用它确认将要打开的链接 / 路径。
    pub shows_target: bool,
    /// 不出现的 surface。
    pub exclude_surfaces: &'static [ContentSurface],
    pub target: ContentTarget,
    /// 绑参：把已解析的输入映射成目标能力的最终参数；Interaction 启动型为 `None`。
    pub bind: Option<fn(&BoundContent) -> Value>,
    pub requires: &'static [Precondition],
    pub result: ResultPolicy,
}

impl ContentActionDef {
    /// 这条入口在功能目录与开关下的归属能力：能力目标就是它自己，带能力关联的
    /// Interaction 入口归到关联的能力上；其余 Interaction 启动型没有归属。
    pub fn catalog_capability(&self) -> Option<&'static str> {
        match self.target {
            ContentTarget::Capability(capability_id)
            | ContentTarget::ImageEditor { capability: capability_id } => Some(capability_id),
            ContentTarget::ContentEditor | ContentTarget::PinTranslate => None,
        }
    }
}

// 图片动作适用：已存储的图片，以及静态图片文件（0.31.1 细化继承——单图片
// 文件条目一步钉图或编辑，取代“先存为图片条目”的两段式）。动图不在其中：
// 图片动作都以 PNG 字节为输入，GIF / 动态 WebP 仅预览、不做静态解码。
const IMAGE_AND_IMAGE_FILE: &[ContentKind] =
    &[ContentKind::Image, ContentKind::File(FileType::Image)];
pub(super) const URL_TEXT: &[ContentKind] = &[ContentKind::Text(TextForm::Url)];
pub(super) const PATH_TEXT: &[ContentKind] = &[ContentKind::Text(TextForm::FilePath)];
const TEXT_FILE: &[ContentKind] = &[ContentKind::File(FileType::Text)];
/// 音频动作适用：转写链路可解的音频文件。音频只来自文件——剪贴板监听不采
/// 音频，剪贴板里的音频以文件条目出现。
const AUDIO_FILE: &[ContentKind] = &[ContentKind::File(FileType::Audio)];

/// “编辑图片”在贴图窗口与其余 surface 上是同一条用户可见动作，文案只写一处。
/// 两条目录条目都由应用层图片编辑服务启动，提交目标按句柄的来源绑定。
const EDIT_IMAGE_TITLE: (&str, &str) = ("编辑图片", "Edit Image");

fn image_ref(content: &BoundContent) -> Value {
    json!({ "image_ref": content.image().image_ref })
}

fn bind_ocr(content: &BoundContent) -> Value {
    // 只要正文：行/词级坐标是截图 overlay 交互用的，菜单识别用不到。
    json!({ "image_ref": content.image().image_ref, "detail": "text" })
}

fn bind_image_ask_ai(content: &BoundContent) -> Value {
    let image = content.image();
    // 草稿事务：只预填不自动发送，附件由对话窗采纳时转移归属。
    json!({
        "prefill": "",
        "attachments": [{"kind": "image", "ref": image.image_ref, "display": image.display}],
    })
}

fn bind_url(content: &BoundContent) -> Value {
    json!({ "url": content.text().trim() })
}

fn bind_text_path(content: &BoundContent) -> Value {
    json!({ "path": content.text().trim() })
}

fn bind_text(content: &BoundContent) -> Value {
    json!({ "text": content.text() })
}

fn bind_sticky(content: &BoundContent) -> Value {
    json!({ "content": content.text() })
}

fn bind_text_ask_ai(content: &BoundContent) -> Value {
    // 预填对话输入框，不自动发送。
    json!({ "prefill": content.text().trim() })
}

fn bind_file_path(content: &BoundContent) -> Value {
    json!({ "path": content.file().path })
}

fn bind_paths(content: &BoundContent) -> Value {
    json!({ "paths": content.paths() })
}

fn bind_file_ask_ai(content: &BoundContent) -> Value {
    let file = content.file();
    json!({
        "prefill": "",
        "attachments": [{
            "kind": "text_file",
            "ref": content.file_ref(),
            "display": file.display,
        }],
    })
}

fn bind_audio_transcribe(content: &BoundContent) -> Value {
    json!({ "audio_ref": content.file_ref() })
}

fn bind_audio_ask_ai(content: &BoundContent) -> Value {
    let file = content.file();
    // 草稿事务：音频以附件带入对话窗，由模型经 transcribe_audio 转写；不自动发送。
    json!({
        "prefill": "",
        "attachments": [{"kind": "audio", "ref": content.file_ref(), "display": file.display}],
    })
}

/// 动作目录。条目在组内的先后即菜单先后。
pub const CONTENT_ACTIONS: &[ContentActionDef] = &[
    // ── 打开 ──
    ContentActionDef {
        id: "file.open",
        title: ("打开", "Open"),
        icon: "external-link",
        group: ContentActionGroup::Open,
        kinds: ANY_FILE,
        input: ContentInput::File,
        resource_use: None,
        keeps_ref: false,
        shows_target: true,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("open_path"),
        bind: Some(bind_file_path),
        requires: &[],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "file.reveal",
        title: ("资源管理器定位", "Reveal in Explorer"),
        icon: "folder-search",
        group: ContentActionGroup::Open,
        kinds: ANY_FILE,
        input: ContentInput::File,
        resource_use: None,
        keeps_ref: false,
        shows_target: true,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("reveal_in_explorer"),
        bind: Some(bind_file_path),
        requires: &[],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "text.open_url",
        title: ("打开链接", "Open URL"),
        icon: "external-link",
        group: ContentActionGroup::Open,
        kinds: URL_TEXT,
        input: ContentInput::Text,
        resource_use: None,
        keeps_ref: false,
        shows_target: true,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("open_url"),
        bind: Some(bind_url),
        requires: &[],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "text.open_path",
        title: ("打开路径", "Open Path"),
        icon: "folder-open",
        group: ContentActionGroup::Open,
        kinds: PATH_TEXT,
        input: ContentInput::Text,
        resource_use: None,
        keeps_ref: false,
        shows_target: true,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("open_path"),
        bind: Some(bind_text_path),
        requires: &[],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "text.reveal",
        title: ("资源管理器定位", "Reveal in Explorer"),
        icon: "folder-search",
        group: ContentActionGroup::Open,
        kinds: PATH_TEXT,
        input: ContentInput::Text,
        resource_use: None,
        keeps_ref: false,
        shows_target: true,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("reveal_in_explorer"),
        bind: Some(bind_text_path),
        requires: &[],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "image.edit",
        title: EDIT_IMAGE_TITLE,
        icon: "pencil",
        group: ContentActionGroup::Open,
        kinds: IMAGE_AND_IMAGE_FILE,
        input: ContentInput::Image,
        // Interaction 启动型：不签引用，图片由执行器取料后直接交给图片编辑服务。
        resource_use: None,
        keeps_ref: false,
        shows_target: false,
        // 贴图窗口的“编辑图片”是 `pin.edit`：同一条用户可见动作，菜单 id 不同。
        exclude_surfaces: &[ContentSurface::Pin],
        target: ContentTarget::ImageEditor {
            capability: "edit_clipboard_image",
        },
        bind: None,
        // 通用图片能力，不属于截图功能族，也不设 chord 前置。
        requires: &[],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "pin.edit",
        title: EDIT_IMAGE_TITLE,
        icon: "pencil",
        group: ContentActionGroup::Open,
        kinds: &[ContentKind::Image],
        input: ContentInput::Image,
        // Interaction 启动型：不签引用，贴图窗口与图片版本由执行器取料后交给服务。
        resource_use: None,
        keeps_ref: false,
        shows_target: false,
        exclude_surfaces: &[ContentSurface::Main, ContentSurface::QuickPanel],
        target: ContentTarget::ImageEditor {
            capability: "edit_clipboard_image",
        },
        bind: None,
        requires: &[],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "text.edit",
        title: ("编辑", "Edit"),
        icon: "pencil",
        group: ContentActionGroup::Open,
        kinds: ANY_TEXT,
        input: ContentInput::Text,
        resource_use: None,
        keeps_ref: false,
        shows_target: false,
        exclude_surfaces: &[],
        target: ContentTarget::ContentEditor,
        bind: None,
        // 跟随打开内容编辑器的 `edit` 条目。
        requires: &[Precondition::Chord(ChordGate::Follows(
            "start_content_editor",
        ))],
        result: ResultPolicy::Handoff,
    },
    // ── 识别与转换 ──
    ContentActionDef {
        id: "image.ocr",
        title: ("识别文字", "Recognize Text"),
        icon: "scan-text",
        group: ContentActionGroup::Transform,
        kinds: IMAGE_AND_IMAGE_FILE,
        input: ContentInput::Image,
        resource_use: Some(ResourceUse::OcrImage),
        keeps_ref: false,
        shows_target: false,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("ocr_image"),
        bind: Some(bind_ocr),
        requires: &[Precondition::Chord(ChordGate::Explicit("screenshot"))],
        result: ResultPolicy::Text {
            message: ("已识别文字并复制", "Text recognized and copied"),
            extract: TextExtract::OcrJson,
        },
    },
    ContentActionDef {
        id: "image.translate",
        title: ("翻译图片", "Translate Image"),
        icon: "languages",
        group: ContentActionGroup::Transform,
        kinds: IMAGE_AND_IMAGE_FILE,
        // 图片字节直接交给贴图窗口（同进程），不签引用。
        input: ContentInput::Image,
        resource_use: None,
        keeps_ref: false,
        shows_target: false,
        exclude_surfaces: &[],
        target: ContentTarget::PinTranslate,
        bind: None,
        // 属于截图功能族；翻译由翻译插件完成，插件未启用时无从翻译。
        requires: &[
            Precondition::Chord(ChordGate::Explicit("screenshot")),
            Precondition::Plugin("builtin_translate_translate"),
        ],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "text.translate",
        title: ("翻译", "Translate"),
        icon: "languages",
        group: ContentActionGroup::Transform,
        kinds: ANY_TEXT,
        input: ContentInput::Text,
        resource_use: None,
        keeps_ref: false,
        shows_target: false,
        exclude_surfaces: &[],
        // 目标语言等由翻译插件按自身配置解析，这里只给正文。
        target: ContentTarget::Capability("builtin_translate_translate"),
        bind: Some(bind_text),
        requires: &[Precondition::Plugin("builtin_translate_translate")],
        result: ResultPolicy::Text {
            message: ("已翻译并复制", "Translation copied"),
            extract: TextExtract::Plain,
        },
    },
    ContentActionDef {
        id: "audio.transcribe",
        title: ("转写为文字", "Transcribe to Text"),
        icon: "audio-lines",
        group: ContentActionGroup::Transform,
        kinds: AUDIO_FILE,
        input: ContentInput::File,
        resource_use: Some(ResourceUse::TranscribeAudio),
        // 一次性授权：转写消费后即失效，能力返回再由守卫撤销。
        keeps_ref: false,
        shows_target: false,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("transcribe_audio"),
        bind: Some(bind_audio_transcribe),
        requires: &[Precondition::SttEnabled, Precondition::LocalSttSelected],
        result: ResultPolicy::Text {
            message: ("已转写并复制", "Transcription copied"),
            extract: TextExtract::ItemText,
        },
    },
    // ── 去处 ──
    ContentActionDef {
        id: "image.pin",
        title: ("钉到桌面", "Pin to Desktop"),
        icon: "pin",
        group: ContentActionGroup::Destinations,
        kinds: IMAGE_AND_IMAGE_FILE,
        input: ContentInput::Image,
        resource_use: Some(ResourceUse::PinImage),
        keeps_ref: false,
        shows_target: false,
        // 快捷面板已有本地的“在桌面显示”（恢复与暂存项关联的贴图），贴图窗口
        // 自身无需再钉一份。
        exclude_surfaces: &[ContentSurface::QuickPanel, ContentSurface::Pin],
        target: ContentTarget::Capability("pin_image"),
        bind: Some(image_ref),
        requires: &[Precondition::Chord(ChordGate::Explicit("screenshot"))],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "image.stage_quick_panel",
        title: ("暂存到快捷面板", "Stash in Quick Panel"),
        icon: "gallery-horizontal",
        group: ContentActionGroup::Destinations,
        kinds: IMAGE_AND_IMAGE_FILE,
        input: ContentInput::Image,
        resource_use: Some(ResourceUse::DecodeImage),
        keeps_ref: false,
        shows_target: false,
        exclude_surfaces: &[ContentSurface::QuickPanel],
        target: ContentTarget::Capability("stage_quick_panel_image"),
        bind: Some(image_ref),
        // 暂存能力自己没有 chord 条目，跟随打开快捷面板的 `quick_panel` 条目。
        requires: &[Precondition::Chord(ChordGate::Follows(
            crate::quick_panel::OPEN_CAPABILITY,
        ))],
        result: ResultPolicy::Done {
            message: ("已暂存到快捷面板", "Stashed in Quick Panel"),
        },
    },
    ContentActionDef {
        id: "image.ask_ai",
        title: ("问 AI", "Ask AI"),
        icon: "sparkles",
        group: ContentActionGroup::Destinations,
        kinds: IMAGE_AND_IMAGE_FILE,
        input: ContentInput::Image,
        resource_use: Some(ResourceUse::VisionImage),
        // 附件引用随草稿流进对话窗，由它采纳后接管（adopt 时转移归属）。
        keeps_ref: true,
        shows_target: false,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("open_chat"),
        bind: Some(bind_image_ask_ai),
        requires: &[
            Precondition::Chord(ChordGate::Follows("open_chat")),
            Precondition::AiEnabled,
        ],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "text.sticky",
        title: ("钉为便签", "Sticky Note"),
        icon: "sticky-note",
        group: ContentActionGroup::Destinations,
        kinds: ANY_TEXT,
        input: ContentInput::Text,
        resource_use: None,
        keeps_ref: false,
        shows_target: false,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("create_sticky"),
        bind: Some(bind_sticky),
        requires: &[Precondition::Chord(ChordGate::Follows("create_sticky"))],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "text.ask_ai",
        title: ("问 AI", "Ask AI"),
        icon: "sparkles",
        group: ContentActionGroup::Destinations,
        kinds: ANY_TEXT,
        input: ContentInput::Text,
        resource_use: None,
        keeps_ref: false,
        shows_target: false,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("open_chat"),
        bind: Some(bind_text_ask_ai),
        requires: &[
            Precondition::Chord(ChordGate::Follows("open_chat")),
            Precondition::AiEnabled,
        ],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "file.ask_ai",
        title: ("问 AI", "Ask AI"),
        icon: "sparkles",
        group: ContentActionGroup::Destinations,
        // 只有文本文件能按附件引用带入对话；图片文件经图片动作集的“问 AI”。
        kinds: TEXT_FILE,
        input: ContentInput::File,
        resource_use: Some(ResourceUse::AttachmentText),
        // 文本附件引用同图片附件：留给对话窗采纳后接管。
        keeps_ref: true,
        shows_target: false,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("open_chat"),
        bind: Some(bind_file_ask_ai),
        requires: &[
            Precondition::Chord(ChordGate::Follows("open_chat")),
            Precondition::AiEnabled,
        ],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "audio.ask_ai",
        title: ("发送到 AI 聊天", "Send to AI Chat"),
        icon: "sparkles",
        group: ContentActionGroup::Destinations,
        kinds: AUDIO_FILE,
        input: ContentInput::File,
        resource_use: Some(ResourceUse::TranscribeAudio),
        // 音频附件引用留给对话窗采纳；转写由模型在对话里经 transcribe_audio 完成。
        keeps_ref: true,
        shows_target: false,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("open_chat"),
        bind: Some(bind_audio_ask_ai),
        requires: &[
            Precondition::Chord(ChordGate::Follows("open_chat")),
            Precondition::AiEnabled,
            Precondition::SttEnabled,
            Precondition::LocalSttSelected,
        ],
        result: ResultPolicy::Handoff,
    },
    // ── 输出 ──
    ContentActionDef {
        id: "image.save_to_clipboard",
        title: ("保存到剪贴板", "Save to Clipboard"),
        icon: "copy",
        group: ContentActionGroup::Output,
        kinds: IMAGE_AND_IMAGE_FILE,
        input: ContentInput::Image,
        resource_use: Some(ResourceUse::DecodeImage),
        keeps_ref: false,
        shows_target: false,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("write_clipboard"),
        bind: Some(image_ref),
        requires: &[],
        result: ResultPolicy::Done {
            message: ("已保存到剪贴板", "Saved to clipboard"),
        },
    },
    ContentActionDef {
        id: "image.save_as",
        title: ("另存为…", "Save As…"),
        icon: "save",
        group: ContentActionGroup::Output,
        // 只对已存储的图片：文件本身已在磁盘上，另存为与资源管理器的复制重复。
        kinds: &[ContentKind::Image],
        input: ContentInput::Image,
        resource_use: Some(ResourceUse::DecodeImage),
        keeps_ref: false,
        shows_target: false,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("save_image_as"),
        bind: Some(image_ref),
        requires: &[],
        result: ResultPolicy::Done {
            message: ("已另存为", "Image saved"),
        },
    },
    ContentActionDef {
        id: "text.copy",
        title: ("复制", "Copy"),
        icon: "copy",
        group: ContentActionGroup::Output,
        kinds: ANY_TEXT,
        input: ContentInput::Text,
        resource_use: None,
        keeps_ref: false,
        shows_target: false,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("write_clipboard"),
        bind: Some(bind_text),
        requires: &[],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "file.copy_paths",
        title: ("复制路径", "Copy Path"),
        icon: "list",
        group: ContentActionGroup::Output,
        kinds: ANY_PATHS,
        input: ContentInput::Paths,
        resource_use: None,
        keeps_ref: false,
        shows_target: false,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("copy_clipboard_file_paths"),
        bind: Some(bind_paths),
        requires: &[],
        result: ResultPolicy::Done {
            message: ("已复制路径", "Paths copied"),
        },
    },
    ContentActionDef {
        id: "file.copy",
        title: ("复制文件", "Copy File"),
        icon: "copy",
        group: ContentActionGroup::Output,
        kinds: ANY_PATHS,
        input: ContentInput::Paths,
        resource_use: None,
        keeps_ref: false,
        shows_target: false,
        exclude_surfaces: &[],
        target: ContentTarget::Capability("copy_clipboard_files"),
        bind: Some(bind_paths),
        requires: &[],
        result: ResultPolicy::Handoff,
    },
];

/// 按 id 查目录条目。
pub fn find_action(action_id: &str) -> Option<&'static ContentActionDef> {
    CONTENT_ACTIONS.iter().find(|action| action.id == action_id)
}

fn localized(pair: (&str, &str), language: &str) -> String {
    if language.starts_with("en") {
        pair.1.to_string()
    } else {
        pair.0.to_string()
    }
}

/// 作用对象摘要的字符上限——菜单文案展示用，完整目标在绑参里，不进菜单协议。
const TARGET_SUMMARY_CHARS: usize = 120;

/// 按字符数截断（UTF-8 边界安全；`string_slice` 由 clippy deny）。
fn summarize_target(target: &str) -> String {
    let mut chars = target.trim().chars();
    let summary: String = chars.by_ref().take(TARGET_SUMMARY_CHARS).collect();
    if chars.next().is_some() {
        format!("{summary}…")
    } else {
        summary
    }
}

// ── 可用性 ───────────────────────────────────────────────────────────────────

/// 不可用原因（结构化，供执行复核的错误详情与日志使用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    /// 目标能力未注册，或本地 surface 不可调用。
    Capability,
    /// `disabled_builtin_actions` 禁用了目标能力。
    Disabled,
    /// 被禁用的 chord 条目 id（显式声明或由 `ChordTarget::Capability` 推导）。
    Chord(String),
    AiDisabled,
    SttDisabled,
    /// 不是本地 STT 模式，或尚未选择本地模型。
    LocalSttNotSelected,
    /// 目标是插件能力而它未注册——插件未启用、未安装或已更新掉这个 tool。
    Plugin(String),
    /// 插件动作有必填参数绑定到插件设置，而这项设置此刻没有可用的值（参数名）。
    PluginSetting(String),
    /// 内容种类不适用。
    Kind,
    /// 条目声明不在该 surface 出现。
    Surface,
}

impl Unavailable {
    /// 稳定的 snake_case 原因码（进 IPC 错误详情）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Capability => "capability_unavailable",
            Self::Disabled => "disabled_by_user",
            Self::Chord(_) => "chord_disabled",
            Self::AiDisabled => "ai_disabled",
            Self::SttDisabled => "stt_disabled",
            Self::LocalSttNotSelected => "local_stt_not_selected",
            Self::Plugin(_) => "plugin_unavailable",
            Self::PluginSetting(_) => "plugin_setting_missing",
            Self::Kind => "kind_mismatch",
            Self::Surface => "surface_excluded",
        }
    }
}

/// 本地内容动作宿主的运行时能力：主进程 + 桌面会话 + GUI surface。
/// 四道闸里的 policy 预检用它检查目标能力——来源须对 `LocalSurface` 放行、
/// 运行时要求须满足，正是注册表 invoke 一个能力前要过的同两项检查；而不是拿
/// `surface: None` 检查，内容动作只会从带 GUI 的窗口发起。
fn host_runtime() -> RuntimeRequirement {
    RuntimeRequirement::MAIN_PROCESS
        .union(RuntimeRequirement::GUI_SURFACE)
        .union(RuntimeRequirement::DESKTOP_SESSION)
}

/// 目标能力已注册且本地 surface 可调用。
fn callable_from_content_host(registry: &CapabilityRegistry, capability_id: &str) -> bool {
    let Some(capability) = registry.get(capability_id) else {
        return false;
    };
    let policy = capability.policy();
    policy.allows_origin(InvocationOrigin::LocalSurface) && policy.runtime_satisfied(host_runtime())
}

/// Chord 门禁是否把该条目关掉。
fn chord_disables(
    gate: ChordGate,
    chords: &ChordRegistry,
    disabled_chord_actions: &[String],
) -> Option<Unavailable> {
    let chord_id = match gate {
        ChordGate::Explicit(id) => Some(id.to_string()),
        ChordGate::Follows(capability_id) => chords
            .actions_iter()
            .find(|action| {
                matches!(
                    action.target(),
                    ChordTarget::Capability {
                        capability_id: target,
                        ..
                    } if target == capability_id
                )
            })
            .map(|action| action.id().to_string()),
    };
    chord_id
        .filter(|id| disabled_chord_actions.iter().any(|disabled| disabled == id))
        .map(Unavailable::Chord)
}

/// 四道闸求值所需的条目信息。
///
/// 内置目录的静态条目（[`ContentActionDef`]）与插件经 manifest 贡献的运行时条目
/// 都实现它——列表过滤与执行复核共用同一个 [`availability`]，不因动作来自哪里
/// 而分叉出第二套闸。
pub trait ActionGate {
    fn id(&self) -> &str;
    /// 适用种类。
    fn kinds(&self) -> &[ContentKind];
    /// 不出现的 surface。
    fn excluded_on(&self) -> &[ContentSurface];
    /// 目标能力；没有归属能力的 Interaction 启动型为 `None`——前两道闸对它恒
    /// 通过，领域服务是否可用由执行器在启动时复核。
    fn capability(&self) -> Option<&str>;
    /// 目标就是插件能力：未注册的含义是插件未启用，原因更具体。
    fn plugin_target(&self) -> bool {
        self.capability()
            .is_some_and(|capability_id| {
                self.requires().iter().any(|required| {
                    matches!(required, Precondition::Plugin(plugin) if *plugin == capability_id)
                })
            })
    }
    fn requires(&self) -> &[Precondition];
}

impl ActionGate for ContentActionDef {
    fn id(&self) -> &str {
        self.id
    }
    fn kinds(&self) -> &[ContentKind] {
        self.kinds
    }
    fn excluded_on(&self) -> &[ContentSurface] {
        self.exclude_surfaces
    }
    fn capability(&self) -> Option<&str> {
        self.catalog_capability()
    }
    fn requires(&self) -> &[Precondition] {
        self.requires
    }
}

/// 四道闸求值——列表过滤与执行复核共用的唯一入口。
///
/// `caps` / `chords` 分别是 Capability 与 Chord 注册表；`Plugin` 前置看目标
/// 插件能力是否已注册（插件禁用时其能力已被撤销）。没有归属能力的 Interaction
/// 启动型没有能力可查：第 1、2 道闸对它恒通过，领域服务是否可用由执行器在启动时
/// 复核；带能力关联的（如图片编辑器）照常过这两道闸。
pub fn availability(
    action: &dyn ActionGate,
    kind: ContentKind,
    surface: ContentSurface,
    snapshot: &PreconditionSnapshot,
    caps: &CapabilityRegistry,
    chords: &ChordRegistry,
) -> Result<(), Unavailable> {
    if action.excluded_on().contains(&surface) {
        return Err(Unavailable::Surface);
    }
    if !action.kinds().contains(&kind) {
        return Err(Unavailable::Kind);
    }
    if let Some(capability_id) = action.capability() {
        if !callable_from_content_host(caps, capability_id) {
            // 目标就是插件能力时，未注册的含义是插件未启用——给出更具体的原因。
            return Err(if action.plugin_target() {
                Unavailable::Plugin(capability_id.to_string())
            } else {
                Unavailable::Capability
            });
        }
        if snapshot
            .disabled_builtin_actions
            .iter()
            .any(|disabled| disabled == capability_id)
        {
            return Err(Unavailable::Disabled);
        }
    }
    for required in action.requires() {
        match required {
            Precondition::Chord(gate) => {
                if let Some(unavailable) =
                    chord_disables(*gate, chords, &snapshot.disabled_chord_actions)
                {
                    return Err(unavailable);
                }
            }
            Precondition::AiEnabled if !snapshot.ai_enabled => return Err(Unavailable::AiDisabled),
            Precondition::SttEnabled if !snapshot.stt_enabled => {
                return Err(Unavailable::SttDisabled);
            }
            Precondition::LocalSttSelected if !snapshot.local_stt_selected => {
                return Err(Unavailable::LocalSttNotSelected);
            }
            Precondition::Plugin(capability_id) if caps.get(capability_id).is_none() => {
                return Err(Unavailable::Plugin(capability_id.to_string()));
            }
            _ => {}
        }
    }
    Ok(())
}

/// 下发给菜单的动作行（已按可用性过滤、按分组与条目先后排序）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContentActionInfo {
    /// 稳定 id：内置条目如 `image.ocr`，插件条目如 `plugin.{plugin_id}.{id}`；
    /// 执行时原样回传。
    pub id: String,
    /// 已按 `language` 解析的标题。
    pub title: String,
    pub icon: &'static str,
    pub group: ContentActionGroup,
    /// 作用对象摘要（仅声明了 `shows_target` 的动作；调用方给出内容所指的目标）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// 某内容在某 surface 上可用的内置动作。
///
/// `target` 是内容所指的目标（链接、路径），只用于打开类动作行的摘要；
/// 调用方从存储取内容后给出，菜单协议里只出现有界的摘要。插件贡献的条目不在
/// 这里——它们是运行时数据，由 [`super::plugin::plugin_rows`] 按同样的闸追加。
pub fn actions_for(
    kind: ContentKind,
    surface: ContentSurface,
    snapshot: &PreconditionSnapshot,
    caps: &CapabilityRegistry,
    chords: &ChordRegistry,
    language: &str,
    target: Option<&str>,
) -> Vec<ContentActionInfo> {
    let mut available: Vec<&ContentActionDef> = CONTENT_ACTIONS
        .iter()
        .filter(|action| availability(*action, kind, surface, snapshot, caps, chords).is_ok())
        .collect();
    // 稳定排序：组间按分组声明序，组内保持目录条目先后。
    available.sort_by_key(|action| action.group);
    available
        .into_iter()
        .map(|action| ContentActionInfo {
            id: action.id.to_string(),
            title: localized(action.title, language),
            icon: action.icon,
            group: action.group,
            target: if action.shows_target {
                target.map(summarize_target)
            } else {
                None
            },
        })
        .collect()
}

// ── 结果承接 ─────────────────────────────────────────────────────────────────

/// `run_content_action` 的返回投影：调用 surface 据此呈现，后端不替它收尾
/// （不隐藏主窗，由 surface 决定）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContentActionOutcome {
    /// 调用 surface 让位。
    Handoff,
    Done {
        message: String,
    },
    Text {
        text: String,
        message: String,
        /// 引擎附带的降级提示（如显式选择的 OCR 引擎未安装），有则一并展示。
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
        /// 轻提示里“编辑”入口的来源描述符——带来源打开内容编辑器，
        /// 以目标能力 id 记录这段文本的出处。
        edit_source: crate::editor::SourceDescriptor,
    },
}

/// 按内置条目的结果策略把 Capability 结果投影成 outcome。
pub fn project_result(
    action: &ContentActionDef,
    result: CapabilityResult,
    language: &str,
) -> Result<ContentActionOutcome, CapabilityError> {
    // 让位 / 完成类策略不读目标；文本结果只来自能力调用（单测遍历目录守卫），
    // Interaction 启动型不会带着文本结果走到这里。
    let capability_id = match action.target {
        ContentTarget::Capability(capability_id) => capability_id,
        _ => "",
    };
    project_with(action.result, action.id, capability_id, result, language)
}

/// 按结果策略把 Capability 结果投影成 outcome——内置条目与插件贡献的条目共用。
///
/// `capability_id` 是产出这段文本的能力：轻提示里“编辑”入口的出处记它。
pub fn project_with(
    policy: ResultPolicy,
    action_id: &str,
    capability_id: &str,
    result: CapabilityResult,
    language: &str,
) -> Result<ContentActionOutcome, CapabilityError> {
    match policy {
        ResultPolicy::Handoff => Ok(ContentActionOutcome::Handoff),
        ResultPolicy::Done { message } => Ok(ContentActionOutcome::Done {
            message: localized(message, language),
        }),
        ResultPolicy::DoneWithSummary { fallback } => {
            let CapabilityResult::Done { summary } = result else {
                return Err(CapabilityError::Internal {
                    detail: format!("内容动作 {} 返回了非完成结果", action_id),
                });
            };
            // 能力自己的 summary 就是提示语；空白（含纯空格）视为没写，回退目录文案。
            let message = if summary.trim().is_empty() {
                localized(fallback, language)
            } else {
                summary
            };
            Ok(ContentActionOutcome::Done { message })
        }
        ResultPolicy::Text { message, extract } => {
            // 正文按条目声明的取法从结果里取：`Text` 的整段内容，或单项 `Items`
            // 的首项字段。声明了单项 `Items` 的条目不收 `Text`——形态不符属能力
            // 实现偏离声明，按内部错误报出而不是把整段文本当首项正文。
            let content = match (result, extract) {
                (CapabilityResult::Text { .. }, TextExtract::ItemText) => {
                    return Err(CapabilityError::Internal {
                        detail: format!("内容动作 {} 返回了非预期的结果形态", action_id),
                    });
                }
                (CapabilityResult::Text { content, .. }, _) => content,
                (CapabilityResult::Items { items }, TextExtract::ItemText) => items
                    .first()
                    .and_then(|item| item.data.get("text"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| CapabilityError::Internal {
                        detail: format!("内容动作 {} 的结果缺少 text 字段", action_id),
                    })?,
                _ => {
                    return Err(CapabilityError::Internal {
                        detail: format!("内容动作 {} 返回了非文本结果", action_id),
                    });
                }
            };
            let (text, hint) = match extract {
                TextExtract::Plain | TextExtract::ItemText => (content, None),
                TextExtract::OcrJson => {
                    // 能力以 JSON 对象承载正文时取 `text`；否则整段即正文。
                    let parsed: Option<Value> = serde_json::from_str(&content).ok();
                    match parsed.as_ref().and_then(Value::as_object) {
                        Some(object) => (
                            object
                                .get("text")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string(),
                            object
                                .get("backend_degrade_hint")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                        ),
                        None => (content, None),
                    }
                }
            };
            Ok(ContentActionOutcome::Text {
                text,
                message: localized(message, language),
                hint,
                edit_source: crate::editor::SourceDescriptor::CapabilityResult {
                    capability_id: capability_id.to_string(),
                },
            })
        }
    }
}

#[cfg(test)]
mod tests;
