pub(crate) mod drop_input;
pub(crate) mod image_shelf;
pub(crate) mod pin;
mod position;
pub(crate) mod search;
pub(crate) mod sidebar;
mod sidebar_store;
mod store;
pub(crate) mod sync;
mod usage;

use blink_domain::quick_panel::{
    Confidence, Edit, PinCandidate, ShortcutTarget, Target, display_title, same_kind, shell_app_path,
};
use blink_infra::platform::hotkey::get_latest_ui_state;
use blink_infra::platform::window::WindowVisibility;
use blink_infra::platform::shell::read_shortcut_target;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tauri::{
    AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_dialog::{DialogExt, FilePath};

use crate::app::{domain_env::TauriDomainEnv, window_orchestrator::on_ui};
use crate::domain::capability::{
    CapabilityRegistry, InvocationOrigin, InvokeContext, RuntimeCapabilities,
};
use crate::domain::event_names::EventNames;
use crate::domain::search::SearchService;
use position::Positions;
use store::Store;
pub(crate) use store::{Commit, Snapshot};
// 0.31.0：内容动作集的宿主入口（按内容读取 / 暂存右栏图片）。
pub(crate) use image_shelf::{
    PanelImageError, panel_image_png, replace_panel_image, stage_image_by_content,
};

pub(crate) const LABEL: &str = "quick-panel";
pub(crate) use blink_domain::quick_panel::OPEN_CAPABILITY;
/// How many candidates one card is offered.
const SUGGESTIONS: usize = 5;
/// The most cards one confirmation binds.
const BATCH_LIMIT: usize = 256;
/// Targets a commit may still refer to. A review offers every candidate of
/// each of its cards, and all of them have to still be there when it is
/// confirmed; what is left over is for the choices made one at a time.
const SELECTION_LIMIT: usize = BATCH_LIMIT * SUGGESTIONS + 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Hidden,
    Queued,
    Focusing,
    Shown,
}

struct Session {
    epoch: u64,
    stage: Stage,
    /// What the user has chosen or been offered this time the panel is open.
    selections: VecDeque<Selection>,
    picking: bool,
    dom_focused: bool,
    opening: HashSet<u32>,
    search: search::PanelSearch,
    intent: Option<ShowIntent>,
    external: drop_input::PendingDrop,
}

pub(crate) struct Panel {
    session: Mutex<Session>,
    ready: AtomicBool,
    show_lock: tokio::sync::Mutex<()>,
    geometry_revision: AtomicU64,
    selection_serial: AtomicU64,
    store: Arc<Store>,
    sync: sync::Controller,
    sidebar: sidebar_store::SidebarStore,
    image_shelf: image_shelf::ImageShelf,
    positions: Positions,
}

#[derive(Clone, Serialize)]
pub(crate) struct Selection {
    id: u32,
    target: Target,
    title: String,
}

/// A candidate for a card this device has nothing to open. The target stays
/// with the session: a commit names it by `selection`.
#[derive(Serialize)]
pub(crate) struct Suggestion {
    selection: u32,
    #[serde(flatten)]
    candidate: PinCandidate,
    confidence: Confidence,
}

#[derive(Serialize)]
pub(crate) struct Suggestions {
    id: u32,
    suggestions: Vec<Suggestion>,
}

/// One card and the chosen candidate it is to be bound to.
#[derive(Deserialize)]
pub(crate) struct BatchBinding {
    id: u32,
    selection: u32,
}

enum ShowIntent {
    Focus {
        id: u32,
    },
    /// 打开面板并定位到便签栏；`id` 给出时定位到那条便签。
    SidebarNote {
        id: Option<String>,
    },
    Place {
        target: Target,
        title: String,
        duplicate: bool,
    },
    /// Review what the cards without a binding here could be bound to.
    Match,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ShowPayload {
    Focus {
        id: u32,
    },
    SidebarNote {
        id: Option<String>,
    },
    Place {
        selection: Selection,
        duplicate: bool,
    },
    Match,
}

/// The modifier keys still down as the panel is shown. Alt may be held on from
/// the key that opened the panel (`Alt+W`): it went down in another window,
/// whose keydown the panel's page never sees, so the host says it here as the
/// keyboard changes hands.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HeldModifiers {
    alt_down: bool,
}

impl Panel {
    pub(crate) fn new() -> Arc<Self> {
        let directory = blink_infra::utils::paths::app_data_dir().join("quick-panel");
        Arc::new(Self {
            session: Mutex::new(Session {
                epoch: 0,
                stage: Stage::Hidden,
                selections: VecDeque::new(),
                picking: false,
                dom_focused: false,
                opening: HashSet::new(),
                search: search::PanelSearch::default(),
                intent: None,
                external: drop_input::PendingDrop::default(),
            }),
            ready: AtomicBool::new(false),
            show_lock: tokio::sync::Mutex::new(()),
            geometry_revision: AtomicU64::new(0),
            selection_serial: AtomicU64::new(0),
            store: Arc::new(Store::new(directory.clone())),
            sync: sync::Controller::default(),
            sidebar: sidebar_store::SidebarStore::new(directory.clone()),
            image_shelf: image_shelf::ImageShelf::default(),
            positions: Positions::new(directory.join("windows.json")),
        })
    }

    fn begin(&self, intent: Option<ShowIntent>) -> u64 {
        let mut session = self.session.lock().unwrap();
        session.epoch += 1;
        session.stage = Stage::Queued;
        session.dom_focused = false;
        session.selections.clear();
        session.picking = false;
        session.opening.clear();
        session.search.cancel(u64::MAX);
        session.search = search::PanelSearch::default();
        session.intent = intent;
        session.external = drop_input::PendingDrop::default();
        session.epoch
    }

    fn current(&self, epoch: u64) -> bool {
        let session = self.session.lock().unwrap();
        session.epoch == epoch && session.stage != Stage::Hidden
    }

    fn shown(&self, epoch: u64) -> bool {
        let session = self.session.lock().unwrap();
        session.epoch == epoch && session.stage == Stage::Shown
    }

    fn end(&self, epoch: Option<u64>) -> Option<u64> {
        let mut session = self.session.lock().unwrap();
        if session.stage == Stage::Hidden || epoch.is_some_and(|epoch| session.epoch != epoch) {
            return None;
        }
        session.epoch += 1;
        session.stage = Stage::Hidden;
        session.selections.clear();
        session.opening.clear();
        session.search.cancel(u64::MAX);
        session.intent = None;
        session.external = drop_input::PendingDrop::default();
        Some(session.epoch)
    }

    fn select(&self, session: &mut Session, target: Target, title: String) -> Selection {
        let selection = Selection {
            id: (self.selection_serial.fetch_add(1, Ordering::Relaxed) + 1) as u32,
            target,
            title,
        };
        if session.selections.len() >= SELECTION_LIMIT {
            session.selections.pop_front();
        }
        session.selections.push_back(selection.clone());
        selection
    }
}

/// A target the panel was asked for or offered earlier this time it is open.
fn selection(session: &Session, id: u32) -> Option<&Selection> {
    session.selections.iter().find(|item| item.id == id)
}

fn panel(app: &AppHandle) -> Arc<Panel> {
    app.state::<Arc<Panel>>().inner().clone()
}

pub(crate) fn is_shown(app: &AppHandle, epoch: u64) -> bool {
    panel(app).shown(epoch)
}

pub(crate) fn loading(app: &AppHandle) {
    if let Some(state) = app.try_state::<Arc<Panel>>() {
        state.ready.store(false, Ordering::Release);
    }
}

/// All host entries queue here. The hotkey receiver stays available while the page initializes.
pub(crate) fn request(app: &AppHandle) {
    request_with(app, None);
}

/// 打开工作台的便签栏（便签管理的唯一入口）。`sticky_id` 给出时定位到那条便签，
/// 用于从桌面便签的菜单进来；主窗不带。
///
/// 便签栏不随 Chord 开关：关掉 Chord 之后收起的便签仍要找得回来。托盘不直达这里
/// （0.31.10 只留「打开工作台」一项），经不带意图的 [`request`] 进来后沿用上次的右栏页签。
pub(crate) fn open_notes(app: &AppHandle, sticky_id: Option<String>) {
    request_with(app, Some(ShowIntent::SidebarNote { id: sticky_id }));
}

fn request_with(app: &AppHandle, intent: Option<ShowIntent>) {
    let state = panel(app);
    let epoch = state.begin(intent);
    let anchor = position::source_anchor();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = show(&app, state.clone(), epoch, anchor).await {
            if state.current(epoch) {
                tracing::warn!(epoch, %error, "quick panel activation failed");
                let _ = on_ui(&app, move |app| {
                    if hide_now(app, Some(epoch))? {
                        let _ = app.emit_to("main", EventNames::QUICK_PANEL_OPEN_FAILED, ());
                    }
                    Ok(())
                })
                .await;
            }
        }
    });
}

pub(crate) fn cancel_for_main(app: &AppHandle) -> bool {
    let Some(state) = app.try_state::<Arc<Panel>>() else {
        return false;
    };
    let Some(epoch) = state.end(None) else {
        return false;
    };
    let handle = app.clone();
    let state = state.inner().clone();
    let _ = app.run_on_main_thread(move || {
        if state.session.lock().unwrap().epoch == epoch {
            hide_window(&handle);
        }
    });
    true
}

async fn show(
    app: &AppHandle,
    state: Arc<Panel>,
    epoch: u64,
    anchor: Option<(i32, i32)>,
) -> Result<(), String> {
    let positions = state.clone();
    blocking(move || {
        positions.positions.load(positions.store.density());
        Ok(())
    })
    .await?;
    on_ui(app, move |app| {
        if panel(app).current(epoch) {
            get_or_create(app, anchor)?;
        }
        Ok(())
    })
    .await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !state.ready.load(Ordering::Acquire) {
        if !state.current(epoch) {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("page_ready_timeout".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let show_guard = state.show_lock.lock().await;
    let moved = on_ui(app, move |app| {
        let state = panel(app);
        if !state.current(epoch) {
            return Ok(None);
        }
        let window = app.get_webview_window(LABEL).ok_or("window_missing")?;
        if window.is_visible().unwrap_or(false) {
            return Ok(None);
        }
        Ok(state.positions.place_for_show(&window, anchor).then_some(window))
    })
    .await?;
    if let Some(window) = moved {
        crate::app::setting_service::initialize_quick_panel_glass(&window).await;
    }
    on_ui(app, move |app| {
        let state = panel(app);
        let mut session = state.session.lock().unwrap();
        if session.epoch != epoch || session.stage != Stage::Queued {
            return Ok(());
        }
        let window = app.get_webview_window(LABEL).ok_or("window_missing")?;
        if !window.is_visible().unwrap_or(false) {
            window.show_with_webview().map_err(|e| e.to_string())?;
        }
        if let Err(error) = window.set_always_on_top(false) {
            tracing::warn!(epoch, %error, "quick panel failed to reset temporary foreground");
        }
        if window.is_minimized().unwrap_or(false) {
            window.unminimize().map_err(|e| e.to_string())?;
        }
        session.stage = Stage::Focusing;
        window.set_focus().map_err(|e| e.to_string())
    })
    .await?;
    drop(show_guard);
    let deadline = tokio::time::Instant::now() + Duration::from_millis(600);
    loop {
        if !state.current(epoch) {
            return Ok(());
        }
        let focused = on_ui(app, move |app| {
            let state = panel(app);
            let mut session = state.session.lock().unwrap();
            if session.epoch != epoch || session.stage != Stage::Focusing {
                return Ok(false);
            }
            let window = app.get_webview_window(LABEL).ok_or("window_missing")?;
            let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
            if crate::infra::platform::window::get_foreground_hwnd() != Some(hwnd) {
                return Ok(false);
            }
            if !session.dom_focused {
                window
                    .eval(format!("window.prepareQuickPanelFocus?.({epoch})"))
                    .map_err(|e| e.to_string())?;
                return Ok(false);
            }
            let payload = match session.intent.take() {
                Some(ShowIntent::Focus { id }) => Some(ShowPayload::Focus { id }),
                Some(ShowIntent::SidebarNote { id }) => Some(ShowPayload::SidebarNote { id }),
                Some(ShowIntent::Match) => Some(ShowPayload::Match),
                Some(ShowIntent::Place {
                    target,
                    title,
                    duplicate,
                }) => Some(ShowPayload::Place {
                    selection: state.select(&mut session, target, title),
                    duplicate,
                }),
                None => None,
            };
            let payload = serde_json::to_string(&payload).map_err(|error| error.to_string())?;
            let alt_down = get_latest_ui_state().alt_down;
            let held = HeldModifiers { alt_down };
            let held = serde_json::to_string(&held).map_err(|error| error.to_string())?;
            window
                .eval(format!("window.showQuickPanel?.({epoch}, {payload}, {held})"))
                .map_err(|e| e.to_string())?;
            session.stage = Stage::Shown;
            if crate::infra::platform::window::is_visible() {
                crate::infra::platform::window::hide(app, "quick_panel");
            }
            tracing::debug!(epoch, alt_down, "quick panel focused");
            Ok(true)
        })
        .await?;
        if focused {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("focus_timeout".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

pub(crate) async fn preheat(app: AppHandle) {
    let state = panel(&app);
    if let Err(error) = blocking(move || {
        state.positions.load(state.store.density());
        Ok(())
    })
    .await
    {
        tracing::warn!(%error, "preheat: quick-panel could not load positions");
        return;
    }
    if let Err(error) = on_ui(&app, |app| {
        if !crate::infra::platform::window::is_app_exiting() {
            get_or_create(app, position::source_anchor())?;
        }
        Ok(())
    })
    .await
    {
        tracing::warn!(%error, "preheat: quick-panel failed");
    }
}

fn get_or_create(app: &AppHandle, anchor: Option<(i32, i32)>) -> Result<(), String> {
    crate::infra::platform::window::get_or_create_window(app, LABEL, || build(app, anchor)).map(|_| ())
}

fn build(app: &AppHandle, anchor: Option<(i32, i32)>) -> tauri::Result<WebviewWindow> {
    let state = panel(app);
    state.ready.store(false, Ordering::Release);
    // The positions were loaded before, so the tier is already read.
    let (width, height) =
        position::default_size(position::Metrics::for_density(state.store.density()));
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("quick-panel.html".into()))
        .title("Blink · Workbench")
        .inner_size(width, height)
        .min_inner_size(280.0, 200.0)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .focused(false)
        .visible(false)
        .drag_and_drop(false)
        .build()?;
    if let Ok(hwnd) = window.hwnd() {
        // 四角只由页面和磨砂层来画。窗口留着 WS_CAPTION / WS_THICKFRAME（tao 的无边框做法），
        // 系统的圆角偏好会给整个窗口画一圈半透明窗框，从页面圆角比系统圆角多切掉的四个角里
        // 露出来（0.31.21 实机确认）。
        crate::infra::platform::window::disable_rounded_corners(windows::Win32::Foundation::HWND(
            hwnd.0 as _,
        ));
    }
    state.positions.place_for_show(&window, anchor);
    drop_input::install(&window);
    let app = app.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::Destroyed => {
            crate::infra::platform::window::release_quick_panel_glass();
            drop_input::uninstall();
        }
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            let _ = hide_now(&app, None);
        }
        WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
            crate::infra::platform::window::resize_quick_panel_glass();
            schedule_geometry(&app);
        }
        WindowEvent::Moved(_) => schedule_geometry(&app),
        _ => {}
    });
    Ok(window)
}

pub(crate) async fn apply_glass(window: &WebviewWindow, opacity: f64) {
    let active = crate::infra::platform::window::prepare_window_glass(window, opacity < 1.0)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "quick panel glass did not commit");
            false
        });
    if let Err(error) = apply_glass_style(window, if active { opacity } else { 1.0 }, active).await {
        tracing::warn!(%error, "quick panel glass style was not acknowledged");
    }
}

async fn apply_glass_style(window: &WebviewWindow, opacity: f64, active: bool) -> Result<(), String> {
    let (applied, mut acknowledgment) = tokio::sync::mpsc::channel(1);
    window
        .eval_with_callback(
            format!(
                "(() => {{
                    const root = document.documentElement;
                    root.style.setProperty('--glass-opacity', {opacity});
                    root.toggleAttribute('data-glass-active', {active});
                    return true;
                }})()"
            ),
            move |result| {
                let _ = applied.try_send(result == "true");
            },
        )
        .map_err(|error| error.to_string())?;
    match tokio::time::timeout(Duration::from_millis(200), acknowledgment.recv()).await {
        Ok(Some(true)) => Ok(()),
        _ => Err("glass_style_not_applied".into()),
    }
}

fn schedule_geometry(app: &AppHandle) {
    let state = panel(app);
    let revision = state.geometry_revision.fetch_add(1, Ordering::Relaxed) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if state.geometry_revision.load(Ordering::Relaxed) != revision {
            return;
        }
        let _ = on_ui(&app, move |app| {
            let state = panel(app);
            if state.geometry_revision.load(Ordering::Relaxed) == revision {
                save_geometry(app, false);
            }
            Ok(())
        })
        .await;
    });
}

fn save_geometry(app: &AppHandle, closing: bool) {
    let state = panel(app);
    let Some(window) = app.get_webview_window(LABEL) else {
        return;
    };
    if !window.is_visible().unwrap_or(false)
        || window.is_minimized().unwrap_or(false)
        || window.is_maximized().unwrap_or(false)
    {
        return;
    }
    if !closing && position::is_dragging_window(&window) {
        schedule_geometry(app);
        return;
    }
    persist_geometry(state, &window, !closing);
}

/// Snap the window to whole cells when `snap`, and save where it ended up.
/// Persisting runs off the UI thread, once no later save has overtaken it.
fn persist_geometry(state: Arc<Panel>, window: &WebviewWindow, snap: bool) {
    if let Some(persist) = state.positions.settle(window, snap) {
        let revision = state.geometry_revision.fetch_add(1, Ordering::Relaxed) + 1;
        tauri::async_runtime::spawn_blocking(move || persist(&state.positions, revision));
    }
}

fn hide_window(app: &AppHandle) {
    save_geometry(app, true);
    crate::app::commands::hide_context_menu_for_owner(app, LABEL);
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.hide_with_webview();
        if let Err(error) = window.set_always_on_top(false) {
            tracing::warn!(%error, "quick panel failed to clear temporary foreground");
        }
        let _ = window.eval("window.hideQuickPanel?.()");
    }
}

pub(crate) fn hide_now(app: &AppHandle, epoch: Option<u64>) -> Result<bool, String> {
    if panel(app).end(epoch).is_none() {
        return Ok(false);
    }
    tracing::debug!(?epoch, "quick panel hide_now");
    hide_window(app);
    Ok(true)
}

async fn blocking<T: Send + 'static>(
    run: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(run)
        .await
        .map_err(|error| error.to_string())?
}

/// 以本地窗口的身份调用一个能力，保留结构化的能力错误。
///
/// 面板的打开入口与便签管理入口共用：后者就是 `sticky_manager` 能力，只是从别的窗口
/// 发起（spec-architecture §A3.5：各入口保留协议，执行解析到同一个 Capability）。
pub(crate) async fn invoke_capability(
    app: &AppHandle,
    capability: &str,
    args: serde_json::Value,
) -> Result<(), crate::domain::capability::CapabilityError> {
    let env = app.state::<Arc<TauriDomainEnv>>();
    let registry = app.state::<Arc<CapabilityRegistry>>();
    let context = InvokeContext {
        env: env.as_ref(),
        origin: InvocationOrigin::LocalSurface,
        runtime: RuntimeCapabilities {
            surface: Some(env.as_ref()),
            main_process: true,
            desktop_session: true,
        },
        deadline: None,
    };
    registry
        .invoke(capability, args, &context)
        .await
        .map(|_| ())
}

pub(crate) async fn invoke_local(
    app: &AppHandle,
    capability: &str,
    args: serde_json::Value,
) -> Result<(), String> {
    invoke_capability(app, capability, args)
        .await
        .map_err(|e| e.to_string())
}

fn require_panel(window: &WebviewWindow) -> Result<Arc<Panel>, String> {
    if window.label() != LABEL {
        return Err("wrong_window".into());
    }
    Ok(panel(window.app_handle()))
}

#[tauri::command]
pub async fn quick_panel_show(window: WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("wrong_window".into());
    }
    invoke_local(window.app_handle(), OPEN_CAPABILITY, serde_json::json!({})).await
}

#[tauri::command]
pub async fn quick_panel_ready(window: WebviewWindow) -> Result<(), String> {
    let state = require_panel(&window)?;
    crate::app::setting_service::initialize_quick_panel_glass(&window).await;
    state.ready.store(true, Ordering::Release);
    Ok(())
}

#[tauri::command]
pub fn quick_panel_focused(window: WebviewWindow, epoch: u64) -> Result<(), String> {
    let state = require_panel(&window)?;
    let mut session = state.session.lock().unwrap();
    if session.epoch == epoch && session.stage == Stage::Focusing {
        session.dom_focused = true;
    }
    Ok(())
}

#[tauri::command]
pub async fn quick_panel_hide(window: WebviewWindow, epoch: u64) -> Result<(), String> {
    require_panel(&window)?;
    on_ui(window.app_handle(), move |app| {
        hide_now(app, Some(epoch)).map(|_| ())
    })
    .await
}

#[tauri::command]
pub async fn quick_panel_reset_size(
    window: WebviewWindow,
    epoch: u64,
    density: Option<String>,
) -> Result<(), String> {
    require_panel(&window)?;
    on_ui(&window.app_handle().clone(), move |app| {
        let state = panel(app);
        if state.shown(epoch) {
            // A density change keeps the saved cell count and only follows the
            // tier's cell; a bare reset returns to the default grid (0.31.17).
            let reset = density.is_none();
            if state.positions.reset_size(&window, reset) {
                // The window now reports the new tier's cells: settle against
                // that size so what is saved matches the board on screen.
                // Settling here also snaps to whole cells of the new tier.
                persist_geometry(state, &window, true);
            }
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn quick_panel_snapshot(
    window: WebviewWindow,
    recover: bool,
    epoch: Option<u64>,
) -> Result<Snapshot, String> {
    let state = require_panel(&window)?;
    blocking(move || {
        if recover {
            if !epoch.is_some_and(|epoch| state.shown(epoch)) {
                return Err("old_session".into());
            }
            state.store.recover().map_err(|error| error.to_string())
        } else {
            Ok(state.store.snapshot())
        }
    })
    .await
}

#[tauri::command]
pub async fn quick_panel_edit(
    window: WebviewWindow,
    epoch: u64,
    revision: u64,
    edit: Edit,
) -> Result<Commit, String> {
    let state = require_panel(&window)?;
    blocking(move || {
        let session = state.session.lock().unwrap();
        if session.epoch != epoch || session.stage != Stage::Shown {
            tracing::debug!(
                epoch, revision, ?edit,
                "quick panel edit rejected: stale session or not shown"
            );
            return Err("old_session".into());
        }
        let selection_id = match edit {
            Edit::Add { selection, .. } | Edit::Rebind { selection, .. } => Some(selection),
            _ => None,
        };
        let target = selection_id
            .and_then(|id| selection(&session, id))
            .map(|item| item.target.clone());
        drop(session);
        state
            .store
            .edit(revision, edit, target)
            .map_err(layout_error)
    })
    .await
}

/// What this device could bind a card to, of the kind the card shares. The
/// candidates are kept with the session: a commit names one by its selection
/// instead of sending a target back.
#[tauri::command]
pub async fn quick_panel_suggest(
    window: WebviewWindow,
    epoch: u64,
    revision: u64,
    id: u32,
) -> Result<Suggestions, String> {
    let state = require_panel(&window)?;
    let service = window.state::<Arc<SearchService>>().inner().clone();
    if !state.shown(epoch) {
        return Err("old_session".into());
    }
    // The card and what it shares, as they are at this revision.
    let store = state.clone();
    let (title, shared) = blocking(move || {
        let layout = store.store.writable_layout().map_err(layout_error)?;
        if layout.revision != revision {
            return Err("layout_conflict".into());
        }
        let card = layout
            .cards
            .iter()
            .find(|card| card.id == id)
            .ok_or("invalid_target")?;
        let shared = layout.shared_target(id).ok_or("invalid_target")?;
        Ok::<_, String>((card.title.clone(), shared))
    })
    .await?;
    let candidates = service
        .suggest_quick_panel(&shared, &title, SUGGESTIONS)
        .await;
    // Reading what kind of thing each candidate is touches the file system, so
    // it runs off the session: nothing else waits on the panel for a slow disk.
    let found = blocking(move || {
        let found: Vec<_> = candidates
            .into_iter()
            .filter_map(|(candidate, confidence)| {
                let target = candidate.resolve().ok()?;
                same_kind(&shared, &target).then_some((candidate, target, confidence))
            })
            .collect();
        Ok::<_, String>(found)
    })
    .await?;
    blocking(move || {
        let mut session = state.session.lock().unwrap();
        if session.epoch != epoch || session.stage != Stage::Shown {
            return Err("old_session".into());
        }
        Ok(Suggestions {
            id,
            suggestions: found
                .into_iter()
                .map(|(candidate, target, confidence)| {
                    let title = candidate.title.clone();
                    Suggestion {
                        selection: state.select(&mut session, target, title).id,
                        candidate,
                        confidence,
                    }
                })
                .collect(),
        })
    })
    .await
}

/// Bind each card to the candidate chosen for it. They were confirmed as one
/// list, so they are committed as one edit: all of them or none.
#[tauri::command]
pub async fn quick_panel_rebind_batch(
    window: WebviewWindow,
    epoch: u64,
    revision: u64,
    bindings: Vec<BatchBinding>,
) -> Result<Commit, String> {
    let state = require_panel(&window)?;
    if bindings.is_empty() || bindings.len() > BATCH_LIMIT {
        return Err("invalid_target".into());
    }
    blocking(move || {
        let targets = {
            let session = state.session.lock().unwrap();
            if session.epoch != epoch || session.stage != Stage::Shown {
                return Err("old_session".into());
            }
            bindings
                .iter()
                .map(|binding| {
                    selection(&session, binding.selection)
                        .map(|chosen| (binding.id, chosen.target.clone()))
                        .ok_or("invalid_target")
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        let commit = state
            .store
            .rebind_batch(revision, targets)
            .map_err(layout_error)?;
        tracing::debug!(
            revision = commit.layout.revision,
            count = commit.undo.map_or(0, |info| info.count),
            "quick panel cards bound"
        );
        Ok(commit)
    })
    .await
}

/// Open the panel on a review of the cards this device has nothing to open.
/// Asked for from the settings page after a sync; with nothing to review the
/// panel stays as it is.
#[tauri::command]
pub async fn quick_panel_match(window: WebviewWindow) -> Result<bool, String> {
    if window.label() != "settings" {
        return Err("wrong_window".into());
    }
    let state = panel(window.app_handle());
    let unbound = blocking(move || {
        Ok(state
            .store
            .writable_layout()
            .map_err(layout_error)?
            .unbound()
            .count())
    })
    .await?;
    if unbound == 0 {
        return Ok(false);
    }
    request_with(window.app_handle(), Some(ShowIntent::Match));
    Ok(true)
}

fn layout_error(error: store::StoreError) -> String {
    match &error {
        store::StoreError::Io(io) => {
            tracing::warn!(kind = ?io.kind(), "quick panel layout file operation failed");
        }
        store::StoreError::Json(json) => {
            tracing::warn!(category = ?json.classify(), "quick panel layout serialization failed");
        }
        _ => {}
    }
    error.to_string()
}

#[tauri::command]
pub async fn quick_panel_undo(
    window: WebviewWindow,
    epoch: u64,
    revision: u64,
) -> Result<Commit, String> {
    let state = require_panel(&window)?;
    blocking(move || {
        {
            let session = state.session.lock().unwrap();
            if session.epoch != epoch || session.stage != Stage::Shown {
                return Err("old_session".into());
            }
        }
        let undone = state.store.undo(revision).map_err(layout_error);
        if let Ok(commit) = &undone {
            tracing::debug!(
                revision = commit.layout.revision,
                kind = ?commit.reverted.map(|info| info.kind),
                "quick panel edit undone"
            );
        }
        undone
    })
    .await
}

#[tauri::command]
pub async fn quick_panel_pick(
    window: WebviewWindow,
    epoch: u64,
    kind: String,
) -> Result<Option<Selection>, String> {
    let state = require_panel(&window)?;
    if !matches!(kind.as_str(), "application" | "file" | "directory") {
        return Err("invalid_target".into());
    }
    {
        let mut session = state.session.lock().unwrap();
        if session.epoch != epoch || session.stage != Stage::Shown || session.picking {
            return Ok(None);
        }
        session.picking = true;
    }
    let handle = window.app_handle().clone();
    let result = async {
        let (tx, rx) = tokio::sync::oneshot::channel();
        on_ui(&handle, move |app| {
            if !panel(app).shown(epoch) {
                return Ok(());
            }
            let dialog = app.dialog().file().set_parent(&window);
            let reply = move |value| {
                let _ = tx.send(value);
            };
            match kind.as_str() {
                "application" => dialog
                    .add_filter("Application (.lnk, .exe)", &["lnk", "exe"])
                    .pick_file(reply),
                "directory" => dialog.pick_folder(reply),
                _ => dialog.pick_file(reply),
            }
            Ok(())
        })
        .await?;
        let Some(FilePath::Path(path)) = rx.await.ok().flatten() else {
            return Ok(None);
        };
        blocking(move || resolve_path(&path).map(Some)).await
    }
    .await;
    let mut session = state.session.lock().unwrap();
    if session.epoch != epoch || session.stage != Stage::Shown {
        return Ok(None);
    }
    session.picking = false;
    let Some((target, title)) = result? else {
        return Ok(None);
    };
    Ok(Some(state.select(&mut session, target, title)))
}

fn resolve_path(path: &std::path::Path) -> Result<(Target, String), String> {
    let target = Target::from_path(path).map_err(|error| error.to_string())?;
    let name = match target {
        Target::Application { .. } | Target::Web { .. } => path.file_stem(),
        _ => path.file_name(),
    };
    let title = display_title(name.and_then(|name| name.to_str()).unwrap_or_default());
    let title = if title.is_empty() {
        display_title(&path.to_string_lossy())
    } else {
        title
    };
    Ok((target, title))
}

/// What a card does with what it is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OpenIntent {
    /// Open it.
    Open,
    /// Show the bound file or folder in File Explorer.
    Reveal,
    /// Show what a bound shortcut points to in File Explorer.
    RevealTarget,
}

#[tauri::command]
pub async fn quick_panel_open(
    window: WebviewWindow,
    epoch: u64,
    revision: u64,
    id: u32,
    intent: OpenIntent,
) -> Result<(), String> {
    let state = require_panel(&window)?;
    {
        let mut session = state.session.lock().unwrap();
        if session.epoch != epoch || session.stage != Stage::Shown {
            return Err("old_session".into());
        }
        if !session.opening.insert(id) {
            return Ok(());
        }
    }
    let handle = window.app_handle().clone();
    let in_flight = state.clone();
    let result = blocking(move || {
        let target = in_flight
            .store
            .target(revision, id)
            .map_err(|e| e.to_string())?;
        if !target.available() {
            return Err("invalid_target".into());
        }
        if !in_flight.shown(epoch) {
            return Err("old_session".into());
        }
        let (capability, args) = launch(&target, intent, read_shortcut_target).map_err(|reason| {
            tracing::debug!(id, %reason, "quick panel target not opened");
            reason
        })?;
        let opened = tauri::async_runtime::block_on(invoke_local(&handle, capability, args));
        // Showing a file in Explorer is not using it. Only a launch counts,
        // and it counts once the target has actually opened.
        if opened.is_ok() && intent == OpenIntent::Open {
            in_flight.store.record_launch(id);
        }
        opened.map_err(|_| {
            tracing::debug!(id, capability, "quick panel target open failed");
            "open_failed".to_owned()
        })
    })
    .await;
    if result.is_ok() && intent == OpenIntent::Open {
        on_ui(window.app_handle(), move |app| hide_now(app, Some(epoch))).await?;
    }
    let mut session = state.session.lock().unwrap();
    if session.epoch == epoch {
        session.opening.remove(&id);
    }
    result
}

/// What is asked of the Registry for a card's target, and with what. `read` says
/// where a shortcut file points, or nothing when it names no path. What the
/// panel is to be told comes back in `Err`.
fn launch(
    target: &Target,
    intent: OpenIntent,
    read: impl Fn(&str) -> Option<String>,
) -> Result<(&'static str, serde_json::Value), String> {
    // A card keeps only the shortcut file, so what it points to is read now. A
    // shortcut whose target is gone would only bring up the system's own dialog
    // for a broken shortcut: the card hears of it here instead. Showing the
    // shortcut itself in Explorer does not look into it.
    if intent == OpenIntent::Open
        && let Some(ShortcutTarget::Missing(path)) = target.shortcut_target(&read)
    {
        tracing::debug!(%path, "quick panel shortcut target is gone");
        return Err("invalid_target".into());
    }
    let (capability, args) = match intent {
        OpenIntent::RevealTarget => match target.shortcut_target(&read) {
            Some(ShortcutTarget::Present(path)) => {
                ("reveal_in_explorer", serde_json::json!({"path": path}))
            }
            // It names a path that is not there.
            Some(ShortcutTarget::Missing(_)) => return Err("invalid_target".into()),
            // It names no path (a web address or a shell object), so there is nothing
            // to show. The card itself opens as well as ever.
            None => return Err("no_target_path".into()),
        },
        OpenIntent::Reveal => (
            "reveal_in_explorer",
            serde_json::json!({"path": target.path().ok_or("invalid_target")?}),
        ),
        OpenIntent::Open => match target {
            Target::Web { url } => ("open_url", serde_json::json!({"url": url})),
            Target::ShellApplication { app_id } => (
                "open_path",
                serde_json::json!({"path": shell_app_path(app_id)}),
            ),
            // Layouts from 0.30.0 could contain .url files saved by the picker.
            Target::File { path }
                if std::path::Path::new(path)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("url")) =>
            {
                let Target::Web { url } = Target::from_path(std::path::Path::new(path))
                    .map_err(|error| error.to_string())?
                else {
                    return Err("invalid_target".into());
                };
                ("open_url", serde_json::json!({"url": url}))
            }
            _ => ("open_path", serde_json::json!({"path": target.path()})),
        },
    };
    Ok((capability, args))
}

/// The path a card's shortcut points to. It is what the shortcut says, whether
/// or not the file is still there; `None` when the shortcut does not point to a
/// path (a web address or a shell object).
#[tauri::command]
pub async fn quick_panel_shortcut_target(
    window: WebviewWindow,
    epoch: u64,
    revision: u64,
    id: u32,
) -> Result<Option<String>, String> {
    let state = require_panel(&window)?;
    blocking(move || {
        {
            let session = state.session.lock().unwrap();
            if session.epoch != epoch || session.stage != Stage::Shown {
                return Err("old_session".into());
            }
        }
        let target = state
            .store
            .target(revision, id)
            .map_err(|error| error.to_string())?;
        let shortcut = target.shortcut_path().ok_or("invalid_target")?;
        Ok(read_shortcut_target(shortcut))
    })
    .await
}

/// Choose whether a folder orders its members by hand or by how often they open.
#[tauri::command]
pub async fn quick_panel_set_sort_mode(
    window: WebviewWindow,
    epoch: u64,
    group: u32,
    mode: usage::SortMode,
) -> Result<usage::Usage, String> {
    let state = require_panel(&window)?;
    blocking(move || {
        {
            let session = state.session.lock().unwrap();
            if session.epoch != epoch || session.stage != Stage::Shown {
                return Err("old_session".into());
            }
        }
        state
            .store
            .set_sort_mode(group, mode)
            .map_err(layout_error)
    })
    .await
}

/// Choose how large the panel draws its cells. A preference of this device.
#[tauri::command]
pub async fn quick_panel_set_density(
    window: WebviewWindow,
    epoch: u64,
    density: usage::Density,
) -> Result<(), String> {
    let state = require_panel(&window)?;
    blocking(move || {
        {
            let session = state.session.lock().unwrap();
            if session.epoch != epoch || session.stage != Stage::Shown {
                return Err("old_session".into());
            }
        }
        state.store.set_density(density).map_err(layout_error)
    })
    .await?;
    on_ui(&window.app_handle().clone(), move |app| {
        let state = panel(app);
        if state.shown(epoch) {
            // What is saved keeps its cell count and only follows the tier's
            // cell. The window is not resized yet here, so nothing may be
            // settled against the old size: that would measure the pre-switch
            // rect in the new tier's cells and rewrite the saved count (the
            // window snaps in `quick_panel_reset_size`, which persists then).
            state.positions.retier(density);
        }
        Ok(())
    })
    .await
}

/// Remember which workspace is active on this device without touching layout revision.
#[tauri::command]
pub async fn quick_panel_set_active_workspace(
    window: WebviewWindow,
    epoch: u64,
    workspace: u32,
) -> Result<(), String> {
    let state = require_panel(&window)?;
    blocking(move || {
        {
            let session = state.session.lock().unwrap();
            if session.epoch != epoch || session.stage != Stage::Shown {
                return Err("old_session".into());
            }
        }
        state
            .store
            .set_active_workspace(workspace)
            .map_err(layout_error)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canceled_focus_and_previous_launch_cannot_end_a_later_session() {
        let panel = Panel::new();
        let first = panel.begin(None);
        panel.session.lock().unwrap().stage = Stage::Focusing;
        assert!(!panel.shown(first));
        assert!(panel.end(None).is_some());
        assert!(!panel.current(first));

        let second = panel.begin(None);
        panel.session.lock().unwrap().stage = Stage::Shown;
        assert!(panel.end(Some(first)).is_none());
        assert!(panel.shown(second));
        assert!(panel.end(Some(second)).is_some());
        assert!(!panel.shown(second));
    }

    /// The page reads the held modifiers by name (`held.altDown`), and the frontend
    /// tests write the same shape: the wire is the page's, not the struct's.
    #[test]
    fn held_modifiers_reach_the_page_in_its_own_words() {
        let down = serde_json::to_value(HeldModifiers { alt_down: true }).unwrap();
        assert_eq!(down, serde_json::json!({"altDown": true}));
        let up = serde_json::to_value(HeldModifiers { alt_down: false }).unwrap();
        assert_eq!(up, serde_json::json!({"altDown": false}));
    }

    /// Where a shortcut file points is told to `launch`. Only whether what it
    /// names is on the disk is looked at, in a directory of the test's own.
    #[test]
    fn a_shortcut_whose_target_is_gone_is_not_opened() {
        fn ask(
            target: &Target,
            intent: OpenIntent,
            read: &dyn Fn(&str) -> Option<String>,
        ) -> Result<(&'static str, serde_json::Value), String> {
            launch(target, intent, read)
        }
        let path = |args: &serde_json::Value| args["path"].as_str().map(str::to_owned);

        let kept = tempfile::tempdir().unwrap();
        let program = kept.path().join("tool.exe");
        std::fs::write(&program, b"").unwrap();
        let program = program.to_string_lossy().into_owned();
        // A place that was, and is no more.
        let removed = tempfile::tempdir().unwrap();
        let gone = removed.path().join("tool.exe");
        drop(removed);
        let gone = gone.to_string_lossy().into_owned();

        let shortcut = Target::Application {
            path: "C:\\Tools\\Tool.lnk".into(),
        };
        let there = |_: &str| Some(program.clone());
        let not_there = |_: &str| Some(gone.clone());
        let no_path = |_: &str| None;
        let unread = |_: &str| -> Option<String> { panic!("the shortcut file was read") };
        let file = "C:\\Tools\\Tool.lnk";

        // Opening it asks for nothing: the panel is told the target is unavailable.
        assert_eq!(
            ask(&shortcut, OpenIntent::Open, &not_there).unwrap_err(),
            "invalid_target"
        );
        // With the target there, and with no path to check, the file itself is opened.
        assert_eq!(
            ask(&shortcut, OpenIntent::Open, &there).map(|(asked, args)| (asked, path(&args))),
            Ok(("open_path", Some(file.into())))
        );
        assert_eq!(
            ask(&shortcut, OpenIntent::Open, &no_path).map(|(_, args)| path(&args)),
            Ok(Some(file.into()))
        );
        // Showing the shortcut itself in Explorer does not look into it.
        assert_eq!(
            ask(&shortcut, OpenIntent::Reveal, &unread).map(|(asked, args)| (asked, path(&args))),
            Ok(("reveal_in_explorer", Some(file.into())))
        );
        // Showing what it points to needs that to be there, and needs it to be a path:
        // a shortcut to a web address has nothing to show, and is not failing to open.
        assert_eq!(
            ask(&shortcut, OpenIntent::RevealTarget, &there).map(|(_, args)| path(&args)),
            Ok(Some(program.clone()))
        );
        assert_eq!(
            ask(&shortcut, OpenIntent::RevealTarget, &not_there).unwrap_err(),
            "invalid_target"
        );
        assert_eq!(
            ask(&shortcut, OpenIntent::RevealTarget, &no_path).unwrap_err(),
            "no_target_path"
        );

        // Everything else opens, and is shown, as it was.
        let web = Target::Web {
            url: "https://example.com/".into(),
        };
        assert_eq!(
            ask(&web, OpenIntent::Open, &no_path)
                .map(|(asked, args)| (asked, args["url"].as_str().map(str::to_owned))),
            Ok(("open_url", Some("https://example.com/".into())))
        );
        assert_eq!(ask(&web, OpenIntent::Reveal, &no_path).unwrap_err(), "invalid_target");
        let packaged = Target::ShellApplication {
            app_id: "P_p!App".into(),
        };
        assert_eq!(
            ask(&packaged, OpenIntent::Open, &no_path).map(|(_, args)| path(&args)),
            Ok(Some("shell:AppsFolder\\P_p!App".into()))
        );
        let document = Target::File {
            path: "C:\\Users\\me\\report.docx".into(),
        };
        assert_eq!(
            ask(&document, OpenIntent::Open, &unread).map(|(_, args)| path(&args)),
            Ok(Some("C:\\Users\\me\\report.docx".into()))
        );
    }
}
