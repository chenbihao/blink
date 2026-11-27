//! Windows GDI 帧源（0.28.7）：连续 BitBlt + 光标叠加。
//!
//! **采集**：复用 `platform::screenshot::capture_region_continuous`
//! （thread_local GDI 缓存 + 不带 CAPTUREBLT 的连续读取）——采集线程是
//! 专用 OS 线程，thread_local 资源自然绑定该线程。
//!
//! **光标**（BitBlt 不含光标，标准做法手动合成）：
//! `GetCursorInfo` → `GetIconInfo`（句柄缓存渲染结果，系统光标句柄进程内
//! 稳定）→ 用 DrawIconEx 在 top-down DIB 上提取像素 → 按热点位置合成。
//! 彩色 alpha 光标使用预乘 alpha，传统光标在帧背景上执行 AND/XOR。
//!
//! 混合 DPI/负坐标：区域与光标 `ptScreenPos` 同为虚拟屏幕物理像素坐标，
//! 帧内位置 = 光标位置 − 热点 − 区域原点，无需 DPI 换算。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, GetObjectW, HBITMAP, HGDIOBJ,
    ReleaseDC, SelectObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, GetCursorInfo, GetIconInfo,
    GetSystemMetrics, HCURSOR, HICON, ICONINFO, SM_CXCURSOR, SM_CYCURSOR,
};

use super::capture::FrameSource;

enum CursorPixels {
    PremultipliedBgra(Vec<u8>),
    AndXor { and: Vec<u8>, xor: Vec<u8> },
}

struct RenderedCursor {
    pixels: CursorPixels,
    w: u32,
    h: u32,
    hot_x: i32,
    hot_y: i32,
}

/// 共享采集区域位置（录制中拖动选区热更新；尺寸固定只动 x/y）。
/// bin 侧 `ActiveRecording` 与 `GdiFrameSource` 持同一 Arc：移动命令改这里，
/// 采集线程每帧读取。
pub type SharedRegionPos = std::sync::Arc<std::sync::Mutex<(i32, i32)>>;

/// 录制中热更新的鼠标显示开关（show_cursor / click_effect）。
/// bin 侧 `ActiveRecording` 与 `GdiFrameSource`（含 fps>30 预读的内层源）持同一
/// Arc：`gif_cursor_control` 改这里，采集线程每帧读取（SharedRegionPos 同模式）。
#[derive(Clone, Default)]
pub struct SharedCursorFlags {
    show_cursor: Arc<AtomicBool>,
    click_effect: Arc<AtomicBool>,
}

impl SharedCursorFlags {
    pub fn new(show_cursor: bool, click_effect: bool) -> Self {
        Self {
            show_cursor: Arc::new(AtomicBool::new(show_cursor)),
            click_effect: Arc::new(AtomicBool::new(click_effect)),
        }
    }
    pub fn get(&self) -> (bool, bool) {
        (
            self.show_cursor.load(Ordering::SeqCst),
            self.click_effect.load(Ordering::SeqCst),
        )
    }
    pub fn set(&self, show_cursor: bool, click_effect: bool) {
        self.show_cursor.store(show_cursor, Ordering::SeqCst);
        self.click_effect.store(click_effect, Ordering::SeqCst);
    }
}

/// GDI + 光标帧源。
pub struct GdiFrameSource {
    /// 共享区域位置（None = 固定区域，兼容测试/基准）。
    pos: Option<SharedRegionPos>,
    annotation: Option<super::annotation::SharedAnnotation>,
    fixed_x: i32,
    fixed_y: i32,
    w: u32,
    h: u32,
    show_cursor: bool,
    /// 点击光效（增强模式）：左/右键按下沿在画面上渲染淡出光效。
    click_effect: bool,
    /// 录制中热更新开关（Some 时为运行期唯一真源，show_cursor/click_effect 仅初始值）。
    cursor_flags: Option<SharedCursorFlags>,
    /// HCURSOR → 渲染缓存（自定义光标句柄变化自动 miss 重渲染）。
    /// 只缓存成功渲染；失败不缓存、逐帧重试（失败可能瞬时可自愈）。
    cursor_cache: HashMap<isize, RenderedCursor>,
    /// 渲染失败已打日志的句柄（每句柄一次，防逐帧刷屏）。
    cursor_fail_logged: HashSet<isize>,
    /// 鼠标键上帧按下状态（按下沿检测）。
    mouse_down: [bool; 2],
    /// 活跃点击光效（起始时刻 + 帧内坐标）。
    clicks: Vec<(std::time::Instant, i32, i32)>,
    ahead: Option<super::capture_ahead::ReadAhead>,
    fps: u32,
    clock: Option<(std::time::Instant, u64)>,
    frame_stamp: Option<u64>,
}

impl GdiFrameSource {
    pub fn new(x: i32, y: i32, w: u32, h: u32, show_cursor: bool) -> Self {
        Self::with_shared_pos(x, y, w, h, show_cursor, None)
    }

    pub fn with_annotation(mut self, annotation: super::annotation::SharedAnnotation) -> Self {
        self.annotation = Some(annotation);
        self
    }

    pub fn with_fps(mut self, fps: u32) -> Self {
        self.fps = fps;
        self
    }

    /// 点击光效（增强模式）：录制画面上左/右键按下沿渲染淡出光效。
    pub fn with_click_effect(mut self, enabled: bool) -> Self {
        self.click_effect = enabled;
        self
    }

    /// 录制中热更新版本：flags 为运行期唯一真源（同步初始值，capture 每帧读取）。
    pub fn with_cursor_flags(mut self, flags: SharedCursorFlags) -> Self {
        flags.set(self.show_cursor, self.click_effect);
        self.cursor_flags = Some(flags);
        self
    }

    /// 运行期鼠标显示开关：flags 存在时以 flags 为准，否则用构造时的固定值。
    fn cursor_options(&self) -> (bool, bool) {
        match &self.cursor_flags {
            Some(f) => f.get(),
            None => (self.show_cursor, self.click_effect),
        }
    }
    pub fn resume_at(&mut self, anchor: std::time::Instant, offset: u64) {
        self.ahead.take();
        self.clock = Some((anchor, offset));
        self.frame_stamp = None;
    }

    /// 热更新位置版本：`pos` 与移动命令共享（初始值 x/y 在此写入）。
    pub fn with_shared_pos(
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        show_cursor: bool,
        pos: Option<SharedRegionPos>,
    ) -> Self {
        if let Some(p) = &pos {
            if let Ok(mut g) = p.lock() {
                *g = (x, y);
            }
        }
        Self {
            pos,
            annotation: None,
            fixed_x: x,
            fixed_y: y,
            w,
            h,
            show_cursor,
            click_effect: false,
            cursor_flags: None,
            cursor_cache: HashMap::new(),
            cursor_fail_logged: HashSet::new(),
            mouse_down: [false; 2],
            clicks: Vec::new(),
            ahead: None,
            fps: 0,
            clock: None,
            frame_stamp: None,
        }
    }

    /// 增强模式：每帧检测左/右键按下沿并渲染扩散波纹。`enabled` 关闭时仍维护
    /// 按下沿状态（中途重开后旧沿不误触发），只是不渲染且清空活跃波纹。
    fn blend_click_effects(
        &mut self,
        frame: &mut [u8],
        frame_w: u32,
        frame_h: u32,
        region_x: i32,
        region_y: i32,
        enabled: bool,
    ) {
        // GetAsyncKeyState 任意线程可调；高位 = 当前物理按下。全仓无其他鼠标
        // VK 轮询（键盘修饰键才用），按下沿检测不会被污染。
        let down = [
            unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } < 0,
            unsafe { GetAsyncKeyState(VK_RBUTTON.0 as i32) } < 0,
        ];
        let cursor = peek_cursor().map(|(_, pos)| (pos.x - region_x, pos.y - region_y));
        update_click_events(down, &mut self.mouse_down, cursor, &mut self.clicks);
        if !enabled {
            self.clicks.clear();
            return;
        }
        if self.clicks.is_empty() {
            return;
        }
        let now = std::time::Instant::now();
        self.clicks.retain(|(t, _, _)| {
            (now.duration_since(*t).as_millis() as u128) < u128::from(CLICK_EFFECT_MS)
        });
        for (t, cx, cy) in &self.clicks {
            let age = now.duration_since(*t).as_millis() as f32 / CLICK_EFFECT_MS as f32;
            blend_click_wave(frame, frame_w, frame_h, *cx, *cy, age);
        }
    }
}

impl FrameSource for GdiFrameSource {
    fn capture(&mut self) -> Result<Vec<u8>, String> {
        if self.fps > 30 {
            if self.ahead.is_none() {
                let (x, y, w, h, cursor, click_effect, pos, flags) = (
                    self.fixed_x,
                    self.fixed_y,
                    self.w,
                    self.h,
                    self.show_cursor,
                    self.click_effect,
                    self.pos.clone(),
                    self.cursor_flags.clone(),
                );
                let annotation = self.annotation.clone();
                let factory = std::sync::Arc::new(move || {
                    let mut source =
                        GdiFrameSource::new(x, y, w, h, cursor).with_click_effect(click_effect);
                    source.pos = pos.clone();
                    source.annotation = annotation.clone();
                    source.cursor_flags = flags.clone();
                    Box::new(source) as Box<dyn FrameSource>
                });
                let (anchor, offset) = self.clock.unwrap_or((std::time::Instant::now(), 0));
                self.ahead = Some(super::capture_ahead::ReadAhead::new(
                    factory, self.fps, anchor, offset,
                )?);
            }
            let frame = self.ahead.as_mut().unwrap().capture()?;
            self.frame_stamp = Some(frame.at_ms);
            return Ok(frame.pixels);
        }
        // 有共享位置时每帧读取（拖动中热更新）；否则用构造时的固定值。
        let (x, y) = match &self.pos {
            Some(p) => p.lock().map(|g| *g).unwrap_or((0, 0)),
            None => (self.fixed_x, self.fixed_y),
        };
        let mut frame =
            crate::platform::screenshot::capture_region_continuous(x, y, self.w, self.h)?;
        let annotation = self.annotation.as_ref().and_then(|state| {
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .frame
                .clone()
        });
        if let Some(annotation) = annotation {
            annotation.blend_bgra(&mut frame, self.w, self.h);
        }
        let (show_cursor, click_effect) = self.cursor_options();
        if show_cursor
            && blend_current_cursor(
                &mut frame,
                self.w,
                self.h,
                x,
                y,
                &mut self.cursor_cache,
                &mut self.cursor_fail_logged,
            )
        {
            // 已原地叠加
        }
        // 无条件调用：即使光效关闭也维护按下沿状态，避免中途重开后旧沿误触发
        self.blend_click_effects(&mut frame, self.w, self.h, x, y, click_effect);
        Ok(frame)
    }

    fn timestamp_ms(&self, fallback: u64) -> u64 {
        self.frame_stamp.unwrap_or(fallback).min(fallback)
    }
    fn resume(&mut self, offset: u64) -> Result<std::time::Instant, String> {
        let now = std::time::Instant::now();
        self.resume_at(now, offset);
        Ok(now)
    }
    fn pause(&mut self, _: u64) {
        self.ahead.take();
    }

    fn frame_bytes(&self) -> usize {
        (self.w as usize) * (self.h as usize) * 4
    }
}

/// 取当前光标并叠加进帧；光标隐藏/病态时不动帧。返回是否叠加。
fn blend_current_cursor(
    frame: &mut [u8],
    frame_w: u32,
    frame_h: u32,
    region_x: i32,
    region_y: i32,
    cache: &mut HashMap<isize, RenderedCursor>,
    fail_logged: &mut HashSet<isize>,
) -> bool {
    let Some((handle, pos)) = peek_cursor() else {
        return false;
    };
    if !cache.contains_key(&handle) {
        match render_cursor(handle) {
            Some(c) => {
                // 句柄缓存上限：系统光标集有限，但频繁换自定义光标的应用可能让
                // 句柄无界增长。超限按插入序淘汰最旧的一半（HashMap 无序，保留
                // 多数热句柄避免整表重建后全部重渲染——重渲染帧一旦再失败就是
                // 用户看到的「光标一闪」）。
                if cache.len() >= 128 {
                    let evict: Vec<isize> = cache.keys().take(64).copied().collect();
                    for k in evict {
                        cache.remove(&k);
                    }
                }
                cache.insert(handle, c);
            }
            None => {
                // 渲染失败不缓存（光标句柄可能正被切换），
                // 下一帧重试；每句柄只打一次 debug 防逐帧刷屏。
                if fail_logged.insert(handle) {
                    tracing::debug!(handle, "光标渲染失败（每帧重试中，本句柄不再重复记录）");
                }
                return false;
            }
        }
    }
    let Some(c) = cache.get(&handle) else {
        return false;
    };
    let origin_x = pos.x - c.hot_x - region_x;
    let origin_y = pos.y - c.hot_y - region_y;
    blend(&mut frame[..], frame_w, frame_h, c, origin_x, origin_y);
    true
}

/// `GetCursorInfo`：显示中返回 (HCURSOR, 虚拟屏幕坐标)。
fn peek_cursor() -> Option<(isize, POINT)> {
    let mut ci = CURSORINFO {
        cbSize: std::mem::size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: ci 已按 cbSize 初始化，指针来自栈对象
    if !unsafe { GetCursorInfo(&mut ci) }.is_ok() {
        tracing::warn!("光标合成：GetCursorInfo 失败，本帧无光标");
        return None;
    }
    if (ci.flags.0 & CURSOR_SHOWING.0) == 0 {
        // 系统置光标隐藏（触摸/笔交互、特定应用 SetCursor(None)、全屏视频等）——
        // 「个别帧鼠标不见」的直接嫌疑路径，此前静默，落日志取证
        tracing::warn!("光标合成：系统置光标隐藏（CURSOR_SHOWING 未置），本帧无光标");
        return None;
    }
    Some((ci.hCursor.0 as isize, ci.ptScreenPos))
}

/// 用 DrawIconEx 读取实际光标图样，绕开部分系统上无法读取光标位图的 GetDIBits。
fn render_cursor(handle: isize) -> Option<RenderedCursor> {
    let hcursor = HCURSOR(handle as *mut _);
    let mut info = ICONINFO::default();
    // SAFETY: handle 来自 GetCursorInfo；info 已初始化
    if !unsafe { GetIconInfo(hcursor.into(), &mut info) }.is_ok() {
        tracing::debug!(handle, "光标渲染失败：GetIconInfo");
        return None;
    }
    let (w, h) = cursor_icon_size(&info);
    let pixels = render_cursor_pixels(hcursor, w, h, info.hbmColor.is_invalid());
    // SAFETY: DeleteObject 释放 GetIconInfo 分配的位图
    unsafe {
        let _ = DeleteObject(info.hbmMask.into());
        if !info.hbmColor.is_invalid() {
            let _ = DeleteObject(info.hbmColor.into());
        }
    }
    let Some(pixels) = pixels else {
        tracing::debug!(handle, w, h, "光标渲染失败：DrawIconEx/DIB");
        return None;
    };
    Some(RenderedCursor {
        pixels,
        w: w as u32,
        h: h as u32,
        hot_x: info.xHotspot as i32,
        hot_y: info.yHotspot as i32,
    })
}

fn render_cursor_pixels(
    hcursor: HCURSOR,
    w: i32,
    h: i32,
    monochrome: bool,
) -> Option<CursorPixels> {
    let black = draw_cursor_to_bgra(hcursor, w, h, 0)?;
    if !monochrome && black.chunks_exact(4).any(|pixel| pixel[3] != 0) {
        return Some(CursorPixels::PremultipliedBgra(black));
    }

    // 传统光标的绘制结果是 (背景 & AND) ^ XOR。
    // 黑底得到 XOR，白底得到 AND ^ XOR。两次结果异或即可恢复 AND。
    let mut and = draw_cursor_to_bgra(hcursor, w, h, 255)?;
    for (white, black) in and.iter_mut().zip(&black) {
        *white ^= *black;
    }
    Some(CursorPixels::AndXor { and, xor: black })
}

/// 光标图标尺寸：彩色位图优先；单色 mask 双倍高取一半。用 `GetObjectW` 探测
/// （不经 GetDIBits，见 `render_cursor` 注释）；全失败兜底系统光标标称尺寸。
fn cursor_icon_size(info: &ICONINFO) -> (i32, i32) {
    let mut bm = BITMAP::default();
    let mut query = |hbitmap: HBITMAP| -> Option<(i32, i32)> {
        // SAFETY: bm 为栈对象，尺寸按 BITMAP 结构
        let ret = unsafe {
            GetObjectW(
                hbitmap.into(),
                std::mem::size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut _ as *mut _),
            )
        };
        (ret > 0 && bm.bmWidth > 0 && bm.bmHeight > 0).then(|| (bm.bmWidth, bm.bmHeight))
    };
    if !info.hbmColor.is_invalid() {
        if let Some(size) = query(info.hbmColor) {
            return size;
        }
    }
    if let Some((w, h)) = query(info.hbmMask) {
        if h >= 2 {
            return (w, h / 2);
        }
    }
    (
        unsafe { GetSystemMetrics(SM_CXCURSOR) }.max(1),
        unsafe { GetSystemMetrics(SM_CYCURSOR) }.max(1),
    )
}

/// 把光标绘制到指定底色的 32bpp top-down DIB 并拷出 BGRA。
fn draw_cursor_to_bgra(hcursor: HCURSOR, w: i32, h: i32, background: u8) -> Option<Vec<u8>> {
    if w <= 0 || h <= 0 || w > 256 || h > 256 {
        return None;
    }
    // SAFETY: 本函数内 DC / DIB 生命周期成对（GetDC/ReleaseDC、Create/Select/Delete）
    unsafe {
        let hdc_screen = GetDC(None);
        if hdc_screen.is_invalid() {
            return None;
        }
        let result = (|| {
            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h; // top-down
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB.0;
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let section = match CreateDIBSection(
                Some(hdc_screen),
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            ) {
                Ok(s) => s,
                other => {
                    tracing::debug!(?other, "光标渲染失败：CreateDIBSection");
                    return None;
                }
            };
            let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
            let out = (|| {
                if hdc_mem.is_invalid() || bits.is_null() {
                    return None;
                }
                let old = SelectObject(hdc_mem, HGDIOBJ(section.0));
                if old.is_invalid() {
                    return None;
                }
                let bytes = (w as usize) * (h as usize) * 4;
                std::ptr::write_bytes(bits.cast::<u8>(), background, bytes);
                let drawn = DrawIconEx(hdc_mem, 0, 0, HICON(hcursor.0), w, h, 0, None, DI_NORMAL);
                let flushed = GdiFlush().as_bool();
                let _ = SelectObject(hdc_mem, old);
                if drawn.is_err() || !flushed {
                    tracing::debug!(w, h, ?drawn, flushed, "光标渲染失败：DrawIconEx/GdiFlush");
                    return None;
                }
                Some(std::slice::from_raw_parts(bits.cast::<u8>(), bytes).to_vec())
            })();
            if !hdc_mem.is_invalid() {
                let _ = DeleteDC(hdc_mem);
            }
            // SAFETY: DIB section 已从选中态换出，删除安全
            let _ = DeleteObject(section.into());
            out
        })();
        ReleaseDC(None, hdc_screen);
        result
    }
}

/// 将光标合成到帧背景，保留帧 alpha。越界像素自动裁剪。
fn blend(
    frame: &mut [u8],
    frame_w: u32,
    frame_h: u32,
    c: &RenderedCursor,
    origin_x: i32,
    origin_y: i32,
) {
    for cy in 0..c.h as i32 {
        for cx in 0..c.w as i32 {
            let fx = origin_x + cx;
            let fy = origin_y + cy;
            if fx < 0 || fy < 0 || fx >= frame_w as i32 || fy >= frame_h as i32 {
                continue;
            }
            let si = ((cy * c.w as i32 + cx) * 4) as usize;
            let di = ((fy * frame_w as i32 + fx) * 4) as usize;
            match &c.pixels {
                CursorPixels::PremultipliedBgra(bgra) => {
                    let alpha = bgra[si + 3];
                    if alpha == 0 {
                        continue;
                    }
                    let inv = u16::from(255 - alpha);
                    for k in 0..3 {
                        let background = (u16::from(frame[di + k]) * inv + 127) / 255;
                        frame[di + k] = bgra[si + k].saturating_add(background as u8);
                    }
                }
                CursorPixels::AndXor { and, xor } => {
                    for k in 0..3 {
                        frame[di + k] = (frame[di + k] & and[si + k]) ^ xor[si + k];
                    }
                }
            }
        }
    }
}

// ── 点击波纹（增强模式，平台无关纯逻辑） ────────────────────────────────────

/// 波纹总时长（ms）：从中心扩散到最大半径并淡出。
const CLICK_EFFECT_MS: u64 = 500;
/// 波纹起始 / 最大半径与环带宽（帧内物理像素）。
const CLICK_WAVE_R0: f32 = 6.0;
const CLICK_WAVE_R1: f32 = 46.0;
const CLICK_WAVE_WIDTH: f32 = 4.0;
/// 环起始不透明度（随 progress 线性淡出）。
const CLICK_WAVE_ALPHA: f32 = 0.8;
/// 中心小点：标记点击原点，快速淡出。
const CLICK_CORE_RADIUS: f32 = 5.0;
const CLICK_CORE_ALPHA: f32 = 0.45;
/// 琥珀色（BGR 序）。
const CLICK_WAVE_BGR: [u8; 3] = [40, 170, 255];
const CLICK_CORE_BGR: [u8; 3] = [120, 200, 255];

/// progress(0..1) → (环半径, 环 alpha, 中心点 alpha)。
/// 半径 ease-out 扩散（前快后慢，波纹感），环线性淡出，中心点平方淡出。
fn click_wave_params(progress: f32) -> (f32, u8, u8) {
    let p = progress.clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - p) * (1.0 - p);
    let radius = CLICK_WAVE_R0 + (CLICK_WAVE_R1 - CLICK_WAVE_R0) * eased;
    let fade = 1.0 - p;
    let ring_a = (CLICK_WAVE_ALPHA * fade * 255.0) as u8;
    let core_a = (CLICK_CORE_ALPHA * fade * fade * 255.0) as u8;
    (radius, ring_a, core_a)
}

/// 左/右键按下沿检测：本帧 down 且上帧 up → 记录一次点击（光标未知则放弃，
/// 等待下一次边沿）。持有不放、松开、同帧双键各只产生应有的条目。
fn update_click_events(
    down: [bool; 2],
    prev: &mut [bool; 2],
    cursor: Option<(i32, i32)>,
    clicks: &mut Vec<(std::time::Instant, i32, i32)>,
) {
    for i in 0..2 {
        if down[i] && !prev[i] {
            if let Some((x, y)) = cursor {
                clicks.push((std::time::Instant::now(), x, y));
            }
        }
    }
    *prev = down;
}

/// 单次点击波纹：从中心扩散的软边圆环 + 快速淡出的中心小点，越界自动裁剪。
/// progress 0→1 扩散淡出，1 时完全不写帧。
fn blend_click_wave(frame: &mut [u8], frame_w: u32, frame_h: u32, cx: i32, cy: i32, progress: f32) {
    let (radius, ring_a, core_a) = click_wave_params(progress);
    if ring_a == 0 && core_a == 0 {
        return;
    }
    let r_outer = radius + CLICK_WAVE_WIDTH * 0.5;
    let r_core = CLICK_CORE_RADIUS;
    let half_w = CLICK_WAVE_WIDTH * 0.5;
    let x0 = (cx - r_outer as i32).max(0);
    let y0 = (cy - r_outer as i32).max(0);
    let x1 = (cx + r_outer as i32).min(frame_w as i32);
    let y1 = (cy + r_outer as i32).min(frame_h as i32);
    for fy in y0..y1 {
        for fx in x0..x1 {
            let dx = (fx - cx) as f32;
            let dy = (fy - cy) as f32;
            let dist = dx.hypot(dy);
            let di = ((fy * frame_w as i32 + fx) * 4) as usize;
            if dist <= r_core {
                blend_pixel(frame, di, CLICK_CORE_BGR, core_a.max(ring_a));
            } else {
                // 软边环带：以半径线为中心，按到半径线的距离线性衰减到边缘
                let edge = 1.0 - (dist - radius).abs() / half_w;
                if edge > 0.0 {
                    blend_pixel(frame, di, CLICK_WAVE_BGR, (ring_a as f32 * edge) as u8);
                }
            }
        }
    }
}

/// source-over 单像素混合（帧 alpha 恒 255）。
fn blend_pixel(frame: &mut [u8], di: usize, bgr: [u8; 3], a: u8) {
    if a == 0 {
        return;
    }
    let inv = 255 - a;
    for c in 0..3 {
        frame[di + c] = ((bgr[c] as u16 * a as u16 + frame[di + c] as u16 * inv as u16) / 255) as u8;
    }
}

// ── 纯逻辑测试（DIB/mask 组合逻辑平台无关部分） ─────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "读取真实桌面，仅显式运行；素材在独立临时目录并自动清理"]
    fn native_recording_matrix() {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .try_init();
        use super::super::{capture::*, overload::*, spool::*};
        let displays = crate::platform::screenshot::list_displays();
        let display = displays.first().expect("需要可用桌面");
        let root = tempfile::tempdir().unwrap();
        // Require at least 90% of the target for 1080p30/60 and 720p60.
        // Larger regions remain measured best-effort, with actual FPS exposed.
        for (wanted_w, wanted_h, fps, min_fps) in [
            (1920, 1080, 30, 27.0),
            (1920, 1080, 60, 54.0),
            (1280, 720, 60, 54.0),
            (2560, 1440, 30, 0.0),
        ] {
            let w = wanted_w.min(display.w);
            let h = wanted_h.min(display.h);
            let meta = SessionMeta {
                spool_version: SPOOL_VERSION,
                id: format!("native-{w}-{h}-{fps}"),
                region: CaptureRegion {
                    x: display.x,
                    y: display.y,
                    w,
                    h,
                },
                fps,
                show_cursor: true,
                cursor_click_effect: false,
                created_at: 0,
                state: "recording".into(),
                ts_ms: vec![],
                last_dur_ms: 1000 / fps,
                spool_bytes: 0,
                stop_reason: None,
            };
            let writer = SpoolWriter::create(root.path(), meta).unwrap();
            let budget = RecordingBudget {
                max_duration_ms: 5000,
                max_frames: u32::MAX,
                max_spool_bytes: 512 << 20,
                queue_frame_cap: 8,
            };
            let mut source = GdiFrameSource::new(display.x, display.y, w, h, true).with_fps(fps);
            if fps <= 30 {
                source.capture().expect("原生桌面捕获前置核验");
            }
            let (ctl, rx) = spawn_pipeline(source, writer, fps, budget);
            let started = std::time::Instant::now();
            ctl.command(CaptureCommand::Start);
            let outcome = rx.recv_timeout(std::time::Duration::from_secs(15)).unwrap();
            let actual = ctl.captured_frames() as f64 / started.elapsed().as_secs_f64();
            tracing::info!(w,h,target=fps,actual,captured=ctl.captured_frames(),retained=outcome.frames,
                bytes=outcome.spool_bytes,capture_ms=outcome.capture_cost_ms,queue_peak=outcome.peak_queued,
                reason=?outcome.stop_reason,peak_process_bytes=?crate::platform::process::peak_working_set_bytes(std::process::id()),"native recording matrix");
            assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
            assert!(actual >= min_fps, "采集吞吐未达支持矩阵：{actual}");
        }
    }

    #[test]
    fn blend_preserves_premultiplied_cursor_color() {
        // 4x4 帧：底色灰
        let mut frame = vec![100u8; 4 * 4 * 4];
        for px in frame.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let c = RenderedCursor {
            pixels: CursorPixels::PremultipliedBgra(vec![255, 255, 255, 255, 64, 0, 128, 128]),
            w: 2,
            h: 1,
            hot_x: 0,
            hot_y: 0,
        };
        blend(&mut frame, 4, 4, &c, 1, 1);
        let white = &frame[((1 * 4 + 1) * 4)..][..4];
        assert_eq!(
            (&white[0], &white[1], &white[2], &white[3]),
            (&255, &255, &255, &255)
        );
        let partial = &frame[((1 * 4 + 2) * 4)..][..4];
        assert_eq!(partial, [114, 50, 178, 255]);
    }

    #[test]
    fn blend_applies_legacy_cursor_mask_to_frame_pixels() {
        // 黑、白、透明、反转。传统光标的 BGRA alpha 全为零。
        let c = RenderedCursor {
            pixels: CursorPixels::AndXor {
                and: vec![0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 0, 255, 255, 255, 0],
                xor: vec![0, 0, 0, 0, 255, 255, 255, 0, 0, 0, 0, 0, 255, 255, 255, 0],
            },
            w: 4,
            h: 1,
            hot_x: 0,
            hot_y: 0,
        };
        let mut frame = [17, 89, 204, 255].repeat(4);
        blend(&mut frame, 4, 1, &c, 0, 0);
        assert_eq!(
            frame,
            [
                0, 0, 0, 255, 255, 255, 255, 255, 17, 89, 204, 255, 238, 166, 51, 255
            ]
        );
    }

    #[test]
    fn blend_clips_out_of_bounds_cursor() {
        let mut frame = vec![7u8; 4 * 4 * 4];
        let c = RenderedCursor {
            pixels: CursorPixels::PremultipliedBgra([9, 9, 9, 255].repeat(16)),
            w: 4,
            h: 4,
            hot_x: 0,
            hot_y: 0,
        };
        // 光标整体在帧外
        blend(&mut frame, 4, 4, &c, 10, 10);
        assert!(frame.iter().all(|b| *b == 7), "越界光标不写入");
        // 半出界：只写帧内部分
        blend(&mut frame, 4, 4, &c, 2, 2);
        assert_eq!(frame[(2 * 4 + 2) * 4], 9);
        assert_eq!(frame[0], 7, "(0,0) 未被写");
    }

    #[test]
    fn click_wave_params_spread_and_fade() {
        let (r0, ring0, core0) = click_wave_params(0.0);
        assert!((r0 - CLICK_WAVE_R0).abs() < 1e-4, "起始半径 = R0");
        assert!(ring0 > 0 && core0 > 0);
        let (r_half, ring_half, _) = click_wave_params(0.5);
        assert!(r_half > CLICK_WAVE_R0 + (CLICK_WAVE_R1 - CLICK_WAVE_R0) * 0.5,
            "ease-out：半程时半径已过中点");
        assert!(ring0 > ring_half && ring_half > 0, "环线性淡出");
        let (r1, ring1, core1) = click_wave_params(1.0);
        assert!((r1 - CLICK_WAVE_R1).abs() < 1e-4, "结束半径 = R1");
        assert_eq!((ring1, core1), (0, 0), "淡出完成不写帧");
        let (_, ring_over, _) = click_wave_params(1.5);
        assert_eq!(ring_over, 0, "越界 progress 钳制");
    }

    #[test]
    fn click_wave_blends_ring_core_and_clips() {
        let mut frame = vec![0u8; 120 * 120 * 4];
        // 半程：环半径在 R0..R1 之间且已过中点（ease-out）
        let progress = 0.5;
        let (radius, ring_a, _) = click_wave_params(progress);
        assert!(ring_a > 0);
        blend_click_wave(&mut frame, 120, 120, 60, 60, progress);
        let center = &frame[((60 * 120 + 60) * 4)..][..4];
        assert!(center[0] > 0, "中心点着色");
        let ring_px = (60.0 + radius) as i32;
        let ring = &frame[((60 * 120 + ring_px as usize) * 4)..][..4];
        assert!(ring[0] > 0, "环带有着色");
        assert!(center[0] != ring[0], "中心点与环是两种色");
        // 完全在帧外：不写帧
        let mut fresh = vec![0u8; 120 * 120 * 4];
        blend_click_wave(&mut fresh, 120, 120, -100, -100, 0.0);
        assert!(fresh.iter().all(|b| *b == 0), "越界波纹不写入");
        // 淡出完成：与未混合帧一致
        blend_click_wave(&mut fresh, 120, 120, 60, 60, 1.0);
        assert!(fresh.iter().all(|b| *b == 0), "progress=1 不写帧");
    }

    #[test]
    fn click_edge_detection_records_press_edges_only() {
        let mut prev = [false, false];
        let mut clicks = Vec::new();
        update_click_events([true, false], &mut prev, Some((5, 6)), &mut clicks);
        assert_eq!(clicks.len(), 1, "按下沿记录一次");
        update_click_events([true, false], &mut prev, Some((7, 8)), &mut clicks);
        assert_eq!(clicks.len(), 1, "持续按住不重复");
        update_click_events([false, false], &mut prev, Some((7, 8)), &mut clicks);
        assert_eq!(clicks.len(), 1, "松开不记录");
        update_click_events([true, true], &mut prev, Some((9, 9)), &mut clicks);
        assert_eq!(clicks.len(), 3, "同帧双键各记一次");
        update_click_events([false, false], &mut prev, None, &mut clicks);
        update_click_events([true, false], &mut prev, None, &mut clicks);
        assert_eq!(clicks.len(), 3, "光标位置未知时不记录");
    }

    /// 光标闪烁三层诊断（读取真实桌面 + 移动真实光标，仅显式运行）：
    /// `cargo test -p blink-infra diagnose_cursor_flicker -- --ignored --nocapture`
    /// 光标画圈匀速移动录 15fps × 3s，逐层统计「本帧相对上一帧的变化像素数」：
    /// spool 层与 GIF 解码层各打一条序列——光标匀速移动时每帧都应有数百像素级的
    /// 稳定变化；序列里出现连续 0 段即该层丢光标（闪烁实锤定位）。
    #[test]
    #[ignore = "读取真实桌面并移动真实光标，仅显式运行"]
    fn diagnose_cursor_flicker() {
        use std::sync::atomic::AtomicBool;
        use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;
        use super::super::encode::{EncodeFrame, EncodePlan, ExportOptions, export_gif};
        use super::super::{capture::*, overload::*, spool::*};
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .try_init();
        let displays = crate::platform::screenshot::list_displays();
        let display = displays.first().expect("需要可用桌面");
        let (w, h) = (640u32, 360u32);
        let cx = display.x + display.w as i32 / 2;
        let cy = display.y + display.h as i32 / 2;
        let (x, y) = (cx - w as i32 / 2, cy - h as i32 / 2);
        unsafe { SetCursorPos(cx, cy) }.expect("SetCursorPos");
        std::thread::sleep(std::time::Duration::from_millis(200));
        let hx = (w as i32 / 2).saturating_sub(8) as usize;
        let hy = (h as i32 / 2).saturating_sub(8) as usize;
        let mut hot_hashes: std::collections::HashMap<u64, Vec<usize>> =
            std::collections::HashMap::new();

        let root = tempfile::tempdir().unwrap();
        let meta = SessionMeta {
            spool_version: SPOOL_VERSION,
            id: "diag-cursor-flicker".into(),
            region: CaptureRegion { x, y, w, h },
            fps: 60,
            show_cursor: true,
            cursor_click_effect: false,
            created_at: 0,
            state: "recording".into(),
            ts_ms: vec![],
            last_dur_ms: 1000 / 15,
            spool_bytes: 0,
            stop_reason: None,
        };
        let writer = SpoolWriter::create(root.path(), meta).unwrap();
        let budget = RecordingBudget {
            max_duration_ms: 3000,
            max_frames: u32::MAX,
            max_spool_bytes: 256 << 20,
            queue_frame_cap: 8,
        };
        let mut source = GdiFrameSource::new(x, y, w, h, true).with_fps(60);
        let (ctl, rx) = spawn_pipeline(source, writer, 60, budget);
        // 60fps + 光标静止：热点区域逐帧哈希必须恒等；奇偶交替变化 = 双 lane 渲染不一致
        // 匀速画圈（半径 60，周期 1s）
        let mover = std::thread::spawn(move || {
            let start = std::time::Instant::now();
            loop {
                let t = start.elapsed().as_secs_f64();
                if t >= 3.0 {
                    break;
                }
                let angle = t * std::f64::consts::TAU;
                let px = cx + (60.0 * angle.sin()) as i32;
                let py = cy + (60.0 * angle.cos()) as i32;
                unsafe { let _ = SetCursorPos(px, py); }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        });
        ctl.command(CaptureCommand::Start);
        let outcome = rx.recv_timeout(std::time::Duration::from_secs(15)).unwrap();
        mover.join().unwrap();
        println!(
            "captured={} retained={} duplicates={} stop={:?}",
            ctl.captured_frames(),
            outcome.frames,
            outcome.duplicates_merged,
            outcome.stop_reason
        );
        let reader = SpoolReader::open(root.path(), "diag-cursor-flicker").expect("打开 spool");
        let n = reader.frame_count();
        println!("spool 帧数 = {n}");

        // ── spool 层：逐帧变化像素数（相对上一帧，RGB 差 > 24，步长 2 采样）
        let mut spool_diffs = Vec::new();
        let mut prev: Option<Vec<u8>> = None;
        for i in 0..n {
            let frame = reader.read_frame(i).expect("读帧");
            let diff = match &prev {
                None => 0,
                Some(p) => {
                    let mut count = 0usize;
                    for py in (0..h as usize).step_by(2) {
                        for px in (0..w as usize).step_by(2) {
                            let off = (py * w as usize + px) * 4;
                            if (frame[off].abs_diff(p[off]) as u32)
                                + (frame[off + 1].abs_diff(p[off + 1]) as u32)
                                + (frame[off + 2].abs_diff(p[off + 2]) as u32)
                                > 24
                            {
                                count += 1;
                            }
                        }
                    }
                    count
                }
            };
            spool_diffs.push(diff);
            // 60fps 静止判定：热点区（光标 ±8px）逐帧哈希，按采集序号奇偶分组
            let mut hot = Vec::new();
            for row in 0..16usize {
                let off = ((hy + row) * w as usize + hx) * 4;
                hot.extend_from_slice(&frame[off..off + 64]);
            }
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            std::hash::Hash::hash_slice(&hot, &mut hasher);
            let hot_hash = std::hash::Hasher::finish(&hasher);
            hot_hashes.entry(hot_hash).or_insert(Vec::new()).push(i as usize);
            prev = Some(frame);
        }
        println!("spool 每帧变化像素数 = {spool_diffs:?}");

        // ── GIF 层：全帧导出后解码逐帧同统计
        let ts = reader.timestamps();
        let frames = crate::media::FrameList::generated(n as usize, move |i| {
            let delay = if i == 0 || i >= ts.len() {
                1000 / 15
            } else {
                (ts[i].saturating_sub(ts[i - 1])).max(1) as u32 / 10
            };
            EncodeFrame { src_idx: i as u32, delay_cs: delay.max(2) }
        });
        let plan = EncodePlan {
            src_w: w,
            src_h: h,
            loop_count: None,
            frames,
        };
        let out = root.path().join("out.gif");
        let cancel = AtomicBool::new(false);
        let stats = export_gif(
            &reader,
            &plan,
            &ExportOptions::default(),
            &out,
            &cancel,
            &|_, _, _| {},
        )
        .expect("导出");
        println!("gif written={} frames", stats.written_frames);
        let file = std::io::BufReader::new(std::fs::File::open(&out).unwrap());
        let mut opts = gif::DecodeOptions::new();
        opts.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = opts.read_info(file).expect("解码");
        let (gw, gh) = (decoder.width() as usize, decoder.height() as usize);
        // GIF 帧是 dirty-rect 子矩形（宽高 ≠ 画布）：按子矩形合成进画布快照。
        // 「本帧变化范围」以子矩形尺寸（fw×fh）计——dirty-rect 尺寸序列就是
        // 编码层认为的画面变化范围，光标匀速移动时每帧都应非零且稳定。
        let mut gif_rects = Vec::new();
        let mut canvas = vec![0u8; gw * gh * 4];
        while let Some(frame) = decoder.read_next_frame().expect("解码帧") {
            let (fw, fh) = (frame.width as usize, frame.height as usize);
            let (fx, fy) = (frame.left as usize, frame.top as usize);
            let mut canvas_off = ((fy * gw) + fx) * 4;
            for row in 0..fh {
                let src = &frame.buffer[row * fw * 4..(row + 1) * fw * 4];
                let span = &mut canvas[canvas_off..canvas_off + fw * 4];
                for (c, s) in span.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                    c.copy_from_slice(s);
                }
                canvas_off += gw * 4;
            }
            gif_rects.push((fx, fy, fw, fh));
        }
        let unique = gif_rects.iter().collect::<std::collections::HashSet<_>>().len();
        println!(
            "gif 帧数={} 变化矩形去重={unique}（去重远小于帧数 = 大量帧写的是同一矩形）",
            gif_rects.len()
        );
        for (hash, frames) in &hot_hashes {
            let parity_even = frames.iter().filter(|f| *f % 2 == 0).count();
            let parity_odd = frames.iter().filter(|f| *f % 2 == 1).count();
            println!(
                "热点哈希 {hash:x} x{}（偶序 {} 帧 / 奇序 {} 帧）首帧 {}",
                frames.len(),
                parity_even,
                parity_odd,
                frames.first().copied().unwrap_or(usize::MAX)
            );
        }
    }

    /// 光标合成链逐环诊断（读取真实桌面，仅显式运行）：
    /// 对比录制帧合成与直接在同色背景上 DrawIconEx 的像素。
    #[test]
    #[ignore = "依赖 Windows 系统光标和 GDI，仅显式运行"]
    fn diagnose_cursor_shapes() {
        use windows::Win32::UI::WindowsAndMessaging::{
            IDC_ARROW, IDC_CROSS, IDC_IBEAM, LoadCursorW,
        };

        for (name, id) in [
            ("arrow", IDC_ARROW),
            ("ibeam", IDC_IBEAM),
            ("cross", IDC_CROSS),
        ] {
            let handle = unsafe { LoadCursorW(None, id) }.expect("LoadCursorW");
            let cursor = render_cursor(handle.0 as isize).expect("render_cursor");
            let tolerance = u8::from(matches!(&cursor.pixels, CursorPixels::PremultipliedBgra(_)));
            for background in [43, 179] {
                let expected =
                    draw_cursor_to_bgra(handle, cursor.w as i32, cursor.h as i32, background)
                        .expect("DrawIconEx on background");
                let mut frame = [background, background, background, 255]
                    .repeat((cursor.w * cursor.h) as usize);
                blend(&mut frame, cursor.w, cursor.h, &cursor, 0, 0);
                assert!(
                    frame.chunks_exact(4).any(|p| p[..3] != [background; 3]),
                    "{name}"
                );
                for (got, want) in frame.chunks_exact(4).zip(expected.chunks_exact(4)) {
                    assert_eq!(got[3], 255, "{name}");
                    for channel in 0..3 {
                        assert!(got[channel].abs_diff(want[channel]) <= tolerance, "{name}");
                    }
                }
            }
        }
    }

    /// 断言 peek / 标准箭头渲染 / 真实光标混合全链路成功。
    #[test]
    #[ignore = "读取真实桌面，仅显式运行"]
    fn diagnose_cursor_blend() {
        use windows::Win32::UI::WindowsAndMessaging::{IDC_ARROW, LoadCursorW};
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .try_init();
        let peeked = peek_cursor();
        println!("peek_cursor = {peeked:?}");
        assert!(peeked.is_some(), "GetCursorInfo 失败");
        let arrow = unsafe { LoadCursorW(None, IDC_ARROW) }.expect("LoadCursorW(IDC_ARROW)");
        let rendered = render_cursor(arrow.0 as isize);
        match &rendered {
            Some(c) => println!(
                "render_cursor(IDC_ARROW) = ok, {}x{}, hot=({},{})",
                c.w, c.h, c.hot_x, c.hot_y
            ),
            None => println!("render_cursor(IDC_ARROW) = None（渲染失败，看上方 debug 日志）"),
        }
        assert!(rendered.is_some(), "标准箭头渲染失败");
        let (w, h) = (400u32, 400u32);
        let mut frame = vec![0u8; (w * h * 4) as usize];
        let mut cache = HashMap::new();
        let mut fail_logged = HashSet::new();
        // 帧定位到当前光标附近，保证光标落在帧内（blend 越界裁剪语义正常）
        let (_, pos) = peeked.unwrap();
        let region_x = pos.x - 200;
        let region_y = pos.y - 200;
        let blended =
            blend_current_cursor(&mut frame, w, h, region_x, region_y, &mut cache, &mut fail_logged);
        let changed = frame.chunks_exact(4).any(|px| px[0] != 0 || px[1] != 0 || px[2] != 0);
        println!(
            "blend_current_cursor = {blended}, frame_changed = {changed}, cache_len = {}",
            cache.len()
        );
        assert!(blended, "真实光标混合失败");
        assert!(changed, "blend 未写任何像素");
    }
}
