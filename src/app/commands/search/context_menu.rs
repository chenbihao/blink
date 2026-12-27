//! 独立右键菜单窗口 commands。

use super::*;
use crate::infra::platform::window::WindowVisibility;
/// 会话与内容代次原子更新；旧协议 None 也必须与当前 None 严格匹配。
struct ActiveMenu {
    id: String,
    generation: Option<u64>,
    owner: String,
    panel_epoch: Option<u64>,
}

static ACTIVE_MENU: std::sync::Mutex<Option<ActiveMenu>> = std::sync::Mutex::new(None);

/// CSS 菜单高度对应客户区，而 SetWindowPos 接受外框尺寸；保留当前非客户区差值。
fn fitted_outer_height(
    outer: u32,
    client: u32,
    content_css: f64,
    viewport_css: f64,
) -> Option<u32> {
    if client == 0
        || outer < client
        || !content_css.is_finite()
        || !viewport_css.is_finite()
        || !(1.0..=8192.0).contains(&content_css)
        || !(1.0..=8192.0).contains(&viewport_css)
    {
        return None;
    }
    // 实际客户区 / CSS viewport 同时涵盖 DPI 与 WebView 缩放；物理像素向上取整防裁字。
    let desired_client = (content_css * f64::from(client) / viewport_css).ceil() as u32;
    (outer - client).checked_add(desired_client)
}

/// 弹窗按同一份参数重绘：条目、主题与底色透明度一起下发，避免只更新其中一部分。
fn render_menu_script(items: &str, theme: &str, glass_opacity: f64) -> String {
    let theme = serde_json::to_string(theme).unwrap_or_else(|_| "\"dark\"".to_string());
    let glass_opacity = serde_json::to_string(&glass_opacity).unwrap_or_else(|_| "1".to_string());
    format!(
        "window.__renderContextMenu && window.__renderContextMenu({items}, {theme}, {glass_opacity})"
    )
}

/// 菜单完成 layout 后仅校正高度，不重渲染、不抢焦点、不改变菜单宽度或外观。
#[tauri::command]
pub fn fit_context_menu_height(
    app: tauri::AppHandle,
    menu_id: String,
    generation: Option<u64>,
    content_height: f64,
    viewport_height: f64,
) -> Result<(), String> {
    let active = ACTIVE_MENU.lock().map_err(|e| e.to_string())?;
    if !matches_menu(active.as_ref(), Some(&menu_id), Some(generation)) {
        return Ok(());
    }
    let win = app
        .get_webview_window("context-menu")
        .ok_or("菜单窗口不存在")?;
    if !win.is_visible().map_err(|e| e.to_string())? {
        return Ok(());
    }
    let outer = win.outer_size().map_err(|e| e.to_string())?;
    let client = win.inner_size().map_err(|e| e.to_string())?;
    let height = fitted_outer_height(outer.height, client.height, content_height, viewport_height)
        .ok_or("菜单测量尺寸无效")?;
    if height == outer.height {
        return Ok(());
    }
    let origin = win.outer_position().map_err(|e| e.to_string())?;
    let scale = win.scale_factor().map_err(|e| e.to_string())?;
    let (x, y, _, _) = crate::infra::platform::window::clamp_context_menu_at(
        f64::from(outer.width) / scale,
        f64::from(height) / scale,
        Some((origin.x, origin.y)),
    );
    let hwnd = win.hwnd().map_err(|e| e.to_string())?;
    crate::infra::platform::window::place_at_physical(
        windows::Win32::Foundation::HWND(hwnd.0 as _),
        x,
        y,
        outer.width,
        height,
    );
    tracing::debug!(
        content_height,
        viewport_height,
        outer_height = outer.height,
        client_height = client.height,
        fitted_outer_height = height,
        "右键菜单实测高度校正"
    );
    Ok(())
}

/// 显示右键菜单独立窗口（突破主窗口边界裁剪）。
/// 复用已有窗口：首次创建，后续 hide → 更新数据 → show，避免重复创建 WebView2 的开销。
///
/// `width/height` 是菜单的 **CSS 像素**尺寸；光标物理坐标由后端 `GetCursorPos` 直接读取，
/// 不接受前端传入的 `screenX/Y`（WebView2 里那是 CSS 像素，高 DPI 屏会偏 1/3+）。
/// 定位/缩放/边界翻转全部走 `clamp_context_menu`。
#[tauri::command]
pub async fn show_context_menu(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    width: f64,
    height: f64,
    items: String,
    panel_epoch: Option<u64>,
    anchor: Option<(f64, f64)>,
) -> Result<(), String> {
    let owner = window.label().to_owned();
    if owner != "main"
        && !(owner == crate::app::quick_panel::LABEL
            && panel_epoch.is_some_and(|epoch| crate::app::quick_panel::is_shown(&app, epoch)))
    {
        return Err("invalid menu owner".into());
    }
    let menu_id = serde_json::from_str::<serde_json::Value>(&items)
        .map_err(|e| e.to_string())?
        .as_array()
        .and_then(|items| items.iter().find_map(|item| item.get("menuId")?.as_str()))
        .map(str::to_owned)
        .ok_or("右键菜单缺少会话标识")?;
    // 0.26.10：内容代次由前端管理（同 menuId 更新时递增）；后端只存取与校验
    let generation = serde_json::from_str::<serde_json::Value>(&items)
        .ok()
        .and_then(|value| {
            value.as_array().and_then(|items| {
                items
                    .iter()
                    .find_map(|item| item.get("generation")?.as_u64())
            })
        });
    let is_update = {
        let mut active = ACTIVE_MENU.lock().map_err(|e| e.to_string())?;
        if let Some(current) = active.as_ref()
            && current.id == menu_id
            && (current.owner != owner || generation < current.generation)
        {
            return Ok(());
        }
        let is_update = active.as_ref().is_some_and(|current| current.id == menu_id);
        let previous = active.replace(ActiveMenu {
            id: menu_id.clone(),
            generation,
            owner: owner.clone(),
            panel_epoch,
        });
        drop(active);
        if let Some(previous) = previous.filter(|previous| previous.owner != owner) {
            let _ = app.emit_to(
                previous.owner,
                EventNames::CONTEXT_MENU_CLOSED,
                serde_json::json!({"menuId": previous.id}),
            );
        }
        is_update
    };
    // 主题 resolve（auto → dark/light）；磨砂与主窗口同源，底色透明度一并下发。
    let (theme, glass_opacity) = {
        let pool = &app.state::<crate::infra::data::DbPools>().config;
        let config = crate::app::config::get_config(pool).await;
        let theme = crate::app::commands::resolve_effective_theme(&config.theme);
        let opacity = crate::app::setting_service::window_glass_opacity(
            config.window_acrylic,
            config.window_opacity,
        );
        (theme, opacity)
    };
    let menu_width = width.clamp(120.0, 8192.0);
    let menu_height = height.clamp(24.0, 8192.0);
    if !menu_width.is_finite() || !menu_height.is_finite() {
        return Err("invalid menu size".into());
    }
    if app.get_webview_window("context-menu").is_none() {
        let handle = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            crate::infra::platform::window::get_or_create_context_menu_window(
                &handle,
                "contextmenu-popup.html".into(),
                menu_width,
                menu_height,
            )
        })
        .await
        .map_err(|error| error.to_string())??;
    }
    crate::app::window_orchestrator::on_ui(&app, move |app| {
        let still_current = {
            let active = ACTIVE_MENU.lock().map_err(|e| e.to_string())?;
            matches_menu(active.as_ref(), Some(&menu_id), Some(generation))
        };
        let owner_visible = if let Some(epoch) = panel_epoch {
            crate::app::quick_panel::is_shown(app, epoch)
        } else {
            window.is_visible().unwrap_or(false)
        };
        if !still_current || !owner_visible {
            return Ok(());
        }

        let menu = app
            .get_webview_window("context-menu")
            .ok_or("菜单窗口不存在")?;
        let origin = if is_update && menu.is_visible().unwrap_or(false) {
            menu.outer_position().ok().map(|pos| (pos.x, pos.y))
        } else {
            anchor.and_then(|(x, y)| {
                let origin = window.inner_position().ok()?;
                let scale = window.scale_factor().ok()?;
                Some((
                    origin.x.saturating_add((x * scale).round() as i32),
                    origin.y.saturating_add((y * scale).round() as i32),
                ))
            })
        };
        let (x, y, w, h) =
            crate::infra::platform::window::clamp_context_menu_at(menu_width, menu_height, origin);
        crate::infra::platform::window::set_context_menu_payload(
            items.clone(),
            theme.clone(),
            glass_opacity,
        );
        crate::infra::platform::window::queue_window_glass(
            app,
            "context-menu",
            glass_opacity < 1.0,
        );
        if let Ok(hwnd) = menu.hwnd() {
            let hwnd = windows::Win32::Foundation::HWND(hwnd.0 as _);
            crate::infra::platform::window::place_at_physical(hwnd, x, y, w, h);
            crate::infra::platform::window::apply_cloak(hwnd, false);
            if !is_update || !menu.is_visible().unwrap_or(false) {
                menu.show_with_webview().map_err(|e| e.to_string())?;
                // 覆盖 show / WM_DPICHANGED 带来的首次跨屏尺寸调整。
                crate::infra::platform::window::place_at_physical(hwnd, x, y, w, h);
                crate::infra::platform::window::force_topmost(hwnd);
            }
        } else {
            menu.set_size(tauri::PhysicalSize::new(w, h))
                .map_err(|e| e.to_string())?;
            menu.set_position(tauri::PhysicalPosition::new(x, y))
                .map_err(|e| e.to_string())?;
            menu.show_with_webview().map_err(|e| e.to_string())?;
        }
        menu.eval(&render_menu_script(&items, &theme, glass_opacity))
            .map_err(|e| e.to_string())?;
        if owner != "main" && !is_update {
            let _ = menu.set_focus();
        }
        Ok(())
    })
    .await
}

/// 前端 ready 主动拉取首次菜单载荷，避免预热刚建完但模块脚本尚未注册时 eval 丢失。
#[tauri::command]
pub fn take_context_menu_payload() -> Option<serde_json::Value> {
    crate::infra::platform::window::take_context_menu_payload().map(
        |(items, theme, glass_opacity)| {
            serde_json::json!({
                "items": items,
                "theme": theme,
                "glassOpacity": glass_opacity,
            })
        },
    )
}

/// 隐藏右键菜单窗口（hide 而非 close，保留窗口供下次复用）。
#[tauri::command]
pub async fn hide_context_menu(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    menu_id: Option<String>,
    restore_focus: Option<bool>,
) -> Result<(), String> {
    crate::app::window_orchestrator::on_ui(&app, move |app| {
        let owner = (window.label() != "context-menu").then_some(window.label());
        let closed = hide_context_menu_window(app, owner, menu_id.as_deref(), None, true)?;
        if restore_focus == Some(true)
            && window.label() == "context-menu"
            && let Some(closed) = closed
        {
            focus_menu_owner(app, &closed);
        }
        Ok(())
    })
    .await
}

pub(crate) fn hide_context_menu_for_owner(app: &tauri::AppHandle, owner: &str) {
    let _ = hide_context_menu_window(app, Some(owner), None, None, true);
}

fn hide_context_menu_window(
    app: &tauri::AppHandle,
    owner: Option<&str>,
    menu_id: Option<&str>,
    expected_generation: Option<Option<u64>>,
    notify_dismissal: bool,
) -> Result<Option<ActiveMenu>, String> {
    let closed = {
        let mut active = ACTIVE_MENU.lock().map_err(|e| e.to_string())?;
        if !matches_menu(active.as_ref(), menu_id, expected_generation)
            || owner
                .is_some_and(|owner| active.as_ref().is_none_or(|current| current.owner != owner))
        {
            return Ok(None);
        }
        active.take()
    };
    let Some(closed) = closed else {
        return Ok(None);
    };
    if let Some(win) = app.get_webview_window("context-menu") {
        // DWM Cloak 先行：瞬间消失无 fade 动画，避免截图时拍到右键窗口残影
        if let Ok(hwnd) = win.hwnd() {
            crate::infra::platform::window::apply_cloak(
                windows::Win32::Foundation::HWND(hwnd.0 as _),
                true,
            );
        }
        let _ = win.hide_with_webview();
        tracing::trace!("hide_context_menu: 已隐藏右键菜单窗口");
    }
    // Action callbacks have their own completion event; a dismissal must not
    // invalidate currentItems before CONTEXT_MENU_ACTION arrives.
    if notify_dismissal {
        app.emit_to(
            &closed.owner,
            EventNames::CONTEXT_MENU_CLOSED,
            serde_json::json!({"menuId": closed.id}),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(Some(closed))
}

fn matches_menu(
    active: Option<&ActiveMenu>,
    menu_id: Option<&str>,
    generation: Option<Option<u64>>,
) -> bool {
    menu_id.is_none_or(|id| active.is_some_and(|current| current.id == id))
        && generation
            .is_none_or(|expected| active.is_some_and(|current| current.generation == expected))
}

fn focus_menu_owner(app: &tauri::AppHandle, menu: &ActiveMenu) {
    if menu
        .panel_epoch
        .is_some_and(|epoch| !crate::app::quick_panel::is_shown(app, epoch))
    {
        return;
    }
    if let Some(window) = app.get_webview_window(&menu.owner)
        && window.is_visible().unwrap_or(false)
    {
        let _ = window.set_focus();
    }
}

/// Popup 窗口菜单项被点击 → 通知主窗口执行动作。
/// action_id 是菜单项的唯一标识（JSON 数组索引）。
///
/// **顺序很重要**：先隐藏 Popup + 主窗口获焦，再 emit 事件。
/// 否则前端收到事件时 Popup 仍是前台窗口，`document.hasFocus() === false`，
/// `navigator.clipboard.readText()` 会被 Chromium 以「document 未获焦」为由拒绝，
/// `execCommand("paste")` 同样失效——症状就是「点粘贴，输入框仍空」（右键在
/// 主窗口边框时尤其容易复现，此时主窗口本就不是前台）。
#[tauri::command]
pub async fn context_menu_action(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    action_id: u32,
    menu_id: String,
    generation: Option<u64>,
) -> Result<(), String> {
    // 校验与消费同一锁内完成；None 不能绕过已有代次。
    if window.label() != "context-menu" {
        return Err("invalid menu caller".into());
    }
    crate::app::window_orchestrator::on_ui(&app, move |app| {
        // 消费、隐藏、归还焦点和通知在同一窗口线程执行。
        let Some(closed) =
            hide_context_menu_window(app, None, Some(&menu_id), Some(generation), false)?
        else {
            tracing::debug!("丢弃已失效或旧代次的右键菜单回调");
            return Ok(());
        };
        focus_menu_owner(app, &closed);
        app.emit_to(
            &closed.owner,
            EventNames::CONTEXT_MENU_ACTION,
            serde_json::json!({"actionId":action_id,"menuId":menu_id,"generation":generation}),
        )
        .map_err(|e| e.to_string())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::{ActiveMenu, fitted_outer_height, matches_menu, render_menu_script};

    #[test]
    fn render_script_carries_items_theme_and_glass_opacity() {
        let items = r#"[{"label":"a"}]"#;
        assert_eq!(
            render_menu_script(items, "light", 0.6),
            r#"window.__renderContextMenu && window.__renderContextMenu([{"label":"a"}], "light", 0.6)"#
        );
        // 透明度非法时序列化成 null，弹窗据此回退为不透明，而不是把菜单变成全透明。
        assert!(render_menu_script("[]", "dark", f64::NAN).ends_with("([], \"dark\", null)"));
    }

    #[test]
    fn measured_menu_height_preserves_native_frame() {
        // 真机数据：外框 339 / 客户区 330，菜单 content 311 + padding 16 = 327。
        assert_eq!(fitted_outer_height(339, 330, 327.0, 330.0), Some(336));
        assert_eq!(fitted_outer_height(336, 327, 327.0, 327.0), Some(336));
        // 150% DPI，以及未带非客户区的窗口；不足一个物理像素向上取整。
        assert_eq!(fitted_outer_height(509, 495, 327.0, 330.0), Some(505));
        assert_eq!(fitted_outer_height(330, 330, 327.25, 330.0), Some(328));
        assert_eq!(fitted_outer_height(339, 330, 400.0, 330.0), Some(409));
    }

    #[test]
    fn invalid_menu_measurements_are_rejected() {
        for value in [0.0, -1.0, f64::NAN, f64::INFINITY, 100_000.0] {
            assert_eq!(fitted_outer_height(339, 330, value, 330.0), None);
            assert_eq!(fitted_outer_height(339, 330, 327.0, value), None);
        }
        assert_eq!(fitted_outer_height(8, 0, 327.0, 330.0), None);
        assert_eq!(fitted_outer_height(320, 330, 327.0, 330.0), None);
    }

    #[test]
    fn menu_click_requires_exact_session_and_generation() {
        let active = ActiveMenu {
            id: "menu".into(),
            generation: Some(1),
            owner: "main".into(),
            panel_epoch: None,
        };
        assert!(matches_menu(Some(&active), Some("menu"), Some(Some(1))));
        for generation in [None, Some(0), Some(2)] {
            assert!(!matches_menu(Some(&active), Some("menu"), Some(generation)));
        }
        assert!(!matches_menu(Some(&active), Some("other"), Some(Some(1))));
        assert!(!matches_menu(None, Some("menu"), Some(Some(1))));
        assert!(
            matches_menu(Some(&active), Some("menu"), None),
            "取消只按会话匹配"
        );
        let legacy = ActiveMenu {
            generation: None,
            ..active
        };
        assert!(matches_menu(Some(&legacy), Some("menu"), Some(None)));
    }
}
