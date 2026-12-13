//! 便签 IPC 命令层（0.16.7；0.31.9 便签统一管理）。
//!
//! 架构定位：app 层编排，组合 StickyService（domain）、便签宿主（sticky_host）和
//! 窗口管理（infra）。命令保持轻量——只做参数映射和事件 emit，业务逻辑在 domain
//! 与 sticky_host。
//!
//! **日志隐私**（§5.8）：事件/command 只传 sticky id 与必要字段，不在日志记录正文。

use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

use crate::app::command_error::CommandError;
use crate::app::sticky_host;
use crate::domain::event::CapabilityEnv;
use crate::domain::event_names::EventNames;
use crate::domain::sticky::{StickyCloseOutcome, StickyColor, StickyFormat, StickyService};

/// 创建便签。
///
/// 返回创建的 StickyNote（含 id）。前端拿到 id 后打开便签窗口。
/// 事件：emit `blink://sticky-created` `{ stickyId }`。
#[tauri::command]
pub async fn create_sticky_note(
    app: AppHandle,
    content: Option<String>,
    color: Option<String>,
) -> Result<crate::domain::sticky::StickyNote, String> {
    let c = color
        .as_deref()
        .map(StickyColor::from_str)
        .unwrap_or_default();

    let env = app
        .state::<std::sync::Arc<crate::app::domain_env::TauriDomainEnv>>()
        .inner()
        .clone();
    env.create_sticky_and_notify(content.as_deref().unwrap_or(""), c)
        .await
        .map_err(|e| e.to_string())
}

/// 获取单条便签。
#[tauri::command]
pub async fn get_sticky_note(
    app: AppHandle,
    id: String,
) -> Option<crate::domain::sticky::StickyNote> {
    let svc = app.state::<std::sync::Arc<StickyService>>();
    svc.get_note(&id).await
}

/// 更新便签内容（前端防抖后调用）。
///
/// 返回新的 `updated_at`（Unix 秒），前端据此跟踪 revision，
/// 关闭时传给 `close_sticky_note` 做乐观并发校验（spec-backend §7.5）。
///
/// emit `STICKY_CONTENT_CHANGED` 让编辑器和其他便签窗口感知内容变更。
#[tauri::command]
pub async fn update_sticky_content(
    app: AppHandle,
    id: String,
    content: String,
    expected_updated_at: Option<i64>,
) -> Result<i64, CommandError> {
    let env = app
        .state::<std::sync::Arc<crate::app::domain_env::TauriDomainEnv>>()
        .inner()
        .clone();
    let updated_at = env
        .update_sticky_content_and_notify(
            &id,
            &content,
            expected_updated_at,
            crate::domain::sticky::StickyChangeSource::UserWindow,
        )
        .await
        .map_err(CommandError::from)?;
    Ok(updated_at)
}

/// 更新便签外观（颜色 + 可选格式）。返回新的 `updated_at`。
#[tauri::command]
pub async fn update_sticky_appearance(
    app: AppHandle,
    id: String,
    color: String,
    format: Option<String>,
) -> Result<i64, CommandError> {
    let svc = app.state::<std::sync::Arc<StickyService>>();
    let c = StickyColor::from_str(&color);
    let color_str = c.as_str().to_string();
    let f = format.map(|s| StickyFormat::from_str(&s));
    let updated_at = svc
        .update_appearance(&id, c, f)
        .await
        .map_err(CommandError::from)?;

    let _ = app.emit(
        EventNames::STICKY_APPEARANCE_CHANGED,
        serde_json::json!({ "stickyId": id, "color": color_str }),
    );

    Ok(updated_at)
}

/// 更新便签窗口几何。返回新的 `updated_at`。
#[tauri::command]
pub async fn update_sticky_geometry(
    app: AppHandle,
    id: String,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Result<i64, CommandError> {
    let svc = app.state::<std::sync::Arc<StickyService>>();
    svc.update_geometry(&id, x, y, width, height)
        .await
        .map_err(CommandError::from)
}

/// 设置便签置顶。
///
/// P0-1：返回新的 `updated_at`，前端 mutation queue 据此跟踪 revision。
#[tauri::command]
pub async fn set_sticky_always_on_top(
    app: AppHandle,
    id: String,
    always_on_top: bool,
) -> Result<i64, CommandError> {
    let svc = app.state::<std::sync::Arc<StickyService>>();
    let updated_at = svc
        .set_always_on_top(&id, always_on_top)
        .await
        .map_err(CommandError::from)?;
    // 同步窗口任务栏可见性：置顶→跳过任务栏，非置顶→显示任务栏
    crate::infra::platform::window::update_sticky_taskbar(&app, &id, always_on_top);
    Ok(updated_at)
}

/// 显示便签窗口（0.16.8）。
///
/// 前端创建便签后调用此命令打开桌面窗口。后端根据 sticky_id 从 DB 读取位置、尺寸、
/// 置顶状态，恢复窗口。0.18.4：`at_cursor=true` 时，新便签（x=0,y=0）定位到鼠标处
/// （标题栏中心对准光标），适用于主窗口唤起场景；面板里新建的不传，默认居中。
///
/// 放出一条已收起的便签请走便签栏或 `set_sticky_visibility` 能力：它们会按库里的几何
/// 放回并聚焦原窗口。
#[tauri::command]
pub async fn show_sticky_window_cmd(
    app: AppHandle,
    sticky_id: String,
    at_cursor: Option<bool>,
) -> Result<(), String> {
    sticky_host::show_note_positioned(&app, &sticky_id, at_cursor.unwrap_or(false))
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// 打开便签管理（0.31.9）：快捷面板的便签栏。
///
/// 托盘、主窗与桌面便签的「便签管理」是同一个入口，经 Registry 调 `sticky_manager`
/// 能力；桌面便签带上自己的 id，面板定位到那条便签。只有主窗口和桌面便签可以调用。
#[tauri::command]
pub async fn open_sticky_manager(
    window: WebviewWindow,
    sticky_id: Option<String>,
) -> Result<(), CommandError> {
    let label = window.label();
    if label != "main" && !label.starts_with("sticky-") {
        return Err(CommandError::new(
            "permission_denied",
            "只有主窗口和桌面便签可以打开便签管理",
            false,
        ));
    }
    let args = match sticky_id.filter(|id| !id.trim().is_empty()) {
        Some(id) => serde_json::json!({ "id": id }),
        None => serde_json::json!({}),
    };
    crate::app::quick_panel::invoke_capability(window.app_handle(), "sticky_manager", args)
        .await
        .map_err(CommandError::from)
}

/// 关闭桌面便签（0.20.0 原子关闭；0.31.9 改为保存并收起）。
///
/// `×`、`Esc` 与窗口关闭共用：一次调用完成 revision 校验、保存最后一版正文和收起。
/// 本次新建的空白草稿直接丢弃。编辑器持有编辑租约时窗口只读，宿主不保存正文、
/// 只收起——传来的正文与 revision 那时都不用。
///
/// 返回 `{ kind: "collapsed", updatedAt }` 或 `{ kind: "discarded" }`。
/// 失败走结构化 `CommandError`（conflict / not_found / window_error …），窗口内容保留。
#[tauri::command]
pub async fn close_sticky_note(
    window: WebviewWindow,
    id: String,
    final_content: String,
    expected_updated_at: Option<i64>,
) -> Result<StickyCloseOutcome, CommandError> {
    let expected_updated_at = expected_updated_at
        .ok_or_else(|| CommandError::new("invalid_args", "便签还没加载完，请稍后再试", true))?;
    sticky_host::close_sticky(
        window.app_handle(), window.label(), &id, final_content, expected_updated_at,
    )
    .await
    .map_err(CommandError::from)
}

/// 永久移除便签（0.31.11）：工作台便签栏的「永久移除便签」与桌面便签标题栏的
/// `×` 共用这一宿主流程。
///
/// `expected_updated_at` 是确认移除时的 revision。桌面正文尚未保存或编辑器持有
/// 租约时，宿主先完成保存与交接，返回 `needs_reconfirm` 携带最新 revision 与摘要，
/// 调用方按最新状态重新确认后带 `reconfirmed` 再来；版本已变化按冲突报错。
/// 空白草稿直接丢弃（`discarded`）。删除与移除登记在同一事务提交，已移除的便签
/// 不再随迁移备份自动恢复。
///
/// 只有工作台（quick-panel）和显示这条便签的桌面窗口可以调用。
#[tauri::command]
pub async fn remove_sticky_note(
    window: WebviewWindow,
    id: String,
    expected_updated_at: Option<i64>,
    reconfirmed: Option<bool>,
) -> Result<sticky_host::StickyRemoveOutcome, CommandError> {
    let label = window.label();
    let app = window.app_handle();
    let owns = crate::infra::platform::window::get_sticky_window(&app, &id)
        .is_some_and(|owner| owner.label() == label);
    if label != "quick-panel" && !owns {
        return Err(CommandError::new(
            "permission_denied",
            "只有工作台和便签自己的窗口可以移除便签",
            false,
        ));
    }
    let expected_updated_at = expected_updated_at
        .ok_or_else(|| CommandError::new("invalid_args", "便签还没加载完，请稍后再试", true))?;
    sticky_host::remove_note(&app, &label, &id, expected_updated_at, reconfirmed.unwrap_or(false))
        .await
        .map_err(CommandError::from)
}

/// 0.18.3 N+1：前端 preheat init 完成后调用，通知后端 spare 已就绪。
///
/// 前端 `init()` preheat 路径完成后 invoke 此命令，后端将窗口 label
/// 注册为 AVAILABLE_SPARE，此后该 spare 可被 `show_sticky_window` 借用。
#[tauri::command]
pub async fn sticky_spare_ready(window: tauri::Window) {
    let label = window.label().to_string();
    crate::infra::platform::window::mark_spare_ready(&label);
}
