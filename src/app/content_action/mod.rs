//! 内容动作应用层（0.31.0；0.31.1 并入文本与文件；0.31.2 并入音频；0.31.3 并入
//! 贴图窗口与插件贡献的条目；0.31.8 并入带提交目标的图片编辑）：句柄 → 能力输入
//! 的解析器，以及 `content_actions` / `run_content_action` 两个命令。
//!
//! 分工（phase 0.31 §3.3）：目录（domain，纯数据）说明“做什么、绑什么参数”，
//! 本层只把句柄解析成能力输入——按动作签发只授予所需 `ResourceUse` 的
//! ResourceStore 引用，内容字节不进 IPC 载荷；Capability 目标经
//! `CapabilityRegistry::invoke_instance` 执行（来源恒为 `LocalSurface`，origin / runtime
//! 门禁照常；复核、确认与执行绑定同一个能力实例），Interaction 启动型经编辑器领域
//! 服务或贴图窗口宿主启动。surface 由调用窗口标签派生，不接受前端传参。
//!
//! 引用生命周期：每次执行现签、用完即撤（RAII 守卫覆盖成功 / 失败 / 取消）。
//! 唯一例外是“问 AI”的附件引用——草稿成功交给对话窗之后守卫才解除，它要活到
//! 对话窗采纳：签给临时 owner `chat_prefill` 并带 TTL，由 `adopt_chat_attachments`
//! 转移归属；`open_chat` 开窗失败时引用随本次执行撤销。

mod execute;
mod resolve;
mod yield_surface;
pub(crate) use yield_surface::HandoffConfirmation;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use blink_domain::content_action::{
    ContentActionInfo, ContentActionOutcome, ContentSource, ContentSurface,
    PluginContentAction, PreconditionSnapshot, actions_from_manifest, find_action,
    find_plugin_action,
};
use resolve::ResolveError;
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::app::command_error::CommandError;
use crate::app::dialogs::ui_language;
use crate::app::domain_env::TauriDomainEnv;
use crate::app::editor::EditorSessionService;
use crate::app::image_editor::ImageEditorService;
use crate::domain::capability::{Capability, CapabilityRegistry};
use crate::domain::capability::CapabilityError;
use crate::domain::chord::ChordRegistry;
use crate::domain::event::CapabilityEnv;
use crate::domain::plugin::{PluginEngine, PluginSettingResolver};
use crate::infra::data::DbPools;

use crate::app::image_editor::ImageEditorLauncher;
use execute::{
    ActionConfirmer, ContentEditorLauncher, Evaluator, Executor, PinWindowHost, SttPrimer,
};
use resolve::{ContentStore, PinIdentity, resolve};

tokio::task_local! {
    /// 发起内容动作的窗口标签。需要父窗口的端口实现（另存为对话框）取它；
    /// Capability 与端口签名都不携带窗口标签。
    pub(crate) static CALLER_WINDOW: String;
}

/// 由调用窗口派生 surface；主窗、工作台（quick_panel）、贴图窗口之外一律拒绝。
fn calling_surface(window: &WebviewWindow) -> Result<ContentSurface, CommandError> {
    ContentSurface::from_window_label(window.label()).ok_or_else(|| {
        CommandError::new(
            "wrong_window",
            "内容动作只能从主窗口、工作台或贴图窗口发起",
            false,
        )
    })
}

/// 生产实现：四库取自 Tauri 状态，面板图片读右栏。
struct AppStore<'a>(&'a AppHandle);

#[async_trait::async_trait]
impl ContentStore for AppStore<'_> {
    fn pools(&self) -> &DbPools {
        self.0.state::<DbPools>().inner()
    }

    fn local_file_limit(&self) -> u64 {
        use crate::domain::resource::ResourceStoreConfig;
        // 音频前检与引用签发取同一份真实配额：store 未就绪时回退默认配置。
        self.0
            .try_state::<Arc<TauriDomainEnv>>()
            .and_then(|env| {
                env.resource_store()
                    .map(|store| store.local_single_file_limit())
            })
            .unwrap_or_else(|| ResourceStoreConfig::production().local.max_single_bytes)
    }

    async fn panel_png(&self, id: u64, version: u64) -> Result<Vec<u8>, ResolveError> {
        crate::app::quick_panel::panel_image_png(self.0, id, version)
            .await
            .map_err(|error| match error {
                crate::app::quick_panel::PanelImageError::Missing => ResolveError::Missing,
                crate::app::quick_panel::PanelImageError::Changed => ResolveError::Changed,
                crate::app::quick_panel::PanelImageError::Storage(detail) => {
                    ResolveError::Storage(detail)
                }
            })
    }

    async fn pin_identity(&self, label: &str) -> Option<PinIdentity> {
        crate::infra::platform::window::get_pin_snapshot(label)
            .map(|pin| PinIdentity { session: pin.session, version: pin.version })
    }

    async fn pin_png(&self, _label: &str, version: u64) -> Result<Vec<u8>, ResolveError> {
        // 取图走贴图协议的同一入口（PNG 缓存 / BGRA 懒编码并缓存），编码大图可达
        // 上百毫秒，须放在阻塞线程池。
        tauri::async_runtime::spawn_blocking(move || {
            crate::infra::platform::window::get_pin_image_png(version)
        })
        .await
        .map_err(|error| ResolveError::Storage(error.to_string()))?
        .map(|png| (*png).clone())
        .ok_or(ResolveError::Missing)
    }
}

/// 前置条件快照——每次右键现取，设置页保存后下一次右键即生效，目录不缓存。
async fn precondition_snapshot(app: &AppHandle) -> PreconditionSnapshot {
    let pool = &app.state::<DbPools>().config;
    let stt = crate::app::stt_config::get_stt_config();
    PreconditionSnapshot {
        disabled_builtin_actions: app
            .try_state::<Arc<crate::domain::search::SearchService>>()
            .and_then(|service| service.disabled_builtin_actions_snapshot())
            .unwrap_or_default(),
        disabled_chord_actions: crate::app::config::get_disabled_chord_actions(pool).await,
        ai_enabled: crate::app::ai_config::get_ai_config().enabled,
        stt_enabled: stt.enabled,
        // 文件转写只走本地引擎：云端文件转写尚未实现，未选模型也无从启动。
        local_stt_selected: stt.mode == crate::app::stt_config::SttMode::Local
            && stt.local_stt_selection.is_some(),
    }
}

fn chord_registry(app: &AppHandle) -> Arc<ChordRegistry> {
    app.try_state::<Arc<ChordRegistry>>()
        .map(|registry| registry.inner().clone())
        // Chord 注册表未就绪时按默认条目求值：哪些 chord 指向哪个能力是静态关系。
        .unwrap_or_else(|| Arc::new(crate::domain::chord::build_default_registry()))
}

/// 已加载插件（不分启用态）贡献的内容动作，保持加载先后。每次请求现取：插件
/// 启用 / 更新 / 卸载后下一次右键即生效。
///
/// 列表只出启用插件的条目（求值时看启用态）；执行时在全部已加载条目里查——
/// 菜单打开后插件被禁用，点下去要报“插件不可用”而不是“未知动作”。
fn plugin_actions(engine: Option<&Arc<PluginEngine>>) -> Vec<PluginContentAction> {
    engine
        .into_iter()
        .flat_map(|engine| engine.all_plugins())
        .flat_map(|plugin| actions_from_manifest(plugin.manifest()))
        .collect()
}

/// 在同一插件句柄上解析声明与 adapter。发布新集合时，Registry 和插件快照可能
/// 短暂交错，只有 adapter 确实来自声明所属句柄才交给执行器。
fn plugin_invocation(
    engine: &PluginEngine,
    registry: &CapabilityRegistry,
    action_id: &str,
) -> Option<(PluginContentAction, Option<Arc<dyn Capability>>)> {
    engine.all_plugins().into_iter().find_map(|plugin| {
        let action = actions_from_manifest(plugin.manifest())
            .into_iter().find(|action| action.id == action_id)?;
        let capability = registry.get(&action.capability_id)
            .filter(|capability| capability.belongs_to_plugin(&plugin));
        Some((action, capability))
    })
}

/// 列出内容句柄在调用窗口上可用的动作（phase 0.31 §3.5）。
///
/// 只传身份不传字节；种类由后端读所属存储派生（文本形态、单文件还是多文件、
/// 文件头）。返回行已按分组与条目先后排序，由前端按组分隔呈现。条目已不存在
/// 时返回空目录——菜单还原为基础项，不报错。
#[tauri::command]
pub async fn content_actions(
    window: WebviewWindow,
    source: ContentSource,
) -> Result<Vec<ContentActionInfo>, CommandError> {
    let surface = calling_surface(&window)?;
    let app = window.app_handle();
    let store = AppStore(app);
    let registry = app.state::<Arc<CapabilityRegistry>>();
    let chords = chord_registry(app);
    let (resolved, snapshot, language) = tokio::join!(
        resolve(&store, &source),
        precondition_snapshot(app),
        ui_language(app)
    );
    let resolved = match resolved {
        Ok(resolved) => resolved,
        Err(ResolveError::Missing) => return Ok(Vec::new()),
        Err(error) => return Err(error.into_command_error()),
    };
    let env = app.state::<Arc<TauriDomainEnv>>();
    let engine = env.plugin_engine();
    let plugins = plugin_actions(engine);
    let evaluator = Evaluator {
        registry: registry.inner().as_ref(),
        chords: chords.as_ref(),
        plugins: &plugins,
        plugin_settings: engine.map(|engine| engine.as_ref() as &dyn PluginSettingResolver),
    };
    Ok(evaluator.list(&resolved, surface, &snapshot, &language))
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
    on_handoff: Option<tauri::ipc::JavaScriptChannelId>,
    main_revision: Option<u64>,
) -> Result<ContentActionOutcome, CommandError> {
    let surface = calling_surface(&window)?;
    let app = window.app_handle();
    let native_revision = crate::infra::platform::window::main_window_revision();
    if surface == ContentSurface::Main && main_revision.is_some_and(|revision| revision != native_revision) {
        return Err(CapabilityError::Cancelled.into());
    }
    let confirmation = app.state::<HandoffConfirmation>();
    let handoff = yield_surface::MainWindowHandoff {
        app,
        confirmation: confirmation.inner(),
        channel: on_handoff.map(|channel| channel.channel_on(window.as_ref().clone())),
    };
    let main_window = (surface == ContentSurface::Main).then(|| {
        (&handoff as &dyn yield_surface::MainWindowLifecycle, native_revision)
    });
    let env = app.state::<Arc<TauriDomainEnv>>().inner().clone();
    // 先在内置目录与已加载插件的条目里认这个 id，再读存储：认不出的不解析内容。
    let builtin = find_action(&action_id);
    let engine = env.plugin_engine();
    let unknown = || {
        CommandError::with_detail(
            "not_found",
            format!("未知内容动作: {action_id}"),
            false,
            serde_json::json!({ "action": action_id }),
        )
    };
    if builtin.is_none()
        && find_plugin_action(&plugin_actions(engine), &action_id).is_none()
    {
        return Err(unknown());
    }
    let store = AppStore(app);
    let resolved = resolve(&store, &source)
        .await
        .map_err(ResolveError::into_command_error)?;
    let registry = app.state::<Arc<CapabilityRegistry>>().inner().clone();
    let chords = chord_registry(app);
    let (snapshot, language) = tokio::join!(precondition_snapshot(app), ui_language(app));
    let plugin = if builtin.is_none() {
        engine.and_then(|engine| plugin_invocation(engine, &registry, &action_id))
    } else {
        None
    };
    let executor = Executor {
        evaluator: Evaluator {
            registry: registry.as_ref(),
            chords: chords.as_ref(),
            plugins: &[],
            plugin_settings: engine.map(|engine| engine.as_ref() as &dyn PluginSettingResolver),
        },
        env: env.as_ref(),
        surface: Some(env.as_ref()),
        main_window,
        editor: app
            .try_state::<Arc<EditorSessionService>>()
            .map(|service| service.inner().as_ref() as &dyn ContentEditorLauncher),
        // 图片编辑器带提交目标打开：贴图原位替换、面板条目原位更新。
        image_editor: app
            .try_state::<Arc<ImageEditorService>>()
            .map(|service| service.inner().as_ref() as &dyn ImageEditorLauncher),
        // 音频的引擎就绪经 EngineManager，GUI 运行时始终可发起（未就绪由它如实报错）。
        stt: Some(app as &dyn SttPrimer),
        // 翻译贴图落到桌面贴图窗口。
        pin_host: Some(app as &dyn PinWindowHost),
        // 危险 / 敏感的插件动作在发起窗口上弹原生确认框。
        confirmer: Some(app as &dyn ActionConfirmer),
    };
    // 窗口标签只在本次执行的作用域内可见（另存为与确认对话框取父窗口用）。
    let outcome = CALLER_WINDOW
        .scope(window.label().to_string(), async {
            match (builtin, plugin) {
                (Some(action), _) => {
                    executor
                        .run(action, &resolved, surface, &snapshot, &language, &store)
                        .await
                }
                (None, Some((action, capability))) => {
                    executor
                        .run_plugin((&action, capability), &resolved, surface, &snapshot, &language)
                        .await
                }
                // 解析内容期间插件被卸载：条目随之消失，按未知动作处理。
                (None, None) => Err(unknown()),
            }
        })
        .await;
    if matches!(outcome, Ok(ContentActionOutcome::Text { .. }))
        && main_window.is_some_and(|(_, revision)| {
            revision != crate::infra::platform::window::main_window_revision()
        })
    {
        return Err(CapabilityError::Cancelled.into());
    }
    outcome
}

/// 仅主窗可确认它当前的条目与选区，确认只消费匹配的一次让位请求。
#[tauri::command]
pub fn confirm_content_handoff(window: WebviewWindow, ticket: u64, current: bool) {
    if window.label() == "main" {
        window.state::<HandoffConfirmation>().resolve(ticket, current);
    }
}

/// 截图 overlay「更多」里的「暂存到工作台」（0.31.15）：选区合成好的 PNG 直接进
/// 工作台右栏，不必先钉到桌面、再从贴图右键暂存。
///
/// 这是目录条目 `image.stage_quick_panel` 的另一个协议入口：图片此刻才合成出来，
/// 不在任何可按句柄取料的地方，所以内容不经 [`ContentSource`] 解析；可用性与桌面
/// 便签的「收纳进工作台」同一个门禁（Chord 总开关与工作台条目），签发引用、调用
/// 与结果投影和右键菜单里的同一条目是同一段。
pub(crate) async fn stage_image_bytes(app: &AppHandle, png: Vec<u8>) -> Result<(), CommandError> {
    if !crate::app::sticky_host::stash_enabled(app).await {
        return Err(CommandError::new(
            "stash_unavailable",
            "暂存到工作台当前不可用：Chord 或工作台已关闭",
            false,
        ));
    }
    let Some(action) = find_action("image.stage_quick_panel") else {
        return Err(CommandError::new(
            "internal_error",
            "目录里没有「暂存到工作台」条目",
            false,
        ));
    };
    let env = app.state::<Arc<TauriDomainEnv>>().inner().clone();
    let registry = app.state::<Arc<CapabilityRegistry>>().inner().clone();
    let chords = chord_registry(app);
    let executor = Executor {
        evaluator: Evaluator {
            registry: registry.as_ref(),
            chords: chords.as_ref(),
            plugins: &[],
            plugin_settings: None,
        },
        env: env.as_ref(),
        surface: Some(env.as_ref()),
        // 截图 overlay 不是主窗，这一步也不启动任何交互。
        main_window: None,
        editor: None,
        image_editor: None,
        stt: None,
        pin_host: None,
        confirmer: None,
    };
    let language = ui_language(app).await;
    executor
        .run_image_bytes(action, png, "截图.png", &language)
        .await?;
    Ok(())
}
