use std::{cell::RefCell, collections::HashSet, sync::Arc};

use blink_domain::quick_panel::{DropItem, DropRow, DropStatus, Place, Rect};
use blink_infra::platform::drop_target::{DropData, DropEvent, Registration};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

use super::{
    Commit, LABEL, Stage, blocking, layout_error, on_ui, panel, require_panel, resolve_path,
};
use crate::domain::event_names::EventNames;

thread_local! {
    static REGISTRATION: RefCell<Option<Registration>> = const { RefCell::new(None) };
}

#[derive(Default)]
pub(super) struct PendingDrop {
    serial: u64,
    raw: Option<DropData>,
    plan: Option<Arc<DropPlan>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DropPlan {
    id: u64,
    anchor: Place,
    revision: u64,
    rows: Vec<DropRow>,
    omitted: u32,
    suggest_paste: bool,
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum PointerEvent {
    Over { epoch: u64, x: f64, y: f64 },
    Leave { epoch: u64 },
    Drop { epoch: u64, x: f64, y: f64, id: u64 },
}

pub(super) fn install(window: &WebviewWindow) {
    uninstall();
    let result: Result<(), String> = (|| {
        let hwnd = window.hwnd().map_err(|error| error.to_string())?;
        let app = window.app_handle().clone();
        let installed = Registration::install(
            windows::Win32::Foundation::HWND(hwnd.0 as _),
            move |event| on_drop_event(&app, event),
        )
        .map_err(|error| error.to_string())?;
        REGISTRATION.with(|cell| *cell.borrow_mut() = Some(installed));
        Ok(())
    })();
    if let Err(error) = result {
        tracing::warn!(%error, "quick panel drag and drop registration failed");
    }
}

pub(super) fn uninstall() {
    REGISTRATION.with(|cell| {
        cell.borrow_mut().take();
    });
}

fn on_drop_event(app: &AppHandle, event: DropEvent) -> bool {
    let panel = panel(app);
    let Some(window) = app.get_webview_window(LABEL) else {
        return false;
    };
    let position = |x: i32, y: i32| {
        let origin = window.inner_position().ok()?;
        let scale = window.scale_factor().ok()?;
        Some((
            (f64::from(x) - f64::from(origin.x)) / scale,
            (f64::from(y) - f64::from(origin.y)) / scale,
        ))
    };
    let mut session = panel.session.lock().unwrap();
    if session.stage != Stage::Shown || session.picking {
        return false;
    }
    let epoch = session.epoch;
    let payload = match event {
        DropEvent::Over { x, y } => {
            let Some((x, y)) = position(x, y) else {
                return false;
            };
            PointerEvent::Over { epoch, x, y }
        }
        DropEvent::Leave => PointerEvent::Leave { epoch },
        DropEvent::Drop { x, y, data } => {
            let Some((x, y)) = position(x, y) else {
                return false;
            };
            let current = &mut session.external;
            current.serial += 1;
            current.raw = Some(data);
            PointerEvent::Drop {
                epoch,
                x,
                y,
                id: current.serial,
            }
        }
    };
    drop(session);
    window
        .emit_to(LABEL, EventNames::QUICK_PANEL_DROP, payload)
        .is_ok()
}

#[tauri::command]
pub async fn quick_panel_receive_drop(
    window: WebviewWindow,
    epoch: u64,
    enabled: bool,
) -> Result<(), String> {
    require_panel(&window)?;
    on_ui(&window.app_handle().clone(), move |app| {
        if !panel(app).shown(epoch) {
            return Err("old_session".into());
        }
        window
            .set_always_on_top(enabled)
            .map_err(|error| error.to_string())?;
        tracing::debug!(enabled, epoch, "quick panel drop foreground changed");
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn quick_panel_plan_drop(
    window: WebviewWindow,
    epoch: u64,
    id: u64,
    revision: u64,
    viewport: Rect,
    anchor: Place,
) -> Result<Arc<DropPlan>, String> {
    let panel = require_panel(&window)?;
    let source = {
        let mut session = panel.session.lock().unwrap();
        if session.epoch != epoch || session.stage != Stage::Shown || session.external.serial != id
        {
            return Err("old_session".into());
        }
        session.external.raw.take().ok_or("old_session")?
    };
    blocking(move || {
        let (items, omitted, suggest_paste) = resolve(source);
        let rows = panel
            .store
            .plan_drop(revision, viewport, anchor, items)
            .map_err(layout_error)?;
        tracing::debug!(
            epoch,
            id,
            count = rows.len(),
            omitted,
            "quick panel drop preview planned"
        );
        let plan = Arc::new(DropPlan {
            id,
            anchor,
            revision,
            rows,
            omitted,
            suggest_paste,
        });
        let mut session = panel.session.lock().unwrap();
        if session.epoch != epoch || session.stage != Stage::Shown || session.external.serial != id
        {
            return Err("old_session".into());
        }
        session.external.plan = Some(plan.clone());
        Ok(plan)
    })
    .await
}

fn resolve(source: DropData) -> (Vec<DropItem>, u32, bool) {
    use blink_domain::quick_panel::{Target, display_title};

    match source {
        DropData::Paths { paths, omitted } => (
            paths
                .into_iter()
                .map(|path| DropItem {
                    source: path.to_string_lossy().into_owned(),
                    resolution: resolve_path(&path).ok(),
                })
                .collect(),
            omitted,
            false,
        ),
        DropData::Urls(urls) => {
            let items: Vec<_> = urls
                .into_iter()
                .map(|source| {
                    let link = source.trim();
                    let resolution = Target::from_url(link)
                        .ok()
                        .map(|target| (target, display_title(link)));
                    DropItem { source, resolution }
                })
                .collect();
            let suggest_paste =
                items.is_empty() || items.iter().any(|item| item.resolution.is_none());
            (items, 0, suggest_paste)
        }
        DropData::Unsupported => (Vec::new(), 0, true),
    }
}

#[tauri::command]
pub async fn quick_panel_commit_drop(
    window: WebviewWindow,
    epoch: u64,
    id: u64,
    selected: Vec<usize>,
    duplicates: bool,
) -> Result<Commit, String> {
    let panel = require_panel(&window)?;
    blocking(move || {
        let plan = {
            let session = panel.session.lock().unwrap();
            if session.epoch != epoch || session.stage != Stage::Shown {
                return Err("old_session".into());
            }
            session
                .external
                .plan
                .as_ref()
                .filter(|plan| plan.id == id)
                .cloned()
        }
        .ok_or("old_session")?;
        let indices: HashSet<_> = selected.iter().copied().collect();
        // Only previewed rows can be chosen; an index that names anything else
        // yields fewer placements than selections.
        let mut placements: Vec<_> = plan
            .rows
            .iter()
            .enumerate()
            .filter(|(index, _)| indices.contains(index))
            .filter_map(|(_, row)| row.placement.clone())
            .collect();
        if placements.len() != selected.len() {
            return Err("invalid_layout".into());
        }
        // Duplicates join only on an explicit "add anyway". They follow the
        // selected rows, so a Dock drop keeps the order that was previewed.
        if duplicates {
            placements.extend(
                plan.rows
                    .iter()
                    .filter(|row| row.status == DropStatus::Duplicate)
                    .filter_map(|row| row.placement.clone()),
            );
        }
        if placements.is_empty() {
            return Err("invalid_layout".into());
        }
        let commit = panel
            .store
            .commit_drop(plan.revision, plan.anchor, placements, duplicates)
            .map_err(layout_error)?;
        let mut session = panel.session.lock().unwrap();
        if session.epoch == epoch
            && session
                .external
                .plan
                .as_ref()
                .is_some_and(|plan| plan.id == id)
        {
            session.external.plan = None;
        }
        Ok(commit)
    })
    .await
}
