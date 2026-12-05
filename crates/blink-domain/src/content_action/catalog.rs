//! 内容动作目录（0.31.0）——纯数据表，不新建执行体系。
//!
//! 每条动作含稳定 id、中英文标题、Lucide 图标名、分组、适用种类、不适用的
//! surface、目标 Capability 与绑参函数、前置条件和结果策略。它不带执行体：
//! 执行仍经 `CapabilityRegistry::invoke`（0.21 刚删除 Action 双轨，带执行体的
//! 目录等于把它请回来）。
//!
//! **可用性四道闸**（phase 0.31 §3.6）——不满足即不出现、不置灰；列表过滤与
//! 执行复核共用 [`availability`]：
//! 1. 目标能力已注册且本地 surface 可调用；
//! 2. `disabled_builtin_actions` 未禁用该动作（按目标能力 id 判定）；
//! 3. 前置条件全部满足（[`Precondition`]）；
//! 4. 内容种类与 surface 匹配。
//!
//! **Chord 启停**（§3.7）：Chord 启用 = 对应条目不在 `disabled_chord_actions` 中，
//! **不受 `chord_enabled` 全局开关影响**（快照里没有这个字段）——全局开关关的是
//! `Alt+字母` 触发机制，不是功能。这是 0.21“chord 禁用不等于功能不可用”的有意
//! 例外，范围仅限内容动作集。

use serde::Serialize;
use serde_json::{Value, json};

use super::{ContentKind, ContentSurface};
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
    /// 打开（进入编辑器等）。
    Open,
    /// 识别与转换。
    Transform,
    /// 去处（钉图、暂存、问 AI）。
    Destinations,
    /// 输出（保存到剪贴板、另存为）。
    Output,
}

// ── 绑参 ─────────────────────────────────────────────────────────────────────

/// 绑参输入：解析器把句柄解析成引用后，交给绑参函数的全部材料。
/// 字节本身不进这里——能力经 `image_ref` 从 ResourceStore 取。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundContent {
    Image(BoundImage),
}

impl BoundContent {
    /// 图片输入；条目的 `kinds` 已保证种类匹配，种类不符属目录编写错误。
    pub fn image(&self) -> &BoundImage {
        match self {
            Self::Image(image) => image,
        }
    }
}

/// 已签发的图片引用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundImage {
    /// `rref_` 引用，只授予该动作所需的 `ResourceUse`。
    pub image_ref: String,
    /// 展示名（跨窗口流转的附件用）。
    pub display: String,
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
}

// ── 结果策略 ─────────────────────────────────────────────────────────────────

/// 目录条目声明的结果策略（phase 0.31 §3.8）；提示文案随条目下发。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultPolicy {
    /// 结果呈现在别的窗口或桌面（编辑器、对话窗、贴图）：调用 surface 让位，
    /// 后续由它接管。
    Handoff,
    /// 完成即给轻提示。
    Done {
        message: (&'static str, &'static str),
    },
    /// 产出文本：写入剪贴板，并给出带预览与编辑入口的轻提示。
    Text {
        message: (&'static str, &'static str),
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
    /// 解析句柄时签发引用授予的唯一用途（最小授权）；无需引用的动作为 `None`。
    pub resource_use: Option<ResourceUse>,
    /// 引用是否在本次执行后继续有效：`true` 表示引用随结果交给别的窗口接管
    /// （问 AI 的附件由对话窗采纳），解析器不撤销；`false` 表示能力返回即撤销。
    pub keeps_ref: bool,
    /// 不出现的 surface。
    pub exclude_surfaces: &'static [ContentSurface],
    /// 目标 Capability id。
    pub target: &'static str,
    /// 绑参：把已解析的输入映射成目标能力的最终参数。
    pub bind: fn(&BoundContent) -> Value,
    pub requires: &'static [Precondition],
    pub result: ResultPolicy,
}

fn image_ref(content: &BoundContent) -> Value {
    json!({ "image_ref": content.image().image_ref })
}

fn bind_ocr(content: &BoundContent) -> Value {
    // 只要正文：行/词级坐标是截图 overlay 交互用的，菜单识别用不到。
    json!({ "image_ref": content.image().image_ref, "detail": "text" })
}

fn bind_ask_ai(content: &BoundContent) -> Value {
    let image = content.image();
    // 草稿事务：只预填不自动发送，附件由对话窗采纳时转移归属。
    json!({
        "prefill": "",
        "attachments": [{"kind": "image", "ref": image.image_ref, "display": image.display}],
    })
}

/// 动作目录。条目在组内的先后即菜单先后。
pub const CONTENT_ACTIONS: &[ContentActionDef] = &[
    ContentActionDef {
        id: "image.edit",
        title: ("编辑图片", "Edit Image"),
        icon: "pencil",
        group: ContentActionGroup::Open,
        kinds: &[ContentKind::Image],
        resource_use: Some(ResourceUse::DecodeImage),
        keeps_ref: false,
        exclude_surfaces: &[],
        target: "edit_clipboard_image",
        bind: image_ref,
        // 通用图片能力，不属于截图功能族，也不设 chord 前置。
        requires: &[],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "image.ocr",
        title: ("识别文字", "Recognize Text"),
        icon: "scan-text",
        group: ContentActionGroup::Transform,
        kinds: &[ContentKind::Image],
        resource_use: Some(ResourceUse::OcrImage),
        keeps_ref: false,
        exclude_surfaces: &[],
        target: "ocr_image",
        bind: bind_ocr,
        requires: &[Precondition::Chord(ChordGate::Explicit("screenshot"))],
        result: ResultPolicy::Text {
            message: ("已识别文字并复制", "Text recognized and copied"),
        },
    },
    ContentActionDef {
        id: "image.pin",
        title: ("钉到桌面", "Pin to Desktop"),
        icon: "pin",
        group: ContentActionGroup::Destinations,
        kinds: &[ContentKind::Image],
        resource_use: Some(ResourceUse::PinImage),
        keeps_ref: false,
        // 快捷面板已有本地的“在桌面显示”（恢复与暂存项关联的贴图），贴图窗口
        // 自身无需再钉一份。
        exclude_surfaces: &[ContentSurface::QuickPanel, ContentSurface::Pin],
        target: "pin_image",
        bind: image_ref,
        requires: &[Precondition::Chord(ChordGate::Explicit("screenshot"))],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "image.stage_quick_panel",
        title: ("暂存到快捷面板", "Stash in Quick Panel"),
        icon: "gallery-horizontal",
        group: ContentActionGroup::Destinations,
        kinds: &[ContentKind::Image],
        resource_use: Some(ResourceUse::DecodeImage),
        keeps_ref: false,
        exclude_surfaces: &[ContentSurface::QuickPanel],
        target: "stage_quick_panel_image",
        bind: image_ref,
        // 暂存能力自己没有 chord 条目，跟随打开快捷面板的 `quick_panel` 条目。
        requires: &[Precondition::Chord(ChordGate::Follows(crate::quick_panel::OPEN_CAPABILITY))],
        result: ResultPolicy::Done {
            message: ("已暂存到快捷面板", "Stashed in Quick Panel"),
        },
    },
    ContentActionDef {
        id: "image.ask_ai",
        title: ("问 AI", "Ask AI"),
        icon: "sparkles",
        group: ContentActionGroup::Destinations,
        kinds: &[ContentKind::Image],
        resource_use: Some(ResourceUse::VisionImage),
        // 附件引用随草稿流进对话窗，由它采纳后接管（adopt 时转移归属）。
        keeps_ref: true,
        exclude_surfaces: &[],
        target: "open_chat",
        bind: bind_ask_ai,
        requires: &[
            Precondition::Chord(ChordGate::Follows("open_chat")),
            Precondition::AiEnabled,
        ],
        result: ResultPolicy::Handoff,
    },
    ContentActionDef {
        id: "image.save_to_clipboard",
        title: ("保存到剪贴板", "Save to Clipboard"),
        icon: "copy",
        group: ContentActionGroup::Output,
        kinds: &[ContentKind::Image],
        resource_use: Some(ResourceUse::DecodeImage),
        keeps_ref: false,
        exclude_surfaces: &[],
        target: "write_clipboard",
        bind: image_ref,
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
        kinds: &[ContentKind::Image],
        resource_use: Some(ResourceUse::DecodeImage),
        keeps_ref: false,
        exclude_surfaces: &[],
        target: "save_image_as",
        bind: image_ref,
        requires: &[],
        result: ResultPolicy::Done {
            message: ("已另存为", "Image saved"),
        },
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
    Plugin(&'static str),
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
            Self::Plugin(_) => "plugin_unavailable",
            Self::Kind => "kind_mismatch",
            Self::Surface => "surface_excluded",
        }
    }
}

/// 本地内容动作宿主的运行时能力：主进程 + 桌面会话 + GUI surface。
/// 四道闸里与 `callable_from_local_surface` 同构的 policy 预检用它，而不是
/// `surface: None`——内容动作只会从带 GUI 的窗口发起。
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

/// 四道闸求值——列表过滤与执行复核共用的唯一入口。
///
/// `caps` / `chords` 分别是 Capability 与 Chord 注册表；`Plugin` 前置看目标
/// 插件能力是否已注册（插件禁用时其能力已被撤销）。
pub fn availability(
    action: &ContentActionDef,
    kind: ContentKind,
    surface: ContentSurface,
    snapshot: &PreconditionSnapshot,
    caps: &CapabilityRegistry,
    chords: &ChordRegistry,
) -> Result<(), Unavailable> {
    if action.exclude_surfaces.contains(&surface) {
        return Err(Unavailable::Surface);
    }
    if !action.kinds.contains(&kind) {
        return Err(Unavailable::Kind);
    }
    if !callable_from_content_host(caps, action.target) {
        return Err(Unavailable::Capability);
    }
    if snapshot
        .disabled_builtin_actions
        .iter()
        .any(|disabled| disabled == action.target)
    {
        return Err(Unavailable::Disabled);
    }
    for required in action.requires {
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
            Precondition::Plugin(capability_id) if caps.get(capability_id).is_none() => {
                return Err(Unavailable::Plugin(capability_id));
            }
            _ => {}
        }
    }
    Ok(())
}

/// 下发给菜单的动作行（已按可用性过滤、按分组与条目先后排序）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContentActionInfo {
    pub id: &'static str,
    /// 已按 `language` 解析的标题。
    pub title: String,
    pub icon: &'static str,
    pub group: ContentActionGroup,
}

/// 某内容在某 surface 上可用的动作。
pub fn actions_for(
    kind: ContentKind,
    surface: ContentSurface,
    snapshot: &PreconditionSnapshot,
    caps: &CapabilityRegistry,
    chords: &ChordRegistry,
    language: &str,
) -> Vec<ContentActionInfo> {
    let mut available: Vec<&ContentActionDef> = CONTENT_ACTIONS
        .iter()
        .filter(|action| availability(action, kind, surface, snapshot, caps, chords).is_ok())
        .collect();
    // 稳定排序：组间按分组声明序，组内保持目录条目先后。
    available.sort_by_key(|action| action.group);
    available
        .into_iter()
        .map(|action| ContentActionInfo {
            id: action.id,
            title: localized(action.title, language),
            icon: action.icon,
            group: action.group,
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
    Done { message: String },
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

/// 按条目的结果策略把 Capability 结果投影成 outcome。
pub fn project_result(
    action: &ContentActionDef,
    result: CapabilityResult,
    language: &str,
) -> Result<ContentActionOutcome, CapabilityError> {
    match action.result {
        ResultPolicy::Handoff => Ok(ContentActionOutcome::Handoff),
        ResultPolicy::Done { message } => Ok(ContentActionOutcome::Done {
            message: localized(message, language),
        }),
        ResultPolicy::Text { message } => {
            let CapabilityResult::Text { content, .. } = result else {
                return Err(CapabilityError::Internal {
                    detail: format!("内容动作 {} 返回了非文本结果", action.id),
                });
            };
            // 能力以 JSON 对象承载正文时取 `text`（如 ocr_image）；否则整段即正文。
            let parsed: Option<Value> = serde_json::from_str(&content).ok();
            let (text, hint) = match parsed.as_ref().and_then(Value::as_object) {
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
                None => (content.clone(), None),
            };
            Ok(ContentActionOutcome::Text {
                text,
                message: localized(message, language),
                hint,
                edit_source: crate::editor::SourceDescriptor::CapabilityResult {
                    capability_id: action.target.to_string(),
                },
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 前端 sprite 的图标清单——目录里写错图标名会渲染成空白，这里钉死。
    const ICON_MANIFEST: &str = include_str!("../../../../frontend/assets/icons/manifest.json");

    fn icon_names() -> Vec<String> {
        let manifest: Value = serde_json::from_str(ICON_MANIFEST).unwrap();
        manifest["icons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|icon| icon.as_str().unwrap().to_string())
            .collect()
    }

    fn enabled() -> PreconditionSnapshot {
        PreconditionSnapshot {
            ai_enabled: true,
            stt_enabled: true,
            ..Default::default()
        }
    }

    fn editor_source(capability_id: &str) -> crate::editor::SourceDescriptor {
        crate::editor::SourceDescriptor::CapabilityResult {
            capability_id: capability_id.to_string(),
        }
    }

    fn ids(
        kind: ContentKind,
        surface: ContentSurface,
        snapshot: &PreconditionSnapshot,
        chords: &ChordRegistry,
    ) -> Vec<&'static str> {
        actions_for(
            kind,
            surface,
            snapshot,
            &CapabilityRegistry::new(),
            chords,
            "zh",
        )
        .into_iter()
        .map(|action| action.id)
        .collect()
    }

    const ALL: [&str; 7] = [
        "image.edit",
        "image.ocr",
        "image.pin",
        "image.stage_quick_panel",
        "image.ask_ai",
        "image.save_to_clipboard",
        "image.save_as",
    ];

    #[test]
    fn catalog_ids_are_unique_and_icons_exist_in_the_sprite() {
        let mut unique = std::collections::HashSet::new();
        for action in CONTENT_ACTIONS {
            assert!(unique.insert(action.id), "重复的动作 id: {}", action.id);
            assert!(
                icon_names().iter().any(|icon| icon == action.icon),
                "{} 的图标 {} 不在前端 sprite 中",
                action.id,
                action.icon
            );
            assert_ne!(action.title.0, action.title.1, "{} 缺少中英文标题", action.id);
        }
    }

    #[test]
    fn image_on_main_lists_every_action_in_group_order() {
        let chords = crate::chord::build_default_registry();
        assert_eq!(ids(ContentKind::Image, ContentSurface::Main, &enabled(), &chords), ALL);
        // 非图片种类首版没有动作：文本、文件、音频动作集在后续子版本并入。
        for kind in [
            ContentKind::Text,
            ContentKind::Files,
            ContentKind::File(crate::content_action::FileType::Image),
        ] {
            assert!(ids(kind, ContentSurface::Main, &enabled(), &chords).is_empty());
        }
    }

    #[test]
    fn menu_wire_matches_the_fixture_shared_with_the_frontend() {
        let chords = crate::chord::build_default_registry();
        let wire = |surface: ContentSurface, language: &str| {
            actions_for(
                ContentKind::Image,
                surface,
                &enabled(),
                &CapabilityRegistry::new(),
                &chords,
                language,
            )
        };
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../frontend/js/shared/fixtures/content-actions-image.json"
        ))
        .unwrap();
        // 主窗与快捷面板的菜单测试各读自己 surface 的那一份。
        assert_eq!(
            json!({
                "zh": wire(ContentSurface::Main, "zh"),
                "en": wire(ContentSurface::Main, "en"),
                "panel": {
                    "zh": wire(ContentSurface::QuickPanel, "zh"),
                    "en": wire(ContentSurface::QuickPanel, "en"),
                },
            }),
            fixture,
            "前端菜单测试与真实 Rust 序列化共用 wire fixture"
        );
    }

    #[test]
    fn quick_panel_and_pin_surfaces_drop_their_excluded_actions() {
        let chords = crate::chord::build_default_registry();
        assert_eq!(
            ids(ContentKind::Image, ContentSurface::QuickPanel, &enabled(), &chords),
            ["image.edit", "image.ocr", "image.ask_ai", "image.save_to_clipboard", "image.save_as"]
        );
        assert_eq!(
            ids(ContentKind::Image, ContentSurface::Pin, &enabled(), &chords),
            ["image.edit", "image.ocr", "image.stage_quick_panel", "image.ask_ai",
                "image.save_to_clipboard", "image.save_as"]
        );
    }

    #[test]
    fn screenshot_chord_disables_only_pin_and_ocr() {
        let chords = crate::chord::build_default_registry();
        let mut snapshot = enabled();
        snapshot.disabled_chord_actions = vec!["screenshot".into()];
        assert_eq!(
            ids(ContentKind::Image, ContentSurface::Main, &snapshot, &chords),
            ["image.edit", "image.stage_quick_panel", "image.ask_ai", "image.save_to_clipboard", "image.save_as"]
        );
        // Chord 启停只看条目名单：无关条目不影响截图族的显式声明。
        snapshot.disabled_chord_actions = vec!["edit".into(), "clipboard_history".into()];
        assert_eq!(ids(ContentKind::Image, ContentSurface::Main, &snapshot, &chords), ALL);
    }

    #[test]
    fn followed_chords_are_derived_from_the_chord_targets() {
        let chords = crate::chord::build_default_registry();
        let mut snapshot = enabled();
        snapshot.disabled_chord_actions = vec!["chat".into()];
        assert_eq!(
            ids(ContentKind::Image, ContentSurface::Main, &snapshot, &chords),
            ["image.edit", "image.ocr", "image.pin", "image.stage_quick_panel", "image.save_to_clipboard", "image.save_as"]
        );
        snapshot.disabled_chord_actions = vec![crate::quick_panel::CHORD_ID.into()];
        assert_eq!(
            ids(ContentKind::Image, ContentSurface::Main, &snapshot, &chords),
            ["image.edit", "image.ocr", "image.pin", "image.ask_ai", "image.save_to_clipboard", "image.save_as"]
        );
        // 截图族的显式声明不跟随任何目标能力：禁用 screenshot 不动编辑图片。
        let edit = find_action("image.edit").unwrap();
        assert!(edit.requires.is_empty());
    }

    #[test]
    fn ai_switch_gates_only_ask_ai() {
        let chords = crate::chord::build_default_registry();
        let mut snapshot = enabled();
        snapshot.ai_enabled = false;
        assert_eq!(
            ids(ContentKind::Image, ContentSurface::Main, &snapshot, &chords),
            ["image.edit", "image.ocr", "image.pin", "image.stage_quick_panel", "image.save_to_clipboard", "image.save_as"]
        );
    }

    #[test]
    fn disabled_builtin_actions_filter_by_the_target_capability() {
        let chords = crate::chord::build_default_registry();
        let mut snapshot = enabled();
        snapshot.disabled_builtin_actions = vec!["ocr_image".into(), "pin_image".into()];
        assert_eq!(
            ids(ContentKind::Image, ContentSurface::Main, &snapshot, &chords),
            ["image.edit", "image.stage_quick_panel", "image.ask_ai", "image.save_to_clipboard", "image.save_as"]
        );
    }

    #[test]
    fn unregistered_or_uncallable_target_hides_the_action() {
        let chords = crate::chord::build_default_registry();
        let empty = CapabilityRegistry::try_from_entries(Vec::new()).unwrap();
        assert!(
            actions_for(
                ContentKind::Image,
                ContentSurface::Main,
                &enabled(),
                &empty,
                &chords,
                "zh"
            )
            .is_empty()
        );
        let caps = CapabilityRegistry::new();
        let action = find_action("image.ask_ai").unwrap();
        assert_eq!(
            availability(action, ContentKind::Image, ContentSurface::Main, &enabled(), &empty, &chords),
            Err(Unavailable::Capability)
        );
        assert_eq!(
            availability(action, ContentKind::Image, ContentSurface::Main, &enabled(), &caps, &chords),
            Ok(())
        );
    }

    #[test]
    fn recheck_reports_a_stable_reason_for_each_failed_gate() {
        let chords = crate::chord::build_default_registry();
        let caps = CapabilityRegistry::new();
        let ocr = find_action("image.ocr").unwrap();
        let ask = find_action("image.ask_ai").unwrap();
        let pin = find_action("image.pin").unwrap();
        let check = |action, kind, surface, snapshot: &PreconditionSnapshot| {
            availability(action, kind, surface, snapshot, &caps, &chords)
                .map(|_| ())
                .unwrap_err()
                .as_str()
        };
        let mut snapshot = enabled();
        snapshot.disabled_chord_actions = vec!["screenshot".into()];
        assert_eq!(check(ocr, ContentKind::Image, ContentSurface::Main, &snapshot), "chord_disabled");
        snapshot.disabled_chord_actions.clear();
        snapshot.ai_enabled = false;
        assert_eq!(check(ask, ContentKind::Image, ContentSurface::Main, &snapshot), "ai_disabled");
        let enabled = enabled();
        assert_eq!(
            check(pin, ContentKind::Image, ContentSurface::QuickPanel, &enabled),
            "surface_excluded"
        );
        assert_eq!(
            check(pin, ContentKind::Text, ContentSurface::Main, &enabled),
            "kind_mismatch"
        );
        let mut disabled = enabled.clone();
        disabled.disabled_builtin_actions = vec!["pin_image".into()];
        assert_eq!(
            check(pin, ContentKind::Image, ContentSurface::Main, &disabled),
            "disabled_by_user"
        );
    }

    #[test]
    fn binds_every_action_to_its_target_capability_arguments() {
        let content = BoundContent::Image(BoundImage {
            image_ref: "rref_abc".into(),
            display: "图片.png".into(),
        });
        let bound = |id| {
            let action = find_action(id).unwrap();
            (action.target, (action.bind)(&content))
        };
        for id in ["image.edit", "image.pin", "image.stage_quick_panel", "image.save_to_clipboard", "image.save_as"] {
            assert_eq!(bound(id).1, json!({"image_ref": "rref_abc"}), "{id}");
        }
        assert_eq!(bound("image.ocr"), ("ocr_image", json!({"image_ref": "rref_abc", "detail": "text"})));
        assert_eq!(
            bound("image.ask_ai"),
            (
                "open_chat",
                json!({
                    "prefill": "",
                    "attachments": [{"kind": "image", "ref": "rref_abc", "display": "图片.png"}],
                })
            )
        );
        // 每条动作只授予一种用途，签发时按条目取最小授权。
        for action in CONTENT_ACTIONS {
            assert!(action.resource_use.is_some(), "{} 应声明签发用途", action.id);
        }
    }

    #[test]
    fn outcomes_follow_the_result_policy_and_language() {
        let done = find_action("image.save_to_clipboard").unwrap();
        let ocr = find_action("image.ocr").unwrap();
        let edit = find_action("image.edit").unwrap();
        let result = CapabilityResult::Done {
            summary: "已写入图片".into(),
        };
        assert_eq!(project_result(edit, result.clone(), "zh").unwrap(), ContentActionOutcome::Handoff);
        assert_eq!(
            project_result(done, result, "en").unwrap(),
            ContentActionOutcome::Done {
                message: "Saved to clipboard".into()
            }
        );
        assert_eq!(
            project_result(done, CapabilityResult::Done { summary: String::new() }, "zh").unwrap(),
            ContentActionOutcome::Done {
                message: "已保存到剪贴板".into()
            }
        );

        let text = CapabilityResult::Text {
            content: r#"{"text":"第一行\n第二行","backend_used":"windows"}"#.into(),
            desc: None,
        };
        assert_eq!(
            project_result(ocr, text, "zh").unwrap(),
            ContentActionOutcome::Text {
                text: "第一行\n第二行".into(),
                message: "已识别文字并复制".into(),
                hint: None,
                edit_source: editor_source("ocr_image"),
            }
        );
        let degraded = CapabilityResult::Text {
            content: r#"{"text":"你好","backend_degrade_hint":"已降级为 Windows OCR"}"#.into(),
            desc: None,
        };
        assert_eq!(
            project_result(ocr, degraded, "en").unwrap(),
            ContentActionOutcome::Text {
                text: "你好".into(),
                message: "Text recognized and copied".into(),
                hint: Some("已降级为 Windows OCR".into()),
                edit_source: editor_source("ocr_image"),
            }
        );
        // 正文不是 JSON 对象时整段即文本，不因解析失败丢内容。
        let plain = CapabilityResult::Text {
            content: "不是 JSON 的正文".into(),
            desc: None,
        };
        assert_eq!(
            project_result(ocr, plain, "zh").unwrap(),
            ContentActionOutcome::Text {
                text: "不是 JSON 的正文".into(),
                message: "已识别文字并复制".into(),
                hint: None,
                edit_source: editor_source("ocr_image"),
            }
        );
        assert!(matches!(
            project_result(ocr, CapabilityResult::Done { summary: String::new() }, "zh"),
            Err(CapabilityError::Internal { .. })
        ));
    }

    #[test]
    fn outcome_serializes_as_a_tagged_payload_without_the_image() {
        let text = ContentActionOutcome::Text {
            text: "识别结果".into(),
            message: "已识别文字并复制".into(),
            hint: None,
            edit_source: editor_source("ocr_image"),
        };
        assert_eq!(
            serde_json::to_value(&text).unwrap(),
            json!({
                "kind": "text",
                "text": "识别结果",
                "message": "已识别文字并复制",
                // “编辑”入口的来源描述符：与 open_content_editor 的 source 同一 wire。
                "edit_source": {"kind": "capability_result", "capabilityId": "ocr_image"},
            })
        );
        assert_eq!(
            serde_json::to_value(ContentActionOutcome::Handoff).unwrap(),
            json!({"kind": "handoff"})
        );
    }
}
