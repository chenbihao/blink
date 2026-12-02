use blink_domain::quick_panel::{PinResult, Rect};
use tauri::{Manager, WebviewWindow};

use super::store::PinOutcome;
use super::{ShowIntent, Stage, blocking, panel, request_with, require_panel};

#[tauri::command]
pub async fn quick_panel_pin_result(
    window: WebviewWindow,
    result: PinResult,
) -> Result<PinOutcome, String> {
    if window.label() != "main" {
        return Err("wrong_window".into());
    }
    let candidate = result.candidate().ok_or("invalid_target")?;
    let panel = panel(window.app_handle());
    blocking(move || {
        let target = candidate.resolve().map_err(|error| error.to_string())?;
        let viewport = panel.positions.last_viewport();
        panel
            .store
            .pin_default(viewport, candidate.title, target)
            .map_err(super::layout_error)
    })
    .await
}

#[tauri::command]
pub async fn quick_panel_show_pin(
    window: WebviewWindow,
    id: Option<u32>,
    result: Option<PinResult>,
    duplicate: bool,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("wrong_window".into());
    }
    let intent = match (id, result) {
        (Some(id), None) => ShowIntent::Focus { id },
        (None, Some(result)) => {
            let candidate = result.candidate().ok_or("invalid_target")?;
            let (target, title) = blocking(move || {
                let target = candidate.resolve().map_err(|error| error.to_string())?;
                Ok((target, candidate.title))
            })
            .await?;
            ShowIntent::Place {
                target,
                title,
                duplicate,
            }
        }
        _ => return Err("invalid_target".into()),
    };
    if window.is_visible().unwrap_or(false) {
        request_with(window.app_handle(), Some(intent));
    }
    Ok(())
}

#[tauri::command]
pub fn quick_panel_viewport(window: WebviewWindow, epoch: u64, rect: Rect) -> Result<(), String> {
    let panel = require_panel(&window)?;
    let session = panel.session.lock().unwrap();
    if session.epoch == epoch && session.stage == Stage::Shown {
        panel.positions.note_viewport(rect);
    }
    Ok(())
}
