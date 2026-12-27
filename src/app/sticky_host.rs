//! 便签宿主（0.31.9）——桌面便签窗口、快捷面板便签栏与便签能力共用的显隐编排。
//!
//! 所有「收起」都先保存桌面上的最后一版正文，再经 revision 校验提交：
//! - **桌面便签关闭**（`×` / `Esc` / 窗口关闭）走 [`close_sticky`]：窗口把最后一版
//!   正文交来，保存与收起一次提交完成；本次新建的空白草稿直接丢弃。
//! - **面板收起、桌面「收纳进快捷面板」、`set_sticky_visibility` 能力**走
//!   [`hide_note`]：桌面窗口还在时请它先保存并回报新的 revision，不在时直接提交。
//! - **放出**走 [`show_note`]：收起的便签按库里的几何放回桌面；已在桌面的只聚焦
//!   原窗口，不重设几何也不重载内容。
//!
//! 窗口显隐失败时回滚持久化状态并返回可重试的错误，桌面上的内容不动。

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::oneshot;

use crate::app::window_orchestrator::on_ui;
use crate::domain::event_names::EventNames;
use crate::domain::sticky::{
    StickyChangeSource, StickyCloseOutcome, StickyError, StickyNote, StickyService,
    StickyWorkflowError, derive_sticky_title,
};
use crate::infra::platform::window::{
    WindowVisibility, get_sticky_window, hide_sticky_window, release_sticky_window, show_sticky_window,
};

/// 便签宿主的错误。[`std::fmt::Display`] 的结果就是前端据以分类的稳定错误码。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum StickyHostError {
    Sticky(#[from] StickyError),
    /// 最后一版正文没能保存：桌面上的编辑内容保留，可重试。
    SaveFailed,
    /// 窗口没能收起，持久化状态已回滚：桌面内容不动，可重试。
    HideFailed,
    /// 正文已落盘，前端重试关闭时须使用这个 revision。
    CloseHideFailed { updated_at: i64 },
    /// 窗口没能放到桌面：持久化状态已回滚，可重试。
    ShowFailed,
    /// Chord 总开关或快捷面板条目已关闭，收纳指令不可用。
    StashUnavailable,
    /// 回复对应的请求已经结束，或不是发给这个窗口的。
    Expired,
    Unavailable,
}

impl StickyHostError {
    /// 前端据以分类的稳定错误码。便签错误只有三种：不存在、版本冲突、存储失败。
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Sticky(StickyError::NotFound { .. }) => "not_found",
            Self::Sticky(StickyError::Conflict { .. }) => "conflict",
            Self::Sticky(StickyError::Db { .. }) | Self::SaveFailed => "note_save_failed",
            Self::HideFailed | Self::CloseHideFailed { .. } => "note_hide_failed",
            Self::ShowFailed => "note_show_failed",
            Self::StashUnavailable => "note_stash_unavailable",
            Self::Expired => "old_session",
            Self::Unavailable => "sticky_service_unavailable",
        }
    }
}

impl std::fmt::Display for StickyHostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

fn service(app: &AppHandle) -> Result<Arc<StickyService>, StickyHostError> {
    app.try_state::<Arc<StickyService>>()
        .map(|service| service.inner().clone())
        .ok_or(StickyHostError::Unavailable)
}

/// 便签能力报错用的投影：领域错误原样透出，窗口与开关方面的失败归为副作用失败，
/// 错误码留在说明里。
pub(crate) fn into_workflow_error(error: StickyHostError) -> StickyWorkflowError {
    match error {
        StickyHostError::Sticky(error) => StickyWorkflowError::Sticky(error),
        other => StickyWorkflowError::SideEffect {
            detail: other.to_string(),
        },
    }
}

/// 这条便签是否正被独立编辑器持有编辑租约。
fn editor_holds_lease(app: &AppHandle, id: &str) -> bool {
    app.try_state::<Arc<crate::app::editor::EditorSessionService>>()
        .is_some_and(|service| service.is_editing_sticky(id))
}

/// 写便签的可见性，返回便签此时的 revision。
///
/// 可见性不是正文：两种写法都不推进 revision，编辑器持有租约时它手里的版本照样
/// 有效，下一次保存不会被误报冲突。
async fn set_visibility(
    app: &AppHandle,
    id: &str,
    visible: bool,
    revision: Option<i64>,
) -> Result<i64, StickyHostError> {
    let service = service(app)?;
    Ok(match revision {
        Some(revision) => service.set_visible_if_current(id, visible, revision).await?,
        None => service.set_visible(id, visible).await?,
    })
}

/// 关闭桌面便签：保存最后一版正文并收起，空白草稿丢弃。
///
/// `final_content` 是窗口里的最后一版正文，`expected_updated_at` 是它手里的
/// revision；过期时返回冲突，窗口内容与数据库都不变。
///
/// 编辑器持有编辑租约时便签窗口只读：不保存正文，只收起，空白草稿也保留——
/// 编辑器可能正在写它，保存仍写同一条便签。
pub(crate) async fn close_sticky(
    app: &AppHandle,
    caller: &str,
    id: &str,
    final_content: String,
    expected_updated_at: i64,
) -> Result<StickyCloseOutcome, StickyHostError> {
    let state = app.state::<NoteHides>();
    let _transition = state.transition.lock().await;
    if !get_sticky_window(app, id).is_some_and(|window| window.label() == caller) {
        return Err(StickyHostError::Expired);
    }
    let service = service(app)?;
    if editor_holds_lease(app, id) {
        let updated_at = commit_collapse_locked(app, id, None).await?;
        return Ok(StickyCloseOutcome::Collapsed { updated_at });
    }
    let was_visible = service.get_existing_note(id).await?.visible;
    let outcome = service.close_note(id, &final_content, expected_updated_at).await?;

    match outcome {
        StickyCloseOutcome::Collapsed { updated_at } => {
            if updated_at != expected_updated_at {
                let _ = app.emit(
                    EventNames::STICKY_CONTENT_CHANGED,
                    serde_json::json!({
                        "stickyId": id,
                        "source": StickyChangeSource::UserWindow.as_str(),
                        "updatedAt": updated_at,
                    }),
                );
            }
            // 保存与收起已在一次提交里完成；窗口收起失败时把可见性放回桌面。
            let note_id = id.to_owned();
            if let Err(error) = hide_on_ui(app, note_id).await {
                tracing::warn!(sticky_id = %id, %error, "便签已关闭但窗口未能收起，回滚可见性");
                rollback_visibility(app, id, was_visible).await;
                return Err(StickyHostError::CloseHideFailed { updated_at });
            }
            emit_visibility(app, id, false);
            Ok(StickyCloseOutcome::Collapsed { updated_at })
        }
        StickyCloseOutcome::Discarded => {
            publish_removed(app, id);
            Ok(StickyCloseOutcome::Discarded)
        }
    }
}

/// 便签已从库里移除（用户永久移除，或空白草稿被丢弃）：广播删除事件——面板据此
/// 刷新，编辑器据此结束会话（未保存的正文保留为恢复草稿）——再等这次调用的调用方
/// 拿到结果之后释放窗口。
fn publish_removed(app: &AppHandle, id: &str) {
    let _ = app.emit(EventNames::STICKY_DELETED, serde_json::json!({ "stickyId": id }));
    let app = app.clone();
    let note_id = id.to_string();
    let sticky_id = id.to_string();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let released = on_ui(&app, move |app| release_sticky_window(app, &note_id)).await;
        if let Err(error) = released {
            // 便签已经不在了，窗口留着也只是个空壳：下次放出不会再用到它。
            tracing::warn!(sticky_id = %sticky_id, %error, "便签已移除，但窗口未能释放");
        }
    });
}

/// 收起便签。
///
/// 桌面窗口可见时请它先保存最后一版正文并回报新的 revision（见 [`NoteHides`]），
/// 再按那个 revision 提交；窗口不在桌面上时没有未保存的正文，直接提交。
/// 返回收起后的 revision。
pub(crate) async fn hide_note(app: &AppHandle, id: &str) -> Result<i64, StickyHostError> {
    let hides = app.state::<NoteHides>();
    let (window, request, mut reply) = {
        let _transition = hides.transition.lock().await;
        service(app)?.get_existing_note(id).await?;
        let Some(window) =
            get_sticky_window(app, id).filter(|window| window.is_visible().unwrap_or(true))
        else {
            return commit_collapse_locked(app, id, None).await;
        };
        let (request, reply) = hides.begin(id, window.label())?;
        (window, request, reply)
    };
    let outcome = async {
        app.emit_to(
            window.label(),
            EventNames::QUICK_PANEL_NOTE_HIDE,
            serde_json::json!({ "id": id, "request": request }),
        )
        .map_err(|error| {
            tracing::warn!(sticky_id = %id, %error, "未能通知桌面便签窗口保存并收起");
            StickyHostError::HideFailed
        })?;
        // 已经开始提交时，等待真实结果，避免超时提示之后窗口又突然被收起。
        match tokio::time::timeout(Duration::from_secs(8), &mut reply).await {
            Ok(outcome) => outcome,
            Err(_) if hides.abandon(request) => return Err(StickyHostError::HideFailed),
            Err(_) => reply.await,
        }
        .unwrap_or(Err(StickyHostError::HideFailed))
    }
    .await;
    hides.abandon(request);
    outcome
}

/// 提交收起：`revision` 给出时只在便签仍是那个版本时生效。
///
/// 窗口没能收起时把可见性放回原处并返回 [`StickyHostError::HideFailed`]。
/// `revision` 为 `None` 表示不校验——用于窗口不在桌面上的便签。
pub(crate) async fn commit_collapse(
    app: &AppHandle,
    id: &str,
    revision: i64,
) -> Result<i64, StickyHostError> {
    let state = app.state::<NoteHides>();
    let _transition = state.transition.lock().await;
    commit_collapse_locked(app, id, Some(revision)).await
}

pub(crate) async fn finish_hide_request(
    app: &AppHandle,
    id: &str,
    caller: &str,
    request: u64,
    revision: Option<i64>,
) -> Result<i64, StickyHostError> {
    let state = app.state::<NoteHides>();
    let _transition = state.transition.lock().await;
    let (reply, save_only) = state.resolve(request, id, caller)?;
    let result = match revision {
        // 只保存的请求（移除前的正文交接）：revision 原样交回，不提交可见性。
        Some(revision) if save_only => Ok(revision),
        Some(revision) => commit_collapse_locked(app, id, Some(revision)).await,
        None => Err(StickyHostError::SaveFailed),
    };
    let _ = reply.send(result.clone());
    result
}

async fn commit_collapse_locked(
    app: &AppHandle,
    id: &str,
    revision: Option<i64>,
) -> Result<i64, StickyHostError> {
    let service = service(app)?;
    let note = service.get_existing_note(id).await?;
    let updated_at = set_visibility(app, id, false, revision).await?;
    let note_id = id.to_owned();
    if let Err(error) = hide_on_ui(app, note_id).await {
        tracing::warn!(sticky_id = %id, %error, "便签窗口未能收起，回滚可见性");
        rollback_visibility(app, id, note.visible).await;
        return Err(StickyHostError::HideFailed);
    }
    emit_visibility(app, id, false);
    Ok(updated_at)
}

/// 永久移除便签的结果（0.31.11）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum StickyRemoveOutcome {
    /// 已永久移除：删除与移除登记同事务提交，窗口与编辑器由删除事件收尾。
    Removed,
    /// 本次新建、从未写过正文的空白草稿已直接丢弃。
    Discarded,
    /// 还不能按确认时的内容移除：桌面正文刚刚保存落库，或编辑器仍持有租约。
    /// 调用方须按返回的 revision 与摘要重新确认后再执行。
    NeedsReconfirm { revision: i64, summary: String },
}

/// 摘要用于移除确认：与面板便签卡同一派生——首行为题，随后至多三行。
fn note_summary(note: &StickyNote) -> String {
    let mut lines = note.content.lines().map(str::trim).filter(|l| !l.is_empty());
    let title = lines.next().map(|line| derive_sticky_title(line, "en")).unwrap_or_default();
    let rest = lines.take(3).map(|line| derive_sticky_title(line, "en")).collect::<Vec<_>>();
    if rest.is_empty() { title } else { format!("{title} {}", rest.join(" ")) }
}

/// 永久移除便签：删除与移除登记在同一事务提交，移除过的便签不再随迁移备份恢复。
///
/// 流程按调用方带来的 `(id, 确认时的 revision)` 执行：
/// - **空白草稿**（本次新建、从未写过正文且此刻没有正文）可直接丢弃。
/// - **编辑器持有租约**时，正文以编辑器保存到库里的版本为准，未保存的草稿随删除
///   保留为恢复草稿。第一次请求先请调用方按这个事实重新确认（`reconfirmed`）。
/// - **桌面正文可能未保存**（调用方不是这条便签自己的窗口）时，先请桌面窗口保存
///   并回报 revision：版本前移说明确认时看到的不是将要删除的内容，同样请调用方
///   重新确认；版本一致才落到删除。
/// - 版本过期（另一个入口已改写）按冲突报错，调用方重新确认。
pub(crate) async fn remove_note(
    app: &AppHandle,
    caller: &str,
    id: &str,
    expected_updated_at: i64,
    reconfirmed: bool,
) -> Result<StickyRemoveOutcome, StickyHostError> {
    let state = app.state::<NoteHides>();
    let service = service(app)?;
    let mut transition = state.transition.lock().await;
    let mut note = service.get_existing_note(id).await?;
    let window = get_sticky_window(app, id);
    let from_desktop = caller != "quick-panel";
    if from_desktop
        && !window
            .as_ref()
            .is_some_and(|window| window.label() == caller)
    {
        return Err(StickyHostError::Expired);
    }

    // 库里还是空白的草稿也可能有防抖中的输入。工作台先请桌面窗口交接正文，再判定。
    let mut saved_on_desktop = false;
    if !from_desktop && !editor_holds_lease(app, id) {
        if let Some(window) = window.filter(|window| window.is_visible().unwrap_or(true)) {
            drop(transition);
            save_via_window(app, id, &window).await?;
            transition = state.transition.lock().await;
            note = service.get_existing_note(id).await?;
            saved_on_desktop = true;
        }
    }

    let leased = editor_holds_lease(app, id);
    let discard = !leased && note.content.trim().is_empty() && service.is_blank_draft(id);
    if (saved_on_desktop && note.updated_at != expected_updated_at) || (leased && !reconfirmed) {
        return Ok(StickyRemoveOutcome::NeedsReconfirm {
            revision: note.updated_at,
            summary: note_summary(&note),
        });
    }

    service.remove_note(id, expected_updated_at).await?;
    // 删除和可见性提交串行，放出不能根据移除前的数据库快照创建窗口。
    drop(transition);
    publish_removed(app, id);
    Ok(if discard {
        StickyRemoveOutcome::Discarded
    } else {
        StickyRemoveOutcome::Removed
    })
}

/// 请桌面便签窗口保存最后一版正文并回报 revision（0.31.11，只保存不收起）。
///
/// 与 [`hide_note`] 的应答链路相同：窗口保存后经回复命令交回新 revision，这里只
/// 取回它，不提交任何可见性。窗口没能保存时按保存失败处理——移除不继续。
async fn save_via_window(
    app: &AppHandle,
    id: &str,
    window: &tauri::WebviewWindow,
) -> Result<i64, StickyHostError> {
    let hides = app.state::<NoteHides>();
    let (request, mut reply) = hides.begin_save(id, window.label())?;
    let outcome = async {
        app.emit_to(
            window.label(),
            EventNames::QUICK_PANEL_NOTE_HIDE,
            serde_json::json!({ "id": id, "request": request, "saveOnly": true }),
        )
        .map_err(|error| {
            tracing::warn!(sticky_id = %id, %error, "未能通知桌面便签窗口保存正文");
            StickyHostError::HideFailed
        })?;
        match tokio::time::timeout(Duration::from_secs(8), &mut reply).await {
            Ok(outcome) => outcome,
            Err(_) if hides.abandon(request) => return Err(StickyHostError::HideFailed),
            Err(_) => reply.await,
        }
        .unwrap_or(Err(StickyHostError::HideFailed))
    }
    .await;
    hides.abandon(request);
    outcome.map_err(|error| {
        tracing::warn!(sticky_id = %id, %error, "桌面正文未能在移除前保存，移除不继续");
        StickyHostError::SaveFailed
    })
}

/// 把便签放到桌面，返回放出后的 revision。
///
/// 已在桌面的便签只聚焦原窗口：不重设几何、不重载内容，编辑到一半的不受影响。
/// 收起的便签按库里的几何放回（它被收起期间位置可能已被改过）。
pub(crate) async fn show_note(app: &AppHandle, id: &str) -> Result<i64, StickyHostError> {
    show_note_positioned(app, id, false).await
}

pub(crate) async fn show_note_positioned(
    app: &AppHandle,
    id: &str,
    at_cursor: bool,
) -> Result<i64, StickyHostError> {
    let state = app.state::<NoteHides>();
    let _transition = state.transition.lock().await;
    state.supersede(id);
    let service = service(app)?;
    let note = service.get_existing_note(id).await?;
    if note.visible {
        return bring_to_desktop(app, &note, at_cursor)
            .await
            .map(|_| note.updated_at)
            .map_err(|error| {
                tracing::warn!(sticky_id = %id, %error, "便签窗口未能带到桌面前");
                StickyHostError::ShowFailed
            });
    }

    let updated_at = set_visibility(app, id, true, None).await?;
    if let Err(error) = bring_to_desktop(app, &note, at_cursor).await {
        tracing::warn!(sticky_id = %id, %error, "便签窗口未能放到桌面，回滚可见性");
        rollback_visibility(app, id, false).await;
        return Err(StickyHostError::ShowFailed);
    }
    emit_visibility(app, id, true);
    Ok(updated_at)
}

/// 显隐操作由宿主串行，回滚只改可见性，保留期间来自编辑器的新正文版本。
async fn rollback_visibility(app: &AppHandle, id: &str, visible: bool) {
    if let Err(error) = set_visibility(app, id, visible, None).await {
        tracing::warn!(sticky_id = %id, %error, "便签可见性回滚失败");
    }
}

/// 启动恢复与手动显隐串行。恢复列表可能已过期，按锁内读到的当前状态决定。
pub(crate) async fn restore_visible_note(app: &AppHandle, id: &str) -> Result<bool, StickyHostError> {
    let state = app.state::<NoteHides>();
    let _transition = state.transition.lock().await;
    let note = service(app)?.get_existing_note(id).await?;
    if !note.visible || note.width < 120 || note.height < 80 {
        return Ok(false);
    }
    on_ui(app, move |app| {
        if !get_sticky_window(app, &note.id)
            .is_some_and(|window| window.is_visible().unwrap_or(false))
        {
            show_at_note_geometry(app, &note, false)?;
            // 临时诊断（0.31.15）：混合 DPI 多屏上恢复后的实际外框，用来与库里的几何对照。
            // 在实机上确认定位后删除。
            if let Some(window) = get_sticky_window(app, &note.id)
                && let (Ok(position), Ok(size)) = (window.outer_position(), window.outer_size())
            {
                tracing::info!(
                    sticky_id = %note.id,
                    stored = ?(note.x, note.y, note.width, note.height),
                    actual = ?(position.x, position.y, size.width, size.height),
                    "便签启动恢复：库里的几何与恢复后的实际外框（物理像素）"
                );
            }
        }
        Ok(true)
    })
    .await
    .map_err(|error| {
        tracing::warn!(sticky_id = %id, %error, "便签启动恢复失败");
        StickyHostError::ShowFailed
    })
}

/// 在 UI 线程上把便签窗口收起；调度失败与窗口操作失败都算失败。
async fn hide_on_ui(app: &AppHandle, id: String) -> Result<(), String> {
    on_ui(app, move |app| hide_sticky_window(app, &id)).await
}

fn emit_visibility(app: &AppHandle, id: &str, visible: bool) {
    if let Err(error) = app.emit(
        EventNames::STICKY_VISIBILITY_CHANGED,
        serde_json::json!({ "stickyId": id, "visible": visible }),
    ) {
        // 状态已经提交，通知失败只影响别的窗口刷新：它们下次读取时仍是最新状态。
        tracing::warn!(sticky_id = %id, %error, "便签可见性已变更，但事件发送失败");
    }
}

/// 把便签窗口带到桌面。`note` 是调用前的状态：还在桌面上的只聚焦原窗口。
async fn bring_to_desktop(app: &AppHandle, note: &StickyNote, at_cursor: bool) -> Result<(), String> {
    let note = note.clone();
    on_ui(app, move |app| {
        if note.visible
            && let Some(window) = get_sticky_window(app, &note.id)
        {
            // 已在桌面的原窗口：不重设几何、不重载内容。
            if !window.is_visible().unwrap_or(false) {
                window.show_with_webview().map_err(|error| error.to_string())?;
            }
            let _ = window.unminimize();
            return focus_window(&window, &note.id);
        }
        // 收起的便签按库里的几何放回：它不在的这段时间里位置可能已被改过。
        show_at_note_geometry(app, &note, at_cursor)?;
        let window =
            get_sticky_window(app, &note.id).ok_or_else(|| "window_missing".to_string())?;
        focus_window(&window, &note.id)
    })
    .await
}

fn show_at_note_geometry(app: &AppHandle, note: &StickyNote, at_cursor: bool) -> Result<(), String> {
    let position = (note.x, note.y);
    let (x, y) = if at_cursor && position == (0, 0) {
        crate::infra::platform::window::compute_cursor_titlebar_position(note.width)
            .unwrap_or(position)
    } else {
        position
    };
    show_sticky_window(
        app, &note.id, x, y, note.width, note.height, note.always_on_top, false,
    )
}

/// 把键盘焦点交给便签窗口。失败只记日志：窗口已经放到桌面，只是没能抢到前台。
fn focus_window(window: &tauri::WebviewWindow, sticky_id: &str) -> Result<(), String> {
    if let Err(error) = window.set_focus() {
        tracing::warn!(sticky_id, %error, "便签已放到桌面，但聚焦失败");
    }
    Ok(())
}

/// 收纳指令（桌面便签的「收纳进快捷面板」）此刻是否可用。
///
/// 菜单显示与点击执行各问一次：菜单打开后开关变了，迟到的点击按这次的结果执行
/// 或提示不可用。
pub(crate) async fn stash_enabled(app: &AppHandle) -> bool {
    let Some(pools) = app.try_state::<crate::infra::data::DbPools>() else {
        return false;
    };
    let chord = crate::domain::config::get_chord_config(&pools.config).await;
    let disabled = crate::domain::config::get_disabled_chord_actions(&pools.config).await;
    blink_domain::quick_panel::stash_enabled(chord.chord_enabled, &disabled)
}

/// 桌面便签的收起与保存请求。
///
/// 一次请求对应「请这个窗口保存」的一条事件；窗口保存完经回复命令交回新的
/// revision，等待方据此提交收起或继续移除。一条便签同时只挂一个在途请求，
/// 回复必须出自发起时的那个窗口。
#[derive(Default)]
pub(crate) struct NoteHides {
    transition: tokio::sync::Mutex<()>,
    serial: AtomicU64,
    pending: Mutex<HashMap<u64, PendingHide>>,
}

struct PendingHide {
    note: String,
    label: String,
    /// 只保存不收起（0.31.11 移除前的正文交接）：回复只带回 revision。
    save_only: bool,
    reply: oneshot::Sender<Result<i64, StickyHostError>>,
}

impl NoteHides {
    /// 登记一次收起请求，返回它的编号与等待回复的一端。
    fn begin(
        &self,
        note: &str,
        label: &str,
    ) -> Result<(u64, oneshot::Receiver<Result<i64, StickyHostError>>), StickyHostError> {
        self.begin_with(note, label, false)
    }

    /// 登记一次只保存的请求（移除前的正文交接），窗口不必收起。
    fn begin_save(
        &self,
        note: &str,
        label: &str,
    ) -> Result<(u64, oneshot::Receiver<Result<i64, StickyHostError>>), StickyHostError> {
        self.begin_with(note, label, true)
    }

    fn begin_with(
        &self,
        note: &str,
        label: &str,
        save_only: bool,
    ) -> Result<(u64, oneshot::Receiver<Result<i64, StickyHostError>>), StickyHostError> {
        let mut pending = self.pending.lock().unwrap();
        if pending.values().any(|item| item.note == note) {
            return Err(StickyHostError::HideFailed);
        }
        let request = self.serial.fetch_add(1, Ordering::Relaxed) + 1;
        let (send, receive) = oneshot::channel();
        pending.insert(
            request,
            PendingHide {
                note: note.to_string(),
                label: label.to_string(),
                save_only,
                reply: send,
            },
        );
        Ok((request, receive))
    }

    /// 取出回复通道与请求的类别。对不上编号、便签或窗口的回复都是过期的：那个
    /// 请求已经结束，或者窗口已经换成了别的便签。这样的回复不算是这次请求的
    /// 答案——请求原样留着，等发起时的那个窗口来回话。
    fn resolve(
        &self,
        request: u64,
        note: &str,
        label: &str,
    ) -> Result<
        (oneshot::Sender<Result<i64, StickyHostError>>, bool),
        StickyHostError,
    > {
        let mut pending = self.pending.lock().unwrap();
        if !matches!(pending.get(&request), Some(item) if item.note == note && item.label == label)
        {
            return Err(StickyHostError::Expired);
        }
        pending
            .remove(&request)
            .map(|item| (item.reply, item.save_only))
            .ok_or(StickyHostError::Expired)
    }

    /// 请求已结束（无论以哪种方式），不再等它的回复。
    fn abandon(&self, request: u64) -> bool {
        self.pending.lock().unwrap().remove(&request).is_some()
    }

    /// 一次较新的放出意图使这条便签仍在等回复的收起失效。
    fn supersede(&self, note: &str) {
        let mut pending = self.pending.lock().unwrap();
        let request = pending.iter()
            .find(|(_, item)| item.note == note)
            .map(|(&id, _)| id);
        if let Some(item) = request.and_then(|id| pending.remove(&id)) {
            let _ = item.reply.send(Err(StickyHostError::Expired));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一次收起请求的三种结局。
    #[derive(Debug, PartialEq, Eq)]
    enum Settled {
        Collapsed(i64),
        Failed(&'static str),
        /// 等待方已不再等这次请求。
        Abandoned,
    }

    async fn settled(reply: oneshot::Receiver<Result<i64, StickyHostError>>) -> Settled {
        match reply.await {
            Ok(Ok(updated_at)) => Settled::Collapsed(updated_at),
            Ok(Err(StickyHostError::HideFailed)) => Settled::Failed("hide_failed"),
            Ok(Err(StickyHostError::Expired)) => Settled::Failed("expired"),
            Ok(Err(_)) => Settled::Failed("other"),
            Err(_) => Settled::Abandoned,
        }
    }

    #[tokio::test]
    async fn a_note_has_one_hide_in_flight_and_only_its_own_window_can_answer() {
        let hides = NoteHides::default();
        let (request, reply) = hides.begin("sticky_1", "sticky-spare-0").unwrap();
        // 重复点击：同一便签的第二个请求被拒绝，第一个照常等待。保存请求同样受此约束。
        assert_eq!(
            hides.begin("sticky_1", "sticky-spare-0").unwrap_err(),
            StickyHostError::HideFailed
        );
        assert_eq!(
            hides.begin_save("sticky_1", "sticky-spare-0").unwrap_err(),
            StickyHostError::HideFailed
        );
        // 别的便签不受影响。
        let (other, other_reply) = hides.begin("sticky_2", "sticky-spare-1").unwrap();
        assert_ne!(request, other);

        // 回复对不上：不是发起时的窗口（spare 已换给别的便签）、不是那条便签、或编号不存在。
        assert_eq!(
            hides
                .resolve(request, "sticky_1", "sticky-spare-1")
                .unwrap_err(),
            StickyHostError::Expired
        );
        assert!(
            hides
                .resolve(request + 100, "sticky_1", "sticky-spare-0")
                .is_err()
        );
        // 对得上的回复只被接受一次；收起请求不携带只保存的标记。
        let (answer, save_only) = hides
            .resolve(request, "sticky_1", "sticky-spare-0")
            .unwrap();
        assert!(!save_only);
        assert_eq!(
            hides
                .resolve(request, "sticky_1", "sticky-spare-0")
                .unwrap_err(),
            StickyHostError::Expired
        );
        answer.send(Ok(11)).unwrap();
        assert_eq!(settled(reply).await, Settled::Collapsed(11));

        // 保存失败如实交回，等待方据此不改持久化状态。
        let (failed, _) = hides.resolve(other, "sticky_2", "sticky-spare-1").unwrap();
        failed.send(Err(StickyHostError::HideFailed)).unwrap();
        assert_eq!(settled(other_reply).await, Settled::Failed("hide_failed"));
    }

    #[tokio::test]
    async fn a_save_request_only_carries_the_revision_back() {
        let hides = NoteHides::default();
        let (request, reply) = hides.begin_save("sticky_1", "sticky-spare-0").unwrap();
        let (answer, save_only) = hides
            .resolve(request, "sticky_1", "sticky-spare-0")
            .unwrap();
        assert!(save_only, "移除前的正文交接只保存，不收起");
        answer.send(Ok(9)).unwrap();
        assert_eq!(settled(reply).await, Settled::Collapsed(9));
    }

    #[tokio::test]
    async fn a_request_that_ended_no_longer_takes_a_late_answer() {
        let hides = NoteHides::default();
        let (request, reply) = hides.begin("sticky_1", "sticky-spare-0").unwrap();
        hides.abandon(request);
        assert_eq!(settled(reply).await, Settled::Abandoned);
        // 窗口迟到的回复找不到请求：不会有人再按它提交。
        assert_eq!(
            hides
                .resolve(request, "sticky_1", "sticky-spare-0")
                .unwrap_err(),
            StickyHostError::Expired
        );
        // 同一条便签可以立刻重新发起。
        assert!(hides.begin("sticky_1", "sticky-spare-0").is_ok());
    }

    #[tokio::test]
    async fn a_new_show_invalidates_only_that_notes_pending_hide() {
        let hides = NoteHides::default();
        let (request, reply) = hides.begin("first", "sticky-spare-0").unwrap();
        let (other, _other_reply) = hides.begin("second", "sticky-spare-1").unwrap();

        hides.supersede("first");

        assert_eq!(settled(reply).await, Settled::Failed("expired"));
        assert!(hides.resolve(request, "first", "sticky-spare-0").is_err());
        assert!(hides.resolve(other, "second", "sticky-spare-1").is_ok());
    }

    #[test]
    fn host_errors_carry_the_codes_the_windows_classify() {
        for (error, code) in [
            (StickyHostError::SaveFailed, "note_save_failed"),
            (StickyHostError::HideFailed, "note_hide_failed"),
            (StickyHostError::ShowFailed, "note_show_failed"),
            (StickyHostError::StashUnavailable, "note_stash_unavailable"),
            (StickyHostError::Expired, "old_session"),
            (
                StickyHostError::Sticky(StickyError::NotFound {
                    id: "sticky_1".into(),
                }),
                "not_found",
            ),
            (
                StickyHostError::Sticky(StickyError::Conflict {
                    id: "sticky_1".into(),
                    expected_updated_at: 1,
                    actual_updated_at: 2,
                }),
                "conflict",
            ),
            (
                StickyHostError::Sticky(StickyError::Db {
                    detail: "locked".into(),
                }),
                "note_save_failed",
            ),
        ] {
            assert_eq!(error.to_string(), code);
        }
    }
}
