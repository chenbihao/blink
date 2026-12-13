//! 内容动作目录的单测：目录自洽、按种类 / 开关过滤、绑参、结果投影与 wire fixture。

use super::*;
use crate::capability::{Capability, CapabilitySchema, InvokeContext};
use std::sync::Arc;

/// 前端 sprite 的图标清单——目录里写错图标名会渲染成空白，这里钉死。
const ICON_MANIFEST: &str = include_str!("../../../../../frontend/assets/icons/manifest.json");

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
        local_stt_selected: true,
        ..Default::default()
    }
}

fn editor_source(capability_id: &str) -> crate::editor::SourceDescriptor {
    crate::editor::SourceDescriptor::CapabilityResult {
        capability_id: capability_id.to_string(),
    }
}

/// 顶替目录里目标能力的假能力：只用来让“目标已注册且可调用”成立。
struct Stub(&'static str);

#[async_trait::async_trait]
impl Capability for Stub {
    fn id(&self) -> &str {
        self.0
    }
    fn schema(&self) -> CapabilitySchema {
        CapabilitySchema {
            name: self.0.into(),
            ..Default::default()
        }
    }
    async fn invoke(
        &self,
        _args: Value,
        _ctx: &InvokeContext<'_>,
    ) -> Result<CapabilityResult, CapabilityError> {
        unreachable!("目录测试不执行能力")
    }
}

/// 内置能力 + 已注册的翻译插件能力（内置注册表不含插件能力）。
fn with_translation() -> CapabilityRegistry {
    let registry = CapabilityRegistry::new();
    registry
        .register(Arc::new(Stub("builtin_translate_translate")))
        .unwrap();
    registry
}

fn ids(
    kind: ContentKind,
    caps: &CapabilityRegistry,
    snapshot: &PreconditionSnapshot,
) -> Vec<String> {
    let chords = crate::chord::build_default_registry();
    actions_for(
        kind,
        ContentSurface::Main,
        snapshot,
        caps,
        &chords,
        "zh",
        None,
    )
    .into_iter()
    .map(|action| action.id)
    .collect()
}

const IMAGE_ALL: [&str; 7] = [
    "image.edit",
    "image.ocr",
    "image.pin",
    "image.stage_quick_panel",
    "image.ask_ai",
    "image.save_to_clipboard",
    "image.save_as",
];
/// 翻译插件已启用时的图片菜单：识别文字之后多一个“翻译图片”。
const IMAGE_ALL_TRANSLATED: [&str; 8] = [
    "image.edit",
    "image.ocr",
    "image.translate",
    "image.pin",
    "image.stage_quick_panel",
    "image.ask_ai",
    "image.save_to_clipboard",
    "image.save_as",
];
const FILE_BASE: [&str; 4] = ["file.open", "file.reveal", "file.copy_paths", "file.copy"];
const TEXT_BASE: [&str; 4] = ["text.edit", "text.sticky", "text.ask_ai", "text.copy"];

#[test]
fn catalog_is_well_formed() {
    let mut unique = std::collections::HashSet::new();
    for action in CONTENT_ACTIONS {
        assert!(unique.insert(action.id), "重复的动作 id: {}", action.id);
        assert!(
            icon_names().iter().any(|icon| icon == action.icon),
            "{} 的图标 {} 不在前端 sprite 中",
            action.id,
            action.icon
        );
        assert_ne!(
            action.title.0, action.title.1,
            "{} 缺少中英文标题",
            action.id
        );
        assert!(!action.kinds.is_empty(), "{} 没有适用种类", action.id);
        match action.target {
            ContentTarget::Capability(_) => {
                assert!(action.bind.is_some(), "{} 缺少绑参函数", action.id)
            }
            // Interaction 启动型没有绑参，也没有能力结果可投影：结果只能是让位。
            ContentTarget::ContentEditor
            | ContentTarget::ImageEditor { .. }
            | ContentTarget::PinTranslate => {
                assert!(
                    matches!(action.result, ResultPolicy::Handoff),
                    "{} 是 Interaction 启动型，结果只能是让位",
                    action.id
                );
                assert!(
                    action.bind.is_none(),
                    "{} 是 Interaction 启动型，不应绑参",
                    action.id
                );
                if matches!(action.target, ContentTarget::ImageEditor { .. }) {
                    // 图片由执行器取料后直接交给编辑服务：不签引用。
                    assert!(
                        action.resource_use.is_none() && !action.keeps_ref,
                        "{} 是 Interaction 启动型，不应签发引用",
                        action.id
                    );
                }
            }
        }
        if matches!(action.result, ResultPolicy::Text { .. }) {
            assert!(
                matches!(action.target, ContentTarget::Capability(_)),
                "{} 的文本结果只能来自能力调用",
                action.id
            );
        }
        // 文件输入的条目只认这三种引用用途——解析器按用途决定签发路径，声明了
        // 别的用途会在执行时才失败。
        if action.input == ContentInput::File {
            assert!(
                matches!(
                    action.resource_use,
                    None
                        | Some(ResourceUse::AttachmentText)
                        | Some(ResourceUse::TranscribeAudio)
                ),
                "{} 的文件输入不支持所声明的用途 {:?}",
                action.id,
                action.resource_use
            );
            // 文本附件签给 chat_prefill 且不在执行后撤销：只能用于留给对话窗的动作，
            // 否则引用会挂到 TTL 才回收。
            assert!(
                action.resource_use != Some(ResourceUse::AttachmentText) || action.keeps_ref,
                "{} 签发了文本附件却不在执行后撤销",
                action.id
            );
        }
    }
}

#[test]
fn image_on_main_lists_every_action_in_group_order() {
    let caps = CapabilityRegistry::new();
    assert_eq!(ids(ContentKind::Image, &caps, &enabled()), IMAGE_ALL);
}

/// 文本菜单随形态细化：URL 只多“打开链接”，文件路径多“打开路径”与“定位”。
#[test]
fn text_menu_follows_the_text_form() {
    let caps = with_translation();
    let text = |form: TextForm| ids(ContentKind::Text(form), &caps, &enabled());
    assert_eq!(
        text(TextForm::Plain),
        [
            "text.edit",
            "text.translate",
            "text.sticky",
            "text.ask_ai",
            "text.copy"
        ]
    );
    assert_eq!(
        text(TextForm::Url),
        [
            "text.open_url",
            "text.edit",
            "text.translate",
            "text.sticky",
            "text.ask_ai",
            "text.copy"
        ]
    );
    assert_eq!(
        text(TextForm::FilePath),
        [
            "text.open_path",
            "text.reveal",
            "text.edit",
            "text.translate",
            "text.sticky",
            "text.ask_ai",
            "text.copy",
        ]
    );
    // 翻译插件未启用（能力未注册）时不出翻译，其余文本动作不受影响。
    let without_plugin = CapabilityRegistry::new();
    assert_eq!(
        ids(
            ContentKind::Text(TextForm::Plain),
            &without_plugin,
            &enabled()
        ),
        TEXT_BASE
    );
}

/// 文件按类型继承：静态图片一步到位；动图不提供需要静态解码的动作；音频继承
/// 转写与发送到 AI 聊天；多文件只提供整体动作。
#[test]
fn file_kinds_inherit_image_actions_except_animated() {
    let caps = CapabilityRegistry::new();
    let file = |file_type: FileType| ids(ContentKind::File(file_type), &caps, &enabled());
    assert_eq!(file(FileType::Other), FILE_BASE);
    assert_eq!(
        file(FileType::Image),
        [
            "file.open",
            "file.reveal",
            "image.edit",
            "image.ocr",
            "image.pin",
            "image.stage_quick_panel",
            "image.ask_ai",
            "image.save_to_clipboard",
            "file.copy_paths",
            "file.copy",
        ],
        "单图片文件直接提供图片动作，不再先存为图片条目；另存只对在库图片提供"
    );
    assert_eq!(
        file(FileType::AnimatedImage),
        FILE_BASE,
        "动图只提供不需要静态解码的动作"
    );
    assert_eq!(
        file(FileType::Audio),
        [
            "file.open",
            "file.reveal",
            "audio.transcribe",
            "audio.ask_ai",
            "file.copy_paths",
            "file.copy",
        ],
        "音频文件继承转写与发送到 AI 聊天"
    );
    assert_eq!(
        file(FileType::Text),
        [
            "file.open",
            "file.reveal",
            "file.ask_ai",
            "file.copy_paths",
            "file.copy"
        ],
        "文本文件多一个“问 AI”（附件引用）"
    );
    assert_eq!(
        ids(ContentKind::Files, &caps, &enabled()),
        ["file.copy_paths", "file.copy"],
        "多文件不派生单目标动作"
    );
}

#[test]
fn quick_panel_and_pin_surfaces_drop_their_excluded_actions() {
    let chords = crate::chord::build_default_registry();
    let caps = CapabilityRegistry::new();
    let on = |surface, caps: &CapabilityRegistry| {
        actions_for(
            ContentKind::Image,
            surface,
            &enabled(),
            caps,
            &chords,
            "zh",
            None,
        )
        .into_iter()
        .map(|action| action.id)
        .collect::<Vec<_>>()
    };
    assert_eq!(
        on(ContentSurface::QuickPanel, &caps),
        [
            "image.edit",
            "image.ocr",
            "image.ask_ai",
            "image.save_to_clipboard",
            "image.save_as"
        ]
    );
    // 贴图窗口不重复钉图；“编辑图片”换成带贴图来源的 `pin.edit`。
    assert_eq!(
        on(ContentSurface::Pin, &caps),
        [
            "pin.edit",
            "image.ocr",
            "image.stage_quick_panel",
            "image.ask_ai",
            "image.save_to_clipboard",
            "image.save_as"
        ]
    );
}

/// “翻译图片”是截图功能族的 Interaction：翻译插件未启用时任何 surface 都不出，
/// 启用后图片、图片文件与贴图窗口都有；它不属于任何能力，前两道闸恒通过。
#[test]
fn translate_image_needs_the_translation_plugin_and_the_screenshot_family() {
    let chords = crate::chord::build_default_registry();
    let translate = find_action("image.translate").unwrap();
    assert_eq!(translate.target, ContentTarget::PinTranslate);
    let without = CapabilityRegistry::new();
    for surface in [ContentSurface::Main, ContentSurface::QuickPanel, ContentSurface::Pin] {
        assert_eq!(
            availability(
                translate,
                ContentKind::Image,
                surface,
                &enabled(),
                &without,
                &chords
            ),
            Err(Unavailable::Plugin("builtin_translate_translate".into())),
            "{surface:?}"
        );
    }
    let caps = with_translation();
    for kind in [ContentKind::Image, ContentKind::File(FileType::Image)] {
        assert_eq!(
            availability(translate, kind, ContentSurface::Pin, &enabled(), &caps, &chords),
            Ok(()),
            "{kind:?}"
        );
    }
    // 动图不做静态解码，不提供翻译。
    assert_eq!(
        availability(
            translate,
            ContentKind::File(FileType::AnimatedImage),
            ContentSurface::Main,
            &enabled(),
            &caps,
            &chords
        ),
        Err(Unavailable::Kind)
    );
    let mut snapshot = enabled();
    snapshot.disabled_chord_actions = vec!["screenshot".into()];
    assert_eq!(
        availability(
            translate,
            ContentKind::Image,
            ContentSurface::Pin,
            &snapshot,
            &caps,
            &chords
        ),
        Err(Unavailable::Chord("screenshot".into())),
        "禁用截图条目同收识别文字与翻译图片"
    );
    // `pin.edit` 只属于贴图窗口：其余 surface 的“编辑图片”走通用图片编辑能力。
    let pin_edit = find_action("pin.edit").unwrap();
    assert_eq!(
        availability(
            pin_edit,
            ContentKind::Image,
            ContentSurface::Pin,
            &enabled(),
            &without,
            &chords
        ),
        Ok(())
    );
    for surface in [ContentSurface::Main, ContentSurface::QuickPanel] {
        assert_eq!(
            availability(pin_edit, ContentKind::Image, surface, &enabled(), &without, &chords),
            Err(Unavailable::Surface)
        );
    }
    assert_eq!(pin_edit.title, find_action("image.edit").unwrap().title);
}

/// 0.31.8：“编辑图片”改为 Interaction 启动型，但两条目录条目仍归属
/// `edit_clipboard_image`——能力不可调用或被禁用时，各个 surface 上的入口照旧不出。
#[test]
fn edit_image_stays_with_its_capability_as_an_interaction() {
    let chords = crate::chord::build_default_registry();
    let edit = find_action("image.edit").unwrap();
    let pin_edit = find_action("pin.edit").unwrap();
    for action in [edit, pin_edit] {
        assert_eq!(
            action.target,
            ContentTarget::ImageEditor {
                capability: "edit_clipboard_image"
            }
        );
        assert_eq!(action.catalog_capability(), Some("edit_clipboard_image"));
    }
    assert_eq!(edit.title, pin_edit.title, "同一条用户可见动作，文案只写一处");

    let caps = with_translation();
    let mut snapshot = enabled();
    snapshot.disabled_builtin_actions = vec!["edit_clipboard_image".into()];
    assert_eq!(
        availability(
            edit,
            ContentKind::Image,
            ContentSurface::Main,
            &snapshot,
            &caps,
            &chords
        ),
        Err(Unavailable::Disabled)
    );
    assert_eq!(
        availability(
            pin_edit,
            ContentKind::Image,
            ContentSurface::Pin,
            &snapshot,
            &caps,
            &chords
        ),
        Err(Unavailable::Disabled),
        "禁用“编辑图片”同样收掉贴图窗口的入口"
    );

    // 能力本身未注册时，归属它的 Interaction 入口也不出。
    let empty = CapabilityRegistry::try_from_entries(Vec::new()).unwrap();
    assert_eq!(
        availability(
            edit,
            ContentKind::Image,
            ContentSurface::Main,
            &enabled(),
            &empty,
            &chords
        ),
        Err(Unavailable::Capability)
    );
}

#[test]
fn screenshot_chord_disables_only_pin_and_ocr() {
    let caps = CapabilityRegistry::new();
    let mut snapshot = enabled();
    snapshot.disabled_chord_actions = vec!["screenshot".into()];
    assert_eq!(
        ids(ContentKind::Image, &caps, &snapshot),
        [
            "image.edit",
            "image.stage_quick_panel",
            "image.ask_ai",
            "image.save_to_clipboard",
            "image.save_as"
        ]
    );
    // Chord 启停只看条目名单：无关条目不影响截图族的显式声明。
    snapshot.disabled_chord_actions = vec!["edit".into(), "clipboard_history".into()];
    assert_eq!(ids(ContentKind::Image, &caps, &snapshot), IMAGE_ALL);
}

#[test]
fn followed_chords_are_derived_from_the_chord_targets() {
    let caps = CapabilityRegistry::new();
    let mut snapshot = enabled();
    snapshot.disabled_chord_actions = vec!["chat".into()];
    assert_eq!(
        ids(ContentKind::Image, &caps, &snapshot),
        [
            "image.edit",
            "image.ocr",
            "image.pin",
            "image.stage_quick_panel",
            "image.save_to_clipboard",
            "image.save_as"
        ]
    );
    snapshot.disabled_chord_actions = vec![crate::quick_panel::CHORD_ID.into()];
    assert_eq!(
        ids(ContentKind::Image, &caps, &snapshot),
        [
            "image.edit",
            "image.ocr",
            "image.pin",
            "image.ask_ai",
            "image.save_to_clipboard",
            "image.save_as"
        ]
    );
    // 截图族的显式声明不跟随任何目标能力：禁用 screenshot 不动编辑图片。
    let edit = find_action("image.edit").unwrap();
    assert!(edit.requires.is_empty());
}

/// 禁用 `edit` / `sticky` / `chat` chord 条目时，对应的文本与文件动作不出现；
/// `edit` 条目管的是内容编辑器，不牵连通用图片能力。
#[test]
fn edit_sticky_and_chat_chords_gate_their_text_actions() {
    let caps = with_translation();
    let plain = ContentKind::Text(TextForm::Plain);
    let mut snapshot = enabled();
    snapshot.disabled_chord_actions = vec!["edit".into()];
    assert_eq!(
        ids(plain, &caps, &snapshot),
        ["text.translate", "text.sticky", "text.ask_ai", "text.copy"]
    );
    // `edit` 条目管的是内容编辑器，不牵连通用图片能力（图片菜单只多翻译插件
    // 带来的“翻译图片”）。
    assert_eq!(ids(ContentKind::Image, &caps, &snapshot), IMAGE_ALL_TRANSLATED);
    snapshot.disabled_chord_actions = vec!["sticky".into()];
    assert_eq!(
        ids(plain, &caps, &snapshot),
        ["text.edit", "text.translate", "text.ask_ai", "text.copy"]
    );
    snapshot.disabled_chord_actions = vec!["chat".into()];
    assert_eq!(
        ids(plain, &caps, &snapshot),
        ["text.edit", "text.translate", "text.sticky", "text.copy"]
    );
    assert_eq!(
        ids(ContentKind::File(FileType::Text), &caps, &snapshot),
        FILE_BASE
    );
}

#[test]
fn ai_switch_gates_every_ask_ai() {
    let caps = with_translation();
    let mut snapshot = enabled();
    snapshot.ai_enabled = false;
    assert_eq!(
        ids(ContentKind::Image, &caps, &snapshot),
        [
            "image.edit",
            "image.ocr",
            "image.translate",
            "image.pin",
            "image.stage_quick_panel",
            "image.save_to_clipboard",
            "image.save_as"
        ]
    );
    assert_eq!(
        ids(ContentKind::Text(TextForm::Plain), &caps, &snapshot),
        ["text.edit", "text.translate", "text.sticky", "text.copy"]
    );
    assert_eq!(
        ids(ContentKind::File(FileType::Text), &caps, &snapshot),
        FILE_BASE
    );
    // 音频的“发送到 AI 聊天”同受 AI 开关约束，转写不受影响。
    assert_eq!(
        ids(ContentKind::File(FileType::Audio), &caps, &snapshot),
        [
            "file.open",
            "file.reveal",
            "audio.transcribe",
            "file.copy_paths",
            "file.copy"
        ]
    );
}

/// 音频动作集受 STT 两道前置约束：总开关关闭，或不在本地模式 / 未选本地模型
/// （云端文件转写尚未实现），转写与发送到 AI 聊天都不出现。
#[test]
fn stt_switches_gate_the_whole_audio_set() {
    let caps = with_translation();
    let audio = ContentKind::File(FileType::Audio);
    let mut snapshot = enabled();
    snapshot.stt_enabled = false;
    assert_eq!(ids(audio, &caps, &snapshot), FILE_BASE);
    assert_eq!(
        availability(
            find_action("audio.transcribe").unwrap(),
            audio,
            ContentSurface::Main,
            &snapshot,
            &caps,
            &crate::chord::build_default_registry()
        ),
        Err(Unavailable::SttDisabled)
    );
    snapshot = enabled();
    snapshot.local_stt_selected = false;
    assert_eq!(ids(audio, &caps, &snapshot), FILE_BASE);
    // 两个音频动作都不属于截图族，也不跟随 chord：禁用无关条目不影响。
    snapshot = enabled();
    snapshot.disabled_chord_actions = vec!["screenshot".into(), "sticky".into()];
    assert_eq!(
        ids(audio, &caps, &snapshot),
        [
            "file.open",
            "file.reveal",
            "audio.transcribe",
            "audio.ask_ai",
            "file.copy_paths",
            "file.copy"
        ]
    );
    // 用户禁用转写能力（按目标能力 id 判定）只收掉转写。
    snapshot = enabled();
    snapshot.disabled_builtin_actions = vec!["transcribe_audio".into()];
    assert_eq!(
        ids(audio, &caps, &snapshot),
        [
            "file.open",
            "file.reveal",
            "audio.ask_ai",
            "file.copy_paths",
            "file.copy"
        ]
    );
}

#[test]
fn disabled_builtin_actions_filter_by_the_target_capability() {
    let caps = with_translation();
    let mut snapshot = enabled();
    snapshot.disabled_builtin_actions = vec![
        "ocr_image".into(),
        "pin_image".into(),
        "open_url".into(),
        "reveal_in_explorer".into(),
        "create_sticky".into(),
        "copy_clipboard_file_paths".into(),
    ];
    assert_eq!(
        ids(ContentKind::Image, &caps, &snapshot),
        [
            "image.edit",
            "image.translate",
            "image.stage_quick_panel",
            "image.ask_ai",
            "image.save_to_clipboard",
            "image.save_as"
        ]
    );
    assert_eq!(
        ids(ContentKind::Text(TextForm::Url), &caps, &snapshot),
        ["text.edit", "text.translate", "text.ask_ai", "text.copy"]
    );
    assert_eq!(
        ids(ContentKind::File(FileType::Other), &caps, &snapshot),
        ["file.open", "file.copy"]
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
            "zh",
            None
        )
        .is_empty(),
        "目标能力全部未注册时图片不出动作"
    );
    // “编辑”是 Interaction 启动型，没有能力可查：领域层恒通过前两道闸，
    // 领域服务（SurfacePort）是否可用由执行器复核。
    assert_eq!(
        ids(ContentKind::Text(TextForm::Plain), &empty, &enabled()),
        ["text.edit"]
    );
    let caps = CapabilityRegistry::new();
    let ask = find_action("image.ask_ai").unwrap();
    assert_eq!(
        availability(
            ask,
            ContentKind::Image,
            ContentSurface::Main,
            &enabled(),
            &empty,
            &chords
        ),
        Err(Unavailable::Capability)
    );
    assert_eq!(
        availability(
            ask,
            ContentKind::Image,
            ContentSurface::Main,
            &enabled(),
            &caps,
            &chords
        ),
        Ok(())
    );
    // 翻译的目标是插件能力：未注册说明插件未启用，原因更具体。
    let translate = find_action("text.translate").unwrap();
    assert_eq!(
        availability(
            translate,
            ContentKind::Text(TextForm::Plain),
            ContentSurface::Main,
            &enabled(),
            &caps,
            &chords
        ),
        Err(Unavailable::Plugin("builtin_translate_translate".into()))
    );
}

#[test]
fn recheck_reports_a_stable_reason_for_each_failed_gate() {
    let chords = crate::chord::build_default_registry();
    let caps = with_translation();
    let ocr = find_action("image.ocr").unwrap();
    let ask = find_action("image.ask_ai").unwrap();
    let pin = find_action("image.pin").unwrap();
    let edit = find_action("text.edit").unwrap();
    let check = |action, kind, surface, snapshot: &PreconditionSnapshot| {
        availability(action, kind, surface, snapshot, &caps, &chords)
            .map(|_| ())
            .unwrap_err()
            .as_str()
    };
    let mut snapshot = enabled();
    snapshot.disabled_chord_actions = vec!["screenshot".into()];
    assert_eq!(
        check(ocr, ContentKind::Image, ContentSurface::Main, &snapshot),
        "chord_disabled"
    );
    snapshot.disabled_chord_actions = vec!["edit".into()];
    assert_eq!(
        check(
            edit,
            ContentKind::Text(TextForm::Plain),
            ContentSurface::Main,
            &snapshot
        ),
        "chord_disabled"
    );
    snapshot.disabled_chord_actions.clear();
    snapshot.ai_enabled = false;
    assert_eq!(
        check(ask, ContentKind::Image, ContentSurface::Main, &snapshot),
        "ai_disabled"
    );
    snapshot.ai_enabled = true;
    snapshot.stt_enabled = false;
    assert_eq!(
        check(
            find_action("audio.transcribe").unwrap(),
            ContentKind::File(FileType::Audio),
            ContentSurface::Main,
            &snapshot
        ),
        "stt_disabled"
    );
    snapshot = enabled();
    snapshot.local_stt_selected = false;
    assert_eq!(
        check(
            find_action("audio.transcribe").unwrap(),
            ContentKind::File(FileType::Audio),
            ContentSurface::Main,
            &snapshot
        ),
        "local_stt_not_selected"
    );
    let enabled = enabled();
    assert_eq!(
        check(
            pin,
            ContentKind::Image,
            ContentSurface::QuickPanel,
            &enabled
        ),
        "surface_excluded"
    );
    assert_eq!(
        check(
            pin,
            ContentKind::Text(TextForm::Plain),
            ContentSurface::Main,
            &enabled
        ),
        "kind_mismatch"
    );
    let mut disabled = enabled.clone();
    disabled.disabled_builtin_actions = vec!["pin_image".into()];
    assert_eq!(
        check(pin, ContentKind::Image, ContentSurface::Main, &disabled),
        "disabled_by_user"
    );
}

/// 每条动作都按它声明的输入形态完成绑参——守卫绑参函数与 `input` 一致
///（形态不符会在取值处 panic）。
#[test]
fn binds_every_action_with_its_declared_input() {
    let inputs = [
        (
            ContentInput::Image,
            BoundContent::Image(BoundImage {
                image_ref: "rref_img".into(),
                display: "图片.png".into(),
            }),
        ),
        (ContentInput::Text, BoundContent::Text("正文".into())),
        (
            ContentInput::File,
            BoundContent::File(BoundFile {
                path: r"C:\pics\a.png".into(),
                display: "a.png".into(),
                file_ref: Some("rref_att".into()),
            }),
        ),
        (
            ContentInput::Paths,
            BoundContent::Paths(vec![r"C:\a.png".into()]),
        ),
    ];
    for action in CONTENT_ACTIONS {
        let Some(bind) = action.bind else { continue };
        let (_, input) = inputs
            .iter()
            .find(|(shape, _)| *shape == action.input)
            .unwrap();
        assert!(bind(input).is_object(), "{} 应绑出对象参数", action.id);
    }
}

#[test]
fn binds_each_action_to_its_target_arguments() {
    let image = BoundContent::Image(BoundImage {
        image_ref: "rref_img".into(),
        display: "图片.png".into(),
    });
    let url = BoundContent::Text("  https://example.com/page  ".into());
    let text = BoundContent::Text("  Hello 世界  ".into());
    let file = BoundContent::File(BoundFile {
        path: r"C:\pics\a.png".into(),
        display: "a.png".into(),
        file_ref: Some("rref_att".into()),
    });
    let paths = BoundContent::Paths(vec![r"C:\a.png".into(), r"C:\b.png".into()]);
    let bound = |id, content: &BoundContent| {
        let action = find_action(id).unwrap();
        let ContentTarget::Capability(target) = action.target else {
            panic!("{id} 不是能力调用");
        };
        (target, action.bind.unwrap()(content))
    };
    // “编辑图片”改为 Interaction 启动型（0.31.8）：图片字节由执行器取料后交给
    // 图片编辑服务，不再签引用绑参。
    for id in [
        "image.pin",
        "image.stage_quick_panel",
        "image.save_to_clipboard",
        "image.save_as",
    ] {
        assert_eq!(
            bound(id, &image).1,
            json!({"image_ref": "rref_img"}),
            "{id}"
        );
    }
    assert_eq!(
        bound("image.ocr", &image),
        (
            "ocr_image",
            json!({"image_ref": "rref_img", "detail": "text"})
        )
    );
    assert_eq!(
        bound("image.ask_ai", &image),
        (
            "open_chat",
            json!({
                "prefill": "",
                "attachments": [{"kind": "image", "ref": "rref_img", "display": "图片.png"}],
            })
        )
    );
    // 打开类取 trim 后的目标；复制、翻译与便签保留原文；问 AI 的预填沿用 trim。
    assert_eq!(
        bound("text.open_url", &url),
        ("open_url", json!({"url": "https://example.com/page"}))
    );
    assert_eq!(
        bound("text.open_path", &text),
        ("open_path", json!({"path": "Hello 世界"}))
    );
    assert_eq!(
        bound("text.reveal", &text),
        ("reveal_in_explorer", json!({"path": "Hello 世界"}))
    );
    assert_eq!(
        bound("text.translate", &text),
        (
            "builtin_translate_translate",
            json!({"text": "  Hello 世界  "})
        )
    );
    assert_eq!(
        bound("text.copy", &text),
        ("write_clipboard", json!({"text": "  Hello 世界  "}))
    );
    assert_eq!(
        bound("text.sticky", &text),
        ("create_sticky", json!({"content": "  Hello 世界  "}))
    );
    assert_eq!(
        bound("text.ask_ai", &text),
        ("open_chat", json!({"prefill": "Hello 世界"}))
    );
    assert_eq!(
        bound("file.open", &file),
        ("open_path", json!({"path": r"C:\pics\a.png"}))
    );
    assert_eq!(
        bound("file.reveal", &file),
        ("reveal_in_explorer", json!({"path": r"C:\pics\a.png"}))
    );
    let list = json!({"paths": [r"C:\a.png", r"C:\b.png"]});
    assert_eq!(
        bound("file.copy_paths", &paths),
        ("copy_clipboard_file_paths", list.clone())
    );
    assert_eq!(bound("file.copy", &paths), ("copy_clipboard_files", list));
    assert_eq!(
        bound("file.ask_ai", &file),
        (
            "open_chat",
            json!({
                "prefill": "",
                "attachments": [{"kind": "text_file", "ref": "rref_att", "display": "a.png"}],
            })
        )
    );
    // 音频：转写只带一次性引用；发送到 AI 聊天以音频附件带入草稿，不自动发送。
    let audio = BoundContent::File(BoundFile {
        path: r"C:\recordings\note.wav".into(),
        display: "note.wav".into(),
        file_ref: Some("rref_audio".into()),
    });
    assert_eq!(
        bound("audio.transcribe", &audio),
        ("transcribe_audio", json!({"audio_ref": "rref_audio"}))
    );
    assert_eq!(
        bound("audio.ask_ai", &audio),
        (
            "open_chat",
            json!({
                "prefill": "",
                "attachments": [{"kind": "audio", "ref": "rref_audio", "display": "note.wav"}],
            })
        )
    );
    // 编辑是 Interaction 启动型：没有绑参，正文与来源由执行器直接读绑参输入。
    let edit = find_action("text.edit").unwrap();
    assert_eq!(edit.target, ContentTarget::ContentEditor);
    assert!(edit.bind.is_none());
}

#[test]
fn menu_wire_matches_the_fixture_shared_with_the_frontend() {
    let chords = crate::chord::build_default_registry();
    let wire = |surface: ContentSurface, caps: &CapabilityRegistry, language: &str| {
        actions_for(
            ContentKind::Image,
            surface,
            &enabled(),
            caps,
            &chords,
            language,
            None,
        )
    };
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../../frontend/js/shared/fixtures/content-actions-image.json"
    ))
    .unwrap();
    // 主窗、快捷面板与贴图窗口的菜单测试各读自己 surface 的那一份。
    assert_eq!(
        json!({
            "zh": wire(ContentSurface::Main, &CapabilityRegistry::new(), "zh"),
            "en": wire(ContentSurface::Main, &CapabilityRegistry::new(), "en"),
            "panel": {
                "zh": wire(ContentSurface::QuickPanel, &CapabilityRegistry::new(), "zh"),
                "en": wire(ContentSurface::QuickPanel, &CapabilityRegistry::new(), "en"),
            },
            // 贴图窗口按翻译插件已启用取：贴图菜单是唯一带“翻译图片”的图片 fixture。
            "pin": {
                "zh": wire(ContentSurface::Pin, &with_translation(), "zh"),
                "en": wire(ContentSurface::Pin, &with_translation(), "en"),
            },
        }),
        fixture,
        "前端菜单测试与真实 Rust 序列化共用 wire fixture"
    );
}

#[test]
fn text_and_file_wire_matches_the_fixture_shared_with_the_frontend() {
    let chords = crate::chord::build_default_registry();
    let caps = with_translation();
    let mut wire = serde_json::Map::new();
    for (name, kind, target) in [
        ("text_plain", ContentKind::Text(TextForm::Plain), None),
        (
            "text_url",
            ContentKind::Text(TextForm::Url),
            Some("https://example.com/page"),
        ),
        (
            "text_path",
            ContentKind::Text(TextForm::FilePath),
            Some(r"C:\Users\docs"),
        ),
        (
            "file_other",
            ContentKind::File(FileType::Other),
            Some(r"C:\Users\docs"),
        ),
        (
            "file_image",
            ContentKind::File(FileType::Image),
            Some(r"C:\pics\photo.png"),
        ),
        (
            "file_animated",
            ContentKind::File(FileType::AnimatedImage),
            Some(r"C:\pics\animation.gif"),
        ),
        (
            "file_text",
            ContentKind::File(FileType::Text),
            Some(r"C:\notes\a.md"),
        ),
        (
            "file_audio",
            ContentKind::File(FileType::Audio),
            Some(r"C:\recordings\note.wav"),
        ),
        ("files", ContentKind::Files, Some(r"C:\pics\photo.png")),
    ] {
        wire.insert(
            name.to_string(),
            json!({
                "zh": actions_for(kind, ContentSurface::Main, &enabled(), &caps, &chords, "zh", target),
                "en": actions_for(kind, ContentSurface::Main, &enabled(), &caps, &chords, "en", target),
            }),
        );
    }
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../../frontend/js/shared/fixtures/content-actions-text-file.json"
    ))
    .unwrap();
    assert_eq!(
        Value::Object(wire),
        fixture,
        "前端菜单测试与真实 Rust 序列化共用 wire fixture"
    );
}

/// 打开类动作行带作用对象摘要（有界）；其余动作与未给目标时不带该字段。
#[test]
fn open_actions_carry_a_bounded_target_summary() {
    let chords = crate::chord::build_default_registry();
    let caps = CapabilityRegistry::new();
    let long_path = format!(r"C:\{}", "长".repeat(200));
    let rows = actions_for(
        ContentKind::Text(TextForm::FilePath),
        ContentSurface::Main,
        &enabled(),
        &caps,
        &chords,
        "zh",
        Some(&format!("  {long_path}  ")),
    );
    let target = |id: &str| rows.iter().find(|row| row.id == id).unwrap().target.clone();
    for id in ["text.open_path", "text.reveal"] {
        let summary = target(id).unwrap();
        assert_eq!(summary.chars().count(), TARGET_SUMMARY_CHARS + 1, "{id}");
        assert!(summary.ends_with('…'), "{id}");
        assert!(summary.starts_with("C:\\长"), "{id}: 先 trim 再截断");
    }
    assert_eq!(target("text.edit"), None);
    assert_eq!(target("text.copy"), None);
    assert!(
        actions_for(
            ContentKind::File(FileType::Other),
            ContentSurface::Main,
            &enabled(),
            &caps,
            &chords,
            "zh",
            None
        )
        .iter()
        .all(|row| row.target.is_none()),
        "调用方没给目标时不出摘要"
    );
    let short = actions_for(
        ContentKind::Text(TextForm::Url),
        ContentSurface::Main,
        &enabled(),
        &caps,
        &chords,
        "en",
        Some("https://example.com"),
    );
    assert_eq!(short[0].target.as_deref(), Some("https://example.com"));
    assert!(
        serde_json::to_value(&rows[rows.len() - 1])
            .unwrap()
            .get("target")
            .is_none(),
        "没有摘要的行不序列化 target 字段"
    );
}

#[test]
fn outcomes_follow_the_result_policy_and_language() {
    let done = find_action("image.save_to_clipboard").unwrap();
    let ocr = find_action("image.ocr").unwrap();
    let edit = find_action("image.edit").unwrap();
    let result = CapabilityResult::Done {
        summary: "已写入图片".into(),
    };
    assert_eq!(
        project_result(edit, result.clone(), "zh").unwrap(),
        ContentActionOutcome::Handoff
    );
    // Interaction 启动型一律让位：结果由被启动的窗口接管。
    for id in ["pin.edit", "image.translate", "text.edit"] {
        assert_eq!(
            project_result(find_action(id).unwrap(), result.clone(), "zh").unwrap(),
            ContentActionOutcome::Handoff,
            "{id}"
        );
    }
    assert_eq!(
        project_result(done, result.clone(), "en").unwrap(),
        ContentActionOutcome::Done {
            message: "Saved to clipboard".into()
        }
    );
    // 让位：复制文本、复制文件、打开类——结果在系统剪贴板或外部窗口。
    for id in ["text.copy", "file.copy", "text.open_url", "file.open"] {
        assert_eq!(
            project_result(find_action(id).unwrap(), result.clone(), "zh").unwrap(),
            ContentActionOutcome::Handoff,
            "{id}"
        );
    }
    assert_eq!(
        project_result(find_action("file.copy_paths").unwrap(), result, "zh").unwrap(),
        ContentActionOutcome::Done {
            message: "已复制路径".into()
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
        project_result(
            ocr,
            CapabilityResult::Done {
                summary: String::new()
            },
            "zh"
        ),
        Err(CapabilityError::Internal { .. })
    ));

    // 翻译按整段取正文：译文恰好像 JSON 对象时也不能被当成字段拆掉。
    let translate = find_action("text.translate").unwrap();
    let translated = CapabilityResult::Text {
        content: r#"{"text":"这不是字段"}"#.into(),
        desc: None,
    };
    assert_eq!(
        project_result(translate, translated, "zh").unwrap(),
        ContentActionOutcome::Text {
            text: r#"{"text":"这不是字段"}"#.into(),
            message: "已翻译并复制".into(),
            hint: None,
            edit_source: editor_source("builtin_translate_translate"),
        }
    );
    assert_eq!(
        project_result(
            translate,
            CapabilityResult::Text {
                content: "Hello".into(),
                desc: Some("腾讯翻译".into())
            },
            "en"
        )
        .unwrap(),
        ContentActionOutcome::Text {
            text: "Hello".into(),
            message: "Translation copied".into(),
            hint: None,
            edit_source: editor_source("builtin_translate_translate"),
        }
    );
}

/// 转写：能力以单项 Items 返回，正文取 `data.text`；诊断字段（时长、引擎）不进提示。
#[test]
fn transcription_is_projected_from_the_single_item() {
    use crate::capability::ItemResult;

    let item = |data: Value| CapabilityResult::Items {
        items: vec![ItemResult {
            data,
            desc: None,
            actions: Vec::new(),
        }],
    };
    let transcribe = find_action("audio.transcribe").unwrap();
    assert_eq!(
        project_result(
            transcribe,
            item(json!({
                "text": "第一句。\n第二句。",
                "duration_ms": 4200,
                "engine_id": "funasr",
                "model_id": "sensevoice-small",
                "no_speech": false,
            })),
            "zh"
        )
        .unwrap(),
        ContentActionOutcome::Text {
            text: "第一句。\n第二句。".into(),
            message: "已转写并复制".into(),
            hint: None,
            edit_source: editor_source("transcribe_audio"),
        }
    );
    // 未检测到语音：正文为空串，照常投影（由调用面给“没有识别到文字”提示）。
    assert_eq!(
        project_result(
            transcribe,
            item(json!({ "text": "", "duration_ms": 3000, "no_speech": true })),
            "en"
        )
        .unwrap(),
        ContentActionOutcome::Text {
            text: String::new(),
            message: "Transcription copied".into(),
            hint: None,
            edit_source: editor_source("transcribe_audio"),
        }
    );
    // Items 形态不对（空列表、缺 text）或能力返回了别的变体，都是结构化错误，
    // 不会被当成“没识别到”。
    for malformed in [
        CapabilityResult::Items { items: Vec::new() },
        item(json!({ "duration_ms": 1 })),
        CapabilityResult::Done {
            summary: "ok".into(),
        },
    ] {
        assert!(matches!(
            project_result(transcribe, malformed, "zh"),
            Err(CapabilityError::Internal { .. })
        ));
    }
    // 声明单项 Items 的条目拿到 `Text` 同样报错——能力实现偏离了条目声明，
    // 不把整段文本当首项正文。
    assert!(matches!(
        project_result(
            transcribe,
            CapabilityResult::Text {
                content: "整段文本".into(),
                desc: None,
            },
            "zh"
        ),
        Err(CapabilityError::Internal { detail }) if detail.contains("非预期的结果形态")
    ));
    // 声明整段即正文的条目拿到 Items 同样报错——取法不靠猜。
    assert!(matches!(
        project_result(
            find_action("text.translate").unwrap(),
            CapabilityResult::Items { items: Vec::new() },
            "zh"
        ),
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
