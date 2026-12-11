//! 内容动作应用层（0.31.0；0.31.1 并入文本与文件；0.31.2 并入音频）：句柄 →
//! 能力输入的解析器，以及 `content_actions` / `run_content_action` 两个命令。
//!
//! 分工（phase 0.31 §3.3）：目录（domain，纯数据）说明“做什么、绑什么参数”，
//! 本层只把句柄解析成能力输入——按动作签发只授予所需 `ResourceUse` 的
//! ResourceStore 引用，内容字节不进 IPC 载荷；Capability 目标经
//! `CapabilityRegistry::invoke` 执行（来源恒为 `LocalSurface`，origin / runtime
//! 门禁照常），Interaction 启动型经编辑器领域服务启动。surface 由调用窗口
//! 标签派生，不接受前端传参。
//!
//! 引用生命周期：每次执行现签、用完即撤（RAII 守卫覆盖成功 / 失败 / 取消）。
//! 唯一例外是“问 AI”的附件引用——它要活到对话窗采纳，签给临时 owner
//! `chat_prefill` 并带 TTL，由 `adopt_chat_attachments` 转移归属。

mod execute;
mod resolve;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use blink_domain::content_action::{
    ContentActionInfo, ContentActionOutcome, ContentSource, ContentSurface, PreconditionSnapshot,
    find_action,
};
use resolve::ResolveError;
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::app::command_error::CommandError;
use crate::app::domain_env::TauriDomainEnv;
use crate::app::editor::EditorSessionService;
use crate::domain::capability::CapabilityRegistry;
use crate::domain::chord::ChordRegistry;
use crate::infra::data::DbPools;

use execute::{ContentEditorLauncher, Evaluator, Executor, SttPrimer};
use resolve::{ContentStore, resolve};

tokio::task_local! {
    /// 发起内容动作的窗口标签。需要父窗口的端口实现（另存为对话框）取它；
    /// Capability 与端口签名都不携带窗口标签。
    pub(crate) static CALLER_WINDOW: String;
}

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

/// 生产实现：四库取自 Tauri 状态，面板图片读右栏。
struct AppStore<'a>(&'a AppHandle);

#[async_trait::async_trait]
impl ContentStore for AppStore<'_> {
    fn pools(&self) -> &DbPools {
        self.0.state::<DbPools>().inner()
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

async fn ui_language(app: &AppHandle) -> String {
    let pool = &app.state::<DbPools>().config;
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
    let evaluator = Evaluator {
        registry: registry.inner().as_ref(),
        chords: chords.as_ref(),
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
    let store = AppStore(app);
    let resolved = resolve(&store, &source)
        .await
        .map_err(ResolveError::into_command_error)?;
    let registry = app.state::<Arc<CapabilityRegistry>>().inner().clone();
    let env = app.state::<Arc<TauriDomainEnv>>().inner().clone();
    let chords = chord_registry(app);
    let executor = Executor {
        evaluator: Evaluator {
            registry: registry.as_ref(),
            chords: chords.as_ref(),
        },
        env: env.as_ref(),
        surface: Some(env.as_ref()),
        editor: app
            .try_state::<Arc<EditorSessionService>>()
            .map(|service| service.inner().as_ref() as &dyn ContentEditorLauncher),
        // 音频的引擎就绪经 EngineManager，GUI 运行时始终可发起（未就绪由它如实报错）。
        stt: Some(app as &dyn SttPrimer),
    };
    let (snapshot, language) = tokio::join!(precondition_snapshot(app), ui_language(app));
    // 窗口标签只在本次执行的作用域内可见（另存为对话框取父窗口用）。
    CALLER_WINDOW
        .scope(
            window.label().to_string(),
            executor.run(action, &resolved, surface, &snapshot, &language, &store),
        )
        .await
}
