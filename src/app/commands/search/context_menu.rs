//! 独立右键菜单窗口 commands。

use super::*;
/// 会话与内容代次原子更新；旧协议 None 也必须与当前 None 严格匹配。
static ACTIVE_MENU: std::sync::Mutex<Option<(String, Option<u64>)>> = std::sync::Mutex::new(None);

/// CSS 菜单高度对应客户区，而 SetWindowPos 接受外框尺寸；保留当前非客户区差值。
fn fitted_outer_height(outer: u32, client: u32, content_css: f64, viewport_css: f64) -> Option<u32> {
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
    let win = app.get_webview_window("context-menu").ok_or("菜单窗口不存在")?;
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
        content_height, viewport_height,
        outer_height = outer.height, client_height = client.height,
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
    width: f64,
    height: f64,
    items: String,
) -> Result<(), String> {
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
        if let Some((id, previous)) = active.as_ref()
            && id == &menu_id
            && generation < *previous
        {
            return Ok(());
        }
        let is_update = active.as_ref().is_some_and(|(id, _)| id == &menu_id);
        *active = Some((menu_id.clone(), generation));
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
    let glass_enabled = glass_opacity < 1.0;

    if ACTIVE_MENU.lock().map_err(|e| e.to_string())?.as_ref()
        != Some(&(menu_id.clone(), generation))
    {
        return Ok(());
    }
    // 显示前幂等对齐玻璃层；窗口还没建时跳过，建完后再补一次。
    crate::infra::platform::window::queue_window_glass(&app, "context-menu", glass_enabled);
    if is_update
        && let Some(win) = app.get_webview_window("context-menu")
        && win.is_visible().unwrap_or(false)
        && let Ok(origin) = win.outer_position()
    {
        let (x, y, w, h) = crate::infra::platform::window::clamp_context_menu_at(
            width,
            height,
            Some((origin.x, origin.y)),
        );
        crate::infra::platform::window::set_context_menu_payload(
            items.clone(),
            theme.clone(),
            glass_opacity,
        );
        win.eval(&render_menu_script(&items, &theme, glass_opacity))
            .map_err(|e| e.to_string())?;
        if let Ok(hwnd) = win.hwnd() {
            crate::infra::platform::window::place_at_physical(
                windows::Win32::Foundation::HWND(hwnd.0 as _),
                x,
                y,
                w,
                h,
            );
        } else {
            win.set_size(tauri::PhysicalSize::new(w, h))
                .map_err(|e| e.to_string())?;
        }
        tracing::trace!(generation, x, y, w, h, "右键菜单原地更新");
        return Ok(());
    }
    // 多屏感知定位：Win32 直接拿光标物理坐标 + 目标屏 DPI 缩放 + 智能翻转
    let (fx, fy, fw, fh) = crate::infra::platform::window::clamp_context_menu(width, height);
    crate::infra::platform::window::set_context_menu_payload(
        items.clone(),
        theme.clone(),
        glass_opacity,
    );

    // 复用已有窗口：resize → reposition → show → eval 渲染新数据 → force_topmost
    // ⚠️ 不能在隐藏态用 emit 传数据：WebView2 在 IsVisible=false 时会丢弃事件
    // （曾导致「窗口尺寸已撑开、内容却没更新」）。改用 eval（走 ExecuteScript 注入
    // 脚本到 webview 队列，show 之后必执行），比事件系统更可靠地更新菜单内容。
    if let Some(win) = app.get_webview_window("context-menu") {
        // ⚠️ 不能用 set_size + set_position：窗口在主屏预热、跨到 DPI 不同的屏时，
        // set_position 会触发 WM_DPICHANGED，tao 据此重设尺寸（不动位置），
        // 与刚排队的 set_size 竞态，导致多屏不同 DPI 下菜单尺寸/位置偏（Tauri #3610）。
        // 改用 SetWindowPos 一次原子设定位置+尺寸，绕开 tao 的 DPI 重设逻辑。
        //
        // 但即使走 SetWindowPos，跨 DPI 屏时 Windows 仍会给 hwnd 发 WM_DPICHANGED，
        // tao 的 wndproc 收到后会按建议 rect 再改一次尺寸——把我们刚设的物理尺寸推翻，
        // 症状是「切屏首次右键宽高错，第二次才对」。破法：show 之后再补一次
        // place_at_physical，让 WM_DPICHANGED 的抢跑跑完后再纠正一次。
        let hwnd_opt = win
            .hwnd()
            .ok()
            .map(|h| windows::Win32::Foundation::HWND(h.0 as _));
        if let Some(hwnd) = hwnd_opt {
            crate::infra::platform::window::place_at_physical(hwnd, fx, fy, fw, fh);
            // 撤销上次 hide_context_menu 设的 DWM Cloak，否则 show 后窗口仍不可见
            crate::infra::platform::window::apply_cloak(hwnd, false);
        } else {
            // hwnd 拿不到时的兜底（理论上不会到这）
            let _ = win.set_size(tauri::PhysicalSize::new(fw, fh));
            let _ = win.set_position(tauri::PhysicalPosition::new(fx, fy));
        }
        let _ = win.show();
        // 补一次：show 触发的 WM_DPICHANGED 若把尺寸改回去了，这里覆盖回来
        if let Some(hwnd) = hwnd_opt {
            crate::infra::platform::window::place_at_physical(hwnd, fx, fy, fw, fh);
        }
        let _ = win.eval(&render_menu_script(&items, &theme, glass_opacity));
        // Win32 直接设 TOPMOST，比 Tauri 的 set_always_on_top 更可靠
        if let Some(hwnd) = hwnd_opt {
            crate::infra::platform::window::force_topmost(hwnd);
        }
        tracing::trace!(fx, fy, fw, fh, items_len = items.len(), "右键菜单窗口复用");
        return Ok(());
    }

    // 首次创建：通过 URL 参数传递初始数据
    // ⚠️ builder 的 inner_size / position 是**逻辑像素**（tao 内部按 LogicalSize 处理），
    // 但 fw/fh/fx/fy 是物理像素——直接塞给 builder 会被 Tauri 按主屏 DPI 再放大一遍。
    // 这里传 CSS 尺寸（逻辑像素）让 builder 别炸，位置随便给个占位；build 完立刻
    // place_at_physical 强制矫正到目标物理坐标 + 尺寸，跟截图 overlay 同套路。
    let encoded_items = urlencoding::encode(&items).to_string();
    let url =
        format!("contextmenu-popup.html?items={encoded_items}&theme={theme}&glass={glass_opacity}");
    tracing::debug!(fx, fy, fw, fh, "创建右键菜单窗口");
    let (_win, _) = crate::infra::platform::window::get_or_create_context_menu_window(
        &app, url, width, height,
    )?;
    crate::infra::platform::window::queue_window_glass(&app, "context-menu", glass_enabled);

    if let Ok(hwnd) = _win.hwnd() {
        let hwnd = windows::Win32::Foundation::HWND(hwnd.0 as _);
        crate::infra::platform::window::place_at_physical(hwnd, fx, fy, fw, fh);
        let _ = _win.show();
        // 首次创建同样补一次：show 若触发 WM_DPICHANGED 会撞乱刚设的尺寸
        crate::infra::platform::window::place_at_physical(hwnd, fx, fy, fw, fh);
        crate::infra::platform::window::force_topmost(hwnd);
    } else {
        // hwnd 拿不到的兜底路径
        let _ = _win.set_size(tauri::PhysicalSize::new(fw, fh));
        let _ = _win.set_position(tauri::PhysicalPosition::new(fx, fy));
        let _ = _win.show();
    }

    // helper 可能复用了刚完成预热的窗口；URL 参数只覆盖“本调用是创建者”的情况。
    // 对已经 ready 的复用窗口再走一次 eval，尚未 ready 时则由 pending pull 兜底。
    let _ = _win.eval(&render_menu_script(&items, &theme, glass_opacity));

    tracing::trace!(
        fx,
        fy,
        fw,
        fh,
        items_len = items.len(),
        "右键菜单窗口已创建"
    );
    Ok(())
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
    menu_id: Option<String>,
) -> Result<(), String> {
    hide_context_menu_window(&app, menu_id.as_deref(), None, true).map(|_| ())
}

fn hide_context_menu_window(
    app: &tauri::AppHandle,
    menu_id: Option<&str>,
    expected_generation: Option<Option<u64>>,
    notify_dismissal: bool,
) -> Result<bool, String> {
    let closed_menu_id = {
        let mut active = ACTIVE_MENU.lock().map_err(|e| e.to_string())?;
        if !matches_menu(active.as_ref(), menu_id, expected_generation) {
            return Ok(false);
        }
        active.take().map(|(id, _)| id)
    };
    if let Some(win) = app.get_webview_window("context-menu") {
        // DWM Cloak 先行：瞬间消失无 fade 动画，避免截图时拍到右键窗口残影
        if let Ok(hwnd) = win.hwnd() {
            crate::infra::platform::window::apply_cloak(
                windows::Win32::Foundation::HWND(hwnd.0 as _),
                true,
            );
        }
        let _ = win.hide();
        tracing::trace!("hide_context_menu: 已隐藏右键菜单窗口");
    }
    // Action callbacks have their own completion event; a dismissal must not
    // invalidate currentItems before CONTEXT_MENU_ACTION arrives.
    if notify_dismissal && let Some(menu_id) = closed_menu_id {
        app.emit(
            EventNames::CONTEXT_MENU_CLOSED,
            serde_json::json!({"menuId": menu_id}),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(true)
}

fn matches_menu(
    active: Option<&(String, Option<u64>)>,
    menu_id: Option<&str>,
    generation: Option<Option<u64>>,
) -> bool {
    menu_id.is_none_or(|id| active.is_some_and(|(current, _)| current == id))
        && generation.is_none_or(|expected| active.is_some_and(|(_, current)| *current == expected))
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
    action_id: u32,
    menu_id: String,
    generation: Option<u64>,
) -> Result<(), String> {
    // 校验与消费同一锁内完成；None 不能绕过已有代次。
    if !hide_context_menu_window(&app, Some(&menu_id), Some(generation), false)? {
        tracing::debug!("丢弃已失效或旧代次的右键菜单回调");
        return Ok(());
    }
    // 2. 显式把主窗口置为前台并聚焦，保证 clipboard/execCommand 可用
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.show();
        let _ = main.set_focus();
    }
    // 3. 最后再通知前端执行动作
    app.emit(
        EventNames::CONTEXT_MENU_ACTION,
        serde_json::json!({"actionId":action_id,"menuId":menu_id,"generation":generation}),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{fitted_outer_height, matches_menu, render_menu_script};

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
        let active = ("menu".to_string(), Some(1));
        assert!(matches_menu(Some(&active), Some("menu"), Some(Some(1))));
        for generation in [None, Some(0), Some(2)] {
            assert!(!matches_menu(Some(&active), Some("menu"), Some(generation)));
        }
        assert!(!matches_menu(Some(&active), Some("other"), Some(Some(1))));
        assert!(!matches_menu(None, Some("menu"), Some(Some(1))));
        let legacy = ("menu".to_string(), None);
        assert!(matches_menu(Some(&legacy), Some("menu"), Some(None)));
        assert!(
            matches_menu(Some(&active), Some("menu"), None),
            "取消只按会话匹配"
        );
    }
}
