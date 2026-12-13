//! 图片编辑器的 IPC 入口（0.31.8）。
//!
//! 会话编排归 `crate::app::image_editor`；本文件只做 IPC 形态适配：校验调用窗口、
//! 从 raw 请求头取会话身份、调用服务、把错误投影为 `CommandError`（前端按 code
//! 分类展示，不解析中文 message）。
//!
//! 图片经 raw IPC 直传（PNG 字节不走 JSON）；会话身份走请求头 `session-ref` /
//! `generation`——图片没能载入时前端没有会话身份可带，此时只用于取消收尾。
//!
//! - `commit_image_editor`：确认，按会话内保存的提交目标写入；
//! - `image_editor_copy` / `image_editor_pin` / `image_editor_save`：显式输出，复用
//!   既有写入实现，成功即结束会话；
//! - `image_editor_cancel`：取消，不写入。
//!
//! 五个命令只接受编辑器窗口（`chord-screenshot`）调用：窗口和会话须匹配。

use std::sync::Arc;

use tauri::{Manager, WebviewWindow};

use crate::app::command_error::CommandError;
use crate::app::image_editor::{
    EDITOR_WINDOW, ImageEditorError, ImageEditorService, OutputError, SessionKey,
};
use crate::app::commands::{extract_png_from_request, header_opt_bool, header_opt_string};
use crate::domain::clipboard::{ClipboardWriteSource, write_png};
use crate::domain::event::CapabilityEnv;

fn service(app: &tauri::AppHandle) -> Result<Arc<ImageEditorService>, CommandError> {
    app.try_state::<Arc<ImageEditorService>>()
        .map(|service| service.inner().clone())
        .ok_or_else(|| CommandError::new("io", "图片编辑服务不可用", false))
}

fn editor_window(window: &WebviewWindow) -> Result<(), CommandError> {
    if window.label() == EDITOR_WINDOW {
        Ok(())
    } else {
        tracing::warn!(caller = %window.label(), "image editor: 非编辑器窗口调用被拒绝");
        Err(CommandError::new(
            "wrong_window",
            "该命令只能由图片编辑窗口调用",
            false,
        ))
    }
}

fn png_from(request: &tauri::ipc::Request<'_>) -> Result<Vec<u8>, CommandError> {
    extract_png_from_request(request)
        .map_err(|detail| CommandError::new("invalid_args", detail, false))
}

/// 请求头里的会话身份：`session-ref` 缺失表示请求不来自已绑定的会话。
fn session_key(headers: &tauri::http::HeaderMap) -> Result<Option<SessionKey>, CommandError> {
    let Some(session_ref) = headers
        .get("session-ref")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    let generation = headers
        .get("generation")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| CommandError::new("invalid_args", "缺少会话代次", false))?;
    Ok(Some(SessionKey {
        session_ref: session_ref.to_string(),
        generation,
    }))
}

/// 显式输出的失败投影：会话失效沿用同一码；输出本身失败按各命令的方式说明。
fn output_failure<T>(
    error: OutputError<T>,
    failed: impl FnOnce(T) -> CommandError,
) -> CommandError {
    match error {
        OutputError::Stale => ImageEditorError::StaleSession.into_command_error(),
        OutputError::Failed(error) => failed(error),
    }
}

/// 确认：把合成后的 PNG 写到会话绑定的目标。重复确认最多写入一次；失败保留
/// 会话，编辑内容仍在，可重试或改用显式输出。
#[tauri::command]
pub async fn commit_image_editor(
    window: WebviewWindow,
    request: tauri::ipc::Request<'_>,
) -> Result<(), CommandError> {
    editor_window(&window)?;
    let service = service(window.app_handle())?;
    let key = session_key(request.headers())?.ok_or_else(|| {
        CommandError::new("stale_session", "编辑会话已失效", false)
    })?;
    let png = png_from(&request)?;
    tracing::info!(
        session_ref = %key.session_ref,
        generation = key.generation,
        bytes = png.len(),
        "commit_image_editor"
    );
    service
        .commit(&key, png)
        .await
        .map_err(ImageEditorError::into_command_error)
}

/// 显式输出：复制到剪贴板。写入失败保留会话。
#[tauri::command]
pub async fn image_editor_copy(
    window: WebviewWindow,
    request: tauri::ipc::Request<'_>,
) -> Result<(), CommandError> {
    editor_window(&window)?;
    let service = service(window.app_handle())?;
    let key = session_key(request.headers())?;
    let png = png_from(&request)?;
    let bytes = png.len();
    service
        .output(key.as_ref(), async move {
            // 以用户来源写入：不借用截图来源标记。
            write_png(png, ClipboardWriteSource::User)
                .await
                .map_err(|error| error.to_string())
        })
        .await
        .map(|()| tracing::info!(bytes, "编辑图片已复制到剪贴板"))
        .map_err(|error| {
            output_failure(error, |detail| {
                CommandError::new("clipboard_error", format!("写入剪贴板失败: {detail}"), true)
            })
        })
}

/// 显式输出：钉图。贴到光标所在显示器的工作区中心，成功即结束会话。
#[tauri::command]
pub async fn image_editor_pin(
    window: WebviewWindow,
    request: tauri::ipc::Request<'_>,
) -> Result<(), CommandError> {
    editor_window(&window)?;
    let app = window.app_handle().clone();
    let service = service(&app)?;
    let key = session_key(request.headers())?;
    let png = png_from(&request)?;
    let show_translating = header_opt_bool(request.headers(), "show-translating").unwrap_or(false);
    service
        .output(key.as_ref(), async move {
            let env = app
                .state::<Arc<crate::app::domain_env::TauriDomainEnv>>()
                .inner()
                .clone();
            let refresh_png = show_translating.then(|| png.clone());
            let (screen_x, screen_y) = env.show_pin_image(png, None, None)?;
            if let Some(png_data) = refresh_png {
                crate::infra::platform::window::refresh_pin_image(&app, png_data, true)?;
            }
            tracing::info!(screen_x, screen_y, show_translating, "编辑图片已钉到屏幕");
            Ok(())
        })
        .await
        .map_err(|error| {
            output_failure(error, |detail: String| {
                CommandError::new("internal_error", detail, true)
            })
        })
}

/// 显式输出：另存为。`path` 缺省时弹保存对话框，用户取消按 `cancelled` 返回且
/// 会话保留（编辑内容仍在）。写盘走与截图另存为同一条原子写入路径。
#[tauri::command]
pub async fn image_editor_save(
    window: WebviewWindow,
    request: tauri::ipc::Request<'_>,
) -> Result<String, CommandError> {
    editor_window(&window)?;
    let app = window.app_handle().clone();
    let service = service(&app)?;
    let key = session_key(request.headers())?;
    let png = png_from(&request)?;
    let path = header_opt_string(request.headers(), "path");
    service
        .output(key.as_ref(), async move {
            // 另存为的原生模态对话框阻塞到用户答复为止：挪到 blocking pool。
            let dialog_app = app.clone();
            tokio::task::spawn_blocking(move || {
                crate::app::commands::save_editor_png(&dialog_app, &png, path, "图片")
            })
            .await
            .map_err(|error| format!("spawn_blocking join 失败: {error}"))?
        })
        .await
        .map(|file_path| {
            tracing::info!(path = %file_path, "编辑图片已保存到文件");
            file_path
        })
        .map_err(|error| {
            output_failure(error, |detail| {
                if detail == crate::app::commands::SAVE_CANCELLED {
                    CommandError::new("cancelled", "用户取消了保存", false)
                } else {
                    CommandError::new("io", detail, true)
                }
            })
        })
}

/// 取消：结束会话，不写入。迟到的旧会话取消不动当前会话。
#[tauri::command]
pub async fn image_editor_cancel(
    window: WebviewWindow,
    session_ref: Option<String>,
    generation: Option<u64>,
) -> Result<(), CommandError> {
    editor_window(&window)?;
    let service = service(window.app_handle())?;
    let key = match session_ref {
        Some(session_ref) => Some(SessionKey {
            session_ref,
            generation: generation
                .ok_or_else(|| CommandError::new("invalid_args", "缺少会话代次", false))?,
        }),
        None => None,
    };
    tracing::info!(session_ref = ?key.as_ref().map(|key| &key.session_ref), "用户图片编辑已取消");
    service.cancel(key.as_ref()).await;
    Ok(())
}
