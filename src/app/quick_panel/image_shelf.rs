use super::{
    LABEL, blocking, panel, require_panel, sidebar_store::{ImagePlacement, SidebarError},
};
use crate::{
    app::window_orchestrator::on_ui,
    domain::event_names::EventNames,
    infra::platform::window::{self, PinImage},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io::Cursor,
    sync::{Arc, Mutex},
};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow, ipc::Response};

const THUMBNAIL_EDGE: u32 = 768;

#[derive(Clone)]
struct LivePin {
    label: String,
    session: u64,
    version: u64,
}

#[derive(Default)]
pub(super) struct ImageShelf {
    gate: tokio::sync::Mutex<()>,
    live: Mutex<HashMap<u64, LivePin>>,
}

impl ImageShelf {
    pub(super) fn visible_ids(&self, app: &AppHandle) -> Vec<u64> {
        let mut live = self.live.lock().unwrap();
        live.retain(|_, pin| is_live(pin));
        live.iter()
            .filter_map(|(&id, pin)| {
                app.get_webview_window(&pin.label)
                    .filter(|window| window.is_visible().unwrap_or(false))
                    .map(|_| id)
            })
            .collect()
    }
}

fn is_live(pin: &LivePin) -> bool {
    window::get_pin_snapshot(&pin.label).is_some_and(|current| current.session == pin.session)
}

pub(super) fn sidebar_changed(app: &AppHandle) {
    let _ = app.emit_to(LABEL, EventNames::QUICK_PANEL_SIDEBAR_CHANGED, ());
}

pub(super) fn store_error(error: SidebarError) -> String {
    match &error {
        SidebarError::Io(error) => {
            tracing::warn!(kind = ?error.kind(), "quick panel sidebar file operation failed")
        }
        SidebarError::Store(error) => tracing::warn!(%error, "quick panel sidebar write failed"),
        _ => {}
    }
    error.to_string()
}

fn snapshot_png(image: PinImage) -> Result<Arc<Vec<u8>>, String> {
    match image {
        PinImage::Png(png) => Ok(png),
        PinImage::Bgra(bytes, w, h) => crate::infra::platform::screenshot::encode_png(&bytes, w, h)
            .map(Arc::new)
            .map_err(|_| "image_encode_failed".to_string()),
    }
}

fn make_thumbnail(png: &[u8]) -> Result<((u32, u32), Vec<u8>), String> {
    let mut reader = image::ImageReader::with_format(Cursor::new(png), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    // Allow long screenshots while retaining the decoder's allocation bound.
    limits.max_image_width = Some(65_536);
    limits.max_image_height = Some(262_144);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|_| "image_decode_failed".to_string())?;
    let dimensions = (image.width(), image.height());
    let thumbnail = image.thumbnail(THUMBNAIL_EDGE, THUMBNAIL_EDGE);
    let mut bytes = Cursor::new(Vec::new());
    thumbnail
        .write_to(&mut bytes, image::ImageFormat::Png)
        .map_err(|_| "image_encode_failed".to_string())?;
    Ok((dimensions, bytes.into_inner()))
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StageOutcome {
    Staged,
    StillOnDesktop,
    WindowChanged,
}

impl StageOutcome {
    /// 副本落盘之后原钉图的去向。此时图片已在面板钉图区，原窗只在自己仍是
    /// 被暂存的那张图时让开。
    fn after_hiding(close: Result<bool, &str>, was_visible: bool) -> Self {
        // 收起成功，或原本就不在桌面上。
        if matches!(close, Ok(true)) || !was_visible {
            return Self::Staged;
        }
        match close {
            // 窗口还在，但显示的已不是被暂存的那张图。
            Ok(_) => Self::WindowChanged,
            Err(_) => Self::StillOnDesktop,
        }
    }
}

#[tauri::command]
pub async fn quick_panel_stage_image(
    window: WebviewWindow,
    version: u64,
    x: i32,
    y: i32,
    width_dip: f64,
) -> Result<StageOutcome, String> {
    if !window.label().starts_with("pin-")
        || !width_dip.is_finite()
        || !(0.0..=524_288.0).contains(&width_dip)
        || width_dip == 0.0
    {
        return Err("invalid_image_source".into());
    }
    let app = window.app_handle().clone();
    let state = panel(&app);
    let _gate = state.image_shelf.gate.lock().await;
    let label = window.label().to_owned();
    let pin = window::get_pin_snapshot(&label)
        .filter(|pin| pin.version == version)
        .ok_or("image_changed")?;
    if !window.is_visible().unwrap_or(false) {
        return Err("image_changed".into());
    }
    let source_session = pin.session;
    let expected = {
        let mut live = state.image_shelf.live.lock().unwrap();
        live.retain(|_, pin| is_live(pin));
        live.iter()
            .find(|(_, pin)| pin.session == source_session)
            .map(|(&id, pin)| (id, pin.version))
    };
    let save_state = state.clone();
    let saved = blocking(move || {
        let png = snapshot_png(pin.image)?;
        let (dimensions, thumbnail) = make_thumbnail(&png)?;
        save_state
            .sidebar
            .save_image(
                expected,
                ImagePlacement { x, y, width_dip },
                dimensions,
                &png,
                &thumbnail,
            )
            .map_err(store_error)
    })
    .await?;
    state.image_shelf.live.lock().unwrap().insert(
        saved.id,
        LivePin {
            label: label.clone(),
            session: source_session,
            version: saved.version,
        },
    );
    let id = saved.id;
    let result = on_ui(&app, move |app| {
        // 副本此时已落盘，原窗让开。原窗消失、图片出现在面板钉图区，就是全部
        // 确认：不弹出任何窗口，也不唤起面板。
        let source = app.get_webview_window(&label);
        let visible_before_close = source
            .as_ref()
            .is_some_and(|window| window.is_visible().unwrap_or(false));
        let close = window::close_pin_if_current(app, &label, source_session, version);
        let outcome = StageOutcome::after_hiding(
            close.as_ref().map_err(|error| error.as_str()).copied(),
            visible_before_close,
        );
        if visible_before_close && let Err(error) = &close {
            tracing::warn!(id, %error, "quick panel image saved but pin hide failed");
        }
        Ok(outcome)
    })
    .await;
    sidebar_changed(&app);
    tracing::debug!(id, version, "quick panel image staged");
    result
}

// ── 0.31.0：内容动作集的宿主入口（按内容，不依赖贴图窗口）─────────────────

/// 内容动作解析器读取右栏图片时的失败分类。
pub(crate) enum PanelImageError {
    /// 条目不存在（已移除，或同步后被替换）。
    Missing,
    /// 版本已变：动作不作用于新内容。
    Changed,
    Storage(String),
}

fn panel_image_error(error: SidebarError) -> PanelImageError {
    match error {
        SidebarError::Missing => PanelImageError::Missing,
        SidebarError::Conflict => PanelImageError::Changed,
        other => PanelImageError::Storage(store_error(other)),
    }
}

/// 读取右栏图片的原始 PNG——按版本复核，供内容动作解析器签发引用。
pub(crate) async fn panel_image_png(
    app: &AppHandle,
    id: u64,
    version: u64,
) -> Result<Vec<u8>, PanelImageError> {
    let state = panel(app);
    tauri::async_runtime::spawn_blocking(move || {
        state
            .sidebar
            .image_bytes(id, version, false)
            .map_err(panel_image_error)
    })
    .await
    .map_err(|error| PanelImageError::Storage(error.to_string()))?
    .map(|(_, png)| png)
}

/// 按内容暂存——内容动作 `stage_quick_panel_image` 的宿主实现。
///
/// 与贴图暂存命令不同：没有原贴图可收起，也不知道图片原来在哪；结果由调用方
/// 按内容动作的结果策略提示。落点取光标所在显示器的工作区中心，按原始尺寸还原。
pub(crate) async fn stage_image_by_content(app: &AppHandle, png: Vec<u8>) -> Result<u64, String> {
    let state = panel(app);
    let _gate = state.image_shelf.gate.lock().await;
    let save_state = state.clone();
    let saved = blocking(move || {
        let (dimensions, thumbnail) = make_thumbnail(&png)?;
        save_state
            .sidebar
            .save_image(
                None,
                content_placement(dimensions),
                dimensions,
                &png,
                &thumbnail,
            )
            .map_err(store_error)
    })
    .await?;
    let id = saved.id;
    sidebar_changed(app);
    tracing::debug!(id, version = saved.version, "quick panel image staged by content");
    Ok(id)
}

/// 内容暂存的落点：光标所在显示器工作区中心，原始尺寸（zoom = 1）。
fn content_placement(dimensions: (u32, u32)) -> ImagePlacement {
    let fallback = ImagePlacement {
        x: 0,
        y: 0,
        width_dip: f64::from(dimensions.0),
    };
    match window::resolve_target_monitor(window::TargetMonitorPolicy::CursorFirst, None) {
        Ok(monitor) => {
            let (x, y) = monitor
                .work_area
                .center_origin(dimensions.0 as i32, dimensions.1 as i32);
            ImagePlacement {
                x,
                y,
                width_dip: f64::from(dimensions.0) / monitor.scale_factor(),
            }
        }
        Err(error) => {
            tracing::debug!(%error, "content staging: 显示器解析失败，落点回退 (0, 0)");
            fallback
        }
    }
}

#[tauri::command]
pub async fn quick_panel_image(
    window: WebviewWindow,
    epoch: u64,
    id: u64,
    version: u64,
    thumbnail: bool,
) -> Result<Response, String> {
    let state = require_panel(&window)?;
    blocking(move || {
        if !state.shown(epoch) {
            return Err("old_session".into());
        }
        let (_, bytes) = state
            .sidebar
            .image_bytes(id, version, thumbnail)
            .map_err(store_error)?;
        Ok(Response::new(bytes))
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ImageAction {
    Restore,
    Copy,
    Remove,
}

#[tauri::command]
pub async fn quick_panel_image_action(
    window: WebviewWindow,
    epoch: u64,
    id: u64,
    version: u64,
    action: ImageAction,
) -> Result<(), String> {
    let state = require_panel(&window)?;
    let app = window.app_handle().clone();
    let _gate = state.image_shelf.gate.lock().await;
    if !state.shown(epoch) {
        return Err("old_session".into());
    }
    match action {
        ImageAction::Restore => restore(&app, id, version, Some(epoch)).await?,
        ImageAction::Copy => {
            let owner = state.clone();
            let (_, bytes) = blocking(move || {
                owner
                    .sidebar
                    .image_bytes(id, version, false)
                    .map_err(store_error)
            })
            .await?;
            let pools = app.state::<crate::infra::data::DbPools>();
            crate::domain::clipboard::write_png_repost_or_new(
                &pools.cache,
                bytes,
                crate::domain::clipboard::ClipboardWriteSource::PinSave,
            )
            .await
            .map_err(|_| "image_copy_failed".to_string())?;
        }
        ImageAction::Remove => {
            let owner = state.clone();
            blocking(move || owner.sidebar.remove_image(id, version).map_err(store_error)).await?;
            state.image_shelf.live.lock().unwrap().remove(&id);
            sidebar_changed(&app);
        }
    }
    Ok(())
}

async fn restore(app: &AppHandle, id: u64, version: u64, epoch: Option<u64>) -> Result<(), String> {
    let state = panel(app);
    let owner = state.clone();
    let existing = on_ui(app, move |app| {
        focus_live(app, &owner.image_shelf, id, version, epoch)
    })
    .await?;
    if existing {
        return Ok(());
    }
    let owner = state.clone();
    let (saved, bytes) = blocking(move || {
        owner
            .sidebar
            .image_bytes(id, version, false)
            .map_err(store_error)
    })
    .await?;
    on_ui(app, move |app| {
        if epoch.is_some_and(|epoch| !state.shown(epoch)) {
            return Err("old_session".into());
        }
        let placement = saved.placement;
        let label = window::restore_pin_window(
            app,
            PinImage::Png(Arc::new(bytes)),
            placement.x,
            placement.y,
            placement.width_dip,
        )?;
        let pin = window::get_pin_snapshot(&label).ok_or("image_restore_failed")?;
        state.image_shelf.live.lock().unwrap().insert(
            id,
            LivePin {
                label,
                session: pin.session,
                version,
            },
        );
        Ok(())
    })
    .await?;
    sidebar_changed(app);
    Ok(())
}

fn focus_live(
    app: &AppHandle,
    shelf: &ImageShelf,
    id: u64,
    version: u64,
    epoch: Option<u64>,
) -> Result<bool, String> {
    if epoch.is_some_and(|epoch| !panel(app).shown(epoch)) {
        return Err("old_session".into());
    }
    let live = shelf.live.lock().unwrap();
    let Some(pin) = live.get(&id).filter(|pin| is_live(pin)) else {
        return Ok(false);
    };
    if pin.version != version {
        return Err("sidebar_conflict".into());
    }
    let Some(window) = app.get_webview_window(&pin.label) else {
        return Ok(false);
    };
    // A newly built pin may still be waiting for its page. Its initial show also focuses it.
    if window.is_visible().unwrap_or(false) {
        window.set_focus().map_err(|error| error.to_string())?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 副本落盘后原钉图的去向：三种结果都保证图片找得回——在桌面，或在面板钉图区。
    #[test]
    fn a_pin_that_stepped_aside_is_staged() {
        assert_eq!(StageOutcome::after_hiding(Ok(true), true), StageOutcome::Staged);
    }

    #[test]
    fn a_pin_already_out_of_sight_is_staged_whatever_closing_it_says() {
        assert_eq!(StageOutcome::after_hiding(Ok(false), false), StageOutcome::Staged);
        assert_eq!(
            StageOutcome::after_hiding(Err("hide failed"), false),
            StageOutcome::Staged
        );
    }

    #[test]
    fn a_pin_that_will_not_close_stays_on_the_desktop() {
        assert_eq!(
            StageOutcome::after_hiding(Err("hide failed"), true),
            StageOutcome::StillOnDesktop
        );
    }

    #[test]
    fn a_pin_that_moved_on_to_another_image_is_said_to_have_changed() {
        assert_eq!(StageOutcome::after_hiding(Ok(false), true), StageOutcome::WindowChanged);
    }
}
