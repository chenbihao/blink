//! StartMenuEngine:开始菜单应用搜索引擎(sync lane)。
//!
//! 持有应用索引缓存(从原 `cache.rs` 迁入为字段,见 0.2 设计 §2.4——数据结构不变,
//! 仅把所有者从模块全局换成引擎字段)。`start()` 启动后台预扫 + 定时增量刷新;
//! search 时对缓存做 fuzzy 打分 + top-relative 归一化(§2.3)。
//!
//! 所有文件 IO(scan_start_menu)都在 `spawn_blocking` 里跑,绝不阻塞 async runtime。
//!
//! 扫描范围见 `windows::shortcut_roots`:开始菜单(用户 / 系统)+ 桌面(用户 / 公共),
//! 同受 `scan_depth` 约束;桌面快捷方式与开始菜单条目同名的只保留开始菜单那条。
//!
//! 0.7.5 增量更新策略：
//! - 扫描范围内各目录(含子文件夹)mtime 无变化 → 直接用缓存
//! - 任一目录 mtime 有变化 → 增量扫描（遍历目录对比缓存，仅增删变化项）
//! - 连续 10 次增量后 → 强制执行一次全量扫描兜底
//! - 每 2 小时 → 后台静默全量刷新

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime};

use crate::config::StartMenuConfig;

use super::AppEntry;
use super::engine::{Lane, QueryContext, SearchAction, SearchEngine, SearchItem};
use super::scorer::normalize_top_relative;

/// 搜索结果上限(融合前每引擎各自截断)。
const ENGINE_LIMIT: usize = 50;
/// 定时检查间隔。
const CHECK_INTERVAL: Duration = Duration::from_secs(300); // 5 分钟
/// 连续增量次数后强制全量刷新。
const FORCE_FULL_AFTER_INCREMENTAL: u32 = 10;
/// 全量刷新间隔（2 小时）。
const FULL_REFRESH_INTERVAL: Duration = Duration::from_secs(7200);

/// 缓存条目（含文件元数据，用于增量对比）。
#[derive(Debug, Clone)]
struct CachedAppEntry {
    entry: AppEntry,
    path: String,
    mtime: SystemTime,
}

/// 缓存内容(应用索引 + 根目录 mtime 快照 + 增量状态)。
#[derive(Clone)]
struct CacheState {
    entries: Vec<AppEntry>,
    /// 带元数据的缓存条目（用于增量对比）。
    cached_entries: Vec<CachedAppEntry>,
    /// 上次扫描**前**记录的目录 mtime(扫描范围内全部目录,含子文件夹)。先取指纹再扫描:
    /// 期间发生的改变会让下一次检查再扫一遍,而不会漏掉。
    dir_mtimes: Vec<(std::path::PathBuf, Option<SystemTime>)>,
    /// 已连续增量次数。
    incremental_count: u32,
    /// 上次全量刷新时间。
    last_full_refresh: Option<Instant>,
}

#[derive(Clone)]
pub struct StartMenuEngine {
    cache: Arc<RwLock<CacheState>>,
    work: Arc<RwLock<ScanState>>,
    ready: Arc<tokio::sync::Notify>,
}
struct ScanState {
    config: StartMenuConfig,
    generation: u64,
    building: bool,
    force: bool,
}
impl StartMenuEngine {
    pub fn with_config(config: StartMenuConfig) -> Self {
        Self {
            cache: Arc::new(RwLock::new(CacheState {
                entries: Vec::new(),
                cached_entries: Vec::new(),
                dir_mtimes: Vec::new(),
                incremental_count: 0,
                last_full_refresh: None,
            })),
            work: Arc::new(RwLock::new(ScanState {
                config,
                generation: 0,
                building: false,
                force: true,
            })),
            ready: Arc::new(tokio::sync::Notify::new()),
        }
    }
    pub fn update_config(&self, config: StartMenuConfig) {
        let changed = {
            let mut state = self.work.write().unwrap();
            let changed = state.config.enabled != config.enabled
                || state.config.scan_depth != config.scan_depth
                || state.config.include_uwp != config.include_uwp;
            if changed {
                state.generation += 1;
                state.force = true;
            }
            state.config = config;
            changed
        };
        if changed {
            self.refresh();
        }
    }
    fn refresh(&self) {
        let (config, generation, force) = {
            let mut state = self.work.write().unwrap();
            if !state.config.enabled || state.building {
                return;
            }
            state.building = true;
            let force = state.force;
            state.force = false;
            (state.config.clone(), state.generation, force)
        };
        let engine = self.clone();
        tokio::spawn(async move {
            let staged = engine.cache.read().unwrap().clone();
            let result = tokio::task::spawn_blocking(move || {
                let cache = RwLock::new(staged);
                let full = {
                    let guard = cache.read().unwrap();
                    force
                        || guard.incremental_count >= FORCE_FULL_AFTER_INCREMENTAL
                        || guard
                            .last_full_refresh
                            .is_none_or(|t| t.elapsed() >= FULL_REFRESH_INTERVAL)
                };
                if full {
                    full_scan_into_cache(&cache, config.scan_depth, config.include_uwp);
                } else if dirs_changed_since_last(&cache, config.scan_depth) {
                    incremental_scan(&cache, config.scan_depth, config.include_uwp);
                }
                cache.into_inner().unwrap()
            })
            .await;
            let stale = engine.finish(generation, result);
            if stale {
                engine.refresh();
            }
        });
    }
    fn finish(&self, generation: u64, result: Result<CacheState, tokio::task::JoinError>) -> bool {
        let mut state = self.work.write().unwrap();
        state.building = false;
        let stale = state.generation != generation;
        if !stale && state.config.enabled {
            match result {
                Ok(cache) => *self.cache.write().unwrap() = cache,
                Err(error) => {
                    state.force = true;
                    tracing::warn!(%error, generation, "开始菜单扫描任务失败");
                }
            }
        }
        self.ready.notify_waiters();
        stale
    }
    /// 一次性 CLI 查询显式等待预扫；窗口搜索不调用此方法。
    pub async fn prewarm(&self) {
        self.refresh();
        loop {
            let notified = self.ready.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.work.read().unwrap().building {
                return;
            }
            notified.await;
        }
    }
    fn start_background(&self) {
        self.refresh();
        let engine = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(CHECK_INTERVAL).await;
                engine.refresh();
            }
        });
    }
    async fn get_entries(&self) -> Vec<AppEntry> {
        // 查询只读取已发布快照；冷启动预扫也不阻塞输入链路。
        self.cache.read().unwrap().entries.clone()
    }
}

/// 全量扫描开始菜单与桌面并更新缓存。必须在 spawn_blocking 中调用。
fn full_scan_into_cache(cache: &RwLock<CacheState>, scan_depth: u32, include_uwp: bool) {
    let start = Instant::now();
    let mtimes = super::dir_mtimes(scan_depth);
    let scanned = super::scan_start_menu(scan_depth);
    // 带元数据的清单取去重前的全量文件:增量扫描按它比对磁盘变化,与 incremental_scan
    // 写回的清单口径一致。
    let cached_entries: Vec<CachedAppEntry> = scanned
        .iter()
        .filter_map(|entry| {
            let mtime = std::fs::metadata(&entry.lnk_path).ok()?.modified().ok()?;
            Some(CachedAppEntry {
                entry: entry.clone(),
                path: entry.lnk_path.clone(),
                mtime,
            })
        })
        .collect();
    let mut entries = scanned;
    dedupe_desktop_shortcuts(&mut entries, &super::desktop_roots());

    // 合并 UWP/MSIX 应用
    if include_uwp {
        let uwp_entries = super::scan_apps_folder();
        let existing_names: std::collections::HashSet<String> =
            entries.iter().map(|e| e.name.to_lowercase()).collect();
        for entry in uwp_entries {
            // 去重：同名应用保留 .lnk 版本（路径更具体，右键菜单功能更完整）
            if !existing_names.contains(&entry.name.to_lowercase()) {
                entries.push(entry);
            }
        }
    }

    let elapsed = start.elapsed();

    let mut guard = cache.write().unwrap();
    guard.cached_entries = cached_entries;
    guard.entries = entries.clone();
    guard.dir_mtimes = mtimes;
    guard.incremental_count = 0;
    guard.last_full_refresh = Some(Instant::now());

    tracing::debug!(
        count = entries.len(),
        elapsed_ms = elapsed.as_millis(),
        "开始菜单全量扫描完成"
    );
}

/// 增量扫描：对比缓存中的文件，仅增删变化项。必须在 spawn_blocking 中调用。
fn incremental_scan(cache: &RwLock<CacheState>, max_depth: u32, include_uwp: bool) {
    let start = Instant::now();

    let mtimes = super::dir_mtimes(max_depth);
    // 读取当前缓存的文件路径集合
    let cached_paths: HashMap<String, SystemTime> = {
        let guard = cache.read().unwrap();
        guard
            .cached_entries
            .iter()
            .map(|e| (e.path.clone(), e.mtime))
            .collect()
    };

    // 扫描当前目录，收集所有 .lnk 文件的 (path, mtime)
    let current_files = scan_current_files(max_depth);

    // 找出新增和变化的文件
    let mut new_entries = Vec::new();
    for (path, mtime) in &current_files {
        if let Some(cached_mtime) = cached_paths.get(path) {
            // 文件存在且 mtime 未变化，保留
            if cached_mtime == mtime {
                continue;
            }
        }
        // 新增或变化的文件，需要解析
        if let Some(entry) = super::parse_lnk_entry(path) {
            new_entries.push(CachedAppEntry {
                entry,
                path: path.clone(),
                mtime: *mtime,
            });
        }
    }

    // 找出删除的文件
    let current_paths: std::collections::HashSet<String> = current_files.keys().cloned().collect();
    let removed_count = cached_paths
        .keys()
        .filter(|p| !current_paths.contains(*p))
        .count();

    // 更新缓存
    {
        let mut guard = cache.write().unwrap();

        // 保留未变化的 .lnk 条目
        let mut updated_cached: Vec<CachedAppEntry> = guard
            .cached_entries
            .iter()
            .filter(|e| current_files.get(&e.path) == Some(&e.mtime))
            .cloned()
            .collect();

        // 添加新条目
        updated_cached.extend(new_entries);

        // 从 .lnk 结果构建 entries 列表
        let mut entries: Vec<AppEntry> = updated_cached.iter().map(|e| e.entry.clone()).collect();
        dedupe_desktop_shortcuts(&mut entries, &super::desktop_roots());

        // UWP 应用：每次增量时全量重建（无 mtime 可比对，数量少速度快）
        if include_uwp {
            let uwp_entries = super::scan_apps_folder();
            let existing_names: std::collections::HashSet<String> =
                entries.iter().map(|e| e.name.to_lowercase()).collect();
            for entry in uwp_entries {
                if !existing_names.contains(&entry.name.to_lowercase()) {
                    entries.push(entry);
                }
            }
        }

        guard.entries = entries;
        guard.cached_entries = updated_cached;
        guard.dir_mtimes = mtimes;
        guard.incremental_count += 1;
    }

    let elapsed = start.elapsed();
    tracing::debug!(
        added = current_files
            .len()
            .saturating_add(removed_count)
            .saturating_sub(cached_paths.len()),
        removed = removed_count,
        elapsed_ms = elapsed.as_millis(),
        "开始菜单增量扫描完成"
    );
}

/// 扫描当前开始菜单与桌面目录，返回所有 .lnk 文件的 (path, mtime)。递归扫描子目录。
fn scan_current_files(max_depth: u32) -> HashMap<String, SystemTime> {
    let mut files = HashMap::new();
    let roots = super::shortcut_roots();

    for root in roots {
        if !root.exists() {
            continue;
        }
        scan_dir_recursive(&root, &mut files, max_depth, 0);
    }

    files
}

/// 递归扫描目录，收集 .lnk 文件的 (path, mtime)。
fn scan_dir_recursive(
    dir: &std::path::Path,
    files: &mut HashMap<String, SystemTime>,
    max_depth: u32,
    current_depth: u32,
) {
    if current_depth >= max_depth {
        return;
    }
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        // 与 windows::scan_dir 同口径:类型取目录枚举结果,不跟随 junction / 符号链接。
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        if is_dir {
            scan_dir_recursive(&path, files, max_depth, current_depth + 1);
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
            && let Ok(meta) = std::fs::metadata(&path)
            && let Ok(mtime) = meta.modified()
        {
            files.insert(path.to_string_lossy().to_string(), mtime);
        }
    }
}

/// 桌面快捷方式让位:与开始菜单条目同名(忽略大小写)的桌面条目只保留开始菜单那条——
/// 路径更具体、右键菜单功能更完整,与 UWP 去重同一取舍。开始菜单条目之间、桌面条目
/// 之间不去重。
///
/// 全量与增量两条路径都必须调用:增量扫描只追加新解析的条目,开始菜单后出现的同名
/// 快捷方式不会自动挤掉已缓存的桌面条目。
fn dedupe_desktop_shortcuts(entries: &mut Vec<AppEntry>, desktop_roots: &[std::path::PathBuf]) {
    if desktop_roots.is_empty() {
        return;
    }
    let is_desktop = |entry: &AppEntry| {
        desktop_roots
            .iter()
            .any(|root| std::path::Path::new(&entry.lnk_path).starts_with(root))
    };
    let start_menu_names: std::collections::HashSet<String> = entries
        .iter()
        .filter(|entry| !is_desktop(entry))
        .map(|entry| entry.name.to_lowercase())
        .collect();
    entries.retain(|entry| {
        !is_desktop(entry) || !start_menu_names.contains(&entry.name.to_lowercase())
    });
}

/// 扫描范围内的目录 mtime 是否与上次扫描前记录的不同(目录新增、消失或 mtime 变化都算)。
fn dirs_changed_since_last(cache: &RwLock<CacheState>, max_depth: u32) -> bool {
    let current = super::dir_mtimes(max_depth);
    let guard = cache.read().unwrap();
    current != guard.dir_mtimes
}

#[async_trait::async_trait]
impl SearchEngine for StartMenuEngine {
    fn id(&self) -> &'static str {
        "start_menu"
    }

    fn lane(&self) -> Lane {
        Lane::Sync
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn start(&self) {
        self.start_background();
    }

    async fn search(&self, query: &str, ctx: &QueryContext<'_>) -> Vec<SearchItem> {
        // 检查是否启用
        {
            let state = self.work.read().unwrap();
            if !state.config.enabled {
                tracing::trace!("StartMenuEngine: 已禁用，跳过");
                return Vec::new();
            }
        }

        if query.is_empty() {
            return Vec::new();
        }
        let entries = self.get_entries().await;
        let scored = super::fuzzy_score_entries(query, &entries, ENGINE_LIMIT);
        normalize_to_items(scored, ctx.history)
    }
}

/// 把 `(raw_score, AppEntry)` 列表 top-relative 归一化为 `SearchItem`。
///
/// 流程：raw 分 → top-relative 归一化到 [0,1] → 统一历史加权。
/// 历史加权使用 `scorer::history_boost`，与 Builtin/Calc/File/Plugin 共用同一公式。
fn normalize_to_items(
    scored: Vec<(u32, AppEntry)>,
    history: &HashMap<String, (i64, i64)>,
) -> Vec<SearchItem> {
    // 先转成 f32 元组，用统一归一化函数处理
    let mut normalized: Vec<(AppEntry, f32)> =
        scored.into_iter().map(|(raw, e)| (e, raw as f32)).collect();
    normalize_top_relative(&mut normalized);

    normalized
        .into_iter()
        .map(|(e, base_score)| {
            let (hit_count, last_used_at) = history.get(&e.lnk_path).copied().unwrap_or((0, 0));
            let hist_boost = super::scorer::history_boost(hit_count, last_used_at);
            let score = base_score + hist_boost;
            let detail = format!("fuzzy={:.2} hist=+{:.2}", base_score, hist_boost);
            SearchItem {
                id: e.lnk_path.clone(),
                title: e.name,
                subtitle: e.description,
                score,
                action: SearchAction::Open { path: e.lnk_path },
                source: "start_menu".into(),
                score_detail: Some(detail),
                context_aware: false,
                color_list_hex: None,
                pinned_until: 0,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::Action;
    use std::path::{Path, PathBuf};
    use walkdir::WalkDir;

    fn entry(name: &str, lnk: &str) -> AppEntry {
        AppEntry {
            name: name.into(),
            pinyin_name: String::new(),
            pinyin_full: String::new(),
            lnk_path: lnk.into(),
            is_calc: false,
            score: 0.0,
            is_placeholder: false,
            is_error: false,
            source: String::new(),
            description: Some(lnk.into()),
            actions: vec![Action::default()],
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn disabled_start_and_enhancement_only_changes_do_not_scan() {
        let mut cfg = StartMenuConfig {
            enabled: false,
            ..Default::default()
        };
        let engine = StartMenuEngine::with_config(cfg.clone());
        engine.start();
        assert!(!engine.work.read().unwrap().building);
        cfg.include_system_shortcuts = false;
        engine.update_config(cfg);
        assert_eq!(engine.work.read().unwrap().generation, 0);
        assert!(!engine.work.read().unwrap().building);
    }
    #[tokio::test]
    async fn disable_reenable_discards_inflight_start_menu_snapshot() {
        let engine = StartMenuEngine::with_config(StartMenuConfig::default());
        engine.work.write().unwrap().building = true;
        let first_generation = engine.work.read().unwrap().generation;
        engine.update_config(StartMenuConfig {
            enabled: false,
            ..Default::default()
        });
        engine.update_config(StartMenuConfig::default()); // 单飞：当前构建仍未结束。
        assert!(engine.work.read().unwrap().building);
        let mut obsolete = engine.cache.read().unwrap().clone();
        obsolete.entries.push(entry("old", "old.lnk"));
        assert!(engine.finish(first_generation, Ok(obsolete)));
        assert!(engine.cache.read().unwrap().entries.is_empty());
        let generation = engine.work.read().unwrap().generation;
        let mut current = engine.cache.read().unwrap().clone();
        current.entries.push(entry("base", "base.lnk"));
        assert!(!engine.finish(generation, Ok(current)));
        assert_eq!(engine.get_entries().await[0].lnk_path, "base.lnk");
    }

    #[test]
    fn top_relative_normalization() {
        let scored = vec![(200u32, entry("A", "a")), (100u32, entry("B", "b"))];
        let history = HashMap::new();
        let items = normalize_to_items(scored, &history);
        assert_eq!(items[0].score, 1.0); // 最高分归一为 1.0
        assert_eq!(items[1].score, 0.5);
        assert!(matches!(&items[0].action, SearchAction::Open { path } if path == "a"));
    }

    #[test]
    fn zero_max_yields_zero_scores() {
        let scored = vec![(0u32, entry("A", "a"))];
        let history = HashMap::new();
        let items = normalize_to_items(scored, &history);
        assert_eq!(items[0].score, 0.0);
    }

    #[test]
    fn history_boost_applied_after_normalization() {
        let now = chrono::Utc::now().timestamp();
        let scored = vec![(200u32, entry("A", "a")), (100u32, entry("B", "b"))];
        let mut history = HashMap::new();
        history.insert("b".to_string(), (10, now)); // B 有 10 次历史，最近使用
        let items = normalize_to_items(scored, &history);
        // A: 1.0 + 0 (无历史) = 1.0
        assert!((items[0].score - 1.0).abs() < 1e-6);
        // B: 0.5 + ln(11)*0.3 ≈ 0.5 + 0.719 = 1.219
        assert!(
            items[1].score > items[0].score,
            "history should boost B above A"
        );
    }

    #[test]
    fn desktop_shortcuts_yield_to_same_name_start_menu_entries() {
        let desktop = [PathBuf::from(r"C:\Users\t\Desktop")];
        let start_menu =
            r"C:\Users\t\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\VS Code.lnk";
        let mut entries = vec![
            entry("VS Code", start_menu),
            entry("Godot", r"C:\Users\t\Desktop\Games\Godot_v4.7.2.lnk"),
            entry("vs code", r"C:\Users\t\Desktop\VS Code.lnk"),
        ];
        dedupe_desktop_shortcuts(&mut entries, &desktop);
        assert_eq!(
            entries.iter().map(|e| e.lnk_path.as_str()).collect::<Vec<_>>(),
            [
                start_menu,
                r"C:\Users\t\Desktop\Games\Godot_v4.7.2.lnk",
            ]
        );
    }

    #[test]
    fn start_menu_entry_added_after_cached_desktop_shortcut_still_wins() {
        let desktop = [PathBuf::from(r"C:\Users\t\Desktop")];
        let mut entries = vec![
            entry("Foo", r"C:\Users\t\Desktop\Foo.lnk"),
            entry(
                "Foo",
                r"C:\Users\t\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Foo.lnk",
            ),
        ];
        dedupe_desktop_shortcuts(&mut entries, &desktop);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].lnk_path.ends_with(r"Programs\Foo.lnk"));
    }

    #[test]
    fn same_name_entries_within_one_origin_are_all_kept() {
        let desktop = [
            PathBuf::from(r"C:\Users\t\Desktop"),
            PathBuf::from(r"C:\Users\Public\Desktop"),
        ];
        let mut entries = vec![
            entry(
                "Tool",
                r"C:\Users\t\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Tool.lnk",
            ),
            entry("Tool", r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Tool.lnk"),
            entry("Game", r"C:\Users\t\Desktop\Games\Game.lnk"),
            entry("Game", r"C:\Users\Public\Desktop\Game.lnk"),
        ];
        dedupe_desktop_shortcuts(&mut entries, &desktop);
        assert_eq!(entries.len(), 4);
    }

    #[test]
    fn without_desktop_roots_nothing_is_dropped() {
        let mut entries = vec![
            entry("A", r"C:\Users\t\Desktop\A.lnk"),
            entry("A", "a.lnk"),
        ];
        dedupe_desktop_shortcuts(&mut entries, &[]);
        assert_eq!(entries.len(), 2);
    }

    /// 只读校验真实桌面（不存在即跳过）：默认深度下桌面里的 .lnk 都应进入索引，
    /// 除非被同名的开始菜单条目遮蔽。
    #[test]
    fn desktop_shortcuts_within_scan_depth_are_indexed() {
        let Some(desktop) = dirs_next::desktop_dir() else {
            return;
        };
        if !desktop.exists() {
            return;
        }
        let roots = crate::search::desktop_roots();
        let mut indexed = crate::search::scan_start_menu(3);
        dedupe_desktop_shortcuts(&mut indexed, &roots);
        let is_desktop = |entry: &AppEntry| {
            roots
                .iter()
                .any(|root| Path::new(&entry.lnk_path).starts_with(root))
        };
        for file in WalkDir::new(&desktop).max_depth(3).follow_links(false) {
            let Ok(file) = file else { continue };
            let path = file.path();
            if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("lnk")) {
                continue;
            }
            let on_disk = path.to_string_lossy();
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_lowercase();
            assert!(
                indexed.iter().any(|e| e.lnk_path == on_disk.as_ref())
                    || indexed
                        .iter()
                        .any(|e| !is_desktop(e) && e.name.to_lowercase() == name),
                "桌面快捷方式未进入索引: {on_disk}"
            );
        }
    }
}
