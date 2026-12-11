//! 内容动作的求值与执行（0.31.0；0.31.1 并入文本与文件；0.31.2 并入音频）：
//! 列表过滤、执行前复核、Interaction 启动与结果投影。
//!
//! 执行路径按条目目标分两类（phase 0.31 §3.4）：Capability 目标绑参后经
//! `CapabilityRegistry::invoke`（来源恒为 `LocalSurface`，origin / runtime 门禁
//! 照常）；Interaction 启动型（带来源打开内容编辑器）经编辑器领域服务启动——
//! 不走 `SurfacePort::start_content_editor`：端口实现会把 `EditorError` 摊平成
//! 无结构的 `Unavailable`，丢掉前端按码提示的 `editor_busy`。
//!
//! 音频动作在调用能力前多一步引擎前置：`transcribe_audio` 服务侧不启动引擎，
//! 就绪由这里的可信入口负责（见 [`SttPrimer`]）。

use blink_domain::content_action::{
    ContentActionDef, ContentActionInfo, ContentActionOutcome, ContentSurface, ContentTarget,
    PreconditionSnapshot, Unavailable, actions_for, availability, project_result,
};
use blink_domain::editor::{OpenEditorRequest, SourceDescriptor};
use blink_domain::resource::ResourceUse;

use super::resolve::{self, ContentStore, Resolved};
use crate::app::command_error::CommandError;
use crate::app::commands::SttEnsureError;
use crate::app::editor::EditorSessionService;
use crate::domain::capability::policy::SurfacePort;
use crate::domain::capability::{
    CapabilityError, CapabilityRegistry, InvocationOrigin, InvokeContext, RuntimeCapabilities,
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

/// 音频动作的引擎前置：本地 STT 引擎的就绪由可信入口负责（`transcribe_audio`
/// 服务侧不启动、不安装、不切换，引擎默认也不随应用自启）。命令传 Tauri 实现，
/// 单测传记录桩。
#[async_trait::async_trait]
pub(crate) trait SttPrimer: Send + Sync {
    /// 确保引擎已运行：必要时启动并等到就绪。
    async fn ensure_ready(&self) -> Result<(), CommandError>;
    /// 后台预热，不等待——转写稍后才发生在别处（对话窗）的入口用。
    fn prewarm(&self);
}

#[async_trait::async_trait]
impl SttPrimer for tauri::AppHandle {
    async fn ensure_ready(&self) -> Result<(), CommandError> {
        crate::app::commands::ensure_stt_engine(self)
            .await
            .map(|_| ())
            .map_err(ensure_error)
    }

    fn prewarm(&self) {
        crate::app::commands::spawn_stt_engine_prewarm(self);
    }
}

/// 引擎就绪失败的 IPC 投影：每条都是用户能据以行动的说明（模型、引擎 id 进
/// 结构化 detail）；启动与状态查询失败沿用引擎错误的 `action_hint`。
fn ensure_error(error: SttEnsureError) -> CommandError {
    use SttEnsureError as E;
    match error {
        E::NotConfigured => CommandError::new(
            "stt_not_configured",
            "语音输入未启用、不在本地模式或未选择模型",
            false,
        ),
        E::InvalidEngine(engine_id) => CommandError::with_detail(
            "stt_not_configured",
            "所选语音模型的引擎标识无效，请在设置页重新选择模型",
            false,
            serde_json::json!({ "engine_id": engine_id }),
        ),
        E::ManagerUnavailable => {
            CommandError::new("engine_manager_unavailable", "引擎管理服务尚未就绪", true)
        }
        E::ModelNotInstalled(model_id) => CommandError::with_detail(
            "model_not_available",
            "所选语音模型未安装，请先在设置页的引擎页下载",
            false,
            serde_json::json!({ "model_id": model_id }),
        ),
        E::Status(error) | E::Start(error) => error.into(),
    }
}

/// 转写失败的 IPC 投影。服务侧的 detail 是诊断用短句（如
/// `not a valid RIFF/WAVE file`），直接拼进提示没人看得懂——按稳定分类换成
/// 用户能据以行动的说明。
///
/// 错误码沿用服务侧分类（与 `Backend` 的通用投影同一惯例，`detail.category`
/// 可诊断），**不能**落成 `invalid_data` / `conflict` 这类通用码：前端会给它们
/// 套固定前缀（“数据无效：”“内容已变更，请重试：”），对转写失败是错位的。
/// 没列到的分类保持通用投影。
fn transcribe_error(error: CapabilityError) -> CommandError {
    // (分类, 说明, 是否可重试)；前端把未识别的错误码显示为“操作失败：{说明}”。
    let replaced = match &error {
        CapabilityError::InvalidData { reason, .. } => match reason.as_str() {
            "unsupported_audio_format" | "malformed_audio" => Some((
                reason.as_str(),
                "不是受支持的 WAV 音频（需为 PCM 或 32 位浮点采样）",
                false,
            )),
            "audio_budget_exceeded" => Some((reason.as_str(), "音频时长或大小超过上限", false)),
            "stale_audio_ref" | "invalid_audio_ref" => {
                Some((reason.as_str(), "音频文件已变化或不可用，请重试", true))
            }
            _ => None,
        },
        // 服务侧的 InvalidState 只有一种：STT 未配置。
        CapabilityError::InvalidState { .. } => {
            Some(("stt_not_configured", "语音输入未配置本地模型", false))
        }
        CapabilityError::Backend { category, .. }
            if category == "stt_backend_unavailable" =>
        {
            Some((category.as_str(), "语音识别引擎未就绪，请稍后重试", true))
        }
        // 服务侧的 Conflict 只有一种：STT 引擎忙。
        CapabilityError::Conflict { .. } => Some(("stt_busy", "语音识别引擎忙，请稍后重试", true)),
        _ => None,
    };
    match replaced {
        Some((category, message, retryable)) => CommandError::with_detail(
            category,
            message,
            retryable,
            serde_json::json!({ "category": category }),
        ),
        None => error.into(),
    }
}

/// 能力失败的 IPC 投影：只有转写换文案，其余动作保持通用投影。
fn capability_failure(action: &ContentActionDef, error: CapabilityError) -> CommandError {
    if action.target == ContentTarget::Capability("transcribe_audio") {
        transcribe_error(error)
    } else {
        error.into()
    }
}

/// 执行依赖：求值器 + 运行时环境与端口（单测注入 fake，命令传 Tauri 实现）。
pub(crate) struct Executor<'a> {
    pub(crate) evaluator: Evaluator<'a>,
    pub(crate) env: &'a dyn CapabilityEnv,
    pub(crate) surface: Option<&'a dyn SurfacePort>,
    pub(crate) editor: Option<&'a dyn ContentEditorLauncher>,
    pub(crate) stt: Option<&'a dyn SttPrimer>,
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
        self.prime_stt(action, language).await?;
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
            .map_err(|error| capability_failure(action, error))?;
        drop(prepared);
        project_result(action, result, language).map_err(CommandError::from)
    }

    /// 音频动作的引擎前置：即时转写先确保本地引擎就绪（首次要等它启动，但好过
    /// 点击后才报“引擎未运行”）；签给对话窗的音频附件只后台预热——转写发生在
    /// 对话里，不在这里等。
    async fn prime_stt(
        &self,
        action: &ContentActionDef,
        language: &str,
    ) -> Result<(), CommandError> {
        if action.resource_use != Some(ResourceUse::TranscribeAudio) {
            return Ok(());
        }
        let primer = self
            .stt
            .ok_or_else(|| unavailable_error(action, Unavailable::Capability, language))?;
        if action.keeps_ref {
            primer.prewarm();
            Ok(())
        } else {
            primer.ensure_ready().await
        }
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
