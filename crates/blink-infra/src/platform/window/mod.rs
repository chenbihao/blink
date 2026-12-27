//! 窗口控制：平台接口 + 通用逻辑。
//!
//! 平台特定实现（如 Windows GetForegroundWindow）在对应平台模块中。

// 平台特定实现
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "windows")]
pub mod scroll_capture;

#[cfg(target_os = "windows")]
mod main_placement;

#[cfg(target_os = "windows")]
mod monitor_placement;

#[cfg(target_os = "windows")]
pub(crate) use monitor_placement::external_foreground_fullscreen;

#[cfg(target_os = "windows")]
pub use monitor_placement::{
    AppliedGeometry, ForegroundWindowProbe, MonitorSnapshot, PhysicalRect, TargetMonitorPolicy,
    apply_window_geometry_for_dpi, covers_virtual_desktop, is_dpi_rescale, is_minimized_sentinel_rect,
    is_shell_window_class, is_usable_foreground_window, monitor_for_hwnd, monitor_for_point,
    monitor_snapshot, primary_monitor_snapshot, resolve_target_monitor, window_rect,
};

#[cfg(target_os = "windows")]
mod main_glass;

#[cfg(target_os = "windows")]
pub use main_glass::{
    prepare_window_glass, release_main_glass, release_quick_panel_glass, resize_main_glass,
    resize_quick_panel_glass, shutdown_main_glass,
};

#[cfg(target_os = "windows")]
pub use main_placement::{
    MainWindowLayoutRequest, MainWindowLayoutState, MainWindowPlacement, emit_main_window_shown,
    main_window_layout_state, main_window_revision, resize_main_window, spawn_main_window_caret_refine,
};

// 0.15.8：窗口枚举（智能吸附）
#[cfg(target_os = "windows")]
mod list;

// 0.22.14：窗口控制原语 + opaque window_ref 注册表
#[cfg(target_os = "windows")]
mod control;

#[cfg(target_os = "windows")]
mod paste;

#[cfg(target_os = "windows")]
pub use paste::PasteTarget;

// 0.31.27：窗口显隐与 WebView 可见性同步（只依赖 Tauri API，不限平台）。
mod visibility;

pub use visibility::{WindowVisibility, suspend_hidden_webview_when_settled};

#[cfg(target_os = "windows")]
pub use windows::{
    ChatCloseCallback, ChatPrefillAttachment, ChatPrefillData, ImageEditorInit, PinImage, PinReplace, PinTranslate,
    VOICE_W, WelcomeCloseCallback,
    ack_chat_prefill, apply_cloak, center_of_active_monitor, clamp_context_menu, clamp_context_menu_at,
    clamp_to_work_area, compute_cursor_titlebar_position, create_main_window,
    disable_rounded_corners, enable_rounded_corners, flush_all_sticky_windows, force_topmost, get_foreground_hwnd,
    close_pin_if_current, get_or_create_context_menu_window, get_pin_image_png,
    get_pin_snapshot, get_sticky_window, release_sticky_window, restore_pin_window,
    get_pin_window_rect, get_pin_window_work_area, get_primary_monitor_center, get_or_create_window, hide, hide_chat_window_primitive,
    hide_for_screenshot, hide_image_editor_window, hide_main_if_current, hide_screenshot_overlay, hide_sticky_window,
    hide_voice_overlay, install_sysmenu_blocker, is_app_exiting, is_left_button_down, is_main_ai_active, is_terminal_window,
    is_visible, last_external_foreground_hwnd, mark_pin_spare_ready, mark_spare_ready,
    mark_window_page_loading, mark_window_page_ready, eval_when_window_ready, on_focused, open_settings, place_at_physical,
    preheat_secondary_windows, queue_window_glass, refresh_pin_image, refresh_pin_image_by_label, replace_pin_image, restore_foreground,
    restore_foreground_g2, set_app_exiting, set_context_menu_payload, set_last_external_hwnd,
    cursor_pos_virtual, show_main_window_with_placement,
    set_chat_prefill, set_main_ai_active, set_overlay_record_active, is_overlay_record_active, restore_recording_overlay, show_chat_window, show_content_editor_window,
    show_image_editor_window, show_main_window, show_pin_window, show_screenshot_overlay,
    show_sticky_window, show_theme_debug_window, show_voice_overlay,
    show_welcome_window, start_watchdog, take_chat_prefill,
    quick_panel_hide_on_blur, set_quick_panel_hide_on_blur, QuickPanelHideCallback,
    take_context_menu_payload, unhide_after_screenshot, update_grace_period, update_sticky_taskbar,
    wait_frame_after_hide,
};

// 0.15.8：智能窗口吸附——枚举可吸附窗口
#[cfg(target_os = "windows")]
pub use list::{PickableWindow, enumerate_pickable_windows, get_window_dwm_rect};

// 0.22.14：窗口控制原语 + opaque window_ref
#[cfg(target_os = "windows")]
pub use control::{
    RefValidation, activate_window, cleanup_old_refs, collect_blink_hwnds, dwm_flush,
    get_foreground, get_window_pid, hwnd_from_isize, is_cloaked, is_hwnd_valid, is_maximized, is_minimized,
    maximize_window, minimize_window, next_generation, register_window_ref, restore_window,
    set_foreground, validate_window_ref_detailed,
};

// 0.18.2：控件级智能吸附——UIA 控件提示
#[cfg(target_os = "windows")]
pub use crate::platform::uia::ControlHint;
