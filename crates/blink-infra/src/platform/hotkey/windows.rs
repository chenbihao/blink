//! Windows 平台热键：WH_KEYBOARD_LL + Raw Input + 状态机。
//!
//! 状态机（`state.rs` reducer）是物理键 / tap/hold /
//! Chord exclusive 的唯一决策者。
//!
//! **铁则**：
//! - Hook 回调（`ll_proc`）不查 DB、不调 Tauri、不 await、不取可能阻塞的锁。
//! - 原子操作和非阻塞 channel send 允许。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_INVALID_HOOK_HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcessToken};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

use super::diagnostics::{self, HookDiagnosticInfo, InputDiagnosticEvent};
use super::global;
use super::recorder;
use super::recorder_diag::{self, HookMsgKind};
use super::{
    ControlMsg, HookKeyEvent, InputEffect, InputEvent, InputSource, InputState, ModifierKey,
    NormalizedRawModifier, Propagation, WindowTransitionReason, drain_control_messages,
    get_config_snapshot, send_effect, set_latest_ui_state, set_latest_view_ai_mode, state,
};

// ── 常量 ──────────────────────────────────────────────────────────────────────

/// HID usage page: Generic Desktop。
const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
/// HID usage: Keyboard。
const HID_USAGE_KEYBOARD: u16 = 0x06;

/// Raw keyboard flags（RAWKEYBOARD.Flags 位）。
const RI_KEY_BREAK: u16 = 1;
const RI_KEY_E0: u16 = 2;
const RI_KEY_E1: u16 = 4;

/// GIDC_REMOVAL：设备移除。
const GIDC_REMOVAL: u32 = 2;

/// 窗口类名。
const WND_CLASS: &str = "BlinkInputWindow";

/// 控制消息唤醒用的 WM_APP（与 mod.rs 控制队列配合）。
const WM_APP_WAKEUP: u32 = 0x8000;
/// 只排队到 message window；禁止在 LL Hook 回调里直接 SendInput。
const WM_APP_ALT_MENU_MASK: u32 = 0x8001;
const WM_APP_FOREGROUND_CHANGED: u32 = 0x8002;
const ALT_MENU_MASK_TAG: usize = 0x424C4D4B;

/// 会话变化通知消息（WTSRegisterSessionNotification 注册后收到）。
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
/// 会话锁定。
const WTS_SESSION_LOCK: u32 = 0x7;
/// 会话解锁。
const WTS_SESSION_UNLOCK: u32 = 0x8;
/// 心跳定时器 ID（60 秒安全网，防止 hook 被系统静默移除）。
const TIMER_ID_HEARTBEAT: usize = 2;
/// 心跳间隔（毫秒）。
const HEARTBEAT_INTERVAL_MS: u32 = 60_000;
/// 重装定时器 ID（one-shot，用于 SessionRecovery 延迟和 retry 退避）。
const TIMER_ID_REINSTALL: usize = 3;
/// 卡键巡检定时器 ID（0.23.11：周期对比内部 modifier level 与物理快照）。
const TIMER_ID_STUCK_PATROL: usize = 4;
const TIMER_ID_FULLSCREEN: usize = 5;
// 同一个 HWND 内 F11 / 视频全屏切换不会产生前台切换事件。
const FULLSCREEN_INTERVAL_MS: u32 = 150;
/// 卡键巡检间隔（毫秒）。
const STUCK_PATROL_INTERVAL_MS: u32 = 2_000;
/// 同一修饰键连续多少次巡检命中「内部 pressed && 物理 Up」才判定卡死。
/// 2 次 × 2s：单次快照会被注入事件污染（见 state.rs apply_physical_snapshot），
/// 跨时间连续一致才足以清除真实 Down。
const STUCK_PATROL_CONSECUTIVE_TICKS: u32 = 2;
/// SessionRecovery 初始延迟（毫秒）。
const SESSION_RECOVERY_DELAY_MS: u32 = 250;
/// 门禁未满足时的短间隔重新检查延迟（毫秒）。
const REINSTALL_RECHECK_DELAY_MS: u32 = 200;
/// LL Hook 与 Raw Input 对同一物理边沿的时间戳最大容差。
const HOOK_RAW_EDGE_MATCH_TOLERANCE_MS: u32 = 100;

/// Raw 主键兜底 WARN 限频间隔（毫秒）：窗口期内重复事件只累计数量，不打日志。
/// 语音 hold 期间若 Hook 回调漏收，Space autorepeat 会以 ~30Hz 触发兜底，
/// 逐事件 WARN 会刷屏；限频后仍保留首条 + 量级信息。
const RAW_MAINKEY_FALLBACK_WARN_INTERVAL_MS: u64 = 2_000;
/// 上次 Raw 主键兜底 WARN 的墙钟毫秒（0 = 尚未打过，首条立即输出）。
static RAW_MAINKEY_FALLBACK_LAST_WARN_MS: AtomicU64 = AtomicU64::new(0);
/// 限频窗口内被抑制的兜底事件数（下条 WARN 的 suppressed 字段）。
static RAW_MAINKEY_FALLBACK_SUPPRESSED: AtomicU64 = AtomicU64::new(0);

// ── Hook 线程状态 ─────────────────────────────────────────────────────────────

/// Hook 线程的 message-only window HWND（供控制消息唤醒 / 全局快捷键注册）。
pub(crate) static WND_HWND: std::sync::OnceLock<isize> = std::sync::OnceLock::new();

/// WH_KEYBOARD_LL generation：每次成功安装（Initial/重装）递增。
/// 仅用于诊断关联（录制事件/汇总判断是否跨过重装），不参与业务判断。
static HOOK_GENERATION: AtomicU64 = AtomicU64::new(0);

/// 当前 Hook generation（诊断用途）。
pub(crate) fn hook_generation() -> u64 {
    HOOK_GENERATION.load(Ordering::Acquire)
}

// Hook 线程的输入状态机 + 重装状态（thread-local）。
thread_local! {
    static INPUT_STATE: std::cell::RefCell<Option<InputState>> = const { std::cell::RefCell::new(None) };
    static HOLD_TIMER: std::cell::Cell<Option<HoldTimerState>> = const { std::cell::Cell::new(None) };
    static HHOOK_SLOT: std::cell::RefCell<Option<HHOOK>> = const { std::cell::RefCell::new(None) };
    static REINSTALL_STATE: std::cell::RefCell<ReinstallState> = const { std::cell::RefCell::new(ReinstallState::new()) };
    static WTS_REGISTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static RAW_REGISTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// 最近一个由 LL Hook 观察到的主键边沿，供随后到达的 WM_INPUT 去重。
    static LAST_HOOK_MAIN_EDGE: std::cell::Cell<Option<HookMainEdge>> = const { std::cell::Cell::new(None) };
    /// 卡键巡检去抖：上一 tick 判定为「内部 pressed && 物理 Up」的修饰键 bitmask
    /// （bit 与 ModifierKey::bit() 对齐）。连续两个 tick 命中同一键才喂 reducer。
    static STUCK_PATROL_PENDING: std::cell::Cell<u16> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HookMainEdge {
    vk: u32,
    is_down: bool,
    time_ms: u32,
}

fn hook_edge_matches_raw(hook: HookMainEdge, vk: u32, is_down: bool, time_ms: u32) -> bool {
    let delta_ms = (time_ms as i32)
        .wrapping_sub(hook.time_ms as i32)
        .unsigned_abs();
    hook.vk == vk && hook.is_down == is_down && delta_ms <= HOOK_RAW_EDGE_MATCH_TOLERANCE_MS
}

/// 消费最近的 Hook 主键边沿；匹配说明正常 Hook 已经处理，本次 Raw 不再进 reducer。
fn take_matching_hook_main_edge(vk: u32, is_down: bool, time_ms: u32) -> bool {
    LAST_HOOK_MAIN_EDGE.with(|cell| {
        cell.take()
            .map(|hook| hook_edge_matches_raw(hook, vk, is_down, time_ms))
            .unwrap_or(false)
    })
}

#[derive(Clone, Copy)]
struct HoldTimerState {
    timer_id: usize,
    gesture_id: u64,
    not_before: Instant,
}

/// Hook 重装线程本地状态。
struct ReinstallState {
    pending_reason: Option<state::ReinstallReason>,
    attempt: u8,
    hook_available: bool,
    /// 当 Some(now) 时，retry 退避期内，不允许重装。
    next_retry_at: Option<Instant>,
}

impl ReinstallState {
    const fn new() -> Self {
        Self {
            pending_reason: None,
            attempt: 0,
            hook_available: true,
            next_retry_at: None,
        }
    }
}

// ── 辅助函数：VK 归一化 ─────────────────────────────────────────────────────

/// 将虚拟键码转换为配置中的键名。
fn vk_to_key(vk: u32) -> Option<String> {
    // 修饰键。通用码（VK_SHIFT / VK_CONTROL / VK_MENU，不分左右）当作左侧——
    // 兼容某些驱动/事件流只发通用码的情况。
    if vk == VK_LCONTROL.0 as u32 || vk == VK_CONTROL.0 as u32 {
        return Some("lctrl".to_string());
    }
    if vk == VK_RCONTROL.0 as u32 {
        return Some("rctrl".to_string());
    }
    if vk == VK_LSHIFT.0 as u32 || vk == VK_SHIFT.0 as u32 {
        return Some("lshift".to_string());
    }
    if vk == VK_RSHIFT.0 as u32 {
        return Some("rshift".to_string());
    }
    if vk == VK_LMENU.0 as u32 || vk == VK_MENU.0 as u32 {
        return Some("lalt".to_string());
    }
    if vk == VK_RMENU.0 as u32 {
        return Some("ralt".to_string());
    }
    if vk == VK_LWIN.0 as u32 || vk == VK_RWIN.0 as u32 {
        return Some("meta".to_string());
    }

    // 字母键 (A-Z)
    if (0x41..=0x5A).contains(&vk) {
        let c = char::from_u32(vk - 0x41 + b'a' as u32)?;
        return Some(c.to_string());
    }

    // 数字键 (0-9)
    if (0x30..=0x39).contains(&vk) {
        let c = char::from_u32(vk - 0x30 + b'0' as u32)?;
        return Some(c.to_string());
    }

    // 功能键 (F1-F12)
    if (0x70..=0x7B).contains(&vk) {
        let f_num = vk - 0x70 + 1;
        return Some(format!("F{}", f_num));
    }

    // 特殊键
    if vk == VK_SPACE.0 as u32 {
        return Some(" ".to_string());
    }
    if vk == VK_RETURN.0 as u32 {
        return Some("Enter".to_string());
    }
    if vk == VK_ESCAPE.0 as u32 {
        return Some("Escape".to_string());
    }
    if vk == VK_BACK.0 as u32 {
        return Some("Backspace".to_string());
    }
    if vk == VK_TAB.0 as u32 {
        return Some("Tab".to_string());
    }
    if vk == VK_DELETE.0 as u32 {
        return Some("Delete".to_string());
    }
    // 方向键/导航键（0.26.18 改短名 "up"/"pageup" 等，与全局键白名单键名对齐；
    // 旧主热键配置中的 "ArrowUp" 等长名在 app 层快照构建处做别名归一）
    if vk == VK_UP.0 as u32 {
        return Some("up".to_string());
    }
    if vk == VK_DOWN.0 as u32 {
        return Some("down".to_string());
    }
    if vk == VK_LEFT.0 as u32 {
        return Some("left".to_string());
    }
    if vk == VK_RIGHT.0 as u32 {
        return Some("right".to_string());
    }
    if vk == VK_PRIOR.0 as u32 {
        return Some("pageup".to_string());
    } // VK_PRIOR = PageUp
    if vk == VK_NEXT.0 as u32 {
        return Some("pagedown".to_string());
    } // VK_NEXT = PageDown
    if vk == VK_END.0 as u32 {
        return Some("end".to_string());
    }
    if vk == VK_HOME.0 as u32 {
        return Some("home".to_string());
    }

    // 标点/符号键（OEM 键）
    if vk == 0xBA {
        return Some(";".to_string());
    } // VK_OEM_1
    if vk == 0xBB {
        return Some("=".to_string());
    } // VK_OEM_PLUS
    if vk == 0xBC {
        return Some(",".to_string());
    } // VK_OEM_COMMA
    if vk == 0xBD {
        return Some("-".to_string());
    } // VK_OEM_MINUS
    if vk == 0xBE {
        return Some(".".to_string());
    } // VK_OEM_PERIOD
    if vk == 0xBF {
        return Some("/".to_string());
    } // VK_OEM_2
    if vk == 0xC0 {
        return Some("`".to_string());
    } // VK_OEM_3
    if vk == 0xDB {
        return Some("[".to_string());
    } // VK_OEM_4
    if vk == 0xDC {
        return Some("\\".to_string());
    } // VK_OEM_5
    if vk == 0xDD {
        return Some("]".to_string());
    } // VK_OEM_6
    if vk == 0xDE {
        return Some("'".to_string());
    } // VK_OEM_7
    if vk == 0xDF {
        return Some("~".to_string());
    } // VK_OEM_8（部分布局为独立键，US 邻近布局多映射为 OEM_3 的 Shift 形态）

    None
}

/// 检查是否为修饰键。
fn is_modifier_key(vk: u32) -> bool {
    vk == VK_LCONTROL.0 as u32
        || vk == VK_RCONTROL.0 as u32
        || vk == VK_CONTROL.0 as u32
        || vk == VK_LSHIFT.0 as u32
        || vk == VK_RSHIFT.0 as u32
        || vk == VK_SHIFT.0 as u32
        || vk == VK_LMENU.0 as u32
        || vk == VK_RMENU.0 as u32
        || vk == VK_MENU.0 as u32
        || vk == VK_LWIN.0 as u32
        || vk == VK_RWIN.0 as u32
}

// ── Hook 事件归一化 ───────────────────────────────────────────────────────────

/// 将 KBDLLHOOKSTRUCT + wparam 归一化为 `HookKeyEvent`。
fn normalize_hook_event(kb: &KBDLLHOOKSTRUCT, msg: u32) -> Option<HookKeyEvent> {
    let vk = kb.vkCode;
    let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
    let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
    if !is_down && !is_up {
        return None;
    }

    let key = vk_to_key(vk)?;
    let is_modifier = is_modifier_key(vk);
    let injected = kb.flags.contains(LLKHF_INJECTED);
    let lower_integrity_injected = kb.flags.contains(LLKHF_LOWER_IL_INJECTED);
    let extended = kb.flags.contains(LLKHF_EXTENDED);
    let alt_down_flag = kb.flags.contains(LLKHF_ALTDOWN);

    Some(HookKeyEvent {
        source: if injected {
            InputSource::Injected
        } else {
            InputSource::Local
        },
        key,
        is_down,
        is_modifier,
        time_ms: kb.time,
        injected,
        lower_integrity_injected,
        extended,
        alt_down_flag,
    })
}

// ── Raw Input 归一化 ──────────────────────────────────────────────────────────

/// 从 RAWKEYBOARD 提取归一化修饰键。
///
/// 综合 VKey、MakeCode、RI_KEY_E0/E1 进行左右侧判定。
/// 通用 VK_MENU/VK_CONTROL/VK_SHIFT（不分左右）通过 E0 标志区分：
/// - E0=0 → 左侧
/// - E0=1 → 右侧
///
/// 返回 `NormalizedRawModifier`，其中原始字段（vkey/make_code/e0/e1）
/// 仅供诊断使用，不进入业务匹配。
fn raw_keyboard_to_modifier(kb: &RAWKEYBOARD, device_id: usize) -> Option<NormalizedRawModifier> {
    let vk = kb.VKey;
    let is_down = (kb.Flags & RI_KEY_BREAK) == 0;
    let e0 = (kb.Flags & RI_KEY_E0) != 0;
    let e1 = (kb.Flags & RI_KEY_E1) != 0;
    let make_code = kb.MakeCode;

    let key = raw_modifier_key(vk, make_code, kb.Flags)?;

    Some(NormalizedRawModifier {
        key,
        is_down,
        vkey: vk,
        make_code,
        e0,
        e1,
        device_id,
    })
}

/// 仅依据 Raw Input 字段归一化左右修饰键，供输入 reducer 与快捷键录制共用。
fn raw_modifier_key(vk: u16, make_code: u16, flags: u16) -> Option<ModifierKey> {
    let e0 = (flags & RI_KEY_E0) != 0;
    let e1 = (flags & RI_KEY_E1) != 0;
    if e1 {
        return None; // E1 用于 Pause/Break，不是修饰键
    }

    if vk == VK_RCONTROL.0 || ((vk == VK_CONTROL.0 || vk == VK_LCONTROL.0) && e0) {
        Some(ModifierKey::RCtrl)
    } else if vk == VK_CONTROL.0 || vk == VK_LCONTROL.0 {
        Some(ModifierKey::LCtrl)
    } else if vk == VK_RSHIFT.0 || ((vk == VK_SHIFT.0 || vk == VK_LSHIFT.0) && make_code == 0x36) {
        // Shift 不使用 E0；标准扫描码 0x2A/0x36 区分左右。
        Some(ModifierKey::RShift)
    } else if vk == VK_SHIFT.0 || vk == VK_LSHIFT.0 {
        Some(ModifierKey::LShift)
    } else if vk == VK_RMENU.0 || ((vk == VK_MENU.0 || vk == VK_LMENU.0) && e0) {
        Some(ModifierKey::RAlt)
    } else if vk == VK_MENU.0 || vk == VK_LMENU.0 {
        Some(ModifierKey::LAlt)
    } else if vk == VK_LWIN.0 {
        Some(ModifierKey::LMeta)
    } else if vk == VK_RWIN.0 {
        Some(ModifierKey::RMeta)
    } else {
        None
    }
}

// ── 物理修饰键快照（GetAsyncKeyState）─────────────────────────────────────────

/// 读取 Windows 物理修饰键快照。
///
/// 使用 `GetAsyncKeyState()` 高位判断物理按下状态。
/// 该函数不阻塞，可在 Hook 回调或主线程中安全调用。
pub(crate) fn read_physical_modifier_snapshot() -> state::PhysicalModifierSnapshot {
    unsafe {
        let lalt = GetAsyncKeyState(VK_LMENU.0 as i32) < 0;
        let ralt = GetAsyncKeyState(VK_RMENU.0 as i32) < 0;
        let lctrl = GetAsyncKeyState(VK_LCONTROL.0 as i32) < 0;
        let rctrl = GetAsyncKeyState(VK_RCONTROL.0 as i32) < 0;
        let lshift = GetAsyncKeyState(VK_LSHIFT.0 as i32) < 0;
        let rshift = GetAsyncKeyState(VK_RSHIFT.0 as i32) < 0;
        let lmeta = GetAsyncKeyState(VK_LWIN.0 as i32) < 0;
        let rmeta = GetAsyncKeyState(VK_RWIN.0 as i32) < 0;
        state::PhysicalModifierSnapshot {
            lalt,
            ralt,
            lctrl,
            rctrl,
            lshift,
            rshift,
            lmeta,
            rmeta,
        }
    }
}

/// 判断是否需要主键触发前 reconciliation。
///
/// 只在以下按键的 keydown 时校验：
/// - 当前主热键的主键（如 Space）
/// - 任意非修饰键 keydown（覆盖 chord 键）
///
/// 修饰键 keydown/keyup 不需要校验——它们本身就是 modifier level 的来源。
fn needs_physical_reconciliation(event: &HookKeyEvent) -> bool {
    event.is_down && !event.is_modifier
}

// ── Hold Timer ─────────────────────────────────────────────────────────────────

/// Hold timer 回调：超过 tap 阈值时被消息循环 dispatch。
/// 喂入 `HoldDeadline` 事件到 reducer。
unsafe extern "system" fn hold_timer_callback(
    _hwnd_wnd: HWND,
    _msg: u32,
    id_event: usize,
    _time: u32,
) {
    let Some(timer) = HOLD_TIMER.get() else {
        let _ = unsafe { KillTimer(None, id_event) };
        return;
    };

    // KillTimer 不能撤回已排队的旧 callback。只有当前 timer id 匹配且已经到达
    // 新 gesture 的最早 deadline，才允许消费；否则不能清掉新 timer。
    if timer.timer_id != id_event {
        let _ = unsafe { KillTimer(None, id_event) };
        return;
    }
    if Instant::now() < timer.not_before {
        return;
    }

    let _ = unsafe { KillTimer(None, id_event) };
    HOLD_TIMER.set(None);

    INPUT_STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(state) = guard.as_mut() else {
            return;
        };

        reduce_and_apply(
            state,
            InputEvent::HoldDeadline {
                gesture_id: timer.gesture_id,
            },
            Instant::now(),
        );
    });
}

// ── 录制事件喂入（平台特定）──────────────────────────────────────────────────

#[derive(Debug, PartialEq, Eq)]
enum RawRecorderInput {
    ModifierDown(String),
    ModifierUp(String),
    KeyDown(String),
    Ignore(recorder_diag::FeedIgnoreReason),
}

fn modifier_key_name(key: ModifierKey) -> &'static str {
    match key {
        ModifierKey::LCtrl => "lctrl",
        ModifierKey::RCtrl => "rctrl",
        ModifierKey::LShift => "lshift",
        ModifierKey::RShift => "rshift",
        ModifierKey::LAlt => "lalt",
        ModifierKey::RAlt => "ralt",
        ModifierKey::LMeta | ModifierKey::RMeta => "meta",
    }
}

/// 将 Raw Input 键盘事件归一化为 recorder.rs 的平台无关语义事件。
fn normalize_raw_recorder_input(vk: u16, make_code: u16, flags: u16) -> RawRecorderInput {
    let is_down = (flags & RI_KEY_BREAK) == 0;
    if let Some(modifier) = raw_modifier_key(vk, make_code, flags) {
        let name = modifier_key_name(modifier).to_string();
        return if is_down {
            RawRecorderInput::ModifierDown(name)
        } else {
            RawRecorderInput::ModifierUp(name)
        };
    }

    if !is_down {
        return RawRecorderInput::Ignore(recorder_diag::FeedIgnoreReason::NonModifierKeyup);
    }

    match vk_to_key(vk as u32) {
        Some(name) => RawRecorderInput::KeyDown(name),
        None => RawRecorderInput::Ignore(recorder_diag::FeedIgnoreReason::UnsupportedVk),
    }
}

/// 录制期间把 Raw Input 事件喂给 recorder.rs。
///
/// 返回轻量诊断枚举 [`recorder_diag::FeedOutcome`]：该事件最终被接受还是忽略、
/// 忽略原因。只做诊断记录，不改变录制行为。
fn feed_raw_recorder(kb: &RAWKEYBOARD) -> recorder_diag::FeedOutcome {
    match normalize_raw_recorder_input(kb.VKey, kb.MakeCode, kb.Flags) {
        RawRecorderInput::ModifierDown(name) => {
            // AltGr 去模拟：右 Alt（VK_RMENU）按下会附带一个模拟的左 Ctrl，
            // 清掉它，避免状态机把右 Alt 误录成 LeftCtrl。
            if name == "ralt" {
                recorder::drop_modifier("lctrl");
            }
            recorder::feed(recorder::RecordInput::ModifierDown(name.clone()))
                .to_outcome(recorder_diag::FeedOutcomeKind::ModifierDown, name)
        }
        RawRecorderInput::ModifierUp(name) => {
            recorder::feed(recorder::RecordInput::ModifierUp(name.clone()))
                .to_outcome(recorder_diag::FeedOutcomeKind::ModifierUp, name)
        }
        RawRecorderInput::KeyDown(name) => {
            recorder::feed(recorder::RecordInput::KeyDown(name.clone()))
                .to_outcome(recorder_diag::FeedOutcomeKind::KeyDown, name)
        }
        RawRecorderInput::Ignore(reason) => recorder_diag::FeedOutcome::Ignored(reason),
    }
}

// ── Hold Timer 管理 ─────────────────────────────────────────────────────────────

/// 处理 reduce 结果后的 timer 管理（设置/清理 hold timer）。
fn manage_hold_timer(state: &InputState) {
    match state.gesture {
        state::GestureState::Armed {
            gesture_id,
            aborted,
            hold_fired,
            frozen_tap_threshold,
            ..
        } => {
            // Armed 且未 aborted 且未 hold_fired：需要 timer
            if !aborted && !hold_fired && HOLD_TIMER.get().is_none() {
                let timer_id = unsafe {
                    SetTimer(
                        None,
                        1, // ID (unused, one-shot)
                        frozen_tap_threshold.as_millis() as u32,
                        Some(hold_timer_callback),
                    )
                };
                HOLD_TIMER.set(Some(HoldTimerState {
                    timer_id,
                    gesture_id,
                    not_before: Instant::now() + frozen_tap_threshold,
                }));
            }
        }
        _ => {
            // 非 Armed 状态：清理 timer（如果有）
            if let Some(timer) = HOLD_TIMER.get() {
                let _ = unsafe { KillTimer(None, timer.timer_id) };
                HOLD_TIMER.set(None);
            }
        }
    }
}

// ── Reduce result adapter（统一处理 effects / UI / timer）────────────────────

/// 处理 reduce 结果：发送 effects、更新 UI 快照、管理 hold timer、更新诊断快照。
///
/// 无锁、无 IO——可在 Hook 回调中安全调用。
fn apply_reduce_result(state: &InputState, result: &state::ReduceResult) {
    if let Some(gesture_id) = result.alt_menu_mask
        && let Some(&hwnd_raw) = WND_HWND.get()
    {
        // 记录当时的目标，防止消息消费前用户切窗后把占位键发到别的窗口。
        let target = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        let _ = unsafe {
            PostMessageW(
                Some(HWND(hwnd_raw as *mut _)),
                WM_APP_ALT_MENU_MASK,
                WPARAM(gesture_id as usize),
                LPARAM(target.0 as isize),
            )
        };
    }
    for effect in &result.effects {
        send_effect(effect.clone());
    }
    if let Some(InputEffect::UiStateChanged(ui)) = result
        .effects
        .iter()
        .find(|e| matches!(e, InputEffect::UiStateChanged(_)))
    {
        set_latest_ui_state(ui);
    }
    set_latest_view_ai_mode(state.view.ai_mode);
    manage_hold_timer(state);
    // 更新诊断快照（try_lock 不阻塞）
    diagnostics::update_state_snapshot(state);
}

/// 统一执行 reducer、发布 effect，并记录不含用户文本的诊断元数据。
fn reduce_and_apply(state: &mut InputState, event: InputEvent, now: Instant) -> Propagation {
    let chord_before = state.chord.is_active();
    let (source, key_class, transition, injected) = diagnostics::extract_event_meta(&event);
    // 普通全局打字不进入诊断环；只保留修饰键、存在 modifier/gesture/chord 上下文的
    // Hook 事件，以及 Raw/Physical/Control 等低频状态事件。
    let should_record = match &event {
        InputEvent::HookKey(hook) => {
            hook.is_modifier
                || state.modifiers.pressed_mask() != 0
                || !matches!(state.gesture, state::GestureState::Idle)
                || chord_before
        }
        _ => true,
    };
    let before_level = match key_class {
        diagnostics::DiagnosticKeyClass::Modifier(key) => Some(state.modifiers.level(key)),
        _ => None,
    };
    let result = state::reduce(state, event, now);
    let after_level = match key_class {
        diagnostics::DiagnosticKeyClass::Modifier(key) => Some(state.modifiers.level(key)),
        _ => None,
    };
    if should_record {
        diagnostics::push_diagnostic_event(InputDiagnosticEvent {
            seq: diagnostics::next_seq(),
            elapsed_ms: diagnostics::elapsed_ms(),
            source,
            key: key_class,
            transition,
            injected,
            before_level,
            after_level,
            chord_before,
            chord_after: state.chord.is_active(),
            ui_effect_emitted: result
                .effects
                .iter()
                .any(|e| matches!(e, InputEffect::UiStateChanged(_))),
        });
    }
    apply_reduce_result(state, &result);
    result.propagation
}

// ── SessionReset 适配 ─────────────────────────────────────────────────────────

/// 在 Hook 线程触发 SessionReset（锁屏/解锁时调用）。
fn apply_session_reset(reason: state::SessionResetReason) {
    INPUT_STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        if let Some(state) = guard.as_mut() {
            reduce_and_apply(state, InputEvent::SessionReset { reason }, Instant::now());
        }
    });
    // 借用释放后检查重装
    try_reinstall_if_safe();
}

// ── 卡键巡检（0.23.11）───────────────────────────────────────────────────────

/// 卡键巡检 tick（hook 线程，`TIMER_ID_STUCK_PATROL` 定时器触发）。
///
/// **背景**：真实 modifier Down 只能由真实 keyup / Raw up 清除；重负载下 LL Hook
/// 会丢事件（本机日志 2026-09-16 单日 353 次 main-key fallback 实证），若 Raw 兜底
/// 同时失效（如注入事件曾毒化时间游标），Alt 会永久卡死——此前唯一出口是托盘
/// 手动恢复。本巡检周期对比内部 level 与 `GetAsyncKeyState` 快照，连续
/// [`STUCK_PATROL_CONSECUTIVE_TICKS`] 次命中「内部 pressed && 物理 Up」才判定
/// 卡死并定向清除（`StuckModifiersObserved` → reducer `force_clear`）。
///
/// **热路径约束**：GetAsyncKeyState 非阻塞；全部 thread-local，无锁无 IO。
///
/// **安全门禁**：只在主窗口隐藏、gesture/chord/voice/recorder 全部空闲时自愈。
/// `GetAsyncKeyState` 会被抢焦点产生的注入 Alt-up 污染；连续采样同一个受污染
/// 来源并不能证明用户真的松开了修饰键。因此活跃交互期间绝不清真实 Down，避免
/// 长按 Alt 时巡检误退 chord 或截断 hold。隐藏且空闲时即使误清，下一次真实
/// Hook/Raw 边沿仍会重建状态，不会破坏进行中的用户操作。
fn stuck_patrol_context_is_safe(state: &state::InputState) -> bool {
    matches!(state.voice, state::VoicePhase::Idle)
        && matches!(state.recorder, state::RecorderMode::Idle)
        && !state.window.visible
        && matches!(state.gesture, state::GestureState::Idle)
        && !state.chord.is_active()
}

fn stuck_patrol_tick() {
    if recorder::is_recording() {
        STUCK_PATROL_PENDING.with(|c| c.set(0));
        return;
    }

    let candidates = INPUT_STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(state) = guard.as_mut() else {
            return 0;
        };
        if !stuck_patrol_context_is_safe(state) {
            return 0;
        }
        let internal_pressed = state.modifiers.pressed_mask();
        if internal_pressed == 0 {
            return 0;
        }
        let physical_pressed = read_physical_modifier_snapshot().pressed_mask();
        internal_pressed & !physical_pressed
    });

    // 业务豁免分支与「无不一致」共用 0 值：清空去抖状态。
    // 真实按住场景下 autorepeat 会把物理键表刷回 Down，不会误清空。
    if candidates == 0 {
        STUCK_PATROL_PENDING.with(|c| c.set(0));
        return;
    }

    // 去抖：只清除「本轮和上一轮都不一致」的键
    let heal = STUCK_PATROL_PENDING.with(|pending| {
        let prev = pending.get();
        pending.set(candidates);
        candidates & prev
    });
    if heal == 0 {
        return;
    }

    let keys: Vec<state::ModifierKey> = state::ModifierKey::ALL
        .into_iter()
        .filter(|k| heal & (1 << (*k as u8)) != 0)
        .collect();

    tracing::warn!(
        ?keys,
        ticks = STUCK_PATROL_CONSECUTIVE_TICKS,
        interval_ms = STUCK_PATROL_INTERVAL_MS,
        "卡键巡检：内部 pressed 与物理快照连续不一致，请求自愈"
    );

    INPUT_STATE.with(|cell| {
        if let Some(state) = cell.borrow_mut().as_mut() {
            reduce_and_apply(
                state,
                InputEvent::StuckModifiersObserved { keys: keys.clone() },
                Instant::now(),
            );
        }
    });

    // 现场回放：把诊断环形缓冲区最近事件落入日志（罕见事件，可承受）
    tracing::info!(
        events = %diagnostics::format_recent_events_brief(24),
        "卡键自愈现场事件回放"
    );
}

// ── 请求式 Hook 重装 ─────────────────────────────────────────────────────────

/// 尝试重装 Hook（如果条件安全）。
///
/// 检查 pending 请求、退避期和 idle 门禁。三者都满足时执行卸载→安装。
fn try_reinstall_if_safe() {
    // 1. 检查 pending 和退避期
    let reason = REINSTALL_STATE.with(|s| {
        let s = s.borrow();
        s.pending_reason?;
        if let Some(t) = s.next_retry_at
            && Instant::now() < t
        {
            return None; // 退避期内，等待 retry timer
        }
        s.pending_reason
    });

    let Some(reason) = reason else {
        return;
    };

    // 2. 检查 idle 门禁（读取物理快照，不依赖可能故障的 modifier 缓存）
    let idle_ok = INPUT_STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(state) = guard.as_mut() else {
            return false;
        };
        // recorder.rs 是按键录制生命周期的同步真源；控制消息尚未被 reducer
        // 消费的短窗口内也禁止卸载 Hook。
        if recorder::is_recording() {
            return false;
        }
        let physical = read_physical_modifier_snapshot();

        // 手动恢复必须先解除 stale modifier/gesture/chord 对门禁的自锁。
        // 物理键未全松开或业务录音态活跃时保持 pending，等待下一次定时检查。
        if reason == state::ReinstallReason::ManualRecovery
            && physical.all_up()
            && matches!(state.voice, state::VoicePhase::Idle)
            && matches!(state.recorder, state::RecorderMode::Idle)
        {
            reduce_and_apply(state, InputEvent::ManualRecovery, Instant::now());
        }

        state::can_reinstall(reason, state, &physical)
    });

    if !idle_ok {
        // 门禁未满足，安排短间隔重新检查
        schedule_reinstall_timer(REINSTALL_RECHECK_DELAY_MS);
        return;
    }

    // 3. 执行重装
    let success = do_reinstall(reason);

    if success {
        // 重装窗口期内 LL Hook 不投递事件，keyup 可能丢失。成功后立即用物理
        // 快照校正 InferredDown/InjectedDown 漂移（保守语义，不动真实 Down——
        // 单次快照不可信，真实 Down 的清除由卡键巡检去抖处理）。
        let snapshot = read_physical_modifier_snapshot();
        INPUT_STATE.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                reduce_and_apply(
                    state,
                    state::InputEvent::PhysicalModifiersObserved {
                        snapshot,
                        reason: state::PhysicalObservationReason::AfterHookReinstall,
                    },
                    Instant::now(),
                );
            }
        });
    }

    REINSTALL_STATE.with(|s| {
        let mut s = s.borrow_mut();
        if success {
            s.pending_reason = None;
            s.attempt = 0;
            s.next_retry_at = None;
            s.hook_available = true;
        } else {
            s.attempt += 1;
            s.hook_available = false;
            let delay = state::retry_delay_ms(s.attempt);
            s.next_retry_at = Some(Instant::now() + Duration::from_millis(delay as u64));
            schedule_reinstall_timer(delay);
        }
        // 更新诊断信息
        update_hook_diagnostics(&s);
    });
}

/// 安装进程内实现的全局低级键盘 Hook。
///
/// `WH_KEYBOARD_LL` 只能全局安装（`dwThreadId = 0`）。显式传当前 EXE 的模块句柄，
/// 避免 `hMod = NULL` 在安装版、多窗口线程场景下出现“返回成功但同进程窗口前台时
/// 回调漏收”的平台差异。初装和心跳重装必须共用这一个入口，防止参数再次漂移。
unsafe fn install_low_level_keyboard_hook() -> windows::core::Result<HHOOK> {
    let module = unsafe { GetModuleHandleW(None)? };
    tracing::trace!(
        module_ptr = module.0 as usize,
        "installing WH_KEYBOARD_LL with executable module"
    );
    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_proc), Some(HINSTANCE(module.0)), 0) }
}

/// 执行卸载→安装。返回 true 表示成功。
fn do_reinstall(reason: state::ReinstallReason) -> bool {
    let old_generation = hook_generation();
    HHOOK_SLOT.with(|slot| {
        let mut slot = slot.borrow_mut();
        let mut uninstalled = false;

        // 卸载现有 Hook
        if let Some(hhook) = *slot {
            match unsafe { UnhookWindowsHookEx(hhook) } {
                Ok(()) => {
                    *slot = None;
                    uninstalled = true;
                }
                Err(e) => {
                    if e.code() == windows::core::HRESULT::from_win32(ERROR_INVALID_HOOK_HANDLE.0) {
                        // 系统可能已经静默移除了 Hook；此时本地句柄只是陈旧快照，
                        // 清掉后继续安装才有机会真正恢复。
                        tracing::warn!(?e, ?reason, "discarding stale hook handle");
                        *slot = None;
                        uninstalled = true;
                    } else {
                        tracing::error!(?e, ?reason, "UnhookWindowsHookEx failed");
                        tracing::info!(
                            ?reason,
                            old_generation,
                            new_generation = old_generation,
                            uninstalled = false,
                            installed = false,
                            "hotkey_hook_generation_changed"
                        );
                        // 其他错误下不能确认旧 Hook 是否仍有效，不叠装第二个 Hook。
                        return false;
                    }
                }
            }
        }

        // 安装新 Hook
        match unsafe { install_low_level_keyboard_hook() } {
            Ok(new_hook) => {
                *slot = Some(new_hook);
                let new_generation = HOOK_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
                tracing::trace!(
                    ?reason,
                    old_generation,
                    new_generation,
                    uninstalled,
                    installed = true,
                    hook_ptr = new_hook.0 as usize,
                    "WH_KEYBOARD_LL hook re-installed successfully"
                );
                true
            }
            Err(e) => {
                tracing::error!(?e, ?reason, "SetWindowsHookExW failed");
                tracing::info!(
                    ?reason,
                    old_generation,
                    new_generation = old_generation,
                    uninstalled,
                    installed = false,
                    "hotkey_hook_generation_changed"
                );
                false
            }
        }
    })
}

/// 安排 one-shot 重装定时器。
fn schedule_reinstall_timer(delay_ms: u32) {
    if let Some(&hwnd_raw) = WND_HWND.get() {
        let hwnd = HWND(hwnd_raw as *mut _);
        let _ = unsafe { SetTimer(Some(hwnd), TIMER_ID_REINSTALL, delay_ms, None) };
    }
}

/// 从线程本地状态读取 Hook 诊断信息并更新共享快照。
fn update_hook_diagnostics(reinstall: &ReinstallState) {
    let hook_installed = HHOOK_SLOT.with(|slot| slot.borrow().is_some());
    let wts_registered = WTS_REGISTERED.with(|cell| cell.get());
    let raw_registered = RAW_REGISTERED.with(|cell| cell.get());
    let info = HookDiagnosticInfo {
        hook_installed,
        hook_available: reinstall.hook_available,
        pending_reinstall: reinstall.pending_reason,
        reinstall_attempt: reinstall.attempt,
        wts_registered,
        raw_registered,
        hook_generation: hook_generation(),
    };
    diagnostics::update_hook_info(&info);
}

// ── 录制诊断环境快照（spawn_blocking 线程调用，禁止在 Hook 回调内使用）────────

/// 采集 recorder armed 瞬间的环境快照。
///
/// 全部为非阻塞 Win32 查询，运行在 `record_hotkey_blocking` 的 spawn_blocking
/// 线程（**非** Hook 回调内）；仅在用户主动开始录制时调用一次。
pub(crate) fn capture_recorder_env() -> recorder_diag::SessionEnv {
    recorder_diag::SessionEnv {
        foreground_is_blink: is_foreground_window_blink(),
        windows_session_id: current_windows_session_id(),
        remote_session: unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0,
        integrity_level: current_integrity_level(),
        keys_down_at_arm: read_keys_down_snapshot(),
    }
}

/// 枚举当前处于 Down 状态的 VK（0x08..=0xFE，跳过鼠标键区）。
fn read_keys_down_snapshot() -> Vec<u32> {
    let mut down = Vec::new();
    for vk in 0x08..=0xFE_u32 {
        if unsafe { GetAsyncKeyState(vk as i32) } < 0 {
            down.push(vk);
        }
    }
    down
}

thread_local! {
    static FOREGROUND_HOOK: std::cell::Cell<Option<HWINEVENTHOOK>> = const { std::cell::Cell::new(None) };
}

unsafe extern "system" fn foreground_changed(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    // WinEvent 可能重入。这里只通知窗口，处理时重新读取最新前台。
    if let Some(&raw) = WND_HWND.get() {
        let _ = unsafe {
            PostMessageW(
                Some(HWND(raw as *mut _)),
                WM_APP_FOREGROUND_CHANGED,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
}

fn stop_fullscreen_watch(hwnd: HWND) {
    let _ = unsafe { KillTimer(Some(hwnd), TIMER_ID_FULLSCREEN) };
    if let Some(hook) = FOREGROUND_HOOK.take() {
        let _ = unsafe { UnhookWinEvent(hook) };
    }
}

fn configure_fullscreen_watch(hwnd: HWND, enabled: bool) {
    if !enabled {
        stop_fullscreen_watch(hwnd);
        return;
    }
    if unsafe {
        SetTimer(
            Some(hwnd),
            TIMER_ID_FULLSCREEN,
            FULLSCREEN_INTERVAL_MS,
            None,
        )
    } == 0
    {
        tracing::warn!("全屏状态定时器启动失败，使用前台变化与卡键巡检兜底");
    }
    if FOREGROUND_HOOK.get().is_none() {
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(foreground_changed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.is_invalid() {
            tracing::warn!("前台窗口监听失败，使用定时检测");
        } else {
            FOREGROUND_HOOK.set(Some(hook));
        }
    }
}

/// 仅由消息循环调用，绝不在 LL Hook 中查询窗口或注册快捷键。
/// 配置刷新（含启动）强制应用最新绑定，其余仅在暂停状态变化时切换。
fn refresh_fullscreen(hwnd: HWND, config_changed: bool) {
    let enabled = INPUT_STATE.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(|s| s.config.pause_in_fullscreen)
    });
    if config_changed {
        configure_fullscreen_watch(hwnd, enabled);
    } else if !enabled {
        return;
    }
    let paused = enabled && crate::platform::window::external_foreground_fullscreen();
    // 消息循环采样动态日志级别，避免在 LL Hook 中查询过滤器。
    let trace = paused && tracing::enabled!(tracing::Level::TRACE);
    INPUT_STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(state) = guard.as_mut() else { return };
        if trace {
            state
                .fullscreen_trace_keys
                .get_or_insert_with(Default::default);
        } else {
            state.fullscreen_trace_keys = None;
        }
        if state.fullscreen_paused != paused {
            reduce_and_apply(state, InputEvent::FullscreenChanged(paused), Instant::now());
            tracing::debug!(paused, "前台全屏状态变化，更新快捷键");
        } else if !config_changed {
            return;
        }
        if paused {
            global::pause_global_hotkeys(&state.config.global_hotkeys);
        } else {
            global::apply_global_hotkeys(&state.config.global_hotkeys);
        }
    });
}

/// 前台窗口是否属于 Blink 自身进程。
fn is_foreground_window_blink() -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid != 0 && pid == GetCurrentProcessId()
    }
}

/// 当前进程的 Windows Session ID。
fn current_windows_session_id() -> u32 {
    let mut session_id = 0u32;
    let ok = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session_id) };
    if ok.is_ok() { session_id } else { 0 }
}

/// 当前进程完整性级别（如 `0x2000` 中等）；查询失败返回 `unknown`。
fn current_integrity_level() -> String {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
        TOKEN_QUERY, TokenIntegrityLevel,
    };

    unsafe {
        let mut token = Default::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return "unknown".to_string();
        }
        let mut buffer = [0u8; 96];
        let mut return_length = 0u32;
        let result = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buffer.as_mut_ptr().cast()),
            buffer.len() as u32,
            &mut return_length,
        );
        let level = if result.is_err() {
            None
        } else {
            let label = &*(buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>());
            let sid = label.Label.Sid;
            (!sid.0.is_null()).then(|| {
                let count = *GetSidSubAuthorityCount(sid) as u32;
                let rid = *GetSidSubAuthority(sid, count - 1);
                format!("0x{rid:04X}")
            })
        };
        let _ = CloseHandle(token);
        level.unwrap_or_else(|| "unknown".to_string())
    }
}

// ── LL Hook 回调 ───────────────────────────────────────────────────────────────

unsafe extern "system" fn ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    const HC_ACTION: i32 = 0;
    if code != HC_ACTION {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let kb = unsafe { &*(lparam.0 as usize as *const KBDLLHOOKSTRUCT) };
    let vk = kb.vkCode;
    let msg = wparam.0 as u32;

    // 录制短路（优先于所有其他逻辑）
    if recorder::is_recording() {
        let session_id = recorder::active_session_id();
        // 专项诊断：LL Hook 事件写入预分配缓冲（try_lock 不阻塞），录制结束统一
        // flush。Hook 热路径禁止逐事件 tracing / IO。
        if let Some(kind) = HookMsgKind::from_msg(msg) {
            recorder_diag::record_hook_event(
                session_id,
                recorder_diag::HookEventInput {
                    hook_generation: hook_generation(),
                    vk,
                    scan_code: kb.scanCode,
                    msg: kind,
                    flags: kb.flags.0,
                    injected: kb.flags.contains(LLKHF_INJECTED),
                },
            );
        }
        // 录制源是 Raw Input：这里必须始终放行。若 LL Hook 吞掉 Alt+Space，
        // Windows 不会继续投递 Space 的 WM_INPUT，录制器最终只会得到 LeftAlt。
        // 设置窗口的窗口过程会单独拦截 SC_KEYMENU，避免弹出系统菜单。
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    // 归一化 Hook 事件
    let Some(event) = normalize_hook_event(kb, msg) else {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    };

    // 喂入 reducer
    let now = Instant::now();
    let propagation = INPUT_STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(state) = guard.as_mut() else {
            // 状态未初始化（启动时短暂窗口）：放行
            return Propagation::Pass;
        };

        if event.key == state.config.hotkey.key {
            LAST_HOOK_MAIN_EDGE.with(|cell| {
                cell.set(Some(HookMainEdge {
                    vk,
                    is_down: event.is_down,
                    time_ms: event.time_ms,
                }));
            });
        }

        // 主键触发前强制 reconciliation：
        // 非修饰键 keydown 前，读取物理修饰键快照，校正内部状态。
        // 这样当内部 LAlt=Down 但物理 LAlt=Up 时，先修正为 Up，Space 不会被误判为 Alt+Space。
        if needs_physical_reconciliation(&event) {
            let snapshot = read_physical_modifier_snapshot();
            reduce_and_apply(
                state,
                InputEvent::PhysicalModifiersObserved {
                    snapshot,
                    reason: state::PhysicalObservationReason::MainKeyBoundary,
                },
                now,
            );
        }

        reduce_and_apply(state, InputEvent::HookKey(event), now)
    });

    if matches!(propagation, Propagation::Swallow) {
        LRESULT(1)
    } else {
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
}

/// PowerToys Keyboard Manager 同款占位键：down + up，不改变 Alt 电平，不产生字符。
/// vk=0xFF 不被 vk_to_key 映射，所以不会进入 reducer 打断进行中的 hold。
fn alt_menu_mask_inputs() -> [windows::Win32::UI::Input::KeyboardAndMouse::INPUT; 2] {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
    };
    [KEYBD_EVENT_FLAGS(0), KEYEVENTF_KEYUP].map(|flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(0xFF),
                dwFlags: flags,
                dwExtraInfo: ALT_MENU_MASK_TAG,
                ..Default::default()
            },
        },
    })
}

/// 运行于 posted-message 分支，不持有 INPUT_STATE 借用，也不在键盘 hook 回调内。
fn mask_alt_menu(gesture_id: u64, target: isize) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, SendInput};
    let foreground = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    let alt_down = unsafe { GetAsyncKeyState(VK_MENU.0 as i32) } < 0;
    if recorder::is_recording() || !alt_down || target == 0 || foreground.0 as isize != target {
        return;
    }
    let inputs = alt_menu_mask_inputs();
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        tracing::warn!(
            gesture_id,
            target_hwnd = target,
            sent,
            "Alt 菜单占位事件未完整提交"
        );
    }
}

// ── Message-Only Window Proc ────────────────────────────────────────────────────

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_ALT_MENU_MASK => {
            mask_alt_menu(wparam.0 as u64, lparam.0);
            LRESULT(0)
        }
        WM_INPUT => {
            handle_wm_input(lparam);
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_APP_FOREGROUND_CHANGED => {
            refresh_fullscreen(hwnd, false);
            LRESULT(0)
        }
        WM_HOTKEY => {
            // 0.25.5：录制 F1 等已注册按键时只记录，不执行对应功能。
            if recorder::is_recording() {
                return LRESULT(0);
            }
            // 全屏切换时已排队的消息，先保留注销前的目标，避免恢复注册后误派发。
            let Some((action_id, follow_chord, key)) = global::lookup_hotkey_target(wparam.0)
            else {
                return LRESULT(0);
            };
            refresh_fullscreen(hwnd, false);
            if INPUT_STATE.with(|cell| cell.borrow().as_ref().is_some_and(|s| s.fullscreen_paused))
            {
                tracing::trace!(
                    event = "fullscreen_hotkey_skipped",
                    %action_id,
                    source = "WM_HOTKEY",
                    "前台应用全屏，跳过已排队的快捷键"
                );
                return LRESULT(0);
            }
            send_effect(InputEffect::GlobalHotkeyTriggered {
                action_id,
                follow_chord,
                key,
            });
            LRESULT(0)
        }
        WM_INPUT_DEVICE_CHANGE => {
            // wparam: GIDC_ARRIVAL(1) 或 GIDC_REMOVAL(2)
            if wparam.0 as u32 == GIDC_REMOVAL {
                let device_id = lparam.0 as usize;
                INPUT_STATE.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    if let Some(state) = guard.as_mut() {
                        reduce_and_apply(
                            state,
                            InputEvent::RawDeviceRemoved { device_id },
                            Instant::now(),
                        );
                    }
                });
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_APP_WAKEUP => {
            // 排空控制消息队列并处理
            for msg in drain_control_messages() {
                match msg {
                    ControlMsg::ManualRecovery => {
                        // 手动恢复不经过 reducer，直接设置 pending reason
                        tracing::info!("ManualRecovery requested by user");
                        REINSTALL_STATE.with(|s| {
                            let mut s = s.borrow_mut();
                            s.pending_reason = Some(match s.pending_reason {
                                Some(r) => r.merge(state::ReinstallReason::ManualRecovery),
                                None => state::ReinstallReason::ManualRecovery,
                            });
                            // 手动恢复清除退避计时器——用户显式请求应立即尝试
                            s.next_retry_at = None;
                        });
                        try_reinstall_if_safe();
                    }
                    other => {
                        let config_changed = matches!(other, ControlMsg::Config(_));
                        INPUT_STATE.with(|cell| {
                            let mut guard = cell.borrow_mut();
                            if let Some(state) = guard.as_mut() {
                                process_control_message(state, other);
                            }
                        });
                        if config_changed {
                            refresh_fullscreen(hwnd, true);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            let id = wparam.0;
            match id {
                TIMER_ID_HEARTBEAT => {
                    tracing::trace!("Heartbeat timer fired");
                    REINSTALL_STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        s.pending_reason = Some(match s.pending_reason {
                            Some(r) => r.merge(state::ReinstallReason::Heartbeat),
                            None => state::ReinstallReason::Heartbeat,
                        });
                    });
                    try_reinstall_if_safe();
                }
                TIMER_ID_REINSTALL => {
                    // One-shot：立即 KillTimer
                    if let Some(&hwnd_raw) = WND_HWND.get() {
                        let hwnd = HWND(hwnd_raw as *mut _);
                        let _ = unsafe { KillTimer(Some(hwnd), TIMER_ID_REINSTALL) };
                    }
                    // 清除退避标记
                    REINSTALL_STATE.with(|s| {
                        s.borrow_mut().next_retry_at = None;
                    });
                    try_reinstall_if_safe();
                }
                TIMER_ID_STUCK_PATROL => {
                    stuck_patrol_tick();
                    // 独立的恢复兜底，避免全屏定时器创建失败时一直处于暂停状态。
                    refresh_fullscreen(hwnd, false);
                }
                TIMER_ID_FULLSCREEN => refresh_fullscreen(hwnd, false),
                _ => {}
            }
            LRESULT(0)
        }
        WM_WTSSESSION_CHANGE => {
            // 会话变化通知（WTSRegisterSessionNotification 注册后收到）
            match wparam.0 as u32 {
                WTS_SESSION_LOCK => {
                    tracing::info!("Session locked — resetting input state");
                    apply_session_reset(state::SessionResetReason::Lock);
                }
                WTS_SESSION_UNLOCK => {
                    tracing::info!(
                        "Session unlocked — resetting input state and requesting hook recovery"
                    );
                    apply_session_reset(state::SessionResetReason::Unlock);
                    // 合并 SessionRecovery 请求
                    REINSTALL_STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        s.pending_reason = Some(match s.pending_reason {
                            Some(r) => r.merge(state::ReinstallReason::SessionRecovery),
                            None => state::ReinstallReason::SessionRecovery,
                        });
                        s.next_retry_at = Some(
                            Instant::now()
                                + Duration::from_millis(SESSION_RECOVERY_DELAY_MS as u64),
                        );
                    });
                    schedule_reinstall_timer(SESSION_RECOVERY_DELAY_MS);
                }
                _ => {}
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// 处理单个控制消息（在 hook 线程，持有 InputState 可变借用）。
///
/// 与 `ll_proc` / `hold_timer_callback` 一致，reduce 产出的 effects 通过 `send_effect`
/// 转发给主线程，`UiStateChanged` 同时更新原子快照。此前此处用 `let _ =` 丢弃了
/// `ReduceResult`，导致 `VoicePhaseChanged` 等控制消息引发的 `UiStateChanged` 事件
/// 既不 emit 到前端也不更新快照——`exclusive_chord_active` 状态对前端不可见。
fn process_control_message(state: &mut InputState, msg: ControlMsg) {
    let now = Instant::now();
    let event = match msg {
        ControlMsg::RetryGlobalHotkey { action_id, reply } => {
            // 请求超时/页面关闭后不再执行迟到的注册副作用。
            if !reply.is_closed() {
                let status = if state.fullscreen_paused {
                    Err("全屏期间已暂停快捷键，退出全屏后自动恢复".into())
                } else {
                    global::retry_global_hotkey(&state.config.global_hotkeys, &action_id)
                };
                let _ = reply.send(status);
            }
            return;
        }
        ControlMsg::Config(snapshot) => InputEvent::ConfigChanged(snapshot),
        ControlMsg::WindowChanged { visible, revision } => InputEvent::WindowChanged {
            visible,
            revision,
            reason: WindowTransitionReason::Watchdog,
        },
        ControlMsg::ViewContext(ctx) => InputEvent::ViewContextChanged(ctx),
        ControlMsg::VoicePhase(phase) => InputEvent::VoicePhaseChanged {
            gesture_id: None,
            phase,
        },
        ControlMsg::RecorderMode(mode) => InputEvent::RecorderModeChanged(mode),
        ControlMsg::ManualRecovery => {
            // ManualRecovery 在 WM_APP_WAKEUP 中已单独处理，不应到达此处。
            // 如果到达，说明逻辑有误——记录日志但不 crash。
            tracing::warn!("ManualRecovery unexpectedly reached process_control_message");
            return;
        }
        ControlMsg::Stop => {
            unsafe { PostQuitMessage(0) };
            return;
        }
    };

    reduce_and_apply(state, event, now);
}

// ── Raw Input 处理 ───────────────────────────────────────────────────────────

fn handle_wm_input(lparam: LPARAM) {
    unsafe {
        let hrawinput = HRAWINPUT(lparam.0 as *mut _);
        // 用 MaybeUninit<RAWINPUT> 保证结构体对齐（不可用 [u8; N]，会 misaligned panic）。
        let mut data = std::mem::MaybeUninit::<RAWINPUT>::uninit();
        let mut size = std::mem::size_of::<RAWINPUT>() as u32;
        let result = GetRawInputData(
            hrawinput,
            RID_INPUT,
            Some(data.as_mut_ptr() as *mut _),
            &mut size,
            std::mem::size_of::<RAWINPUTHEADER>() as u32,
        );
        if result == 0 {
            return;
        }

        let rawinput = data.assume_init_ref();
        if rawinput.header.dwType != RIM_TYPEKEYBOARD.0 {
            return;
        }

        let kb = &rawinput.data.keyboard;
        let device_id = rawinput.header.hDevice.0 as usize;
        let time_ms = GetMessageTime() as u32;

        // 专项诊断：录制期间 Raw Input 全量键盘事件入缓冲（含非修饰键），用于和
        // LL Hook 事件对账（Raw 有 Down 而 Hook 没有即可判定 Hook 链被拦截）。
        if recorder::is_recording() {
            let session_id = recorder::active_session_id();
            recorder_diag::record_raw_event(kb.VKey, kb.MakeCode, kb.Flags, device_id);
            let outcome = feed_raw_recorder(kb);
            recorder_diag::record_feed_event(session_id, kb.VKey as u32, outcome);
        }

        let Some(normalized) = raw_keyboard_to_modifier(kb, device_id) else {
            // 录制期间 Raw Input 只交给 recorder，不能触发正常动作。
            if recorder::is_recording() {
                return;
            }

            // 正常情况下 LL Hook 先处理主键，随后到达的 Raw 只用于诊断对账；
            // 若同一边沿没有 Hook 配对，则由 Raw 兜底喂入同一个 reducer。
            let is_down = (kb.Flags & RI_KEY_BREAK) == 0;
            if let Some(key) = vk_to_key(kb.VKey as u32) {
                INPUT_STATE.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(state) = guard.as_mut() else {
                        return;
                    };
                    if state.config.hotkey.key == key {
                        if take_matching_hook_main_edge(kb.VKey as u32, is_down, time_ms) {
                            // 保留 Raw 观察事件，供 Hook/Raw 对账，但不重复执行业务动作。
                            diagnostics::push_diagnostic_event(InputDiagnosticEvent {
                                seq: diagnostics::next_seq(),
                                elapsed_ms: diagnostics::elapsed_ms(),
                                source: diagnostics::DiagnosticSource::Raw,
                                key: diagnostics::DiagnosticKeyClass::MainKey,
                                transition: if is_down {
                                    diagnostics::DiagnosticTransition::Down
                                } else {
                                    diagnostics::DiagnosticTransition::Up
                                },
                                injected: None,
                                before_level: None,
                                after_level: None,
                                chord_before: state.chord.is_active(),
                                chord_after: state.chord.is_active(),
                                ui_effect_emitted: false,
                            });
                            return;
                        }

                        let now = Instant::now();
                        let event = HookKeyEvent {
                            source: InputSource::Local,
                            key,
                            is_down,
                            is_modifier: false,
                            time_ms,
                            injected: false,
                            lower_integrity_injected: false,
                            extended: (kb.Flags & (RI_KEY_E0 | RI_KEY_E1)) != 0,
                            alt_down_flag: state.modifiers.alt_down(),
                        };
                        if needs_physical_reconciliation(&event) {
                            reduce_and_apply(
                                state,
                                InputEvent::PhysicalModifiersObserved {
                                    snapshot: read_physical_modifier_snapshot(),
                                    reason: state::PhysicalObservationReason::MainKeyBoundary,
                                },
                                now,
                            );
                        }
                        // 限频 WARN（spec-backend §三"量适中"）：语音 hold 期间可能以
                        // ~30Hz 触发本分支，逐事件输出会刷屏；2s 窗口内只打首条并
                        // 附被抑制计数。hook 热路径内仅原子操作，无锁无 IO。
                        let now_ms = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis() as u64)
                            .unwrap_or_default();
                        let last_warn = RAW_MAINKEY_FALLBACK_LAST_WARN_MS.load(Ordering::Relaxed);
                        if now_ms.saturating_sub(last_warn) >= RAW_MAINKEY_FALLBACK_WARN_INTERVAL_MS
                        {
                            let suppressed =
                                RAW_MAINKEY_FALLBACK_SUPPRESSED.swap(0, Ordering::Relaxed);
                            RAW_MAINKEY_FALLBACK_LAST_WARN_MS.store(now_ms, Ordering::Relaxed);
                            tracing::warn!(
                                key = %event.key,
                                transition = if event.is_down { "down" } else { "up" },
                                suppressed_since_last = suppressed,
                                "Raw Input main-key fallback: matching WH_KEYBOARD_LL edge missing"
                            );
                        } else {
                            RAW_MAINKEY_FALLBACK_SUPPRESSED.fetch_add(1, Ordering::Relaxed);
                        }
                        reduce_and_apply(state, InputEvent::RawMainKey(event), now);
                    } else {
                        // 防止不相关键让旧 Hook 边沿跨事件残留。
                        LAST_HOOK_MAIN_EDGE.with(|edge| edge.set(None));
                    }
                });
            }
            return;
        };

        INPUT_STATE.with(|cell| {
            let mut guard = cell.borrow_mut();
            if let Some(state) = guard.as_mut() {
                reduce_and_apply(
                    state,
                    InputEvent::RawModifier(state::RawModifierEvent {
                        device_id: normalized.device_id,
                        key: normalized.key,
                        is_down: normalized.is_down,
                        time_ms,
                    }),
                    Instant::now(),
                );
            }
        });
    }
}

// ── 启动入口 ─────────────────────────────────────────────────────────────────

/// 启动 Windows 钩子线程。
pub fn start_hook_thread() {
    std::thread::Builder::new()
        .name("blink-hotkey".into())
        .spawn(hook_thread_main)
        .expect("failed to spawn hotkey thread");
}

/// Hook 线程主函数：初始化 → 消息循环 → 清理。
fn hook_thread_main() {
    unsafe {
        // 初始化状态机
        let mut state = InputState::default();
        let initial_config = get_config_snapshot();
        let result = state::reduce(
            &mut state,
            InputEvent::ConfigChanged(initial_config),
            Instant::now(),
        );
        // 初始化阶段也需 apply_reduce_result：确保初始 UI 快照发布到原子变量，
        // 使 register_main_input_view 能读到正确 revision。
        apply_reduce_result(&state, &result);
        INPUT_STATE.with(|cell| {
            *cell.borrow_mut() = Some(state);
        });

        // 初始化 message-only window + Raw Input
        init_window();

        if let Some(&raw) = WND_HWND.get() {
            refresh_fullscreen(HWND(raw as *mut _), true);
        }

        // 安装 Hook。首次安装失败时保留消息泵，由同一退避机制持续恢复。
        match install_low_level_keyboard_hook() {
            Ok(hhook) => {
                HHOOK_SLOT.with(|slot| {
                    *slot.borrow_mut() = Some(hhook);
                });
                let generation = HOOK_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
                tracing::info!(
                    reason = "Initial",
                    old_generation = generation - 1,
                    new_generation = generation,
                    installed = true,
                    hook_ptr = hhook.0 as usize,
                    "WH_KEYBOARD_LL hook installed"
                );
            }
            Err(e) => {
                tracing::error!(?e, "SetWindowsHookExW failed for WH_KEYBOARD_LL");
                tracing::info!(
                    reason = "Initial",
                    old_generation = 0,
                    new_generation = 0,
                    installed = false,
                    "hotkey_hook_generation_changed"
                );
                REINSTALL_STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.pending_reason = Some(state::ReinstallReason::SessionRecovery);
                    s.attempt = 1;
                    s.hook_available = false;
                    let delay = state::retry_delay_ms(s.attempt);
                    s.next_retry_at = Some(Instant::now() + Duration::from_millis(delay as u64));
                    schedule_reinstall_timer(delay);
                });
            }
        }

        // 初始化 hook 诊断快照
        REINSTALL_STATE.with(|s| {
            update_hook_diagnostics(&s.borrow());
        });

        // 心跳定时器：60 秒安全网，防止 hook 被系统静默移除
        // （锁屏/超时/休眠等场景）。UnhookWindowsHookEx + SetWindowsHookExW 开销极小。
        if let Some(&hwnd_raw) = WND_HWND.get() {
            let hwnd = HWND(hwnd_raw as *mut _);
            let _ = SetTimer(Some(hwnd), TIMER_ID_HEARTBEAT, HEARTBEAT_INTERVAL_MS, None);
            let _ = SetTimer(
                Some(hwnd),
                TIMER_ID_STUCK_PATROL,
                STUCK_PATROL_INTERVAL_MS,
                None,
            );
            tracing::debug!(
                "Heartbeat timer started ({}ms), stuck-key patrol timer started ({}ms)",
                HEARTBEAT_INTERVAL_MS,
                STUCK_PATROL_INTERVAL_MS
            );
        }

        // 消息循环
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            // 每条消息处理后检查是否可以安全重装 Hook
            try_reinstall_if_safe();
        }

        // 清理
        if let Some(&hwnd_raw) = WND_HWND.get() {
            let hwnd = HWND(hwnd_raw as *mut _);
            let _ = KillTimer(Some(hwnd), TIMER_ID_HEARTBEAT);
            let _ = KillTimer(Some(hwnd), TIMER_ID_REINSTALL);
            let _ = KillTimer(Some(hwnd), TIMER_ID_STUCK_PATROL);
            stop_fullscreen_watch(hwnd);
        }
        HHOOK_SLOT.with(|slot| {
            if let Some(hhook) = slot.borrow_mut().take() {
                let _ = UnhookWindowsHookEx(hhook);
            }
        });
        tracing::info!("WH_KEYBOARD_LL hook uninstalled");
        destroy_window();
    }
}

/// 初始化 message-only window + Raw Input。
fn init_window() {
    unsafe {
        // 注册窗口类
        let class_name: Vec<u16> = WND_CLASS.encode_utf16().chain(std::iter::once(0)).collect();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        // 创建不可见窗口（等同 message-only window）。
        // 不用 HWND_MESSAGE（HWND(-1)）--windows 0.62 下该构造产生
        // ERROR_INVALID_WINDOW_HANDLE(0x80070578)。改用 None parent + 无 WS_VISIBLE，
        // 与 clipboard 监听窗口同模式（已验证可行），窗口不可见即可作消息泵。
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        );

        if let Ok(hwnd) = hwnd {
            let _ = WND_HWND.set(hwnd.0 as isize);

            // 注册 Raw Input：keyboard, RIDEV_INPUTSINK | RIDEV_DEVNOTIFY
            let rid = RAWINPUTDEVICE {
                usUsagePage: HID_USAGE_PAGE_GENERIC,
                usUsage: HID_USAGE_KEYBOARD,
                dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
                hwndTarget: hwnd,
            };
            let result =
                RegisterRawInputDevices(&[rid], std::mem::size_of::<RAWINPUTDEVICE>() as u32);
            if result.is_ok() {
                RAW_REGISTERED.with(|cell| cell.set(true));
                tracing::info!("Raw Input registered (keyboard, INPUTSINK|DEVNOTIFY)");
            } else {
                RAW_REGISTERED.with(|cell| cell.set(false));
                tracing::warn!(?result, "RegisterRawInputDevices failed (degraded)");
            }

            // 注册会话变化通知（锁屏/解锁后重装 hook）
            // NOTIFY_FOR_THIS_SESSION = 0：只接收当前会话的通知
            if WTSRegisterSessionNotification(hwnd, 0).is_ok() {
                tracing::info!("WTS session notification registered");
                WTS_REGISTERED.with(|cell| cell.set(true));
            } else {
                tracing::warn!("WTSRegisterSessionNotification failed (degraded)");
                WTS_REGISTERED.with(|cell| cell.set(false));
            }
        } else {
            RAW_REGISTERED.with(|cell| cell.set(false));
            tracing::warn!(error = ?hwnd, "CreateWindowExW failed (degraded)");
        }
    }
}

/// 销毁 window。
fn destroy_window() {
    // 0.22.12：先注销全部全局快捷键（应用退出释放组合键）
    global::unregister_all();
    if let Some(&hwnd) = WND_HWND.get() {
        unsafe {
            let hwnd = HWND(hwnd as *mut _);
            // 注销 WTS 会话通知
            if WTS_REGISTERED.with(|cell| cell.get()) {
                let _ = WTSUnRegisterSessionNotification(hwnd);
                tracing::debug!("WTS session notification unregistered");
            }
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// 唤醒 Hook 线程处理控制消息（由 mod.rs::send_control() 调用）。
pub fn post_control_wakeup() {
    if let Some(&hwnd) = WND_HWND.get() {
        let _ = unsafe {
            PostMessageW(
                Some(windows::Win32::Foundation::HWND(hwnd as *mut _)),
                WM_APP_WAKEUP,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
}

// ── 测试 ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_menu_mask_is_a_balanced_unmapped_non_modifier_pair() {
        use windows::Win32::UI::Input::KeyboardAndMouse::KEYEVENTF_KEYUP;
        let inputs = alt_menu_mask_inputs();
        for (index, input) in inputs.iter().enumerate() {
            let key = unsafe { input.Anonymous.ki };
            assert_eq!(key.wVk.0, 0xFF);
            assert_eq!(key.dwExtraInfo, ALT_MENU_MASK_TAG);
            assert_eq!(key.dwFlags.contains(KEYEVENTF_KEYUP), index == 1);
            assert!(!is_modifier_key(key.wVk.0 as u32));
            let hook = KBDLLHOOKSTRUCT {
                vkCode: key.wVk.0 as u32,
                flags: LLKHF_INJECTED,
                dwExtraInfo: key.dwExtraInfo,
                ..Default::default()
            };
            let msg = if index == 0 {
                WM_SYSKEYDOWN
            } else {
                WM_SYSKEYUP
            };
            assert!(
                normalize_hook_event(&hook, msg).is_none(),
                "占位键不得进入 reducer 中止 hold"
            );
        }
    }

    #[test]
    fn mask_for_config_modifier_basic() {
        // 只测试 vk_to_key / is_modifier_key 逻辑
        assert_eq!(vk_to_key(0x41), Some("a".to_string()));
        assert_eq!(vk_to_key(0x30), Some("0".to_string()));
        assert!(is_modifier_key(VK_LCONTROL.0 as u32));
        assert!(is_modifier_key(VK_LMENU.0 as u32));
        assert!(!is_modifier_key(0x41));
    }

    /// 0.26.18：键名与注册层 vk_for_key 双向对齐（向量真源见 mod.rs
    /// test_vectors，与 state.rs is_supported_global_hotkey、前端测试同源）。
    #[test]
    fn vk_to_key_roundtrips_extended_global_hotkey_keys() {
        for &(vk, name) in super::super::test_vectors::EXTENDED_VK_KEY_PAIRS {
            assert_eq!(
                vk_to_key(vk).as_deref(),
                Some(name),
                "vk_to_key(0x{vk:X}) 应为 {name}"
            );
        }
        // 方向键改短名后旧长名不再产出（旧主热键配置别名归一见 app/config.rs）
        assert_ne!(vk_to_key(0x26).as_deref(), Some("ArrowUp"));
        // 导航键此前未映射（录制会 UnsupportedVk 忽略），现在可录制
        assert_eq!(vk_to_key(0x21).as_deref(), Some("pageup"));
    }

    #[test]
    fn raw_recorder_normalizes_main_key_and_ignores_its_keyup() {
        assert_eq!(
            normalize_raw_recorder_input(0x41, 0x1E, 0),
            RawRecorderInput::KeyDown("a".to_string())
        );
        assert_eq!(
            normalize_raw_recorder_input(0x41, 0x1E, RI_KEY_BREAK),
            RawRecorderInput::Ignore(recorder_diag::FeedIgnoreReason::NonModifierKeyup)
        );
    }

    #[test]
    fn raw_recorder_distinguishes_left_and_right_modifiers() {
        assert_eq!(
            normalize_raw_recorder_input(VK_CONTROL.0, 0x1D, 0),
            RawRecorderInput::ModifierDown("lctrl".to_string())
        );
        assert_eq!(
            normalize_raw_recorder_input(VK_CONTROL.0, 0x1D, RI_KEY_E0),
            RawRecorderInput::ModifierDown("rctrl".to_string())
        );
        assert_eq!(
            normalize_raw_recorder_input(VK_SHIFT.0, 0x2A, 0),
            RawRecorderInput::ModifierDown("lshift".to_string())
        );
        assert_eq!(
            normalize_raw_recorder_input(VK_SHIFT.0, 0x36, 0),
            RawRecorderInput::ModifierDown("rshift".to_string())
        );
        assert_eq!(
            normalize_raw_recorder_input(VK_MENU.0, 0x38, RI_KEY_E0),
            RawRecorderInput::ModifierDown("ralt".to_string())
        );
    }

    #[test]
    fn raw_recorder_maps_windows_keys_to_meta() {
        assert_eq!(
            normalize_raw_recorder_input(VK_LWIN.0, 0x5B, RI_KEY_E0),
            RawRecorderInput::ModifierDown("meta".to_string())
        );
        assert_eq!(
            normalize_raw_recorder_input(VK_RWIN.0, 0x5C, RI_KEY_E0 | RI_KEY_BREAK),
            RawRecorderInput::ModifierUp("meta".to_string())
        );
    }

    #[test]
    fn hook_raw_edge_match_accepts_same_edge_with_small_delay() {
        let hook = HookMainEdge {
            vk: VK_SPACE.0 as u32,
            is_down: true,
            time_ms: 1_000,
        };
        assert!(hook_edge_matches_raw(hook, VK_SPACE.0 as u32, true, 1_012));
    }

    #[test]
    fn hook_raw_edge_match_rejects_opposite_or_stale_edge() {
        let hook = HookMainEdge {
            vk: VK_SPACE.0 as u32,
            is_down: true,
            time_ms: 1_000,
        };
        assert!(!hook_edge_matches_raw(
            hook,
            VK_SPACE.0 as u32,
            false,
            1_012
        ));
        assert!(!hook_edge_matches_raw(hook, VK_SPACE.0 as u32, true, 1_101));
    }

    #[test]
    fn stuck_patrol_never_force_clears_during_visible_or_chord_interaction() {
        let mut state = state::InputState::default();
        assert!(stuck_patrol_context_is_safe(&state));

        state.window.visible = true;
        assert!(!stuck_patrol_context_is_safe(&state));

        state.window.visible = false;
        state.chord = state::ChordSession::Active {
            session_id: 1,
            last_triggered_key: None,
        };
        assert!(!stuck_patrol_context_is_safe(&state));
    }
}
