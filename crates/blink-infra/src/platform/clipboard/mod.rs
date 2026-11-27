//! 剪贴板历史监听（0.8.5）：AddClipboardFormatListener 隐藏窗口 → WM_CLIPBOARDUPDATE → 存。
//!
//! **架构（低耦合，仿 selection 范式）**：监听器只依赖 `data::clipboard`（存）+
//! `config::ClipboardConfig`（配置）。不持有 AppHandle、不 emit 事件、不调 domain/commands。
//! 前端读 db（`get_clipboard_history` command）与监听器完全解耦——监听器只管写，
//! 前端只管读，两者不直接对接。
//!
//! **0.9.2.1 补丁**：为了修主窗口保持打开时剪贴板变化 AwarenessSnapshot 不刷新的 bug,
//! 引入 `set_change_hook()` 注册一个泛型回调——listener 侧仍不认 SearchService/domain,
//! 只在剪贴板文本通过 title 黑名单 + 去重后同步调 hook。调用侧（`main.rs`）负责
//! ContextConfig 门控 + 回写 SearchService。listener 架构解耦精神保持。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use sqlx::SqlitePool;

use crate::data::clipboard::ClipboardConfig;

#[cfg(target_os = "windows")]
mod windows;

/// CF_HDROP（DROPFILES）编解码与路径载荷边界（0.26.9）——纯函数，跨平台可单测。
pub mod dropfiles;

pub(super) struct State {
    pool: SqlitePool,
    /// cache 库——clipboard_images 表所在（0.16.4 图片历史）。
    cache_pool: SqlitePool,
    blacklist: RwLock<Vec<String>>,
    max_items: AtomicU32,
    /// 图片上限（0.16.4）。独立配置，§5.5「独立配置」。
    max_image_items: AtomicU32,
    /// 是否采集剪贴板图片（0.16.4）。false 时跳过 CF_DIB 采集。
    capture_images: AtomicBool,
    /// 文件条目上限（0.26.9）。独立于文本/图片上限。
    max_file_items: AtomicU32,
    /// 是否采集剪贴板文件路径（0.26.9）。false 时跳过 CF_HDROP 采集，
    /// 不删除已有历史，也不禁用已有条目的复制/预览。
    capture_files: AtomicBool,
}

static STATE: OnceLock<State> = OnceLock::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);

// ── 0.17.9 自写入标记机制 ─────────────────────────────────────────────
//
// blink 自己写剪贴板有 4 个入口（screenshot_copy / screenshot_copy_region /
// copy_clipboard_image 历史回贴 / write_clipboard Capability）。监听器无脑按
// 前台窗口记来源，自写入时记成别的应用；历史回贴更会因 sha256「删旧留新」覆盖
// 掉原来的真实来源。
//
// **机制**：写入前 `mark_self_write(label, skip_persist)` → 监听器开头
// `take_self_write()` 消费标记。标签存语义 key（`blink:screenshot` 等），
// `clipboard_engine.rs::resolve_source_desc` 查映射表转文案。
//
// **拆「打标外壳 + 不打标内核」**：`write_bgra_to_clipboard_raw` / `write_text_to_clipboard_raw`
// 是不打标的内核（`windows.rs`）；`write_*` 是打标外壳（本文件），内部先 mark 再调 raw。
// `write_png_to_clipboard` 标记后直接调 raw（不经过 `write_bgra_to_clipboard` 外壳），避免重复打标。

/// 自写入标记 TTL——写入到 WM_CLIPBOARDUPDATE 到达之间的兜底超时。
/// 正常流程 <50ms，500ms 留足余量（大 DIB 写入 + 系统调度延迟）。
const SELF_WRITE_TTL: Duration = Duration::from_millis(500);
const MAX_PENDING_SELF_WRITES: usize = 32;

/// 自写入标记语义 key 常量。
pub const SELF_LABEL_SCREENSHOT: &str = "blink:screenshot";
pub const SELF_LABEL_REPOST: &str = "blink:repost";
pub const SELF_LABEL_APP: &str = "blink:app";
pub const SELF_LABEL_BLINK: &str = "blink:ai";
/// 编辑器会话结果回写（0.23.2）——结果项由服务显式入库，监听器不重复采集。
pub const SELF_LABEL_EDITOR: &str = "blink:editor";
/// 注入上屏的剪贴板中转（0.23.20）——长文本/降级路径写 STT 文本进剪贴板，
/// 粘贴后即恢复原内容，中间态不落库；监听器跳过持久化。
pub const SELF_LABEL_INJECT: &str = "blink:inject";

/// 进程级自写入标记（0.17.9）。
struct SelfWriteMark {
    id: u64,
    /// 语义 key（`blink:screenshot` / `blink:repost` / `blink:ai`）。
    label: String,
    /// `true` = 跳过入库但保留 `notify_change`（历史回贴场景）。
    skip_persist: bool,
    /// 打标时间，用于 TTL 过期判断。
    timestamp: Instant,
}

#[derive(Default)]
struct PendingSelfWrites {
    marks: VecDeque<SelfWriteMark>,
}

impl PendingSelfWrites {
    fn push(&mut self, mark: SelfWriteMark) {
        self.discard_expired();
        if self.marks.len() >= MAX_PENDING_SELF_WRITES
            && let Some(dropped) = self.marks.pop_front()
        {
            tracing::debug!(label = %dropped.label, "自写入标记队列已满,丢弃最旧标记");
        }
        self.marks.push_back(mark);
    }

    fn cancel(&mut self, id: u64) {
        if let Some(index) = self.marks.iter().position(|mark| mark.id == id) {
            self.marks.remove(index);
        }
    }

    fn take(&mut self) -> Option<SelfWriteMark> {
        self.discard_expired();
        self.marks.pop_front()
    }

    fn discard_expired(&mut self) {
        while self
            .marks
            .front()
            .is_some_and(|mark| mark.timestamp.elapsed() > SELF_WRITE_TTL)
        {
            if let Some(mark) = self.marks.pop_front() {
                tracing::trace!(label = %mark.label, "自写入标记已过期,丢弃");
            }
        }
    }
}

static SELF_WRITE: Mutex<PendingSelfWrites> = Mutex::new(PendingSelfWrites {
    marks: VecDeque::new(),
});
static NEXT_SELF_WRITE_ID: AtomicU64 = AtomicU64::new(1);

/// 打自写入标记（写入剪贴板前调）。
///
/// 内聚在 `clipboard` 模块：`write_*` 外壳函数内部调，调用方只多传 `&str` label。
fn mark_self_write(label: &str, skip_persist: bool) -> Option<u64> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let id = NEXT_SELF_WRITE_ID.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut guard) = SELF_WRITE.lock() {
        guard.push(SelfWriteMark {
            id,
            label: label.to_string(),
            skip_persist,
            timestamp: Instant::now(),
        });
    }
    Some(id)
}

fn cancel_self_write(id: u64) {
    if let Ok(mut guard) = SELF_WRITE.lock() {
        guard.cancel(id);
    }
}

// ── 0.25.27 自写入内容指纹兜底 ─────────────────────────────────────────
//
// 标记机制的单点脆弱：一次 Open→Empty→Set→Close 若产生两次
// WM_CLIPBOARDUPDATE，第一个事件（空剪贴板）会消费掉唯一标记，第二个事件
// （真实内容）落为"外部写入"；或监听线程繁忙导致事件晚于 TTL(500ms) 到达，
// 标记已过期。两种错位的共同后果：自写入被当前台应用处理（前台=Blink 时
// 记成 blink.exe 野标签，且 skip_persist 失效导致意外入库）。
//
// 兜底：写入外壳成功后同时记录**内容指纹**（fx_hash）；监听器标记 miss 时
// 按读到的内容比对指纹，命中则沿用该写入的标签与 skip 语义。指纹窗口 2s
// （> 标记 TTL，覆盖系统调度延迟）。外部应用恰好写入相同内容会误命中——
// 后果只是该条重复内容跳过入库（save_item 删旧留新本就等价），可接受。

/// 自写入文本指纹窗口。图片不做指纹（sha256 删旧留新天然防自繁殖）。
static SELF_TEXT_FINGERPRINTS: Mutex<VecDeque<(u64, String, bool, Instant)>> =
    Mutex::new(VecDeque::new());
const SELF_FINGERPRINT_TTL: Duration = Duration::from_millis(2000);
const MAX_SELF_FINGERPRINTS: usize = 16;

/// 写入成功后记录内容指纹（文本外壳调用）。
fn record_self_text_fingerprint(hash: u64, label: &str, skip_persist: bool) {
    if let Ok(mut guard) = SELF_TEXT_FINGERPRINTS.lock() {
        while guard
            .front()
            .is_some_and(|(_, _, _, ts)| ts.elapsed() > SELF_FINGERPRINT_TTL)
        {
            guard.pop_front();
        }
        if guard.len() >= MAX_SELF_FINGERPRINTS {
            guard.pop_front();
        }
        guard.push_back((hash, label.to_string(), skip_persist, Instant::now()));
    }
}

/// 监听器标记 miss 时按内容指纹识别自写入。命中即消费（移除）。
pub(super) fn take_self_text_fingerprint(hash: u64) -> Option<(String, bool)> {
    let Ok(mut guard) = SELF_TEXT_FINGERPRINTS.lock() else {
        return None;
    };
    while guard
        .front()
        .is_some_and(|(_, _, _, ts)| ts.elapsed() > SELF_FINGERPRINT_TTL)
    {
        guard.pop_front();
    }
    let index = guard.iter().position(|(h, _, _, _)| *h == hash)?;
    let ( _, label, skip, _) = guard.remove(index)?;
    Some((label, skip))
}

fn with_self_write_mark<T>(
    label: &str,
    skip_persist: bool,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let id = mark_self_write(label, skip_persist);
    let result = operation();
    if result.is_err()
        && let Some(id) = id
    {
        cancel_self_write(id);
    }
    result
}

/// 消费自写入标记（监听器 `on_clipboard_change` 开头调）。
///
/// 命中且未过期 → 返回 `(label, skip_persist)`；未命中或已过期 → `None`。
/// 取出即清空（一次性语义），防止后续非自写入的剪贴板变化误命中。
pub(super) fn take_self_write() -> Option<(String, bool)> {
    let mut guard = SELF_WRITE.lock().ok()?;
    let mark = guard.take()?;
    Some((mark.label, mark.skip_persist))
}

// ── 打标外壳函数（0.17.9）──────────────────────────────────────────────────
//
// 外部调用方传 `label` + `skip_persist`，内部先 `mark_self_write` 再调 raw 内核。

/// 把 **BGRA** 像素数据写入系统剪贴板（CF_DIB 格式）—— 打标外壳。
///
/// 内部先 `mark_self_write(label, skip_persist)`，再调 `write_bgra_to_clipboard_raw`。
#[cfg(target_os = "windows")]
pub fn write_bgra_to_clipboard(
    pixels: &[u8],
    width: u32,
    height: u32,
    label: &str,
    skip_persist: bool,
) -> Result<(), String> {
    with_self_write_mark(label, skip_persist, || {
        windows::write_bgra_to_clipboard_raw(pixels, width, height)
    })
}

/// 剪贴板文本变化的观察者回调（0.9.2.1）。
///
/// **契约**：只在 title 黑名单过滤 + 短窗口去重 + 非空文本三关都过后触发。
/// 参数是刚入库的文本引用——回调应尽快返回,不要阻塞监听线程（内部持有 clipboard
/// 消息循环）。跨 send 边界用 `Fn + Send + Sync`。
pub type ChangeHook = Box<dyn Fn(&str) + Send + Sync + 'static>;
static CHANGE_HOOK: OnceLock<ChangeHook> = OnceLock::new();

/// 剪贴板最后一次文本变化的真实时间戳（hook 触发前记录）。
///
/// 供 `context::collect()` 使用——避免 Clipboard 的 `captured_at` 总是 `Instant::now()`
/// （invoke 瞬间），导致与 Selection 的真实采集时间戳比较无意义。
static LAST_CHANGED_AT: OnceLock<RwLock<Option<Instant>>> = OnceLock::new();

/// 取剪贴板最后一次文本变化的时间戳。
///
/// 返回 `None` 表示自进程启动以来剪贴板从未变化过（或 hook 未触发过）。
pub fn last_changed_at() -> Option<Instant> {
    LAST_CHANGED_AT.get().and_then(|lock| *lock.read().unwrap())
}

/// 启动剪贴板监听（幂等）。监听线程持有 pool + cfg，WM_CLIPBOARDUPDATE 时存。
/// 仿 selection：监听窗口一旦创建不卸，关闭态靠 ACTIVE 短路（跨线程卸载不安全）。
pub fn start_listener(pool: SqlitePool, cache_pool: SqlitePool, cfg: ClipboardConfig) {
    let _ = STATE.set(State {
        pool,
        cache_pool,
        blacklist: RwLock::new(cfg.blacklist_keywords.clone()),
        max_items: AtomicU32::new(cfg.max_items),
        max_image_items: AtomicU32::new(cfg.max_image_items),
        capture_images: AtomicBool::new(cfg.capture_images),
        max_file_items: AtomicU32::new(cfg.max_file_items),
        capture_files: AtomicBool::new(cfg.capture_files),
    });
    ACTIVE.store(cfg.enabled, Ordering::Relaxed);
    #[cfg(target_os = "windows")]
    {
        static STARTED: OnceLock<()> = OnceLock::new();
        STARTED.get_or_init(windows::start_watcher_thread);
    }
    tracing::debug!(enabled = cfg.enabled, "剪贴板监听已就绪");
}

/// 热切换开关（0.8.7 起 `update_clipboard_enabled` 会调它做真热切）。
pub fn set_active(active: bool) {
    let changed = ACTIVE.swap(active, Ordering::Relaxed) != active;
    if changed && let Ok(mut pending) = SELF_WRITE.lock() {
        pending.marks.clear();
    }
    tracing::debug!(active, "剪贴板监听 active 切换");
}

/// 热更新监听器运行时配置。监听窗口和数据库连接保持不变。
pub fn update_runtime_config(cfg: &ClipboardConfig) {
    if let Some(s) = STATE.get() {
        *s.blacklist.write().unwrap() = cfg.blacklist_keywords.clone();
        s.max_items.store(cfg.max_items, Ordering::Relaxed);
        s.max_image_items
            .store(cfg.max_image_items, Ordering::Relaxed);
        s.capture_images
            .store(cfg.capture_images, Ordering::Relaxed);
        s.max_file_items.store(cfg.max_file_items, Ordering::Relaxed);
        s.capture_files.store(cfg.capture_files, Ordering::Relaxed);
    }
    set_active(cfg.enabled);
    tracing::debug!(
        enabled = cfg.enabled,
        max_items = cfg.max_items,
        max_image_items = cfg.max_image_items,
        capture_images = cfg.capture_images,
        max_file_items = cfg.max_file_items,
        capture_files = cfg.capture_files,
        blacklist_count = cfg.blacklist_keywords.len(),
        "剪贴板监听运行时配置已热更新"
    );
}

#[cfg(target_os = "windows")]
pub(super) fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

#[cfg(target_os = "windows")]
pub(super) fn state() -> Option<&'static State> {
    STATE.get()
}

/// 注册剪贴板文本变化的观察者回调（0.9.2.1，一次性，OnceLock 兜底避免重复注册）。
///
/// **调用时机**：`main.rs::setup` 里在 SearchService 已构造 + AppHandle 可用后调用。
/// 回调闭包需自行 clone `Arc<SearchService>` 并持有 `AppHandle`。
///
/// **重复调用**：静默忽略（OnceLock 语义）；测试场景先 `hook` 后 `start_listener` 也 OK。
pub fn set_change_hook(hook: ChangeHook) {
    if CHANGE_HOOK.set(hook).is_err() {
        tracing::debug!("剪贴板 change hook 已注册过,忽略后续注册");
    }
}

/// 内部触发（windows.rs 调用）——非空文本 + 已入库策略后触发一次。
///
/// 在调用 hook 前先记录 `LAST_CHANGED_AT`，确保 `context::collect()` 读到的
/// Clipboard `captured_at` 是"剪贴板真正变化的瞬间"，而非 invoke 的 `Instant::now()`。
#[cfg(target_os = "windows")]
pub(super) fn notify_change(text: &str) {
    // 先记录时间戳（hook 可能触发 update_clipboard_text → upsert_text，
    // 但 collect() 用的是本时间戳而非 upsert 的 Instant::now()）
    let now = Instant::now();
    *LAST_CHANGED_AT
        .get_or_init(|| RwLock::new(None))
        .write()
        .unwrap() = Some(now);
    if let Some(hook) = CHANGE_HOOK.get() {
        hook(text);
    }
}

/// 把 **PNG 字节**解码为 BGRA 后写入剪贴板（0.11.7）—— 打标外壳。
///
/// 前端合成 PNG（裁剪区 + 标注）后通过 command 传给后端，后端解码为 BGRA
/// 再走 `write_bgra_to_clipboard_raw` 写入 CF_DIB。相比直接传 BGRA 多一次解码 + swap
/// 开销，但避免了前端传 BGRA 的 IPC 大 payload（PNG 压缩后小 5-10x）。
///
/// 解码 PNG 为 top-down BGRA（与 `write_bgra_to_clipboard` 输入契约一致）。
///
/// 各颜色类型统一转 BGRA：Rgba 原地 swap R↔B；Rgb/Grayscale 补不透明 alpha。
/// 不支持的类型返回 Err。
#[cfg(target_os = "windows")]
fn decode_png_to_bgra(png_data: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    use png::ColorType;

    let decoder = png::Decoder::new(std::io::Cursor::new(png_data));
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("PNG 读取失败: {e}"))?;
    let (w, h) = (reader.info().width, reader.info().height);
    let color_type = reader.info().color_type;
    tracing::debug!(w, h, ?color_type, "PNG header");

    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("PNG 解码失败: {e}"))?;
    buf.truncate(info.buffer_size());

    let bgra = match info.color_type {
        ColorType::Rgba => {
            crate::platform::screenshot::swap_rgba_bgra_in_place(&mut buf);
            buf
        }
        ColorType::Rgb => buf
            .chunks_exact(3)
            .flat_map(|chunk| [chunk[2], chunk[1], chunk[0], 255])
            .collect(),
        ColorType::GrayscaleAlpha => buf
            .chunks_exact(2)
            .flat_map(|chunk| [chunk[0], chunk[0], chunk[0], chunk[1]])
            .collect(),
        ColorType::Grayscale => buf
            .iter()
            .flat_map(|gray| [*gray, *gray, *gray, 255])
            .collect(),
        other => {
            return Err(format!(
                "不支持的 PNG 颜色类型: {other:?}，期望 RGBA/RGB/Grayscale/GrayscaleAlpha"
            ));
        }
    };
    Ok((bgra, w, h))
}

/// 解码完成后再打自写标记并调用 raw，避免大图解码耗尽标记 TTL；
/// 不经过 `write_bgra_to_clipboard` 外壳，避免重复打标。
#[cfg(target_os = "windows")]
pub fn write_png_to_clipboard(
    png_data: &[u8],
    label: &str,
    skip_persist: bool,
) -> Result<(), String> {
    tracing::debug!(bytes = png_data.len(), "write_png_to_clipboard: 开始解码");
    let (bgra, w, h) = decode_png_to_bgra(png_data)?;
    tracing::info!(
        w,
        h,
        png_bytes = png_data.len(),
        "write_png_to_clipboard: RGBA→BGRA→CF_DIB"
    );
    with_self_write_mark(label, skip_persist, || {
        windows::write_bgra_to_clipboard_raw(&bgra, w, h)
    })
}

/// 计算 PNG 的像素指纹（0.29.7 贴图保存入库分流）。
///
/// 解码为像素后用**入库同款编码器**（`windows::bgra_to_png`，png crate 确定性
/// 编码）重编码再取 sha256——同一像素内容无论 PNG 字节如何重编码（前端 canvas
/// 重编码等），指纹都与监听器入库路径（`decode_dib → bgra_to_png →
/// compute_sha256`）产生的哈希一致，可跨编码命中库中记录。
/// 返回 `(bgra, width, height, sha256)`，bgra 供调用方直接写剪贴板免二次解码；
/// 解码/编码失败返回 `None`。
#[cfg(target_os = "windows")]
pub fn png_pixel_fingerprint(png_data: &[u8]) -> Option<(Vec<u8>, u32, u32, String)> {
    let (bgra, w, h) = match decode_png_to_bgra(png_data) {
        Ok(decoded) => decoded,
        Err(e) => {
            tracing::debug!(error = %e, "png_pixel_fingerprint: PNG 解码失败");
            return None;
        }
    };
    let png = windows::bgra_to_png(&bgra, w, h).ok()?;
    Some((bgra, w, h, windows::compute_sha256(&png)))
}

/// 读当前剪贴板文本（0.9.7 read_clipboard Capability）。
///
/// 返回 `Some(text)` = 文本剪贴板；`None` = 空/非文本（图片/文件列表）。
/// 含短重试（与监听器同一逻辑），读不到返回 None 不报错。
#[cfg(target_os = "windows")]
pub fn read_current_text() -> Option<String> {
    windows::read_current_text()
}

/// 读当前剪贴板图片（0.19.1 read_clipboard Capability 图片分支）。
///
/// 返回 `Some(png_bytes)` = 图片剪贴板（PNG 字节）；`None` = 空/非图片。
/// 含短重试（与 `read_current_text` 同一逻辑）。
#[cfg(target_os = "windows")]
pub fn read_current_image() -> Option<Vec<u8>> {
    windows::read_current_image()
}

/// 把文本写入系统剪贴板（CF_UNICODETEXT 格式）—— 打标外壳。
///
/// 内部先 `mark_self_write(label, skip_persist)`，再调 `write_text_to_clipboard_raw`。
/// 0.25.27：成功后追加记录内容指纹（标记错位时的兜底识别，见模块注释）。
#[cfg(target_os = "windows")]
pub fn write_text_to_clipboard(text: &str, label: &str, skip_persist: bool) -> Result<(), String> {
    let result = with_self_write_mark(label, skip_persist, || {
        windows::write_text_to_clipboard_raw(text)
    });
    if result.is_ok() {
        record_self_text_fingerprint(windows::fx_hash(text), label, skip_persist);
    }
    result
}

/// 把文件路径列表写入系统剪贴板（CF_HDROP 格式，0.26.9）—— 打标外壳。
///
/// 写回按**复制语义**：不继承剪切标记或移动意图，不预检路径存在性；
/// 历史路径已失效时仍可复制，目标应用决定如何处理。
/// 成功后记录路径组合指纹（join 指纹，标记错位时防迟到事件重复入库）。
#[cfg(target_os = "windows")]
pub fn write_file_list_to_clipboard(
    paths: &[String],
    label: &str,
    skip_persist: bool,
) -> Result<(), String> {
    let fingerprint_input = paths.join("\n");
    let result = with_self_write_mark(label, skip_persist, || {
        windows::write_file_list_raw(paths)
    });
    if result.is_ok() {
        record_self_text_fingerprint(
            windows::fx_hash(&fingerprint_input),
            label,
            skip_persist,
        );
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_self_writes_is_fifo() {
        let mut pending = PendingSelfWrites::default();
        pending.push(mark(1, "first", false, Instant::now()));
        pending.push(mark(2, "second", true, Instant::now()));
        assert_eq!(pending.take().map(|item| item.label), Some("first".into()));
        assert_eq!(pending.take().map(|item| item.label), Some("second".into()));
    }

    #[test]
    fn pending_self_writes_can_cancel_specific_mark() {
        let mut pending = PendingSelfWrites::default();
        pending.push(mark(1, "first", false, Instant::now()));
        pending.push(mark(2, "failed", false, Instant::now()));
        pending.push(mark(3, "third", false, Instant::now()));
        pending.cancel(2);
        assert_eq!(pending.take().map(|item| item.id), Some(1));
        assert_eq!(pending.take().map(|item| item.id), Some(3));
    }

    #[test]
    fn pending_self_writes_discards_expired_prefix() {
        let mut pending = PendingSelfWrites::default();
        pending.push(mark(
            1,
            "expired",
            false,
            Instant::now() - Duration::from_secs(2),
        ));
        pending.push(mark(2, "current", true, Instant::now()));
        let current = pending.take().expect("current mark");
        assert_eq!(current.id, 2);
        assert!(current.skip_persist);
    }

    fn mark(id: u64, label: &str, skip_persist: bool, timestamp: Instant) -> SelfWriteMark {
        SelfWriteMark {
            id,
            label: label.into(),
            skip_persist,
            timestamp,
        }
    }

    #[test]
    fn label_constants_are_correct() {
        assert_eq!(SELF_LABEL_SCREENSHOT, "blink:screenshot");
        assert_eq!(SELF_LABEL_REPOST, "blink:repost");
        assert_eq!(SELF_LABEL_APP, "blink:app");
        assert_eq!(SELF_LABEL_BLINK, "blink:ai");
        assert_eq!(SELF_LABEL_EDITOR, "blink:editor");
        assert_eq!(SELF_LABEL_INJECT, "blink:inject");
    }

    // ── 0.25.27 内容指纹兜底 ────────────────────────────────────────────
    // 指纹队列是进程级 static，并行测试会互相污染——用锁串行化本组用例

    static FP_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn fingerprint_take_matches_and_consumes() {
        let _guard = FP_TEST_LOCK.lock().unwrap();
        record_self_text_fingerprint(100, "blink:app", true);
        record_self_text_fingerprint(200, "blink:inject", true);
        // 命中返回标签与 skip 语义，并消费（第二次同 hash 不再命中）
        assert_eq!(
            take_self_text_fingerprint(100),
            Some(("blink:app".into(), true))
        );
        assert_eq!(take_self_text_fingerprint(100), None, "命中即消费");
        assert_eq!(
            take_self_text_fingerprint(200),
            Some(("blink:inject".into(), true))
        );
    }

    #[test]
    fn fingerprint_ignores_unknown_hash() {
        let _guard = FP_TEST_LOCK.lock().unwrap();
        record_self_text_fingerprint(101, "blink:app", true);
        assert_eq!(take_self_text_fingerprint(999), None, "外部内容不误命中");
        // 清理本用例指纹，避免影响其他用例
        assert!(take_self_text_fingerprint(101).is_some());
    }

    #[test]
    fn fingerprint_ttl_and_capacity_contract() {
        // 契约断言不触碰共享队列：过期清理由 take 时按 TTL 触发，
        // 容量覆盖监听事件突发
        assert_eq!(SELF_FINGERPRINT_TTL, Duration::from_millis(2000));
        assert!(MAX_SELF_FINGERPRINTS >= 8);
    }

    // ── 0.29.7 像素指纹 ─────────────────────────────────────────────────
    // 锚定核心契约：指纹与监听器入库路径（decode_dib → bgra_to_png →
    // compute_sha256）对同一像素产出同一哈希，前端重编码的 PNG 才能跨字节命中。

    #[test]
    fn pixel_fingerprint_matches_ingest_pipeline() {
        let (w, h) = (4u32, 2u32);
        let mut bgra = Vec::new();
        for y in 0..h {
            for x in 0..w {
                bgra.extend_from_slice(&[(x * 7) as u8, (y * 11) as u8, (x * 3 + y) as u8, 255]);
            }
        }
        let png = windows::bgra_to_png(&bgra, w, h).unwrap();

        let (decoded_bgra, dw, dh, sha) = png_pixel_fingerprint(&png).unwrap();
        assert_eq!((dw, dh), (w, h));
        assert_eq!(decoded_bgra, bgra, "解码应还原原像素");
        // 与入库路径同源：对还原像素走同款编码器 + 哈希，指纹必须一致
        let reencoded = windows::bgra_to_png(&decoded_bgra, w, h).unwrap();
        assert_eq!(windows::compute_sha256(&reencoded), sha);

        // 同一 PNG 重复计算指纹稳定（确定性编码）
        assert_eq!(png_pixel_fingerprint(&png).unwrap().3, sha);

        // 不同像素 → 不同指纹
        let mut other = bgra.clone();
        other[0] ^= 0xff;
        let other_png = windows::bgra_to_png(&other, w, h).unwrap();
        assert_ne!(png_pixel_fingerprint(&other_png).unwrap().3, sha);
    }

    #[test]
    fn pixel_fingerprint_rejects_invalid_png() {
        assert!(png_pixel_fingerprint(&[0u8; 16]).is_none());
        assert!(png_pixel_fingerprint(&[]).is_none());
    }
}
