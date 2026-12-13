//! Windows 平台特定的窗口控制实现：Win32 API。

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

// ── 0.18.3：便签 N+1 预热机制 ──────────────────────────
//
// 后台始终保留一个已加载 Tiptap bundle 的 WebView2 备用窗口。
// 被借用后立即创建新的；借出的窗口独立运行，关闭时正常 trash + 回收/销毁。
//
// 三个全局状态：
// - SPARE_SEQ：自增序号，为每个 spare 生成唯一 label（sticky-spare-{N}）
// - AVAILABLE_SPARE：当前空闲 spare 的 label（None = 无可用，需等待创建）
// - SPARE_BORROW：已借出 spare 的 label → sticky_id 映射

static SPARE_SEQ: AtomicU64 = AtomicU64::new(0);
static STICKY_SPARE_BUILDING: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn sticky_spare_building() -> &'static Mutex<Option<String>> {
    STICKY_SPARE_BUILDING.get_or_init(|| Mutex::new(None))
}

static AVAILABLE_SPARE: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn available_spare() -> &'static Mutex<Option<String>> {
    AVAILABLE_SPARE.get_or_init(|| Mutex::new(None))
}

static SPARE_BORROW: OnceLock<Mutex<std::collections::HashMap<String, String>>> = OnceLock::new();

fn spare_borrow() -> &'static Mutex<std::collections::HashMap<String, String>> {
    SPARE_BORROW.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

// ── 多 Pin N+1 预热机制（镜像便签 N+1 架构）──────────────────
//
// 支持同时 pin 多张图片。后台始终保留一个已加载 pin.html 的 WebView2 备用窗口。
// 被借用后立即创建新的；借出的窗口独立运行，关闭时回收/销毁。
//
// - PIN_SEQ：自增序号，为每个 spare 生成唯一 label（pin-spare-{N}）
// - AVAILABLE_PIN_SPARE：当前空闲 spare 的 label（None = 无可用）
// - PIN_SPARE_BORROW：已借出 spare 的 label → "pin" 固定值映射（pin 无持久化 id）
// - last_pin：普通贴图的最近一次窗口与会话，供截图翻译回填

static PIN_SEQ: AtomicU64 = AtomicU64::new(0);
static PIN_SPARE_BUILDING: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn pin_spare_building() -> &'static Mutex<Option<String>> {
    PIN_SPARE_BUILDING.get_or_init(|| Mutex::new(None))
}

static AVAILABLE_PIN_SPARE: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn available_pin_spare() -> &'static Mutex<Option<String>> {
    AVAILABLE_PIN_SPARE.get_or_init(|| Mutex::new(None))
}

static PIN_SPARE_BORROW: OnceLock<Mutex<std::collections::HashMap<String, String>>> =
    OnceLock::new();

fn pin_spare_borrow() -> &'static Mutex<std::collections::HashMap<String, String>> {
    PIN_SPARE_BORROW.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn last_pin() -> &'static Mutex<Option<(String, u64)>> {
    static LAST: OnceLock<Mutex<Option<(String, u64)>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(None))
}

// 0.20.x：pin 来源打开编辑器时被临时降级的 pin 窗口 label。
// 编辑器是 always_on_top 截图 overlay 复用窗、但被 cancel_topmost 取消置顶（用户要参考
// 其它窗口）；而 pin 窗口是置顶的，会盖住编辑器。编辑期间把该 pin 临时降级，
// 编辑会话结束（hide_image_editor_window）时恢复置顶。
static EDITOR_DEMOTED_PIN_LABEL: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn editor_demoted_pin_label() -> &'static Mutex<Option<String>> {
    EDITOR_DEMOTED_PIN_LABEL.get_or_init(|| Mutex::new(None))
}

// ── 0.19.14：pin 图片进程内 registry ──────────────────────
//
// pin 窗口通过 `blink-pin:///{seq}` 自定义协议拉取 PNG bytes，
// 替代 base64 data URL（7.2MB PNG → 9.6MB base64 → WebView 解析阻塞）。
// 每次 store 返回递增 seq，URL 不同 → 浏览器不缓存，refresh 也能刷新。
//
// 0.20.4：增加 PIN_LABEL_TO_SEQ 映射，使 pin 窗口 label → image seq
// 可查（编辑器从 pin 窗口进入时需要按 label 找到对应图片）。
static PIN_IMAGE_SEQ: AtomicU64 = AtomicU64::new(0);
static PIN_IMAGE_REGISTRY: OnceLock<Mutex<std::collections::HashMap<u64, PinImage>>> =
    OnceLock::new();

#[derive(Clone)]
pub struct PinSnapshot {
    pub session: u64,
    pub version: u64,
    pub image: PinImage,
}

fn active_pins() -> &'static Mutex<std::collections::HashMap<String, PinSnapshot>> {
    static ACTIVE: OnceLock<Mutex<std::collections::HashMap<String, PinSnapshot>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// P6：pin 图片存储格式——PNG（有标注路径）或 raw BGRA（快路径）。
/// 快路径存 raw BGRA，协议 handler 按需 lazy 编码 PNG，
/// `screenshot_pin_region` 不再阻塞等 encode_png 完成。
#[derive(Clone)]
pub enum PinImage {
    Png(Arc<Vec<u8>>),
    Bgra(Arc<Vec<u8>>, u32, u32),
}

/// 贴图窗口打开时与「翻译」有关的意图（0.31.5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinTranslate {
    /// 普通贴出：不显示指示器。
    None,
    /// 只显示「翻译中」指示器：翻译由别的窗口做（截图「翻译并钉图」），完成后原地
    /// 刷新并收起指示器。
    Indicator,
    /// 以翻译贴图打开：显示指示器，并由贴图窗口在图片就绪后自己执行翻译覆盖。
    /// 意图随图片版本交给窗口的同一次初始化，不事后另行投递——冷建窗时全局页面
    /// 就绪回调可能先于窗口自己的初始化执行，事后投递的请求会被初始化里的会话
    /// 重置清掉，窗口就一直停在「翻译中」。
    AutoTranslate,
}

fn pin_image_registry() -> &'static Mutex<std::collections::HashMap<u64, PinImage>> {
    PIN_IMAGE_REGISTRY.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 把图片存入进程内 registry，返回递增 seq 供 `blink-pin:///{seq}` URL 使用。
///
/// registry 保留最近 8 个版本。仍打开的窗口另外持有当前版本。
pub fn store_pin_image(image: PinImage) -> u64 {
    let seq = PIN_IMAGE_SEQ.fetch_add(1, Ordering::SeqCst);
    let mut reg = pin_image_registry().lock().unwrap();
    reg.insert(seq, image);
    while reg.len() > 8 {
        let oldest = *reg.keys().min().unwrap();
        reg.remove(&oldest);
        // PNG 编码缓存与 registry 淘汰同步
        pin_png_cache().lock().unwrap().remove(&oldest);
    }
    seq
}

/// 按 seq 取 pin 图片（供 `blink-pin://` 协议 handler 调用）。
pub fn get_pin_image(seq: u64) -> Option<PinImage> {
    let recent = pin_image_registry().lock().unwrap().get(&seq).cloned();
    recent.or_else(|| {
        active_pins().lock().unwrap().values()
            .find(|pin| pin.version == seq)
            .map(|pin| pin.image.clone())
    })
}

/// 已编码 PNG 缓存（seq → bytes）。
///
/// P6 快路径存 raw BGRA，首次编码后按 seq 缓存，之后零编码成本。
/// 淘汰与 `pin_image_registry` 同步（见 `store_pin_image`）。
static PIN_PNG_CACHE: OnceLock<Mutex<std::collections::HashMap<u64, Arc<Vec<u8>>>>> =
    OnceLock::new();

fn pin_png_cache() -> &'static Mutex<std::collections::HashMap<u64, Arc<Vec<u8>>>> {
    PIN_PNG_CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn cache_pin_png(seq: u64, png: &Arc<Vec<u8>>) {
    let mut cache = pin_png_cache().lock().unwrap();
    cache.insert(seq, Arc::clone(png));
    if cache.len() > 8 && let Some(oldest) = cache.keys().min().copied() {
        cache.remove(&oldest);
    }
}

/// 全局编码锁：并发协议请求命中未编码图片时只编码一次（单飞）。
static PIN_PNG_ENCODE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// 按 seq 取 PNG bytes（Bgra 条目懒编码并缓存）。
///
/// 供 `blink-pin` 协议 handler 使用——调用方须放在阻塞线程池，编码大图可达
/// 上百毫秒。命中缓存零成本；未命中加全局锁双检，同一 seq 只编码一次。
pub fn get_pin_image_png(seq: u64) -> Option<Arc<Vec<u8>>> {
    if let Some(png) = pin_png_cache().lock().unwrap().get(&seq) {
        return Some(Arc::clone(png));
    }
    let _guard = PIN_PNG_ENCODE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap();
    // 双检：等锁期间可能已被并发方编码
    if let Some(png) = pin_png_cache().lock().unwrap().get(&seq) {
        return Some(Arc::clone(png));
    }
    match get_pin_image(seq)? {
        PinImage::Png(arc) => {
            cache_pin_png(seq, &arc);
            Some(arc)
        }
        PinImage::Bgra(arc, w, h) => {
            match crate::platform::screenshot::encode_png(&arc, w, h) {
                Ok(png) => {
                    tracing::debug!(seq, w, h, "blink-pin: PNG 编码完成并缓存");
                    let png = Arc::new(png);
                    cache_pin_png(seq, &png);
                    Some(png)
                }
                Err(e) => {
                    tracing::error!(seq, error = %e, "blink-pin: PNG 编码失败");
                    None
                }
            }
        }
    }
}

#[cfg(test)]
mod tests_pin_png_cache {
    use super::*;

    /// Bgra 条目懒编码并缓存：两次取回命中同一 Arc（零重复编码），PNG 尺寸与原图一致。
    #[test]
    fn active_pin_keeps_current_image_after_recent_cache_eviction() {
        let image = PinImage::Png(Arc::new(vec![1, 2, 3]));
        let seq = store_pin_image(image.clone());
        let label = "pin-cache-test";
        active_pins().lock().unwrap().insert(label.into(), PinSnapshot {
            session: seq, version: seq, image,
        });
        pin_image_registry().lock().unwrap().remove(&seq);
        let pixels = get_pin_image_png(seq).unwrap();
        assert_eq!(&*pixels, &[1, 2, 3]);
        assert!(get_pin_snapshot(label).is_some());
        active_pins().lock().unwrap().remove(label);
        pin_png_cache().lock().unwrap().remove(&seq);
        assert!(get_pin_image_png(seq).is_none());
    }

    #[test]
    fn bgra_lazy_encode_cached() {
        let bgra = vec![255u8, 0, 0, 255]; // 1×1 不透明 BGRA
        let seq = store_pin_image(PinImage::Bgra(Arc::new(bgra), 1, 1));

        let png1 = get_pin_image_png(seq).expect("编码应成功");
        let png2 = get_pin_image_png(seq).expect("二次取回应命中缓存");
        assert!(Arc::ptr_eq(&png1, &png2), "两次取回应命中同一缓存条目");
        let (w, h) = crate::platform::screenshot::parse_png_size(&png1).unwrap();
        assert_eq!((w, h), (1, 1));

        // 测试进程共享全局 registry/cache，清理避免干扰其他测试
        pin_image_registry().lock().unwrap().remove(&seq);
        pin_png_cache().lock().unwrap().remove(&seq);
    }

    /// Png 条目直接缓存原图 Arc，不重复编码。
    #[test]
    fn png_entry_cached_directly() {
        let png = vec![1u8, 2, 3]; // P6: Png 条目不再校验内容，原样透传
        let seq = store_pin_image(PinImage::Png(Arc::new(png)));

        let got = get_pin_image_png(seq).expect("Png 条目应直接返回");
        assert_eq!(&*got, &[1u8, 2, 3]);

        pin_image_registry().lock().unwrap().remove(&seq);
        pin_png_cache().lock().unwrap().remove(&seq);
    }
}

/// 取得活动贴图的自有快照，窗口关闭后调用方仍可使用。
pub fn get_pin_snapshot(label: &str) -> Option<PinSnapshot> {
    active_pins().lock().unwrap().get(label).cloned()
}

use crate::event_names::EventNames;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, WebviewWindow};
use tokio::time::sleep;
use windows::Win32::Foundation::{
    GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, SetLastError, WIN32_ERROR, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAK, DWMWA_WINDOW_CORNER_PREFERENCE, DwmExtendFrameIntoClientArea, DwmFlush,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromPoint,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GW_CHILD, GWL_STYLE, GWLP_WNDPROC, GetClientRect,
    GetCursorPos, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, HWND_TOP, IsIconic, IsWindowVisible, PostMessageW,
    SET_WINDOW_POS_FLAGS, SIZE_RESTORED, SW_HIDE, SW_RESTORE, SW_SHOWNOACTIVATE,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_APP, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_MOVE,
    WM_SIZE, WNDPROC, WS_CAPTION, WS_THICKFRAME,
};

const ST_HIDDEN: u8 = 0;
const ST_VISIBLE: u8 = 1;

/// 默认 grace period。
const DEFAULT_GRACE_MS: u64 = 500;

// ── 0.18.3：窗口尺寸单一数据源 ──────────────────────────
//
// 每个窗口的默认尺寸 / 最小尺寸集中定义在此处，show 函数和 preheat 函数
// 统一引用，消除"散弹式修改"——改一处即同步生效。
//
// 便签窗口尺寸另有 `sticky::DEFAULT_WIDTH` / `DEFAULT_HEIGHT`（用于 DB
// 新建便签的初始 width/height），`create_sticky_spare` 应引用这两个常量
// 而非硬编码。

/// Chat 窗口
const CHAT_W: f64 = 900.0;
const CHAT_H: f64 = 680.0;
const CHAT_MIN_W: f64 = 560.0;
const CHAT_MIN_H: f64 = 420.0;

/// 内容编辑器窗口
///
/// 0.23.7：高度 560 -> 660。顶部区域整合为单行 header 后，正文需要更舒适的可视
/// 高度（640-680 区间），避免工具栏 + 正文 + footer 在小窗下正文过窄。
const EDITOR_W: f64 = 720.0;
const EDITOR_H: f64 = 660.0;
const EDITOR_MIN_W: f64 = 400.0;
const EDITOR_MIN_H: f64 = 300.0;

/// 便签管理窗口
const MANAGER_W: f64 = 560.0;
const MANAGER_H: f64 = 640.0;
const MANAGER_MIN_W: f64 = 360.0;
const MANAGER_MIN_H: f64 = 400.0;

/// 设置窗口
const SETTINGS_W: f64 = 960.0;
const SETTINGS_H: f64 = 800.0;
const SETTINGS_MIN_W: f64 = 760.0;
const SETTINGS_MIN_H: f64 = 520.0;

/// 便签窗口最小尺寸
const STICKY_MIN_W: f64 = 120.0;
const STICKY_MIN_H: f64 = 80.0;

/// 语音浮层窗口——g2 hold 默认尺寸。
///
/// editor 连续听写模式由前端经 `resize_voice_overlay(height, width)` 改为更宽的
/// 稳定尺寸（约 304x208）；创建/复用时的初始尺寸仍是本常量。
pub const VOICE_W: f64 = 260.0;
const VOICE_H: f64 = 140.0;

/// 唤起时的基准逻辑尺寸——用来在跨 DPI 屏定位时算出目标屏上的物理尺寸。
/// 与前端 `syncWindowSize()` 首帧一致（宽 700 / 高 65 含 CSS padding），
/// 避免"定位算 60、前端 resize 到 65"导致的 5px 视觉抖动。
pub(super) const BASE_W_LOGICAL: f64 = 700.0;
pub(super) const BASE_H_LOGICAL: f64 = 65.0;

static STATE: AtomicU8 = AtomicU8::new(ST_HIDDEN);
static START: OnceLock<Instant> = OnceLock::new();
static INVOKE_AT: AtomicU64 = AtomicU64::new(0);
static GRACE_MS: AtomicU64 = AtomicU64::new(DEFAULT_GRACE_MS);
/// 主窗口 visibility transition 计数器（window 模块拥有，每次成功 transition 递增）。
/// 通知 hotkey 输入状态机时携带，旧 revision 被 reduce_window_changed 丢弃。
static WINDOW_REVISION: AtomicU64 = AtomicU64::new(0);
/// Blink 主窗口抢焦点前的外部前台窗口，截图/chord 后续需要恢复或驱动原应用时使用。
static LAST_EXTERNAL_HWND: AtomicIsize = AtomicIsize::new(0);

/// 0.16.11：应用退出标志。
///
/// 在 `RunEvent::Exit` 时设为 true，便签窗口的 `CloseRequested` handler 据此区分
/// 「用户关闭单条便签」与「应用整体退出」——退出时不把 visible 改成 false，
/// 只隐藏窗口，保证下次启动按原 visible 状态恢复。
static IS_APP_EXITING: AtomicBool = AtomicBool::new(false);

/// 应用是否正在退出（0.28.2 起供插件窗口等 app 层关闭拦截读取）。
pub fn is_app_exiting() -> bool {
    IS_APP_EXITING.load(Ordering::SeqCst)
}

/// 0.17.6: 主窗口 AI 活跃标志。
///
/// 主窗口 AI（AiMode）激活时设为 true，watchdog 据此跳过失焦隐藏，
/// 防止 AI 生成过程中窗口被意外隐藏。Done/Error/abort 时设回 false。
static MAIN_WINDOW_AI_ACTIVE: AtomicBool = AtomicBool::new(false);

/// 0.20.4: 图片编辑器活跃标志。
///
/// 图片编辑器（chord-screenshot 窗口 image-editor-mode）激活时设为 true，
/// watchdog 据此跳过 screenshot overlay 失焦隐藏——防止主窗口关闭导致
/// 编辑器被误关。编辑器关闭（cancel/copy/pin/save）时设回 false。
static IMAGE_EDITOR_ACTIVE: AtomicBool = AtomicBool::new(false);

/// 0.28.23：录制叠层模式标志。
///
/// GIF/MP4 录制期间 chord-screenshot overlay 不隐藏，而是转为透明叠层
/// （静态截图层隐藏、保留统一浮栏与实时涂画层，桌面持续可见/可操作）。
/// 用户点击被录应用时前台必然离开本进程，watchdog 据此跳过 overlay 失焦
/// 隐藏；录制停止/取消时清除并走正常隐藏链。
static OVERLAY_RECORD_ACTIVE: AtomicBool = AtomicBool::new(false);

// ── 0.19：chat prefill 暂存（infra 层，带 revision） ──────────────────────
//
// show_chat_window 先 set_chat_prefill(data) 拿到 revision R，再 emit {R, ...data}。
// 前端两条路径：
//   冷启动：await listen → take_chat_prefill() 拉取 {R, data}（take 清空 pending）
//   热窗口：listener 已在线 → 收到事件 → ack_chat_prefill(R) 清空 pending
// revision 防止旧事件的 ack 误删较新的 pending。
// build/show 失败时 clear_chat_prefill(R) 回滚。
// 0.27.9：载荷从纯文本扩展为「正文 + 附件 + 新建会话」草稿事务（§8.2）。

/// chat prefill 附件 wire 投影（0.27.9 §8.2——与 ChatAttachmentInput 同形；
/// infra 不依赖 domain 类型，独立定义）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPrefillAttachment {
    /// audio | text_file | image（封闭值由签发方保证）。
    pub kind: String,
    pub r#ref: String,
    pub display: String,
}

/// chat prefill 载荷（0.27.9：正文 + 附件 + 新建会话标志的事务化草稿）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPrefillData {
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ChatPrefillAttachment>,
    pub new_conversation: bool,
}

impl ChatPrefillData {
    /// 无可交付内容（正文与附件均空）——不写 pending、不 emit。
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.attachments.is_empty()
    }
}

struct ChatPrefill {
    revision: u64,
    data: ChatPrefillData,
}

static CHAT_PREFILL_STATE: OnceLock<Mutex<Option<ChatPrefill>>> = OnceLock::new();
static CHAT_PREFILL_REV: AtomicU64 = AtomicU64::new(0);

fn chat_prefill_state() -> &'static Mutex<Option<ChatPrefill>> {
    CHAT_PREFILL_STATE.get_or_init(|| Mutex::new(None))
}

/// 写入 prefill，返回本次 revision（用于后续 ack/clear/rollback）。
pub fn set_chat_prefill(data: ChatPrefillData) -> u64 {
    let revision = CHAT_PREFILL_REV.fetch_add(1, Ordering::SeqCst) + 1;
    let mut guard = chat_prefill_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *guard = Some(ChatPrefill { revision, data });
    revision
}

/// 拉取 pending（冷启动路径），成功消费后显式 ack 才清空。
/// 返回 (revision, data) 或 None。
pub fn take_chat_prefill() -> Option<(u64, ChatPrefillData)> {
    let guard = chat_prefill_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard.as_ref().map(|p| (p.revision, p.data.clone()))
}

/// 按 revision 清除 pending（热窗口 event 路径）。
/// 仅当当前 pending 的 revision 匹配时才清空，防止旧事件误删新 pending。
pub fn ack_chat_prefill(revision: u64) {
    let mut guard = chat_prefill_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(ref p) = *guard
        && p.revision == revision
    {
        *guard = None;
    }
}

/// 按 revision 回滚 pending（build/show 失败时调用）。
/// 与 ack 相同语义：仅清除匹配 revision 的 pending。
pub fn clear_chat_prefill(revision: u64) {
    ack_chat_prefill(revision);
}

// ── 0.19：按 label 串行化窗口创建（single-flight） ──────────────────────────
//
// 预热和用户唤起可能并发创建同一 label 的窗口（如 chat），Tauri 不容忍
// duplicate label。用 per-label Mutex 串行化"检查 + build"，配合二次检查
// 消除竞态。锁只覆盖创建，不覆盖 show/focus/emit。
//
// 设计要点：
// - 无竞争快速路径：先不加锁检查 get_webview_window，命中直接返回。
// - 加锁后二次检查：等待期间可能已被并发路径创建。
// - build 失败后再查一次：防御 Tauri 注册与 build 返回的边界竞态。
// - 锁中毒时恢复（into_inner），避免一次 panic 永久破坏入口。

type WindowCreateLock = std::sync::Arc<std::sync::Mutex<()>>;

static WINDOW_CREATE_LOCKS: OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, WindowCreateLock>>,
> = OnceLock::new();

/// 固定 label WebView 的页面加载状态与待激活动作。
///
/// Tauri 在 `build()` 返回后便能通过 `get_webview_window()` 取到窗口壳，但页面模块
/// 可能仍未执行完成。依赖前端函数的窗口必须把初始化动作交给此门禁：页面 Ready 前
/// 只保留最新动作，Ready 后再执行，避免向半初始化 WebView `eval`。
type WindowReadyAction = Box<dyn FnOnce(WebviewWindow) -> Result<(), String> + Send + 'static>;

struct PendingWindowReadyAction {
    revision: u64,
    action: WindowReadyAction,
}

#[derive(Default)]
struct WindowReadyState {
    page_ready: bool,
    activation_revision: u64,
    pending: Option<PendingWindowReadyAction>,
}

const WINDOW_READY_TIMEOUT_MS: u64 = 5_000;

static WINDOW_READY_STATES: OnceLock<Mutex<std::collections::HashMap<String, WindowReadyState>>> =
    OnceLock::new();

fn window_ready_states() -> &'static Mutex<std::collections::HashMap<String, WindowReadyState>> {
    WINDOW_READY_STATES.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 全局 page-load Started / 建窗前调用：窗口壳存在不再等同于页面 Ready。
pub fn mark_window_page_loading(label: &str) {
    let mut states = window_ready_states()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    states.entry(label.to_string()).or_default().page_ready = false;
    tracing::trace!(label, "window lifecycle: Building");
}

/// 全局 page-load Finished 调用：发布 Ready，并执行预热期间积压的最新激活动作。
pub fn mark_window_page_ready(app: &AppHandle, label: &str) {
    let Some(window) = app.get_webview_window(label) else {
        mark_window_build_failed(label);
        tracing::warn!(label, "window lifecycle: page load Finished 时窗口已不存在");
        return;
    };
    let label = label.to_string();
    let pending = {
        let mut states = window_ready_states()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let state = states.entry(label.clone()).or_default();
        state.page_ready = true;
        state.pending.take()
    };

    tracing::debug!(
        label,
        pending = pending.is_some(),
        "window lifecycle: Ready"
    );
    if let Some(pending) = pending {
        // hide/cancel 或更新的唤起可能在 Finished 回调期间使旧动作过期。
        let still_current = window_ready_states()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&label)
            .is_some_and(|state| state.page_ready && state.activation_revision == pending.revision);
        if !still_current {
            tracing::debug!(
                label,
                revision = pending.revision,
                "window lifecycle: 丢弃过期激活动作"
            );
            return;
        }
        if let Err(error) = (pending.action)(window) {
            tracing::error!(label, %error, "window lifecycle: Ready 后激活失败");
        }
    }
}

fn mark_window_build_failed(label: &str) {
    let mut states = window_ready_states()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let cancelled = states
        .remove(label)
        .is_some_and(|state| state.pending.is_some());
    if cancelled {
        tracing::warn!(label, "window lifecycle: 建窗失败，已取消待激活动作");
    }
}

fn is_window_page_ready(label: &str) -> bool {
    window_ready_states()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(label)
        .is_some_and(|state| state.page_ready)
}

/// 页面 Ready 后执行依赖前端 JS 的初始化；Building 期间只保留最新一次动作。
///
/// 返回 `true` 表示本次同步完成，`false` 表示已排队并将在 page-load Finished 后执行。
fn activate_window_when_ready<F>(app: &AppHandle, label: &str, action: F) -> Result<bool, String>
where
    F: FnOnce(WebviewWindow) -> Result<(), String> + Send + 'static,
{
    let window = app
        .get_webview_window(label)
        .ok_or_else(|| format!("窗口 {label} 不存在"))?;
    let mut action: Option<WindowReadyAction> = Some(Box::new(action));
    let (run_now, revision) = {
        let mut states = window_ready_states()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let state = states.entry(label.to_string()).or_default();
        state.activation_revision = state.activation_revision.wrapping_add(1);
        let revision = state.activation_revision;
        if state.page_ready {
            (true, revision)
        } else {
            let replaced = state
                .pending
                .replace(PendingWindowReadyAction {
                    revision,
                    action: action.take().unwrap(),
                })
                .is_some();
            tracing::debug!(
                label,
                revision,
                replaced,
                "window lifecycle: Building，激活动作等待 Ready"
            );
            (false, revision)
        }
    };

    if run_now {
        action.take().unwrap()(window)?;
    } else {
        let label = label.to_string();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(WINDOW_READY_TIMEOUT_MS)).await;
            let timed_out = {
                let mut states = window_ready_states()
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let Some(state) = states.get_mut(&label) else {
                    return;
                };
                if state.page_ready
                    || state.pending.as_ref().map(|pending| pending.revision) != Some(revision)
                {
                    false
                } else {
                    state.pending.take();
                    state.activation_revision = state.activation_revision.wrapping_add(1);
                    true
                }
            };
            if timed_out {
                tracing::error!(
                    label,
                    revision,
                    timeout_ms = WINDOW_READY_TIMEOUT_MS,
                    "window lifecycle: 等待页面 Ready 超时，已取消激活"
                );
            }
        });
    }
    Ok(run_now)
}

/// 向就绪页面投递宿主脚本；冷建窗复用生命周期 pending 状态，禁止猜测加载延迟。
pub fn eval_when_window_ready(app: &AppHandle, label: &str, script: String) -> Result<(), String> {
    activate_window_when_ready(app, label, move |window| window.eval(&script).map_err(|e| e.to_string())).map(|_| ())
}

fn cancel_pending_window_activation(label: &str) {
    let cancelled = {
        let mut states = window_ready_states()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(state) = states.get_mut(label) else {
            return;
        };
        state.activation_revision = state.activation_revision.wrapping_add(1);
        state.pending.take().is_some()
    };
    if cancelled {
        tracing::debug!(label, "window lifecycle: 已取消等待 Ready 的激活动作");
    }
}

static PENDING_CONTEXT_MENU: OnceLock<Mutex<Option<(String, String, f64)>>> = OnceLock::new();

fn creation_lock(label: &str) -> WindowCreateLock {
    let locks = WINDOW_CREATE_LOCKS.get_or_init(|| std::sync::Mutex::new(Default::default()));
    let mut locks = locks.lock().unwrap_or_else(|e| e.into_inner());
    locks
        .entry(label.to_string())
        .or_insert_with(|| std::sync::Arc::new(std::sync::Mutex::new(())))
        .clone()
}

/// 保存首次建窗期间可能尚未有前端 listener 的右键菜单载荷：(items, theme, glass_opacity)。
pub fn set_context_menu_payload(items: String, theme: String, glass_opacity: f64) {
    let pending = PENDING_CONTEXT_MENU.get_or_init(|| Mutex::new(None));
    *pending.lock().unwrap_or_else(|error| error.into_inner()) = Some((items, theme, glass_opacity));
}

/// 前端 ready 后主动拉取，兜底预热与用户首次唤起并发时丢失 eval 的窗口。
pub fn take_context_menu_payload() -> Option<(String, String, f64)> {
    PENDING_CONTEXT_MENU
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take()
}

/// 按 label 串行化创建窗口（single-flight）。
///
/// 返回 `(window, created)`：`created=true` 表示本次调用真正创建了窗口，
/// `false` 表示复用了已存在的窗口（无论来自快速路径还是并发创建）。
///
/// `build` 闭包只覆盖窗口创建，**不**包含 show/focus/emit——这些在锁外执行，
/// 避免持有全局锁做 IO 密集操作。
///
/// 日志：等待耗时 + created 标记，便于排查热键被冷建窗堵住的场景。
///
/// 0.28.2 起开放给 app 层（插件独立窗口等动态 label 窗口复用同一 single-flight
/// 入口，spec-frontend §1.4）；静态 label 窗口的既有调用不变。
pub fn get_or_create_window<F>(
    app: &AppHandle,
    label: &str,
    build: F,
) -> Result<(WebviewWindow, bool), String>
where
    F: FnOnce() -> Result<WebviewWindow, tauri::Error>,
{
    use tauri::Manager;

    // 无竞争快速路径
    if let Some(win) = app.get_webview_window(label) {
        return Ok((win, false));
    }

    let lock = creation_lock(label);
    let t_wait = Instant::now();
    tracing::debug!(label, "window get_or_create: waiting");
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let waited_ms = t_wait.elapsed().as_millis();

    // 二次检查：等待期间可能已由并发路径创建
    if let Some(win) = app.get_webview_window(label) {
        tracing::debug!(
            label,
            waited_ms,
            created = false,
            "window get_or_create: resolved (race)"
        );
        return Ok((win, false));
    }

    mark_window_page_loading(label);
    match build() {
        Ok(win) => {
            tracing::debug!(
                label,
                waited_ms,
                created = true,
                "window get_or_create: built"
            );
            Ok((win, true))
        }
        Err(error) => {
            // 防御 Tauri 注册窗口与 build 返回之间的边界竞态
            if let Some(win) = app.get_webview_window(label) {
                tracing::debug!(
                    label,
                    waited_ms,
                    created = false,
                    "window get_or_create: build 失败但窗口已由并发路径创建，复用"
                );
                Ok((win, false))
            } else {
                mark_window_build_failed(label);
                Err(format!("创建窗口 {label} 失败: {error}"))
            }
        }
    }
}

/// 右键菜单唯一建窗入口；预热与用户首次唤起必须共用同一 label single-flight。
pub fn get_or_create_context_menu_window(
    app: &AppHandle,
    initial_url: String,
    width: f64,
    height: f64,
) -> Result<(WebviewWindow, bool), String> {
    get_or_create_window(app, "context-menu", || {
        use tauri::{WebviewUrl, WebviewWindowBuilder};
        let window = WebviewWindowBuilder::new(app, "context-menu", WebviewUrl::App(initial_url.into()))
            .title("")
            .inner_size(width, height)
            .position(0.0, 0.0)
            .decorations(false)
            // 磨砂由系统合成层画在 WebView 下方，窗口透明才能透出。系统阴影会给无装饰
            // 窗口留一圈不可见边框，客户区内缩后玻璃层与菜单内容错位，所以一并关闭。
            .transparent(true)
            .shadow(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .focused(false)
            .resizable(false)
            .visible(false)
            .build()?;
        // 预热与用户唤起都经本入口创建，事件只在这里挂一次。
        window.on_window_event(|event| match event {
            tauri::WindowEvent::Resized(_) | tauri::WindowEvent::ScaleFactorChanged { .. } => {
                super::main_glass::resize_context_menu_glass()
            }
            tauri::WindowEvent::Destroyed => super::main_glass::release_context_menu_glass(),
            _ => {}
        });
        Ok(window)
    })
}

/// 把玻璃层开关排到窗口线程执行；窗口尚未创建时跳过，显示路径会再补一次。
///
/// 右键菜单在预热后才存在，它的磨砂与主窗口共用同一组外观设置。
pub fn queue_window_glass(app: &AppHandle, label: &'static str, enabled: bool) {
    use tauri::Manager;

    let Some(window) = app.get_webview_window(label) else {
        return;
    };
    let apply: fn(HWND, bool) = match label {
        "context-menu" => super::main_glass::set_context_menu_glass,
        _ => super::main_glass::set_main_glass,
    };
    if let Err(error) = app.run_on_main_thread(move || {
        if is_app_exiting() {
            return;
        }
        match window.hwnd() {
            Ok(hwnd) => apply(HWND(hwnd.0 as _), enabled),
            Err(error) => tracing::warn!(%error, label, "获取窗口句柄以更新玻璃层失败"),
        }
    }) {
        tracing::warn!(%error, label, "提交窗口玻璃层更新失败");
    }
}

/// 程序启动以来的毫秒数（单调时钟，用于 grace period 计算）。
fn elapsed_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// 统一的 visibility transition：写 STATE + 递增 revision + 通知 hotkey 输入状态机。
///
/// 所有主窗口 visibility 写入收敛到此 helper（§3.5）。每次成功 transition 递增
/// revision 并通知 InputController，使输入状态机的 `state.window.visible` 与真实
/// 窗口同步——native chord session 据此建立/退出。
fn transition_visibility(visible: bool) -> u64 {
    let st = if visible { ST_VISIBLE } else { ST_HIDDEN };
    STATE.store(st, Ordering::SeqCst);
    let rev = WINDOW_REVISION.fetch_add(1, Ordering::SeqCst) + 1;
    crate::platform::hotkey::InputController::update_window(visible, rev);
    if !visible {
        super::main_placement::end();
    }
    rev
}

pub(super) fn main_window_revision() -> u64 {
    WINDOW_REVISION.load(Ordering::SeqCst)
}

/// 主窗口唤起 primitive（0.21.14）：定位 → show → set_focus → emit SHOWN。
///
/// **不含业务编排**：不定位 SearchService / ContextConfig 等领域服务，
/// 由 app 层 `window_orchestrator::invoke` 负责采集 + 服务更新后调用此 primitive。
///
/// 返回 `Ok(())` 表示窗口已成功显示（调用方可继续后续编排），
/// `Err` 表示窗口获取或 show 失败。
pub fn show_main_window(app: &AppHandle) -> Result<(), String> {
    show_main_window_with_placement(app, super::MainWindowPlacement::Launcher)
}

/// 普通搜索与剪贴板显式分流；剪贴板首帧使用独立布局尺寸与固定目标屏。
pub fn show_main_window_with_placement(
    app: &AppHandle,
    placement: super::MainWindowPlacement,
) -> Result<(), String> {
    let t0 = Instant::now();
    let Some(win) = app.get_webview_window("main") else {
        return Err("main 窗口不存在".into());
    };
    let t_show = Instant::now();
    let clipboard_mode = matches!(placement, super::MainWindowPlacement::Clipboard { .. });
    if let Err(error) = win.run_on_main_thread(|| {
        // 剪贴板会预摆上次的窗口高度，收到当前 DOM 测量前只绘制输入区的磨砂。
        super::main_glass::set_main_glass_height(BASE_H_LOGICAL);
    }) {
        tracing::debug!(%error, "准备主窗口磨砂裁剪失败");
    }
    let clipboard = match placement {
        super::MainWindowPlacement::Clipboard { owner_hwnd, cursor } => {
            win.hwnd().ok().and_then(|hwnd| {
                super::main_placement::prepare_clipboard(hwnd, owner_hwnd, cursor)
                    .map_err(|error| tracing::debug!(%error, "clipboard-mode: 首帧定位失败，使用普通主窗口定位"))
                    .ok()
            })
        }
        super::MainWindowPlacement::Launcher => None,
    };
    if clipboard.is_none() {
        let _ = win.set_size(tauri::LogicalSize::new(BASE_W_LOGICAL, BASE_H_LOGICAL));
        if let Some(position) = launcher_position(&win) {
            let _ = win.set_position(position);
        }
    }
    let now = elapsed_ms();
    let grace_ms = GRACE_MS.load(Ordering::SeqCst);
    INVOKE_AT.store(now, Ordering::SeqCst);
    tracing::trace!(grace_ms, "show_main_window: show + set_focus");
    // 0.19 修正：show 失败时不能写 Visible——内部状态不能在窗口根本没显示时
    // 被写成 Visible，否则输入状态机误判窗口可见、watchdog 不隐藏。
    if let Err(error) = win.show() {
        tracing::warn!(%error, "show_main_window: 主窗口 show 失败，保持 Hidden");
        return Err(format!("主窗口 show 失败: {error}"));
    }
    // show 成功后建立 Visible（§3.5）：通知输入状态机 window 已可见，
    // native chord session 据此建立。必须在 emit SHOWN 之前。
    let revision = transition_visibility(true);
    super::main_placement::begin(revision, clipboard_mode, clipboard);
    // set_focus 失败不回滚 Visible——窗口已确实可见，只是焦点没拿到。
    // 记录 warn 便于诊断；前端仍会收到 SHOWN 事件触发输入 focus。
    if let Err(error) = win.set_focus() {
        tracing::warn!(%error, "show_main_window: 主窗口显示成功但聚焦失败");
    }
    super::main_placement::emit_main_window_shown(app);
    tracing::debug!(
        target: "perf",
        show_ms = t_show.elapsed().as_millis(),
        total_ms = t0.elapsed().as_millis(),
        "[perf] show_main_window: show+focus+emit (TOTAL)"
    );
    Ok(())
}

/// 0.21.14：记录外部前台窗口 HWND（invoke 编排层在采集后调用）。
pub fn set_last_external_hwnd(hwnd: isize) {
    if hwnd != 0 {
        LAST_EXTERNAL_HWND.store(hwnd, Ordering::SeqCst);
    }
}

/// 隐藏：ESC / 看门狗 / 单实例重复启动。
/// 同时隐藏右键菜单窗口（保留窗口供下次复用）。
pub fn hide(app: &AppHandle, reason: &str) {
    let _ = hide_with_revision(app, reason);
}

/// 在 UI 线程隐藏仍属于发起代次的主窗，返回实际隐藏产生的代次。
pub fn hide_main_if_current(app: &AppHandle, revision: u64, reason: &str) -> Option<u64> {
    if main_window_revision() != revision || !is_visible() {
        return None;
    }
    hide_with_revision(app, reason)
}

fn hide_with_revision(app: &AppHandle, reason: &str) -> Option<u64> {
    let mut hidden = None;
    if let Some(win) = app.get_webview_window("main") {
        match win.hide() {
            Ok(()) => {
                tracing::debug!(reason, "hide: state -> HIDDEN");
                let revision = transition_visibility(false);
                hidden = Some(revision);
                let _ = app.emit(EventNames::HIDDEN, serde_json::json!({ "revision": revision }));
            }
            Err(error) => {
                tracing::warn!(reason, %error, "hide: 主窗口隐藏失败，保留可见状态");
            }
        }
    }
    // 主窗口隐藏时联动隐藏右键菜单（保留窗口供下次复用）
    if let Some(menu_win) = app.get_webview_window("context-menu") {
        let _ = menu_win.hide();
    }
    hidden
}

/// 窗口焦点事件：仅记录诊断，不写 Visible（§3.5）。
///
/// Focus 是观察量，不是状态写入口。窗口可见性只由 `invoke()`/`hide()` 经
/// `transition_visibility` 建立。看门狗只依据后者产生的权威 visible state。
pub fn on_focused(focused: bool) {
    let st = STATE.load(Ordering::SeqCst);
    tracing::trace!(focused, st, "on_focused");
}

/// 启用系统级圆角（Windows 11+）。Win10 不支持此 API，静默忽略。
///
/// DWMWCP_ROUND = 2，让系统 DWM 绘制圆角，与 CSS border-radius 同步，
/// 避免窗口四角露出不透明背景。
pub fn enable_rounded_corners(hwnd: HWND) {
    // DWMWA_WINDOW_CORNER_PREFERENCE = 33, DWMWCP_ROUND = 2
    let pref: u32 = 2; // DWMWCP_ROUND
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

/// 强制窗口置顶（HWND_TOPMOST）。Tauri 的 `show()` / `set_always_on_top()` 在
/// WebView2 窗口上不一定可靠恢复 z-order，直接走 Win32 更稳妥。
pub fn force_topmost(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND(-1isize as *mut _)), // HWND_TOPMOST
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// 0.20.4-fix：取消窗口的 topmost 属性，允许其他窗口覆盖。
///
/// 图片编辑器不需要像截图 overlay 那样强制置顶——用户可能需要在编辑图片时
/// 参考其他窗口内容。`HWND_NOTOPMOST` = `HWND(-2)`。
pub fn cancel_topmost(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND(-2isize as *mut _)), // HWND_NOTOPMOST
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// 0.20.x：pin 来源打开编辑器时，把该 pin 窗口临时降级（取消置顶）。
///
/// 背景：编辑器复用 always_on_top 的截图 overlay 窗口、但被 `cancel_topmost` 取消置顶
/// （用户编辑时要能参考其它窗口）；而 pin 窗口本身置顶，会盖住编辑器挡住操作。
/// 编辑期间把被编辑的 pin 降级，让位于编辑器；编辑会话结束由 `restore_demoted_pin` 恢复。
fn demote_pin_for_editor(app: &AppHandle, label: &str) {
    if let Some(win) = app.get_webview_window(label)
        && let Ok(hwnd) = win.hwnd()
    {
        cancel_topmost(HWND(hwnd.0 as _));
        *editor_demoted_pin_label().lock().unwrap() = Some(label.to_string());
        tracing::debug!(label = %label, "pin 窗口已临时降级，编辑期间让位于编辑器");
    }
}

/// 0.20.x：编辑会话结束，恢复被降级 pin 窗口的置顶。
///
/// 仅当窗口仍存在且可见时恢复；用户编辑期间已关掉该 pin（被回收为隐藏 spare）时跳过。
fn restore_demoted_pin(app: &AppHandle) {
    let label = editor_demoted_pin_label().lock().unwrap().take();
    if let Some(label) = label
        && let Some(win) = app.get_webview_window(&label)
        && let Ok(hwnd) = win.hwnd()
        && win.is_visible().unwrap_or(false)
    {
        force_topmost(HWND(hwnd.0 as _));
        tracing::debug!(label = %label, "pin 窗口已恢复置顶");
    }
}

/// 彻底移除窗口边框和标题栏（DWM 在 transparent + decorations:false 时仍会画）。
///
/// 双重手段：① 去掉 WS_CAPTION + WS_THICKFRAME 窗口样式；
/// ② DwmExtendFrameIntoClientArea 设负 margin 把 DWM 帧完全推出可视区域。
pub fn strip_window_border(hwnd: HWND) {
    unsafe {
        // 1. 去掉窗口样式中的标题栏和可拖拽边框
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let new_style = style & !(WS_CAPTION.0 as isize) & !(WS_THICKFRAME.0 as isize);
        SetWindowLongPtrW(hwnd, GWL_STYLE, new_style);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE | SET_WINDOW_POS_FLAGS(0x0003),
        );

        // 2. 负 margin 把 DWM 帧完全推出可视区域
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
    }
}

/// 常驻看门狗：窗口 Visible 时每 150ms 检查前台窗口是否仍为自身，否则隐藏。
/// invoke 后 GRACE_MS 内不触发隐藏，覆盖 show → 获焦 → 立即丢焦 的焦点抖动。
///
/// **0.15 hotfix**：扩展为同时监视 `chord-screenshot` overlay 窗口。
/// 截图 overlay 是 `always_on_top` 全屏透明窗，前端 JS 失败/卡住时用户无法 ESC 退出、
/// 无法唤起任务管理器（被 overlay 遮挡）。watchdog 在 overlay 可见且前台非本进程时
/// 自动隐藏 overlay，提供后端兜底逃生通道。
pub fn start_watchdog(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            sleep(Duration::from_millis(150)).await;

            // ── 主窗口失焦检测（原有逻辑）──────────────────────────
            if STATE.load(Ordering::SeqCst) == ST_VISIBLE {
                // 0.17.6: AI 活跃时跳过失焦隐藏——主窗口 AI 生成过程中不应被隐藏
                if !MAIN_WINDOW_AI_ACTIVE.load(Ordering::Relaxed) {
                    let grace_ms = GRACE_MS.load(Ordering::SeqCst);
                    let since_invoke = elapsed_ms() - INVOKE_AT.load(Ordering::SeqCst);
                    if since_invoke >= grace_ms {
                        let fg = unsafe { GetForegroundWindow() };
                        // fg == NULL:焦点真空(系统正在切换前台窗口的瞬态,如刚拉起子进程时)。
                        // 这不代表用户切到了别的窗口,据此隐藏会误伤——跳过本轮,等下次轮询。
                        if !fg.0.is_null() && !is_self_foreground(&app, fg) {
                            // 0.25.22-fix：带上前台进程名——定位"谁在抢焦点"
                            //（Typora/IDEA 等焦点强势应用与看门狗竞速的诊断依据）
                            let mut fg_pid: u32 = 0;
                            unsafe { GetWindowThreadProcessId(fg, Some(&mut fg_pid)) };
                            let fg_process = crate::platform::context::process_name_of_pid(fg_pid)
                                .unwrap_or_default();
                            tracing::info!(
                                since_invoke,
                                fg_process = %fg_process,
                                "watchdog: hide! fg=0x{:x}",
                                fg.0 as isize
                            );
                            hide(&app, "watchdog");
                        }
                    }
                }
            }

            // ── 截图 overlay 失焦检测（0.15 hotfix）─────────────────
            // overlay 可见 + 前台非本进程 → 自动隐藏。
            // 覆盖场景：用户 Ctrl+Shift+Esc 唤起任务管理器、Alt+Tab 切窗口、
            // 或前端 JS 模块加载失败导致 blur handler 未注册。
            //
            // 0.20.4：图片编辑器活跃时跳过——编辑器复用 chord-screenshot 窗口，
            // 主窗口关闭导致的焦点瞬态切换不应触发编辑器关闭。
            // 0.28.23：录制叠层模式同样跳过——录制中操作桌面必然失焦。
            if !IMAGE_EDITOR_ACTIVE.load(Ordering::Relaxed)
                && !OVERLAY_RECORD_ACTIVE.load(Ordering::Relaxed)
                && let Some(ss_win) = app.get_webview_window("chord-screenshot")
                && ss_win.is_visible().unwrap_or(false)
            {
                let fg = unsafe { GetForegroundWindow() };
                if !fg.0.is_null() && !is_self_foreground(&app, fg) {
                    tracing::info!(
                        "watchdog: screenshot overlay hide! fg=0x{:x}",
                        fg.0 as isize
                    );
                    // 用 hide_screenshot_overlay 而非 win.hide()，
                    // 确保同时清空 SESSION 释放位图内存
                    hide_screenshot_overlay(&app);
                }
            }
        }
    });
}

/// 更新 grace period（线程安全）。
pub fn update_grace_period(period: u64) {
    GRACE_MS.store(period, Ordering::SeqCst);
}

/// 主窗口当前是否处于可见态（供快捷键 toggle 判断）。
pub fn is_visible() -> bool {
    STATE.load(Ordering::SeqCst) == ST_VISIBLE
}

const WM_SYSCOMMAND: u32 = 0x0112;
const WM_NCDESTROY: u32 = 0x0082;
const SC_KEYMENU: usize = 0xF100;

/// 各窗口的原始窗口过程（0.12.4 §6.6：从 OnceLock 改为 HashMap 支持多窗口）。
/// key = HWND 指针值（isize），value = 原始 WndProc 地址。
static ORIGINAL_WNDPROCS: std::sync::Mutex<Option<std::collections::HashMap<isize, isize>>> =
    std::sync::Mutex::new(None);

/// 拦截 Alt+Space 系统菜单（替换窗口过程，吞掉 SC_KEYMENU）。
/// 主窗口和 chat 窗口虽无边框仍响应 Alt+Space 弹出移动/最大化菜单，
/// 前端 preventDefault 与去 WS_SYSMENU 都无效，
/// 只能在窗口过程层拦截 WM_SYSCOMMAND。
/// 0.12.4 §6.6：支持多窗口安装（HashMap 按 HWND 存储 original wndproc）。
pub fn install_sysmenu_blocker(hwnd: HWND) {
    unsafe {
        // 检查是否已安装——避免重复 SetWindowLongPtrW 返回 sysmenu_block_proc 自身，
        // 导致 CallWindowProcW(sysmenu_block_proc, ...) 无限递归 → stack overflow。
        // （0.12.5 修复：此前注释称"重复安装安全"是错误的）
        let mut map = ORIGINAL_WNDPROCS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let already_installed = map
            .as_ref()
            .map(|m| m.contains_key(&(hwnd.0 as isize)))
            .unwrap_or(false);
        if already_installed {
            return;
        }

        // SetWindowLongPtrW 返回 0 既可能是失败，也可能是旧值为 0；按 Win32
        // 约定先清 last-error，再据 GetLastError 判定，失败时绝不能写入“已安装”。
        SetLastError(WIN32_ERROR(0));
        let original = SetWindowLongPtrW(
            hwnd,
            GWLP_WNDPROC,
            sysmenu_block_proc as *const () as usize as isize,
        );
        let error = GetLastError();
        if original == 0 {
            tracing::warn!(
                hwnd = hwnd.0 as isize,
                win32_error = error.0,
                "install_sysmenu_blocker: 安装系统菜单拦截器失败"
            );
            return;
        }
        map.get_or_insert_with(std::collections::HashMap::new)
            .insert(hwnd.0 as isize, original);
        tracing::debug!(
            hwnd = hwnd.0 as isize,
            original_wndproc = original,
            "install_sysmenu_blocker: 已安装系统菜单拦截器"
        );
    }
}

unsafe extern "system" fn sysmenu_block_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_SYSCOMMAND && (wparam.0 & 0xFFF0) == SC_KEYMENU {
        // debug 而非 info：语音 hold 期间 Space autorepeat 以 ~30Hz 触发本分支
        //（hook 兜底场景），info 级会刷屏；正常语义是"拦截成功"，无里程碑价值。
        tracing::debug!(
            hwnd = hwnd.0 as isize,
            wparam = wparam.0,
            "sysmenu_blocker_intercepted_keymenu"
        );
        return LRESULT(0);
    }
    let original = ORIGINAL_WNDPROCS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .and_then(|entries| entries.get(&(hwnd.0 as isize)))
        .copied()
        .unwrap_or(0);
    let result = if original != 0 {
        // edition 2024：unsafe fn 内的 unsafe 操作需显式 unsafe block
        unsafe {
            let proc: WNDPROC = std::mem::transmute::<isize, WNDPROC>(original);
            CallWindowProcW(proc, hwnd, msg, wparam, lparam)
        }
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    };
    if msg == WM_NCDESTROY {
        let mut map = ORIGINAL_WNDPROCS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entries) = map.as_mut() {
            entries.remove(&(hwnd.0 as isize));
        }
    }
    result
}

/// 前台窗口是否为我们的主窗口（拿不到窗口/句柄时保守返回 true，避免误隐藏）。
/// 前台窗口是否属于本应用(按进程 ID 判定)。
///
/// 不再死比单个主窗口 HWND——那样会把「同属本进程的其它窗口」(debug 下 cargo run 的
/// 控制台、子进程交互产生的瞬时窗口等)误判为「别人」而隐藏。只要前台窗口的进程 ==
/// 本进程,就算焦点仍在自己,不隐藏。
fn is_self_foreground(_app: &AppHandle, fg: windows::Win32::Foundation::HWND) -> bool {
    let mut fg_pid: u32 = 0;
    unsafe { GetWindowThreadProcessId(fg, Some(&mut fg_pid)) };
    if fg_pid == 0 {
        return true; // 拿不到 PID:保守不隐藏
    }
    let self_pid = unsafe { GetCurrentProcessId() };
    if fg_pid == self_pid {
        return true;
    }
    // 0.25.22-fix：前台可能是 WebView2 内容子 HWND（msedgewebview2 进程持有）——
    // 用户点击 blink 网页内容时实测发生，此前被判"非自家"导致看门狗 ~1s 内误收
    // 主窗（实测 since_invoke=696 即隐藏）。沿 GA_ROOT 找根窗口再比进程：WebView2
    // 子 HWND 的根是 blink 主窗；别家应用的 WebView 根仍是别家进程，不受影响。
    let root = unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetAncestor(
            fg,
            windows::Win32::UI::WindowsAndMessaging::GA_ROOT,
        )
    };
    if root.is_invalid() {
        return false;
    }
    let mut root_pid: u32 = 0;
    unsafe { GetWindowThreadProcessId(root, Some(&mut root_pid)) };
    root_pid == self_pid
}

/// 计算窗口在鼠标所在显示器上的位置：工作区中心居中（物理像素）。
///
/// 跟随鼠标所在屏（业界主流：Alfred / PowerToys Run 都这么做）——
/// 用户按热键前手在哪、窗口就在哪，无需感知"前台窗口在哪块屏"。
/// 天然规避 `GetForegroundWindow` 返回 NULL（切桌面 / 前台切换瞬态）时
/// `MonitorFromWindow(NULL, …)` 会误落到主屏的问题。
///
/// 用 `rcWork`（工作区，排除任务栏）而非 `rcMonitor`，与
/// `clamp_to_work_area` 行为一致：任务栏放屏顶部/侧边时也不会视觉偏移。
///
/// 取当前光标的虚拟屏幕物理像素坐标（0.25.14-fix：注入截图 overlay 会话，
/// 供前端窗口列表就绪后的主动补预选定位；副屏在左侧时坐标为负）。
pub fn cursor_pos_virtual() -> Option<(i32, i32)> {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt).is_ok() {
            Some((pt.x, pt.y))
        } else {
            None
        }
    }
}

/// **跨 DPI 屏关键**：物理尺寸 **不能读 `outer_size()`**——它反映的是
/// 「窗口当前所在屏」的 DPI 换算结果，而我们要去的可能是另一块 DPI 不同的屏。
/// 一旦 `set_position` 把窗口移过去，Windows 发 `WM_DPICHANGED` 让 winit
/// 按目标屏 DPI **rescale 尺寸但不动位置**，就会视觉偏移。
/// 正确做法：`GetDpiForMonitor(目标屏) × 基准逻辑尺寸` 直接算目标屏物理尺寸，
/// 位置随之对齐——首次跨屏也一步到位。
fn launcher_position(_win: &WebviewWindow) -> Option<PhysicalPosition<i32>> {
    let cursor = cursor_pos_virtual();
    let (work, dpi) = super::main_placement::launcher_monitor(cursor).ok()?;
    let width = crate::platform::dpi::logical_to_physical(BASE_W_LOGICAL, dpi);
    let height = crate::platform::dpi::logical_to_physical(BASE_H_LOGICAL, dpi);
    let (x, y) = super::main_placement::launcher_popup_origin(&work, width, height, dpi);
    tracing::trace!(?cursor, x, y, dpi, width, height,
        "launcher_position: located on monitor under cursor");
    Some(PhysicalPosition::new(x, y))
}

/// 计算指定尺寸窗口在鼠标所在屏工作区中心的物理位置（0.17.7）。
///
/// 与 `launcher_position` 同逻辑，但接受任意宽高（供便签窗口使用）。
/// `launcher_position` 硬编码主窗口尺寸（BASE_W/BASE_H_LOGICAL），此函数通用化。
fn compute_center_position(phys_w: i32, phys_h: i32) -> Option<(i32, i32)> {
    super::monitor_placement::resolve_target_monitor(
        super::monitor_placement::TargetMonitorPolicy::CursorFirst,
        None,
    )
    .ok()
    .map(|monitor| monitor.work_area.center_origin(phys_w, phys_h))
}

/// 便签标题栏高度（CSS 像素），与 `sticky.css` 中 `.sticky-titlebar { height: 32px }` 对齐。
const STICKY_TITLEBAR_H_CSS: f64 = 32.0;

/// 计算便签窗口位置，使标题栏中心对准鼠标光标（0.18.4）。
///
/// 主窗口唤起新便签时使用：窗口水平居中于鼠标 X，标题栏竖直中心在鼠标 Y。
/// 这样用户从主窗口钉文本为便签时，便签标题栏正好出现在鼠标处，方便立即拖动。
///
/// 返回物理坐标。标题栏高度 32 CSS px 按显示器 DPI 换算为物理像素。
pub fn compute_cursor_titlebar_position(phys_w: i32) -> Option<(i32, i32)> {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt).is_err() {
            return None;
        }
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let scale = crate::platform::dpi::scale_factor(
            crate::platform::dpi::get_dpi_for_hmonitor(hmon),
        );
        let titlebar_phys = (STICKY_TITLEBAR_H_CSS * scale) as i32;
        // 水平居中于鼠标，标题栏竖直中心对准鼠标
        let x = pt.x - phys_w / 2;
        let y = pt.y - titlebar_phys / 2;
        Some((x, y))
    }
}

/// resize / 多屏 DPI 切换后把窗口原点限制在最近显示器工作区内。
/// 窗口大于工作区时贴齐左上，计算使用 i64 避免异常尺寸溢出。
///
/// 0.25.29：读-判-写整段搬到主线程执行——此前在调用线程读 `outer_position`、
/// 经 tao 异步写回，与主线程的窗口定位（剪贴板 caret 精化/中心兜底）存在竞态：
/// clamp 读到旧位置后、写回前被定位抢先，会用旧位置的钳制结果**覆盖**新定位
/// （实测：中心兜底 (930,373) 被 resize-clamp 覆盖回 (1317,745)）。主线程串行后
/// 后执行者看到前者结果，中心位置必在区内 → clamp no-op。
pub fn clamp_to_work_area(win: &WebviewWindow) {
    let Ok(hwnd_raw) = win.hwnd() else {
        return;
    };
    // HWND 裸指针非 Send——用 isize 跨线程，闭包内重建（refine/兜底同模式）
    let hwnd_isize = hwnd_raw.0 as isize;
    let queued = win.app_handle().run_on_main_thread(move || unsafe {
        clamp_hwnd_to_work_area(HWND(hwnd_isize as *mut _));
    });
    if let Err(error) = queued {
        // 主线程调度失败（退出边缘）——原线程直接做，保持既有行为
        tracing::trace!(%error, "clamp_to_work_area: 主线程调度失败，调用线程执行");
        unsafe {
            clamp_hwnd_to_work_area(hwnd_raw);
        }
    }
}

/// `clamp_to_work_area` 的主线程实现：GetWindowRect 读位置尺寸（物理像素，
/// 与 SetWindowPos 同坐标系）→ 工作区钳制 → SetWindowPos。
unsafe fn clamp_hwnd_to_work_area(hwnd: HWND) {
    let Ok(monitor) = super::monitor_placement::monitor_for_hwnd(hwnd) else {
        return;
    };
    let Ok(rect) = super::monitor_placement::window_rect(hwnd) else {
        return;
    };
    let work = monitor.work_area;
    let width = rect.width();
    let height = rect.height();
    let (new_x, new_y) = work.clamp_origin(rect.left, rect.top, width, height);
    if new_x != rect.left || new_y != rect.top {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                new_x,
                new_y,
                0,
                0,
                SET_WINDOW_POS_FLAGS(SWP_NOSIZE.0 | SWP_NOZORDER.0 | SWP_NOACTIVATE.0),
            );
        }
        tracing::debug!(
            old_x = rect.left,
            old_y = rect.top,
            new_x,
            new_y,
            work_left = work.left,
            work_top = work.top,
            work_right = work.right,
            work_bottom = work.bottom,
            width,
            height,
            "窗口已限制到显示器工作区"
        );
    }
}

/// 右键菜单多屏感知定位：直接用 Win32 `GetCursorPos` 拿光标**物理坐标**，
/// 找到目标显示器，按其 DPI 把 CSS 尺寸换算成物理尺寸 + 工作区 clamp。
///
/// **不接受前端的 x/y**：`MouseEvent.screenX/Y` 在 WebView2 里是 **CSS 像素**，
/// 高 DPI 屏（如 150%）直接当物理像素用会偏 1/3 位置；多屏跨 DPI 更乱。
/// 光标物理坐标由 Win32 直接给，绕过所有浏览器坐标系猜谜。
///
/// 返回值 `(x, y, width, height)` 均为**物理像素**，可直接传给 `PhysicalSize` / `PhysicalPosition`。
///
/// - `css_w/h`：菜单的 CSS 像素尺寸（前端估算值，会按目标屏 DPI 缩放）
pub fn clamp_context_menu(css_w: f64, css_h: f64) -> (i32, i32, u32, u32) {
    clamp_context_menu_at(css_w, css_h, None)
}

/// 同菜单更新保持窗口原点；仅在工作区边缘钳制，不随移动后的鼠标重新定位/翻转。
pub fn clamp_context_menu_at(
    css_w: f64,
    css_h: f64,
    origin: Option<(i32, i32)>,
) -> (i32, i32, u32, u32) {
    unsafe {
        // 光标物理坐标（进程需 DPI-aware，Tauri 默认 PerMonitorV2 已满足）
        let mut pt = POINT { x: 0, y: 0 };
        if let Some((x, y)) = origin {
            pt = POINT { x, y };
        } else {
            let _ = GetCursorPos(&mut pt);
        }
        let screen_x = pt.x;
        let screen_y = pt.y;
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);

        // 获取目标显示器工作区（排除任务栏）
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let work = if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            // fallback：拿不到就用主屏
            let hmon_primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let mut mi2: MONITORINFO = std::mem::zeroed();
            mi2.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon_primary, &mut mi2).as_bool() {
                mi2.rcWork
            } else {
                // 极端兜底：返回原坐标原尺寸
                return (screen_x, screen_y, css_w as u32, css_h as u32);
            }
        };

        // 0.11.9：走公共 DPI helper
        let dpi_x = crate::platform::dpi::get_dpi_for_hmonitor(hmon);
        let scale = crate::platform::dpi::scale_factor(dpi_x);

        // CSS 像寸 → 物理像素
        let phys_w = (css_w * scale).round() as i32;
        let phys_h = (css_h * scale).round() as i32;

        // 智能翻转：右/下空间不够时，菜单显示在光标左/上方（老 0.5.3+ 前端行为）
        //   贴边 clamp 会让菜单紧贴屏幕右/下边缘，视觉上像是"卡住"了。
        let margin = 4;
        let prefer_x = if origin.is_none() && screen_x + phys_w + margin > work.right {
            (screen_x - phys_w).max(work.left + margin)
        } else {
            screen_x
        };
        let prefer_y = if origin.is_none() && screen_y + phys_h + margin > work.bottom {
            (screen_y - phys_h).max(work.top + margin)
        } else {
            screen_y
        };
        // 再做一次工作区 clamp（防单块屏幕比菜单还小的极端情况）
        let max_x = work.right - phys_w - margin;
        let max_y = work.bottom - phys_h - margin;
        let x = prefer_x.clamp(work.left + margin, max_x.max(work.left + margin));
        let y = prefer_y.clamp(work.top + margin, max_y.max(work.top + margin));

        tracing::trace!(
            screen_x,
            screen_y,
            css_w,
            css_h,
            dpi = dpi_x,
            scale,
            phys_w,
            phys_h,
            work_left = work.left,
            work_top = work.top,
            work_right = work.right,
            work_bottom = work.bottom,
            final_x = x,
            final_y = y,
            "clamp_context_menu: 多屏定位"
        );

        (x, y, phys_w as u32, phys_h as u32)
    }
}

/// 给窗口加 WS_EX_NOACTIVATE——点击不激活，用户能回原应用选文本。
/// 被 voice-overlay / chord-screenshot 等次级窗口复用（划词场景已移除，但
/// WS_EX_NOACTIVATE 对不抢焦点的 overlay 窗口通用）。
fn apply_no_activate(hwnd: HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, WS_EX_NOACTIVATE};
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_NOACTIVATE.0 as isize);
    }
}

/// 获取当前前台窗口的 HWND（供 G2 注入前恢复焦点用）。
pub fn get_foreground_hwnd() -> Option<isize> {
    unsafe {
        let hwnd = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
        if hwnd.is_invalid() {
            None
        } else {
            Some(hwnd.0 as isize)
        }
    }
}

/// 判断指定窗口是否终端类宿主（按窗口类名家族识别，0.25.22）。
///
/// 上屏注入前用：终端对 Ctrl+V 支持参差（旧 conhost 只认 Ctrl+Shift+V），统一改发
/// Shift+Insert（终端界通用粘贴键）。类名是**家族级**识别，不依赖 exe 名单——
/// `ConsoleWindowClass` 覆盖全部经典控制台宿主（conhost，无论里面跑 cmd/pwsh/
/// python/ssh），`CASCADIA_HOSTING_WINDOW_CLASS` 覆盖 Windows Terminal 全家。
/// 未识别的现代终端（VSCode 内嵌终端等）落回 Ctrl+V 优雅降级（默认支持）。
pub fn is_terminal_window(hwnd_raw: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;

    let hwnd = HWND(hwnd_raw as *mut _);
    if hwnd.is_invalid() {
        return false;
    }
    let mut buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return false;
    }
    is_terminal_window_class(&String::from_utf16_lossy(&buf[..len as usize]))
}

/// 终端窗口类名家族（纯函数，单测锁死；新增终端往这里加一行即可）。
fn is_terminal_window_class(class: &str) -> bool {
    matches!(
        class,
        "ConsoleWindowClass" // conhost：全部经典控制台宿主
            | "CASCADIA_HOSTING_WINDOW_CLASS" // Windows Terminal
            | "PuTTY" // PuTTY
            | "mintty" // Git Bash / MSYS2
            | "VirtualConsoleClass" // ConEmu
    )
}

#[cfg(test)]
mod tests_terminal_class {
    use super::is_terminal_window_class;

    #[test]
    fn console_families_match() {
        assert!(is_terminal_window_class("ConsoleWindowClass"));
        assert!(is_terminal_window_class("CASCADIA_HOSTING_WINDOW_CLASS"));
        assert!(is_terminal_window_class("PuTTY"));
        assert!(is_terminal_window_class("mintty"));
        assert!(is_terminal_window_class("VirtualConsoleClass"));
    }

    #[test]
    fn non_terminal_classes_rejected() {
        // 编辑器/浏览器窗口不能误判——误发 Shift+Insert 会插入字符而非粘贴
        assert!(!is_terminal_window_class("Chrome_WidgetWin_1"));
        assert!(!is_terminal_window_class("Notepad"));
        assert!(!is_terminal_window_class("Scintilla"));
        assert!(!is_terminal_window_class(""));
    }
}

/// 返回 Blink 最近一次唤起、尚未抢焦点时记录的外部前台窗口。
pub fn last_external_foreground_hwnd() -> Option<isize> {
    let hwnd = LAST_EXTERNAL_HWND.load(Ordering::SeqCst);
    (hwnd != 0).then_some(hwnd)
}

/// 恢复前台窗口焦点（剪贴板回填等路径调用）。
///
/// Alt+Space 唤起 Blink 时，组合键到达前台应用会弹出系统菜单（Alt+Space 的系统行为），
/// 导致焦点从文本输入框漂移到系统菜单。本函数负责在注入前修复焦点：
///
/// 1. **WM_CANCELMODE**：关闭 Alt+Space 弹出的系统菜单（DefWindowProc → EndMenu），
///    无副作用（不像 ESC 会关对话框/清输入）。
/// 2. **AttachThreadInput + SetForegroundWindow**：恢复前台窗口，绕过 Windows 前台锁定。
///    不使用 Alt 欺骗——合成 Alt keydown 会被目标应用接收，在 Electron/Chromium 上
///    可能激活菜单栏，反而干扰焦点。
/// 3. **UIA SetFocus**：普通回填路径保留原有的输入控件设焦逻辑。
///    G2 语音上屏不执行这一步：在部分应用中对已聚焦控件再次 SetFocus
///    会破坏后续 IME 候选窗定位。
///
/// > **不吞键时 Alt+Space 只触发系统菜单，不触发 Alt tap 菜单栏激活**——
/// > 因为 Alt keydown→keyup 之间有 Space 到达应用，Windows 不判定为 Alt tap。
/// > 所以只需关闭系统菜单，不需要处理 Chromium 菜单栏。
pub fn restore_foreground(hwnd: isize) {
    restore_foreground_impl(hwnd, true);
}

/// G2 通用焦点恢复：保留菜单关闭和前台窗口恢复，不主动重设输入控件焦点。
pub fn restore_foreground_g2(hwnd: isize) {
    restore_foreground_impl(hwnd, false);
}

fn restore_foreground_impl(hwnd: isize, set_uia_focus: bool) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowThreadProcessId, PostMessageW, SetForegroundWindow, WM_CANCELMODE,
    };

    let target_hwnd = HWND(hwnd as *mut _);
    if target_hwnd.is_invalid() {
        return;
    }

    unsafe {
        // 1. 关闭 Alt+Space 弹出的系统菜单（异步投递，无副作用）
        let _ = PostMessageW(Some(target_hwnd), WM_CANCELMODE, WPARAM(0), LPARAM(0));

        // 2. AttachThreadInput + SetForegroundWindow（恢复前台窗口，不使用 Alt 欺骗）
        let current_tid = GetCurrentThreadId();
        let mut target_pid: u32 = 0;
        let target_tid = GetWindowThreadProcessId(target_hwnd, Some(&mut target_pid));

        if target_tid != 0 && target_tid != current_tid {
            let attached = AttachThreadInput(current_tid, target_tid, true);
            let _ = SetForegroundWindow(target_hwnd);
            if attached.as_bool() {
                let _ = AttachThreadInput(current_tid, target_tid, false);
            }
        } else {
            let _ = SetForegroundWindow(target_hwnd);
        }
    }

    // 等待系统菜单关闭和前台焦点稳定；普通回填路径继续执行原有 UIA 保险。
    std::thread::sleep(std::time::Duration::from_millis(50));
    if !set_uia_focus {
        return;
    }

    if let Some(elem) = crate::platform::uia::get_focused_element() {
        // 焦点已恢复到某个元素——如果它是文本输入控件，主动 SetFocus 确保到位
        let ct = unsafe { elem.CurrentControlType() }
            .map(|t| t.0)
            .unwrap_or(0);
        if crate::platform::uia::is_text_input_control(ct) {
            tracing::debug!(
                control_type = ct,
                "restore_foreground: 焦点在文本输入控件，SetFocus"
            );
            let _ = crate::platform::uia::set_focused_element(&elem);
        } else {
            tracing::debug!(
                control_type = ct,
                "restore_foreground: 焦点不在文本输入控件，不强制 SetFocus"
            );
        }
    } else {
        tracing::debug!(
            "restore_foreground: GetFocusedElement 返回 None（UIA 不可用或无前台窗口）"
        );
    }
}

/// 显示独立 AI 对话窗口（0.12.1）。
///
/// 与 voice-overlay 不同：对话窗口需要接收键盘输入，因此不加 `WS_EX_NOACTIVATE`；
/// 首次运行时创建，后续复用同一 WebView，避免重复窗口和状态分裂。
///
/// **生命周期**（Phase 3A）：点击关闭→隐藏不销毁；隐藏先 abort active request。
/// CloseRequested handler 只注册一次的标记。
static CHAT_CLOSE_HANDLER_REGISTERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn show_chat_window(
    app: &AppHandle,
    initial: Option<&ChatPrefillData>,
) -> Result<(), String> {
    use tauri::{Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

    const LABEL: &str = "chat";

    // 0.19：带初始载荷时先写入 prefill（infra 层），拿到 revision 用于后续 ack/rollback。
    // 0.27.9：载荷为「正文+附件+新建会话」草稿事务；空载荷不写 pending。
    let prefill_data: Option<&ChatPrefillData> = initial.filter(|d| !d.is_empty());
    let prefill_rev: Option<u64> = prefill_data.map(|d| set_chat_prefill(d.clone()));

    // 0.19：经 get_or_create_window 串行化创建，消除预热与用户唤起的 duplicate label 竞态。
    // 统一创建配置：visible(false) + focused(false)，show/focus 在锁外统一执行。
    let (win, _is_new) = match get_or_create_window(app, LABEL, || {
        WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("chat.html".into()))
            .title("Blink AI")
            .inner_size(CHAT_W, CHAT_H)
            .min_inner_size(CHAT_MIN_W, CHAT_MIN_H)
            .decorations(false)
            .transparent(false)
            .always_on_top(false)
            .skip_taskbar(false)
            .resizable(true)
            .focused(false)
            .visible(false)
            .build()
    }) {
        Ok(v) => v,
        Err(e) => {
            // build 失败：回滚本次 pending
            if let Some(rev) = prefill_rev {
                clear_chat_prefill(rev);
            }
            return Err(e);
        }
    };

    // 0.12.4 §6.6：安装系统菜单拦截器 + 圆角（与主窗口一致）
    // install_sysmenu_blocker 内部按 HWND 去重，重复调用安全（0.12.5 修复递归 BUG）
    if let Ok(hwnd) = win.hwnd() {
        let hwnd = windows::Win32::Foundation::HWND(hwnd.0 as _);
        install_sysmenu_blocker(hwnd);
        enable_rounded_corners(hwnd);
    }

    // CloseRequested handler：只注册一次（预热窗口复用时不会重复注册）
    if !CHAT_CLOSE_HANDLER_REGISTERED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        let app_clone = app.clone();
        win.on_window_event(move |event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                // 0.21.14：ChatService abort_active 编排上移到 app 层回调。
                // infra 层不定位 domain 服务。
                if let Some(cb) = app_clone.try_state::<ChatCloseCallback>() {
                    (cb.0)(&app_clone);
                }
                if let Some(w) = app_clone.get_webview_window("chat") {
                    let _ = w.hide();
                }
                tracing::debug!("chat window: CloseRequested → prevent_close + hide");
            }
        });
    }

    // 每次显示时居中到当前屏幕（与主窗口行为一致）
    let _ = win.center();
    // show 失败：回滚 pending 后返回错误
    if let Err(e) = win.show() {
        if let Some(rev) = prefill_rev {
            clear_chat_prefill(rev);
        }
        return Err(format!("显示 chat 窗口失败: {e}"));
    }
    let _ = win.unminimize();

    // 0.19：交付 prefill（emit 加速 + pending 兜底）。
    // 顺序：show → unminimize → 交付 prefill → set_focus
    // set_focus 失败不阻断 prefill 投递——窗口已可见，载荷必须送达。
    if let (Some(rev), Some(data)) = (prefill_rev, prefill_data) {
        // emit {revision, ...data} —— 热窗口 listener 立即收到，冷窗口走 take 兜底
        let mut payload = serde_json::to_value(data).unwrap_or_default();
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("revision".to_string(), serde_json::json!(rev));
        }
        if let Err(e) = app.emit_to(LABEL, EventNames::CHAT_PREFILL, payload) {
            tracing::warn!(error = %e, "chat-prefill emit 失败");
        }
    }

    // set_focus 放最后：失败只 warn，不返回 Err——窗口已显示、prefill 已投递。
    if let Err(e) = win.set_focus() {
        tracing::warn!(error = %e, "chat window: 显示成功但聚焦失败");
    }

    tracing::info!("chat window: 已显示");
    Ok(())
}

/// 隐藏 chat 窗口 primitive（0.21.14）：只隐藏窗口，不含 ChatService abort 业务编排。
///
/// 业务编排（abort_active）由 app 层 `window_orchestrator::hide_chat_window` 负责。
/// 若窗口不存在则 no-op。
pub fn hide_chat_window_primitive(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("chat") {
        let _ = win.hide();
        tracing::debug!("chat window: 已隐藏");
    }
}

/// 只对已确认需要隔离的输入窗口分配数据目录，避免扩大浏览器进程组数量。
fn isolated_webview_data_directory(
    app: &AppHandle,
    label: &str,
) -> Result<std::path::PathBuf, tauri::Error> {
    let data_directory = app
        .path()
        .app_local_data_dir()?
        .join("webview-profiles")
        .join(label);
    tracing::debug!(label, "window: 使用独立 WebView2 数据目录");
    if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_some_and(|value| !value.is_empty()) {
        tracing::warn!(
            label,
            "window: WEBVIEW2_USER_DATA_FOLDER 会覆盖独立数据目录，IME 隔离可能失效"
        );
    }
    Ok(data_directory)
}

/// 主窗口保留 tauri.conf.json 的属性，在 setup 中显式指定独立浏览器环境。
pub fn create_main_window(app: &AppHandle, window_opacity: f64) -> Result<(), String> {
    use tauri::WebviewWindowBuilder;

    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .ok_or_else(|| "主窗口配置 main 不存在".to_string())?;
    get_or_create_window(app, "main", || {
        WebviewWindowBuilder::from_config(app, config)?
            .data_directory(isolated_webview_data_directory(app, "main")?)
            .inner_size(BASE_W_LOGICAL, BASE_H_LOGICAL)
            .initialization_script(format!("window.__BLINK_WINDOW_OPACITY__ = {window_opacity};"))
            .build()
    })?;
    Ok(())
}

/// 编辑器独占 WebView2 数据目录，避免与其他窗口共享浏览器环境时的 IME 定位异常。
/// 预热与首次唤起共用构造函数；visible 只区分后台预热和用户主动打开。
fn build_content_editor_window(
    app: &AppHandle,
    visible: bool,
) -> Result<WebviewWindow, tauri::Error> {
    use tauri::{WebviewUrl, WebviewWindowBuilder, window::Color};

    WebviewWindowBuilder::new(
        app,
        "content-editor",
        WebviewUrl::App("content-editor.html".into()),
    )
    .data_directory(isolated_webview_data_directory(app, "content-editor")?)
    .title("编辑内容")
    .inner_size(EDITOR_W, EDITOR_H)
    .min_inner_size(EDITOR_MIN_W, EDITOR_MIN_H)
    .decorations(false)
    .transparent(false)
    .always_on_top(false)
    .skip_taskbar(false)
    .resizable(true)
    .focused(visible)
    .visible(visible)
    .background_color(Color(30, 30, 46, 255))
    .center()
    .build()
}

/// 显示内容编辑器窗口（0.16.3；0.23.1 移除 eval 重载钩子）。
///
/// 独立 Tauri 窗口，启动后预热并复用；用户唤起与预热共用 single-flight 创建入口。
/// 看门狗按 PID 判定，前台切到编辑器时主窗不会被误隐藏。
/// 会话内容由 `EditorSessionService` 管理：绑定后发 `editor-session-changed`
/// 事件 + 前端 init 主动拉取快照，双路径覆盖“监听器未就绪”与“已就绪”两种时序。
pub fn show_content_editor_window(app: &AppHandle) -> Result<(), String> {
    const LABEL: &str = "content-editor";
    let (win, is_new) = get_or_create_window(app, LABEL, || {
        // 0.16.13 fix：改回 .visible(true) + background_color 消除白屏闪烁。
        // 之前的 .visible(false) + 前端 init 调 win.show() 方案在首次点击时
        // 因 WebView2 冷启动加载 JS 模块耗时，窗口长时间不可见，用户感知为「没反应」。
        // background_color 设为 dark 主题底色 #1e1e2e，CSS 加载前不闪白。
        build_content_editor_window(app, true)
    })
    .map_err(|e| {
        tracing::warn!(error = %e, "content-editor window: 创建失败");
        e
    })?;
    let _ = is_new; // 复用与新窗口统一走事件 + 前端 init 拉取，无需差异化处理

    // 系统菜单拦截 + 圆角（与 chat 窗口一致）
    if let Ok(hwnd) = win.hwnd() {
        let hwnd = HWND(hwnd.0 as _);
        install_sysmenu_blocker(hwnd);
        enable_rounded_corners(hwnd);
    }

    // 复用窗口可能被 hide 了，需要重新 show；新窗口已 visible(true) 创建
    if !is_new {
        win.show().map_err(|e| format!("显示编辑器窗口失败: {e}"))?;
    }
    let _ = win.unminimize();
    clamp_to_work_area(&win);
    win.set_focus()
        .map_err(|e| format!("聚焦编辑器窗口失败: {e}"))?;

    tracing::info!("content-editor window: 已显示");
    Ok(())
}

/// 显示便签管理窗口（0.16.10）。
///
/// 独立 Tauri 窗口，label 为 `sticky-manager`。启动后预热并复用；
/// 用户唤起与预热共用 single-flight 创建入口，关闭时隐藏而不销毁。
/// 看门狗按 PID 判定，前台切到管理窗口时主窗不会被误隐藏。
pub fn show_sticky_manager_window(app: &AppHandle) -> Result<(), String> {
    use tauri::{WebviewUrl, WebviewWindowBuilder, window::Color};

    const LABEL: &str = "sticky-manager";
    let (win, is_new) = get_or_create_window(app, LABEL, || {
        // 0.16.13 fix：改回 .visible(true) + background_color 消除白屏闪烁。
        // 0.17.7：background_color 从硬编码 #1e1e2e（dark only）改为中性灰 #333333，
        // 在 light / dark 主题下都不会产生突兀的色差（CSS 加载后由 .manager-root 覆盖）。
        WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("sticky-manager.html".into()))
            .title("便签管理")
            .inner_size(MANAGER_W, MANAGER_H)
            .min_inner_size(MANAGER_MIN_W, MANAGER_MIN_H)
            .decorations(false)
            .transparent(false)
            .always_on_top(false)
            .skip_taskbar(false)
            .resizable(true)
            .focused(true)
            .visible(true)
            .background_color(Color(51, 51, 51, 255))
            .center()
            .build()
    })
    .map_err(|e| {
        tracing::warn!(error = %e, "sticky-manager window: 创建失败");
        e
    })?;
    if is_new {
        // prevent_close + hide——与 chat/content-editor 一致的复用模式
        let app_clone = app.clone();
        win.on_window_event(move |event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if IS_APP_EXITING.load(Ordering::SeqCst) {
                    return; // 应用退出：不 prevent_close
                }
                api.prevent_close();
                if let Some(w) = app_clone.get_webview_window(LABEL) {
                    let _ = w.hide();
                }
                tracing::debug!("sticky-manager window: CloseRequested → prevent_close + hide");
            }
        });
    } else {
        let _ = win.eval("window.__stickyManagerReload && window.__stickyManagerReload()");
    }

    if let Ok(hwnd) = win.hwnd() {
        let hwnd = HWND(hwnd.0 as _);
        install_sysmenu_blocker(hwnd);
        enable_rounded_corners(hwnd);
    }

    // 复用窗口可能被 hide 了，需要重新 show；新窗口已 visible(true) 创建
    if !is_new {
        win.show()
            .map_err(|e| format!("显示便签管理窗口失败: {e}"))?;
    }
    let _ = win.unminimize();
    win.set_focus()
        .map_err(|e| format!("聚焦便签管理窗口失败: {e}"))?;

    tracing::info!("sticky-manager window: 已显示");
    Ok(())
}

/// 主题调试窗口（0.25.11）：设置页"调试"Tab 按需打开。
///
/// 纯静态单页验收工具（theme-debug.html），**不预热不常驻**——仅此入口按需创建，
/// 不参与 Alt+Space 主链路，故不适用 §1.4 的预热范围。close = prevent_close + hide
/// 外壳复用（与 sticky-manager 一致），重复打开免建窗；IS_APP_EXITING 时正常关闭。
pub fn show_theme_debug_window(app: &AppHandle) -> Result<(), String> {
    use tauri::{WebviewUrl, WebviewWindowBuilder, window::Color};

    const LABEL: &str = "theme-debug";
    let (win, is_new) = get_or_create_window(app, LABEL, || {
        WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("theme-debug.html".into()))
            .title("Blink 主题调试台")
            .inner_size(1040.0, 860.0)
            .min_inner_size(720.0, 560.0)
            .decorations(true)
            .transparent(false)
            .always_on_top(false)
            .skip_taskbar(false)
            .resizable(true)
            .focused(true)
            .visible(true)
            // 中性灰底：CSS 加载后由页面 var(--bg) 覆盖，两主题都不突兀（同 sticky-manager 0.17.7 取舍）
            .background_color(Color(51, 51, 51, 255))
            .center()
            .build()
    })
    .map_err(|e| {
        tracing::warn!(error = %e, "theme-debug window: 创建失败");
        e
    })?;

    if is_new {
        // prevent_close + hide——与 sticky-manager 一致的外壳复用模式
        let app_clone = app.clone();
        win.on_window_event(move |event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if IS_APP_EXITING.load(Ordering::SeqCst) {
                    return; // 应用退出：不 prevent_close
                }
                api.prevent_close();
                if let Some(w) = app_clone.get_webview_window(LABEL) {
                    let _ = w.hide();
                }
                tracing::debug!("theme-debug window: CloseRequested → prevent_close + hide");
            }
        });
    } else {
        win.show()
            .map_err(|e| format!("显示主题调试窗口失败: {e}"))?;
    }
    let _ = win.unminimize();
    win.set_focus()
        .map_err(|e| format!("聚焦主题调试窗口失败: {e}"))?;

    tracing::info!("theme-debug window: 已显示");
    Ok(())
}

/// 0.17.3：显示首次启动引导窗口。
///
/// 独立窗口（label "welcome"），0.22.13 分步向导改 560×560 居中，有标题栏（decorations: true），
/// 不可调整大小。关闭时自动标记已完成当前版引导（防止用户点 X 不点"开始使用"）。
/// 与主窗口独立——watchdog 只 hide "main" 窗口，不影响引导窗口。
pub fn show_welcome_window(app: &AppHandle) {
    const LABEL: &str = "welcome";

    // 已存在则直接 show + focus（安全兜底，正常不会走到——完成引导后不再弹）
    if let Some(win) = app.get_webview_window(LABEL) {
        let _ = win.show();
        let _ = win.set_focus();
        return;
    }

    use tauri::{WebviewUrl, WebviewWindowBuilder, window::Color};

    let win = match WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("welcome.html".into()))
        .title("Blink")
        .inner_size(560.0, 560.0)
        .resizable(false)
        .decorations(true)
        .transparent(false)
        .always_on_top(false)
        .skip_taskbar(false)
        .focused(true)
        .visible(true)
        .background_color(Color(30, 30, 46, 255))
        .center()
        .build()
    {
        Ok(w) => w,
        Err(e) => {
            tracing::error!(error = %e, "welcome window: 创建失败");
            return;
        }
    };

    // 关闭时触发回调（app 层回调负责置 onboarding_version，infra 不反向依赖 app）
    let app_clone = app.clone();
    win.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { .. } = event
            && let Some(cb) = app_clone.try_state::<WelcomeCloseCallback>()
        {
            let cb = std::sync::Arc::clone(&cb.0);
            let app = app_clone.clone();
            tauri::async_runtime::spawn(async move {
                cb(&app);
            });
        }
    });

    tracing::info!("welcome window: 已显示");
}

/// 更新便签窗口的任务栏可见性（置顶→跳过任务栏，非置顶→显示任务栏）。
///
/// 在 `set_sticky_always_on_top` 命令中调用，使 toggle 立即生效于已打开的窗口。
/// 窗口可能尚未创建（便签在管理器中 toggle 但桌面窗口未打开）——此时 no-op，
/// 下次 `show_sticky_window` 会按 DB 中的 `always_on_top` 正确设置。
pub fn update_sticky_taskbar(app: &AppHandle, sticky_id: &str, always_on_top: bool) {
    let truncated_id: String = sticky_id.chars().take(64).collect();
    let label = format!("sticky-{truncated_id}");
    if let Some(win) = app.get_webview_window(&label) {
        let _ = win.set_skip_taskbar(always_on_top);
        return;
    }
    // 尝试已借出的 spare 窗口
    if let Some(bl) = spare_borrow()
        .lock()
        .unwrap()
        .iter()
        .find(|(_, sid)| sid.as_str() == sticky_id)
        .map(|(l, _)| l.clone())
        && let Some(win) = app.get_webview_window(&bl)
    {
        let _ = win.set_skip_taskbar(always_on_top);
    }
}

// ── 0.20.7：便签兜底关闭回调 ──────────────────────────────────────────────
//
// CloseRequested 兜底路径需要调用 domain 编排（trash_sticky_and_notify），但
// infra 不得反向依赖 app/domain（spec-architecture §A1）。改为 infra 定义回调槽，
// app 层启动 wiring 时注入实现。

// ── 0.21.14：窗口事件回调类型 ─────────────────────────────────────────────
//
// 与 StickyCloseFallback 同模式：infra 定义回调容器类型，app 层注入闭包实现，
// infra 层通过 Tauri managed state `try_state` 取出并调用。
// 这样 infra 不反向依赖 app/domain。

/// chat 窗口关闭回调：`(app) -> ()`，在 CloseRequested 事件中调用。
pub struct ChatCloseCallback(pub std::sync::Arc<dyn Fn(&AppHandle) + Send + Sync>);

/// welcome 窗口关闭回调：`(app) -> ()`（async spawn 中调用）。
pub struct WelcomeCloseCallback(pub std::sync::Arc<dyn Fn(&AppHandle) + Send + Sync>);

/// 便签 spare 关闭回调：`(app, sticky_id) -> ()`（async 中调用）。
type StickySpareCloseFn = std::sync::Arc<
    dyn Fn(&AppHandle, &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
        + Send
        + Sync,
>;
pub struct StickySpareCloseCallback(pub StickySpareCloseFn);

/// 便签窗口 CloseRequested 兜底关闭回调：参数为 (app, sticky_id)。
/// 实现自行决定异步执行方式；infra 只负责在兜底路径调用。
pub type StickyCloseFallback = std::sync::Arc<dyn Fn(&AppHandle, &str) + Send + Sync>;

static STICKY_CLOSE_FALLBACK: std::sync::OnceLock<StickyCloseFallback> = std::sync::OnceLock::new();

/// P0-2：便签关闭请求 ID 生成器（单调递增）。
/// 每次 Alt+F4/系统关闭生成唯一 id，前端 ack 时回传以匹配。
static STICKY_CLOSE_REQUEST_SEQ: AtomicU64 = AtomicU64::new(0);

/// P0-2：全局 ack channel 注册表。
/// CloseRequested handler 注册一个 oneshot::Sender，等待前端 sticky_close_ack 命令触发。
/// 前端 invoke sticky_close_ack 时，通过 request_id 查表发送信号，取消超时降级。
type AckMap = std::sync::Arc<
    std::sync::Mutex<std::collections::HashMap<u64, tokio::sync::oneshot::Sender<()>>>,
>;
static STICKY_CLOSE_ACK_MAP: OnceLock<AckMap> = OnceLock::new();

fn ack_map() -> AckMap {
    STICKY_CLOSE_ACK_MAP
        .get_or_init(|| {
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()))
        })
        .clone()
}

/// P0-2：注册一个 request_id 对应的 ack sender。
/// 返回的 receiver 在 tokio::select! 中等待 ack 或超时降级。
fn register_sticky_close_ack(request_id: u64) -> tokio::sync::oneshot::Receiver<()> {
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let map = ack_map();
    map.lock().unwrap().insert(request_id, tx);
    rx
}

/// P0-2：前端 sticky_close_ack 命令调用此函数，触发对应 request_id 的 ack sender。
/// 取出后从 map 中删除（oneshot 只能发送一次）。
pub fn signal_sticky_close_ack(request_id: u64) -> bool {
    let map = ack_map();
    let mut guard = map.lock().unwrap();
    if let Some(tx) = guard.remove(&request_id) {
        let _ = tx.send(());
        true
    } else {
        false
    }
}

/// 注册便签兜底关闭回调（app 层启动 wiring 时调用，只应注册一次；重复注册被忽略）。
pub fn set_sticky_close_fallback(f: StickyCloseFallback) {
    if STICKY_CLOSE_FALLBACK.set(f).is_err() {
        tracing::warn!("set_sticky_close_fallback: 回调已注册，忽略重复注册");
    }
}

/// 显示便签窗口（0.16.8）。
///
/// 每条便签一个独立 Tauri 窗口，label 为 `sticky-{id}`（id 截断到 60 字符防止超长）。
/// 窗口位置、尺寸、置顶状态从 StickyNote 数据恢复。
/// 关闭按钮 = 隐藏（prevent_close），不销毁窗口——下次显示复用同一 webview。
///
/// **看门狗安全**：看门狗按 PID 判定，前台切到便签时 `fg_pid == self_pid`，主窗不会被误隐藏。
#[allow(clippy::too_many_arguments)]
pub fn show_sticky_window(
    app: &AppHandle,
    sticky_id: &str,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    always_on_top: bool,
    focus: bool,
) -> Result<(), String> {
    use tauri::{WebviewUrl, WebviewWindowBuilder};

    // 0.16.11：安全截断——按字符而非字节切片，避免非 ASCII ID 截断 panic。
    // sticky_id 实际都是 ASCII（generate_id 产 sticky_{nanos}），但做防御性编程。
    let truncated_id: String = sticky_id.chars().take(64).collect();
    let label = format!("sticky-{truncated_id}");

    // 0.18.4：新建便签（x=0 && y=0）定位到鼠标所在屏的工作区中心。
    // 此逻辑原先只在路径4（全新建窗口）中，但 N+1 预热机制下 spare 几乎总可用，
    // 新便签走路径3（借用 spare），导致跳过居中 → 定位到 (0,0) 角落。
    // 提到分支之前，确保所有路径一致居中。
    let (x, y) = if x == 0 && y == 0 {
        compute_center_position(width, height).unwrap_or((x, y))
    } else {
        (x, y)
    };

    let is_new = app.get_webview_window(&label).is_none();

    // 0.18.3 N+1：检查此 sticky 是否已借出在某个 spare 窗口中
    let borrowed_label = spare_borrow()
        .lock()
        .unwrap()
        .iter()
        .find(|(_, sid)| sid.as_str() == sticky_id)
        .map(|(l, _)| l.clone());

    let win = if !is_new {
        // 复用已有 sticky-{id} 窗口
        let (cx, cy, cw, ch) = clamp_sticky_geometry(x, y, width, height);
        let win = app.get_webview_window(&label).ok_or_else(|| {
            tracing::warn!(label = %label, "复用便签窗口时发现窗口已不存在");
            "便签窗口在复用时已不存在".to_string()
        })?;
        let scale = unsafe {
            let pt = POINT { x: cx, y: cy };
            let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            crate::platform::dpi::scale_factor(
                crate::platform::dpi::get_dpi_for_hmonitor(hmon),
            )
        };
        let _ = win.set_size(tauri::LogicalSize::new(
            cw as f64 / scale,
            ch as f64 / scale,
        ));
        let _ = win.set_position(tauri::PhysicalPosition::new(cx, cy));
        let _ = win.set_always_on_top(always_on_top);
        // 非置顶时显示在任务栏，让用户能找回便签；置顶时跳过任务栏
        let _ = win.set_skip_taskbar(always_on_top);
        let escaped_id = sticky_id
            .replace('\\', "\\\\")
            .replace('\'', "\\'")
            .replace('\n', "\\n")
            .replace('\r', "\\r");
        let _ = win.eval(format!(
            "if (window.__stickyReload) window.__stickyReload('{escaped_id}')"
        ));
        win
    } else if let Some(bl) = borrowed_label {
        // 复用已借出的 spare 窗口（同一便签再次唤起）
        tracing::debug!(sticky_id, spare_label = %bl, "sticky window: 复用已借出 spare");
        let (cx, cy, cw, ch) = clamp_sticky_geometry(x, y, width, height);
        let win = app
            .get_webview_window(&bl)
            .ok_or_else(|| "便签窗口在复用时已不存在".to_string())?;
        let scale = unsafe {
            let pt = POINT { x: cx, y: cy };
            let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            crate::platform::dpi::scale_factor(
                crate::platform::dpi::get_dpi_for_hmonitor(hmon),
            )
        };
        let _ = win.set_size(tauri::LogicalSize::new(
            cw as f64 / scale,
            ch as f64 / scale,
        ));
        let _ = win.set_position(tauri::PhysicalPosition::new(cx, cy));
        let _ = win.set_always_on_top(always_on_top);
        // 非置顶时显示在任务栏，让用户能找回便签；置顶时跳过任务栏
        let _ = win.set_skip_taskbar(always_on_top);
        let escaped_id = sticky_id
            .replace('\\', "\\\\")
            .replace('\'', "\\'")
            .replace('\n', "\\n")
            .replace('\r', "\\r");
        let _ = win.eval(format!(
            "if (window.__stickyReload) window.__stickyReload('{escaped_id}')"
        ));
        win
    } else {
        // 尝试借用空闲 spare
        let available_label = available_spare().lock().unwrap().take();
        if let Some(al) = available_label {
            // 借用预热窗口
            tracing::debug!(sticky_id, spare_label = %al, "sticky window: 借用预热 spare");
            spare_borrow()
                .lock()
                .unwrap()
                .insert(al.clone(), sticky_id.to_string());

            let (cx, cy, cw, ch) = clamp_sticky_geometry(x, y, width, height);
            let scale = unsafe {
                let pt = POINT { x: cx, y: cy };
                let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
                crate::platform::dpi::scale_factor(
                    crate::platform::dpi::get_dpi_for_hmonitor(hmon),
                )
            };
            let spare_win = app
                .get_webview_window(&al)
                .ok_or_else(|| "预热窗口不存在".to_string())?;
            let _ = spare_win.set_size(tauri::LogicalSize::new(
                cw as f64 / scale,
                ch as f64 / scale,
            ));
            let _ = spare_win.set_position(tauri::PhysicalPosition::new(cx, cy));
            let _ = spare_win.set_always_on_top(always_on_top);
            // 非置顶时显示在任务栏，让用户能找回便签；置顶时跳过任务栏
            let _ = spare_win.set_skip_taskbar(always_on_top);
            let escaped_id = sticky_id
                .replace('\\', "\\\\")
                .replace('\'', "\\'")
                .replace('\n', "\\n")
                .replace('\r', "\\r");
            let _ = spare_win.eval(format!(
                "if (window.__stickyReload) window.__stickyReload('{escaped_id}')"
            ));

            if let Ok(hwnd) = spare_win.hwnd() {
                let hwnd = HWND(hwnd.0 as _);
                install_sysmenu_blocker(hwnd);
                enable_rounded_corners(hwnd);
            }
            spare_win
                .show()
                .map_err(|e| format!("显示便签窗口失败: {e}"))?;
            let _ = spare_win.unminimize();
            if focus {
                spare_win
                    .set_focus()
                    .map_err(|e| format!("聚焦便签窗口失败: {e}"))?;
            }

            tracing::info!(sticky_id, focus, "sticky window: 已显示（预热借用）");

            // N+1：spare 被借用后，后台延迟创建新的备用窗口
            let app_clone = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(500)).await;
                create_sticky_spare(&app_clone);
                tracing::debug!("sticky-spare: N+1 补充完成");
            });

            return Ok(());
        }

        // 无可用 spare，创建新窗口（URL 带 sticky_id 参数）
        // P3-#22 fix: URL 编码防注入——sticky_id 来自前端任意字符串
        let encoded_id = sticky_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c.to_string()
                } else {
                    format!("%{:02X}", c as u32)
                }
            })
            .collect::<String>();
        let url = format!("sticky.html?id={encoded_id}");

        // 0.16.11：几何钳制——显示器拔插/分辨率变化后保证窗口至少部分可见
        let (cx, cy, cw, ch) = clamp_sticky_geometry(x, y, width, height);

        // 0.16.10 fix P0-#7: inner_size 接受逻辑像素，需将物理像素转换为逻辑
        let scale = unsafe {
            let pt = POINT { x: cx, y: cy };
            let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            crate::platform::dpi::scale_factor(
                crate::platform::dpi::get_dpi_for_hmonitor(hmon),
            )
        };
        let logical_w = cw as f64 / scale;
        let logical_h = ch as f64 / scale;

        let w = WebviewWindowBuilder::new(app, &label, WebviewUrl::App(url.into()))
            .title("便签")
            .inner_size(logical_w, logical_h)
            .min_inner_size(STICKY_MIN_W, STICKY_MIN_H)
            .position(cx as f64, cy as f64)
            .decorations(false)
            .transparent(false)
            .always_on_top(always_on_top)
            .skip_taskbar(always_on_top)
            .resizable(true)
            .focused(focus)
            .visible(true)
            // 0.17.7：background_color 设为默认黄色（与 --sticky-bg: #fff9c4 对齐），
            // 避免 CSS 加载前闪白 / 分数 DPI 下透明背景产生 tile seam。
            .background_color(tauri::window::Color(255, 249, 196, 255))
            .build()
            .map_err(|e| {
                tracing::warn!(error = %e, "sticky window: 创建失败");
                format!("创建便签窗口失败: {e}")
            })?;

        // 注册 CloseRequested handler：仅新窗口注册一次，避免复用时重复绑定
        //
        // 0.20.0：关闭 = 原子关闭工作流（空→删除，非空→保存+回收站）。
        // - 用户关闭（前端按钮/ESC）：前端直接调 closeStickyNote API，不走 CloseRequested。
        // - 此 handler 是兜底路径（系统 Alt+F4 等）：
        //   prevent_close → 请求前端 closeSticky()（前端成功后自行 hide）。
        //   WebView 不可用时有界超时降级到 fallback（基于已持久化的数据，不声称保存了未确认内容）。
        // - 应用退出：不 prevent_close，不修改 trashed
        // - spare 窗口回收不走此路径（spare 有独立的 CloseRequested handler）
        let label_owned = label.clone();
        let app_clone = app.clone();
        let sid = sticky_id.to_string();
        w.on_window_event(move |event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if IS_APP_EXITING.load(Ordering::SeqCst) {
                    // 应用退出：不 prevent_close，不修改 trashed
                    tracing::debug!(
                        sticky_id = %sid,
                        "sticky window: CloseRequested during app exit → 不修改 trashed"
                    );
                    return;
                }
                api.prevent_close();
                // P0-2：请求前端执行 closeSticky()——带 requestId 的 request/ack 协议。
                // 前端完成后 invoke sticky_close_ack，后端监听 STICKY_CLOSE_ACK 事件取消超时降级。
                // 区分 success/conflict/error：收到任何有效 ack 都不降级（conflict 时前端保持窗口）。
                let request_id = STICKY_CLOSE_REQUEST_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
                let eval_code = format!(
                    "if (typeof window.__stickyRequestClose === 'function') window.__stickyRequestClose({request_id});"
                );
                let frontend_ok = if let Some(w) = app_clone.get_webview_window(&label_owned) {
                    w.eval(&eval_code).is_ok()
                } else {
                    false
                };
                if frontend_ok {
                    tracing::debug!(
                        sticky_id = %sid,
                        request_id,
                        "sticky window: CloseRequested → prevent_close + 请求前端 closeSticky()"
                    );
                    // P0-2：有界超时降级——5s 未收到 ack 时才降级（留足慢 SQL 时间）。
                    // 收到 ack（success/conflict/error）时取消降级。
                    // conflict 时前端保持窗口可见是预期行为，不应当降级覆盖。
                    let app_c = app_clone.clone();
                    let sid_owned = sid.clone();
                    let label_for_timeout = label_owned.clone();
                    let mut ack_rx = register_sticky_close_ack(request_id);
                    tauri::async_runtime::spawn(async move {
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(5)) => {
                                if let Some(w) = app_c.get_webview_window(&label_for_timeout)
                                    && w.is_visible().unwrap_or(false) {
                                        tracing::warn!(
                                            sticky_id = %sid_owned,
                                            "便签关闭前端超时 5s 无 ack，降级到 fallback"
                                        );
                                        match STICKY_CLOSE_FALLBACK.get() {
                                            Some(fallback) => fallback(&app_c, &sid_owned),
                                            None => tracing::warn!(
                                                sticky_id = %sid_owned,
                                                "便签兜底关闭回调未注册，跳过"
                                            ),
                                        }
                                    }
                            }
                            _ = &mut ack_rx => {
                                tracing::debug!(
                                    sticky_id = %sid_owned,
                                    "sticky close ack 收到，取消超时降级"
                                );
                            }
                        }
                    });
                } else {
                    // WebView 不可用：直接降级到 fallback
                    tracing::warn!(
                        sticky_id = %sid,
                        "sticky window: WebView 不可用，降级到 fallback 关闭"
                    );
                    let app_c = app_clone.clone();
                    let sid_owned = sid.clone();
                    tauri::async_runtime::spawn(async move {
                        match STICKY_CLOSE_FALLBACK.get() {
                            Some(fallback) => fallback(&app_c, &sid_owned),
                            None => tracing::warn!(
                                sticky_id = %sid_owned,
                                "便签兜底关闭回调未注册，跳过"
                            ),
                        }
                    });
                    // WebView 不可用时 hide 可能不能执行，但尝试一下
                    if let Some(w) = app_clone.get_webview_window(&label_owned) {
                        let _ = w.hide();
                    }
                }
            }
        });
        w
    };

    // 系统菜单拦截 + 圆角
    if let Ok(hwnd) = win.hwnd() {
        let hwnd = HWND(hwnd.0 as _);
        install_sysmenu_blocker(hwnd);
        enable_rounded_corners(hwnd);
    }

    win.show().map_err(|e| format!("显示便签窗口失败: {e}"))?;
    let _ = win.unminimize();
    // 0.16.11：恢复路径（focus=false）不抢焦点，不影响主窗口 Alt+Space
    if focus {
        win.set_focus()
            .map_err(|e| format!("聚焦便签窗口失败: {e}"))?;
    }

    tracing::info!(sticky_id, focus, "sticky window: 已显示");
    Ok(())
}

/// 0.16.11：标记应用正在退出。
///
/// 在 `RunEvent::Exit` 时调用，让便签窗口的 CloseRequested handler 知道
/// 这是应用整体退出而非用户关闭单条便签。
pub fn set_app_exiting() {
    IS_APP_EXITING.store(true, Ordering::SeqCst);
    tracing::debug!("set_app_exiting: IS_APP_EXITING → true");
}

/// 0.17.6：设置主窗口 AI 活跃标志。
///
/// `active = true`：watchdog 跳过失焦隐藏，主窗口 AI 生成过程中不会被意外隐藏。
/// `active = false`：恢复正常 watchdog 行为。
///
/// 调用时机：`chat_prompt(target="main")` 成功后设 true；
/// Done/Error/abort/hide_window 时设 false。
pub fn set_main_ai_active(active: bool) {
    MAIN_WINDOW_AI_ACTIVE.store(active, Ordering::SeqCst);
    tracing::debug!(active, "set_main_ai_active: MAIN_WINDOW_AI_ACTIVE");
}

/// 0.17.6：查询主窗口 AI 是否活跃。
pub fn is_main_ai_active() -> bool {
    MAIN_WINDOW_AI_ACTIVE.load(Ordering::Relaxed)
}

/// 0.20.4：设置图片编辑器活跃标志。
///
/// `active = true`：watchdog 跳过 screenshot overlay 失焦隐藏，
/// 防止主窗口关闭或焦点切换导致编辑器被误关。
/// `active = false`：恢复正常 watchdog 行为。
///
/// 调用时机：`show_image_editor_window` 设 true；
/// `hide_image_editor_window` / `hide_screenshot_overlay` 设 false。
pub fn set_image_editor_active(active: bool) {
    IMAGE_EDITOR_ACTIVE.store(active, Ordering::SeqCst);
    tracing::debug!(active, "set_image_editor_active: IMAGE_EDITOR_ACTIVE");
}

/// 0.28.23：录制叠层模式开关（见 `OVERLAY_RECORD_ACTIVE`）。
/// 录制开始置 true；录制结束（stop/cancel）置 false 后再走 `hide_screenshot_overlay`。
pub fn set_overlay_record_active(active: bool) {
    OVERLAY_RECORD_ACTIVE.store(active, Ordering::SeqCst);
    tracing::debug!(active, "set_overlay_record_active: OVERLAY_RECORD_ACTIVE");
}

/// 录制叠层模式是否活跃（hide 路径兜底清理用）。
pub fn is_overlay_record_active() -> bool {
    OVERLAY_RECORD_ACTIVE.load(Ordering::Relaxed)
}

/// 找回正在录制的宿主，保留几何、穿透与当前会话，不抢被录应用焦点。
pub fn restore_recording_overlay(app: &AppHandle) -> Result<(), String> {
    use tauri::Manager;
    let win = app
        .get_webview_window("chord-screenshot")
        .ok_or_else(|| "录制控制窗口不存在，请停止录制后重试".to_string())?;
    if let Ok(hwnd) = win.hwnd() {
        apply_cloak(HWND(hwnd.0 as _), false);
        force_topmost(HWND(hwnd.0 as _));
    }
    win.show().map_err(|e| e.to_string())
}

/// 0.16.11：退出前 flush 所有便签窗口的未保存内容。
///
/// 前端有 500ms 内容防抖和 300ms 几何防抖。退出时 eval flush JS，
/// 让前端立即写入后端，避免丢失最近 500ms 的编辑。
///
/// **已知限制**（spec-frontend §5.4）：`eval()` 只提交脚本，不等待前端
/// `__stickyFlush` 的 Promise 完成。应用退出时无法等待 ack，因此最近
/// 防抖窗口内（≤500ms）的编辑可能丢失。这是 fire-and-forget eval 的
/// 固有限制，不在退出路径阻塞等待（避免无限延迟退出）。
/// 非退出路径的关闭已改用 `__stickyRequestClose` → `closeSticky()` 原子链路。
///
/// 返回 flush 的窗口数量。
pub fn flush_all_sticky_windows(app: &AppHandle) -> usize {
    let mut count = 0usize;
    for (label, win) in app.webview_windows() {
        if !label.starts_with("sticky-") || label == "sticky-manager" {
            continue;
        }
        // eval flush——前端 __stickyFlush 立即调用后端保存
        let _ = win.eval("if (window.__stickyFlush) window.__stickyFlush();");
        count += 1;
    }
    if count > 0 {
        tracing::debug!(
            count,
            "flush_all_sticky_windows: 已向 {} 个便签窗口发送 flush",
            count
        );
    }
    count
}

/// 计算便签在当前活跃显示器工作区的居中坐标（0.16.11；0.30.6 接入 `ActiveWindowOrCursor`）。
///
/// 新建便签时调用，让便签出现在用户当前关注的屏幕中心而非 (0,0) 角落；
/// 前台为桌面壳（`Progman`/`WorkerW`）、任务栏、最小化/cloaked 或全虚拟桌面壳窗口时
/// 自动回退光标所在显示器，避免点击副屏空白处后漂移回主屏。
/// 返回 (x, y) 物理像素。
pub fn center_of_active_monitor(width: i32, height: i32) -> (i32, i32) {
    match super::monitor_placement::resolve_target_monitor(
        super::monitor_placement::TargetMonitorPolicy::ActiveWindowOrCursor,
        None,
    ) {
        Ok(monitor) => monitor.work_area.center_origin(width, height),
        Err(error) => {
            tracing::debug!(%error, "center_of_active_monitor: 解析目标显示器失败，回退 (0, 0)");
            (0, 0)
        }
    }
}

/// 0.16.11：钳制便签窗口几何到可见工作区。
///
/// 显示器拔插、分辨率/DPI 变化后，存储的 (x, y) 可能指向不存在的显示器。
/// 使用 `MonitorFromPoint` 查找位置所在显示器，找不到时 fallback 到主屏，
/// 然后钳制到工作区内，确保窗口至少部分可见。
///
/// 返回值 `(x, y, width, height)` 为钳制后的物理像素。
fn clamp_sticky_geometry(x: i32, y: i32, width: i32, height: i32) -> (i32, i32, i32, i32) {
    // 保证尺寸合理
    let w = width.clamp(120, 4096);
    let h = height.clamp(80, 4096);

    unsafe {
        let pt = POINT { x, y };
        // 先尝试指定位置所在显示器，找不到则取主屏
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            // 极端 fallback：拿不到显示器信息，原样返回（尺寸已 clamp）
            return (x, y, w, h);
        }
        let work = mi.rcWork; // 工作区（排除任务栏）

        // 钳制到工作区：确保窗口至少 80x60 像素可见
        let min_visible_w = 80i32;
        let min_visible_h = 60i32;

        // X：如果窗口完全在 Work 区左侧，移到 work.left；
        //     完全在右侧，移到 work.right - min_visible_w；
        //     部分可见且可见部分 >= min_visible_w，保持不动；
        //     部分可见但可见部分 < min_visible_w，调整使其至少 min_visible_w 可见
        let cx = if x + w <= work.left + min_visible_w {
            // 窗口在左边界外或几乎不可见
            work.left
        } else if x >= work.right - min_visible_w {
            // 窗口在右边界外或几乎不可见
            (work.right - w).max(work.left)
        } else {
            // 至少部分可见，保持
            x
        };

        let cy = if y + h <= work.top + min_visible_h {
            work.top
        } else if y >= work.bottom - min_visible_h {
            (work.bottom - h).max(work.top)
        } else {
            y
        };

        tracing::trace!(
            orig_x = x,
            orig_y = y,
            orig_w = width,
            orig_h = height,
            clamped_x = cx,
            clamped_y = cy,
            clamped_w = w,
            clamped_h = h,
            work_left = work.left,
            work_top = work.top,
            work_right = work.right,
            work_bottom = work.bottom,
            "clamp_sticky_geometry: 钳制完成"
        );

        (cx, cy, w, h)
    }
}

/// 隐藏便签窗口（不删除数据）。
pub fn hide_sticky_window(app: &AppHandle, sticky_id: &str) -> Result<(), String> {
    if let Some(win) = get_sticky_window(app, sticky_id) {
        win.hide().map_err(|e| e.to_string())?;
        tracing::debug!(sticky_id, "sticky window: 已隐藏");
    }
    Ok(())
}

pub fn get_sticky_window(app: &AppHandle, sticky_id: &str) -> Option<WebviewWindow> {
    let truncated_id: String = sticky_id.chars().take(64).collect();
    let label = format!("sticky-{truncated_id}");
    if let Some(win) = app.get_webview_window(&label) {
        return Some(win);
    }

    // 0.18.3 N+1：显示中的便签可能借用了 sticky-spare-* 窗口。
    let borrowed_label = spare_borrow()
        .lock()
        .unwrap()
        .iter()
        .find(|(_, sid)| sid.as_str() == sticky_id)
        .map(|(label, _)| label.clone());
    borrowed_label.and_then(|label| app.get_webview_window(&label))
}

/// 销毁便签窗口（删除数据后调用）。
pub fn destroy_sticky_window(app: &AppHandle, sticky_id: &str) {
    let truncated_id: String = sticky_id.chars().take(64).collect();
    let label = format!("sticky-{truncated_id}");
    if let Some(win) = app.get_webview_window(&label) {
        // 用 destroy() 而非 close()——close() 会触发 CloseRequested 被 prevent_close 拦截
        let _ = win.destroy();
        tracing::debug!(sticky_id, "sticky window: 已销毁");
    }
    // 0.18.3 N+1：也检查借出的 spare 窗口
    let borrowed_label = spare_borrow()
        .lock()
        .unwrap()
        .iter()
        .find(|(_, sid)| sid.as_str() == sticky_id)
        .map(|(l, _)| l.clone());
    if let Some(bl) = borrowed_label {
        spare_borrow().lock().unwrap().remove(&bl);
        if let Some(win) = app.get_webview_window(&bl) {
            let _ = win.destroy();
        }
        tracing::debug!(sticky_id, spare_label = %bl, "sticky spare: 已销毁借出窗口");
    }
}

/// 显示语音录音 mini overlay（0.10 G2）。
/// 独立 webview 窗口，不抢焦点（WS_EX_NOACTIVATE）。
///
/// 定位策略（0.23.x 跟随光标）：先用鼠标位置即时显示（0ms 反馈），`owner_hwnd`
/// 为 `Some`（G2 唤起前记忆的目标窗口）时再由后台线程查询该窗口的文本光标矩形
/// 并精化定位（UIA 跨进程 COM 需几十 ms，不能阻塞显示主链路）；取不到光标
///（焦点不在文本）保持鼠标位置。`None` 表示保持鼠标定位（编辑器听写）。
pub fn show_voice_overlay(app: &AppHandle, owner_hwnd: Option<isize>) {
    const LABEL: &str = "voice-overlay";
    let (mx, my) = unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut pt);
        (pt.x, pt.y)
    };

    use tauri::{WebviewUrl, WebviewWindowBuilder};
    let result = get_or_create_window(app, LABEL, || {
        WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("voice-overlay.html".into()))
            .title("")
            .inner_size(VOICE_W, VOICE_H)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .shadow(false)
            .focused(false)
            .focusable(false)
            .visible(false)
            .build()
    });
    match result {
        Ok((_win, created)) => {
            let ready = activate_window_when_ready(app, LABEL, move |win| {
                // focused(false) 只控制首次创建；Tao show 会按内部 FOCUSABLE
                // 标记重写扩展样式，手动 apply_no_activate 会被覆盖。复用也须
                // 更新框架状态，保证显示、尺寸和置顶更新都保留 NOACTIVATE。
                win.set_focusable(false)
                    .map_err(|error| format!("设置 voice-overlay 不可聚焦失败: {error}"))?;
                // 复用时重置尺寸为默认值（上次可能被 autoResize 撑高）
                let _ = win.set_size(tauri::LogicalSize::new(VOICE_W, VOICE_H));
                let _ = win.set_position(tauri::PhysicalPosition::new(mx + 16, my + 16));
                let hwnd = win.hwnd().ok().map(|hwnd| HWND(hwnd.0 as _));
                if let Some(hwnd) = hwnd {
                    apply_no_activate(hwnd);
                }
                win.show()
                    .map_err(|error| format!("显示 voice-overlay 失败: {error}"))?;
                // hidden WebView2 复用后，Tauri 的 always_on_top 标记不一定会
                // 重新把 HWND 提到 topmost 带顶部。任务栏本身也是 topmost，
                // 所以必须在 show 之后用 Win32 重申，同时保留 NOACTIVATE。
                if let Some(hwnd) = hwnd {
                    force_topmost(hwnd);
                }
                clamp_to_work_area(&win);
                if let Some(owner) = owner_hwnd
                    && let Some(hwnd) = hwnd {
                        spawn_voice_overlay_caret_refine(hwnd, owner);
                    }
                Ok(())
            });
            match ready {
                Ok(ready) => {
                    tracing::debug!(created, deferred = !ready, "voice-overlay: 显示已调度");
                }
                Err(error) => {
                    tracing::warn!(%error, "voice-overlay: 激活失败");
                }
            }
        }
        Err(e) => tracing::warn!(error = %e, "voice-overlay: 创建失败"),
    }
}

/// 隐藏语音录音 mini overlay。
pub fn hide_voice_overlay(app: &AppHandle) {
    cancel_pending_window_activation("voice-overlay");
    if let Some(win) = app.get_webview_window("voice-overlay") {
        let _ = win.hide();
    }
}

/// 后台查询目标窗口的文本光标，把语音浮窗从鼠标位置精化到光标处（0.23.x 跟随光标）。
///
/// `owner_hwnd` = G2 唤起前记忆的目标窗口——查询锁定它而非当前前台，避免
/// 自家窗口抢占前台后取到自己的"光标"。查询在后台线程完成（UIA 跨进程 COM
/// 几十 ms），绝不在显示主链路上等待。查询完成时浮窗可能已隐藏（用户已松键），
/// 此时直接放弃；窗口句柄失效则 SetWindowPos 自然失败，无害。
fn spawn_voice_overlay_caret_refine(hwnd: HWND, owner_hwnd: isize) {
    let hwnd_raw = hwnd.0 as isize;
    let spawned = std::thread::Builder::new()
        .name("voice-caret".into())
        .spawn(move || {
            let Some(caret) = crate::platform::caret::get_caret_rect_for(Some(owner_hwnd))
            else {
                tracing::debug!(owner_hwnd, "voice-overlay: 未取到目标窗口光标，保持鼠标定位");
                return;
            };
            refine_voice_overlay_position(HWND(hwnd_raw as *mut _), &caret);
        });
    if let Err(error) = spawned {
        tracing::debug!(%error, "voice-caret 线程启动失败，保持鼠标定位");
    }
}

/// 把语音浮窗定位到 caret 附近：优先文本行下方，贴近工作区底部时翻到行上方，
/// 并 clamp 到光标所在显示器的工作区。只挪位置不动尺寸/层级，不抢焦点。
fn refine_voice_overlay_position(hwnd: HWND, caret: &RECT) {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        let mut window_rect = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut window_rect).is_err() {
            return;
        }
        let width = window_rect.right - window_rect.left;
        let height = window_rect.bottom - window_rect.top;

        let anchor = POINT {
            x: caret.left,
            y: caret.bottom,
        };
        let hmon = MonitorFromPoint(anchor, MONITOR_DEFAULTTONEAREST);
        let mut monitor_info: MONITORINFO = std::mem::zeroed();
        monitor_info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if !GetMonitorInfoW(hmon, &mut monitor_info).as_bool() {
            return;
        }
        let work = monitor_info.rcWork;

        const GAP: i32 = 4;
        let below_y = caret.bottom + GAP;
        let y = if below_y + height <= work.bottom {
            below_y
        } else {
            (caret.top - GAP - height).max(work.top)
        };
        let new_x = caret.left.clamp(work.left, (work.right - width).max(work.left));
        let new_y = y.clamp(work.top, (work.bottom - height).max(work.top));

        let _ = SetWindowPos(
            hwnd,
            None,
            new_x,
            new_y,
            0,
            0,
            SET_WINDOW_POS_FLAGS(SWP_NOSIZE.0 | SWP_NOZORDER.0 | SWP_NOACTIVATE.0),
        );
        tracing::debug!(
            new_x,
            new_y,
            caret_left = caret.left,
            caret_top = caret.top,
            "voice-overlay: 已精化到光标位置"
        );
    }
}

/// 显示截图覆盖窗（0.8.7 §九）。
///
/// **前置条件**：调用方已通过 `screenshot::begin_session()` 完成截屏，SESSION 中
/// 已有位图；`meta` 是该 session 的元数据（物理像素坐标 + 尺寸）。
///
/// 流程：构建 overlay → SetWindowPos 按物理像素强制定位（绕开 Tauri 逻辑像素接口）
/// → 前端通过 `blink-screenshot://capture` 协议只读 SESSION 拿 PNG。
/// 前端拿到图后先铺暗色蒙版，用户拖选才显示亮区；ESC / 失焦 / 确认走 command 层。
pub fn show_screenshot_overlay(
    app: &AppHandle,
    meta: crate::platform::screenshot::ScreenCaptureMeta,
) -> Result<(), String> {
    super::scroll_capture::reset_capture_input(app);
    use tauri::{WebviewUrl, WebviewWindowBuilder};
    const LABEL: &str = "chord-screenshot";

    // ⚠️ 临时打桩日志（0.19.14 性能排查用），收尾时清理
    let t0 = std::time::Instant::now();

    // 0.25.14-fix：注入 show 时刻的真实光标位置（虚拟屏幕物理像素坐标，
    // 副屏在左侧时为负值——不能用 -1 做哨兵）。前端窗口列表就绪后的
    // 「主动补预选」用它定位——Alt+A 唤起时用户通常不动鼠标，等第一个
    // mousemove 才出预选框会有「预选迟到一拍」的观感。拿不到光标时
    // 注入 null（合法 JS 字面量），前端跳过补选。
    let (cursor_x_js, cursor_y_js) = match cursor_pos_virtual() {
        Some((x, y)) => (x.to_string(), y.to_string()),
        None => ("null".to_string(), "null".to_string()),
    };

    // 注入原始物理显示器矩形（physicalDisplays），前端用 canvas 实测 renderScale 转换 CSS。
    // overlayDpi 仅诊断用，不参与坐标变换。
    // **复用窗口时序**：place → show → 主线程后置（bounds 同步 + focus + 单次原子 session init）。
    // tao::Window::show() 是异步投递到主线程的；把 set_focus / bounds 兜底同步 / eval 排在
    // show 之后的同一主线程队列中，确保 ShowWindow(SW_SHOW)（及其可能触发的延迟 WM_DPICHANGED）
    // 先落地、WindowFlags::VISIBLE 已置位，再激活焦点并启动前端会话。
    if let Some(win) = app.get_webview_window(LABEL) {
        let active_display = crate::platform::screenshot::active_display_index();
        let mut overlay_dpi = 96u32;
        let mut win_dpi = 96u32;
        if let Ok(hwnd) = win.hwnd() {
            let raw_hwnd = HWND(hwnd.0 as _);
            // 0.19.14：撤销 hide_screenshot_overlay 设的 cloak，否则 show 后窗口不可见
            apply_cloak(raw_hwnd, false);
            // 钉扎本会话虚拟桌面矩形 + 拦截 WM_DPICHANGED（必须先于 place，见函数注释）
            pin_screenshot_overlay_geometry(
                app,
                hwnd.0 as isize,
                meta.virtual_x,
                meta.virtual_y,
                meta.width,
                meta.height,
            );
            // 2. place
            place_at_physical(
                raw_hwnd,
                meta.virtual_x,
                meta.virtual_y,
                meta.width,
                meta.height,
            );
            assert_screenshot_overlay_rect(app, hwnd.0 as isize);
            // 0.20.4-fix：图片编辑器可能用 cancel_topmost 取消了置顶，
            // 截图 overlay 必须恢复 topmost 以覆盖全屏。
            force_topmost(raw_hwnd);
            overlay_dpi = crate::platform::dpi::get_dpi_for_hwnd(raw_hwnd);
            win_dpi = unsafe { GetDpiForWindow(raw_hwnd) };
        }
        let t_place = t0.elapsed();
        let displays_json = build_physical_displays_json();
        tracing::debug!(
            overlay_dpi,
            win_dpi,
            physical_displays = %displays_json,
            "show_screenshot_overlay (reuse): physical displays injected"
        );
        let fg_hwnd = crate::platform::screenshot::session_fg_hwnd().unwrap_or(0);
        let session_js = format!(
            "window.__blinkStartScreenshotSession && window.__blinkStartScreenshotSession({{ vx: {}, vy: {}, w: {}, h: {}, overlayDpi: {}, fgHwnd: {}, activeDisplay: {}, cursorX: {}, cursorY: {}, physicalDisplays: {} }}, {});",
            meta.virtual_x,
            meta.virtual_y,
            meta.width,
            meta.height,
            overlay_dpi,
            fg_hwnd,
            active_display,
            cursor_x_js,
            cursor_y_js,
            displays_json,
            active_display,
        );
        let ready = activate_window_when_ready(app, LABEL, move |win| {
            activate_screenshot_overlay_window(win, session_js)
        })?;
        let t_show = t0.elapsed();
        tracing::info!(
            total_ms = t0.elapsed().as_millis() as u64,
            place_ms = t_place.as_millis() as u64,
            show_focus_ms = (t_show - t_place).as_millis() as u64,
            path = "reuse",
            deferred = !ready,
            "show_screenshot_overlay 完成"
        );
        return Ok(());
    }

    // 首次构建：inner_size / position 会被后续 SetWindowPos 覆盖，这里只是让 Tauri 别报参数错。
    let t_build_start = t0.elapsed();
    let (win, created) = get_or_create_window(app, LABEL, || {
        WebviewWindowBuilder::new(
            app,
            LABEL,
            WebviewUrl::App("chord-screenshot.html?preheat=1".into()),
        )
        .title("")
        .inner_size(meta.width as f64, meta.height as f64)
        .position(meta.virtual_x as f64, meta.virtual_y as f64)
        .decorations(false)
        .resizable(false) // 禁用原生 resize 边框，防止屏幕边缘出现 resize 双箭头并误触 blur
        .transparent(true) // 透明背景，让 canvas 上的桌面截图独占视觉
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .focused(false)
        .visible(false)
        .build()
    })?;
    let t_build = t0.elapsed();

    if let Ok(hwnd) = win.hwnd() {
        let raw_hwnd = HWND(hwnd.0 as _);
        if !created {
            apply_cloak(raw_hwnd, false);
        }
        // 钉扎虚拟桌面矩形 + 拦截 WM_DPICHANGED——首建路径 DPI 关联翻转概率最高，
        // 必须先于 place 安装（tao 的按 scale 重算会把跨屏矩形改小，见钉扎模块注释）
        pin_screenshot_overlay_geometry(
            app,
            hwnd.0 as isize,
            meta.virtual_x,
            meta.virtual_y,
            meta.width,
            meta.height,
        );
        place_at_physical(
            raw_hwnd,
            meta.virtual_x,
            meta.virtual_y,
            meta.width,
            meta.height,
        );
        assert_screenshot_overlay_rect(app, hwnd.0 as isize);
        force_topmost(raw_hwnd);
    }
    let t_place = t0.elapsed();
    // place 后读窗口实际 DPI（仅诊断用）
    let (overlay_dpi, win_dpi) = win
        .hwnd()
        .ok()
        .map(|h| {
            let raw = HWND(h.0 as _);
            (
                crate::platform::dpi::get_dpi_for_hwnd(raw),
                unsafe { GetDpiForWindow(raw) },
            )
        })
        .unwrap_or((96, 96));
    let displays_json = build_physical_displays_json();
    tracing::debug!(
        overlay_dpi,
        win_dpi,
        physical_displays = %displays_json,
        "show_screenshot_overlay (first build): physical displays injected"
    );
    let fg_hwnd = crate::platform::screenshot::session_fg_hwnd().unwrap_or(0);
    let active_display = crate::platform::screenshot::active_display_index();
    let session_js = format!(
        "window.__blinkStartScreenshotSession({{ vx: {}, vy: {}, w: {}, h: {}, overlayDpi: {}, fgHwnd: {}, activeDisplay: {}, cursorX: {}, cursorY: {}, physicalDisplays: {} }}, {});",
        meta.virtual_x,
        meta.virtual_y,
        meta.width,
        meta.height,
        overlay_dpi,
        fg_hwnd,
        active_display,
        cursor_x_js,
        cursor_y_js,
        displays_json,
        active_display,
    );
    let ready = activate_window_when_ready(app, LABEL, move |win| {
        activate_screenshot_overlay_window(win, session_js)
    })?;

    tracing::info!(
        total_ms = t0.elapsed().as_millis() as u64,
        pre_ms = t_build_start.as_millis() as u64,
        build_ms = (t_build - t_build_start).as_millis() as u64,
        place_ms = (t_place - t_build).as_millis() as u64,
        path = "first_build",
        created,
        deferred = !ready,
        "show_screenshot_overlay 完成"
    );

    Ok(())
}

/// 图片编辑器初始化脚本携带的会话信息（0.31.8）。
///
/// 前端只拿到会话身份与提交目标的种类，用来显示确认按钮文案并在提交时回传；
/// 目标的身份（面板条目 id、贴图标签与版本）留在应用层会话里，不经前端周转。
pub struct ImageEditorInit<'a> {
    /// 前端初始化路径与取消路由依据的来源种类：`clipboard` / `history` / `pin`。
    pub kind: &'a str,
    pub session_ref: &'a str,
    pub generation: u64,
    /// 提交目标种类：`clipboard` / `pin` / `panel_image`。
    pub target: &'a str,
}

/// 显示来源无关的用户图片编辑窗口。
///
/// 复用截图 overlay 的预热 WebView，但不创建或读取截图 SESSION。图片字节由独立的
/// `image_editor` 载荷提供，前端从 `/editor` 协议路径初始化完整图片画布。
///
/// `init` 随初始化脚本写进 `window.__blinkEditorSource`：`kind` 是来源（clipboard /
/// history / pin），前端据此走不同初始化路径；会话身份与目标种类供前端提交时回传。
///
/// `source_label` 仅贴图来源传入原 pin 窗口 label：编辑器摆到它所在的屏，并在
/// 编辑期间降级它的置顶。目标身份留在应用层会话，这里只用于摆放窗口。
pub fn show_image_editor_window(
    app: &AppHandle,
    image: crate::platform::image_editor::ImageEditorMeta,
    source_label: Option<&str>,
    init: ImageEditorInit<'_>,
) -> Result<(), String> {
    super::scroll_capture::reset_capture_input(app);
    use tauri::{WebviewUrl, WebviewWindowBuilder};
    const LABEL: &str = "chord-screenshot";
    let t0 = std::time::Instant::now();

    // 图片编辑器借用同一 HWND；下方会在 place 前改写钉扎矩形为目标单屏，无需解钉交给 tao 乱缩。

    let displays = crate::platform::screenshot::list_displays();
    // pin 来源：编辑器摆到 pin 所在显示器。原固定主屏——跨 DPI 屏时图片按编辑器
    // 所在屏的比例换算 CSS 尺寸，pin 图的视觉尺寸会随之放大/缩小（保存无损，
    // 但编辑观感错误）；摆回来源屏后「图片像素 1:1 物理」即 pin 的原始观感。
    let source_display = match source_label {
        Some(label) if init.kind == "pin" => pin_window_display(app, label, &displays),
        _ => None,
    };
    let display = source_display
        .or_else(|| displays.iter().find(|display| display.primary).cloned())
        .or_else(|| displays.first().cloned());
    let meta = display
        .map(
            |display| crate::platform::screenshot::ScreenCaptureMeta {
                virtual_x: display.x,
                virtual_y: display.y,
                width: display.w,
                height: display.h,
            },
        )
        .unwrap_or(crate::platform::screenshot::ScreenCaptureMeta {
            virtual_x: 0,
            virtual_y: 0,
            width: image.width.max(640),
            height: image.height.max(480),
        });

    let (win, created) = get_or_create_window(app, LABEL, || {
        WebviewWindowBuilder::new(
            app,
            LABEL,
            WebviewUrl::App("chord-screenshot.html?preheat=1".into()),
        )
        .title("")
        .inner_size(meta.width as f64, meta.height as f64)
        .position(meta.virtual_x as f64, meta.virtual_y as f64)
        .decorations(false)
        .resizable(false) // 与截图 overlay 保持一致：禁用原生 resize 边框
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .focused(false)
        .visible(false)
        .build()
    })?;

    let mut overlay_dpi = 96u32;
    if let Ok(hwnd) = win.hwnd() {
        let hwnd_raw = hwnd.0 as isize;
        let hwnd = HWND(hwnd.0 as _);
        // 0.20.4：撤销 hide_screenshot_overlay 可能设置的 DWM cloak，
        // 否则窗口 show 后在 DWM 合成器层面仍不可见（症状：窗口"打开"了但看不到画面）。
        if !created {
            apply_cloak(hwnd, false);
        }
        // 编辑会话矩形也纳入钉扎：overlay 常驻上次矩形对应的 DPI 关联（预热预摆位
        // 后常驻副屏 DPI），place 到单屏矩形会翻转窗口 DPI，tao 按 WM_DPICHANGED
        // 建议矩形重算会改写单屏矩形，前端「meta 物理 wh / 视口 wh」重推 renderScale
        // 即失配（编辑图片放大/缩小）。与截图会话同一时序约定：钉扎先于 place。
        pin_screenshot_overlay_geometry(
            app,
            hwnd_raw,
            meta.virtual_x,
            meta.virtual_y,
            meta.width,
            meta.height,
        );
        place_at_physical(
            hwnd,
            meta.virtual_x,
            meta.virtual_y,
            meta.width,
            meta.height,
        );
        assert_screenshot_overlay_rect(app, hwnd_raw);
        overlay_dpi = crate::platform::dpi::get_dpi_for_hwnd(hwnd);
    }
    let displays_json = build_physical_displays_json();
    let init_js = format!(
        "window.__blinkScreenMeta = {{ vx: {}, vy: {}, w: {}, h: {}, overlayDpi: {}, fgHwnd: 0, physicalDisplays: {} }}; window.__blinkEditorSource = {{ kind: '{}', sessionRef: '{}', generation: {}, target: '{}' }}; window.__blinkOpenImageEditor && window.__blinkOpenImageEditor();",
        meta.virtual_x,
        meta.virtual_y,
        meta.width,
        meta.height,
        overlay_dpi,
        displays_json,
        init.kind,
        init.session_ref,
        init.generation,
        init.target,
    );
    let app_for_activation = app.clone();
    let source_label_owned = source_label.map(str::to_string);
    let image_width = image.width;
    let image_height = image.height;
    let ready = activate_window_when_ready(app, LABEL, move |win| {
        win.eval(&init_js).map_err(|e| e.to_string())?;
        // 0.20.x：pin 来源编辑——先降级原 pin 窗口（取消置顶），再 show 编辑器。
        // 顺序很关键：编辑器 show 时是 topmost，随后 cancel_topmost 落到非置顶带顶部，
        // 仍压在已降级的 pin 之上。
        if let Some(label) = source_label_owned.as_deref() {
            demote_pin_for_editor(&app_for_activation, label);
        }
        win.show().map_err(|e| e.to_string())?;
        if let Ok(hwnd) = win.hwnd() {
            // 图片编辑器不强制置顶，允许用户参考其他窗口内容。
            cancel_topmost(HWND(hwnd.0 as _));
        }
        if let Err(error) = win.set_focus() {
            tracing::warn!(%error, "图片编辑窗口 focus 失败");
        }
        set_image_editor_active(true);
        tracing::info!(
            created,
            width = image_width,
            height = image_height,
            elapsed_ms = t0.elapsed().as_millis() as u64,
            "用户图片编辑窗口已显示"
        );
        Ok(())
    })?;
    if !ready {
        tracing::debug!(created, "图片编辑窗口等待前端 Ready");
    }
    Ok(())
}

/// pin 来源编辑：取 pin 窗口中心所在显示器（找不到窗口 / 矩形 / 所属屏时返回
/// None，调用方回退主屏）。
fn pin_window_display(
    app: &AppHandle,
    label: &str,
    displays: &[crate::platform::screenshot::DisplayGeometry],
) -> Option<crate::platform::screenshot::DisplayGeometry> {
    let win = app.get_webview_window(label)?;
    let hwnd = win.hwnd().ok()?;
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(HWND(hwnd.0 as _), &mut rect) }.is_err() {
        return None;
    }
    let (cx, cy) = ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2);
    displays
        .iter()
        .find(|d| cx >= d.x && cx < d.x + d.w as i32 && cy >= d.y && cy < d.y + d.h as i32)
        .cloned()
}

/// 构造 `__blinkScreenMeta.physicalDisplays` 字段的 JS 数组字面量。
///
/// 注入原始物理显示器矩形（虚拟屏幕坐标系），不做任何 DPI 折算。
/// 前端用 canvas 实测的 renderScale 负责物理↔CSS 转换。
///
/// 失败时返回空数组 `[]`，前端按"无 displays 信息"降级到虚拟屏幕 clamp。
fn build_physical_displays_json() -> String {
    let displays = crate::platform::screenshot::list_displays();
    if displays.is_empty() {
        return "[]".to_string();
    }
    let items: Vec<String> = displays
        .iter()
        .map(|d| {
            format!(
                "{{ x: {}, y: {}, w: {}, h: {}, primary: {}, dpi: {} }}",
                d.x, d.y, d.w, d.h, d.primary, d.dpi
            )
        })
        .collect();
    format!("[{}]", items.join(", "))
}

/// 单测：验证 `build_physical_displays_json` 格式和物理几何注入。
#[cfg(test)]
mod tests_display_geometry {
    /// scale_factor 基础数学验证（仍用于诊断日志的正确性保证）。
    #[test]
    fn test_scale_factor_math() {
        assert_eq!(crate::platform::dpi::scale_factor(96), 1.0);
        assert!((crate::platform::dpi::scale_factor(144) - 1.5).abs() < 1e-9);
        assert!((crate::platform::dpi::scale_factor(192) - 2.0).abs() < 1e-9);
        assert_eq!(crate::platform::dpi::scale_factor(0), 1.0);
    }

    /// build_physical_displays_json 格式验证：返回合法 JS 数组，每项含物理坐标 + dpi 字段。
    #[test]
    fn test_build_physical_displays_json_format() {
        let json = super::build_physical_displays_json();
        assert!(
            json.starts_with('[') && json.ends_with(']'),
            "应为 JS 数组字面量"
        );
        if json != "[]" {
            assert!(json.contains("dpi:"), "每项应含 dpi 字段");
            assert!(json.contains("primary:"), "每项应含 primary 字段");
            assert!(json.contains("x:"), "每项应含物理 x 字段");
        }
    }
}

/// 按物理像素强制定位窗口，覆盖 Tauri 逻辑像素接口的 DPI 缩放。
///
/// **为何要走 Win32 而非 Tauri 的 `set_size` + `set_position`**：
/// 当窗口跨过一块 DPI 不同的显示器时（如从主屏 150% 移到副屏 100%），
/// `set_position` 会触发 `WM_DPICHANGED`，tao 的窗口过程据此**按 DPI 比例
/// 重设窗口尺寸但不动位置**——与刚排队的 `set_size` 竞态，导致最终尺寸/位置
/// 不可预测（Tauri issue #3610 / #10263，无边框窗口尤甚）。`SetWindowPos` 一次
/// 原子地设定位置+尺寸，绕开 tao 的 WM_DPICHANGED 重设尺寸逻辑，所见即所得。
///
/// 用途：
/// - 截图 overlay 必须精确对齐虚拟屏幕物理像素（canvas.width 与窗口 CSS 尺寸比
///   值需与 DPR 匹配，否则选区坐标全歪）
/// - 右键菜单复用路径（窗口在主屏预热，需移到任意屏的物理坐标）
pub fn place_at_physical(hwnd: HWND, x: i32, y: i32, w: u32, h: u32) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            x,
            y,
            w as i32,
            h as i32,
            SET_WINDOW_POS_FLAGS(SWP_NOACTIVATE.0),
        );
    }
}

// ── 截图 overlay 几何钉扎（多屏混合 DPI 防底图错屏）────────────────────────
//
// 截图 overlay 是单一 HWND 跨整个虚拟桌面的无边框窗口，矩形铁则 = 虚拟桌面物理矩形。
// tao 在 WM_DPICHANGED 里会按「旧物理尺寸 ÷ 旧 scale × 新 scale」SetWindowPos 重算
// 窗口矩形（tao 0.35 event_loop.rs，allow_resize 对非 fullscreen/maximized 窗口恒真）：
// place_at_physical 铺好跨屏矩形后，若窗口 DPI 关联屏翻转，tao 的重算会把矩形改小/改大，
// 前端把整幅桌面底图画进错误尺寸的 viewport——多屏混合 DPI 下"首次截图底图被压铺到
// 单块屏"即此竞态（首次建窗路径才会翻转 DPI 关联，复用路径矩形稳定所以不复现）。
//
// 处置：截图会话期间给 HWND 装 comctl32 子类拦截 WM_DPICHANGED——顶回钉扎矩形并吞掉
// 消息（不进 DefSubclassProc，tao 不再重算）；place 后再排一次主线程矩形校验兜底
// 拦截未覆盖的竞态窗口。图片编辑器复用同一 HWND 但只摆单屏矩形，编辑会话先解除
// 钉扎，DPI 变化走 tao 默认行为。
//
// 线程模型：子类回调在主线程（窗口属主线程）触发；钉扎矩形走原子量，命令线程
// place 前写、主线程回调读。comctl32 子类必须装在窗口属主线程上，故经
// run_on_main_thread 安装。

/// 子类 ID（同 HWND 同 proc 需唯一，任意非零值）
const SCREENSHOT_OVERLAY_SUBCLASS_ID: usize = 0xB11A_5C01;
/// 内部自定义消息：WM_DPICHANGED_AFTERPARENT / ShowWindow 之后补齐顶层与 WebView2 bounds。
const WM_APP_SYNC_OVERLAY_BOUNDS: u32 = WM_APP + 0x41;
/// 屏幕拓扑变化（WM_DISPLAYCHANGE）后的防抖延迟（等 Windows 多屏切换稳定）。
const DISPLAY_CHANGE_DEBOUNCE_MS: u64 = 450;

/// 钉扎矩形 + 激活标志。先写矩形再置 active，保证回调读到的总是完整矩形。
static OVERLAY_PIN_X: AtomicI32 = AtomicI32::new(0);
static OVERLAY_PIN_Y: AtomicI32 = AtomicI32::new(0);
static OVERLAY_PIN_W: AtomicI32 = AtomicI32::new(0);
static OVERLAY_PIN_H: AtomicI32 = AtomicI32::new(0);
static OVERLAY_PIN_ACTIVE: AtomicBool = AtomicBool::new(false);
/// 已装子类的 HWND（isize）。窗口销毁重建后按 HWND 变化重装。
static OVERLAY_SUBCLASSED_HWND: AtomicIsize = AtomicIsize::new(0);
/// 合并去重标志：避免短时间内重复投递 WM_APP_SYNC_OVERLAY_BOUNDS。
static OVERLAY_BOUNDS_SYNC_PENDING: AtomicBool = AtomicBool::new(false);
/// 供 WM_DISPLAYCHANGE 回调触发防抖预摆位的 AppHandle（首次装子类时写入）。
static OVERLAY_APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();
/// 屏幕拓扑变化防抖代次：连续 WM_DISPLAYCHANGE 只执行最后一次重摆位。
static DISPLAY_CHANGE_GEN: AtomicU64 = AtomicU64::new(0);

#[inline]
fn rect_tuple(rect: RECT) -> (i32, i32, i32, i32) {
    (
        rect.left,
        rect.top,
        rect.right - rect.left,
        rect.bottom - rect.top,
    )
}

#[inline]
fn pack_lparam_i16(low: i32, high: i32) -> LPARAM {
    let lo = (low.clamp(i16::MIN as i32, i16::MAX as i32) as i16) as u16 as usize;
    let hi = (high.clamp(i16::MIN as i32, i16::MAX as i32) as i16) as u16 as usize;
    LPARAM(((hi << 16) | lo) as isize)
}

fn virtual_desktop_rect(
    displays: &[crate::platform::screenshot::DisplayGeometry],
) -> Option<(i32, i32, u32, u32)> {
    if displays.is_empty() {
        return None;
    }
    let min_x = displays.iter().map(|d| d.x).min()?;
    let min_y = displays.iter().map(|d| d.y).min()?;
    let max_right = displays.iter().map(|d| d.x + d.w as i32).max()?;
    let max_bottom = displays.iter().map(|d| d.y + d.h as i32).max()?;
    let w = (max_right - min_x).max(0) as u32;
    let h = (max_bottom - min_y).max(0) as u32;
    if w == 0 || h == 0 {
        return None;
    }
    Some((min_x, min_y, w, h))
}

fn first_child_rect(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    let child = unsafe { GetWindow(hwnd, GW_CHILD) }.ok()?;
    if child.0.is_null() {
        return None;
    }
    let mut rc = RECT::default();
    unsafe { GetWindowRect(child, &mut rc) }.ok()?;
    Some(rect_tuple(rc))
}

fn load_overlay_pin() -> (i32, i32, i32, i32) {
    (
        OVERLAY_PIN_X.load(Ordering::SeqCst),
        OVERLAY_PIN_Y.load(Ordering::SeqCst),
        OVERLAY_PIN_W.load(Ordering::SeqCst),
        OVERLAY_PIN_H.load(Ordering::SeqCst),
    )
}

/// 在子类回调中强制同步 WebView2 容器子窗与 wry 的 ICoreWebView2Controller bounds。
///
/// 原因：顶层 HWND 物理尺寸未变（drifted=false）时，WM_DPICHANGED 内重调 SetWindowPos
/// 不会触发新的 WM_SIZE/WM_MOVE；而 wry 只在 WM_SIZE 调 controller.SetBounds、只在 WM_MOVE
/// 调 NotifyParentWindowPositionChanged。跨 DPI 翻转（如 96→192）若漏掉这次同步，
/// WebView2 内部 RasterizationScale 切换后渲染区会与宿主物理矩形按 DPI 比例错配。
unsafe fn sync_overlay_webview_bounds_in_subclass(hwnd: HWND, pin: (i32, i32, i32, i32)) {
    let mut client = RECT::default();
    let (cw, ch) = if unsafe { GetClientRect(hwnd, &mut client) }.is_ok()
        && client.right > client.left
        && client.bottom > client.top
    {
        (client.right - client.left, client.bottom - client.top)
    } else {
        (pin.2.max(0), pin.3.max(0))
    };

    if let Ok(child) = unsafe { GetWindow(hwnd, GW_CHILD) }
        && !child.0.is_null()
    {
        let _ = unsafe {
            SetWindowPos(
                child,
                None,
                0,
                0,
                cw,
                ch,
                SET_WINDOW_POS_FLAGS(SWP_NOZORDER.0 | SWP_NOACTIVATE.0),
            )
        };
    }

    // 经 DefSubclassProc 转发给下一层 wry::parent_subclass_proc，驱动 SetBounds + NotifyParentWindowPositionChanged
    let _ = unsafe {
        DefSubclassProc(
            hwnd,
            WM_SIZE,
            WPARAM(SIZE_RESTORED as usize),
            pack_lparam_i16(cw, ch),
        )
    };
    let _ = unsafe { DefSubclassProc(hwnd, WM_MOVE, WPARAM(0), pack_lparam_i16(pin.0, pin.1)) };
}

/// 投递一条异步同步消息到 overlay 窗口消息队列（去重合并）。
/// 保证在 WM_DPICHANGED_AFTERPARENT / ShowWindow 完成后再次对齐顶层与 WebView2 bounds。
fn request_overlay_bounds_sync(hwnd: HWND) {
    if OVERLAY_BOUNDS_SYNC_PENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Err(e) =
        unsafe { PostMessageW(Some(hwnd), WM_APP_SYNC_OVERLAY_BOUNDS, WPARAM(0), LPARAM(0)) }
    {
        OVERLAY_BOUNDS_SYNC_PENDING.store(false, Ordering::SeqCst);
        tracing::debug!(%e, "screenshot overlay: 投递 bounds 同步消息失败");
    }
}

/// 在主线程 FIFO 队列中严格位于 `win.show()` 之后执行 bounds 兜底同步、焦点获取与前端会话启动。
fn activate_screenshot_overlay_window(
    win: WebviewWindow,
    session_js: String,
) -> Result<(), String> {
    win.show()
        .map_err(|e| format!("显示截图 overlay 失败: {e}"))?;
    let win_for_post_show = win.clone();
    win.run_on_main_thread(move || {
        // 若在 show 与主线程回调之间会话已被取消（ESC / hide），跳过激活避免脏 eval。
        if crate::platform::screenshot::session_meta().is_none() {
            tracing::debug!("screenshot overlay: 会话已结束，跳过后置激活");
            return;
        }
        if let Ok(hwnd) = win_for_post_show.hwnd() {
            request_overlay_bounds_sync(HWND(hwnd.0 as _));
        }
        if let Err(e) = win_for_post_show.set_focus() {
            tracing::warn!(error = %e, "截图 overlay 聚焦失败");
        }
        if let Err(e) = win_for_post_show.eval(&session_js) {
            tracing::warn!(error = %e, "启动截图前端会话失败");
        }
    })
    .map_err(|e| format!("调度截图 overlay 激活失败: {e}"))?;
    Ok(())
}

/// 屏幕拓扑变化（如合盖 2→1、开盖 1→2）后防抖刷新隐藏的截图 overlay 摆位与 DPI 预热。
fn schedule_screenshot_overlay_display_change_refresh(app: AppHandle, generation: u64) {
    tauri::async_runtime::spawn(async move {
        sleep(Duration::from_millis(DISPLAY_CHANGE_DEBOUNCE_MS)).await;
        if DISPLAY_CHANGE_GEN.load(Ordering::SeqCst) != generation {
            return;
        }
        // 在 blocking 池枚举显示器，避免阻塞 tokio worker / UI 主线程
        let rect = match tokio::task::spawn_blocking(|| {
            let displays = crate::platform::screenshot::list_displays();
            virtual_desktop_rect(&displays)
        })
        .await
        {
            Ok(Some(r)) => r,
            _ => return,
        };
        if DISPLAY_CHANGE_GEN.load(Ordering::SeqCst) != generation {
            return;
        }
        let app_for_main = app.clone();
        let _ = app.run_on_main_thread(move || {
            if DISPLAY_CHANGE_GEN.load(Ordering::SeqCst) != generation {
                return;
            }
            if is_overlay_record_active()
                || IMAGE_EDITOR_ACTIVE.load(Ordering::Relaxed)
                || crate::platform::screenshot::session_meta().is_some()
            {
                tracing::debug!(
                    generation,
                    "display change refresh: overlay 会话活跃，跳过后台预摆位"
                );
                return;
            }
            let Some(win) = app_for_main.get_webview_window("chord-screenshot") else {
                return;
            };
            let Ok(hwnd_val) = win.hwnd() else {
                return;
            };
            let hwnd = HWND(hwnd_val.0 as _);
            if unsafe { IsWindowVisible(hwnd).as_bool() } {
                tracing::debug!(
                    generation,
                    "display change refresh: overlay 当前可见，跳过后台预摆位"
                );
                return;
            }
            let (x, y, w, h) = rect;
            OVERLAY_PIN_X.store(x, Ordering::SeqCst);
            OVERLAY_PIN_Y.store(y, Ordering::SeqCst);
            OVERLAY_PIN_W.store(w as i32, Ordering::SeqCst);
            OVERLAY_PIN_H.store(h as i32, Ordering::SeqCst);
            OVERLAY_PIN_ACTIVE.store(true, Ordering::SeqCst);
            place_at_physical(hwnd, x, y, w, h);
            // 若页面已就绪，执行一次 DWM Cloak 包裹的微暖渲染，把 Windows 11 推迟到
            // 下次 ShowWindow 的 WM_DPICHANGED 提前消化在后台（零闪现、不抢焦点）。
            let warmed = is_window_page_ready("chord-screenshot");
            if warmed {
                apply_cloak(hwnd, true);
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                apply_cloak(hwnd, false);
            }
            request_overlay_bounds_sync(hwnd);
            let win_dpi = unsafe { GetDpiForWindow(hwnd) };
            tracing::info!(
                generation,
                x,
                y,
                w,
                h,
                warmed,
                win_dpi,
                "display change refresh: chord-screenshot 已按最新拓扑重新预摆位"
            );
        });
    });
}

/// 截图 overlay 的 WM_DPICHANGED / WM_DISPLAYCHANGE 子类回调：
/// - 钉扎激活时拦截 WM_DPICHANGED：顶回虚拟桌面矩形、同步 WebView2 bounds 并吞掉消息；
/// - 收到 WM_APP_SYNC_OVERLAY_BOUNDS 时在 WM_DPICHANGED_AFTERPARENT / ShowWindow 后再同步一次；
/// - 收到 WM_DISPLAYCHANGE 时触发防抖后台预摆位（透传消息不吞）。
unsafe extern "system" fn screenshot_overlay_dpichanged_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uidsubclass: usize,
    _dwrefdata: usize,
) -> LRESULT {
    // tao 的 set_ignore_cursor_events(false) 会连带移除 WS_EX_LAYERED。
    // 全屏透明浮层因而被 Chromium 当作不透明遮挡，底下视频会停止呈现。
    // 在原生样式提交前保留录制浮层身份，穿透/焦点仍由框架原有标志控制。
    if msg == windows::Win32::UI::WindowsAndMessaging::WM_STYLECHANGING
        && wparam.0 as i32 == windows::Win32::UI::WindowsAndMessaging::GWL_EXSTYLE.0
        && OVERLAY_RECORD_ACTIVE.load(Ordering::SeqCst)
        && lparam.0 != 0
    {
        use windows::Win32::UI::WindowsAndMessaging::{STYLESTRUCT, WS_EX_LAYERED, WS_EX_TOOLWINDOW};
        let style = unsafe { &mut *(lparam.0 as *mut STYLESTRUCT) };
        style.styleNew |= WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0;
    }
    if msg == WM_DISPLAYCHANGE {
        if let Some(app) = OVERLAY_APP_HANDLE.get() {
            let generation = DISPLAY_CHANGE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
            tracing::debug!(
                generation,
                width = (lparam.0 & 0xFFFF) as u32,
                height = ((lparam.0 >> 16) & 0xFFFF) as u32,
                "screenshot overlay: WM_DISPLAYCHANGE 收到，调度防抖预摆位"
            );
            schedule_screenshot_overlay_display_change_refresh(app.clone(), generation);
        }
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    }
    if msg == WM_APP_SYNC_OVERLAY_BOUNDS {
        OVERLAY_BOUNDS_SYNC_PENDING.store(false, Ordering::SeqCst);
        if OVERLAY_PIN_ACTIVE.load(Ordering::SeqCst) {
            let pin = load_overlay_pin();
            let mut cur = RECT::default();
            let cur_ok = unsafe { GetWindowRect(hwnd, &mut cur) }.is_ok();
            let cur_tuple = rect_tuple(cur);
            if !cur_ok || cur_tuple != pin {
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        None,
                        pin.0,
                        pin.1,
                        pin.2,
                        pin.3,
                        SET_WINDOW_POS_FLAGS(
                            SWP_NOZORDER.0 | SWP_NOACTIVATE.0 | SWP_NOOWNERZORDER.0,
                        ),
                    )
                };
            }
            unsafe { sync_overlay_webview_bounds_in_subclass(hwnd, pin) };
            let child_after = first_child_rect(hwnd);
            let win_dpi = unsafe { GetDpiForWindow(hwnd) };
            tracing::debug!(
                win_dpi,
                pin = ?pin,
                current = ?cur_tuple,
                child_after = ?child_after,
                "screenshot overlay: post-DPI/show bounds sync 完成"
            );
        }
        return LRESULT(0);
    }
    if msg == WM_DPICHANGED && OVERLAY_PIN_ACTIVE.load(Ordering::SeqCst) {
        let pin = load_overlay_pin();
        let mut cur = RECT::default();
        let cur_ok = unsafe { GetWindowRect(hwnd, &mut cur) }.is_ok();
        let cur_tuple = rect_tuple(cur);
        let suggested = if lparam.0 != 0 {
            Some(rect_tuple(unsafe { *(lparam.0 as *const RECT) }))
        } else {
            None
        };
        let child_before = first_child_rect(hwnd);
        let win_dpi = unsafe { GetDpiForWindow(hwnd) };
        tracing::info!(
            new_dpi = (wparam.0 & 0xFFFF) as u32,
            win_dpi,
            pin = ?pin,
            current = ?cur_tuple,
            suggested = ?suggested,
            child_before = ?child_before,
            drifted = cur_ok && cur_tuple != pin,
            "screenshot overlay: WM_DPICHANGED intercepted, restore virtual-desktop rect"
        );
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                pin.0,
                pin.1,
                pin.2,
                pin.3,
                SET_WINDOW_POS_FLAGS(SWP_NOZORDER.0 | SWP_NOACTIVATE.0 | SWP_NOOWNERZORDER.0),
            )
        };
        unsafe { sync_overlay_webview_bounds_in_subclass(hwnd, pin) };
        // Windows 在 WM_DPICHANGED 返回后才会向 WebView2 子窗派发 WM_DPICHANGED_AFTERPARENT；
        // 投递一条后置同步消息，待子窗完成 DPI 切换后再对齐一次 SetBounds + NotifyParentWindowPositionChanged。
        request_overlay_bounds_sync(hwnd);
        return LRESULT(0);
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
#[path = "recording_overlay_tests.rs"]
mod tests_recording_overlay;

/// 主线程上给截图 overlay HWND 安装 DPI/录制样式拦截子类（幂等，HWND 变化后重装）。
fn ensure_screenshot_overlay_subclass(app: &AppHandle, hwnd_raw: isize) {
    let _ = OVERLAY_APP_HANDLE.set(app.clone());
    if OVERLAY_SUBCLASSED_HWND.load(Ordering::SeqCst) == hwnd_raw {
        return;
    }
    let result = app.run_on_main_thread(move || {
        if OVERLAY_SUBCLASSED_HWND.load(Ordering::SeqCst) == hwnd_raw {
            return;
        }
        let hwnd = HWND(hwnd_raw as _);
        let ok = unsafe {
            SetWindowSubclass(
                hwnd,
                Some(screenshot_overlay_dpichanged_proc),
                SCREENSHOT_OVERLAY_SUBCLASS_ID,
                0,
            )
        };
        if ok.as_bool() {
            OVERLAY_SUBCLASSED_HWND.store(hwnd_raw, Ordering::SeqCst);
            tracing::debug!(
                hwnd = hwnd_raw,
                "screenshot overlay DPICHANGED subclass installed"
            );
        } else {
            let err = unsafe { GetLastError() };
            tracing::warn!(
                hwnd = hwnd_raw,
                ?err,
                "screenshot overlay DPICHANGED subclass install failed"
            );
        }
    });
    if let Err(e) = result {
        tracing::warn!(%e, "screenshot overlay subclass dispatch to main thread failed");
    }
}

/// 截图会话开始：记录钉扎矩形（本会话虚拟桌面物理矩形）+ 安装拦截子类。
/// 必须在 place_at_physical 之前调用——子类安装排在主线程队列里先于 place 触发的
/// WM_DPICHANGED，拦截才能覆盖首帧。
fn pin_screenshot_overlay_geometry(
    app: &AppHandle,
    hwnd_raw: isize,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
) {
    OVERLAY_PIN_X.store(x, Ordering::SeqCst);
    OVERLAY_PIN_Y.store(y, Ordering::SeqCst);
    OVERLAY_PIN_W.store(w as i32, Ordering::SeqCst);
    OVERLAY_PIN_H.store(h as i32, Ordering::SeqCst);
    OVERLAY_PIN_ACTIVE.store(true, Ordering::SeqCst);
    ensure_screenshot_overlay_subclass(app, hwnd_raw);
}

/// place 之后的主线程兜底：矩形若漂移（如子类安装前的竞态窗口里被 tao 重算）则顶回。
fn assert_screenshot_overlay_rect(app: &AppHandle, hwnd_raw: isize) {
    let result = app.run_on_main_thread(move || {
        if !OVERLAY_PIN_ACTIVE.load(Ordering::SeqCst) {
            return;
        }
        let hwnd = HWND(hwnd_raw as _);
        let mut cur = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut cur) }.is_err() {
            return;
        }
        let pin = (
            OVERLAY_PIN_X.load(Ordering::SeqCst),
            OVERLAY_PIN_Y.load(Ordering::SeqCst),
            OVERLAY_PIN_W.load(Ordering::SeqCst),
            OVERLAY_PIN_H.load(Ordering::SeqCst),
        );
        let cur_tuple = (
            cur.left,
            cur.top,
            cur.right - cur.left,
            cur.bottom - cur.top,
        );
        if cur_tuple != pin {
            tracing::info!(
                pin = ?pin,
                drifted = ?cur_tuple,
                "screenshot overlay rect drifted, restore virtual-desktop rect"
            );
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    pin.0,
                    pin.1,
                    pin.2,
                    pin.3,
                    SET_WINDOW_POS_FLAGS(SWP_NOZORDER.0 | SWP_NOACTIVATE.0 | SWP_NOOWNERZORDER.0),
                )
            };
        }
    });
    if let Err(e) = result {
        tracing::warn!(%e, "screenshot overlay rect assert dispatch failed");
    }
}

/// 隐藏截图覆盖窗 + 清空 SESSION（释放位图内存）。
pub fn hide_screenshot_overlay(app: &AppHandle) {
    // 迟到的截图取消/失焦事件不能隐藏录制宿主；停止路径先显式退出录制模式。
    if is_overlay_record_active() {
        tracing::debug!("hide_screenshot_overlay: 保留活跃录制控制栏");
        return;
    }
    super::scroll_capture::reset_capture_input(app);
    cancel_pending_window_activation("chord-screenshot");
    // 录制标志与窗口输入属性只由录制服务退出时复位；迟到隐藏不能释放新会话。
    // 隐藏态保留钉扎：防止合盖/开盖触发 WM_DPICHANGED 时 tao 用已脱节的 scale_factor
    // 改写隐藏窗口尺寸；拓扑变化由 WM_DISPLAYCHANGE 防抖重摆位统一刷新。
    if let Some(win) = app.get_webview_window("chord-screenshot") {
        if let Ok(hwnd) = win.hwnd() {
            // 0.19.14：cloak 先于 hide——DWM 瞬时从合成中剔除 overlay，
            // 避免 fullscreen 透明窗口 hide 触发的 DWM 全屏重组闪烁（视频场景尤为明显）。
            apply_cloak(HWND(hwnd.0 as _), true);
        }
        let _ = win.hide();
    }
    crate::platform::screenshot::end_session();
    // 同一 WebView 也承载通用图片编辑；看门狗/脚本兜底退出需释放两类短期载荷。
    crate::platform::image_editor::end_session();
    // 0.20.4：清除编辑器活跃标志，恢复 watchdog 正常行为
    set_image_editor_active(false);
}

/// 隐藏通用图片编辑窗口并释放用户图片载荷；不触碰截图 SESSION。
pub fn hide_image_editor_window(app: &AppHandle) {
    if is_overlay_record_active() {
        return;
    }
    super::scroll_capture::reset_capture_input(app);
    cancel_pending_window_activation("chord-screenshot");
    if let Some(win) = app.get_webview_window("chord-screenshot") {
        let _ = win.hide();
    }
    crate::platform::image_editor::end_session();
    // 0.20.4：清除编辑器活跃标志，恢复 watchdog 正常行为
    set_image_editor_active(false);
    // 0.20.x：恢复编辑期间被降级的 pin 窗口置顶
    restore_demoted_pin(app);
}

/// 钉图窗口的物理像素 padding（窗口比图片大一圈，给发光留空间）。
/// 20px 足够 box-shadow 的 12px 模糊半径扩散。
pub const PIN_PAD: i32 = 20;

/// 显示钉图窗口（0.11.7-d；多 Pin N+1 改造）。
///
/// **多 Pin 策略**：每次 pin 创建/借用一个独立窗口（label `pin-spare-{N}` 或
/// `pin-{N}`），支持同时 pin 多张图片。N+1 预热机制：后台始终保留一个备用窗口，
/// 被借用后立即创建新的；关闭时回收/销毁。
///
/// **纯图片贴桌面效果**（0.11.8）：
/// - 窗口 `.transparent(true)` 让背景完全透明，只有图片本身可见
/// - 窗口尺寸 = 图片显示尺寸 + 2×PIN_PAD（预留发光空间，否则 box-shadow 被裁）
/// - 窗口左上 = `(screen_x - PAD, screen_y - PAD)`，使图片左上落在选区原位
/// - 缩放时窗口尺寸跟随变化（`screenshot_pin_transform`），图片用 width/height 不用 scale
///
/// `translate` 决定窗口打开时的翻译意图，见 [`PinTranslate`]——连同图片版本一起
/// 进初始化脚本，借用预热窗口与冷建窗走的是同一段脚本。
///
/// 返回窗口 label，供 `refresh_pin_image` 定位目标窗口。
pub fn show_pin_window(
    app: &AppHandle,
    image: PinImage,
    screen_x: i32,
    screen_y: i32,
    translate: PinTranslate,
) -> Result<String, String> {
    show_pin_window_inner(app, image, screen_x, screen_y, translate, None)
}

pub fn restore_pin_window(
    app: &AppHandle,
    image: PinImage,
    x: i32,
    y: i32,
    width_dip: f64,
) -> Result<String, String> {
    show_pin_window_inner(app, image, x, y, PinTranslate::None, Some(width_dip))
}

fn show_pin_window_inner(
    app: &AppHandle,
    image: PinImage,
    mut screen_x: i32,
    mut screen_y: i32,
    translate: PinTranslate,
    width_dip: Option<f64>,
) -> Result<String, String> {
    use tauri::{WebviewUrl, WebviewWindowBuilder};

    const FALLBACK_W: f64 = 400.0;
    const FALLBACK_H: f64 = 300.0;

    // 解析图片像素尺寸用于开窗
    let (png_w, png_h) = match &image {
        PinImage::Png(data) => crate::platform::screenshot::parse_png_size(data)
            .map(|(w, h)| (w as f64, h as f64))
            .unwrap_or((FALLBACK_W, FALLBACK_H)),
        PinImage::Bgra(_, w, h) => (*w as f64, *h as f64),
    };
    let png_len = match &image {
        PinImage::Png(data) => data.len(),
        PinImage::Bgra(data, _, _) => data.len(),
    };

    // 0.19.14：存入进程内 registry，用 blink-pin:// 协议替代 base64 data URL。
    // P6：快路径存 raw BGRA，协议 handler lazy 编码 PNG，不阻塞 screenshot_pin_region。
    let pin_seq = store_pin_image(image.clone());
    let snapshot = PinSnapshot {
        session: pin_seq,
        version: pin_seq,
        image,
    };
    let img_url = format!("http://blink-pin.localhost/{pin_seq}");

    // 0.18.8+：取图片初始落点显示器的 DPR，作为前端视觉尺寸的权威基准。
    // 不依赖 WebView 尚未稳定的 window.devicePixelRatio（跨屏后会变化）。
    let pt = POINT { x: screen_x, y: screen_y };
    let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    let source_dpi = crate::platform::dpi::get_dpi_for_hmonitor(hmon);
    let source_dpr = crate::platform::dpi::scale_factor(source_dpi);
    let (zoom, pad) = if let Some(width_dip) = width_dip {
        let zoom = (width_dip * source_dpr / png_w.max(1.0)).clamp(0.1, 8.0);
        let pad = (f64::from(PIN_PAD) * source_dpr).round() as i32;
        let mut monitor = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(hmon, &mut monitor) }.as_bool() {
            let work = monitor.rcWork;
            let visible_w = ((png_w * zoom).min(80.0 * source_dpr)).ceil() as i32;
            let visible_h = ((png_h * zoom).min(60.0 * source_dpr)).ceil() as i32;
            let clamp = |value: i32, start: i32, end: i32, visible: i32| {
                let start = start.saturating_add(pad);
                value.clamp(start, end.saturating_sub(visible + pad).max(start))
            };
            screen_x = clamp(screen_x, work.left, work.right, visible_w);
            screen_y = clamp(screen_y, work.top, work.bottom, visible_h);
        }
        (zoom, pad)
    } else {
        (1.0, PIN_PAD)
    };

    // 窗口左上 = 图片左上 - PAD（让图片左上对齐选区原位，窗口外圈留 PAD 给发光）
    let win_x = screen_x.saturating_sub(pad);
    let win_y = screen_y.saturating_sub(pad);
    let win_w = (png_w * zoom).round() as u32 + 2 * pad as u32;
    let win_h = (png_h * zoom).round() as u32 + 2 * pad as u32;

    // 构造注入 JS（复用窗口与首次创建共用）。sourceDpr 传给前端作为视觉尺寸基准；
    // 末两个实参分别是「显示翻译中指示器」与「图片就绪后自动翻译覆盖」。
    let js = format!(
        "window.__blinkResetPin('{url}', {w}, {h}, {sx}, {sy}, {st}, {sdpr}, {zoom}, {auto});",
        url = img_url,
        w = png_w,
        h = png_h,
        sx = screen_x,
        sy = screen_y,
        st = matches!(
            translate,
            PinTranslate::Indicator | PinTranslate::AutoTranslate
        ),
        sdpr = source_dpr,
        auto = translate == PinTranslate::AutoTranslate,
    );

    // 尝试借用空闲 spare
    let available_label = available_pin_spare().lock().unwrap().take();
    if let Some(al) = available_label {
        tracing::debug!(spare_label = %al, "pin window: 借用预热 spare");
        let spare_win = app
            .get_webview_window(&al)
            .ok_or_else(|| "预热 pin 窗口不存在".to_string())?;
        if let Ok(hwnd) = spare_win.hwnd() {
            place_at_physical(HWND(hwnd.0 as _), win_x, win_y, win_w, win_h);
        }
        active_pins().lock().unwrap().insert(al.clone(), snapshot);
        if let Err(error) = spare_win.eval(&js).and_then(|()| spare_win.show()) {
            active_pins().lock().unwrap().remove(&al);
            let _ = spare_win.destroy();
            return Err(format!("显示预热钉图窗口失败: {error}"));
        }
        pin_spare_borrow().lock().unwrap().insert(al.clone(), "pin".to_string());
        let _ = spare_win.set_focus();

        // 记录最近 pin 的 label
        if width_dip.is_none() {
            *last_pin().lock().unwrap() = Some((al.clone(), pin_seq));
        }

        tracing::info!(
            png_w,
            png_h,
            screen_x,
            screen_y,
            png_bytes = png_len,
            translate = ?translate,
            "钉图窗口已借用预热 spare"
        );

        // N+1：spare 被借用后，后台延迟创建新的备用窗口。
        // 至少等待 0.8s；若截图会话活跃或物理左键仍按住，则继续避让交互，
        // 两者都结束后再静默 200ms 并复查，避免刚松手便抢占拖动收尾的合成帧。
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(800)).await;

            loop {
                while crate::platform::screenshot::session_meta().is_some()
                    || is_left_button_down()
                {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }

                tokio::time::sleep(Duration::from_millis(200)).await;
                if crate::platform::screenshot::session_meta().is_none()
                    && !is_left_button_down()
                {
                    break;
                }
            }

            create_pin_spare(&app_clone);
            tracing::debug!("pin-spare: N+1 补充完成");
        });

        return Ok(al);
    }

    // 无可用 spare，创建新窗口
    let seq = PIN_SEQ.fetch_add(1, Ordering::SeqCst);
    let label = format!("pin-{seq}");
    let init_js = js.clone();
    let init_label = label.clone();
    let init_once = Arc::new(AtomicBool::new(false));
    let init_once_on_load = Arc::clone(&init_once);
    let create_started = Instant::now();
    active_pins().lock().unwrap().insert(label.clone(), snapshot);

    match WebviewWindowBuilder::new(app, &label, WebviewUrl::App("pin.html".into()))
        .title("")
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .resizable(false)
        .focused(false)
        .visible(false)
        .inner_size(win_w as f64, win_h as f64)
        .position(win_x as f64, win_y as f64)
        .on_page_load(move |win, payload| {
            if !matches!(payload.event(), tauri::webview::PageLoadEvent::Finished)
                || init_once_on_load.swap(true, Ordering::SeqCst)
            {
                return;
            }

            if let Err(e) = win.eval(&init_js) {
                tracing::error!(
                    pin_label = %init_label,
                    error = %e,
                    "pin window: 前端加载完成，但初始化状态注入失败"
                );
                active_pins().lock().unwrap().remove(&init_label);
                let _ = win.destroy();
                return;
            }
            if let Err(e) = win.show() {
                tracing::error!(
                    pin_label = %init_label,
                    error = %e,
                    "pin window: 初始化完成，但显示窗口失败"
                );
                active_pins().lock().unwrap().remove(&init_label);
                let _ = win.destroy();
                return;
            }
            if let Err(e) = win.set_focus() {
                tracing::warn!(
                    pin_label = %init_label,
                    error = %e,
                    "pin window: 显示后聚焦失败"
                );
            }
            tracing::info!(
                pin_label = %init_label,
                ready_ms = create_started.elapsed().as_millis() as u64,
                "pin window: 前端已就绪并完成初始化"
            );
        })
        .build()
    {
        Ok(win) => {
            // 再用 SetWindowPos 精确对齐物理像素（首次 build 后 Tauri 可能因 DPI 偏移）
            if let Ok(hwnd) = win.hwnd() {
                place_at_physical(HWND(hwnd.0 as _), win_x, win_y, win_w, win_h);
            }
            // 注册关闭处理：prevent_close + hide + 回收/销毁
            let label_owned = label.clone();
            let app_clone = app.clone();
            win.on_window_event(move |event| {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    if IS_APP_EXITING.load(Ordering::SeqCst) {
                        return;
                    }
                    api.prevent_close();
                    handle_pin_close(&app_clone, &label_owned);
                }
            });

            // 记录最近 pin 的 label
            if width_dip.is_none() {
                *last_pin().lock().unwrap() = Some((label.clone(), pin_seq));
            }

            tracing::debug!(
                pin_label = %label,
                png_w,
                png_h,
                screen_x,
                screen_y,
                png_bytes = png_len,
                translate = ?translate,
                "pin window: 窗口壳已创建，等待前端 page load"
            );
            Ok(label)
        }
        Err(e) => {
            active_pins().lock().unwrap().remove(&label);
            tracing::warn!(error = %e, "钉图窗口创建失败");
            Err(format!("钉图窗口创建失败: {e}"))
        }
    }
}

/// 获取光标所在显示器工作区中心，让图片居中放置（0.19.3 从 clipboard.rs 提升到 window 模块）。
///
/// 0.18.8：从 `GetSystemMetrics(SM_CXSCREEN)`（仅主屏）改为
/// `MonitorFromPoint` + `GetMonitorInfoW` 取光标所在屏的工作区，
/// 副屏右键钉图时图片不再出现在主屏。
///
/// 供 `pin_image` Capability 位置兜底和 `pin_clipboard_image` command 共用。
pub fn get_primary_monitor_center(img_w: i32, img_h: i32) -> (i32, i32) {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

    unsafe {
        let mut pt = std::mem::zeroed();
        let _ = GetCursorPos(&mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let _ = GetMonitorInfoW(hmon, &mut mi);
        // 工作区（rcWork）排除任务栏，居中放置
        let wa = &mi.rcWork;
        let wa_w = wa.right - wa.left;
        let wa_h = wa.bottom - wa.top;
        let x = wa.left + (wa_w - img_w) / 2;
        let y = wa.top + (wa_h - img_h) / 2;
        (x.max(wa.left), y.max(wa.top))
    }
}

/// 0.18.3：原地刷新钉图窗口的图片（不重定位、不重置缩放）。
///
/// 用于「翻译并 pin」流程：后台翻译完成后合成含译文的 PNG，
/// 调本函数只换 `img.src`，不动窗口位置和 scale。
///
/// 定位最近一次普通贴图，确认窗口仍属于当时的会话。
///
/// - `show_translating=false` 时隐藏 pin 窗口的「翻译中」指示器。
/// - pin 窗口不存在或已 hide 时静默返回 Ok（用户已关 pin，丢弃译文）。
pub fn refresh_pin_image(
    app: &AppHandle,
    png_data: Vec<u8>,
    show_translating: bool,
) -> Result<(), String> {
    let last = last_pin().lock().unwrap().clone();
    let Some((label, session)) = last else {
        return Ok(());
    };
    let Some(pin) = get_pin_snapshot(&label).filter(|pin| pin.session == session) else {
        return Ok(());
    };
    refresh_pin_image_by_label(app, &label, png_data, show_translating, Some(pin.version))
}

/// 0.20.x：按窗口 label 原地刷新 pin 图片（`refresh_pin_image` 的 label 定向版本）。
///
/// 编辑和图上翻译携带被编辑窗口的 label 和预期图片版本。
///
/// 与 `refresh_pin_image` 相同：只换 `img.src`，不动窗口位置和 scale；
/// 窗口不存在或已 hide 时静默返回 Ok。
pub fn refresh_pin_image_by_label(
    app: &AppHandle,
    label: &str,
    png_data: Vec<u8>,
    show_translating: bool,
    expected_seq: Option<u64>,
) -> Result<(), String> {
    let win = match app.get_webview_window(label) {
        Some(w) => w,
        None => {
            tracing::debug!(label = %label, "refresh_pin_image_by_label: pin 窗口不存在，静默丢弃");
            return Ok(());
        }
    };

    // 窗口已 hide 时静默返回（用户已关 pin）
    if !win.is_visible().unwrap_or(false) {
        tracing::debug!(label = %label, "refresh_pin_image_by_label: pin 窗口已隐藏，静默丢弃");
        return Ok(());
    }

    // expected_seq 校验与 label 映射更新必须在同一临界区内；否则窗口回收复用
    // 可能夹在两者之间，让旧任务覆盖新会话。校验通过后才存图，避免失败请求
    // 占用 registry 槽位并淘汰仍在显示的旧图。
    let mut pins = active_pins().lock().unwrap();
    let Some(pin) = pins.get_mut(label) else { return Ok(()) };
    if expected_seq.is_some_and(|expected| expected != pin.version) {
        return Err("pin 图片会话已变化".into());
    }
    swap_pin_image(&win, pin, Arc::new(png_data), show_translating)
}

/// 换图的核心：存图 → 改 `img.src` → 前移窗口的图片版本。调用方持 `active_pins`
/// 锁，并已核对过窗口仍显示调用方预期的版本。
///
/// 只换 `img.src` + 控制指示器，不调 place_at_physical，不调 __blinkResetPin：
/// 窗口位置与缩放都不动。图片先入 registry 再下发脚本，失败请求不改动窗口的版本。
fn swap_pin_image(
    win: &WebviewWindow,
    pin: &mut PinSnapshot,
    png_data: Arc<Vec<u8>>,
    show_translating: bool,
) -> Result<(), String> {
    let (png_w, png_h) = crate::platform::screenshot::parse_png_size(&png_data)
        .map(|(w, h)| (w as f64, h as f64))
        .unwrap_or((0.0, 0.0));

    let image = PinImage::Png(png_data);
    let pin_seq = store_pin_image(image.clone());
    let img_url = format!("http://blink-pin.localhost/{pin_seq}");

    let js = format!(
        "if (window.__blinkRefreshPinImage) window.__blinkRefreshPinImage('{url}', {w}, {h}, {st}, {expected});",
        url = img_url,
        w = png_w,
        h = png_h,
        st = if show_translating { "true" } else { "false" },
        expected = pin.version,
    );
    win.eval(&js)
        .map_err(|e| format!("eval 刷新 pin 图片失败: {e}"))?;
    pin.version = pin_seq;
    pin.image = image;
    Ok(())
}

/// 原位替换贴图的结果（0.31.8）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinReplace {
    /// 已在原窗口换图：位置与缩放不变，窗口的图片版本前移。
    Replaced,
    /// 没有可替换的窗口：原贴图已关，或它的标签已被回收给别的贴图。
    Gone,
}

/// 0.31.8：把编辑结果应用回原贴图窗口——校验窗口会话与图片版本后原位替换。
///
/// 与 [`refresh_pin_image_by_label`] 同一处临界区、同一段换图脚本。身份不符时不猜
/// 去向：
/// - 窗口已关（条目不在、窗口不可见），或标签已被回收复用给别的贴图（会话不同）
///   → `Gone`，由调用方沿用重新钉图；
/// - 同一窗口已装载别的图（版本不同）→ `Err`，调用方按冲突提示，不覆盖新内容。
pub fn replace_pin_image(
    app: &AppHandle,
    label: &str,
    session: u64,
    expected_version: u64,
    png_data: Arc<Vec<u8>>,
) -> Result<PinReplace, String> {
    let win = app
        .get_webview_window(label)
        .filter(|win| win.is_visible().unwrap_or(false));
    let Some(win) = win else {
        tracing::debug!(label = %label, "replace_pin_image: 原 pin 窗口已关");
        return Ok(PinReplace::Gone);
    };
    let mut pins = active_pins().lock().unwrap();
    let Some(pin) = pins.get_mut(label) else {
        tracing::debug!(label = %label, "replace_pin_image: 原 pin 窗口已关");
        return Ok(PinReplace::Gone);
    };
    if pin.session != session {
        // 关闭后的标签会被回收成备用窗口、再借给下一张贴图：那是另一个会话。
        tracing::debug!(label = %label, session, current = pin.session, "replace_pin_image: 标签已属于别的贴图");
        return Ok(PinReplace::Gone);
    }
    if pin.version != expected_version {
        return Err("pin 图片会话已变化".into());
    }
    swap_pin_image(&win, pin, png_data, false).map(|_| PinReplace::Replaced)
}

/// 多 Pin N+1：处理 pin 窗口关闭（回收或销毁）。
///
/// 立即 hide（用户感知"点击即关闭"），后台 500ms 后回收/销毁：
/// - 无可用 spare → 回收：eval `__blinkClearPin` 清空状态，标记为可用 spare
/// - 已有可用 spare → 销毁窗口
fn handle_pin_close(app: &AppHandle, label: &str) {
    if let Err(error) = close_pin(app, label, None) {
        tracing::warn!(label, %error, "pin window: hide failed");
    }
}

pub fn close_pin_if_current(
    app: &AppHandle,
    label: &str,
    session: u64,
    version: u64,
) -> Result<bool, String> {
    close_pin(app, label, Some((session, version)))
}

fn close_pin(app: &AppHandle, label: &str, expected: Option<(u64, u64)>) -> Result<bool, String> {
    {
        let mut pins = active_pins().lock().unwrap();
        let Some(pin) = pins.get(label) else { return Ok(false) };
        if expected.is_some_and(|value| value != (pin.session, pin.version)) {
            return Ok(false);
        }
        if let Some(window) = app.get_webview_window(label) {
            window.hide().map_err(|error| error.to_string())?;
        }
        pins.remove(label);
    }
    pin_spare_borrow().lock().unwrap().remove(label);
    let _ = app.emit(crate::event_names::EventNames::PIN_WINDOW_CLOSED, ());

    let label_owned = label.to_string();
    let app_clone = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;

        // 回收或销毁
        let building = pin_spare_building().lock().unwrap();
        let available = available_pin_spare().lock().unwrap();
        let can_recycle = available.is_none() && building.is_none();
        drop(building);
        if can_recycle {
            // 回收：清空图片状态，标记为可用 spare
            drop(available);
            if let Some(w) = app_clone.get_webview_window(&label_owned) {
                let _ = w.eval("if (window.__blinkClearPin) window.__blinkClearPin();");
            }
            tracing::debug!(spare_label = %label_owned, "pin-spare: 回收中，等待前端 __blinkClearPin 完成");
        } else {
            // 已有可用 spare，或新的 spare 正在初始化：销毁此窗口，避免 Ready 时形成双 spare
            drop(available);
            if let Some(w) = app_clone.get_webview_window(&label_owned) {
                let _ = w.destroy();
            }
            tracing::debug!(spare_label = %label_owned, "pin-spare: 销毁多余备用窗口");
        }
    });
    Ok(true)
}

/// 多 Pin N+1：创建 pin 预热窗口。
///
/// 后台始终保留一个已加载 pin.html 的 WebView2 备用窗口。
/// 被借用后由调用方 spawn 新的 spare 创建（500ms 延迟避抢资源）。
/// 借出的窗口关闭时：hide + 回收（若无可用 spare）或销毁（已有可用 spare）。
fn create_pin_spare(app: &AppHandle) {
    use tauri::{WebviewUrl, WebviewWindowBuilder};

    // AVAILABLE 只在前端 ready 后才有值；另用 BUILDING 覆盖 build→ready 的空窗，
    // 防止多个 N+1 补建任务同时通过检查并各建一个 WebView2。
    let label = {
        if available_pin_spare().lock().unwrap().is_some() {
            return;
        }
        let mut building = pin_spare_building().lock().unwrap();
        if building.is_some() {
            return;
        }
        let seq = PIN_SEQ.fetch_add(1, Ordering::SeqCst);
        let label = format!("pin-spare-{seq}");
        *building = Some(label.clone());
        label
    };

    match WebviewWindowBuilder::new(app, &label, WebviewUrl::App("pin.html?preheat=1".into()))
        .title("")
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .resizable(false)
        .focused(false)
        .visible(false)
        .inner_size(400.0, 300.0)
        .build()
    {
        Ok(w) => {
            let label_owned = label.clone();
            let app_clone = app.clone();
            w.on_window_event(move |event| {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    if IS_APP_EXITING.load(Ordering::SeqCst) {
                        return;
                    }
                    api.prevent_close();
                    handle_pin_close(&app_clone, &label_owned);
                }
            });
            tracing::debug!(spare_label = %label, "pin-spare: 窗口已创建，等待前端 init 就绪");
        }
        Err(e) => {
            let mut building = pin_spare_building().lock().unwrap();
            if building.as_deref() == Some(label.as_str()) {
                *building = None;
            }
            tracing::warn!(error = %e, "pin-spare: 创建失败");
        }
    }
}

/// 多 Pin N+1：前端 init 完成后调用，将 spare 注册为可用。
///
/// `create_pin_spare` 只 build 窗口，不立即注册 available——
/// 因为 WebView2 的 HTML/JS 加载是异步的，在 init 完成前 eval 会静默失败。
/// 前端 preheat init 完成后通过 IPC 命令调用此函数，标记 spare 就绪。
pub fn mark_pin_spare_ready(label: &str) {
    let mut building = pin_spare_building().lock().unwrap();
    if building.as_deref() == Some(label) {
        *building = None;
    }
    drop(building);
    let mut available = available_pin_spare().lock().unwrap();
    if available.is_none() {
        *available = Some(label.to_string());
        tracing::debug!(spare_label = %label, "pin-spare: 前端已就绪，注册为可用备用窗口");
    }
}

/// 获取 Pin 窗口的当前物理矩形和目标屏 DPR。
///
/// 用于 DPI reconcile：`onScaleChanged` 回调后或拖动跨 DPI 边界后，
/// 前端调用此命令回读窗口实际物理位置（Windows 可能因 WM_DPICHANGED 改变了矩形），
/// 再用 `pin-geometry.js::reconcileDpi` 重算状态。
///
/// 返回 `None` 如果窗口不存在。
pub fn get_pin_window_rect(app: &AppHandle, label: &str) -> Option<(i32, i32, u32, u32, f64)> {
    use windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST;
    use windows::Win32::Graphics::Gdi::MonitorFromWindow;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

    let win = app.get_webview_window(label)?;
    let hwnd = win.hwnd().ok()?;
    let hwnd_raw = windows::Win32::Foundation::HWND(hwnd.0 as _);

    let mut rect = unsafe { std::mem::zeroed() };
    if unsafe { GetWindowRect(hwnd_raw, &mut rect) }.is_err() {
        return None;
    }

    let hmon = unsafe { MonitorFromWindow(hwnd_raw, MONITOR_DEFAULTTONEAREST) };
    let dpi = crate::platform::dpi::get_dpi_for_hmonitor(hmon);
    let dpr = crate::platform::dpi::scale_factor(dpi);

    let x = rect.left;
    let y = rect.top;
    let w = (rect.right - rect.left) as u32;
    let h = (rect.bottom - rect.top) as u32;

    Some((x, y, w, h, dpr))
}

/// 获取 Pin 窗口所在显示器的工作区（`rcWork`，排除任务栏；物理像素，虚拟屏幕坐标系）。
///
/// 用于右键菜单临时扩窗的边缘避让：小 pin 的菜单扩窗默认向右/下生长，
/// 右/下边界超出工作区时前端把窗口左/上平移回屏内。返回 `None` 如果窗口
/// 不存在或显示器信息读取失败。
pub fn get_pin_window_work_area(app: &AppHandle, label: &str) -> Option<(i32, i32, u32, u32)> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO, MONITOR_DEFAULTTONEAREST, MonitorFromWindow};

    let win = app.get_webview_window(label)?;
    let hwnd = win.hwnd().ok()?;
    let hwnd_raw = windows::Win32::Foundation::HWND(hwnd.0 as _);

    let hmon = unsafe { MonitorFromWindow(hwnd_raw, MONITOR_DEFAULTTONEAREST) };
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if !unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool() {
        return None;
    }
    let rc = mi.rcWork;
    Some((rc.left, rc.top, (rc.right - rc.left) as u32, (rc.bottom - rc.top) as u32))
}

/// 物理鼠标左键瞬时按下状态（`GetAsyncKeyState` 高位，全局键态、任意线程可查）。
///
/// Pin 前端模态拖动中收不到 pointerup，`onMoved` 安全网以此判定拖动是否真正
/// 结束——150ms 无移动可能只是拖动暂停，不能直接清拖动标志。
pub fn is_left_button_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 }
}
///
/// Cloak = true: DWM 层瞬间"雾化"窗口（无 fade 动画），WS_VISIBLE 仍为 on。
/// Cloak = false: 恢复正常可见性。
///
/// 调用方负责确保 cloak 状态对称——cloak 后必须在下次 show 前 uncloak，
/// 否则窗口 show 出来仍不可见。
pub fn apply_cloak(hwnd: HWND, on: bool) {
    unsafe {
        let cloak: i32 = if on { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            &cloak as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// 选区截图专用：隐藏主窗（DWM Cloak + hide）+ 右键菜单，零 fade 动画。
///
/// 0.22.14 起本函数只服务**手动选区截图**（chord/本地入口，用户决策）：
/// 选区截图不再全量 cloak 所有 Blink 窗口，只把主窗与右键菜单请出桌面；
/// 设置页/对话窗/贴图等保持可见（所见即所得）。AI headless 截图的净化
/// 走 `capture_orchestrator::CaptureGuard`，不经此函数。
///
/// **和 `hide()` 的区别**：
/// - `hide()` 走 `ShowWindow(SW_HIDE)`，触发 Windows 11 系统级 fade-out（~200ms 视觉延迟）
/// - `hide_for_screenshot()` 先 `DwmSetWindowAttribute(DWMWA_CLOAK, TRUE)` 让 DWM
///   **立即**从合成里剔除窗口（无动画），再调 `ShowWindow(SW_HIDE)` 落 Win32 状态
///
/// 调用侧应在 `begin_session` 后调 `unhide_after_screenshot` 撤销 cloak，
/// 否则下次 `show()` 出来的窗口是不可见的。
pub fn hide_for_screenshot(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        if let Ok(hwnd) = win.hwnd() {
            apply_cloak(HWND(hwnd.0 as _), true);
        }
        match win.hide() {
            Ok(()) => {
                let revision = transition_visibility(false);
                let _ = app.emit(EventNames::HIDDEN, serde_json::json!({ "revision": revision }));
            }
            Err(error) => {
                if let Ok(hwnd) = win.hwnd() {
                    apply_cloak(HWND(hwnd.0 as _), false);
                }
                tracing::warn!(%error, "hide_for_screenshot: 主窗口隐藏失败，已撤销 cloak");
            }
        }
    }
    // 联动隐藏右键菜单（保留窗口供下次复用）
    if let Some(menu_win) = app.get_webview_window("context-menu") {
        let _ = menu_win.hide();
    }
}

/// 撤销 `hide_for_screenshot` 的 cloak 标志。
///
/// 只清 cloak，不 `show`——主窗此时仍应保持 hidden 状态（选区截图完成后主窗不该出来）。
/// 下次 `invoke()` 时 `show()` 会正常工作。
pub fn unhide_after_screenshot(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main")
        && let Ok(hwnd) = win.hwnd()
    {
        apply_cloak(HWND(hwnd.0 as _), false);
    }
}

/// 等主窗真正从桌面上消失（截图前调用，防"BitBlt 拍到主窗"）。
///
/// 配 `hide_for_screenshot()` 使用时无需等 fade 动画——cloak 是瞬时的，只需要一次
/// DwmFlush 保证 DWM 完成一帧新合成（不含主窗）即可。
///
/// 调用侧应保证跑在 blocking 线程（tokio `spawn_blocking`），DwmFlush 是同步阻塞。
pub fn wait_frame_after_hide(app: &AppHandle) {
    use std::time::Instant;
    use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;

    let t0 = Instant::now();

    // DwmFlush x 1：cloak 后瞬时生效，一次 flush 保证 DWM 完成不含主窗的新合成。
    // 0.8.8 优化：从 2 次减到 1 次，实测截图无残影，省 ~10ms。
    unsafe {
        let _ = DwmFlush();
    }
    let t_flush = t0.elapsed();

    // 轮询 IsWindowVisible —— cloak + hide 后立刻就是 false，这里主要作日志用
    let hwnd = app
        .get_webview_window("main")
        .and_then(|w| w.hwnd().ok())
        .map(|h| HWND(h.0 as _));
    let mut polled_ms = 0u64;
    let mut visible_final = None;
    if let Some(hwnd) = hwnd {
        loop {
            let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
            visible_final = Some(visible);
            if !visible || polled_ms >= 100 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(8));
            polled_ms += 8;
        }
    }

    tracing::debug!(
        flush_ms = t_flush.as_millis() as u64,
        poll_ms = polled_ms,
        total_ms = t0.elapsed().as_millis() as u64,
        visible_final = ?visible_final,
        "wait_frame_after_hide 完成"
    );
}

/// 0.18.3：创建便签预热窗口。
///
/// N+1 预热机制：后台始终保留一个已加载 Tiptap bundle 的 WebView2 备用窗口。
/// 被借用后由调用方 spawn 新的 spare 创建（500ms 延迟避抢资源）。
/// 借出的窗口关闭时：flush + trash + 回收（若无可用 spare）或销毁（已有可用 spare）。
fn create_sticky_spare(app: &AppHandle) {
    use tauri::{WebviewUrl, WebviewWindowBuilder, window::Color};

    // AVAILABLE 只在前端 ready 后才有值；BUILDING 覆盖 build→ready 空窗，保证单飞。
    let label = {
        if available_spare().lock().unwrap().is_some() {
            return;
        }
        let mut building = sticky_spare_building().lock().unwrap();
        if building.is_some() {
            return;
        }
        let seq = SPARE_SEQ.fetch_add(1, Ordering::SeqCst);
        let label = format!("sticky-spare-{seq}");
        *building = Some(label.clone());
        label
    };

    match WebviewWindowBuilder::new(app, &label, WebviewUrl::App("sticky.html?preheat=1".into()))
        .title("便签")
        .inner_size(
            crate::data::sticky::DEFAULT_WIDTH as f64,
            crate::data::sticky::DEFAULT_HEIGHT as f64,
        )
        .min_inner_size(STICKY_MIN_W, STICKY_MIN_H)
        .decorations(false)
        .transparent(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(true)
        .focused(false)
        .visible(false)
        .background_color(Color(255, 249, 196, 255))
        .build()
    {
        Ok(w) => {
            let label_owned = label.clone();
            let app_clone = app.clone();
            w.on_window_event(move |event| {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    if IS_APP_EXITING.load(Ordering::SeqCst) {
                        return; // 应用退出：不 prevent_close
                    }
                    api.prevent_close();

                    // 检查此 spare 是否已借出
                    let borrowed_id = spare_borrow().lock().unwrap().remove(&label_owned);

                    if let Some(sid) = borrowed_id {
                        // 借出的 spare 关闭 → 立即 flush + hide，后台再 trash + 回收/销毁
                        if let Some(w) = app_clone.get_webview_window(&label_owned) {
                            let _ = w.eval("if (window.__stickyFlush) window.__stickyFlush();");
                            // 立即隐藏——用户感知为"点击即关闭"，清理在后台不可见时进行
                            let _ = w.hide();
                        }

                        let app_c = app_clone.clone();
                        let lbl = label_owned.clone();
                        tauri::async_runtime::spawn(async move {
                            // 等 flush 完成（前端防抖 500ms）
                            tokio::time::sleep(Duration::from_millis(500)).await;

                            // trash 便签（0.21.14：经 app 层回调，infra 不定位 StickyService）
                            if let Some(cb) = app_c
                                .try_state::<StickySpareCloseCallback>()
                            {
                                let cb = std::sync::Arc::clone(&cb.0);
                                cb(&app_c, &sid).await;
                            }

                            // 回收或销毁
                            let building = sticky_spare_building().lock().unwrap();
                            let available = available_spare().lock().unwrap();
                            let can_recycle = available.is_none() && building.is_none();
                            drop(building);
                            if can_recycle {
                                // 回收：eval __stickyReset，前端完成后会 invoke sticky_spare_ready
                                // 不在此处直接设 AVAILABLE_SPARE——避免 __stickyReset 未执行完就被借用
                                drop(available);
                                if let Some(w) = app_c.get_webview_window(&lbl) {
                                    let _ = w.eval("if (window.__stickyReset) window.__stickyReset();");
                                }
                                tracing::debug!(spare_label = %lbl, "sticky-spare: 回收中，等待前端 __stickyReset 完成后注册");
                            } else {
                                // 已有可用 spare，或替代 spare 正在初始化：销毁旧窗口，避免双 spare
                                drop(available);
                                if let Some(w) = app_c.get_webview_window(&lbl) {
                                    let _ = w.destroy();
                                }
                                tracing::debug!(spare_label = %lbl, "sticky-spare: 销毁多余备用窗口");
                            }
                        });
                    } else {
                        // 空闲 spare 被关闭 → 仅 hide
                        if let Some(w) = app_clone.get_webview_window(&label_owned) {
                            let _ = w.hide();
                        }
                        tracing::debug!(spare_label = %label_owned, "sticky-spare: 空闲关闭 → hide");
                    }
                }
            });

            // 注册为可用 spare——延迟到前端 init 完成后由 mark_spare_ready 设置
            // 否则 spare 可能在 JS 未加载完时被借用，eval __stickyReload 静默失败
            tracing::debug!(spare_label = %label, "sticky-spare: 窗口已创建，等待前端 init 就绪");
        }
        Err(e) => {
            let mut building = sticky_spare_building().lock().unwrap();
            if building.as_deref() == Some(label.as_str()) {
                *building = None;
            }
            tracing::warn!(error = %e, "sticky-spare: 创建失败");
        }
    }
}

/// 0.18.3 N+1：前端 init 完成后调用，将 spare 注册为可用。
///
/// `create_sticky_spare` 只 build 窗口，不立即注册 available——
/// 因为 WebView2 的 HTML/JS 加载是异步的，在 init 完成前 eval 会静默失败。
/// 前端 preheat init 完成后通过 IPC 命令调用此函数，标记 spare 就绪。
pub fn mark_spare_ready(label: &str) {
    let mut building = sticky_spare_building().lock().unwrap();
    if building.as_deref() == Some(label) {
        *building = None;
    }
    drop(building);
    // 仅当该 label 对应的窗口存在且当前无可用 spare 时才注册
    let mut available = available_spare().lock().unwrap();
    if available.is_none() {
        *available = Some(label.to_string());
        tracing::debug!(spare_label = %label, "sticky-spare: 前端已就绪，注册为可用备用窗口");
    }
}

/// 预热期把截图 overlay 摆到当前虚拟桌面矩形（窗口保持隐藏）。
///
/// 预热建窗停在主屏（96 DPI 关联）；首次真实截图把窗口 place 成跨两屏矩形时，
/// 窗口中心若落在混合 DPI 副屏，Windows 会首次重分类窗口 DPI（96→副屏 DPI）并
/// 异步补发 WM_DPICHANGED——恰好落在前端首帧渲染窗口期，WebView2 渲染侧比例
/// 切换会把已呈现的快照帧压挤变形（双屏异 DPI 用户首次截图可见，钉扎只保得住
/// 窗口矩形保不住渲染侧）。预热期提前 place 触发这次翻转，让首次 show 复用已
/// 稳定的 DPI 关联；预热后拓扑变化导致的迟到翻转由前端 renderScale 复查兜底。
fn preplace_screenshot_overlay_for_dpi(app: &AppHandle) {
    let Some(win) = app.get_webview_window("chord-screenshot") else {
        return;
    };
    let Ok(hwnd) = win.hwnd() else {
        return;
    };
    let displays = crate::platform::screenshot::list_displays();
    let Some((min_x, min_y, w, h)) = virtual_desktop_rect(&displays) else {
        return;
    };
    // 钉扎必须先于 place——子类安装排在主线程队列里，须先于 place 触发的
    // WM_DPICHANGED，拦截才能覆盖首帧（与 show 路径同一时序约定）
    pin_screenshot_overlay_geometry(app, hwnd.0 as isize, min_x, min_y, w, h);
    place_at_physical(HWND(hwnd.0 as _), min_x, min_y, w, h);
    assert_screenshot_overlay_rect(app, hwnd.0 as isize);
    tracing::debug!(x = min_x, y = min_y, w, h, "preheat: chord-screenshot DPI 预摆位（保持隐藏）");
}

/// 后台预热次级窗口：延迟创建 chord-screenshot / context-menu / voice-overlay /
/// chord-pin / chat / settings / content-editor / sticky-manager 并立即隐藏。
///
/// WebView2 首次建实例 300~400ms，预热后 show 只是切可见性 (<50ms)。
/// 代价：常驻内存 +10~20MB × N（8 窗口 + 动态便签，实测 < 300MB 预算内）；
/// 收益：所有次级窗口首次触发无感。
///
/// 0.17.2：追加 settings / content-editor / sticky-manager 三个窗口预热。
/// sticky-manager 预热时注册 prevent_close + hide（show 函数复用路径不注册）。
///
/// chord-ball 悬浮球预热已随划词翻译 chord 移除而删除。
pub fn preheat_secondary_windows<Fut>(
    app: AppHandle,
    preheat_app_windows: impl FnOnce(AppHandle) -> Fut + Send + 'static,
)
where
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    tauri::async_runtime::spawn(async move {
        // 等主窗稳定 + 前端加载完毕，不与启动路径抢资源
        tokio::time::sleep(Duration::from_secs(1)).await;
        tracing::debug!("preheat: 开始预热次级窗口");
        preheat_app_windows(app.clone()).await;

        // --- chord-screenshot（截图 overlay，透明全屏层） ---
        // 0.19：经 get_or_create_window 串行化创建。
        match get_or_create_window(&app, "chord-screenshot", || {
            use tauri::{WebviewUrl, WebviewWindowBuilder};
            WebviewWindowBuilder::new(
                &app,
                "chord-screenshot",
                // 0.11.7-f：URL 加 ?preheat=1，前端识别参数跳过 loadScreenshot，
                // 避免 SESSION 空时 img.onerror 遗留 error-hint 到用户实际唤起的 overlay
                WebviewUrl::App("chord-screenshot.html?preheat=1".into()),
            )
            .title("")
            .inner_size(1920.0, 1080.0)
            .decorations(false)
            .resizable(false) // 与截图 overlay 首次创建路径保持一致：禁用原生 resize 边框
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .shadow(false)
            .focused(false)
            .visible(false)
            .build()
        }) {
            Ok((_, created)) => {
                if created {
                    tracing::debug!("preheat: chord-screenshot ✓");
                    // 提前触发窗口 DPI 关联翻转（96→混合 DPI 副屏），避免首次真实
                    // 截图时翻转落在前端首帧渲染窗口期（见函数注释）
                    preplace_screenshot_overlay_for_dpi(&app);
                } else {
                    tracing::debug!("preheat: chord-screenshot 复用已有窗口");
                }
            }
            Err(e) => tracing::warn!(error = %e, "preheat: chord-screenshot 失败"),
        }

        // --- context-menu（右键菜单，透明小窗：透出系统磨砂层） ---
        // 0.19：经 get_or_create_window 串行化创建。
        match get_or_create_context_menu_window(
            &app,
            "contextmenu-popup.html".to_string(),
            200.0,
            200.0,
        ) {
            Ok((win, created)) => {
                if created {
                    if let Ok(hwnd) = win.hwnd() {
                        force_topmost(HWND(hwnd.0 as _));
                    }
                    tracing::debug!("preheat: context-menu ✓");
                } else {
                    tracing::debug!("preheat: context-menu 复用已有窗口");
                }
            }
            Err(e) => tracing::warn!(error = %e, "preheat: context-menu 失败"),
        }

        // --- voice-overlay（语音录音 mini overlay，0.10 G2） ---
        // 0.19：经 get_or_create_window 串行化创建。
        match get_or_create_window(&app, "voice-overlay", || {
            use tauri::{WebviewUrl, WebviewWindowBuilder};
            WebviewWindowBuilder::new(
                &app,
                "voice-overlay",
                WebviewUrl::App("voice-overlay.html".into()),
            )
            .title("")
            .inner_size(VOICE_W, VOICE_H)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .shadow(false)
            .focused(false)
            .visible(false)
            .build()
        }) {
            Ok((win, created)) => {
                if created {
                    if let Ok(hwnd) = win.hwnd() {
                        apply_no_activate(HWND(hwnd.0 as _));
                    }
                    tracing::debug!("preheat: voice-overlay ✓");
                } else {
                    tracing::debug!("preheat: voice-overlay 复用已有窗口");
                }
            }
            Err(e) => tracing::warn!(error = %e, "preheat: voice-overlay 失败"),
        }

        // --- pin-spare（钉图预热窗口，多 Pin N+1） ---
        // 后台始终保留一个备用钉图窗口，被借用后立即创建新的
        create_pin_spare(&app);

        // --- chat（对话窗口，0.12.2 加入预热） ---
        // 0.19：经 get_or_create_window 串行化创建，消除预热与用户 Alt+Q 的 duplicate label 竞态。
        // 创建配置与 show_chat_window 完全一致（visible=false + focused=false），保证
        // 无论谁创建，后续 show/focus 路径都统一。
        match get_or_create_window(&app, "chat", || {
            use tauri::{WebviewUrl, WebviewWindowBuilder};
            WebviewWindowBuilder::new(&app, "chat", WebviewUrl::App("chat.html".into()))
                .title("Blink AI")
                .inner_size(CHAT_W, CHAT_H)
                .min_inner_size(CHAT_MIN_W, CHAT_MIN_H)
                .decorations(false)
                .transparent(false)
                .always_on_top(false)
                .skip_taskbar(false)
                .resizable(true)
                .focused(false)
                .visible(false)
                .build()
        }) {
            Ok((_, created)) => {
                if created {
                    tracing::debug!("preheat: chat ✓");
                } else {
                    tracing::debug!("preheat: chat 复用已有窗口");
                }
            }
            Err(e) => tracing::warn!(error = %e, "preheat: chat 失败"),
        }

        // --- settings（设置窗口，0.17.2 加入预热） ---
        // 0.19：经 get_or_create_window 串行化创建。
        // 预热时补 strip_window_border + enable_rounded_corners（幂等，重复调用安全）。
        match get_or_create_window(&app, "settings", || {
            use tauri::{WebviewUrl, WebviewWindowBuilder};
            WebviewWindowBuilder::new(&app, "settings", WebviewUrl::App("settings.html".into()))
                .title("Blink Settings")
                .inner_size(SETTINGS_W, SETTINGS_H)
                .min_inner_size(SETTINGS_MIN_W, SETTINGS_MIN_H)
                .position(0.0, 0.0)
                .focused(false)
                .visible(false)
                .decorations(false)
                // 设置页会频繁局部重绘；透明 WebView2 合成表面在部分 GPU/DPI
                // 组合下会整窗丢帧，只剩 native 底色。次级内容窗口必须不透明。
                .transparent(false)
                .shadow(false)
                .background_color(tauri::window::Color(30, 30, 46, 255))
                .build()
        }) {
            Ok((win, created)) => {
                if created {
                    if let Ok(hwnd) = win.hwnd() {
                        let hwnd = HWND(hwnd.0 as _);
                        strip_window_border(hwnd);
                        install_sysmenu_blocker(hwnd);
                        enable_rounded_corners(hwnd);
                    }
                    tracing::debug!("preheat: settings ✓");
                } else {
                    tracing::debug!("preheat: settings 复用已有窗口");
                }
            }
            Err(e) => tracing::warn!(error = %e, "preheat: settings 失败"),
        }

        // --- content-editor（内容编辑器，0.17.2 加入预热） ---
        // 0.19：经 get_or_create_window 串行化创建。
        match get_or_create_window(&app, "content-editor", || {
            build_content_editor_window(&app, false)
        }) {
            Ok((_, created)) => {
                if created {
                    tracing::debug!("preheat: content-editor ✓");
                } else {
                    tracing::debug!("preheat: content-editor 复用已有窗口");
                }
            }
            Err(e) => tracing::warn!(error = %e, "preheat: content-editor 失败"),
        }

        // --- sticky-manager（便签管理，0.17.2 加入预热） ---
        // 0.19：经 get_or_create_window 串行化创建。
        // 预热时注册 prevent_close + hide（与 show_sticky_manager_window 创建路径一致），
        // 因为 show 函数的复用路径（is_new=false）不注册 on_window_event。
        match get_or_create_window(&app, "sticky-manager", || {
            use tauri::{WebviewUrl, WebviewWindowBuilder, window::Color};
            WebviewWindowBuilder::new(
                &app,
                "sticky-manager",
                WebviewUrl::App("sticky-manager.html".into()),
            )
            .title("便签管理")
            .inner_size(MANAGER_W, MANAGER_H)
            .min_inner_size(MANAGER_MIN_W, MANAGER_MIN_H)
            .decorations(false)
            .transparent(false)
            .always_on_top(false)
            .skip_taskbar(false)
            .resizable(true)
            .focused(false)
            .visible(false)
            .background_color(Color(30, 30, 46, 255))
            .center()
            .build()
        }) {
            Ok((w, created)) => {
                if created {
                    // 注册 prevent_close + hide（复用模式）
                    let app_clone = app.clone();
                    w.on_window_event(move |event| {
                        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                            if IS_APP_EXITING.load(Ordering::SeqCst) {
                                return; // 应用退出：不 prevent_close
                            }
                            api.prevent_close();
                            if let Some(w) = app_clone.get_webview_window("sticky-manager") {
                                let _ = w.hide();
                            }
                            tracing::debug!(
                                "preheat sticky-manager: CloseRequested → prevent_close + hide"
                            );
                        }
                    });
                    tracing::debug!("preheat: sticky-manager ✓");
                } else {
                    tracing::debug!("preheat: sticky-manager 复用已有窗口");
                }
            }
            Err(e) => tracing::warn!(error = %e, "preheat: sticky-manager 失败"),
        }

        // --- sticky-spare（便签预热窗口，0.18.3 N+1） ---
        // 后台始终保留一个备用便签窗口，被借用后立即创建新的
        create_sticky_spare(&app);

        // 0.20.x：延迟暖渲染编辑器窗口（chord-screenshot）。WebView2 的合成表面在窗口
        // 首次真正 show 时才建立，首次使用（pin 编辑 / 首次截图）会"慢半拍"。
        // ⚠️ 不能在各预热窗创建链里同步 show+hide：它走 Tauri 主线程通道且首次合成
        // 耗时长，撞上用户操作（如右键弹菜单的 show）会排队卡顿。所以等全部预热窗
        // 建完、再延后到启动更安静的时刻，放独立线程执行，不占主线程外的运行时 worker。
        // 0.22.10：原先裸 show+hide 会真实显示一瞬间——用户看到"启动后闪过一个终端"
        //（overlay 深色背景，SW_SHOW 还会激活窗口抢焦点）。改为 DWM Cloak 包裹整个
        // 暖渲染：Win32 层照常 show（WebView2 合成表面照常预热），DWM 层把窗口"雾化"
        // 剔除出合成——零视觉闪现、不进 Alt-Tab；SW_SHOWNOACTIVATE 不抢焦点。
        // show/hide 保持背靠背（不插入等待），不放大与用户真实 show 的竞态窗口。
        tokio::time::sleep(Duration::from_millis(2000)).await;
        if is_window_page_ready("chord-screenshot")
            && let Some(win) = app.get_webview_window("chord-screenshot")
        {
            std::thread::spawn(move || {
                let Ok(hwnd) = win.hwnd() else { return };
                let hwnd = HWND(hwnd.0 as _);
                // 0.23.16：窗口已可见 = 用户正占用 overlay（截图选区/图片编辑进行中）。
                // 此时 SW_HIDE 会把焦点窗口从用户脚下抽走：前端 blur → 会话清场 →
                // "截图已取消"，表现为"启动后立刻截图，松开左键确定选区时界面直接退出"。
                // 真实 show 本身就会建立 WebView2 合成表面，暖渲染的目的已达成，直接跳过。
                if unsafe { IsWindowVisible(hwnd).as_bool() } {
                    tracing::debug!("preheat: chord-screenshot 正在使用，跳过暖渲染");
                    return;
                }
                apply_cloak(hwnd, true);
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                apply_cloak(hwnd, false);
            });
            tracing::debug!("preheat: chord-screenshot 暖渲染已调度");
        } else {
            tracing::debug!("preheat: chord-screenshot 尚未 Ready，跳过暖渲染");
        }

        tracing::debug!("preheat: 预热完成");
    });
}

/// 打开设置窗口：**每次都定位到光标所在屏的工作区中心**。
///
/// - 已存在：从 iconic 恢复 → 读当前 outer_size 保留用户 resize 过的尺寸 →
///   `place_at_physical` 一次原子挪到光标屏中心（避开 WM_DPICHANGED 抢跑）。
/// - 首次创建：build 完立刻按目标屏 DPI 把 960×720 CSS → 物理尺寸，挪过去。
///
/// 语义：用户在哪块屏发起动作（右键 → 打开设置 / 托盘 → 设置），设置就出现在
/// 那块屏。跟 Universal Action Layer 的直觉一致，也省了跨屏找窗口的动作。
pub fn open_settings(app: &AppHandle) {
    // 光标所在屏工作区 + DPI（一次读，两条路径复用）
    let (work, target_dpi) = unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let work = if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            windows::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        };
        // 0.11.9：走公共 DPI helper（get_dpi_for_hmonitor 内部已 .max(96) 兜底）
        let target_dpi = crate::platform::dpi::get_dpi_for_hmonitor(hmon);
        (work, target_dpi)
    };
    let work_w = work.right - work.left;
    let work_h = work.bottom - work.top;

    use tauri::{WebviewUrl, WebviewWindowBuilder};
    // 用户唤起与后台预热共用同一个 per-label single-flight，杜绝 duplicate label。
    let (win, created) = match get_or_create_window(app, "settings", || {
        WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
            .title("Blink Settings")
            .inner_size(SETTINGS_W, SETTINGS_H)
            .min_inner_size(SETTINGS_MIN_W, SETTINGS_MIN_H)
            .position(0.0, 0.0)
            .focused(false)
            .visible(false)
            .decorations(false)
            .transparent(false)
            .shadow(false)
            .background_color(tauri::window::Color(30, 30, 46, 255))
            .build()
    }) {
        Ok(result) => result,
        Err(error) => {
            tracing::error!(%error, "settings window: 创建失败");
            return;
        }
    };

    let hwnd_raw = win.hwnd().ok();
    if let Some(h) = hwnd_raw {
        let hwnd = HWND(h.0 as _);
        strip_window_border(hwnd);
        install_sysmenu_blocker(hwnd);
        enable_rounded_corners(hwnd);
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
        }
    }

    // 已存在时保留用户调整后的 CSS 尺寸；首次创建使用默认 CSS 尺寸。
    let (css_w, css_h) = if created {
        (SETTINGS_W, SETTINGS_H)
    } else {
        let cur_scale = win.scale_factor().unwrap_or(1.0).max(1.0);
        let cur_phys = win.outer_size().unwrap_or_else(|_| {
            tauri::PhysicalSize::new(
                (SETTINGS_W * cur_scale).round() as u32,
                (SETTINGS_H * cur_scale).round() as u32,
            )
        });
        (
            (cur_phys.width as f64) / cur_scale,
            (cur_phys.height as f64) / cur_scale,
        )
    };
    let scale = crate::platform::dpi::scale_factor(target_dpi);
    let phys_w = (css_w * scale).round() as i32;
    let phys_h = (css_h * scale).round() as i32;
    let win_w = phys_w.min(work_w);
    let win_h = phys_h.min(work_h);
    let fx = work.left + (work_w - win_w) / 2;
    let fy = work.top + (work_h - win_h) / 2;
    if let Some(h) = hwnd_raw {
        let hwnd = HWND(h.0 as _);
        place_at_physical(hwnd, fx, fy, win_w as u32, win_h as u32);
        let _ = win.show();
        // 补一次：show 触发 WM_DPICHANGED 时 tao 会改尺寸，覆盖回来
        place_at_physical(hwnd, fx, fy, win_w as u32, win_h as u32);
    } else {
        let _ = win.set_position(PhysicalPosition::new(fx, fy));
        let _ = win.show();
    }
    let _ = win.set_focus();
}

// ── 0.19 单元测试：chat prefill revision 机制 ──────────────────────────────

#[cfg(test)]
mod tests_0_19_prefill {
    use super::*;
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn prefill_data(text: &str) -> ChatPrefillData {
        ChatPrefillData {
            text: text.to_string(),
            attachments: Vec::new(),
            new_conversation: false,
        }
    }

    /// take 后清空。
    #[test]
    fn test_take_preserves_pending_until_ack() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        *chat_prefill_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        // 重置状态：先 take 清空任何残留
        let _ = take_chat_prefill();

        let rev = set_chat_prefill(prefill_data("hello"));
        let taken = take_chat_prefill();
        assert_eq!(taken, Some((rev, prefill_data("hello"))));

        // 失败未 ack 时允许重拉；仅成功消费后清空。
        assert_eq!(take_chat_prefill(), Some((rev, prefill_data("hello"))));
        ack_chat_prefill(rev);
        assert_eq!(take_chat_prefill(), None);
    }

    /// 旧 revision 的 ack 不能清除新值。
    #[test]
    fn test_old_revision_ack_does_not_clear_new() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        *chat_prefill_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let _ = take_chat_prefill();

        let rev1 = set_chat_prefill(prefill_data("first"));
        let rev2 = set_chat_prefill(prefill_data("second"));
        assert_ne!(rev1, rev2);

        // ack 旧 revision → 不应清除当前 pending（rev2）
        ack_chat_prefill(rev1);
        let taken = take_chat_prefill();
        assert_eq!(taken, Some((rev2, prefill_data("second"))));
    }

    /// 匹配 revision 的 ack 清除 pending。
    #[test]
    fn test_matching_revision_ack_clears() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        *chat_prefill_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let _ = take_chat_prefill();

        let rev = set_chat_prefill(prefill_data("data"));
        ack_chat_prefill(rev);
        // ack 后 take 应返回 None
        assert_eq!(take_chat_prefill(), None);
    }

    /// 失败回滚（clear）不能清除更新后的值。
    #[test]
    fn test_rollback_does_not_clear_newer_value() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        *chat_prefill_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let _ = take_chat_prefill();

        let rev1 = set_chat_prefill(prefill_data("old"));
        let rev2 = set_chat_prefill(prefill_data("new"));

        // 回滚 rev1（模拟 build 失败）→ 不应清除 rev2
        clear_chat_prefill(rev1);
        let taken = take_chat_prefill();
        assert_eq!(taken, Some((rev2, prefill_data("new"))));
    }

    /// 失败回滚匹配 revision 时清除 pending。
    #[test]
    fn test_rollback_matching_revision_clears() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        *chat_prefill_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let _ = take_chat_prefill();

        let rev = set_chat_prefill(prefill_data("temp"));
        clear_chat_prefill(rev);
        assert_eq!(take_chat_prefill(), None);
    }

    /// revision 单调递增。
    #[test]
    fn test_revision_monotonic() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        *chat_prefill_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let _ = take_chat_prefill();

        let r1 = set_chat_prefill(prefill_data("a"));
        let r2 = set_chat_prefill(prefill_data("b"));
        let r3 = set_chat_prefill(prefill_data("c"));
        assert!(r1 < r2);
        assert!(r2 < r3);

        // 清理
        let _ = take_chat_prefill();
    }

    /// warm event 成功后 ack 无残留。
    #[test]
    fn test_warm_event_ack_no_residue() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        *chat_prefill_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let _ = take_chat_prefill();

        let rev = set_chat_prefill(prefill_data("warm-text"));
        // 模拟热窗口：event 收到后 ack
        ack_chat_prefill(rev);
        // take 应返回 None（已被 ack 清空）
        assert_eq!(take_chat_prefill(), None);
    }

    /// 冷启动路径：take 拉取后，ack 同 revision 清空。
    #[test]
    fn test_cold_take_then_ack_same_revision_clears() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        *chat_prefill_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let _ = take_chat_prefill();

        let rev = set_chat_prefill(prefill_data("cold-text"));
        // 冷启动：take 拉取
        let taken = take_chat_prefill();
        assert_eq!(taken, Some((rev, prefill_data("cold-text"))));
        // 成功后确认同 revision
        ack_chat_prefill(rev);
        assert_eq!(take_chat_prefill(), None);
    }
}
