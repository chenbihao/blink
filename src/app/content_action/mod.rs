//! 内容动作应用层（0.31.0）：句柄 → 能力输入的解析器，以及 `content_actions` /
//! `run_content_action` 两个命令。
//!
//! 分工（phase 0.31 §3.3）：目录（domain，纯数据）说明“做什么、绑什么参数”，
//! 本层只把句柄解析成能力输入——按动作签发只授予所需 `ResourceUse` 的
//! ResourceStore 引用，图片字节不进 IPC 载荷；执行仍经
//! `CapabilityRegistry::invoke`（来源恒为 `LocalSurface`，origin / runtime 门禁
//! 照常）。surface 由调用窗口标签派生，不接受前端传参。
//!
//! 引用生命周期：每次执行现签、用完即撤（RAII 守卫覆盖成功 / 失败 / 取消）。
//! 唯一例外是“问 AI”的附件引用——它要活到对话窗采纳，签给临时 owner
//! `chat_prefill` 并带 TTL，由 `adopt_chat_attachments` 转移归属。

use std::sync::Arc;
use std::time::Duration;

use blink_domain::content_action::{
    BoundContent, BoundImage, ContentActionDef, ContentActionInfo, ContentActionOutcome,
    ContentKind, ContentSource, ContentSurface, PreconditionSnapshot, Unavailable, actions_for,
    availability, find_action, project_result,
};
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::app::command_error::CommandError;
use crate::app::domain_env::TauriDomainEnv;
use crate::domain::capability::policy::SurfacePort;
use crate::domain::capability::{
    CapabilityRegistry, InvokeContext, InvocationOrigin, RuntimeCapabilities,
};
use crate::domain::chord::ChordRegistry;
use crate::domain::clipboard::history::ClipboardEntryKind;
use crate::domain::event::CapabilityEnv;
use crate::domain::resource::{DefaultResourceStore, ResourceGrantSpec, ResourceRef, ReusePolicy};

tokio::task_local! {
    /// 发起内容动作的窗口标签。需要父窗口的端口实现（另存为对话框）取它；
    /// Capability 与端口签名都不携带窗口标签。
    pub(crate) static CALLER_WINDOW: String;
}

/// “问 AI”附件引用的临时 owner——与 `attachments.rs` 的预填草稿同一 owner，
/// 由对话窗 `adopt_chat_attachments` 转移到会话名下。
const CHAT_PREFILL_OWNER: &str = "chat_prefill";
/// 其余内容动作引用的 owner（能力返回即撤销，正常情况下不残留）。
const TRANSIENT_OWNER: &str = "content_action";
/// 附件引用 TTL：对齐 `attachments.rs`（一轮对话 + 重试窗口）。
const CHAT_ATTACHMENT_TTL: Duration = Duration::from_secs(30 * 60);

// ── 解析器 ───────────────────────────────────────────────────────────────────

/// 句柄解析失败（结构化：前端按 code / reason 区分“内容没了”与“内容变了”）。
enum ResolveError {
    /// 0.31.0 尚未接入解析器的来源（贴图、路径；见 phase 0.31 §5.3 / §5.4）。
    Unsupported,
    /// 条目已被删除。
    Missing,
    /// 会话型来源（面板图片）版本已变：不作用于新内容。
    Changed,
    /// 内容所在存储读不出来（数据库 / 面板 `images/`）。
    Storage(String),
}

impl ResolveError {
    fn into_command_error(self) -> CommandError {
        match self {
            Self::Unsupported => {
                CommandError::new("invalid_args", "该内容来源暂不支持内容动作", false)
            }
            Self::Missing => CommandError::with_detail(
                "not_found",
                "内容不存在或已删除",
                false,
                serde_json::json!({ "reason": "content_missing" }),
            ),
            Self::Changed => CommandError::with_detail(
                "conflict",
                "内容已变化，未执行",
                true,
                serde_json::json!({ "reason": "content_changed" }),
            ),
            Self::Storage(detail) => {
                CommandError::new("internal_error", format!("读取内容失败: {detail}"), true)
            }
        }
    }
}

/// 已签发引用并完成绑参的待执行输入；析构时撤销不留给别处的引用。
pub(crate) struct PreparedAction {
    bound: BoundContent,
    /// 能力返回后要撤销的引用；交给别的窗口接管的引用（问 AI）为 `None`。
    revoke_after_run: Option<(Arc<DefaultResourceStore>, ResourceRef)>,
}

impl Drop for PreparedAction {
    fn drop(&mut self) {
        if let Some((store, reference)) = self.revoke_after_run.take() {
            store.revoke(&reference);
        }
    }
}

/// 把图片字节签成为该动作定制的引用并绑参。
///
/// 只授予条目声明的唯一用途；问 AI 的附件引用额外带展示名与 TTL。
pub(crate) fn prepare(
    store: &Arc<DefaultResourceStore>,
    action: &'static ContentActionDef,
    png: Vec<u8>,
    display: &str,
) -> Result<PreparedAction, CommandError> {
    if png.is_empty() {
        return Err(CommandError::new("invalid_state", "图片数据为空", false));
    }
    let use_ = action
        .resource_use
        .expect("内容动作目录条目必须声明所需用途");
    let mut spec = ResourceGrantSpec::new(use_, ReusePolicy::Reusable, TRANSIENT_OWNER);
    if action.keeps_ref {
        // 与聊天图片附件同一上限：发送侧归一化前只拦明显超限。
        if png.len() as u64 > crate::domain::ai::vision::MAX_ENCODED_BYTES_PER_IMAGE {
            return Err(CommandError::new(
                "image_too_large",
                format!(
                    "图片 {:.1} MiB 超过单图 8 MiB 上限",
                    png.len() as f64 / (1024.0 * 1024.0)
                ),
                false,
            ));
        }
        spec = ResourceGrantSpec::new(use_, ReusePolicy::Reusable, CHAT_PREFILL_OWNER)
            .with_ttl(CHAT_ATTACHMENT_TTL)
            .with_label(display.to_string());
    }
    let reference = store
        .issue_memory(bytes::Bytes::from(png), "image/png", spec)
        .map_err(|error| {
            tracing::warn!(action = action.id, %error, "内容动作引用签发失败");
            CommandError::new("image_too_large", "图片过大或为空，无法执行该动作", false)
        })?;

    Ok(PreparedAction {
        bound: BoundContent::Image(BoundImage {
            image_ref: reference.as_str().to_string(),
            display: display.to_string(),
        }),
        revoke_after_run: (!action.keeps_ref).then(|| (store.clone(), reference)),
    })
}

/// 读出句柄指向的原始 PNG——字节直接进 ResourceStore，不回到前端。
async fn load_png(app: &AppHandle, source: &ContentSource) -> Result<Vec<u8>, ResolveError> {
    match source {
        ContentSource::Clipboard { entry } if entry.kind == ClipboardEntryKind::Image => {
            let pools = app.state::<crate::infra::data::DbPools>();
            blink_infra::data::clipboard_images::get_png_by_id(&pools.cache, &entry.id)
                .await
                .ok_or(ResolveError::Missing)
        }
        ContentSource::PanelImage { id, version } => {
            crate::app::quick_panel::panel_image_png(app, *id, *version)
                .await
                .map_err(|error| match error {
                    crate::app::quick_panel::PanelImageError::Missing => ResolveError::Missing,
                    crate::app::quick_panel::PanelImageError::Changed => ResolveError::Changed,
                    crate::app::quick_panel::PanelImageError::Storage(detail) => {
                        ResolveError::Storage(detail)
                    }
                })
        }
        _ => Err(ResolveError::Unsupported),
    }
}

/// 附件展示名：剪贴板历史图片沿用聊天附件的既有命名。
fn display_name(source: &ContentSource) -> String {
    match source {
        ContentSource::Clipboard { entry } => {
            let short_id: String = entry.id.chars().take(8).collect();
            format!("截图-{short_id}.png")
        }
        ContentSource::PanelImage { id, .. } => format!("面板图片-{id}.png"),
        _ => "图片.png".to_string(),
    }
}

// ── 求值与执行 ───────────────────────────────────────────────────────────────

/// 四道闸求值器——列表过滤与执行复核共用（phase 0.31 §3.6）。
struct Evaluator<'a> {
    registry: &'a CapabilityRegistry,
    chords: &'a ChordRegistry,
}

impl Evaluator<'_> {
    /// 某内容在某 surface 上可用的动作；种类要读库才能判定的句柄暂不出动作
    /// （剪贴板文件条目的细化继承见 0.31.1）。
    fn list(
        &self,
        kind: Option<ContentKind>,
        surface: ContentSurface,
        snapshot: &PreconditionSnapshot,
        language: &str,
    ) -> Vec<ContentActionInfo> {
        let Some(kind) = kind else {
            return Vec::new();
        };
        actions_for(kind, surface, snapshot, self.registry, self.chords, language)
    }

    /// 执行前复核——与列表同一个求值函数；菜单打开后开关可能已经变了。
    fn check(
        &self,
        action: &ContentActionDef,
        kind: ContentKind,
        surface: ContentSurface,
        snapshot: &PreconditionSnapshot,
        language: &str,
    ) -> Result<(), CommandError> {
        availability(action, kind, surface, snapshot, self.registry, self.chords)
            .map_err(|unavailable| unavailable_error(action, unavailable.as_str(), language))
    }
}

/// 执行依赖：求值器 + 运行时端口（单测注入 fake，命令传 Tauri 实现）。
struct Executor<'a> {
    evaluator: Evaluator<'a>,
    env: &'a dyn CapabilityEnv,
    surface: Option<&'a dyn SurfacePort>,
}

impl Executor<'_> {
    /// 复核 → 签发引用并绑参 → Registry 调用 → 结果投影。
    async fn run(
        &self,
        action: &'static ContentActionDef,
        kind: ContentKind,
        surface: ContentSurface,
        png: Vec<u8>,
        display: &str,
        snapshot: &PreconditionSnapshot,
        language: &str,
    ) -> Result<ContentActionOutcome, CommandError> {
        self.evaluator
            .check(action, kind, surface, snapshot, language)?;
        let store = self
            .env
            .resource_store()
            .ok_or_else(|| CommandError::new("internal_error", "资源库不可用", false))?
            .clone();
        // 守卫随本函数返回（成功、失败或 `?` 提前返回）一并析构，撤销临时引用。
        let prepared = prepare(&store, action, png, display)?;
        let args = (action.bind)(&prepared.bound);
        let ctx = InvokeContext {
            env: self.env,
            origin: InvocationOrigin::LocalSurface,
            runtime: RuntimeCapabilities {
                surface: self.surface,
                main_process: true,
                desktop_session: true,
            },
            deadline: None,
        };
        let result = self
            .evaluator
            .registry
            .invoke(action.target, args, &ctx)
            .await
            .map_err(CommandError::from)?;
        let outcome = project_result(action, result, language).map_err(CommandError::from)?;
        tracing::info!(action = action.id, target = action.target, "内容动作已执行");
        drop(prepared);
        Ok(outcome)
    }
}

fn unavailable_error(action: &ContentActionDef, reason: &str, language: &str) -> CommandError {
    let title = if language.starts_with("en") {
        action.title.1
    } else {
        action.title.0
    };
    CommandError::with_detail(
        "action_unavailable",
        format!("{title}当前不可用"),
        false,
        serde_json::json!({ "reason": reason, "action": action.id }),
    )
}

// ── 命令 ─────────────────────────────────────────────────────────────────────

/// 由调用窗口派生 surface；主窗、快捷面板、贴图窗口之外一律拒绝。
fn calling_surface(window: &WebviewWindow) -> Result<ContentSurface, CommandError> {
    ContentSurface::from_window_label(window.label()).ok_or_else(|| {
        CommandError::new(
            "wrong_window",
            "内容动作只能从主窗口、快捷面板或贴图窗口发起",
            false,
        )
    })
}

/// 前置条件快照——每次右键现取，设置页保存后下一次右键即生效，目录不缓存。
async fn precondition_snapshot(app: &AppHandle) -> PreconditionSnapshot {
    let pool = &app.state::<crate::infra::data::DbPools>().config;
    PreconditionSnapshot {
        disabled_builtin_actions: app
            .try_state::<Arc<crate::domain::search::SearchService>>()
            .and_then(|service| service.disabled_builtin_actions_snapshot())
            .unwrap_or_default(),
        disabled_chord_actions: crate::app::config::get_disabled_chord_actions(pool).await,
        ai_enabled: crate::app::ai_config::get_ai_config().enabled,
        stt_enabled: crate::app::stt_config::get_stt_config().enabled,
    }
}

async fn ui_language(app: &AppHandle) -> String {
    let pool = &app.state::<crate::infra::data::DbPools>().config;
    crate::domain::config::store::ConfigStore::get::<
        crate::domain::config::shards::AppearanceConfig,
    >(pool)
    .await
    .language
}

fn chord_registry(app: &AppHandle) -> Arc<ChordRegistry> {
    app.try_state::<Arc<ChordRegistry>>()
        .map(|registry| registry.inner().clone())
        // Chord 注册表未就绪时按默认条目求值：哪些 chord 指向哪个能力是静态关系。
        .unwrap_or_else(|| Arc::new(crate::domain::chord::build_default_registry()))
}

/// 列出内容句柄在调用窗口上可用的动作（phase 0.31 §3.5）。
///
/// 只传身份不传字节；返回行已按分组与条目先后排序，由前端按组分隔呈现。
#[tauri::command]
pub async fn content_actions(
    window: WebviewWindow,
    source: ContentSource,
) -> Result<Vec<ContentActionInfo>, CommandError> {
    let surface = calling_surface(&window)?;
    let app = window.app_handle();
    let registry = app.state::<Arc<CapabilityRegistry>>();
    let chords = chord_registry(app);
    let (snapshot, language) = tokio::join!(precondition_snapshot(app), ui_language(app));
    let evaluator = Evaluator {
        registry: registry.inner().as_ref(),
        chords: chords.as_ref(),
    };
    Ok(evaluator.list(source.classify(), surface, &snapshot, &language))
}

/// 执行一条内容动作并返回结果投影（phase 0.31 §3.8）。
///
/// 不可用、内容已删除、内容已变化都返回结构化错误（`action_unavailable` /
/// `not_found` / `conflict`），不静默成功。
#[tauri::command]
pub async fn run_content_action(
    window: WebviewWindow,
    source: ContentSource,
    action_id: String,
) -> Result<ContentActionOutcome, CommandError> {
    let surface = calling_surface(&window)?;
    let app = window.app_handle();
    let action = find_action(&action_id).ok_or_else(|| {
        CommandError::with_detail(
            "not_found",
            format!("未知内容动作: {action_id}"),
            false,
            serde_json::json!({ "action": action_id }),
        )
    })?;
    let registry = app.state::<Arc<CapabilityRegistry>>().inner().clone();
    let env = app.state::<Arc<TauriDomainEnv>>().inner().clone();
    let chords = chord_registry(app);
    let (snapshot, language) = tokio::join!(precondition_snapshot(app), ui_language(app));
    // 种类要读库才能判定的句柄（剪贴板文件条目）在 0.31.1 接入细化继承前不出动作。
    let kind = source
        .classify()
        .ok_or_else(|| unavailable_error(action, Unavailable::Kind.as_str(), &language))?;
    let png = load_png(app, &source)
        .await
        .map_err(ResolveError::into_command_error)?;
    let executor = Executor {
        evaluator: Evaluator {
            registry: registry.as_ref(),
            chords: chords.as_ref(),
        },
        env: env.as_ref(),
        surface: Some(env.as_ref()),
    };
    // 窗口标签只在本次执行的作用域内可见（另存为对话框取父窗口用）。
    CALLER_WINDOW
        .scope(
            window.label().to_string(),
            executor.run(
                action,
                kind,
                surface,
                png,
                &display_name(&source),
                &snapshot,
                &language,
            ),
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::domain_env::test_support::FakeDomainEnv;
    use crate::domain::capability::{
        AiDefault, Capability, CapabilityError, CapabilityPolicy, CapabilityResult,
        CapabilitySchema, ConfirmationPolicy, DangerClass, InvokeContext, McpDefault, OriginSet,
    };
    use crate::domain::resource::ResourceUse;
    use serde_json::{Value, json};
    use std::sync::Mutex;

    /// 顶替目录里目标能力的假能力：执行期间按声明的用途打开引用（证明签发
    /// 授予正确），记下最终参数。
    struct RecordingCapability {
        id: &'static str,
        use_: ResourceUse,
        result: fn() -> CapabilityResult,
        store: Arc<DefaultResourceStore>,
        calls: Arc<Mutex<Vec<(String, Value)>>>,
    }

    #[async_trait::async_trait]
    impl Capability for RecordingCapability {
        fn id(&self) -> &str {
            self.id
        }
        fn schema(&self) -> CapabilitySchema {
            CapabilitySchema {
                name: self.id.into(),
                ..Default::default()
            }
        }
        fn policy(&self) -> CapabilityPolicy {
            CapabilityPolicy {
                allowed_origins: OriginSet::ALL_LOCAL,
                danger: DangerClass::Safe,
                ai_default: AiDefault::On,
                mcp_default: McpDefault::Forbidden,
                confirmation: ConfirmationPolicy::safe(),
                ..Default::default()
            }
        }
        async fn invoke(
            &self,
            args: Value,
            _ctx: &InvokeContext<'_>,
        ) -> Result<CapabilityResult, CapabilityError> {
            let reference = ResourceRef::from_token(
                args["image_ref"]
                    .as_str()
                    .or_else(|| args["attachments"][0]["ref"].as_str())
                    .expect("绑参应带 image_ref"),
            );
            self.store
                .open(&reference, self.use_)
                .map_err(|error| CapabilityError::Internal {
                    detail: format!("引用无法以 {:?} 打开: {error:?}", self.use_),
                })?;
            self.calls
                .lock()
                .unwrap()
                .push((self.id.to_string(), args));
            Ok((self.result)())
        }
    }

    fn done() -> CapabilityResult {
        CapabilityResult::Done {
            summary: "ok".into(),
        }
    }

    fn ocr_text() -> CapabilityResult {
        CapabilityResult::Text {
            content: json!({ "text": "识别出的文字" }).to_string(),
            desc: None,
        }
    }

    /// 只注册指定目标能力的运行时——目录里其余动作因目标未注册而不可用。
    struct Harness {
        store: Arc<DefaultResourceStore>,
        calls: Arc<Mutex<Vec<(String, Value)>>>,
        registry: Arc<CapabilityRegistry>,
        chords: Arc<ChordRegistry>,
    }

    impl Harness {
        fn new(caps: Vec<(&'static str, ResourceUse, fn() -> CapabilityResult)>) -> Self {
            let store = Arc::new(DefaultResourceStore::default());
            let calls = Arc::new(Mutex::new(Vec::new()));
            let entries = caps
                .into_iter()
                .map(|(id, use_, result)| {
                    Arc::new(RecordingCapability {
                        id,
                        use_,
                        result,
                        store: store.clone(),
                        calls: calls.clone(),
                    }) as Arc<dyn Capability>
                })
                .collect();
            Self {
                store,
                calls,
                registry: Arc::new(CapabilityRegistry::try_from_entries(entries).unwrap()),
                chords: Arc::new(crate::domain::chord::build_default_registry()),
            }
        }

        fn evaluator(&self) -> Evaluator<'_> {
            Evaluator {
                registry: &self.registry,
                chords: &self.chords,
            }
        }

        fn calls(&self) -> Vec<(String, Value)> {
            self.calls.lock().unwrap().clone()
        }
    }

    const PNG: &[u8] = &[0x89, 0x50, 0x4E, 0x47];

    /// “保存到剪贴板”：引用只授 `DecodeImage`，绑参只带引用，能力返回后即撤销。
    #[tokio::test]
    async fn transient_ref_carries_only_its_use_and_is_revoked_after_the_run() {
        let harness = Harness::new(vec![("write_clipboard", ResourceUse::DecodeImage, done)]);
        let env = FakeDomainEnv::in_memory(Some(harness.store.clone())).await;
        let executor = Executor {
            evaluator: harness.evaluator(),
            env: &env,
            surface: None,
        };
        let outcome = executor
            .run(
                find_action("image.save_to_clipboard").unwrap(),
                ContentKind::Image,
                ContentSurface::Main,
                PNG.to_vec(),
                "截图-abc.png",
                &PreconditionSnapshot::default(),
                "zh",
            )
            .await
            .unwrap();

        assert_eq!(
            outcome,
            ContentActionOutcome::Done {
                message: "已保存到剪贴板".into()
            }
        );
        let calls = harness.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "write_clipboard");
        let args = &calls[0].1;
        assert!(
            args["image_ref"].as_str().is_some_and(|r| r.starts_with("rref_")),
            "绑参只带引用，不带图片字节: {args}"
        );
        assert_eq!(args.as_object().map(|map| map.len()), Some(1));
        assert_eq!(store_count(&harness), 0, "能力返回后引用必须撤销");
    }

    fn store_count(harness: &Harness) -> usize {
        harness.store.stats().memory_entries
    }

    /// “问 AI”：附件引用签给 `chat_prefill`、带展示名，执行后留给对话窗采纳。
    #[tokio::test]
    async fn ask_ai_ref_survives_for_the_chat_window() {
        let harness = Harness::new(vec![("open_chat", ResourceUse::VisionImage, done)]);
        let env = FakeDomainEnv::in_memory(Some(harness.store.clone())).await;
        let executor = Executor {
            evaluator: harness.evaluator(),
            env: &env,
            surface: None,
        };
        let snapshot = PreconditionSnapshot {
            ai_enabled: true,
            ..Default::default()
        };
        executor
            .run(
                find_action("image.ask_ai").unwrap(),
                ContentKind::Image,
                ContentSurface::QuickPanel,
                PNG.to_vec(),
                "面板图片-7.png",
                &snapshot,
                "zh",
            )
            .await
            .unwrap();

        let calls = harness.calls();
        let reference = calls[0].1["attachments"][0]["ref"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            calls[0].1,
            json!({
                "prefill": "",
                "attachments": [{"kind": "image", "ref": reference, "display": "面板图片-7.png"}],
            })
        );
        assert_eq!(store_count(&harness), 1, "附件引用不在本次执行后撤销");
        assert_eq!(
            harness.store.list_by_owner(CHAT_PREFILL_OWNER).len(),
            1
        );
        assert!(harness.store.list_by_owner(TRANSIENT_OWNER).is_empty());
    }

    /// 执行前复核：目标被用户禁用 → 结构化不可用错误，不调能力、不留引用。
    #[tokio::test]
    async fn recheck_reports_unavailable_without_touching_the_capability() {
        let harness = Harness::new(vec![("write_clipboard", ResourceUse::DecodeImage, done)]);
        let env = FakeDomainEnv::in_memory(Some(harness.store.clone())).await;
        let executor = Executor {
            evaluator: harness.evaluator(),
            env: &env,
            surface: None,
        };
        let snapshot = PreconditionSnapshot {
            disabled_builtin_actions: vec!["write_clipboard".into()],
            ..Default::default()
        };
        let error = executor
            .run(
                find_action("image.save_to_clipboard").unwrap(),
                ContentKind::Image,
                ContentSurface::Main,
                PNG.to_vec(),
                "截图-abc.png",
                &snapshot,
                "zh",
            )
            .await
            .unwrap_err();

        assert_eq!(error.code, "action_unavailable");
        assert_eq!(error.message, "保存到剪贴板当前不可用");
        assert_eq!(
            error.detail,
            Some(json!({ "reason": "disabled_by_user", "action": "image.save_to_clipboard" }))
        );
        assert!(harness.calls().is_empty());
        assert_eq!(store_count(&harness), 0);
    }

    /// 识别文字：结果投影为 `Text`（正文 + 提示），引用用 `OcrImage` 打开并在结束后撤销。
    #[tokio::test]
    async fn ocr_result_is_projected_to_text_and_its_ref_revoked() {
        let harness = Harness::new(vec![("ocr_image", ResourceUse::OcrImage, ocr_text)]);
        let env = FakeDomainEnv::in_memory(Some(harness.store.clone())).await;
        let executor = Executor {
            evaluator: harness.evaluator(),
            env: &env,
            surface: None,
        };
        let outcome = executor
            .run(
                find_action("image.ocr").unwrap(),
                ContentKind::Image,
                ContentSurface::Main,
                PNG.to_vec(),
                "截图-abc.png",
                &PreconditionSnapshot::default(),
                "zh",
            )
            .await
            .unwrap();

        assert_eq!(
            outcome,
            ContentActionOutcome::Text {
                text: "识别出的文字".into(),
                message: "已识别文字并复制".into(),
                hint: None,
                edit_source: crate::domain::editor::SourceDescriptor::CapabilityResult {
                    capability_id: "ocr_image".into(),
                },
            }
        );
        assert_eq!(store_count(&harness), 0);
    }

    /// 列表与执行同源：种类未知的句柄不出动作；目标未注册的动作不出现。
    #[test]
    fn listing_shares_the_gates_with_the_recheck() {
        let harness = Harness::new(vec![("write_clipboard", ResourceUse::DecodeImage, done)]);
        let evaluator = harness.evaluator();
        let snapshot = PreconditionSnapshot::default();
        assert!(
            evaluator
                .list(None, ContentSurface::Main, &snapshot, "zh")
                .is_empty(),
            "种类要读库才能判定（剪贴板文件条目）时不出动作"
        );
        let listed = evaluator.list(Some(ContentKind::Image), ContentSurface::Main, &snapshot, "zh");
        assert_eq!(
            listed.iter().map(|action| action.id).collect::<Vec<_>>(),
            vec!["image.save_to_clipboard"],
            "目标能力未注册的动作不出现"
        );
    }

    #[test]
    fn resolve_errors_carry_stable_codes_and_reasons() {
        let missing = ResolveError::Missing.into_command_error();
        assert_eq!(missing.code, "not_found");
        assert_eq!(missing.detail.unwrap()["reason"], "content_missing");
        let changed = ResolveError::Changed.into_command_error();
        assert_eq!(changed.code, "conflict");
        assert_eq!(changed.detail.unwrap()["reason"], "content_changed");
        assert!(changed.retryable);
        assert_eq!(
            ResolveError::Unsupported.into_command_error().code,
            "invalid_args"
        );
        assert_eq!(
            ResolveError::Storage("io".into()).into_command_error().code,
            "internal_error"
        );
    }

    /// 签发前置：空图直接拒绝；问 AI 沿用附件的单图上限。
    #[test]
    fn prepare_rejects_empty_and_oversized_images() {
        let store = Arc::new(DefaultResourceStore::default());
        let save = find_action("image.save_to_clipboard").unwrap();
        let empty = prepare(&store, save, Vec::new(), "x.png")
            .err()
            .expect("空图应被拒绝");
        assert_eq!(empty.code, "invalid_state");

        let ask = find_action("image.ask_ai").unwrap();
        let too_large =
            vec![0u8; crate::domain::ai::vision::MAX_ENCODED_BYTES_PER_IMAGE as usize + 1];
        let oversize = prepare(&store, ask, too_large, "x.png")
            .err()
            .expect("超限图片应被拒绝");
        assert_eq!(oversize.code, "image_too_large");
        assert_eq!(store.stats().memory_entries, 0);
    }

    /// 调用窗口标签只在一次执行的作用域内可见。
    #[tokio::test]
    async fn caller_window_is_scoped_to_a_single_run() {
        assert!(CALLER_WINDOW.try_with(Clone::clone).is_err());
        let seen = CALLER_WINDOW
            .scope(
                "quick-panel".to_string(),
                async { CALLER_WINDOW.try_with(Clone::clone) },
            )
            .await;
        assert_eq!(seen.unwrap(), "quick-panel");
        assert!(CALLER_WINDOW.try_with(Clone::clone).is_err());
    }
}
