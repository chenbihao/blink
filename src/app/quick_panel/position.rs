use blink_domain::quick_panel::Rect;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::PathBuf, sync::Mutex};
use tauri::WebviewWindow;
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{GUI_INMOVESIZE, GUITHREADINFO, GetGUIThreadInfo},
};

use crate::infra::platform::{
    dpi,
    window::{
        MonitorSnapshot, PhysicalRect, TargetMonitorPolicy, apply_window_geometry_for_dpi,
        cursor_pos_virtual, monitor_for_hwnd, resolve_target_monitor, window_rect,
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
        f64::from(logical_pixels(DEFAULT_GRID.0, dpi::DEFAULT_DPI)),
        f64::from(logical_pixels(DEFAULT_GRID.1, dpi::DEFAULT_DPI)),
    )
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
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
                .and_then(|data| parse_preferences(&data))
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

    fn get(&self, screen: &MonitorSnapshot) -> Option<Geometry> {
        self.entries
            .lock()
            .unwrap()
            .as_ref()?
            .monitors
            .get(&screen.monitor_key())
            .copied()
    }

    /// 显示前或预热期按 `CursorFirst`（对齐主窗/剪贴板策略）实时解析目标屏并执行跨 DPI 两步定位。
    pub(super) fn place_for_show(
        &self,
        window: &WebviewWindow,
        anchor: Option<(i32, i32)>,
    ) -> bool {
        let Ok(screen) = resolve_target_monitor(TargetMonitorPolicy::CursorFirst, anchor) else {
            return false;
        };
        self.place_on_monitor(window, &screen, false)
    }

    /// 重置面板为默认网格尺寸，保持留在面板当前所在显示器。
    pub(super) fn reset_size(&self, window: &WebviewWindow) -> bool {
        let screen = window
            .hwnd()
            .ok()
            .and_then(|hwnd| monitor_for_hwnd(HWND(hwnd.0 as _)).ok())
            .or_else(|| resolve_target_monitor(TargetMonitorPolicy::CursorFirst, None).ok());
        let Some(screen) = screen else {
            return false;
        };
        self.place_on_monitor(window, &screen, true)
    }

    fn place_on_monitor(
        &self,
        window: &WebviewWindow,
        screen: &MonitorSnapshot,
        reset: bool,
    ) -> bool {
        let Ok(hwnd) = window.hwnd() else {
            return false;
        };
        let hwnd = HWND(hwnd.0 as _);
        let saved = self.get(screen);
        let (x, y, w, h) = compute_target_bounds(screen, saved, reset);
        match apply_window_geometry_for_dpi(hwnd, x, y, w, h, screen.dpi, Some(screen.work_area)) {
            Ok(applied) => {
                tracing::debug!(
                    monitor = %screen.monitor_key(),
                    dpi = screen.dpi,
                    x = applied.rect.left,
                    y = applied.rect.top,
                    width = applied.rect.width(),
                    height = applied.rect.height(),
                    changed = applied.changed,
                    dpi_changed = applied.dpi_changed,
                    reset,
                    "quick panel placement applied"
                );
                applied.changed || applied.dpi_changed
            }
            Err(error) => {
                tracing::debug!(%error, monitor = %screen.monitor_key(), "quick panel placement failed");
                false
            }
        }
    }

    /// Snap the current physical bounds on the UI thread. Persist the result separately.
    pub(super) fn settle(
        &self,
        window: &WebviewWindow,
        snap: bool,
    ) -> Option<impl FnOnce(&Self, u64) + use<>> {
        let hwnd = HWND(window.hwnd().ok()?.0 as _);
        let screen = monitor_for_hwnd(hwnd).ok()?;
        let rect = window_rect(hwnd).ok()?;
        let preferred = self
            .get(&screen)
            .map_or(DEFAULT_GRID, |g| (g.columns, g.rows));
        let (snapped_bounds, geometry) = settle_geometry(&screen, rect, preferred);
        if snap
            && (rect.left, rect.top, rect.width(), rect.height()) != snapped_bounds
        {
            if let Err(error) = apply_window_geometry_for_dpi(
                hwnd,
                snapped_bounds.0,
                snapped_bounds.1,
                snapped_bounds.2,
                snapped_bounds.3,
                screen.dpi,
                Some(screen.work_area),
            ) {
                tracing::debug!(%error, monitor = %screen.monitor_key(), "quick panel settle snap failed");
            }
        }
        let key = screen.monitor_key();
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

fn parse_preferences(data: &[u8]) -> Option<WindowPreferences> {
    serde_json::from_slice(data).ok().or_else(|| {
        let monitors = serde_json::from_slice(data).ok()?;
        Some(WindowPreferences {
            monitors,
            last_viewport: None,
        })
    })
}

fn logical_pixels(cells: u32, dpi_val: u32) -> u32 {
    let logical = f64::from(cells.saturating_mul(CELL).saturating_add(PADDING));
    dpi::logical_to_physical(logical, dpi_val).max(0) as u32
}

fn nearest_cells(physical: u32, dpi_val: u32) -> u32 {
    let logical = dpi::physical_to_logical(f64::from(physical), dpi_val);
    ((logical - f64::from(PADDING)) / f64::from(CELL))
        .round()
        .max(0.0) as u32
}

fn dimensions(screen: &MonitorSnapshot, columns: u32, rows: u32) -> (u32, u32) {
    let area = screen.work_area;
    let fit = |cells: u32, available: u32| {
        let logical_avail = dpi::physical_to_logical(f64::from(available), screen.dpi);
        let max_cells = ((logical_avail - f64::from(PADDING)) / f64::from(CELL))
            .floor()
            .max(1.0) as u32;
        logical_pixels(cells.min(max_cells), screen.dpi).min(available)
    };
    (fit(columns, area.width_u32()), fit(rows, area.height_u32()))
}

fn compute_target_bounds(
    screen: &MonitorSnapshot,
    saved: Option<Geometry>,
    reset: bool,
) -> (i32, i32, i32, i32) {
    let (columns, rows) = if reset {
        DEFAULT_GRID
    } else {
        saved.map_or(DEFAULT_GRID, |value| {
            (value.columns.max(MIN_GRID.0), value.rows.max(MIN_GRID.1))
        })
    };
    let (w, h) = dimensions(screen, columns, rows);
    let area = screen.work_area;
    let (rel_x, rel_y) = saved.map_or_else(
        || {
            (
                (area.width_u32().saturating_sub(w)) as i32 / 2,
                (area.height_u32().saturating_sub(h)) as i32 / 2,
            )
        },
        |value| {
            (
                dpi::logical_to_physical(f64::from(value.x), screen.dpi),
                dpi::logical_to_physical(f64::from(value.y), screen.dpi),
            )
        },
    );
    let (x, y) = area.clamp_origin(
        area.left.saturating_add(rel_x),
        area.top.saturating_add(rel_y),
        w as i32,
        h as i32,
    );
    (x, y, w as i32, h as i32)
}

fn settle_geometry(
    screen: &MonitorSnapshot,
    rect: PhysicalRect,
    preferred: (u32, u32),
) -> ((i32, i32, i32, i32), Geometry) {
    let area = screen.work_area;
    let mut columns = nearest_cells(rect.width_u32(), screen.dpi).max(MIN_GRID.0);
    let mut rows = nearest_cells(rect.height_u32(), screen.dpi).max(MIN_GRID.1);
    let (w, h) = dimensions(screen, columns, rows);
    let (clamped_x, clamped_y) = area.clamp_origin(rect.left, rect.top, w as i32, h as i32);
    let available = dimensions(screen, u32::MAX, u32::MAX);
    if w == available.0 && w < logical_pixels(preferred.0, screen.dpi) {
        columns = preferred.0;
    }
    if h == available.1 && h < logical_pixels(preferred.1, screen.dpi) {
        rows = preferred.1;
    }
    let geometry = Geometry {
        x: dpi::physical_to_logical(f64::from(clamped_x - area.left), screen.dpi).round() as i32,
        y: dpi::physical_to_logical(f64::from(clamped_y - area.top), screen.dpi).round() as i32,
        columns,
        rows,
    };
    ((clamped_x, clamped_y, w as i32, h as i32), geometry)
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

/// 采集唤起瞬间的光标物理坐标（对齐主窗/剪贴板 `CursorFirst` 策略）。
///
/// 不再裸读 `GetForegroundWindow()` 矩形中心，避免点击副屏桌面空白处（`WorkerW`/`Progman`）
/// 或任务栏后锚点漂移回主屏。
pub(super) fn source_anchor() -> Option<(i32, i32)> {
    cursor_pos_virtual()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(name: &str, left: i32, top: i32, width: i32, height: i32, dpi_val: u32) -> MonitorSnapshot {
        let rect = PhysicalRect::new(left, top, left + width, top + height);
        MonitorSnapshot {
            device_name: Some(name.to_owned()),
            monitor: rect,
            work_area: rect,
            dpi: dpi_val,
            is_primary: left == 0 && top == 0,
        }
    }

    #[test]
    fn mixed_dpi_default_bounds_and_settle_round_trip_without_drift() {
        let cases = [
            (r"\\.\DISPLAY1", 0, 0, 2560, 1400, 96, 864, 608),
            (r"\\.\DISPLAY2", 2560, 0, 2560, 1400, 120, 1080, 760),
            (r"\\.\DISPLAY3", -2560, 0, 2560, 1400, 144, 1296, 912),
            (r"\\.\DISPLAY4", 2560, -109, 3072, 1840, 192, 1728, 1216),
        ];
        for (name, left, top, mw, mh, dpi_val, exp_w, exp_h) in cases {
            let screen = monitor(name, left, top, mw, mh, dpi_val);
            let (x, y, w, h) = compute_target_bounds(&screen, None, false);
            assert_eq!((w, h), (exp_w, exp_h), "dpi={dpi_val}");
            assert!(x >= screen.work_area.left && x + w <= screen.work_area.right);
            assert!(y >= screen.work_area.top && y + h <= screen.work_area.bottom);

            // settle 往返应保持尺寸与格子数完全一致，不产生二次抖动
            let rect = PhysicalRect::new(x, y, x + w, y + h);
            let (snapped, saved) = settle_geometry(&screen, rect, DEFAULT_GRID);
            assert_eq!(snapped, (x, y, w, h), "dpi={dpi_val}");
            assert_eq!((saved.columns, saved.rows), DEFAULT_GRID, "dpi={dpi_val}");

            // 使用保存的逻辑坐标恢复，应稳定回到原位
            let restored = compute_target_bounds(&screen, Some(saved), false);
            assert_eq!(restored.2, exp_w);
            assert_eq!(restored.3, exp_h);
            assert!((restored.0 - x).abs() <= 1, "dpi={dpi_val}");
            assert!((restored.1 - y).abs() <= 1, "dpi={dpi_val}");
        }
    }

    #[test]
    fn saved_position_on_negative_secondary_monitor_clamps_within_work_area() {
        let screen = monitor(r"\\.\DISPLAY2", -1920, 0, 1920, 1040, 120);
        // 越界保存坐标（如分辨率变小后）应被钳制在副屏工作区内
        let saved = Geometry {
            x: 1800,
            y: 900,
            columns: 13,
            rows: 9,
        };
        let (x, y, w, h) = compute_target_bounds(&screen, Some(saved), false);
        assert_eq!((w, h), (1080, 760));
        assert_eq!((x, y), (-1920 + (1920 - 1080), 1040 - 760));
    }

    #[test]
    fn existing_windows_json_monitor_keys_and_legacy_format_stay_compatible() {
        let modern = br#"{
            "monitors": {
                "\\\\.\\DISPLAY1": {"x": 120, "y": 80, "columns": 12, "rows": 8},
                "-1920,0": {"x": 40, "y": 60, "columns": 10, "rows": 7}
            },
            "last_viewport": {"x": 0, "y": 0, "w": 10, "h": 7}
        }"#;
        let prefs = parse_preferences(modern).expect("parse modern windows.json");
        let named = monitor(r"\\.\DISPLAY1", 0, 0, 1920, 1040, 96);
        assert_eq!(
            prefs.monitors.get(&named.monitor_key()),
            Some(&Geometry {
                x: 120,
                y: 80,
                columns: 12,
                rows: 8
            })
        );
        let fallback = MonitorSnapshot {
            device_name: None,
            monitor: PhysicalRect::new(-1920, 0, 0, 1080),
            work_area: PhysicalRect::new(-1920, 0, 0, 1040),
            dpi: 120,
            is_primary: false,
        };
        assert_eq!(
            prefs.monitors.get(&fallback.monitor_key()),
            Some(&Geometry {
                x: 40,
                y: 60,
                columns: 10,
                rows: 7
            })
        );

        let legacy = br#"{"\\\\.\\DISPLAY2": {"x": 10, "y": 20, "columns": 13, "rows": 9}}"#;
        let legacy_prefs = parse_preferences(legacy).expect("parse legacy windows.json");
        assert!(legacy_prefs.monitors.contains_key(r"\\.\DISPLAY2"));
        assert!(legacy_prefs.last_viewport.is_none());
    }

    #[test]
    fn reset_restores_default_grid_and_clamps_undersized_saved_cells() {
        let screen = monitor(r"\\.\DISPLAY1", 0, 0, 2560, 1400, 144);
        let malformed = Geometry {
            x: 100,
            y: 60,
            columns: 2,
            rows: 1,
        };
        let (_, _, min_w, min_h) = compute_target_bounds(&screen, Some(malformed), false);
        assert_eq!(
            (min_w, min_h),
            (
                logical_pixels(MIN_GRID.0, 144) as i32,
                logical_pixels(MIN_GRID.1, 144) as i32,
            )
        );
        let (rx, ry, def_w, def_h) = compute_target_bounds(&screen, Some(malformed), true);
        assert_eq!(
            (def_w, def_h),
            (
                logical_pixels(DEFAULT_GRID.0, 144) as i32,
                logical_pixels(DEFAULT_GRID.1, 144) as i32,
            )
        );
        assert_eq!((rx, ry), (150, 90));
    }
}
