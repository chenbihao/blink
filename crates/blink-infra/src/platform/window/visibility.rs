//! 窗口显隐与 WebView 可见性同步（0.31.27）。
//!
//! [`tauri::WebviewWindow`] 的 `show()` / `hide()` 只切换原生窗口的 `WS_VISIBLE`，
//! WebView2 控件的 `IsVisible` 仍是创建时的 `true`。Chromium 因此把隐藏窗口里的页面
//! 当作前台页：`requestAnimationFrame`、CSS 动画和合成照常按刷新率运行，画面只是没有
//! 显示。实测常驻的语音浮层仅靠一条空闲波形动画，就让 GPU 进程占住约半个核、
//! renderer 到 GPU 进程的管道流量稳定在约 1 MB/s。
//!
//! 这里把两者绑在一起：窗口隐藏时同步挂起 WebView，页面 `visibilityState` 变为
//! `hidden`，动画与 rAF 停派发，定时器按后台页节流；Tauri 事件与 `eval` 不受影响。
//! 窗口显隐一律经本模块，由 `src/arch_guard.rs` 的源码守卫兜底。

use std::time::Duration;

use tauri::{Manager, Webview};

/// 页面加载完成后留给首屏渲染的时间，届时窗口仍隐藏才挂起 WebView。
///
/// 预热窗口的意义就是「隐藏时先渲染好，首次 show 即刻可见」：页面一加载完就挂起的话，
/// 首次显示要等整页重新光栅化，会多出一帧空白。这段时间让异步初始化与首屏出帧跑完。
const HIDDEN_WEBVIEW_SETTLE_MS: u64 = 1_500;

/// 原生窗口与 WebView 一起显隐。
///
/// 最小化的窗口不在挂起范围：系统仍视其为可见，还原时也不必重新渲染。
pub trait WindowVisibility {
    /// 恢复 WebView 渲染并显示原生窗口。
    ///
    /// 返回 `Err` 只表示没能交给主线程执行（事件循环已结束）。
    fn show_with_webview(&self) -> tauri::Result<()>;

    /// 隐藏原生窗口并挂起 WebView 渲染。
    fn hide_with_webview(&self) -> tauri::Result<()>;
}

impl WindowVisibility for tauri::WebviewWindow {
    fn show_with_webview(&self) -> tauri::Result<()> {
        // 先恢复 WebView、再显示原生窗口：原生窗口一出现，页面内容就在，不会先露出一帧
        // 空窗口。反过来排的话，原生窗口 show 返回前 WebView2 要同步处理父窗口显示的
        // 跨进程通知，实测窗口可见后 2–12 ms WebView 才跟着可见。
        // 两步放进同一个主线程任务：就绪后的延迟挂起只处理「此刻仍隐藏」的窗口，
        // 不会插在两步之间把已经显示的窗口重新挂起。
        let webview = AsRef::<Webview>::as_ref(self).clone();
        let window = self.clone();
        self.run_on_main_thread(move || {
            let _ = webview.show();
            let _ = window.show();
        })
    }

    fn hide_with_webview(&self) -> tauri::Result<()> {
        // 先隐藏原生窗口再挂起 WebView，不必合成一个任务：延迟挂起即便插在两步之间，
        // 结果也只是多挂起一次。
        self.hide()?;
        AsRef::<Webview>::as_ref(self).hide()
    }
}

/// 页面 Ready 后调用：[`HIDDEN_WEBVIEW_SETTLE_MS`] 之后仍隐藏的窗口，挂起其 WebView。
///
/// 从不显示的预热窗口没有 hide 可供挂钩，只能在页面加载完成后收尾。显示中的窗口、
/// 以及这段时间里被唤起的窗口原样跳过，之后的隐藏由 [`WindowVisibility::hide_with_webview`] 接手。
pub fn suspend_hidden_webview_when_settled(app: &tauri::AppHandle, label: &str) {
    let app = app.clone();
    let label = label.to_owned();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(HIDDEN_WEBVIEW_SETTLE_MS)).await;
        let app_on_main = app.clone();
        let label_on_main = label.clone();
        if let Err(error) = app.run_on_main_thread(move || {
            let Some(window) = app_on_main.get_webview_window(&label_on_main) else {
                return;
            };
            if window.is_visible().unwrap_or(true) {
                return;
            }
            // 原生窗口本就隐藏，这里只挂起 WebView。
            match AsRef::<Webview>::as_ref(&window).hide() {
                Ok(()) => tracing::debug!(
                    label = %label_on_main,
                    "window visibility: 页面就绪后窗口仍隐藏，已挂起 WebView"
                ),
                Err(error) => tracing::warn!(
                    label = %label_on_main,
                    %error,
                    "window visibility: 挂起隐藏窗口的 WebView 失败"
                ),
            }
        }) {
            tracing::warn!(label = %label, %error, "window visibility: 调度挂起隐藏窗口失败");
        }
    });
}
