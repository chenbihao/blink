use super::{
    ShowIntent, blocking,
    image_shelf::{sidebar_changed, store_error},
    panel, request_with, require_panel,
    sidebar_store::{StagedImage, Tab},
};
use crate::{
    app::{commands, window_orchestrator::on_ui},
    domain::{
        event_names::EventNames,
        sticky::{StickyNote, StickyService, derive_sticky_title},
    },
    infra::platform::window::{
        eval_when_window_ready, get_sticky_window, hide_sticky_window, show_sticky_manager_window,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use tokio::sync::oneshot;

#[derive(Serialize)]
pub(crate) struct NoteCard {
    id: String,
    title: String,
    summary: String,
    color: &'static str,
    visible: bool,
    trashed: bool,
    missing: bool,
}

impl NoteCard {
    fn from_note(note: StickyNote) -> Self {
        let mut lines = note
            .content
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty());
        let title = lines
            .next()
            .map(|line| derive_sticky_title(line, "en"))
            .unwrap_or_default();
        let summary = lines
            .take(3)
            .map(|line| derive_sticky_title(line, "en"))
            .collect::<Vec<_>>()
            .join(" ");
        Self {
            id: note.id,
            title,
            summary,
            color: note.color.as_str(),
            visible: note.visible && !note.trashed,
            trashed: note.trashed,
            missing: false,
        }
    }

    fn missing(id: String) -> Self {
        Self {
            id,
            title: String::new(),
            summary: String::new(),
            color: "theme",
            visible: false,
            trashed: false,
            missing: true,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct SidebarView {
    revision: u64,
    tab: Tab,
    images: Vec<StagedImage>,
    visible_images: Vec<u64>,
    notes: Vec<NoteCard>,
    blocked: bool,
    has_backup: bool,
}

#[tauri::command]
pub async fn quick_panel_sidebar(window: WebviewWindow, epoch: u64) -> Result<SidebarView, String> {
    let state = require_panel(&window)?;
    let owner = state.clone();
    let (sidebar, blocked) = blocking(move || {
        if !owner.shown(epoch) {
            return Err("old_session".into());
        }
        Ok(owner.sidebar.snapshot())
    })
    .await?;
    let has_backup = blocked && sidebar.is_some();
    let sidebar = sidebar.unwrap_or_default();
    let app = window.app_handle();
    let svc = app.state::<Arc<StickyService>>();
    let mut notes = Vec::with_capacity(sidebar.notes.len());
    for id in sidebar.notes {
        notes.push(
            svc.get_note(&id)
                .await
                .map(NoteCard::from_note)
                .unwrap_or_else(|| NoteCard::missing(id)),
        );
    }
    Ok(SidebarView {
        revision: sidebar.revision,
        tab: sidebar.tab,
        images: sidebar.images,
        visible_images: state.image_shelf.visible_ids(app),
        notes,
        blocked,
        has_backup,
    })
}

#[tauri::command]
pub async fn quick_panel_note_candidates(
    window: WebviewWindow,
    epoch: u64,
) -> Result<Vec<NoteCard>, String> {
    let state = require_panel(&window)?;
    if !state.shown(epoch) {
        return Err("old_session".into());
    }
    let svc = window.state::<Arc<StickyService>>();
    Ok(svc
        .list_notes()
        .await
        .into_iter()
        .map(NoteCard::from_note)
        .collect())
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum SidebarEdit {
    Tab { tab: Tab },
    Recover,
    FixNote { id: String },
    UnfixNote { id: String, revision: u64 },
    ShowNote { id: String },
    HideNote { id: String },
    ManageTrash { id: String },
}

#[tauri::command]
pub async fn quick_panel_sidebar_edit(
    window: WebviewWindow,
    epoch: u64,
    edit: SidebarEdit,
) -> Result<(), String> {
    let state = require_panel(&window)?;
    if !state.shown(epoch) {
        return Err("old_session".into());
    }
    let app = window.app_handle();
    match edit {
        SidebarEdit::Tab { tab } => {
            blocking(move || state.sidebar.set_tab(tab).map_err(store_error)).await?;
        }
        SidebarEdit::Recover => {
            blocking(move || state.sidebar.recover().map_err(store_error)).await?;
        }
        SidebarEdit::FixNote { id } => {
            require_active_note(app, &id).await?;
            if !state.shown(epoch) {
                return Err("old_session".into());
            }
            fix_note(app, id).await?;
        }
        SidebarEdit::UnfixNote { id, revision } => {
            blocking(move || state.sidebar.unfix_note(&id, revision).map_err(store_error)).await?;
        }
        SidebarEdit::ManageTrash { id } => {
            let svc = app.state::<Arc<StickyService>>();
            if !svc.get_note(&id).await.is_some_and(|note| note.trashed) {
                return Err("sidebar_missing".into());
            }
            let id = serde_json::to_string(&id).map_err(|error| error.to_string())?;
            on_ui(app, move |app| {
                if !panel(app).shown(epoch) { return Err("old_session".into()); }
                show_sticky_manager_window(app)?;
                eval_when_window_ready(app, "sticky-manager", format!(
                    "if (window.__showStickyTrashNote) window.__showStickyTrashNote({id}); else window.__pendingStickyTrashNote = {id};"
                ))
            }).await?;
        }
        visibility @ (SidebarEdit::ShowNote { .. } | SidebarEdit::HideNote { .. }) => {
            let (show, id) = match visibility {
                SidebarEdit::ShowNote { id } => (true, id),
                SidebarEdit::HideNote { id } => (false, id),
                _ => unreachable!(),
            };
            let owner = state.clone();
            let pinned = id.clone();
            blocking(move || {
                let (snapshot, _) = owner.sidebar.snapshot();
                if snapshot.is_some_and(|sidebar| sidebar.notes.contains(&pinned)) {
                    Ok(())
                } else {
                    Err("sidebar_missing".into())
                }
            })
            .await?;
            require_active_note(app, &id).await?;
            if !state.shown(epoch) {
                return Err("old_session".into());
            }
            if show {
                commands::set_sticky_visible(app.clone(), id.clone(), true).await?;
                on_ui(app, move |app| {
                    get_sticky_window(app, &id)
                        .ok_or("window_missing")?
                        .set_focus()
                        .map_err(|error| error.to_string())
                })
                .await?;
            } else {
                request_note_hide(app, id).await?;
            }
        }
    }
    sidebar_changed(app);
    Ok(())
}

async fn require_active_note(app: &AppHandle, id: &str) -> Result<(), String> {
    app.state::<Arc<StickyService>>()
        .get_active_note(id)
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

async fn fix_note(app: &AppHandle, id: String) -> Result<(), String> {
    let state = panel(app);
    blocking(move || state.sidebar.fix_note(id).map(|_| ()).map_err(store_error)).await?;
    sidebar_changed(app);
    Ok(())
}

#[derive(Default)]
pub(super) struct NoteHides {
    serial: AtomicU64,
    pending: Mutex<HashMap<u64, HideRequest>>,
}

struct HideRequest {
    note: String,
    label: String,
    reply: oneshot::Sender<Result<(), String>>,
}

#[derive(Clone, Serialize)]
struct HideEvent {
    id: String,
    request: u64,
}

async fn request_note_hide(app: &AppHandle, id: String) -> Result<(), String> {
    let Some(window) =
        get_sticky_window(app, &id).filter(|window| window.is_visible().unwrap_or(false))
    else {
        return commands::set_sticky_visible(app.clone(), id, false)
            .await
            .map(|_| ());
    };
    let state = panel(app);
    let request = state.note_hides.serial.fetch_add(1, Ordering::Relaxed) + 1;
    let (reply, result) = oneshot::channel();
    {
        let mut pending = state.note_hides.pending.lock().unwrap();
        if pending.values().any(|item| item.note == id) {
            return Err("note_hide_pending".into());
        }
        pending.insert(
            request,
            HideRequest {
                note: id.clone(),
                label: window.label().into(),
                reply,
            },
        );
    }
    let outcome = async {
        app.emit_to(
            window.label(),
            EventNames::QUICK_PANEL_NOTE_HIDE,
            HideEvent { id, request },
        )
        .map_err(|error| error.to_string())?;
        tokio::time::timeout(Duration::from_secs(8), result)
            .await
            .map_err(|_| "note_hide_failed".to_string())?
            .map_err(|_| "note_hide_failed".to_string())?
    }
    .await;
    state.note_hides.pending.lock().unwrap().remove(&request);
    outcome
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum DesktopNoteAction {
    Status,
    Fix,
    Locate,
    Stash { revision: i64 },
    HideReply { request: u64, revision: Option<i64> },
}

#[derive(Default, Serialize)]
pub(crate) struct DesktopNoteResult {
    fixed: bool,
    revision: Option<i64>,
}

#[tauri::command]
pub async fn quick_panel_desktop_note(
    window: WebviewWindow,
    id: String,
    action: DesktopNoteAction,
) -> Result<DesktopNoteResult, String> {
    let app = window.app_handle();
    if !get_sticky_window(app, &id).is_some_and(|owner| owner.label() == window.label()) {
        return Err("wrong_window".into());
    }
    let state = panel(app);
    let mut result = DesktopNoteResult::default();
    match action {
        DesktopNoteAction::Status | DesktopNoteAction::Locate => {
            let owner = state.clone();
            let lookup = id.clone();
            result.fixed = blocking(move || {
                Ok(owner
                    .sidebar
                    .snapshot()
                    .0
                    .is_some_and(|state| state.notes.contains(&lookup)))
            })
            .await?;
            if result.fixed && matches!(action, DesktopNoteAction::Locate) {
                request_with(app, Some(ShowIntent::SidebarNote { id }));
            }
        }
        DesktopNoteAction::Fix => {
            require_active_note(app, &id).await?;
            fix_note(app, id.clone()).await?;
            result.fixed = true;
            request_with(app, Some(ShowIntent::SidebarNote { id }));
        }
        DesktopNoteAction::Stash { revision } => {
            require_active_note(app, &id).await?;
            fix_note(app, id.clone()).await?;
            result.fixed = true;
            result.revision = Some(hide_saved_note(app, &id, revision).await?);
        }
        DesktopNoteAction::HideReply { request, revision } => {
            let reply = {
                let mut pending = state.note_hides.pending.lock().unwrap();
                if !pending
                    .get(&request)
                    .is_some_and(|item| item.note == id && item.label == window.label())
                {
                    return Err("old_session".into());
                }
                pending.remove(&request).unwrap().reply
            };
            let outcome = if let Some(revision) = revision {
                hide_saved_note(app, &id, revision).await
            } else {
                Err("note_save_failed".into())
            };
            let _ = reply.send(outcome.clone().map(|_| ()));
            if revision.is_some() {
                result.revision = Some(outcome?);
            }
        }
    }
    Ok(result)
}

async fn hide_saved_note(app: &AppHandle, id: &str, revision: i64) -> Result<i64, String> {
    let svc = app.state::<Arc<StickyService>>();
    let note = svc
        .get_active_note(id)
        .await
        .map_err(|_| "note_save_failed".to_string())?;
    let updated = svc
        .set_visible_if_current(id, false, revision)
        .await
        .map_err(|error| {
            tracing::warn!(id, %error, "quick panel could not persist sticky visibility");
            "note_save_failed".to_string()
        })?;
    let note_id = id.to_owned();
    if let Err(error) = on_ui(app, move |app| hide_sticky_window(app, &note_id)).await {
        tracing::warn!(id, %error, "quick panel sticky hide failed");
        if let Err(error) = svc.set_visible_if_current(id, note.visible, updated).await {
            tracing::warn!(id, %error, "quick panel sticky visibility rollback failed");
        }
        return Err("note_hide_failed".into());
    }
    let _ = app.emit(
        EventNames::STICKY_VISIBILITY_CHANGED,
        serde_json::json!({ "stickyId": id, "visible": false }),
    );
    Ok(updated)
}
