//! 系统托盘菜单构建 + 文案 i18n。
//!
//! 托盘菜单文字构建在 Rust 侧（`main.rs` setup），不走前端 i18n 字典——前端字典是 JS
//! 对象 Rust 无法 import，且托盘条目少，本地 match 比维护一份共享字典更直接。
//!
//! **运行时热切换**：`set_config` 的 `"language"` 分支调用 [`rebuild_menu`] 重建菜单。
//! `on_menu_event` 挂在 `TrayIcon` 上而非 `Menu` 上，`set_menu` 替换菜单不影响 id 路由。
//!
//! 托盘默认 id 为 `"main"`（`TrayIconBuilder::new()` 未显式 `.id()`），`rebuild_menu`
//! 通过 `app.tray_by_id("main")` 取回。
//!
//! **工作台单入口（0.31.10）**：这个窗口在托盘只留「打开工作台」一项，沿用 `quick_panel`
//! 条目 id。便签栏不再单列——打开后停在上次使用的右栏页签，可在工作台内切到「便签」；
//! 这条路不看 Chord 开关，关掉 Chord 仍能回到工作台和收起的便签。`sticky_manager`
//! 能力保留给主窗、桌面便签与 AI，只是托盘不再有它的条目。

use tauri::Manager;
use tauri::menu::{Menu, MenuItem};

/// 托盘菜单项 key（与菜单 item id 一一对应）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TrayText {
    ShowMain,
    QuickPanel,
    ChatWindow,
    Settings,
    CheckUpdate,
    Quit,
}

/// 托盘菜单项文案（按语言解析）。
///
/// `lang` 走 BCP47 前缀（`"zh"` / `"en"`），与 `AppConfig.language` 一致。
/// 未识别语言降级为英文。
pub fn text(lang: &str, key: TrayText) -> &'static str {
    match (lang.starts_with("zh"), key) {
        (true, TrayText::ShowMain) => "显示主窗口",
        (true, TrayText::QuickPanel) => "打开工作台",
        (true, TrayText::ChatWindow) => "AI 对话窗口",
        (true, TrayText::Settings) => "设置",
        (true, TrayText::CheckUpdate) => "检查更新",
        (true, TrayText::Quit) => "退出 Blink",
        (false, TrayText::ShowMain) => "Show Main Window",
        (false, TrayText::QuickPanel) => "Open Workbench",
        (false, TrayText::ChatWindow) => "AI Chat Window",
        (false, TrayText::Settings) => "Settings",
        (false, TrayText::CheckUpdate) => "Check for Updates",
        (false, TrayText::Quit) => "Quit Blink",
    }
}

/// 托盘菜单的条目，按组列出，组与组之间是一条分隔线：打开窗口 → 应用自身 → 退出。
///
/// 条目 id 是稳定的：重建菜单（切语言、更新提示变化）后 id 不变，`on_menu_event`
/// 的路由依然有效。0.26.23 起没有独立的「关于」项——「检查更新」与设置内 tab 都直达
/// 同一关于页。
const GROUPS: &[&[(&str, TrayText)]] = &[
    &[
        ("show_main", TrayText::ShowMain),
        ("quick_panel", TrayText::QuickPanel),
        ("chat_window", TrayText::ChatWindow),
    ],
    &[
        ("settings", TrayText::Settings),
        ("check_update", TrayText::CheckUpdate),
    ],
    &[("quit", TrayText::Quit)],
];

/// `update_hint`（0.26.20）：检测到新版本时「检查更新」项文案携带版本号
/// （如「检查更新（0.26.21 可用）」）；None = 基础文案。托盘不受 dismiss 影响
/// ——主动点开菜单才可见，始终显示最新已知版本。
fn label(lang: &str, id: &str, key: TrayText, update_hint: Option<&str>) -> String {
    match (id, update_hint) {
        ("check_update", Some(version)) if lang.starts_with("zh") => {
            format!("检查更新（{version} 可用）")
        }
        ("check_update", Some(version)) => format!("Check for Updates ({version} available)"),
        _ => text(lang, key).to_string(),
    }
}

/// 构建托盘菜单（不挂事件——事件由 `TrayIconBuilder::on_menu_event` 统一挂）。
///
/// 菜单按 [`GROUPS`] 排列，见那里的说明。
pub fn build_menu(
    app: &impl Manager<tauri::Wry>,
    lang: &str,
    update_hint: Option<&str>,
) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::new(app)?;
    for (index, group) in GROUPS.iter().enumerate() {
        if index > 0 {
            menu.append(&tauri::menu::PredefinedMenuItem::separator(app)?)?;
        }
        for (id, key) in *group {
            let item = MenuItem::with_id(app, id, label(lang, id, *key, update_hint), true, None::<&str>)?;
            menu.append(&item)?;
        }
    }
    Ok(menu)
}

/// 重建托盘菜单（运行时语言切换 / 更新提示变化时调用）。
///
/// 托盘默认 id `"main"`（见模块级注释）。重建失败仅 warn，不阻断调用方主流程。
///
/// 接收 `AppHandle` 而非泛型 `impl Manager`——`tray_by_id` 是 `App`/`AppHandle` 的
/// inherent method，不在 `Manager` trait 上。`build_menu` 仍走泛型，setup（`&mut App`）
/// 与此处都能调用。
pub fn rebuild_menu(app: &tauri::AppHandle, lang: &str, update_hint: Option<&str>) {
    let Some(tray) = app.tray_by_id("main") else {
        tracing::warn!("rebuild_menu: tray_by_id(\"main\") 未找到，跳过托盘重建");
        return;
    };
    match build_menu(app, lang, update_hint) {
        Ok(menu) => {
            if let Err(e) = tray.set_menu(Some(menu)) {
                tracing::warn!(%e, "rebuild_menu: set_menu 失败");
            }
        }
        Err(e) => tracing::warn!(%e, "rebuild_menu: build_menu 失败"),
    }
}

// ── TrayAnimator: 托盘呼吸动画（0.17.2 §3.6 B） ──────────────────────

use std::sync::{Mutex, OnceLock};
use tauri::image::Image;

/// 呼吸动画任务句柄。None = 未在呼吸中。
static BREATHING_TASK: Mutex<Option<tauri::async_runtime::JoinHandle<()>>> = Mutex::new(None);

/// 呼吸动画帧（3 帧，懒加载）。首次 start_breathing 时从内置 icon.png 生成。
static BREATHING_FRAMES: OnceLock<Vec<Image<'static>>> = OnceLock::new();

/// 获取呼吸动画帧（首次调用时从内置 icon.png 生成 3 帧绿点叠加）。
fn get_breathing_frames() -> &'static [Image<'static>] {
    BREATHING_FRAMES
        .get_or_init(|| {
            // 从内置 icon.png 解码 RGBA 数据
            let png_bytes = include_bytes!("../../icons/icon.png");
            let decoder = png::Decoder::new(std::io::Cursor::new(png_bytes.as_slice()));
            let mut reader = decoder.read_info().expect("内置 icon.png 应可解码");
            let info = reader.info();
            let w = info.width;
            let h = info.height;
            let mut buf = vec![0u8; reader.output_buffer_size()];
            let frame = reader
                .next_frame(&mut buf)
                .expect("内置 icon.png 应可读取像素");
            let rgba = &buf[..frame.buffer_size()];

            // 绿点位于右下角，半径 = 最小边的 12%
            let radius = ((w.min(h) as f32) * 0.12).round() as usize;
            let cx = (w as usize).saturating_sub(radius + radius / 2);
            let cy = (h as usize).saturating_sub(radius + radius / 2);

            // 3 帧不同透明度，形成呼吸效果
            let opacities: [f32; 3] = [0.3, 0.65, 1.0];
            opacities
                .iter()
                .map(|&alpha| {
                    let mut frame = rgba.to_vec();
                    blend_green_dot(&mut frame, w as usize, h as usize, cx, cy, radius, alpha);
                    // new_owned 创建 Image<'static>（Cow::Owned，无需外部数据引用）
                    Image::new_owned(frame, w, h)
                })
                .collect()
        })
        .as_slice()
}

/// 在 RGBA 缓冲上叠加半透明绿点（alpha 混合 + 边缘平滑）。
fn blend_green_dot(
    rgba: &mut [u8],
    width: usize,
    height: usize,
    cx: usize,
    cy: usize,
    radius: usize,
    alpha: f32,
) {
    if radius == 0 || width == 0 || height == 0 {
        return;
    }
    let r2 = (radius * radius) as f32;
    let x_start = cx.saturating_sub(radius);
    let x_end = (cx + radius + 1).min(width);
    let y_start = cy.saturating_sub(radius);
    let y_end = (cy + radius + 1).min(height);

    for y in y_start..y_end {
        for x in x_start..x_end {
            let dx = x as f32 - cx as f32;
            let dy = y as f32 - cy as f32;
            let dist2 = dx * dx + dy * dy;
            if dist2 > r2 {
                continue;
            }
            // 边缘平滑：距圆心越远 alpha 越低
            let edge_factor = 1.0 - (dist2 / r2).min(1.0);
            let pixel_alpha = alpha * edge_factor;

            let idx = (y * width + x) * 4;
            if idx + 3 >= rgba.len() {
                continue;
            }
            // Alpha 混合：绿点 (0, 255, 0) 覆盖在原像素上
            let dst_r = rgba[idx] as f32;
            let dst_g = rgba[idx + 1] as f32;
            let dst_b = rgba[idx + 2] as f32;
            rgba[idx] = (0.0 * pixel_alpha + dst_r * (1.0 - pixel_alpha)).round() as u8;
            rgba[idx + 1] = (255.0 * pixel_alpha + dst_g * (1.0 - pixel_alpha)).round() as u8;
            rgba[idx + 2] = (0.0 * pixel_alpha + dst_b * (1.0 - pixel_alpha)).round() as u8;
            // alpha 通道保持不变（图标通常全不透明）
        }
    }
}

/// 启动托盘呼吸动画（语音输入中）。
///
/// 幂等：已在呼吸中则跳过。失败打 warn 不阻断。
///
/// **状态驱动方式**：直接在 `service.rs` hotkey 分支 + `voice.rs` chat 路径调用，
/// 不走 `VOICE_RECORDING_START/END` 事件（避免 hidden-webview event-drop 问题，
/// `main.rs:371-373` 已文档化此问题）。
pub fn start_breathing(app: &tauri::AppHandle) {
    let mut guard = BREATHING_TASK.lock().unwrap();
    if guard.is_some() {
        return; // 已在呼吸中
    }

    let frames = get_breathing_frames();
    let app_clone = app.clone();

    let task = tauri::async_runtime::spawn(async move {
        let mut idx = 0usize;
        loop {
            if let Some(tray) = app_clone.tray_by_id("main") {
                let _ = tray.set_icon(Some(frames[idx].clone()));
                let _ = tray.set_tooltip(Some("Blink - 语音输入中…"));
            }
            idx = (idx + 1) % frames.len();
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    });

    *guard = Some(task);
    tracing::debug!("TrayAnimator: 呼吸动画已启动");
}

/// 停止托盘呼吸动画，恢复默认图标 + tooltip。
///
/// 幂等：未在呼吸中则跳过动画取消（仍恢复默认状态）。
pub fn stop_breathing(app: &tauri::AppHandle) {
    let mut guard = BREATHING_TASK.lock().unwrap();
    if let Some(handle) = guard.take() {
        handle.abort();
        tracing::debug!("TrayAnimator: 呼吸动画已停止");
    }

    // 恢复默认图标 + tooltip
    if let Some(tray) = app.tray_by_id("main") {
        if let Some(icon) = app.default_window_icon() {
            let _ = tray.set_icon(Some(icon.clone()));
        }
        let _ = tray.set_tooltip(Some("Blink"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<(&'static str, TrayText)> {
        GROUPS.iter().flat_map(|group| group.iter().copied()).collect()
    }

    #[test]
    fn the_tray_leads_to_the_workbench_once_and_lists_no_separate_notes_entry() {
        let ids: Vec<_> = entries().iter().map(|(id, _)| *id).collect();
        assert_eq!(
            ids,
            ["show_main", "quick_panel", "chat_window", "settings", "check_update", "quit"],
            "打开窗口 → 应用自身 → 退出，工作台在打开窗口的一组里"
        );
        assert_eq!(GROUPS.len(), 3, "组间各一条分隔线");
    }

    #[test]
    fn the_workbench_keeps_its_entry_id_and_is_named_alike_in_both_languages() {
        assert_eq!(entries().iter().find(|(_, key)| *key == TrayText::QuickPanel).map(|(id, _)| *id),
            Some("quick_panel"), "条目 id 不随改名变，菜单事件照旧路由");
        assert_eq!(text("zh-CN", TrayText::QuickPanel), "打开工作台");
        assert_eq!(text("en-US", TrayText::QuickPanel), "Open Workbench");
    }

    #[test]
    fn every_entry_has_words_in_both_languages() {
        for (id, key) in entries() {
            assert!(!text("zh", key).is_empty(), "{id}");
            assert_eq!(text("fr", key), text("en", key), "{id}: 未识别语言降级为英文");
        }
    }

    #[test]
    fn an_update_hint_only_reaches_the_update_entry() {
        assert_eq!(label("zh", "check_update", TrayText::CheckUpdate, Some("0.31.11")), "检查更新（0.31.11 可用）");
        assert_eq!(label("en", "check_update", TrayText::CheckUpdate, Some("0.31.11")),
            "Check for Updates (0.31.11 available)");
        assert_eq!(label("zh", "check_update", TrayText::CheckUpdate, None), "检查更新");
        assert_eq!(label("zh", "quick_panel", TrayText::QuickPanel, Some("0.31.11")), "打开工作台");
    }
}
