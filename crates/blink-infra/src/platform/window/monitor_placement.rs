//! 多屏选屏、桌面壳过滤、实时工作区/Per-Monitor DPI 快照与跨屏两步定位原语（0.30.6）。
//!
//! **为什么抽离为公共原语**：
//! - `GetForegroundWindow()` 在点击副屏桌面空白处、副屏任务栏或最小化/cloaked 窗口时，
//!   常返回 `Progman`/`WorkerW`（跨全虚拟桌面）、`Shell_SecondaryTrayWnd` 或 `(-32000, -32000)`，
//!   直接取窗口中心或裸调 `MonitorFromWindow` 会把窗口错误拉回主屏。
//! - 跨不同 DPI 显示器直接单次 `SetWindowPos(x, y, w, h)` 时，窗口移动瞬间触发的
//!   `WM_DPICHANGED` 会按目标屏比例二次改写尺寸/位置；正确做法是先 `SWP_NOSIZE` 移入目标屏
//!   触发 DPI 切换，再按目标屏工作区和 `target_dpi` 设最终物理位置与尺寸。
//! - 窗口定位统一走实时 Win32 `GetMonitorInfoW(MONITORINFOEXW)` + `GetDpiForMonitor`，
//!   避免依赖 `tao` 缓存快照在显示器拓扑/DPI 变化后滞后。

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GWL_STYLE, GetAncestor, GetClassNameW, GetClientRect, GetCursorPos, GetForegroundWindow, GetSystemMetrics,
    GetWindowLongW, GetWindowThreadProcessId, WS_CAPTION, WS_MAXIMIZE,
    GetWindowRect, IsIconic, IsWindow, IsWindowVisible, SET_WINDOW_POS_FLAGS, SM_CMONITORS,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
};

use crate::platform::dpi;

const MONITORINFOF_PRIMARY_FLAG: u32 = 1;
/// Windows 最小化顶层窗口的经典哨兵坐标为 `(-32000, -32000)`；留 2000px 裕量防变体。
const MINIMIZED_SENTINEL_COORD: i32 = -30_000;
/// 判定窗口覆盖全虚拟桌面时的边沿容差（物理像素，覆盖无边框阴影/任务栏细微差异）。
const VIRTUAL_DESKTOP_SPAN_TOLERANCE: i32 = 16;

/// 物理像素矩形（虚拟屏幕坐标系，副屏位于左侧/上方时坐标可为负）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicalRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PhysicalRect {
    #[inline]
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    #[inline]
    pub const fn from_win32(rect: RECT) -> Self {
        Self {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        }
    }

    #[inline]
    pub const fn to_win32(self) -> RECT {
        RECT {
            left: self.left,
            top: self.top,
            right: self.right,
            bottom: self.bottom,
        }
    }

    #[inline]
    pub fn width(self) -> i32 {
        (i64::from(self.right) - i64::from(self.left)).clamp(0, i64::from(i32::MAX)) as i32
    }

    #[inline]
    pub fn height(self) -> i32 {
        (i64::from(self.bottom) - i64::from(self.top)).clamp(0, i64::from(i32::MAX)) as i32
    }

    #[inline]
    pub fn width_u32(self) -> u32 {
        (i64::from(self.right) - i64::from(self.left)).clamp(0, i64::from(u32::MAX)) as u32
    }

    #[inline]
    pub fn height_u32(self) -> u32 {
        (i64::from(self.bottom) - i64::from(self.top)).clamp(0, i64::from(u32::MAX)) as u32
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    /// 将 `(x, y)` 钳制到本矩形内（物理像素）。窗口尺寸大于本矩形时贴齐左上角。
    pub fn clamp_origin(self, x: i32, y: i32, width: i32, height: i32) -> (i32, i32) {
        let left = i64::from(self.left);
        let top = i64::from(self.top);
        let right = i64::from(self.right);
        let bottom = i64::from(self.bottom);
        let w = i64::from(width.max(0));
        let h = i64::from(height.max(0));
        let max_x = (right - w).max(left);
        let max_y = (bottom - h).max(top);
        (
            i64::from(x).clamp(left, max_x) as i32,
            i64::from(y).clamp(top, max_y) as i32,
        )
    }

    /// 计算将指定物理尺寸窗口居中到本矩形后的左上角原点（超宽/超高时贴齐左上）。
    pub fn center_origin(self, width: i32, height: i32) -> (i32, i32) {
        let w = i64::from(width.max(0));
        let h = i64::from(height.max(0));
        let cx = i64::from(self.left) + (i64::from(self.right) - i64::from(self.left) - w) / 2;
        let cy = i64::from(self.top) + (i64::from(self.bottom) - i64::from(self.top) - h) / 2;
        self.clamp_origin(cx as i32, cy as i32, width, height)
    }
}

/// 实时 Win32 显示器快照（`GetMonitorInfoW(MONITORINFOEXW)` + `GetDpiForMonitor`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorSnapshot {
    /// 与 `tao::Monitor::name()` 一致的 Win32 设备名（如 `\\.\DISPLAY1`）。
    pub device_name: Option<String>,
    /// 显示器完整物理边界（`rcMonitor`）。
    pub monitor: PhysicalRect,
    /// 显示器工作区物理边界（`rcWork`，排除任务栏）。
    pub work_area: PhysicalRect,
    /// Per-Monitor Effective DPI（最低 96）。
    pub dpi: u32,
    /// 是否为主显示器（`MONITORINFOF_PRIMARY`）。
    pub is_primary: bool,
}

impl MonitorSnapshot {
    /// 与既有 `windows.json` 兼容的稳定显示器键：优先 `szDevice`，缺失时回退 `"{left},{top}"`。
    pub fn monitor_key(&self) -> String {
        self.device_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{},{}", self.monitor.left, self.monitor.top))
    }

    /// 有效 DPI 缩放系数（`dpi / 96.0`，最低 1.0）。
    #[inline]
    pub fn scale_factor(&self) -> f64 {
        dpi::scale_factor(self.dpi)
    }
}

/// 显式多屏选屏策略：按窗口交互语义决定目标显示器，禁止业务层裸调 `GetForegroundWindow()`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetMonitorPolicy {
    /// 优先光标所在显示器，光标不可用时回退主显示器。
    /// 适用于热键/鼠标即时唤起的面板类窗口（主窗口、剪贴板兜底、快捷面板）。
    CursorFirst,
    /// 优先可信前台窗口所在显示器；自动过滤桌面壳、任务栏、最小化、cloaked 及
    /// 覆盖全虚拟桌面的壳窗口，过滤后回退光标所在显示器，再回退主显示器。
    /// 适用于依托当前工作窗口上下文的新建窗口（如新建便签）。
    ActiveWindowOrCursor,
}

/// 前台窗口可信度探测快照（纯数据，便于跨壳窗口边界条件全量单测）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForegroundWindowProbe {
    pub class_name: String,
    pub visible: bool,
    pub minimized: bool,
    pub cloaked: bool,
    pub rect: PhysicalRect,
    pub virtual_desktop: Option<PhysicalRect>,
    pub multi_monitor: bool,
}

/// 跨屏几何提交结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppliedGeometry {
    pub rect: PhysicalRect,
    /// 最终物理矩形相对调用前是否发生变化。
    pub changed: bool,
    /// 调用前后窗口所在屏 DPI 是否发生变化。
    pub dpi_changed: bool,
}

/// 判断窗口类名是否属于 Windows 桌面壳或主/副屏任务栏。
pub fn is_shell_window_class(class_name: &str) -> bool {
    class_name.eq_ignore_ascii_case("Progman")
        || class_name.eq_ignore_ascii_case("WorkerW")
        || class_name.eq_ignore_ascii_case("Shell_TrayWnd")
        || class_name.eq_ignore_ascii_case("Shell_SecondaryTrayWnd")
}

/// 判断矩形是否落入 Windows 最小化哨兵坐标（如 `(-32000, -32000)`）。
#[inline]
pub fn is_minimized_sentinel_rect(rect: PhysicalRect) -> bool {
    rect.left <= MINIMIZED_SENTINEL_COORD && rect.top <= MINIMIZED_SENTINEL_COORD
}

/// 判断窗口是否覆盖了整个虚拟桌面（多屏桌面壳/全桌面合成层特征）。
pub fn covers_virtual_desktop(rect: PhysicalRect, virtual_desktop: PhysicalRect) -> bool {
    if virtual_desktop.is_empty() || rect.is_empty() {
        return false;
    }
    rect.left <= virtual_desktop.left.saturating_add(VIRTUAL_DESKTOP_SPAN_TOLERANCE)
        && rect.right >= virtual_desktop.right.saturating_sub(VIRTUAL_DESKTOP_SPAN_TOLERANCE)
        && rect.top <= virtual_desktop.top.saturating_add(VIRTUAL_DESKTOP_SPAN_TOLERANCE)
        && rect.bottom >= virtual_desktop.bottom.saturating_sub(VIRTUAL_DESKTOP_SPAN_TOLERANCE)
}

/// 判断前台窗口快照是否可作为 `ActiveWindowOrCursor` 的可信选屏依据。
pub fn is_usable_foreground_window(probe: &ForegroundWindowProbe) -> bool {
    if is_shell_window_class(&probe.class_name) {
        return false;
    }
    if !probe.visible || probe.minimized || probe.cloaked || probe.rect.is_empty() {
        return false;
    }
    if is_minimized_sentinel_rect(probe.rect) {
        return false;
    }
    if probe.multi_monitor
        && probe
            .virtual_desktop
            .is_some_and(|vd| covers_virtual_desktop(probe.rect, vd))
    {
        return false;
    }
    true
}

/// 计算跨 DPI 两步定位第一步（`SWP_NOSIZE`）的探测落点：
/// 将窗口以**当前物理尺寸**钳制进目标屏工作区，避免从高 DPI 大窗切到低 DPI 小屏边缘时
/// 重心仍落在旧屏导致第一步未触发 `WM_DPICHANGED`。
pub(crate) fn cross_dpi_step1_origin(
    target_x: i32,
    target_y: i32,
    current_rect: PhysicalRect,
    target_work_area: Option<PhysicalRect>,
) -> (i32, i32) {
    match target_work_area {
        Some(work) if !work.is_empty() => {
            work.clamp_origin(target_x, target_y, current_rect.width(), current_rect.height())
        }
        _ => (target_x, target_y),
    }
}

fn decode_device_name(raw: &[u16]) -> Option<String> {
    let len = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    if len == 0 {
        return None;
    }
    let name = String::from_utf16_lossy(&raw[..len]);
    (!name.is_empty()).then_some(name)
}

/// 从 `HMONITOR` 实时读取显示器设备名、完整矩形、工作区与 Per-Monitor DPI。
pub fn monitor_snapshot(hmon: HMONITOR) -> Result<MonitorSnapshot, String> {
    let mut info = MONITORINFOEXW {
        monitorInfo: MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
            ..Default::default()
        },
        szDevice: [0; 32],
    };
    let ok = unsafe { GetMonitorInfoW(hmon, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) };
    if !ok.as_bool() {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(MonitorSnapshot {
        device_name: decode_device_name(&info.szDevice),
        monitor: PhysicalRect::from_win32(info.monitorInfo.rcMonitor),
        work_area: PhysicalRect::from_win32(info.monitorInfo.rcWork),
        dpi: dpi::get_dpi_for_hmonitor(hmon),
        is_primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY_FLAG) != 0,
    })
}

/// 查询主显示器实时快照。
pub fn primary_monitor_snapshot() -> Result<MonitorSnapshot, String> {
    let hmon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    monitor_snapshot(hmon)
}

/// 查询指定虚拟屏幕物理点所在（或最近）显示器的实时快照。
pub fn monitor_for_point(x: i32, y: i32) -> Result<MonitorSnapshot, String> {
    let hmon = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    monitor_snapshot(hmon)
}

/// 查询指定窗口当前所在（或最近）显示器的实时快照。
pub fn monitor_for_hwnd(hwnd: HWND) -> Result<MonitorSnapshot, String> {
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    monitor_snapshot(hmon)
}

/// 读取窗口物理外框矩形（虚拟屏幕坐标系，与 `SetWindowPos` 同坐标系）。
pub fn window_rect(hwnd: HWND) -> Result<PhysicalRect, String> {
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect) }.map_err(|e| e.to_string())?;
    Ok(PhysicalRect::from_win32(rect))
}

fn current_cursor_pos() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    unsafe { GetCursorPos(&mut pt) }.ok()?;
    Some((pt.x, pt.y))
}

fn virtual_desktop_bounds() -> (Option<PhysicalRect>, bool) {
    let monitors = unsafe { GetSystemMetrics(SM_CMONITORS) };
    let left = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let top = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let width = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let height = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
    let rect = (width > 0 && height > 0)
        .then_some(PhysicalRect::new(left, top, left + width, top + height));
    (rect, monitors > 1)
}

fn probe_foreground_window(hwnd: HWND) -> Option<(HWND, ForegroundWindowProbe)> {
    if hwnd.is_invalid() || !unsafe { IsWindow(Some(hwnd)).as_bool() } {
        return None;
    }
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    let target = if !root.is_invalid() && unsafe { IsWindow(Some(root)).as_bool() } {
        root
    } else {
        hwnd
    };
    let mut class_buf = [0u16; 128];
    let class_len = unsafe { GetClassNameW(target, &mut class_buf) };
    let class_name = if class_len > 0 {
        String::from_utf16_lossy(&class_buf[..class_len as usize])
    } else {
        String::new()
    };
    let rect = window_rect(target).ok()?;
    let visible = unsafe { IsWindowVisible(target).as_bool() };
    let minimized = unsafe { IsIconic(target).as_bool() };
    let cloaked = super::control::is_cloaked(target);
    let (virtual_desktop, multi_monitor) = virtual_desktop_bounds();
    Some((
        target,
        ForegroundWindowProbe {
            class_name,
            visible,
            minimized,
            cloaked,
            rect,
            virtual_desktop,
            multi_monitor,
        },
    ))
}

/// 只认前台应用的客户区，避免把带不可见边框的最大化外框当成全屏。
/// 任务栏自动隐藏时工作区可能等于整屏，再排除保留标题栏的最大化窗口。
fn fullscreen_client(client: PhysicalRect, monitor: PhysicalRect, style: u32) -> bool {
    let maximized_frame = WS_MAXIMIZE.0 | WS_CAPTION.0;
    !monitor.is_empty() && client == monitor && style & maximized_frame != maximized_frame
}

/// 仅在消息循环中采样。无法确认前台、进程或几何时，保留快捷键。
pub(crate) fn external_foreground_fullscreen() -> bool {
    let Some((hwnd, probe)) = probe_foreground_window(unsafe { GetForegroundWindow() }) else {
        return false;
    };
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 || pid == std::process::id() || probe.class_name.is_empty()
        || !is_usable_foreground_window(&probe)
    {
        return false;
    }
    let Ok(screen) = monitor_for_hwnd(hwnd) else {
        return false;
    };
    let mut rect = RECT::default();
    let mut origin = POINT::default();
    if unsafe { GetClientRect(hwnd, &mut rect) }.is_err()
        || !unsafe { ClientToScreen(hwnd, &mut origin) }.as_bool()
    {
        return false;
    }
    let client = PhysicalRect::new(
        origin.x,
        origin.y,
        origin.x.saturating_add(rect.right),
        origin.y.saturating_add(rect.bottom),
    );
    fullscreen_client(client, screen.monitor, unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32)
}

/// 按显式策略解析目标显示器实时快照。
///
/// - `cursor_override`：若调用方在热键触发瞬间已采集光标物理坐标，传入以避免异步等待期间光标漂移；
///   传 `None` 时实时调用 `GetCursorPos` 采集。
pub fn resolve_target_monitor(
    policy: TargetMonitorPolicy,
    cursor_override: Option<(i32, i32)>,
) -> Result<MonitorSnapshot, String> {
    if policy == TargetMonitorPolicy::ActiveWindowOrCursor {
        let fg = unsafe { GetForegroundWindow() };
        if let Some((root, probe)) = probe_foreground_window(fg) {
            if is_usable_foreground_window(&probe) {
                if let Ok(snapshot) = monitor_for_hwnd(root) {
                    tracing::trace!(
                        class = %probe.class_name,
                        monitor = %snapshot.monitor_key(),
                        dpi = snapshot.dpi,
                        "resolve_target_monitor: adopted active foreground window monitor"
                    );
                    return Ok(snapshot);
                }
            } else {
                tracing::trace!(
                    class = %probe.class_name,
                    visible = probe.visible,
                    minimized = probe.minimized,
                    cloaked = probe.cloaked,
                    multi_monitor = probe.multi_monitor,
                    "resolve_target_monitor: filtered untrusted foreground window, falling back to cursor"
                );
            }
        }
    }

    if let Some((cx, cy)) = cursor_override.or_else(current_cursor_pos) {
        return monitor_for_point(cx, cy);
    }
    primary_monitor_snapshot()
}

/// 跨 DPI 安全两步定位原语：
/// 1. 若窗口当前 DPI 与 `target_dpi` 不同，先以 `SWP_NOSIZE` 移入目标屏触发 `WM_DPICHANGED`；
/// 2. 再按目标屏物理原点 `(x, y)` 与物理尺寸 `(width, height)` 一次性提交最终边界；
/// 3. 若跨 DPI 过程中因延迟 `WM_DPICHANGED` 产生二次缩放漂移，追加一次最终校正。
pub fn apply_window_geometry_for_dpi(
    hwnd: HWND,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    target_dpi: u32,
    target_work_area: Option<PhysicalRect>,
) -> Result<AppliedGeometry, String> {
    if width <= 0 || height <= 0 {
        return Err(format!("invalid window size: {width}x{height}"));
    }
    let original = window_rect(hwnd)?;
    let initial_dpi = dpi::get_dpi_for_hwnd(hwnd);
    let target_dpi = target_dpi.max(dpi::DEFAULT_DPI);
    let flags = SET_WINDOW_POS_FLAGS(SWP_NOZORDER.0 | SWP_NOACTIVATE.0);

    // 第一步：跨 DPI 时先不改尺寸地移入目标屏，让 Windows/tao 先完成 DPI 切换。
    if initial_dpi != target_dpi {
        let (step1_x, step1_y) = cross_dpi_step1_origin(x, y, original, target_work_area);
        unsafe {
            SetWindowPos(
                hwnd,
                None,
                step1_x,
                step1_y,
                0,
                0,
                SET_WINDOW_POS_FLAGS(flags.0 | SWP_NOSIZE.0),
            )
        }
        .map_err(|e| e.to_string())?;
    }

    // 第二步：提交目标屏下的准确物理位置与尺寸。
    let before_step2 = window_rect(hwnd)?;
    let needs_step2 = (
        before_step2.left,
        before_step2.top,
        before_step2.width(),
        before_step2.height(),
    ) != (x, y, width, height);
    if needs_step2 {
        unsafe { SetWindowPos(hwnd, None, x, y, width, height, flags) }
            .map_err(|e| e.to_string())?;
    }

    // 兜底校正：若第二步才触发跨屏 DPI 翻转导致 WM_DPICHANGED 改写边界，再对齐一次。
    let mut final_rect = window_rect(hwnd)?;
    let drifted = (
        final_rect.left,
        final_rect.top,
        final_rect.width(),
        final_rect.height(),
    ) != (x, y, width, height);
    if drifted && initial_dpi != target_dpi {
        unsafe { SetWindowPos(hwnd, None, x, y, width, height, flags) }
            .map_err(|e| e.to_string())?;
        final_rect = window_rect(hwnd)?;
    }

    let final_dpi = dpi::get_dpi_for_hwnd(hwnd);
    Ok(AppliedGeometry {
        rect: final_rect,
        changed: final_rect != original,
        dpi_changed: final_dpi != initial_dpi,
    })
}

/// 复核跨 DPI 摆放用的容差：隐形边框与客户区在两档 DPI 下各自取整。
const DPI_RESCALE_TOLERANCE: i32 = 3;

/// 判断窗口当前外框是不是「迟到的 `WM_DPICHANGED` 改写过的目标外框」（0.31.15）。
///
/// `target` 是两步定位提交的物理外框，`dpi` 是摆放前窗口所在屏与落点所在屏的 DPI。
/// 隐藏的窗口跨 DPI 移动后，Windows 可能晚一些才发 `WM_DPICHANGED`，tao 收到后按
/// 「保持逻辑尺寸」把外框放大或缩小到目标宽高 × `dpi.1 / dpi.0`，原点不动。只有原点仍在
/// 目标位置、宽高恰好是这个换算结果（容差内）才算：用户拖动过的话原点对不上，缩放过的话
/// 比例对不上。
pub fn is_dpi_rescale(current: PhysicalRect, target: (i32, i32, i32, i32), dpi: (u32, u32)) -> bool {
    let (x, y, w, h) = target;
    if (current.left, current.top) != (x, y) || dpi.0 == 0 || dpi.0 == dpi.1 {
        return false;
    }
    if (current.width(), current.height()) == (w, h) {
        return false;
    }
    let scaled =
        |value: i32| (f64::from(value) * f64::from(dpi.1) / f64::from(dpi.0)).round() as i32;
    (current.width() - scaled(w)).abs() <= DPI_RESCALE_TOLERANCE
        && (current.height() - scaled(h)).abs() <= DPI_RESCALE_TOLERANCE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dual_vd() -> PhysicalRect {
        // 副屏在左 (-1920..0) + 主屏在右 (0..2560)
        PhysicalRect::new(-1920, 0, 2560, 1440)
    }

    fn normal_probe() -> ForegroundWindowProbe {
        ForegroundWindowProbe {
            class_name: "Chrome_WidgetWin_1".to_owned(),
            visible: true,
            minimized: false,
            cloaked: false,
            rect: PhysicalRect::new(-1800, 100, -400, 900),
            virtual_desktop: Some(dual_vd()),
            multi_monitor: true,
        }
    }

    #[test]
    fn fullscreen_checks_whole_client_on_its_own_monitor() {
        let screen = PhysicalRect::new(-1920, -120, 0, 960);
        assert!(fullscreen_client(screen, screen, 0));
        assert!(fullscreen_client(screen, screen, WS_MAXIMIZE.0));
        assert!(!fullscreen_client(screen, screen, WS_MAXIMIZE.0 | WS_CAPTION.0));
        assert!(!fullscreen_client(PhysicalRect { bottom: 920, ..screen }, screen, 0));
        assert!(!fullscreen_client(PhysicalRect { top: -88, ..screen }, screen, 0));
        assert!(!fullscreen_client(PhysicalRect::new(0, 0, 1920, 1080), screen, 0));
    }

    #[test]
    fn filters_desktop_shell_and_taskbars_case_insensitively() {
        for class in [
            "Progman",
            "progman",
            "WorkerW",
            "WORKERW",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
        ] {
            let mut probe = normal_probe();
            probe.class_name = class.to_owned();
            assert!(
                !is_usable_foreground_window(&probe),
                "shell class `{class}` must be filtered"
            );
        }
    }

    #[test]
    fn filters_invisible_minimized_cloaked_and_empty_windows() {
        let mut invisible = normal_probe();
        invisible.visible = false;
        assert!(!is_usable_foreground_window(&invisible));

        let mut iconic = normal_probe();
        iconic.minimized = true;
        assert!(!is_usable_foreground_window(&iconic));

        let mut sentinel = normal_probe();
        sentinel.rect = PhysicalRect::new(-32000, -32000, -31840, -31972);
        assert!(!is_usable_foreground_window(&sentinel));

        let mut cloaked = normal_probe();
        cloaked.cloaked = true;
        assert!(!is_usable_foreground_window(&cloaked));

        let mut empty = normal_probe();
        empty.rect = PhysicalRect::new(100, 100, 100, 300);
        assert!(!is_usable_foreground_window(&empty));
    }

    #[test]
    fn filters_full_virtual_desktop_shell_only_in_multi_monitor() {
        let mut spanning = normal_probe();
        spanning.class_name = "CustomDesktopOverlay".to_owned();
        spanning.rect = dual_vd();
        assert!(!is_usable_foreground_window(&spanning));

        // 略微缩进（如无边框 8px 差）仍判定为覆盖全虚拟桌面
        let mut near_spanning = spanning.clone();
        near_spanning.rect = PhysicalRect::new(-1912, 8, 2552, 1432);
        assert!(!is_usable_foreground_window(&near_spanning));

        // 单屏最大化应用覆盖整个虚拟桌面，不应误杀
        let mut single_max = normal_probe();
        single_max.multi_monitor = false;
        single_max.virtual_desktop = Some(PhysicalRect::new(0, 0, 1920, 1080));
        single_max.rect = PhysicalRect::new(-8, -8, 1928, 1088);
        assert!(is_usable_foreground_window(&single_max));

        // 多屏下仅在单块副屏最大化的应用，不应误杀
        let mut secondary_max = normal_probe();
        secondary_max.rect = PhysicalRect::new(-1928, -8, 8, 1048);
        assert!(is_usable_foreground_window(&secondary_max));
    }

    #[test]
    fn accepts_normal_window_on_negative_secondary_monitor() {
        assert!(is_usable_foreground_window(&normal_probe()));
    }

    #[test]
    fn physical_rect_clamps_and_centers_with_negative_and_undersized_bounds() {
        let left_secondary = PhysicalRect::new(-1920, -200, 0, 840);
        assert_eq!(left_secondary.width(), 1920);
        assert_eq!(left_secondary.height(), 1040);

        // 正常居中
        assert_eq!(left_secondary.center_origin(864, 608), (-1392, 16));
        // 越过左边界与底边界时钳制到工作区
        assert_eq!(
            left_secondary.clamp_origin(-2100, 500, 864, 608),
            (-1920, 232)
        );
        // 越过右边界与顶边界时钳制到工作区
        assert_eq!(
            left_secondary.clamp_origin(-200, -400, 864, 608),
            (-864, -200)
        );
        // 窗口比工作区更大时贴齐左上
        assert_eq!(
            left_secondary.clamp_origin(-1000, 0, 2400, 1400),
            (-1920, -200)
        );
        assert_eq!(left_secondary.center_origin(2400, 1400), (-1920, -200));
    }

    #[test]
    fn monitor_key_matches_tao_device_name_and_position_fallback() {
        let named = MonitorSnapshot {
            device_name: Some(r"\\.\DISPLAY2".to_owned()),
            monitor: PhysicalRect::new(2560, 0, 5632, 1920),
            work_area: PhysicalRect::new(2560, 0, 5632, 1840),
            dpi: 192,
            is_primary: false,
        };
        assert_eq!(named.monitor_key(), r"\\.\DISPLAY2");
        assert_eq!(named.scale_factor(), 2.0);

        let unnamed = MonitorSnapshot {
            device_name: None,
            monitor: PhysicalRect::new(-1920, 0, 0, 1080),
            work_area: PhysicalRect::new(-1920, 0, 0, 1040),
            dpi: 120,
            is_primary: false,
        };
        assert_eq!(unnamed.monitor_key(), "-1920,0");
        assert_eq!(unnamed.scale_factor(), 1.25);

        let empty_name = MonitorSnapshot {
            device_name: Some(String::new()),
            ..unnamed
        };
        assert_eq!(empty_name.monitor_key(), "-1920,0");
    }

    #[test]
    fn cross_dpi_step1_keeps_large_window_anchored_inside_smaller_target_monitor() {
        // 200% 屏上的 1728x1216 大窗迁往 100% 屏 (0..1366, 0..728) 的右边缘目标 (500, 100)
        let current = PhysicalRect::new(2800, 200, 2800 + 1728, 200 + 1216);
        let small_work = PhysicalRect::new(0, 0, 1366, 728);
        assert_eq!(
            cross_dpi_step1_origin(500, 100, current, Some(small_work)),
            (0, 0)
        );

        // 100% 屏上的 864x608 小窗迁往 200% 屏 (2560..5632, 0..1840) 内部目标 (3232, 312)
        let small_current = PhysicalRect::new(200, 100, 200 + 864, 100 + 608);
        let large_work = PhysicalRect::new(2560, 0, 5632, 1840);
        assert_eq!(
            cross_dpi_step1_origin(3232, 312, small_current, Some(large_work)),
            (3232, 312)
        );
    }

    #[test]
    fn decode_device_name_trims_nul_padding() {
        let mut raw = [0u16; 32];
        let text: Vec<u16> = r"\\.\DISPLAY1".encode_utf16().collect();
        raw[..text.len()].copy_from_slice(&text);
        assert_eq!(decode_device_name(&raw).as_deref(), Some(r"\\.\DISPLAY1"));
        assert_eq!(decode_device_name(&[0u16; 8]), None);
    }

    #[test]
    fn dpi_rescale_recognizes_only_a_late_rescale_of_the_target() {
        let target = (-1500, 200, 300, 200);
        // 目标外框原样：没有迟到的改写
        assert!(!is_dpi_rescale(
            PhysicalRect::new(-1500, 200, -1200, 400),
            target,
            (96, 144)
        ));
        // 96 → 144：外框被放大 1.5 倍，原点不动
        assert!(is_dpi_rescale(
            PhysicalRect::new(-1500, 200, -1050, 500),
            target,
            (96, 144)
        ));
        // 144 → 96：缩小到三分之二（200 × 133，取整差 1 像素在容差内）
        assert!(is_dpi_rescale(
            PhysicalRect::new(-1500, 200, -1300, 333),
            target,
            (144, 96)
        ));
        // 宽高不在换算结果附近
        assert!(!is_dpi_rescale(
            PhysicalRect::new(-1500, 200, -1000, 500),
            target,
            (96, 144)
        ));
        // 用户拖走了：原点对不上
        assert!(!is_dpi_rescale(
            PhysicalRect::new(-1400, 260, -950, 560),
            target,
            (96, 144)
        ));
        // 用户改了大小：比例对不上
        assert!(!is_dpi_rescale(
            PhysicalRect::new(-1500, 200, -1350, 300),
            target,
            (96, 144)
        ));
        // 两屏 DPI 相同就谈不上缩放改写；DPI 取不到（0）也不算
        assert!(!is_dpi_rescale(
            PhysicalRect::new(-1500, 200, -1050, 500),
            target,
            (120, 120)
        ));
        assert!(!is_dpi_rescale(
            PhysicalRect::new(-1500, 200, -1050, 500),
            target,
            (0, 96)
        ));
    }
}
