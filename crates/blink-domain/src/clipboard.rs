//! 剪贴板共享业务语义（0.19.6）。
//!
//! command、Capability 与截图输出只负责各自的协议适配；阻塞隔离、来源标记、
//! BGRA 校验和历史图片加载统一收敛在这里。平台层仍只提供同步 Win32 原语。

use sqlx::SqlitePool;
pub mod history;

/// 剪贴板读取结果。图片优先，未读到图片时再读取文本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardContent {
    ImagePng(Vec<u8>),
    Text(String),
}

/// 写入来源决定监听器记录的来源标签及是否跳过历史持久化。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardWriteSource {
    /// 用户在 Blink 界面显式复制（含多选组合：组合入库后同内容由 save_item
    /// 删旧留新去重，不会重复堆积——0.25.27 曾试过组合 skip 不入库，用户实测
    /// 要求组合可见可复用，已回滚）。
    User,
    /// AI Capability 写入。
    Capability,
    /// 截图输出；新截图应进入剪贴板历史。
    Screenshot,
    /// 历史图片回贴；避免同一图片删旧留新后覆盖原始来源。
    /// 0.29.7 贴图保存的"已在库"分支也用它（见 [`write_png_repost_or_new`] 分流）。
    HistoryRepost,
    /// 贴图交付（0.29.7）：pin 右键保存且图不在库时的入库写回——监听器按
    /// 新内容采集入库；在库时改走 [`HistoryRepost`] 保护原条目
    /// （分流见 [`write_png_repost_or_new`]）。
    PinSave,
    /// 编辑器会话结果回写（0.23.2）；结果项由 EditorSessionService 显式
    /// 创建/更新（同一项不堆积），监听器跳过持久化防止重复采集。
    EditorResult,
}

impl ClipboardWriteSource {
    /// 文本写入的来源按调用方定：本地界面发起的是用户在 Blink 里的显式复制，其余来源
    /// （AI / CLI / MCP / 命令层）都记 Capability 写入。写文本的两个能力共用这一条规则。
    pub fn for_text_origin(origin: crate::capability::InvocationOrigin) -> Self {
        if matches!(origin, crate::capability::InvocationOrigin::LocalSurface) {
            Self::User
        } else {
            Self::Capability
        }
    }

    fn marker(self) -> (&'static str, bool) {
        use blink_infra::platform::clipboard::{
            SELF_LABEL_APP, SELF_LABEL_BLINK, SELF_LABEL_EDITOR, SELF_LABEL_REPOST,
            SELF_LABEL_SCREENSHOT,
        };
        match self {
            Self::User => (SELF_LABEL_APP, false),
            Self::Capability => (SELF_LABEL_BLINK, false),
            Self::Screenshot => (SELF_LABEL_SCREENSHOT, false),
            Self::HistoryRepost => (SELF_LABEL_REPOST, true),
            Self::PinSave => (SELF_LABEL_REPOST, false),
            Self::EditorResult => (SELF_LABEL_EDITOR, true),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ClipboardError {
    #[error("剪贴板任务失败: {detail}")]
    Task { detail: String },
    #[error("剪贴板操作失败: {detail}")]
    Platform { detail: String },
    #[error("图片不存在: {id}")]
    ImageNotFound { id: String },
    #[error("剪贴板条目不存在: {id}")]
    EntryNotFound { id: String },
    #[error("像素尺寸溢出: {width}x{height}x4")]
    PixelSizeOverflow { width: u32, height: u32 },
    #[error("像素长度不匹配: {actual} vs {expected} ({width}x{height}x4)")]
    PixelLengthMismatch {
        actual: usize,
        expected: usize,
        width: u32,
        height: u32,
    },
}

fn task_error(error: tokio::task::JoinError) -> ClipboardError {
    ClipboardError::Task {
        detail: error.to_string(),
    }
}

fn platform_error(detail: String) -> ClipboardError {
    ClipboardError::Platform { detail }
}

/// 读取当前剪贴板；图片优先，空剪贴板投影为空文本。
pub async fn read_current() -> Result<ClipboardContent, ClipboardError> {
    tokio::task::spawn_blocking(|| {
        if let Some(png) = blink_infra::platform::clipboard::read_current_image() {
            ClipboardContent::ImagePng(png)
        } else {
            ClipboardContent::Text(
                blink_infra::platform::clipboard::read_current_text().unwrap_or_default(),
            )
        }
    })
    .await
    .map_err(task_error)
}

/// 写文本到系统剪贴板。
pub async fn write_text(text: String, source: ClipboardWriteSource) -> Result<(), ClipboardError> {
    let (label, skip_persist) = source.marker();
    tokio::task::spawn_blocking(move || {
        blink_infra::platform::clipboard::write_text_to_clipboard(&text, label, skip_persist)
    })
    .await
    .map_err(task_error)?
    .map_err(platform_error)
}

/// 写 PNG 到系统剪贴板。
pub async fn write_png(png: Vec<u8>, source: ClipboardWriteSource) -> Result<(), ClipboardError> {
    let (label, skip_persist) = source.marker();
    tokio::task::spawn_blocking(move || {
        blink_infra::platform::clipboard::write_png_to_clipboard(&png, label, skip_persist)
    })
    .await
    .map_err(task_error)?
    .map_err(platform_error)
}

/// 回贴分流的写入来源：已在库就顶置原条目（保留其真实来源）；不在库才作为新内容入库，
/// 沿用调用方给的来源（`new_source`）——本地界面的「保存到剪贴板」与 AI / CLI / MCP 写入
/// 由此各记各的，不把 AI 写的新图错标成回贴。
pub fn repost_or_new_source(
    in_library: bool,
    new_source: ClipboardWriteSource,
) -> ClipboardWriteSource {
    if in_library {
        ClipboardWriteSource::HistoryRepost
    } else {
        new_source
    }
}

/// 写 PNG 到系统剪贴板（回贴分流语义，0.29.7 贴图保存）。
///
/// pin 保存等"图可能在库也可能不在库"的场景：先按像素指纹查库分流——指纹用
/// **入库同款编码器**对解码像素重编码后的 sha256（infra `png_pixel_fingerprint`），
/// 前端 canvas 重编码过的 PNG 也能跨字节命中库中记录。
///
/// - 已在库：以 [`ClipboardWriteSource::HistoryRepost`]（skip）写回并
///   `promote_image` 顶置——保留原条目真实来源，避免"删旧留新"覆盖，
///   剪贴板管理器中立即可见顶置条目；
/// - 不在库：以调用方给的 `new_source`（入库）写回，监听器按新内容采集入库
///   （sha256 删旧留新防堆积）——本地界面的「保存到剪贴板」给
///   [`ClipboardWriteSource::PinSave`]，AI / CLI / MCP 写入给
///   [`ClipboardWriteSource::Capability`]（0.31.0 之前的语义），不把 AI 写的新图
///   错标成回贴。
///
/// 查库失败降级为"不在库"（宁可多入库一条，不让内容从管理器消失）。
/// 已知边界：半透明图经前端 canvas 重编码可能像素 ±1 漂移导致指纹 miss，
/// 退化为"新入库一条等价内容"，不比旧版无条件 skip（永不入库）差。
pub async fn write_png_repost_or_new(
    cache_pool: &SqlitePool,
    png: Vec<u8>,
    new_source: ClipboardWriteSource,
) -> Result<(), ClipboardError> {
    let fingerprint = tokio::task::spawn_blocking(move || {
        blink_infra::platform::clipboard::png_pixel_fingerprint(&png)
    })
    .await
    .map_err(task_error)?
    .ok_or_else(|| ClipboardError::Platform {
        detail: "PNG 解码失败".to_string(),
    })?;
    let (bgra, width, height, sha256) = fingerprint;

    let existing = blink_infra::data::clipboard_images::find_id_by_sha256(cache_pool, &sha256)
        .await
        .inspect_err(|e| tracing::debug!(error = %e, "回贴分流查库失败，按不在库处理"))
        .unwrap_or(None);

    let source = repost_or_new_source(existing.is_some(), new_source);
    let (label, skip_persist) = source.marker();
    tokio::task::spawn_blocking(move || {
        blink_infra::platform::clipboard::write_bgra_to_clipboard(
            &bgra, width, height, label, skip_persist,
        )
    })
    .await
    .map_err(task_error)?
    .map_err(platform_error)?;

    if let Some(id) = existing {
        blink_infra::data::clipboard_images::promote_image(cache_pool, &id)
            .await
            .map_err(|e| ClipboardError::Platform {
                detail: format!("图片已复制，但历史置顶失败: {e}"),
            })?;
    }
    Ok(())
}

/// 写 RGBA 像素到系统剪贴板（P7：消除 PNG 编解码往返）。
/// 前端 `getImageData` 产生 RGBA，此处原地 swap 为 BGRA 后写 CF_DIB。
pub async fn write_rgba(
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    source: ClipboardWriteSource,
) -> Result<(), ClipboardError> {
    validate_bgra_len(pixels.len(), width, height)?;
    let (label, skip_persist) = source.marker();
    tokio::task::spawn_blocking(move || {
        // RGBA → BGRA 原地 swap（21ms / 14.7MB），替代 PNG decode(289ms) + swap
        let mut bgra = pixels;
        blink_infra::platform::screenshot::swap_rgba_bgra_in_place(&mut bgra);
        blink_infra::platform::clipboard::write_bgra_to_clipboard(
            &bgra,
            width,
            height,
            label,
            skip_persist,
        )
    })
    .await
    .map_err(task_error)?
    .map_err(platform_error)
}

/// 写 BGRA 像素到系统剪贴板；长度校验在进入阻塞平台调用前统一完成。
pub async fn write_bgra(
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    source: ClipboardWriteSource,
) -> Result<(), ClipboardError> {
    validate_bgra_len(pixels.len(), width, height)?;
    let (label, skip_persist) = source.marker();
    tokio::task::spawn_blocking(move || {
        blink_infra::platform::clipboard::write_bgra_to_clipboard(
            &pixels,
            width,
            height,
            label,
            skip_persist,
        )
    })
    .await
    .map_err(task_error)?
    .map_err(platform_error)
}

/// 写文件路径列表到系统剪贴板（CF_HDROP，0.26.9）。
///
/// **复制语义**：不继承剪切标记，不预检路径存在性；不发送粘贴键、不自动打开。
/// 历史条目写回用 `HistoryRepost`（监听器跳过重复入库）。
pub async fn write_file_list(
    paths: Vec<String>,
    source: ClipboardWriteSource,
) -> Result<(), ClipboardError> {
    if paths.is_empty() {
        return Err(platform_error("文件列表为空".into()));
    }
    let (label, skip_persist) = source.marker();
    tokio::task::spawn_blocking(move || {
        blink_infra::platform::clipboard::write_file_list_to_clipboard(&paths, label, skip_persist)
    })
    .await
    .map_err(task_error)?
    .map_err(platform_error)
}

/// 从剪贴板图片历史加载完整 PNG。command 与 Capability 共用同一缺失语义。
pub async fn load_history_png(pool: &SqlitePool, id: &str) -> Result<Vec<u8>, ClipboardError> {
    blink_infra::data::clipboard_images::get_png_by_id(pool, id)
        .await
        .ok_or_else(|| ClipboardError::ImageNotFound { id: id.to_string() })
}

fn validate_bgra_len(actual: usize, width: u32, height: u32) -> Result<(), ClipboardError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|size| size.checked_mul(4))
        .ok_or(ClipboardError::PixelSizeOverflow { width, height })?;
    if actual != expected {
        return Err(ClipboardError::PixelLengthMismatch {
            actual,
            expected,
            width,
            height,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_source_preserves_marker_and_persistence_policy() {
        assert_eq!(
            ClipboardWriteSource::User.marker(),
            (blink_infra::platform::clipboard::SELF_LABEL_APP, false)
        );
        assert_eq!(
            ClipboardWriteSource::Capability.marker(),
            (blink_infra::platform::clipboard::SELF_LABEL_BLINK, false)
        );
        assert_eq!(
            ClipboardWriteSource::Screenshot.marker(),
            (
                blink_infra::platform::clipboard::SELF_LABEL_SCREENSHOT,
                false
            )
        );
        assert_eq!(
            ClipboardWriteSource::HistoryRepost.marker(),
            (blink_infra::platform::clipboard::SELF_LABEL_REPOST, true)
        );
    }

    #[test]
    fn bgra_length_validation_is_checked_and_exact() {
        assert!(validate_bgra_len(16, 2, 2).is_ok());
        assert!(matches!(
            validate_bgra_len(15, 2, 2),
            Err(ClipboardError::PixelLengthMismatch {
                actual: 15,
                expected: 16,
                ..
            })
        ));
        assert!(matches!(
            validate_bgra_len(0, u32::MAX, u32::MAX),
            Err(ClipboardError::PixelSizeOverflow { .. })
        ));
    }

    #[test]
    fn repost_or_new_keeps_history_source_in_library_and_caller_source_for_new_content() {
        // 已在库：无论调用方是谁，都顶置原条目（保留真实来源）。
        for new_source in [ClipboardWriteSource::PinSave, ClipboardWriteSource::Capability] {
            assert_eq!(
                repost_or_new_source(true, new_source),
                ClipboardWriteSource::HistoryRepost,
                "{new_source:?}"
            );
        }
        // 不在库：新内容沿用调用方来源——本地界面记回贴、AI 写入记 Capability。
        assert_eq!(
            repost_or_new_source(false, ClipboardWriteSource::PinSave),
            ClipboardWriteSource::PinSave
        );
        assert_eq!(
            repost_or_new_source(false, ClipboardWriteSource::Capability),
            ClipboardWriteSource::Capability
        );
    }

    #[test]
    fn text_source_follows_the_invocation_origin() {
        use crate::capability::InvocationOrigin;
        assert_eq!(
            ClipboardWriteSource::for_text_origin(InvocationOrigin::LocalSurface),
            ClipboardWriteSource::User
        );
        for origin in [
            InvocationOrigin::LocalAi,
            InvocationOrigin::Cli,
            InvocationOrigin::Mcp,
            InvocationOrigin::LocalCommand,
        ] {
            assert_eq!(
                ClipboardWriteSource::for_text_origin(origin),
                ClipboardWriteSource::Capability,
                "{origin:?}"
            );
        }
    }
}
