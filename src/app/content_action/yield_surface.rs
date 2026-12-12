//! 内容动作的主窗让位（0.31.5）：包在真实端口外面的作用域端口。
//!
//! GUI starter 能力（`open_chat`、`edit_clipboard_image`）会在开窗前隐藏主窗，
//! 那是从主窗发起时的让位。内容动作集还会从快捷面板、贴图窗口发起：主窗不是
//! 发起方，不该被动到；能力开窗失败时，被隐藏的主窗也没人来恢复。执行器交给
//! 能力的端口换成这一层，隐藏与失败恢复就只属于发起会话：
//!
//! 主窗的可见代次在 IPC 入口捕获。只有这一代仍可见时才让位，失败后也只恢复
//! 本次让位产生的隐藏代次。能力自带的显隐请求由端口接管。

use crate::domain::capability::policy::{
    CaptureCleansePlan, CaptureFn, CaptureResult, EditorSourceRef, SurfaceError, SurfacePort,
    WindowActionResult,
};

use crate::app::command_error::CommandError;

#[async_trait::async_trait]
pub(super) trait MainWindowLifecycle: Send + Sync {
    async fn hide_if_current(&self, revision: u64, reason: &str) -> Result<Option<u64>, String>;
    async fn restore_if_current(&self, revision: u64) -> Result<(), String>;
}

#[async_trait::async_trait]
impl MainWindowLifecycle for tauri::AppHandle {
    async fn hide_if_current(&self, revision: u64, reason: &str) -> Result<Option<u64>, String> {
        let reason = reason.to_string();
        crate::app::window_orchestrator::on_ui(self, move |app| {
            Ok(crate::infra::platform::window::hide_main_if_current(app, revision, &reason))
        }).await
    }

    async fn restore_if_current(&self, revision: u64) -> Result<(), String> {
        crate::app::window_orchestrator::on_ui(self, move |app| {
            use crate::infra::platform::window;
            if window::main_window_revision() == revision && !window::is_visible() {
                window::show_main_window(app)?;
            }
            Ok(())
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
    pub(super) async fn yield_for_handoff(&self, action_id: &str) {
        if let Some((window, revision)) = self.main_window {
            self.hidden.get_or_init(|| async {
                match window.hide_if_current(revision, action_id).await {
                    Ok(hidden) => hidden,
                    Err(error) => {
                        tracing::warn!(%error, "内容动作主窗让位失败");
                        None
                    }
                }
            }).await;
        }
    }

    /// 执行收尾：失败时恢复本次执行让出的主窗，错误留在主窗提示。主窗本来就
    /// 藏着、或不是发起方时，不多此一举地把它显示出来。
    pub(super) async fn settle<T>(&self, outcome: &Result<T, CommandError>) {
        if outcome.is_err()
            && let Some((window, _)) = self.main_window
            && let Some(&Some(revision)) = self.hidden.get()
            && let Err(reason) = window.restore_if_current(revision).await
        {
            tracing::warn!(%reason, "内容动作失败后恢复主窗失败");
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

    fn open_sticky_manager(&self) -> Result<(), SurfaceError> {
        self.inner.open_sticky_manager()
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

    fn start_image_editor(&self, source: EditorSourceRef) -> Result<bool, SurfaceError> {
        self.inner.start_image_editor(source)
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
