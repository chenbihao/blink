//! 内容动作的求值与执行（0.31.0；0.31.1 并入文本与文件）：列表过滤、执行前
//! 复核、Interaction 启动与结果投影。
//!
//! 执行路径按条目目标分两类（phase 0.31 §3.4）：Capability 目标绑参后经
//! `CapabilityRegistry::invoke`（来源恒为 `LocalSurface`，origin / runtime 门禁
//! 照常）；Interaction 启动型（带来源打开内容编辑器）经编辑器领域服务启动——
//! 不走 `SurfacePort::start_content_editor`：端口实现会把 `EditorError` 摊平成
//! 无结构的 `Unavailable`，丢掉前端按码提示的 `editor_busy`。

use blink_domain::content_action::{
    ContentActionDef, ContentActionInfo, ContentActionOutcome, ContentSurface, ContentTarget,
    PreconditionSnapshot, Unavailable, actions_for, availability, project_result,
};
use blink_domain::editor::{OpenEditorRequest, SourceDescriptor};

use super::resolve::{self, ContentStore, Resolved};
use crate::app::command_error::CommandError;
use crate::app::editor::EditorSessionService;
use crate::domain::capability::policy::SurfacePort;
use crate::domain::capability::{
    CapabilityRegistry, InvocationOrigin, InvokeContext, RuntimeCapabilities,
};
use crate::domain::chord::ChordRegistry;
use crate::domain::event::CapabilityEnv;

/// 编辑器窗口标题：说明这段正文的出处，与原“编辑”菜单项的标题一致。
const EDITOR_TITLE: (&str, &str) = ("编辑剪贴板内容", "Edit clipboard content");
/// 隐藏主窗的原因码——与 `start_content_editor` 能力同一惯例。
const EDITOR_HIDE_REASON: &str = "start_content_editor";

fn localized<'a>(pair: (&'a str, &'a str), language: &str) -> &'a str {
    if language.starts_with("en") {
        pair.1
    } else {
        pair.0
    }
}

fn unavailable_error(
    action: &ContentActionDef,
    unavailable: Unavailable,
    language: &str,
) -> CommandError {
    CommandError::with_detail(
        "action_unavailable",
        format!("{}当前不可用", localized(action.title, language)),
        false,
        serde_json::json!({ "reason": unavailable.as_str(), "action": action.id }),
    )
}

/// 采纳遥测（并入 0.26.10 的 `report_clipboard_item_action`）：只记动作 id、
/// surface 与结果，不记录 URL、路径、原文、条目 id 或文件名。
fn report(
    action: &ContentActionDef,
    surface: ContentSurface,
    outcome: &Result<ContentActionOutcome, CommandError>,
) {
    match outcome {
        Ok(_) => tracing::info!(
            origin = "ContentAction",
            surface = ?surface,
            action = action.id,
            outcome = "ok",
            "content action adopted"
        ),
        Err(error) => tracing::warn!(
            origin = "ContentAction",
            surface = ?surface,
            action = action.id,
            outcome = "error",
            code = %error.code,
            "content action failed"
        ),
    }
}

/// 四道闸求值器——列表过滤与执行复核共用（phase 0.31 §3.6）。
pub(crate) struct Evaluator<'a> {
    pub(crate) registry: &'a CapabilityRegistry,
    pub(crate) chords: &'a ChordRegistry,
}

impl Evaluator<'_> {
    /// 某内容在某 surface 上可用的动作。
    pub(crate) fn list(
        &self,
        resolved: &Resolved,
        surface: ContentSurface,
        snapshot: &PreconditionSnapshot,
        language: &str,
    ) -> Vec<ContentActionInfo> {
        actions_for(
            resolved.kind(),
            surface,
            snapshot,
            self.registry,
            self.chords,
            language,
            resolved.target(),
        )
    }

    /// 执行前复核——与列表同一个求值函数；菜单打开后开关可能已经变了。
    pub(crate) fn check(
        &self,
        action: &ContentActionDef,
        resolved: &Resolved,
        surface: ContentSurface,
        snapshot: &PreconditionSnapshot,
        language: &str,
    ) -> Result<(), CommandError> {
        availability(
            action,
            resolved.kind(),
            surface,
            snapshot,
            self.registry,
            self.chords,
        )
        .map_err(|unavailable| unavailable_error(action, unavailable, language))
    }
}

/// Interaction 启动依赖：带来源打开内容编辑器。命令传 `EditorSessionService`
/// （结构化错误码原样透出），单测传记录桩；没有编辑器服务的运行时按“目标
/// 不可用”处理。
#[async_trait::async_trait]
pub(crate) trait ContentEditorLauncher: Send + Sync {
    async fn launch(&self, request: OpenEditorRequest) -> Result<(), CommandError>;
}

#[async_trait::async_trait]
impl ContentEditorLauncher for EditorSessionService {
    async fn launch(&self, request: OpenEditorRequest) -> Result<(), CommandError> {
        self.open(request)
            .await
            .map(|_| ())
            .map_err(CommandError::from)
    }
}

/// 执行依赖：求值器 + 运行时环境与端口（单测注入 fake，命令传 Tauri 实现）。
pub(crate) struct Executor<'a> {
    pub(crate) evaluator: Evaluator<'a>,
    pub(crate) env: &'a dyn CapabilityEnv,
    pub(crate) surface: Option<&'a dyn SurfacePort>,
    pub(crate) editor: Option<&'a dyn ContentEditorLauncher>,
}

impl Executor<'_> {
    /// 复核 → 按目标执行（绑参调用能力，或启动 Interaction）→ 结果投影。
    pub(crate) async fn run(
        &self,
        action: &'static ContentActionDef,
        resolved: &Resolved,
        surface: ContentSurface,
        snapshot: &PreconditionSnapshot,
        language: &str,
        store: &dyn ContentStore,
    ) -> Result<ContentActionOutcome, CommandError> {
        self.evaluator
            .check(action, resolved, surface, snapshot, language)?;
        let outcome = match action.target {
            ContentTarget::ContentEditor => self.start_editor(action, resolved, language).await,
            ContentTarget::Capability(capability_id) => {
                self.invoke(action, capability_id, resolved, language, store)
                    .await
            }
        };
        report(action, surface, &outcome);
        outcome
    }

    /// 取料签发引用 → 绑参 → Registry 调用 → 按条目的结果策略投影。
    async fn invoke(
        &self,
        action: &'static ContentActionDef,
        capability_id: &'static str,
        resolved: &Resolved,
        language: &str,
        store: &dyn ContentStore,
    ) -> Result<ContentActionOutcome, CommandError> {
        let resources = self
            .env
            .resource_store()
            .ok_or_else(|| CommandError::new("internal_error", "资源库不可用", false))?
            .clone();
        // 守卫随本函数返回（成功、失败或 `?` 提前返回）一并析构，撤销临时引用。
        let prepared = resolve::prepare(store, &resources, action, resolved).await?;
        let bind = action.bind.expect("Capability 目标的内容动作必须声明绑参");
        let args = bind(&prepared.bound);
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
            .invoke(capability_id, args, &ctx)
            .await
            .map_err(CommandError::from)?;
        drop(prepared);
        project_result(action, result, language).map_err(CommandError::from)
    }

    /// `text.edit`：带来源打开内容编辑器，沿用 GUI starter 的窗口次序——先隐藏
    /// 主窗再开新窗口；启动失败（如已有异源编辑任务）时恢复主窗，错误留在
    /// 主窗提示。
    async fn start_editor(
        &self,
        action: &ContentActionDef,
        resolved: &Resolved,
        language: &str,
    ) -> Result<ContentActionOutcome, CommandError> {
        let Some(editor) = self.editor else {
            return Err(unavailable_error(action, Unavailable::Capability, language));
        };
        if let Some(surface) = self.surface {
            surface.hide_main_window(EDITOR_HIDE_REASON);
        }
        let request = OpenEditorRequest {
            body: resolved.text().to_string(),
            title: Some(localized(EDITOR_TITLE, language).to_string()),
            source: SourceDescriptor::ClipboardItem {
                item_ref: resolved.item_ref().map(str::to_string),
            },
        };
        match editor.launch(request).await {
            Ok(()) => Ok(ContentActionOutcome::Handoff),
            Err(error) => {
                if let Some(surface) = self.surface {
                    if let Err(reason) = surface.show_main_window() {
                        tracing::warn!(%reason, "内容动作启动编辑器失败后恢复主窗失败");
                    }
                }
                Err(error)
            }
        }
    }
}
