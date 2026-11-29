use blink_domain::quick_panel::Rect;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::PathBuf, sync::Mutex};
use tauri::{Monitor, WebviewWindow};
use windows::Win32::{
    Foundation::{HWND, RECT},
    UI::WindowsAndMessaging::{
        GUI_INMOVESIZE, GUITHREADINFO, GetGUIThreadInfo, GetWindowRect, SWP_NOACTIVATE, SWP_NOZORDER,
        SetWindowPos,
    },
};

// Keep in step with the panel CSS and layout.js. Saved positions count cells.
const CELL: u32 = 64;
const PADDING: u32 = 32;
const DEFAULT_GRID: (u32, u32) = (13, 9);
const MIN_GRID: (u32, u32) = (8, 5);
const SIDEBAR_COLUMNS: u32 = 3;

pub(super) fn default_size() -> (f64, f64) {
    (
        f64::from(logical_pixels(DEFAULT_GRID.0, 1.0)),
        f64::from(logical_pixels(DEFAULT_GRID.1, 1.0)),
    )
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
struct Geometry {
    x: i32,
    y: i32,
    columns: u32,
    rows: u32,
}

pub(super) struct Positions {
    path: PathBuf,
    entries: Mutex<Option<WindowPreferences>>,
    viewport: Mutex<Option<Rect>>,
    saved_revisions: Mutex<HashMap<String, u64>>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct WindowPreferences {
    monitors: HashMap<String, Geometry>,
    last_viewport: Option<Rect>,
}

impl Positions {
    pub(super) fn new(path: PathBuf) -> Self {
        Self {
            path,
            entries: Mutex::new(None),
            viewport: Mutex::new(None),
            saved_revisions: Mutex::new(HashMap::new()),
        }
    }

    pub(super) fn load(&self) {
        self.entries.lock().unwrap().get_or_insert_with(|| {
            std::fs::read(&self.path)
                .ok()
                .and_then(|data| {
                    serde_json::from_slice(&data).ok().or_else(|| {
                        let monitors = serde_json::from_slice(&data).ok()?;
                        Some(WindowPreferences {
                            monitors,
                            last_viewport: None,
                        })
                    })
                })
                .unwrap_or_default()
        });
    }

    pub(super) fn note_viewport(&self, rect: Rect) {
        if rect.w > 0 && rect.h > 0 {
            *self.viewport.lock().unwrap() = Some(rect);
        }
    }

    pub(super) fn last_viewport(&self) -> Rect {
        self.load();
        let current = *self.viewport.lock().unwrap();
        current
            .or_else(|| self.entries.lock().unwrap().as_ref()?.last_viewport)
            .unwrap_or(Rect {
                x: 0,
                y: 0,
                w: DEFAULT_GRID.0 - SIDEBAR_COLUMNS,
                h: DEFAULT_GRID.1 - 2,
            })
    }

    fn get(&self, screen: &Monitor) -> Option<Geometry> {
        self.entries
            .lock()
            .unwrap()
            .as_ref()?
            .monitors
            .get(&monitor_key(screen))
            .copied()
    }

    pub(super) fn place_for_show(&self, window: &WebviewWindow, anchor: Option<(i32, i32)>) -> bool {
        let changed = self.place(window, anchor, false);
        if changed {
            // 跨屏时 WM_DPICHANGED 可能调整尺寸，显示前校正目标屏的边界。
            self.place(window, anchor, false);
        }
        changed
    }

    pub(super) fn place(
        &self,
        window: &WebviewWindow,
        anchor: Option<(i32, i32)>,
        reset: bool,
    ) -> bool {
        let Some(screen) = anchor
            .and_then(|(x, y)| window.monitor_from_point(x.into(), y.into()).ok().flatten())
            .or_else(|| window.current_monitor().ok().flatten())
            .or_else(|| window.primary_monitor().ok().flatten())
        else {
            return false;
        };
        let saved = self.get(&screen);
        let (columns, rows) = if reset {
            DEFAULT_GRID
        } else {
            saved.map_or(DEFAULT_GRID, |value| (value.columns, value.rows))
        };
        let (w, h) = dimensions(&screen, columns, rows);
        let area = screen.work_area();
        let (x, y) = saved.map_or_else(
            || {
                (
                    (area.size.width - w) as i32 / 2,
                    (area.size.height - h) as i32 / 2,
                )
            },
            |value| {
                (
                    scaled(value.x, screen.scale_factor()),
                    scaled(value.y, screen.scale_factor()),
                )
            },
        );
        place(window, &screen, x, y, w, h)
    }

    /// Snap the current physical bounds on the UI thread. Persist the result separately.
    pub(super) fn settle(
        &self,
        window: &WebviewWindow,
        snap: bool,
    ) -> Option<impl FnOnce(&Self, u64) + use<>> {
        let screen = window.current_monitor().ok()??;
        let pos = window.outer_position().ok()?;
        let size = window.inner_size().ok()?;
        let scale = screen.scale_factor();
        let area = screen.work_area();
        let x = pos.x - area.position.x;
        let y = pos.y - area.position.y;
        let preferred = self
            .get(&screen)
            .map_or(DEFAULT_GRID, |g| (g.columns, g.rows));
        let mut columns = nearest_cells(size.width, scale).max(MIN_GRID.0);
        let mut rows = nearest_cells(size.height, scale).max(MIN_GRID.1);
        let (w, h) = dimensions(&screen, columns, rows);
        let clamped = clamp(&screen, x, y, w, h);
        if snap && (pos.x, pos.y, size.width, size.height) != (clamped.0, clamped.1, w, h) {
            place(window, &screen, x, y, w, h);
        }
        let available = dimensions(&screen, u32::MAX, u32::MAX);
        if w == available.0 && w < logical_pixels(preferred.0, scale) {
            columns = preferred.0;
        }
        if h == available.1 && h < logical_pixels(preferred.1, scale) {
            rows = preferred.1;
        }
        let key = monitor_key(&screen);
        let geometry = Geometry {
            x: scaled(clamped.0 - area.position.x, 1.0 / scale),
            y: scaled(clamped.1 - area.position.y, 1.0 / scale),
            columns,
            rows,
        };
        Some(move |store: &Self, revision| store.save(key, geometry, revision))
    }

    fn save(&self, key: String, geometry: Geometry, revision: u64) {
        let mut saved = self.saved_revisions.lock().unwrap();
        if saved.get(&key).is_some_and(|prior| *prior >= revision) {
            return;
        }
        saved.insert(key.clone(), revision);
        let mut next = self.entries.lock().unwrap().clone().unwrap_or_default();
        let viewport = *self.viewport.lock().unwrap();
        if next.monitors.get(&key) == Some(&geometry) && viewport == next.last_viewport {
            return;
        }
        next.monitors.insert(key, geometry);
        next.last_viewport = viewport.or(next.last_viewport);
        match super::store::write_json(&self.path, &next) {
            Ok(()) => *self.entries.lock().unwrap() = Some(next),
            Err(error) => tracing::warn!(%error, "quick panel window position save failed"),
        }
    }
}

fn monitor_key(screen: &Monitor) -> String {
    screen
        .name()
        .cloned()
        .unwrap_or_else(|| format!("{},{}", screen.position().x, screen.position().y))
}

fn scaled(value: i32, scale: f64) -> i32 {
    (f64::from(value) * scale).round() as i32
}

fn logical_pixels(cells: u32, scale: f64) -> u32 {
    (f64::from(cells.saturating_mul(CELL).saturating_add(PADDING)) * scale).round() as u32
}

fn nearest_cells(physical: u32, scale: f64) -> u32 {
    ((f64::from(physical) / scale - f64::from(PADDING)) / f64::from(CELL)).round() as u32
}

fn dimensions(screen: &Monitor, columns: u32, rows: u32) -> (u32, u32) {
    let area = screen.work_area();
    let scale = screen.scale_factor();
    let fit = |cells: u32, available: u32| {
        let max_cells =
            ((f64::from(available) / scale - f64::from(PADDING)) / f64::from(CELL)).floor() as u32;
        logical_pixels(cells.min(max_cells.max(1)), scale).min(available)
    };
    (fit(columns, area.size.width), fit(rows, area.size.height))
}

fn clamp(screen: &Monitor, x: i32, y: i32, w: u32, h: u32) -> (i32, i32) {
    let area = screen.work_area();
    (
        area.position.x + x.clamp(0, area.size.width.saturating_sub(w) as i32),
        area.position.y + y.clamp(0, area.size.height.saturating_sub(h) as i32),
    )
}

fn place(window: &WebviewWindow, screen: &Monitor, x: i32, y: i32, w: u32, h: u32) -> bool {
    let (x, y) = clamp(screen, x, y, w, h);
    let Ok(hwnd) = window.hwnd() else {
        return false;
    };
    let hwnd = HWND(hwnd.0 as _);
    let mut current = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut current) }.is_ok()
        && (
            current.left,
            current.top,
            current.right - current.left,
            current.bottom - current.top,
        ) == (x, y, w as i32, h as i32)
    {
        return false;
    }
    let result = unsafe {
        SetWindowPos(
            hwnd,
            None,
            x,
            y,
            w as i32,
            h as i32,
            SWP_NOACTIVATE | SWP_NOZORDER,
        )
    };
    if let Err(error) = result {
        tracing::debug!(%error, "quick panel placement failed");
        return false;
    }
    true
}

pub(super) fn is_dragging_window(window: &WebviewWindow) -> bool {
    let Ok(hwnd) = window.hwnd() else {
        return false;
    };
    let mut state = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetGUIThreadInfo(0, &mut state) }.is_ok()
        && state.flags.contains(GUI_INMOVESIZE)
        && state.hwndMoveSize.0 == hwnd.0 as _
}

pub(super) fn source_anchor() -> Option<(i32, i32)> {
    use windows::Win32::{
        Foundation::{POINT, RECT},
        UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow, GetWindowRect},
    };
    let mut bounds = RECT::default();
    if unsafe { GetWindowRect(GetForegroundWindow(), &mut bounds) }.is_ok() {
        return Some((
            bounds.left + (bounds.right - bounds.left) / 2,
            bounds.top + (bounds.bottom - bounds.top) / 2,
        ));
    }
    let mut cursor = POINT::default();
    unsafe { GetCursorPos(&mut cursor) }.ok()?;
    Some((cursor.x, cursor.y))
}
