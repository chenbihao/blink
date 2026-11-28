//! 窗口的 Windows Composition 背景：画面由合成器采样，WebView 仍绘制输入和底色。
//! 主窗口与右键菜单各挂一层，共用窗口线程上的调度队列与合成器。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use windows::System::{DispatcherQueue, DispatcherQueueController};
use windows::UI::Composition::{
    CompositionRoundedRectangleGeometry, Compositor, Desktop::DesktopWindowTarget, SpriteVisual,
};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute};
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClientRect, IsWindow, MSG, MWMO_INPUTAVAILABLE,
    MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, PostQuitMessage, QS_ALLINPUT,
    TranslateMessage, WM_QUIT,
};
use windows::core::{BOOL, Interface, Result};
use windows_numerics::Vector2;

use crate::platform::dpi;

thread_local! {
    static DISPATCHER: RefCell<Option<DispatcherQueueController>> = const { RefCell::new(None) };
    static COMPOSITOR: RefCell<Option<Compositor>> = const { RefCell::new(None) };
    static GLASS: RefCell<HashMap<Surface, Glass>> = RefCell::new(HashMap::new());
    static CONTENT_HEIGHT: Cell<Option<f64>> = const { Cell::new(None) };
}

/// 挂玻璃层的窗口。圆角与各页面卡片的 `border-radius` 同步，单位为逻辑像素。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Surface {
    /// `#app`，8px
    Main,
    /// `.context-menu`，`--radius-md`
    ContextMenu,
}

impl Surface {
    fn radius(self) -> f32 {
        match self {
            Self::Main => 8.0,
            Self::ContextMenu => 10.0,
        }
    }
}

struct Glass {
    surface: Surface,
    hwnd: HWND,
    visual: SpriteVisual,
    corners: CompositionRoundedRectangleGeometry,
    target: DesktopWindowTarget,
}

impl Glass {
    fn new(surface: Surface, hwnd: HWND) -> Result<Self> {
        ensure_dispatcher()?;
        let compositor = compositor()?;
        let target = unsafe {
            compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, false)?
        };
        let root = compositor.CreateContainerVisual()?;
        let visual = compositor.CreateSpriteVisual()?;
        let corners = compositor.CreateRoundedRectangleGeometry()?;
        let fill_parent = Vector2 { X: 1.0, Y: 1.0 };
        root.SetRelativeSizeAdjustment(fill_parent)?;
        visual.SetRelativeSizeAdjustment(fill_parent)?;
        visual.SetIsHitTestVisible(false)?;
        visual.SetOpacity(0.0)?;
        visual.SetBrush(&compositor.CreateHostBackdropBrush()?)?;
        visual.SetClip(&compositor.CreateGeometricClipWithGeometry(&corners)?)?;

        root.Children()?.InsertAtBottom(&visual)?;
        target.SetRoot(&root)?;
        let glass = Self {
            surface,
            hwnd,
            visual,
            corners,
            target,
        };
        glass.resize()?;
        Ok(glass)
    }

    fn resize(&self) -> Result<()> {
        let mut rect = RECT::default();
        unsafe { GetClientRect(self.hwnd, &mut rect)? };
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        let radius = self.surface.radius() * dpi::scale_factor(dpi) as f32;
        // 剪贴板预摆时外窗比内容卡片高，磨砂只覆盖前端量出的高度。
        let height = match self.surface {
            Surface::Main => CONTENT_HEIGHT.get().map_or(rect.bottom, |height| {
                rect.bottom.min(dpi::logical_to_physical(height, dpi))
            }),
            Surface::ContextMenu => rect.bottom,
        };
        self.corners.SetSize(Vector2 {
            X: rect.right as f32,
            Y: height as f32,
        })?;
        self.corners.SetCornerRadius(Vector2 {
            X: radius,
            Y: radius,
        })
    }
}

impl Drop for Glass {
    fn drop(&mut self) {
        if let Err(error) = self.target.Close() {
            tracing::debug!(%error, surface = ?self.surface, "关闭玻璃合成目标失败");
        }
        if unsafe { IsWindow(Some(self.hwnd)).as_bool() }
            && let Err(error) = enable_host_backdrop(self.hwnd, false)
        {
            tracing::debug!(%error, surface = ?self.surface, "清除窗口背景采样标记失败");
        }
    }
}

/// 在窗口线程释放合成目标，早于消息循环退出。
pub fn release_main_glass() {
    CONTENT_HEIGHT.set(None);
    release_glass(Surface::Main);
}

/// 右键菜单窗口销毁时释放它的合成目标；窗口通常只隐藏复用，不会被调用。
pub fn release_context_menu_glass() {
    release_glass(Surface::ContextMenu);
}

fn release_glass(surface: Surface) {
    // 先结束借用再析构，Drop 里的日志与 DWM 调用不碰 GLASS。
    drop(GLASS.with_borrow_mut(|state| state.remove(&surface)));
}

/// 退出时只关闭本模块创建的队列，按 WinRT 要求继续泵送消息直至完成。
pub fn shutdown_main_glass() {
    CONTENT_HEIGHT.set(None);
    let glass: Vec<_> = GLASS.with_borrow_mut(|state| state.drain().collect());
    drop(glass);
    drop(COMPOSITOR.with_borrow_mut(Option::take));
    if let Some(controller) = DISPATCHER.with_borrow_mut(Option::take)
        && let Err(error) = shutdown_dispatcher(controller)
    {
        tracing::warn!(%error, "关闭主窗口玻璃调度队列失败");
    }
}

fn shutdown_dispatcher(controller: DispatcherQueueController) -> Result<()> {
    const ASYNC_STARTED: i32 = 0;
    let operation = controller.ShutdownQueueAsync()?;
    let mut quit_code = None;
    let mut message = MSG::default();
    while operation
        .Status()
        .is_ok_and(|status| status.0 == ASYNC_STARTED)
    {
        unsafe {
            if PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message == WM_QUIT {
                    quit_code = Some(message.wParam.0 as i32);
                } else {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            } else {
                MsgWaitForMultipleObjectsEx(None, 10, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }
        }
    }
    if let Some(code) = quit_code {
        unsafe { PostQuitMessage(code) };
    }
    operation.GetResults()
}

fn ensure_dispatcher() -> Result<()> {
    DISPATCHER.with_borrow_mut(|dispatcher| {
        if dispatcher.is_none() && DispatcherQueue::GetForCurrentThread().is_err() {
            let controller = unsafe {
                CreateDispatcherQueueController(DispatcherQueueOptions {
                    dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
                    threadType: DQTYPE_THREAD_CURRENT,
                    apartmentType: DQTAT_COM_NONE,
                })?
            };
            *dispatcher = Some(controller);
        }
        Ok(())
    })
}

/// 同一线程上的窗口共用一个合成器。
fn compositor() -> Result<Compositor> {
    COMPOSITOR.with_borrow_mut(|slot| {
        if slot.is_none() {
            *slot = Some(Compositor::new()?);
        }
        Ok(slot.clone().unwrap())
    })
}

fn enable_host_backdrop(hwnd: HWND, enabled: bool) -> Result<()> {
    let enabled = BOOL::from(enabled);
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_HOSTBACKDROPBRUSH,
            std::ptr::from_ref(&enabled).cast(),
            std::mem::size_of_val(&enabled) as u32,
        )
    }
}

/// 只在窗口线程调用，开关控制完整的背景模糊效果。
pub fn set_main_glass(hwnd: HWND, enabled: bool) {
    set_glass(Surface::Main, hwnd, enabled);
}

/// 同 `set_main_glass`。右键菜单与主窗口共用「磨砂质感」开关，两者互不影响。
pub fn set_context_menu_glass(hwnd: HWND, enabled: bool) {
    set_glass(Surface::ContextMenu, hwnd, enabled);
}

fn set_glass(surface: Surface, hwnd: HWND, enabled: bool) {
    if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
        return;
    }
    GLASS.with_borrow_mut(|state| {
        if state.get(&surface).is_some_and(|glass| glass.hwnd != hwnd) {
            drop(state.remove(&surface));
        }
        if enabled && !state.contains_key(&surface) {
            if let Err(error) = enable_host_backdrop(hwnd, true) {
                tracing::debug!(%error, ?surface, "系统不支持窗口背景采样");
                return;
            }
            match Glass::new(surface, hwnd) {
                Ok(glass) => {
                    state.insert(surface, glass);
                    tracing::info!(?surface, "窗口背景玻璃层初始化完成");
                }
                Err(error) => {
                    if let Err(error) = enable_host_backdrop(hwnd, false) {
                        tracing::warn!(%error, ?surface, "清除窗口背景采样标记失败");
                    }
                    tracing::warn!(%error, ?surface, "初始化窗口玻璃层失败");
                    return;
                }
            }
        }
        let opacity = if enabled { 1.0 } else { 0.0 };
        if let Some(glass) = state.get(&surface)
            && let Err(error) = glass.visual.SetOpacity(opacity)
        {
            tracing::warn!(%error, ?surface, enabled, "切换窗口玻璃层失败");
        }
    });
}

/// 只在窗口线程调用。剪贴板窗口可以先预摆到比内容卡片更高的位置。
pub(super) fn set_main_glass_height(height: f64) {
    if CONTENT_HEIGHT.replace(Some(height)) != Some(height) {
        resize_main_glass();
    }
}

/// 主题圆角与 Windows 物理像素同步，裁掉玻璃层四角。
pub fn resize_main_glass() {
    resize_glass(Surface::Main);
}

/// 右键菜单随内容改尺寸、跨屏换 DPI 后重新对齐圆角裁剪。
pub fn resize_context_menu_glass() {
    resize_glass(Surface::ContextMenu);
}

fn resize_glass(surface: Surface) {
    GLASS.with(|state| {
        if let Ok(state) = state.try_borrow()
            && let Some(glass) = state.get(&surface)
            && let Err(error) = glass.resize()
        {
            tracing::warn!(%error, ?surface, "调整窗口玻璃层尺寸失败");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::WinRT::{RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, SET_WINDOW_POS_FLAGS, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOZORDER, SetWindowPos, WS_EX_NOACTIVATE, WS_POPUP,
    };
    use windows::core::{PCWSTR, w};

    fn hidden_window(title: PCWSTR, width: i32, height: i32) -> HWND {
        unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                title,
                WS_POPUP,
                0,
                0,
                width,
                height,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        }
    }

    /// 测试结束时先释放合成目标再销毁窗口，与退出时的顺序一致。
    struct Probe(Vec<HWND>);

    impl Drop for Probe {
        fn drop(&mut self) {
            shutdown_main_glass();
            unsafe {
                for hwnd in &self.0 {
                    let _ = DestroyWindow(*hwnd);
                }
                RoUninitialize();
            }
        }
    }

    #[test]
    #[ignore = "uses Windows 11 composition on isolated hidden windows"]
    fn host_glass_toggles_without_window_activation() {
        unsafe { RoInitialize(RO_INIT_SINGLETHREADED).unwrap() };
        let window = Probe(vec![hidden_window(w!("Blink glass test"), 200, 80)]);
        let dpi = unsafe { GetDpiForWindow(window.0[0]) };
        // 首帧与首搜期间，外窗维持 80px，但磨砂只覆盖前端卡片的高度。
        for (enabled, opacity, height) in [(true, 1.0, 32), (false, 0.0, 48), (true, 1.0, 120)] {
            set_main_glass_height(dpi::physical_to_logical(f64::from(height), dpi));
            set_main_glass(window.0[0], enabled);
            GLASS.with_borrow(|state| {
                let glass = state.get(&Surface::Main).expect("host glass must attach");
                assert_eq!(glass.visual.Opacity().unwrap(), opacity);
                assert_eq!(
                    glass.corners.Size().unwrap(),
                    Vector2 {
                        X: 200.0,
                        Y: height.min(80) as f32
                    }
                );
            });
        }
    }

    #[test]
    #[ignore = "uses Windows 11 composition on isolated hidden windows"]
    fn context_menu_glass_is_independent_of_main_glass() {
        unsafe { RoInitialize(RO_INIT_SINGLETHREADED).unwrap() };
        let probes = Probe(vec![
            hidden_window(w!("Blink glass main"), 200, 80),
            hidden_window(w!("Blink glass menu"), 240, 120),
        ]);
        let (main, menu) = (probes.0[0], probes.0[1]);
        let dpi = unsafe { GetDpiForWindow(menu) };
        let scale = dpi::scale_factor(dpi) as f32;

        set_main_glass(main, true);
        set_context_menu_glass(menu, true);
        GLASS.with_borrow(|state| {
            let glass = state
                .get(&Surface::ContextMenu)
                .expect("menu glass must attach");
            assert_eq!(glass.visual.Opacity().unwrap(), 1.0);
            assert_eq!(
                glass.corners.Size().unwrap(),
                Vector2 { X: 240.0, Y: 120.0 }
            );
            // 圆角跟随 contextmenu.css 的 --radius-md，不是主窗口的 8px。
            assert_eq!(
                glass.corners.CornerRadius().unwrap(),
                Vector2 {
                    X: 10.0 * scale,
                    Y: 10.0 * scale
                }
            );
        });

        // 主窗口的开关与高度裁剪都不波及菜单。
        set_main_glass_height(dpi::physical_to_logical(32.0, dpi));
        set_main_glass(main, false);
        GLASS.with_borrow(|state| {
            assert_eq!(state[&Surface::Main].visual.Opacity().unwrap(), 0.0);
            let glass = &state[&Surface::ContextMenu];
            assert_eq!(glass.visual.Opacity().unwrap(), 1.0);
            assert_eq!(
                glass.corners.Size().unwrap(),
                Vector2 { X: 240.0, Y: 120.0 }
            );
        });

        // 菜单按内容改尺寸后重新对齐裁剪。
        unsafe {
            SetWindowPos(
                menu,
                None,
                0,
                0,
                260,
                64,
                SET_WINDOW_POS_FLAGS((SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE).0),
            )
            .unwrap();
        }
        resize_context_menu_glass();
        GLASS.with_borrow(|state| {
            assert_eq!(
                state[&Surface::ContextMenu].corners.Size().unwrap(),
                Vector2 { X: 260.0, Y: 64.0 }
            );
        });

        // 同一窗口重复开关不重建；释放主窗口后菜单保留。
        set_context_menu_glass(menu, false);
        set_context_menu_glass(menu, true);
        release_main_glass();
        GLASS.with_borrow(|state| {
            assert!(!state.contains_key(&Surface::Main));
            assert_eq!(state[&Surface::ContextMenu].visual.Opacity().unwrap(), 1.0);
        });
    }
}
