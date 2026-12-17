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

use super::usage::Density;

// Keep in step with the panel CSS, whose root sets the same numbers for each
// tier, and with density.js. A test compares them. The saved board size counts
// the grid's cells; the frame around the grid is measured apart from them.
// One size serves every monitor: the window centers on the one it opens on.
const PADDING: u32 = 32;
/// The grid a window opens with, and the smallest one it keeps.
const DEFAULT_GRID: (u32, u32) = (10, 7);
const MIN_GRID: (u32, u32) = (5, 3);
/// The toolbar stays compact at every tier.
const TOOLBAR: u32 = 56;

/// What a window is measured in, in DIP: the cell, and the frame around the grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Metrics {
    cell: u32,
    /// The toolbar row above the grid.
    toolbar: u32,
    /// The dock row below it.
    dock: u32,
    /// The sidebar column beside it.
    sidebar: u32,
}

/// How positions were saved before the tiers: the sidebar and the toolbar and
/// dock rows were counted as cells too, and every cell was 64.
const LEGACY: Metrics = Metrics {
    cell: 64,
    toolbar: 0,
    dock: 0,
    sidebar: 0,
};

impl Metrics {
    pub(super) const fn for_density(density: Density) -> Self {
        match density {
            Density::Small => Self {
                cell: 64,
                toolbar: TOOLBAR,
                dock: 56,
                sidebar: 192,
            },
            Density::Medium => Self {
                cell: 76,
                toolbar: TOOLBAR,
                dock: 60,
                sidebar: 208,
            },
            Density::Large => Self {
                cell: 88,
                toolbar: TOOLBAR,
                dock: 68,
                sidebar: 216,
            },
        }
    }

    /// How to read cells saved at `cell`. A size this build does not draw, from
    /// a later one, is read with the frame of the smallest tier.
    const fn for_saved_cell(cell: u32) -> Self {
        match cell {
            64 => Self::for_density(Density::Small),
            76 => Self::for_density(Density::Medium),
            88 => Self::for_density(Density::Large),
            cell => Self {
                cell,
                toolbar: TOOLBAR,
                dock: 56,
                sidebar: 192,
            },
        }
    }
}

/// The window's size in DIP for a grid of `cells`, beside or between `frame`
/// of other parts and the padding.
fn extent(cells: u32, metrics: Metrics, frame: u32) -> f64 {
    f64::from(
        cells
            .saturating_mul(metrics.cell)
            .saturating_add(frame)
            .saturating_add(PADDING),
    )
}

/// The cells of `metrics` that come nearest to a window `dip` wide or tall.
fn nearest(dip: f64, metrics: Metrics, frame: u32) -> u32 {
    ((dip - f64::from(frame.saturating_add(PADDING))) / f64::from(metrics.cell))
        .round()
        .max(1.0) as u32
}

pub(super) fn default_size(metrics: Metrics) -> (f64, f64) {
    (
        extent(DEFAULT_GRID.0, metrics, metrics.sidebar),
        extent(DEFAULT_GRID.1, metrics, metrics.toolbar + metrics.dock),
    )
}

/// The board's cells. One size is saved for every monitor: the window centers
/// on whichever one it opens on, and never keeps a position.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct GridSize {
    columns: u32,
    rows: u32,
}

impl GridSize {
    /// The same board, its cells counted in `to` instead of `from`.
    fn recarried(self, from: Metrics, to: Metrics) -> Self {
        Self {
            columns: nearest(extent(self.columns, from, from.sidebar), to, to.sidebar),
            rows: nearest(
                extent(self.rows, from, from.toolbar + from.dock),
                to,
                to.toolbar + to.dock,
            ),
        }
    }
}

impl Default for GridSize {
    fn default() -> Self {
        Self {
            columns: DEFAULT_GRID.0,
            rows: DEFAULT_GRID.1,
        }
    }
}

/// The part of the grid a viewport showed, in cells of another size. It starts
/// at the same cell, and covers as many as fit where it did.
fn viewport_recarried(rect: Rect, from: Metrics, to: Metrics) -> Rect {
    let ratio = f64::from(from.cell) / f64::from(to.cell);
    let round = |cells: u32| (f64::from(cells) * ratio).round() as u32;
    let floor = |cells: u32| ((f64::from(cells) * ratio).floor() as u32).max(1);
    Rect {
        x: round(rect.x),
        y: round(rect.y),
        w: floor(rect.w),
        h: floor(rect.h),
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct WindowPreferences {
    /// Required, so that an older format — per-monitor geometry, then a bare
    /// map of monitors — fails here and is read by `parse_preferences` instead.
    size: GridSize,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_viewport: Option<Rect>,
    /// The cell the cells were counted in. A file without it predates the
    /// tiers, which counted the frame as cells too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cell: Option<u32>,
}

impl WindowPreferences {
    /// Adopt `to`'s cell. A file without `cell` predates the tiers, which
    /// counted the frame as cells too: its size is recarried once, on the
    /// first read. After that the cell count is kept and only the tier it is
    /// counted in moves, so the board reads identically at every density
    /// (0.31.17).
    fn recount(&mut self, to: Metrics) {
        if self.cell == Some(to.cell) {
            return;
        }
        let from = self.cell.map_or(LEGACY, Metrics::for_saved_cell);
        if self.cell.is_none() {
            // Legacy file: the frame was counted as cells; recarries once.
            self.size = self.size.recarried(from, to);
            self.last_viewport = self
                .last_viewport
                .map(|viewport| viewport_recarried(viewport, from, to));
        }
        self.cell = Some(to.cell);
    }
}

pub(super) struct Positions {
    path: PathBuf,
    /// What is saved, counted in the cells of `metrics`.
    entries: Mutex<Option<WindowPreferences>>,
    metrics: Mutex<Metrics>,
    viewport: Mutex<Option<Rect>>,
    saved_revision: Mutex<u64>,
}

impl Positions {
    pub(super) fn new(path: PathBuf) -> Self {
        Self {
            path,
            entries: Mutex::new(None),
            metrics: Mutex::new(Metrics::for_density(Density::default())),
            viewport: Mutex::new(None),
            saved_revision: Mutex::new(0),
        }
    }

    /// Read what is saved, counted in the cells of `density`. Safe to call for
    /// every tier in turn.
    pub(super) fn load(&self, density: Density) {
        *self.metrics.lock().unwrap() = Metrics::for_density(density);
        // Reading here counts whatever is saved in these cells.
        let _saved = self.preferences();
    }

    /// The tier changed: the cells stay the same count and the window follows
    /// the tier's cell size, so the board reads identically at every density
    /// (0.31.17). The viewport keeps its cell count too.
    pub(super) fn retier(&self, density: Density) {
        let to = Metrics::for_density(density);
        let mut metrics = self.metrics.lock().unwrap();
        let mut entries = self.entries.lock().unwrap();
        if let Some(preferences) = entries.as_mut() {
            // Keep the saved cell count; only the tier it is counted in moves.
            preferences.recount(to);
        }
        drop(entries);
        let mut viewport = self.viewport.lock().unwrap();
        *viewport = viewport.map(|rect| Rect {x: rect.x, y: rect.y, w: rect.w, h: rect.h});
        drop(viewport);
        *metrics = to;
    }

    /// The saved positions, read if this is the first time and counted in the
    /// cells in force. Take no other lock of this struct while holding it.
    fn preferences(&self) -> std::sync::MutexGuard<'_, Option<WindowPreferences>> {
        let metrics = *self.metrics.lock().unwrap();
        let mut entries = self.entries.lock().unwrap();
        entries.get_or_insert_with(|| self.read()).recount(metrics);
        entries
    }

    fn read(&self) -> WindowPreferences {
        std::fs::read(&self.path)
            .ok()
            .and_then(|data| parse_preferences(&data))
            .unwrap_or_default()
    }

    pub(super) fn note_viewport(&self, rect: Rect) {
        if rect.w > 0 && rect.h > 0 {
            *self.viewport.lock().unwrap() = Some(rect);
        }
    }

    pub(super) fn last_viewport(&self) -> Rect {
        let preferences = self.preferences();
        let current = *self.viewport.lock().unwrap();
        current
            .or_else(|| preferences.as_ref()?.last_viewport)
            .unwrap_or(Rect {
                x: 0,
                y: 0,
                w: DEFAULT_GRID.0,
                h: DEFAULT_GRID.1,
            })
    }

    /// The saved board size, in force on every monitor.
    fn size(&self) -> GridSize {
        self.preferences()
            .as_ref()
            .map_or_else(GridSize::default, |preferences| preferences.size)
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

    /// 重置面板尺寸并保持留在当前显示器。`reset` 用默认网格；密度切换传 false
    /// 以保留用户保存的格数，只让窗口跟随新档位的 cell 尺寸（0.31.17）。
    pub(super) fn reset_size(&self, window: &WebviewWindow, reset: bool) -> bool {
        let screen = window
            .hwnd()
            .ok()
            .and_then(|hwnd| monitor_for_hwnd(HWND(hwnd.0 as _)).ok())
            .or_else(|| resolve_target_monitor(TargetMonitorPolicy::CursorFirst, None).ok());
        let Some(screen) = screen else {
            return false;
        };
        self.place_on_monitor(window, &screen, reset)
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
        let metrics = *self.metrics.lock().unwrap();
        let saved = self.size();
        let (x, y, w, h) = compute_target_bounds(screen, saved, reset, metrics);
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
        let metrics = *self.metrics.lock().unwrap();
        let saved = self.size();
        let preferred = (saved.columns, saved.rows);
        let (snapped_bounds, size) = settle_geometry(&screen, rect, preferred, metrics);
        if snap && (rect.left, rect.top, rect.width(), rect.height()) != snapped_bounds {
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
        Some(move |store: &Self, revision| store.save(size, revision))
    }

    fn save(&self, size: GridSize, revision: u64) {
        let mut saved = self.saved_revision.lock().unwrap();
        if *saved >= revision {
            return;
        }
        *saved = revision;
        let mut next = self.preferences().clone().unwrap_or_default();
        let viewport = *self.viewport.lock().unwrap();
        if next.size == size && viewport == next.last_viewport {
            return;
        }
        next.size = size;
        next.last_viewport = viewport.or(next.last_viewport);
        match super::store::write_json(&self.path, &next) {
            Ok(()) => *self.entries.lock().unwrap() = Some(next),
            Err(error) => tracing::warn!(%error, "quick panel window position save failed"),
        }
    }
}

/// A board as the builds before this one saved it: position and cells per
/// monitor. The position is gone; the cells survive only when every monitor
/// agreed on them.
#[derive(Deserialize)]
struct PerMonitorGeometry {
    columns: u32,
    rows: u32,
}

fn parse_preferences(data: &[u8]) -> Option<WindowPreferences> {
    let saved: SavedFile = serde_json::from_slice(data).ok()?;
    match (saved.size, saved.monitors) {
        // The current format: one size for every monitor.
        (Some(size), _) => Some(WindowPreferences {
            size,
            last_viewport: saved.last_viewport,
            cell: saved.cell,
        }),
        // 0.30.4–0.30.10: per-monitor positions and cells.
        (None, Some(monitors)) => Some(WindowPreferences {
            size: shared_size(&monitors),
            last_viewport: saved.last_viewport,
            cell: saved.cell,
        }),
        // The oldest format: a bare map of monitors, from before the tiers.
        (None, None) => {
            let monitors = serde_json::from_slice(data).ok()?;
            Some(WindowPreferences {
                size: shared_size(&monitors),
                last_viewport: None,
                cell: None,
            })
        }
    }
}

#[derive(Deserialize)]
struct SavedFile {
    size: Option<GridSize>,
    monitors: Option<HashMap<String, PerMonitorGeometry>>,
    last_viewport: Option<Rect>,
    #[serde(default)]
    cell: Option<u32>,
}

/// The size every monitor agreed on, if they did; otherwise the default. The
/// old sizes were saved beside per-monitor positions, which the board no
/// longer keeps, so a disagreement has nothing to settle on.
fn shared_size(monitors: &HashMap<String, PerMonitorGeometry>) -> GridSize {
    let mut sizes = monitors.values().map(|geometry| (geometry.columns, geometry.rows));
    if let Some(first) = sizes.next() {
        if sizes.all(|size| size == first) {
            return GridSize {
                columns: first.0,
                rows: first.1,
            };
        }
    }
    GridSize::default()
}

fn logical_pixels(logical: f64, dpi_val: u32) -> u32 {
    dpi::logical_to_physical(logical, dpi_val).max(0) as u32
}

/// The window's size on `screen` for a grid of `columns` by `rows`, never past the work area.
fn dimensions(screen: &MonitorSnapshot, metrics: Metrics, columns: u32, rows: u32) -> (u32, u32) {
    let area = screen.work_area;
    let fit = |cells: u32, frame: u32, available: u32| {
        let logical_avail = dpi::physical_to_logical(f64::from(available), screen.dpi);
        let most = ((logical_avail - f64::from(frame.saturating_add(PADDING)))
            / f64::from(metrics.cell))
        .floor()
        .max(1.0) as u32;
        logical_pixels(extent(cells.min(most), metrics, frame), screen.dpi).min(available)
    };
    (
        fit(columns, metrics.sidebar, area.width_u32()),
        fit(rows, metrics.toolbar + metrics.dock, area.height_u32()),
    )
}

/// Where the window sits in the height the work area leaves around it: the
/// middle, and a little under. A window centred in the work area sits above
/// the middle of the screen by half the taskbar, which reads as too high.
const HEIGHT_SHARE: f64 = 0.56;

/// Across the middle of the work area of `screen` and a little under its
/// middle down, sized to `saved`'s cells — the default ones when `reset` — and
/// never past the work area: a window with little room under it goes down by
/// as little, and one that fills the height stays at the top.
fn compute_target_bounds(
    screen: &MonitorSnapshot,
    saved: GridSize,
    reset: bool,
    metrics: Metrics,
) -> (i32, i32, i32, i32) {
    let (columns, rows) = if reset {
        DEFAULT_GRID
    } else {
        (saved.columns.max(MIN_GRID.0), saved.rows.max(MIN_GRID.1))
    };
    let (w, h) = dimensions(screen, metrics, columns, rows);
    let area = screen.work_area;
    let (x, y) = area.clamp_origin(
        area.left.saturating_add((area.width_u32().saturating_sub(w)) as i32 / 2),
        sits_low(area.top, area.height_u32(), h),
        w as i32,
        h as i32,
    );
    (x, y, w as i32, h as i32)
}

/// The top of a window `height` tall in a work area `extent` high from `top`:
/// a little under its middle, by a share of the height left free.
fn sits_low(top: i32, extent: u32, height: u32) -> i32 {
    let free = i64::from(extent) - i64::from(height);
    (i64::from(top) + (f64::from(free.max(0) as u32) * HEIGHT_SHARE).round() as i64) as i32
}

/// Where the window ends up: the nearest whole cells of `metrics`, inside the
/// work area. A window clamped to the screen keeps the cells it was saved with,
/// so that it does not lose them for good.
fn settle_geometry(
    screen: &MonitorSnapshot,
    rect: PhysicalRect,
    preferred: (u32, u32),
    metrics: Metrics,
) -> ((i32, i32, i32, i32), GridSize) {
    let area = screen.work_area;
    let frame = metrics.toolbar + metrics.dock;
    let mut columns = nearest(
        dpi::physical_to_logical(f64::from(rect.width_u32()), screen.dpi),
        metrics,
        metrics.sidebar,
    )
    .max(MIN_GRID.0);
    let mut rows = nearest(
        dpi::physical_to_logical(f64::from(rect.height_u32()), screen.dpi),
        metrics,
        frame,
    )
    .max(MIN_GRID.1);
    let (w, h) = dimensions(screen, metrics, columns, rows);
    let (clamped_x, clamped_y) = area.clamp_origin(rect.left, rect.top, w as i32, h as i32);
    let available = dimensions(screen, metrics, u32::MAX, u32::MAX);
    if w == available.0
        && w < logical_pixels(extent(preferred.0, metrics, metrics.sidebar), screen.dpi)
    {
        columns = preferred.0;
    }
    if h == available.1 && h < logical_pixels(extent(preferred.1, metrics, frame), screen.dpi) {
        rows = preferred.1;
    }
    (
        (clamped_x, clamped_y, w as i32, h as i32),
        GridSize { columns, rows },
    )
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

    const SMALL: Metrics = Metrics::for_density(Density::Small);
    const MEDIUM: Metrics = Metrics::for_density(Density::Medium);
    const LARGE: Metrics = Metrics::for_density(Density::Large);
    const TIERS: [Metrics; 3] = [SMALL, MEDIUM, LARGE];

    fn monitor(
        name: &str,
        left: i32,
        top: i32,
        width: i32,
        height: i32,
        dpi_val: u32,
    ) -> MonitorSnapshot {
        let rect = PhysicalRect::new(left, top, left + width, top + height);
        MonitorSnapshot {
            device_name: Some(name.to_owned()),
            monitor: rect,
            work_area: rect,
            dpi: dpi_val,
            is_primary: left == 0 && top == 0,
        }
    }

    fn size(columns: u32, rows: u32) -> GridSize {
        GridSize { columns, rows }
    }

    /// Read a file of saved preferences as the panel does for `density`.
    fn read(path: &std::path::Path, density: Density) -> WindowPreferences {
        let positions = Positions::new(path.to_path_buf());
        positions.load(density);
        positions.preferences().clone().unwrap()
    }

    #[test]
    fn every_tier_opens_a_little_low_and_settles_without_drift() {
        let screens = [
            (r"\\.\DISPLAY1", 0, 0, 2560, 1400, 96),
            (r"\\.\DISPLAY2", 2560, 0, 2560, 1400, 120),
            (r"\\.\DISPLAY3", -2560, 0, 2560, 1400, 144),
            (r"\\.\DISPLAY4", 2560, -109, 3072, 1840, 192),
        ];
        for metrics in TIERS {
            for (name, left, top, mw, mh, dpi_val) in screens {
                let screen = monitor(name, left, top, mw, mh, dpi_val);
                let (x, y, w, h) = compute_target_bounds(&screen, GridSize::default(), false, metrics);
                let scale = f64::from(dpi_val) / f64::from(dpi::DEFAULT_DPI);
                let expected = (
                    extent(DEFAULT_GRID.0, metrics, metrics.sidebar) * scale,
                    extent(DEFAULT_GRID.1, metrics, metrics.toolbar + metrics.dock) * scale,
                );
                // The conversion to physical pixels truncates.
                assert!(
                    (f64::from(w) - expected.0).abs() < 1.0,
                    "{metrics:?} dpi={dpi_val}: {w}"
                );
                assert!(
                    (f64::from(h) - expected.1).abs() < 1.0,
                    "{metrics:?} dpi={dpi_val}: {h}"
                );
                // 横向居中、纵向略低于正中：唤起位置不记忆，每次都落到同一处
                assert_eq!(x, left + (mw - w) / 2, "{metrics:?} dpi={dpi_val}");
                assert_eq!(y, sits_low(top, mh as u32, h as u32), "{metrics:?} dpi={dpi_val}");
                assert!(x >= screen.work_area.left && x + w <= screen.work_area.right);
                assert!(y >= screen.work_area.top && y + h <= screen.work_area.bottom);

                // settle 往返应保持尺寸与格子数完全一致，不产生二次抖动
                let rect = PhysicalRect::new(x, y, x + w, y + h);
                let (snapped, saved) = settle_geometry(&screen, rect, DEFAULT_GRID, metrics);
                assert_eq!(snapped, (x, y, w, h), "{metrics:?} dpi={dpi_val}");
                assert_eq!(
                    (saved.columns, saved.rows),
                    DEFAULT_GRID,
                    "{metrics:?} dpi={dpi_val}"
                );

                // 用结算出的格数再次定位，应稳定回到同样的位置
                let restored = compute_target_bounds(&screen, saved, false, metrics);
                assert_eq!(restored, (x, y, w, h), "{metrics:?} dpi={dpi_val}");
            }
        }
    }

    #[test]
    fn a_window_goes_down_by_as_little_as_it_has_room_and_never_past_the_work_area() {
        // A monitor above and left of the origin, so that a top that is not zero is reckoned with.
        let screen = monitor(r"\\.\DISPLAY1", -1920, -200, 1920, 1040, 96);
        let area = screen.work_area;
        let mut previous = None;
        for rows in [MIN_GRID.1, 6, DEFAULT_GRID.1, 10, 11, 12, 13, 14, 40, u32::MAX] {
            let (_, y, w, h) = compute_target_bounds(&screen, size(14, rows), false, SMALL);
            assert!(w > 0 && h > 0, "rows={rows}");
            assert!(y >= area.top && y + h <= area.bottom, "rows={rows}");
            let middle = area.top + (area.height_u32() as i32 - h) / 2;
            let down = y - middle;
            // A little under the middle: never above it, and never by more than a tenth of the
            // room the work area leaves, whatever was saved.
            let room = i64::from(area.height_u32()) - i64::from(h);
            assert!(down >= 0 && i64::from(down) <= room / 10 + 1, "rows={rows}: {down}");
            // The less room is left under it, the less it goes down.
            if let Some(before) = previous {
                assert!(down <= before, "rows={rows}: {down} after {before}");
            }
            previous = Some(down);
        }
        // As tall as the work area: nothing left under it, and it does not move down at all.
        let (_, y, _, h) = compute_target_bounds(&screen, size(14, u32::MAX), false, SMALL);
        assert_eq!((h, y), (area.height_u32() as i32, area.top));
    }

    #[test]
    fn the_toolbar_stays_compact_while_the_grid_grows() {
        // Ten by seven cells: the panel's first size, with a toolbar and a dock 16 DIP more compact.
        assert_eq!(
            (
                extent(10, SMALL, SMALL.sidebar),
                extent(7, SMALL, SMALL.toolbar + SMALL.dock)
            ),
            (864.0, 592.0)
        );
        let across = |m: Metrics| extent(10, m, m.sidebar);
        let down = |m: Metrics| extent(7, m, m.toolbar + m.dock);
        assert_eq!(
            (across(LARGE) - across(SMALL), down(LARGE) - down(SMALL)),
            (264.0, 180.0)
        );
        // The cells are 240 of that across and 168 down. The frame adds 24: the sidebar widens,
        // and so does the dock, by 12. The toolbar does not move.
        assert_eq!(f64::from(10 * (LARGE.cell - SMALL.cell)), 240.0);
        assert_eq!(f64::from(LARGE.sidebar - SMALL.sidebar), 24.0);
        assert_eq!(f64::from(LARGE.dock - SMALL.dock), 12.0);
        assert_eq!(LARGE.toolbar, SMALL.toolbar);
        for metrics in TIERS {
            // A card's art (9/16 of a cell) fits the dock with room to spare, even enlarged on hover.
            assert!(
                f64::from(metrics.dock - 8) >= f64::from(metrics.cell) * 0.5625 * 1.08,
                "{metrics:?}"
            );
        }
    }

    #[test]
    fn the_saved_size_sits_alike_on_every_monitor() {
        let saved = size(12, 9);
        for (left, top, mw, mh, dpi_val) in
            [(0, 0, 2560, 1400, 96), (2560, 0, 2560, 1400, 120), (-1920, 0, 1920, 1040, 144)]
        {
            let screen = monitor(r"\\.\DISPLAY1", left, top, mw, mh, dpi_val);
            let (x, y, w, h) = compute_target_bounds(&screen, saved, false, SMALL);
            assert_eq!(x, left + (mw - w) / 2, "dpi={dpi_val}");
            assert_eq!(y, sits_low(top, mh as u32, h as u32), "dpi={dpi_val}");
            assert!(x >= screen.work_area.left && x + w <= screen.work_area.right);
            assert!(y >= screen.work_area.top && y + h <= screen.work_area.bottom);
        }
    }

    #[test]
    fn reset_restores_default_grid_and_clamps_undersized_saved_cells() {
        let screen = monitor(r"\\.\DISPLAY1", 0, 0, 2560, 1400, 144);
        let (_, _, min_w, min_h) = compute_target_bounds(&screen, size(2, 1), false, SMALL);
        let physical = |dip: f64| logical_pixels(dip, 144) as i32;
        assert_eq!(
            (min_w, min_h),
            (
                physical(extent(MIN_GRID.0, SMALL, SMALL.sidebar)),
                physical(extent(MIN_GRID.1, SMALL, SMALL.toolbar + SMALL.dock)),
            )
        );
        let (rx, ry, def_w, def_h) = compute_target_bounds(&screen, size(2, 1), true, SMALL);
        assert_eq!(
            (def_w, def_h),
            (
                physical(extent(DEFAULT_GRID.0, SMALL, SMALL.sidebar)),
                physical(extent(DEFAULT_GRID.1, SMALL, SMALL.toolbar + SMALL.dock)),
            )
        );
        assert_eq!(rx, (2560 - def_w) / 2);
        assert_eq!(ry, sits_low(0, 1400, def_h as u32));
    }

    #[test]
    fn per_monitor_files_migrate_to_one_shared_size() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("windows.json");
        // 0.30.4–0.30.10 保存过按屏的位置与格数。各屏格数一致时保留，位置丢弃。
        std::fs::write(
            &path,
            br#"{
            "cell": 64,
            "monitors": {
                "\\\\.\\DISPLAY1": {"x": 120, "y": 80, "columns": 12, "rows": 8},
                "-1920,0": {"x": 40, "y": 60, "columns": 12, "rows": 8}
            },
            "last_viewport": {"x": 0, "y": 0, "w": 10, "h": 7}
        }"#,
        )
        .unwrap();
        let preferences = read(&path, Density::Small);
        assert_eq!(preferences.cell, Some(64));
        assert_eq!(preferences.size, size(12, 8));
        assert_eq!(
            preferences.last_viewport,
            Some(Rect {
                x: 0,
                y: 0,
                w: 10,
                h: 7
            })
        );

        // 各屏格数不一致（正是要修的问题）：没有可统一的大小，回到默认棋盘。
        std::fs::write(
            &path,
            br#"{
            "cell": 64,
            "monitors": {
                "\\\\.\\DISPLAY1": {"x": 120, "y": 80, "columns": 12, "rows": 8},
                "-1920,0": {"x": 40, "y": 60, "columns": 10, "rows": 7}
            }
        }"#,
        )
        .unwrap();
        let preferences = read(&path, Density::Small);
        assert_eq!(preferences.size, GridSize::default());
        assert!(preferences.last_viewport.is_none());
    }

    #[test]
    fn windows_json_from_before_the_tiers_opens_as_it_was() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("windows.json");
        // The oldest format: a bare map of monitors, from before the tiers.
        // It counted the sidebar, the toolbar and the dock as cells: a 13 × 9 window is 864 × 608.
        std::fs::write(
            &path,
            br#"{"\\\\.\\DISPLAY2": {"x": 10, "y": 20, "columns": 13, "rows": 9}}"#,
        )
        .unwrap();
        let preferences = read(&path, Density::Small);
        // Reading counts what is saved in the tier's cells, so the cell is known after.
        assert_eq!(preferences.cell, Some(64));
        assert_eq!(preferences.size, size(10, 7));
        assert!(preferences.last_viewport.is_none());

        // The 0.30.9–0.30.10 format: a per-monitor map beside a viewport. The
        // extent carries over; the position does not — the window centers.
        std::fs::write(
            &path,
            br#"{
            "monitors": {"\\\\.\\DISPLAY1": {"x": 120, "y": 80, "columns": 13, "rows": 9}},
            "last_viewport": {"x": 2, "y": 1, "w": 10, "h": 7}
        }"#,
        )
        .unwrap();
        let screen = monitor(r"\\.\DISPLAY1", 0, 0, 2560, 1400, 96);
        let (x, y, w, h) =
            compute_target_bounds(&screen, read(&path, Density::Small).size, false, SMALL);
        assert_eq!((w, h), (864, 592));
        assert_eq!(x, (2560 - w) / 2);
        assert_eq!(y, sits_low(0, 1400, h as u32));

        // Read at another tier, the same file keeps its extent there too.
        for (density, cells) in [(Density::Medium, (8, 6)), (Density::Large, (7, 5))] {
            let preferences = read(&path, density);
            assert_eq!(
                (preferences.size.columns, preferences.size.rows),
                cells,
                "{density:?}"
            );
            assert_eq!(preferences.cell, Some(Metrics::for_density(density).cell));
        }
        // What the viewport showed is carried the same way.
        let viewport = read(&path, Density::Medium).last_viewport.unwrap();
        assert_eq!(
            viewport,
            Rect {
                x: 2,
                y: 1,
                w: 8,
                h: 5
            }
        );
    }

    #[test]
    fn changing_the_tier_keeps_the_board_about_as_large() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("windows.json");
        crate::app::quick_panel::store::write_json(
            &path,
            &WindowPreferences {
                size: size(10, 7),
                last_viewport: Some(Rect {
                    x: 4,
                    y: 0,
                    w: 10,
                    h: 7,
                }),
                cell: Some(64),
            },
        )
        .unwrap();

        let positions = Positions::new(path.clone());
        positions.load(Density::Small);
        positions.note_viewport(Rect {
            x: 3,
            y: 2,
            w: 10,
            h: 7,
        });
        positions.retier(Density::Medium);
        // The cell count is kept at every tier; the window follows the tier's
        // cell, so the board reads identically (0.31.17).
        assert_eq!(positions.size(), size(10, 7));
        assert_eq!(
            positions.last_viewport(),
            Rect {
                x: 3,
                y: 2,
                w: 10,
                h: 7
            }
        );
        // What is saved now says which cell it is counted in.
        positions.save(size(10, 7), 1);
        let saved = read(&path, Density::Medium);
        assert_eq!(saved.cell, Some(76));
        assert_eq!(saved.size, size(10, 7));
        assert_eq!(
            saved.last_viewport,
            Some(Rect {
                x: 3,
                y: 2,
                w: 10,
                h: 7
            })
        );

        // Back again, the board has its own cells.
        positions.retier(Density::Small);
        assert_eq!(positions.size(), size(10, 7));
    }

    /// What a density switch measures, in the order it happens: retier first,
    /// then the window snaps to the new tier's cells and only then may
    /// anything be settled. Settling in between — the old rect measured in the
    /// new tier's cells — reads 6×8 as 7×9 at medium, and the drift is saved.
    /// The ordering lives in `quick_panel_set_density` / `quick_panel_reset_size`;
    /// these are the numbers that make it matter.
    #[test]
    fn settling_the_old_rect_in_the_new_cells_rewrites_the_count() {
        let screen = monitor(r"\\.\DISPLAY1", 0, 0, 2560, 1400, 96);
        // A 6×8 board at large: 776 × 860 DIP.
        let old_rect = PhysicalRect::new(
            0,
            0,
            extent(6, LARGE, LARGE.sidebar) as i32,
            extent(8, LARGE, LARGE.toolbar + LARGE.dock) as i32,
        );
        // The hazard: the old window measured in medium's cells.
        let (_, hazard) = settle_geometry(&screen, old_rect, (6, 8), MEDIUM);
        assert_eq!((hazard.columns, hazard.rows), (7, 9));

        // After the snap, the window is 6×8 in medium's cells; settling then
        // keeps the count.
        let (cols, rows) = dimensions(&screen, MEDIUM, 6, 8);
        let new_rect = PhysicalRect::new(0, 0, cols as i32, rows as i32);
        let (snapped, saved) = settle_geometry(&screen, new_rect, (6, 8), MEDIUM);
        assert_eq!(saved, size(6, 8));
        assert_eq!(snapped, (0, 0, cols as i32, rows as i32));
    }

    #[test]
    fn no_tier_change_moves_a_window_by_more_than_half_a_cell() {
        for from in TIERS {
            for to in TIERS {
                for columns in 5..=40 {
                    for rows in 3..=30 {
                        let before = size(columns, rows);
                        let after = before.recarried(from, to);
                        let across = extent(after.columns, to, to.sidebar)
                            - extent(before.columns, from, from.sidebar);
                        let down = extent(after.rows, to, to.toolbar + to.dock)
                            - extent(before.rows, from, from.toolbar + from.dock);
                        assert!(
                            across.abs() < f64::from(to.cell) / 2.0 + 1.0,
                            "{from:?} -> {to:?}: {before:?}"
                        );
                        assert!(
                            down.abs() < f64::from(to.cell) / 2.0 + 1.0,
                            "{from:?} -> {to:?}: {before:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cells_saved_at_a_size_this_build_does_not_draw_are_still_read() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("windows.json");
        std::fs::write(
            &path,
            br#"{
            "cell": 104,
            "size": {"columns": 7, "rows": 5},
            "last_viewport": {"x": 0, "y": 0, "w": 7, "h": 5}
        }"#,
        )
        .unwrap();
        let saved = read(&path, Density::Small).size;
        // A size saved at a cell this build does not draw keeps its cell count.
        assert_eq!((saved.columns, saved.rows), (7, 5));
    }

    /// A number the panel's CSS sets for `token` in the rule that begins with `block`, in px.
    fn css_px(css: &str, block: &str, token: &str) -> u32 {
        let start = css
            .find(block)
            .unwrap_or_else(|| panic!("{block} is in the CSS"));
        let end = start + css[start..].find('}').expect("the rule ends");
        let body = &css[start..end];
        let at = body
            .find(token)
            .unwrap_or_else(|| panic!("{token} is in {block}"))
            + token.len();
        let value = body[at..].trim_start();
        let end = value
            .find("px")
            .unwrap_or_else(|| panic!("{token} is in px"));
        value[..end]
            .parse()
            .unwrap_or_else(|_| panic!("{token} is a whole number of px"))
    }

    #[test]
    fn the_css_and_the_window_measure_each_tier_the_same() {
        let css = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/frontend/css/views/quick-panel.css"
        ));
        let space = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/frontend/css/tokens/space.css"
        ));
        for (density, block) in [
            (Density::Small, ":root {"),
            (Density::Medium, r#":root[data-density="medium"] {"#),
            (Density::Large, r#":root[data-density="large"] {"#),
        ] {
            let metrics = Metrics::for_density(density);
            assert_eq!(
                metrics.cell,
                css_px(css, block, "--qp-cell:"),
                "{density:?}"
            );
            assert_eq!(
                metrics.dock,
                css_px(css, block, "--qp-dock-h:"),
                "{density:?}"
            );
            assert_eq!(
                metrics.sidebar,
                css_px(css, block, "--qp-sidebar-width:"),
                "{density:?}"
            );
        }
        assert_eq!(TOOLBAR, css_px(css, ":root {", "--qp-toolbar-h:"));
        // The padding is the gutter on either side of the window.
        assert_eq!(PADDING, 2 * css_px(space, ":root {", "--space-lg:"));
    }
}
