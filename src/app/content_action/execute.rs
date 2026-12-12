//! 内容动作的求值与执行（0.31.0；0.31.1 并入文本与文件；0.31.2 并入音频；
//! 0.31.3 并入贴图窗口、翻译贴图与插件贡献的条目）：列表过滤、执行前复核、
//! Interaction 启动与结果投影。
//!
//! 执行路径按条目目标分两类（phase 0.31 §3.4）：Capability 目标绑参后经
//! `CapabilityRegistry::invoke`（来源恒为 `LocalSurface`，origin / runtime 门禁
//! 照常）；Interaction 启动型由应用层经领域服务或窗口宿主直接启动——带来源打开
//! 内容编辑器经 `EditorSessionService`，不走 `SurfacePort::start_content_editor`：
//! 端口实现会把 `EditorError` 摊平成无结构的 `Unavailable`，丢掉前端按码提示的
//! `editor_busy`。
//!
//! 音频动作在调用能力前多一步引擎前置：`transcribe_audio` 服务侧不启动引擎，
//! 就绪由这里的可信入口负责（见 [`SttPrimer`]）。

use blink_domain::content_action::{
    ActionGate, ContentActionDef, ContentActionInfo, ContentActionOutcome, ContentKind,
    ContentSurface, ContentTarget, PluginContentAction, PreconditionSnapshot, Unavailable,
    actions_for, availability, plugin_rows, project_result, project_with, text_condition_met,
};
use blink_domain::editor::{OpenEditorRequest, SourceDescriptor};
use blink_domain::plugin::{PluginSettingResolver, resolve_display_target};
use blink_domain::resource::ResourceUse;

use super::resolve::{self, ContentStore, ResolveError, Resolved, shape_error};
use crate::app::command_error::CommandError;
use crate::app::commands::SttEnsureError;
use crate::app::editor::EditorSessionService;
use crate::domain::capability::policy::SurfacePort;
use crate::domain::capability::{
    CapabilityError, CapabilityRegistry, CapabilityResult, InvocationOrigin, InvokeContext,
    RuntimeCapabilities,
};
use crate::domain::chord::ChordRegistry;
use crate::domain::event::CapabilityEnv;
// 转写错误分类的真源在 blink-domain-stt：按分类匹配引用同一份常量，不各抄字面量。
use crate::domain::stt::transcribe::category as stt_category;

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

/// 不可用的 IPC 投影：`title` 是已按界面语言解析的动作名。
fn unavailable_error(action_id: &str, title: &str, unavailable: Unavailable) -> CommandError {
    CommandError::with_detail(
        "action_unavailable",
        format!("{title}当前不可用"),
        false,
        serde_json::json!({ "reason": unavailable.as_str(), "action": action_id }),
    )
}

/// 内置条目的不可用投影：动作名已按界面语言解析。
fn builtin_unavailable(
    action: &ContentActionDef,
    language: &str,
    unavailable: Unavailable,
) -> CommandError {
    unavailable_error(action.id, localized(action.title, language), unavailable)
}

/// 采纳遥测（并入 0.26.10 的 `report_clipboard_item_action`）：只记动作 id、
/// surface 与结果，不记录 URL、路径、原文、条目 id 或文件名。
fn report(
    action_id: &str,
    surface: ContentSurface,
    outcome: &Result<ContentActionOutcome, CommandError>,
) {
    match outcome {
        Ok(_) => tracing::info!(
            origin = "ContentAction",
            surface = ?surface,
            action = action_id,
            outcome = "ok",
            "content action adopted"
        ),
        // 用户取消（保存对话框 / 确认框按取消）是预期结果，不按失败告警。
        Err(error) if error.code == "cancelled" => tracing::info!(
            origin = "ContentAction",
            surface = ?surface,
            action = action_id,
            outcome = "cancelled",
            "content action cancelled"
        ),
        Err(error) => tracing::warn!(
            origin = "ContentAction",
            surface = ?surface,
            action = action_id,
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
    /// 已加载插件贡献的条目（不分启用态）；启用与否在求值时看。
    pub(crate) plugins: &'a [PluginContentAction],
    /// 插件启用态与设置（`text_is_non_target_lang` 的目标语言）。没有插件引擎的
    /// 运行时为 `None`：条目按启用、无设置求值。
    pub(crate) plugin_settings: Option<&'a dyn PluginSettingResolver>,
}

impl Evaluator<'_> {
    /// 某内容在某 surface 上可用的动作：内置条目在前，插件条目归入插件分组
    /// 追加在后。
    pub(crate) fn list(
        &self,
        resolved: &Resolved,
        surface: ContentSurface,
        snapshot: &PreconditionSnapshot,
        language: &str,
    ) -> Vec<ContentActionInfo> {
        let mut rows = actions_for(
            resolved.kind(),
            surface,
            snapshot,
            self.registry,
            self.chords,
            language,
            resolved.target(),
        );
        // 插件条目只适用于文本：正文条件在种类之外再看一眼，非文本内容不出。
        let text = match &resolved.material {
            resolve::Material::Text(text) => Some(text.as_str()),
            _ => None,
        };
        let applicable = self.plugins.iter().filter(|action| {
            text.is_some_and(|text| self.plugin_applies(action, text, language).is_ok())
        });
        rows.extend(plugin_rows(
            applicable,
            resolved.kind(),
            surface,
            snapshot,
            self.registry,
            self.chords,
            language,
        ));
        rows
    }

    /// 插件条目此刻是否适用于这段正文：插件启用，且满足声明的文本条件。四道闸
    /// 之外的补充——禁用插件时能力被撤销，通常已经报“插件不可用”；能力尚未
    /// 撤销的窗口期与正文条件不满足在这里分得清原因。
    fn plugin_applies(
        &self,
        action: &PluginContentAction,
        text: &str,
        language: &str,
    ) -> Result<(), Unavailable> {
        if self
            .plugin_settings
            .is_some_and(|settings| !settings.is_enabled(&action.plugin_id))
        {
            return Err(Unavailable::Plugin(action.capability_id.clone()));
        }
        if !text_condition_met(
            action,
            text,
            &plugin_target_lang(self.plugin_settings, action, language),
        ) {
            return Err(Unavailable::Kind);
        }
        Ok(())
    }

    /// 四道闸复核——与列表同一个求值函数；菜单打开后开关可能已经变了。
    fn recheck(
        &self,
        action: &dyn ActionGate,
        title: &str,
        kind: ContentKind,
        surface: ContentSurface,
        snapshot: &PreconditionSnapshot,
    ) -> Result<(), CommandError> {
        availability(action, kind, surface, snapshot, self.registry, self.chords)
            .map_err(|unavailable| unavailable_error(action.id(), title, unavailable))
    }

    /// 执行前复核内置条目。
    pub(crate) fn check(
        &self,
        action: &ContentActionDef,
        resolved: &Resolved,
        surface: ContentSurface,
        snapshot: &PreconditionSnapshot,
        language: &str,
    ) -> Result<(), CommandError> {
        self.recheck(
            action,
            localized(action.title, language),
            resolved.kind(),
            surface,
            snapshot,
        )
    }

    /// 执行前复核插件条目：四道闸之外再看正文条件。插件在菜单打开后被禁用时，
    /// 它的能力已撤销——这里报的是“插件不可用”，不是“未知动作”。
    pub(crate) fn check_plugin(
        &self,
        action: &PluginContentAction,
        resolved: &Resolved,
        surface: ContentSurface,
        snapshot: &PreconditionSnapshot,
        language: &str,
    ) -> Result<(), CommandError> {
        self.recheck(
            action,
            &action.title(language),
            resolved.kind(),
            surface,
            snapshot,
        )?;
        // 条目只适用于文本：四道闸已过，材料必是文本；形态不符按参数错误拒绝，
        // 不 panic。
        let text = resolved
            .text()
            .ok_or_else(|| shape_error("文本", &resolved.material))?;
        self.plugin_applies(action, text, language).map_err(|unavailable| {
            unavailable_error(&action.id, &action.title(language), unavailable)
        })
    }
}

/// 插件设置里的 `target_lang`（`auto` / 缺省回退应用语言）——与 Context 触发
/// 规则同一套解析。
fn plugin_target_lang(
    settings: Option<&dyn PluginSettingResolver>,
    action: &PluginContentAction,
    app_language: &str,
) -> String {
    let saved =
        settings.and_then(|settings| settings.get_string(&action.plugin_id, "target_lang"));
    resolve_display_target(None, saved.as_deref(), app_language)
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

/// 贴图窗口宿主：两个需要窗口上下文的 Interaction 启动。命令传 Tauri 实现，
/// 单测传记录桩；没有桌面宿主的运行时按“目标不可用”处理。
#[async_trait::async_trait]
pub(crate) trait PinWindowHost: Send + Sync {
    /// 从贴图窗口打开图片编辑器——带贴图来源，编辑结果可原位替换回贴图。
    async fn open_pin_editor(&self, pin: (&str, u64)) -> Result<(), CommandError>;
    /// 以翻译贴图打开：贴出原图并显示“翻译中”，翻译覆盖由贴图窗口自己完成。
    async fn open_translated_pin(&self, png: Vec<u8>) -> Result<(), CommandError>;
}

/// 危险 / 敏感的插件动作执行前确认。Registry 的确认策略只被 AI 工具适配层
/// 消费，本地 surface 的调用由这里补上同一道确认。
#[async_trait::async_trait]
pub(crate) trait ActionConfirmer: Send + Sync {
    /// 用户是否同意继续；窗口关闭、对话框失败一律按不同意处理。
    async fn confirm(&self, prompt: ConfirmPrompt) -> bool;
}

/// 确认对话框的文案，已按界面语言解析。
#[derive(Debug, Clone)]
pub(crate) struct ConfirmPrompt {
    pub(crate) title: String,
    pub(crate) message: String,
    pub(crate) confirm: String,
    pub(crate) cancel: String,
}

/// 确认对话框的文案：标题是动作名，正文点明内容会交给哪个插件。
const CONFIRM_MESSAGE: (&str, &str) = (
    "将把这段内容交给插件「{plugin}」执行“{title}”，是否继续？",
    "\"{title}\" will send this content to the plugin \"{plugin}\". Continue?",
);
const CONFIRM_BUTTONS: ((&str, &str), (&str, &str)) = (("继续", "Continue"), ("取消", "Cancel"));

fn confirm_prompt(action: &PluginContentAction, language: &str) -> ConfirmPrompt {
    let title = action.title(language);
    ConfirmPrompt {
        message: localized(CONFIRM_MESSAGE, language)
            .replace("{plugin}", &action.plugin_name(language))
            .replace("{title}", &title),
        title,
        confirm: localized(CONFIRM_BUTTONS.0, language).to_string(),
        cancel: localized(CONFIRM_BUTTONS.1, language).to_string(),
    }
}

#[async_trait::async_trait]
impl ActionConfirmer for tauri::AppHandle {
    async fn confirm(&self, prompt: ConfirmPrompt) -> bool {
        use tauri::Manager;
        use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

        // 父窗口取发起内容动作的窗口（对话框模态于它，焦点随之归还）。
        let parent = super::CALLER_WINDOW
            .try_with(Clone::clone)
            .ok()
            .and_then(|label| self.get_webview_window(&label));
        let app = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut dialog = app
                .dialog()
                .message(prompt.message)
                .title(prompt.title)
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::OkCancelCustom(
                    prompt.confirm,
                    prompt.cancel,
                ));
            if let Some(window) = parent {
                dialog = dialog.parent(&window);
            }
            dialog.blocking_show()
        })
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "内容动作确认对话框任务失败，按不同意处理");
            false
        })
    }
}

#[async_trait::async_trait]
impl PinWindowHost for tauri::AppHandle {
    async fn open_pin_editor(&self, (label, version): (&str, u64)) -> Result<(), CommandError> {
        crate::app::commands::open_pin_image_editor(self.clone(), label.to_string(), version).await
    }

    async fn open_translated_pin(&self, png: Vec<u8>) -> Result<(), CommandError> {
        crate::app::commands::open_translated_pin(self, png)
            .map_err(|detail| CommandError::new("internal_error", detail, true))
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
            stt_category::UNSUPPORTED_AUDIO_FORMAT | stt_category::MALFORMED_AUDIO => Some((
                reason.as_str(),
                "不是受支持的 WAV 音频（需为 PCM 或 32 位浮点采样）",
                false,
            )),
            stt_category::AUDIO_BUDGET_EXCEEDED => {
                Some((reason.as_str(), "音频时长或大小超过上限", false))
            }
            stt_category::STALE_AUDIO_REF | stt_category::INVALID_AUDIO_REF => {
                Some((reason.as_str(), "音频文件已变化或不可用，请重试", true))
            }
            _ => None,
        },
        // 服务侧的 InvalidState 只有一种：STT 未配置。
        CapabilityError::InvalidState { .. } => {
            Some((stt_category::STT_NOT_CONFIGURED, "语音输入未配置本地模型", false))
        }
        CapabilityError::Backend { category, .. }
            if category == stt_category::STT_BACKEND_UNAVAILABLE =>
        {
            Some((category.as_str(), "语音识别引擎未就绪，请稍后重试", true))
        }
        // 服务侧的 Conflict 只有一种：STT 引擎忙。
        CapabilityError::Conflict { .. } => {
            Some((stt_category::STT_BUSY, "语音识别引擎忙，请稍后重试", true))
        }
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
    pub(crate) pin_host: Option<&'a dyn PinWindowHost>,
    /// 危险 / 敏感的插件动作的执行前确认；没有桌面宿主的运行时为 `None`。
    pub(crate) confirmer: Option<&'a dyn ActionConfirmer>,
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
            ContentTarget::PinEditor => self.start_pin_editor(action, resolved, language).await,
            ContentTarget::PinTranslate => {
                self.start_translated_pin(action, resolved, language, store)
                    .await
            }
            ContentTarget::Capability(capability_id) => {
                self.invoke(action, capability_id, resolved, language, store)
                    .await
            }
        };
        report(action.id, surface, &outcome);
        outcome
    }

    /// 插件贡献的内容动作（0.31.3）：复核 → 危险 / 敏感时先确认 → 正文绑参交给
    /// 声明的参数 → Registry 调用 → 按声明的结果形态投影。与内置的 Capability
    /// 目标走同一条调用路径，不另开执行体系。
    pub(crate) async fn run_plugin(
        &self,
        action: &PluginContentAction,
        resolved: &Resolved,
        surface: ContentSurface,
        snapshot: &PreconditionSnapshot,
        language: &str,
    ) -> Result<ContentActionOutcome, CommandError> {
        self.evaluator
            .check_plugin(action, resolved, surface, snapshot, language)?;
        if self.needs_confirmation(action) {
            // 该确认而没有确认入口：按不可用处理，不静默放行。
            let Some(confirmer) = self.confirmer else {
                return Err(unavailable_error(
                    &action.id,
                    &action.title(language),
                    Unavailable::Capability,
                ));
            };
            if !confirmer.confirm(confirm_prompt(action, language)).await {
                tracing::info!(
                    origin = "ContentAction",
                    surface = ?surface,
                    action = %action.id,
                    outcome = "cancelled",
                    "content action declined"
                );
                return Err(CapabilityError::Cancelled.into());
            }
            // 对话框开着的时候插件可能被禁用 / 更新：迟到确认在执行前重新复核，
            // 变化了就按结构化的“插件不可用”拒绝，而不是让 Registry 报“能力不存在”。
            self.evaluator
                .check_plugin(action, resolved, surface, snapshot, language)?;
        }
        let text = resolved
            .text()
            .ok_or_else(|| shape_error("文本", &resolved.material))?;
        let outcome = self
            .call(&action.capability_id, action.bind(text))
            .await
            .and_then(|result| {
                project_with(
                    action.result_policy(),
                    &action.id,
                    &action.capability_id,
                    result,
                    language,
                )
            })
            .map_err(CommandError::from);
        report(&action.id, surface, &outcome);
        outcome
    }

    /// 目标能力声明了危险或敏感：本地 surface 的 Registry 调用没有 AI 工具
    /// 适配层那道确认，由这里按能力的 policy 补上。
    fn needs_confirmation(&self, action: &PluginContentAction) -> bool {
        self.evaluator
            .registry
            .get(&action.capability_id)
            .is_some_and(|capability| capability.policy().requires_confirmation())
    }

    /// 来源恒为 `LocalSurface` 的能力调用；origin / runtime 门禁照常。
    async fn call(
        &self,
        capability_id: &str,
        args: serde_json::Value,
    ) -> Result<CapabilityResult, CapabilityError> {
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
        self.evaluator
            .registry
            .invoke(capability_id, args, &ctx)
            .await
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
        let Some(bind) = action.bind else {
            return Err(CommandError::new(
                "internal_error",
                "Capability 目标的内容动作必须声明绑参",
                false,
            ));
        };
        let args = bind(&prepared.bound);
        let result = self
            .call(capability_id, args)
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
            .ok_or_else(|| builtin_unavailable(action, language, Unavailable::Capability))?;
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
            return Err(builtin_unavailable(
                action,
                language,
                Unavailable::Capability,
            ));
        };
        if let Some(surface) = self.surface {
            surface.hide_main_window(EDITOR_HIDE_REASON);
        }
        let request = OpenEditorRequest {
            body: resolved
                .text()
                .ok_or_else(|| shape_error("文本", &resolved.material))?
                .to_string(),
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

    /// `pin.edit`：从贴图窗口打开图片编辑器（贴图来源）。贴图窗口自己不收起，
    /// 编辑完成后由编辑器原位替换回它。
    async fn start_pin_editor(
        &self,
        action: &ContentActionDef,
        resolved: &Resolved,
        language: &str,
    ) -> Result<ContentActionOutcome, CommandError> {
        let Some(host) = self.pin_host else {
            return Err(builtin_unavailable(
                action,
                language,
                Unavailable::Capability,
            ));
        };
        let pin = resolved
            .pin()
            .ok_or_else(|| shape_error("贴图", &resolved.material))?;
        host.open_pin_editor(pin).await?;
        Ok(ContentActionOutcome::Handoff)
    }

    /// `image.translate`：以翻译贴图打开。图片字节直接交给贴图窗口（同进程），
    /// 不签引用、不经前端；翻译在贴图窗口的会话里进行，这里只确认已贴出。
    async fn start_translated_pin(
        &self,
        action: &ContentActionDef,
        resolved: &Resolved,
        language: &str,
        store: &dyn ContentStore,
    ) -> Result<ContentActionOutcome, CommandError> {
        let Some(host) = self.pin_host else {
            return Err(builtin_unavailable(
                action,
                language,
                Unavailable::Capability,
            ));
        };
        let (png, _) = resolve::load_image(store, &resolved.material)
            .await
            .map_err(ResolveError::into_command_error)?;
        host.open_translated_pin(png).await?;
        Ok(ContentActionOutcome::Handoff)
    }
}
