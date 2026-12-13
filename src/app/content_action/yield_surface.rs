//! 内容动作的主窗让位（0.31.5）：包在真实端口外面的作用域端口。
//!
//! GUI starter 能力（`open_chat`、`edit_clipboard_image`）会在开窗前隐藏主窗，
//! 那是从主窗发起时的让位。内容动作集还会从快捷面板、贴图窗口发起：主窗不是
//! 发起方，不该被动到；能力开窗失败时，被隐藏的主窗也没人来恢复。执行器交给
//! 能力的端口换成这一层，隐藏与失败恢复就只属于发起会话：
//!
//! 主窗在取料后确认当前条目和选区，原生层再复核窗口的可见代次。失败只恢复本次
//! 让位产生的隐藏代次。能力自带的显隐请求由端口接管。

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tauri::ipc::Channel;
use tokio::sync::oneshot;

use crate::app::command_error::CommandError;
use crate::domain::capability::CapabilityError;
use crate::domain::capability::policy::{
    CaptureCleansePlan, CaptureFn, CaptureResult, EditorSourceRef, SurfaceError, SurfacePort,
    WindowActionResult,
};
use crate::infra::platform::window;

const MAX_PENDING_HANDOFFS: usize = 16;

/// 主窗的让位请求按票据各自等待回执，超时或 IPC 结束时释放。
#[derive(Default)]
pub(crate) struct HandoffConfirmation {
    next: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<bool>>>,
}

impl HandoffConfirmation {
    pub(super) async fn request(&self, channel: &Channel<u64>) -> Result<bool, CommandError> {
        let ticket = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (sender, receiver) = oneshot::channel();
        {
            let mut pending = self.pending.lock().unwrap_or_else(|error| error.into_inner());
            if pending.len() >= MAX_PENDING_HANDOFFS {
                return Err(CommandError::new("resource_busy", "主窗口正在处理其他操作", true));
            }
            pending.insert(ticket, sender);
        }
        let _pending = PendingHandoff { confirmation: self, ticket };
        if let Err(error) = channel.send(ticket) {
            tracing::debug!(%error, "内容动作让位确认投递失败");
            return Err(CommandError::new("internal_error", "无法确认主窗口当前选择", true));
        }
        match tokio::time::timeout(Duration::from_secs(1), receiver).await {
            Ok(Ok(current)) => Ok(current),
            Ok(Err(_)) => Err(CapabilityError::Cancelled.into()),
            Err(_) => Err(CapabilityError::Timeout {
                detail: "等待主窗口确认当前选择".into(),
            }.into()),
        }
    }

    pub(super) fn resolve(&self, ticket: u64, current: bool) {
        let sender = self.pending.lock().unwrap_or_else(|error| error.into_inner()).remove(&ticket);
        if let Some(sender) = sender {
            let _ = sender.send(current);
        }
    }
}

struct PendingHandoff<'a> {
    confirmation: &'a HandoffConfirmation,
    ticket: u64,
}

impl Drop for PendingHandoff<'_> {
    fn drop(&mut self) {
        self.confirmation.resolve(self.ticket, false);
    }
}

pub(super) struct MainWindowHandoff<'a> {
    pub app: &'a tauri::AppHandle,
    pub confirmation: &'a HandoffConfirmation,
    pub channel: Option<Channel<u64>>,
}

#[async_trait::async_trait]
pub(super) trait MainWindowLifecycle: Send + Sync {
    async fn hide_if_current(&self, revision: u64, reason: &str) -> Result<Option<u64>, CommandError>;
    async fn restore_if_current(&self, revision: u64) -> Result<Option<u64>, String>;
}

#[async_trait::async_trait]
impl MainWindowLifecycle for MainWindowHandoff<'_> {
    async fn hide_if_current(&self, revision: u64, reason: &str) -> Result<Option<u64>, CommandError> {
        let Some(channel) = &self.channel else {
            return Err(CapabilityError::Cancelled.into());
        };
        if window::main_window_revision() != revision || !self.confirmation.request(channel).await? {
            return Err(CapabilityError::Cancelled.into());
        }
        let reason = reason.to_string();
        let hidden = crate::app::window_orchestrator::on_ui(self.app, move |app| {
            // 等前端核对选区期间，原生窗口也可能已经关闭或重开。
            if window::main_window_revision() != revision || !window::is_visible() {
                return Ok(None);
            }
            Ok(Some(window::hide_main_if_current(app, revision, &reason)))
        }).await;
        match hidden {
            Ok(Some(hidden)) => Ok(hidden),
            Ok(None) => Err(CapabilityError::Cancelled.into()),
            Err(error) => {
                tracing::warn!(%error, "内容动作主窗让位失败");
                Ok(None)
            }
        }
    }

    async fn restore_if_current(&self, revision: u64) -> Result<Option<u64>, String> {
        crate::app::window_orchestrator::on_ui(self.app, move |app| {
            if window::main_window_revision() == revision && !window::is_visible() {
                window::show_main_window(app)?;
                return Ok(Some(window::main_window_revision()));
            }
            Ok(None)
        }).await
    }
}

pub(super) struct YieldSurface<'a> {
    inner: &'a dyn SurfacePort,
    main_window: Option<(&'a dyn MainWindowLifecycle, u64)>,
    hidden: tokio::sync::OnceCell<Option<u64>>,
}

impl<'a> YieldSurface<'a> {
    pub(super) fn new(
        inner: &'a dyn SurfacePort,
        main_window: Option<(&'a dyn MainWindowLifecycle, u64)>,
    ) -> Self {
        Self {
            inner,
            main_window,
            hidden: tokio::sync::OnceCell::new(),
        }
    }

    /// `Handoff` 结果的动作在产生副作用前让位：只有从主窗发起时才隐藏主窗。
    pub(super) async fn yield_for_handoff(&self, action_id: &str) -> Result<(), CommandError> {
        if let Some((window, revision)) = self.main_window {
            self.hidden.get_or_try_init(|| window.hide_if_current(revision, action_id)).await?;
        }
        Ok(())
    }

    /// 执行收尾：失败时恢复本次执行让出的主窗，错误留在主窗提示。主窗本来就
    /// 藏着、或不是发起方时，不多此一举地把它显示出来。
    pub(super) async fn settle<T>(&self, outcome: &mut Result<T, CommandError>) {
        if let Err(error) = outcome
            && let Some((window, _)) = self.main_window
            && let Some(&Some(revision)) = self.hidden.get()
        {
            match window.restore_if_current(revision).await {
                Ok(Some(restored)) => {
                    let detail = error.detail.get_or_insert_with(|| serde_json::json!({}));
                    if let Some(detail) = detail.as_object_mut() {
                        detail.insert("restored_main_revision".into(), restored.into());
                    }
                }
                Ok(None) => {}
                Err(reason) => tracing::warn!(%reason, "内容动作失败后恢复主窗失败"),
            }
        }
    }
}

#[async_trait::async_trait]
impl SurfacePort for YieldSurface<'_> {
    fn hide_main_window(&self, _reason: &str) {}

    fn show_main_window(&self) -> Result<(), String> {
        // 内容动作的显隐只由持有可见代次的异步宿主执行。
        Ok(())
    }

    // 其余操作原样转给真实端口——trait 的默认实现返回 `Unavailable`，不能靠它。
    fn open_settings(&self) -> Result<(), SurfaceError> {
        self.inner.open_settings()
    }

    fn open_sticky_manager(&self, sticky_id: Option<&str>) -> Result<(), SurfaceError> {
        self.inner.open_sticky_manager(sticky_id)
    }

    fn open_quick_panel(&self) -> Result<(), SurfaceError> {
        self.inner.open_quick_panel()
    }

    fn open_chat(
        &self,
        draft: &crate::domain::ai::attachment::OpenChatDraft,
    ) -> Result<(), SurfaceError> {
        self.inner.open_chat(draft)
    }

    fn open_clipboard_mode(&self) -> Result<(), SurfaceError> {
        self.inner.open_clipboard_mode()
    }

    fn open_gif_editor(&self) -> Result<(), SurfaceError> {
        self.inner.open_gif_editor()
    }

    async fn start_region_capture(&self, hide_blink_main: bool) -> Result<(), SurfaceError> {
        self.inner.start_region_capture(hide_blink_main).await
    }

    async fn start_image_editor(&self, source: EditorSourceRef) -> Result<bool, SurfaceError> {
        self.inner.start_image_editor(source).await
    }

    fn start_content_editor(
        &self,
        request: crate::domain::editor::OpenEditorRequest,
    ) -> Result<(), SurfaceError> {
        self.inner.start_content_editor(request)
    }

    async fn save_image_as_dialog(
        &self,
        default_name: (&str, &str),
    ) -> Result<Option<String>, SurfaceError> {
        self.inner.save_image_as_dialog(default_name).await
    }

    async fn stage_panel_image(&self, png: Vec<u8>) -> Result<u64, SurfaceError> {
        self.inner.stage_panel_image(png).await
    }

    fn exit_app(&self) {
        self.inner.exit_app();
    }

    fn validate_window_ref(&self, ref_id: &str) -> Result<isize, SurfaceError> {
        self.inner.validate_window_ref(ref_id)
    }

    fn is_blink_hwnd(&self, hwnd: isize) -> bool {
        self.inner.is_blink_hwnd(hwnd)
    }

    async fn capture_with_cleanse(
        &self,
        plan: CaptureCleansePlan,
        target_hwnd: Option<isize>,
        capture_fn: CaptureFn,
        verify_window_ref: Option<String>,
    ) -> Result<CaptureResult, SurfaceError> {
        self.inner
            .capture_with_cleanse(plan, target_hwnd, capture_fn, verify_window_ref)
            .await
    }

    async fn manage_window_action(
        &self,
        ref_id: &str,
        action: &str,
    ) -> Result<WindowActionResult, SurfaceError> {
        self.inner.manage_window_action(ref_id, action).await
    }
}
