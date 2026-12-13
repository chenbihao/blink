//! 快捷面板的便签栏（0.30.2 固定与收起；0.31.9 改为全部便签的统一管理）。
//!
//! 便签栏按 SQLite 投影全部便签：在桌面上的和已收起的在同一份列表里，收起的按原几何
//! 放回桌面，在桌面的聚焦原窗口。显隐与正文保存的编排在 [`crate::app::sticky_host`]，
//! 桌面便签的收纳指令与收起请求的回复在这里落命令。

use super::{
    blocking,
    image_shelf::{sidebar_changed, store_error},
    require_panel,
    sidebar_store::{StagedImage, Tab},
};
use crate::app::sticky_host::{self, NoteHides, StickyHostError};
use crate::domain::sticky::{StickyNote, StickyService, derive_sticky_title};
use crate::infra::platform::window::get_sticky_window;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::{Manager, WebviewWindow};

/// 便签栏里的一条便签。正文留在库里，这里只给标题与摘要。
#[derive(Serialize)]
pub(crate) struct NoteCard {
    id: String,
    title: String,
    summary: String,
    color: &'static str,
    /// 在桌面上（true）还是已收起（false）。
    visible: bool,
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
            visible: note.visible,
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

/// 侧栏的一次读取：钉图与布局来自本机侧栏存储，便签来自 SQLite。
///
/// 侧栏文件读不了时钉图按备份或空列表给出；便签不依赖那个文件，照常列出。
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
    let notes = svc
        .list_notes()
        .await
        .into_iter()
        .map(NoteCard::from_note)
        .collect();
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

/// 便签栏的编辑。收起与放出都经便签宿主：收起先让桌面窗口保存，放出按原几何。
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum SidebarEdit {
    Tab { tab: Tab },
    Recover,
    ShowNote { id: String },
    HideNote { id: String },
}

#[tauri::command]
pub async fn quick_panel_sidebar_edit(
    window: WebviewWindow,
    epoch: u64,
    edit: SidebarEdit,
) -> Result<(), String> {
    let state = require_panel(&window)?;
    let app = window.app_handle();
    match edit {
        SidebarEdit::Tab { tab } => {
            if !state.shown(epoch) {
                return Err("old_session".into());
            }
            blocking(move || state.sidebar.set_tab(tab).map_err(store_error)).await?;
        }
        SidebarEdit::Recover => {
            if !state.shown(epoch) {
                return Err("old_session".into());
            }
            blocking(move || state.sidebar.recover().map_err(store_error)).await?;
        }
        SidebarEdit::ShowNote { id } => {
            // 收起与放出可能要等桌面窗口保存：结束后面板也许已经换了一次会话。
            sticky_host::show_note(&app, &id)
                .await
                .map_err(|error| error.to_string())?;
            if !state.shown(epoch) {
                return Err("old_session".into());
            }
        }
        SidebarEdit::HideNote { id } => {
            sticky_host::hide_note(&app, &id)
                .await
                .map_err(|error| error.to_string())?;
            if !state.shown(epoch) {
                return Err("old_session".into());
            }
        }
    }
    sidebar_changed(&app);
    Ok(())
}

/// 桌面便签窗口替它显示的那条便签提出的请求。
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum DesktopNoteAction {
    /// 收纳指令此刻是否可用。每次打开菜单都现查，开关变了菜单跟着变。
    Status,
    /// 收纳进快捷面板：窗口已保存最后一版正文，带着新的 revision 请求收起。
    Stash { revision: i64 },
    /// 对面板收起请求的回复。`revision` 为 `None` 表示窗口没能保存，宿主不要提交。
    HideReply { request: u64, revision: Option<i64> },
}

#[derive(Default, Serialize)]
pub(crate) struct DesktopNoteResult {
    stashable: bool,
    revision: Option<i64>,
}

/// 桌面便签的收纳指令与收起请求的回复。
///
/// 调用窗口必须是显示这条便签的那个：预热窗口换给别的便签之后，旧菜单迟到的请求
/// 会被拒（`wrong_window`）。收纳在执行时再核一次 Chord 开关——菜单打开后开关可能
/// 已经关了，迟到的点击按最新的状态执行或提示不可用（`note_stash_unavailable`）。
#[tauri::command]
pub async fn quick_panel_desktop_note(
    window: WebviewWindow,
    id: String,
    action: DesktopNoteAction,
) -> Result<DesktopNoteResult, String> {
    let app = window.app_handle();
    if !get_sticky_window(&app, &id).is_some_and(|owner| owner.label() == window.label()) {
        return Err("wrong_window".into());
    }
    let mut result = DesktopNoteResult::default();
    match action {
        DesktopNoteAction::Status => {
            result.stashable = sticky_host::stash_enabled(&app).await;
        }
        DesktopNoteAction::Stash { revision } => {
            if !sticky_host::stash_enabled(&app).await {
                return Err(StickyHostError::StashUnavailable.to_string());
            }
            result.revision = Some(
                sticky_host::commit_collapse(&app, &id, Some(revision))
                    .await
                    .map_err(|error| error.to_string())?,
            );
        }
        DesktopNoteAction::HideReply { request, revision } => {
            let reply = app
                .state::<NoteHides>()
                .resolve(request, &id, window.label())
                .map_err(|error| error.to_string())?;
            let outcome = match revision {
                Some(revision) => sticky_host::commit_collapse(&app, &id, Some(revision)).await,
                None => Err(StickyHostError::SaveFailed),
            };
            let _ = reply.send(outcome.clone());
            result.revision = Some(outcome.map_err(|error| error.to_string())?);
        }
    }
    Ok(result)
}
