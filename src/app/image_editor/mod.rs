//! 图片编辑会话服务（0.31.8）——应用层的图片编辑 Interaction。
//!
//! Capability `edit_clipboard_image` 与按内容句柄打开编辑器的本地入口（内容动作
//! `image.edit` / `pin.edit`）共用这一个服务：来源识别、会话生命周期和提交分派
//! 都在这里，不再散在 `search/media.rs` 的搜索命令集合里（phase 0.31 §3.0 / §5.9）。
//!
//! - **会话与目标**在 [`session`]：宿主持有会话身份、类型化提交目标和“已写入”
//!   水位；前端以会话标识和合成后的 PNG 提交。
//! - **落点**是下面的 [`Host`]：编辑载荷、`chord-screenshot` 窗口，以及三类目标
//!   各自的写入（剪贴板、贴图原位替换、面板条目更新）。
//!
//! Capability 只拿得到图片字节、拿不到来源身份，提交目标固定为复制到剪贴板；
//! 原位写回的目标只由带内容句柄的本地入口绑定。

mod session;

#[cfg(test)]
mod tests;

pub(crate) use session::{
    CommitTarget, EditorSource, ImageEditorError, OpenOutcome, OutputError, SessionKey,
};

use std::future::Future;
use std::sync::Arc;

use tauri::{AppHandle, Manager};

use crate::app::command_error::CommandError;
use crate::domain::clipboard::{ClipboardWriteSource, write_png};
use crate::domain::event::CapabilityEnv;
use crate::infra::platform::{image_editor, window};

/// 编辑器窗口的 label：与截图 overlay 共用同一个预热 WebView。
pub(crate) const EDITOR_WINDOW: &str = "chord-screenshot";

/// 打开图片编辑器的错误分类（0.31.0）。内容动作入口与 Capability 路径
/// （`SurfacePort::start_image_editor`）共用同一份错误协议。
#[derive(Debug)]
pub(crate) enum OpenImageEditorError {
    /// 建立会话失败（载荷 / 尺寸 / 解码）。
    Begin(String),
    /// 恢复录制覆盖层失败的原始错误。
    Overlay(String),
    /// 正在录制：已返回录制控制栏。
    Recording,
    /// 显示编辑窗口失败（会话已回滚）。
    Show(String),
}

impl OpenImageEditorError {
    /// IPC 出口投影——错误码、文案与 0.20.4 起保持一致。
    pub(crate) fn into_command_error(self) -> CommandError {
        match self {
            Self::Overlay(detail) => CommandError::new("recording_overlay", detail, true),
            Self::Recording => {
                CommandError::new("recording_overlay", "当前正在录制，已返回录制控制栏", true)
            }
            Self::Begin(detail) => {
                CommandError::new("internal_error", format!("建立编辑会话失败: {detail}"), false)
            }
            Self::Show(detail) => {
                CommandError::new("internal_error", format!("显示编辑窗口失败: {detail}"), false)
            }
        }
    }
}

impl ImageEditorError {
    /// IPC 出口投影：前端按 `code` 分类——`stale_session` 不再承接，`conflict`
    /// 按 `detail.target` 说明是哪一处变了，其余保留可重试的原因为诊断信息。
    pub(crate) fn into_command_error(self) -> CommandError {
        match self {
            Self::StaleSession => CommandError::new("stale_session", "编辑会话已失效", false),
            Self::Conflict { target, reason } => CommandError::with_detail(
                "conflict",
                "内容已变化，未执行",
                false,
                serde_json::json!({ "target": target, "reason": reason }),
            ),
            Self::Clipboard(detail) => {
                CommandError::new("clipboard_error", format!("写入剪贴板失败: {detail}"), true)
            }
            Self::Storage(detail) => {
                CommandError::new("io", format!("保存失败: {detail}"), true)
            }
        }
    }
}

/// 单活动图片编辑会话。由 main.rs manage，command 层与 SurfacePort 经 State 取用。
pub(crate) struct ImageEditorService {
    app: AppHandle,
    sessions: session::ImageEditorSessions,
}

impl ImageEditorService {
    pub(crate) fn new(app: AppHandle) -> Self {
        Self {
            app,
            sessions: session::ImageEditorSessions::default(),
        }
    }

    /// 打开编辑器：绑定会话与提交目标；已有会话时聚焦或保留（见
    /// [`session::decide_open`]）。
    pub(crate) async fn open(
        &self,
        png: Vec<u8>,
        source: EditorSource<'_>,
        target: CommitTarget,
    ) -> Result<OpenOutcome, OpenImageEditorError> {
        self.sessions.open(png, source, target, &Host(self.app.clone())).await
    }

    /// 确认：按会话内保存的目标写入，成功即结束会话。
    pub(crate) async fn commit(
        &self,
        key: &SessionKey,
        png: Vec<u8>,
    ) -> Result<(), ImageEditorError> {
        self.sessions.commit(key, png, &Host(self.app.clone())).await
    }

    /// 会话内的显式输出（复制到剪贴板、另存为、钉图），成功即结束会话。
    pub(crate) async fn output<T, E, F>(
        &self,
        key: &SessionKey,
        output: F,
    ) -> Result<T, OutputError<E>>
    where
        F: Future<Output = Result<T, E>>,
    {
        self.sessions.output(key, &Host(self.app.clone()), output).await
    }

    /// 取消：结束会话，不写入。
    pub(crate) async fn cancel(&self, key: &SessionKey) {
        self.sessions.cancel(key, &Host(self.app.clone())).await;
    }
}

/// 内容动作入口：按内容句柄带类型化提交目标打开编辑器。命令传服务本体，单测
/// 传记录桩；没有这个服务的运行时按“目标不可用”处理。
#[async_trait::async_trait]
pub(crate) trait ImageEditorLauncher: Send + Sync {
    async fn launch(
        &self,
        png: Vec<u8>,
        source: EditorSource<'_>,
        target: CommitTarget,
    ) -> Result<(), CommandError>;
}

#[async_trait::async_trait]
impl ImageEditorLauncher for ImageEditorService {
    async fn launch(
        &self,
        png: Vec<u8>,
        source: EditorSource<'_>,
        target: CommitTarget,
    ) -> Result<(), CommandError> {
        self.open(png, source, target)
            .await
            .map(|_| ())
            .map_err(OpenImageEditorError::into_command_error)
    }
}

/// 生产宿主：编辑载荷、`chord-screenshot` 窗口与三类提交目标的落点。
struct Host(AppHandle);

#[async_trait::async_trait]
impl session::ImageEditorHost for Host {
    async fn commit(&self, target: &CommitTarget, png: Vec<u8>) -> Result<(), ImageEditorError> {
        match target {
            CommitTarget::Clipboard => {
                // 以用户来源写入：监听器照常把编辑结果采进剪贴板历史，
                // 历史源图与源文件都不动。
                let bytes = png.len();
                write_png(png, ClipboardWriteSource::User)
                    .await
                    .map_err(|error| ImageEditorError::Clipboard(error.to_string()))?;
                tracing::info!(bytes, "编辑图片已复制到剪贴板");
                Ok(())
            }
            CommitTarget::Pin {
                label,
                session,
                version,
            } => {
                self.apply_to_pin(label, *session, *version, png)
                    .await
            }
            CommitTarget::PanelImage { id, version } => {
                crate::app::quick_panel::replace_panel_image(&self.0, *id, *version, png).await
            }
        }
    }

    fn show(
        &self,
        png: Vec<u8>,
        session: &SessionKey,
        target: &CommitTarget,
        source: EditorSource<'_>,
    ) -> Result<(), OpenImageEditorError> {
        let app = &self.0;
        let overlay = app.state::<Arc<crate::app::gif_service::GifService>>();
        let _overlay_session = overlay.lock_overlay_session();
        if crate::app::gif_service::restore_active_overlay(app)
            .map_err(OpenImageEditorError::Overlay)?
        {
            return Err(OpenImageEditorError::Recording);
        }
        let bytes = png.len();
        let meta = image_editor::begin_session(png).map_err(|error| {
            tracing::warn!(error = %error, bytes, "图片编辑载荷建立失败");
            OpenImageEditorError::Begin(error)
        })?;
        let source_pin = match target {
            CommitTarget::Pin { label, session, .. } => Some((label.as_str(), *session)),
            _ => None,
        };
        // 载荷校验通过后才开窗；开窗失败回滚载荷，不留半开的会话。
        if let Err(error) = window::show_image_editor_window(
            app,
            meta,
            source_pin,
            window::ImageEditorInit {
                kind: source.kind(),
                session_ref: &session.session_ref,
                generation: session.generation,
                target: target.kind(),
            },
        ) {
            image_editor::end_session();
            tracing::error!(error = %error, "显示编辑窗口失败");
            return Err(OpenImageEditorError::Show(error));
        }
        tracing::info!(
            session_ref = %session.session_ref,
            generation = session.generation,
            target = target.kind(),
            png_bytes = bytes,
            "图片编辑器已打开"
        );
        Ok(())
    }

    fn focus(&self) {
        if let Some(win) = self.0.get_webview_window(EDITOR_WINDOW) {
            let _ = win.set_focus();
        }
    }

    fn payload_alive(&self) -> bool {
        image_editor::is_active()
    }

    async fn finish(&self) {
        window::hide_image_editor_window(&self.0);
    }
}

impl Host {
    /// 应用到贴图：原窗口会话与图片版本都匹配才原位替换（保留位置与缩放）。
    /// 原贴图已经关闭时沿用重新钉到桌面；原窗口已换图则按冲突拒绝。
    async fn apply_to_pin(
        &self,
        label: &str,
        session: u64,
        version: u64,
        png: Vec<u8>,
    ) -> Result<(), ImageEditorError> {
        let png = Arc::new(png);
        // 原窗口已关时字节要拿回来重新钉图：替换本身只读不接管。
        let held = Arc::clone(&png);
        let label = label.to_owned();
        let target = label.clone();
        // 外层是主线程派发的失败，内层才是替换本身的结论（原位 / 已关 / 版本不符）。
        let replaced = crate::app::window_orchestrator::on_ui(&self.0, move |app| {
            Ok(window::replace_pin_image(app, &target, session, version, png))
        })
        .await;
        match replaced {
            Ok(Ok(window::PinReplace::Replaced { .. })) => {
                tracing::info!(label = %label, "编辑图片已替换回原贴图窗口");
                Ok(())
            }
            Ok(Ok(window::PinReplace::Gone)) => {
                tracing::info!(label = %label, "原贴图窗口已关，编辑图片重新钉到桌面");
                self.repin(held).await
            }
            Ok(Ok(window::PinReplace::Changed)) => {
                tracing::info!(label = %label, "原贴图窗口已换图，编辑结果未应用");
                Err(ImageEditorError::Conflict {
                    target: "pin",
                    reason: "image_changed",
                })
            }
            Ok(Err(error)) | Err(error) => Err(ImageEditorError::Storage(error)),
        }
    }

    /// 重新钉图：与 `pin_image` 能力的兜底落点一致——光标所在显示器工作区中心，
    /// 原始尺寸。
    async fn repin(&self, png: Arc<Vec<u8>>) -> Result<(), ImageEditorError> {
        let shown = crate::app::window_orchestrator::on_ui(&self.0, move |app| {
            let env = app.state::<Arc<crate::app::domain_env::TauriDomainEnv>>();
            // 只有这里还持有这份字节，取回所有权免得再复制一张大图。
            let png = Arc::try_unwrap(png).unwrap_or_else(|shared| (*shared).clone());
            env.show_pin_image(png, None, None)
        })
        .await;
        match shown {
            Ok((screen_x, screen_y)) => {
                tracing::info!(screen_x, screen_y, "编辑图片已重新钉到桌面");
                Ok(())
            }
            Err(error) => Err(ImageEditorError::Storage(error)),
        }
    }
}
