//! DB 四层拆分（0.12.0 §2.2）——按数据域拆四库，独立写锁。
//!
//! **四库**：
//! - `blink_config.db`（配置库）— `config` 表（所有设置页 KV）。极低频写。
//! - `blink_history.db`（历史库）— `history` / `clipboard_history` 表。低频写。
//! - `blink_ai.db`（AI 库）— `ai_tool_audit` 表（0.12.2 后加 conversations/messages）。中频写。
//! - `blink_cache.db`（缓存库）— `performance_metrics` / `icon_cache` 表。高频写 + BLOB。
//!
//! **设计决策**：用单个 `DbPools` struct 持有四个 `SqlitePool`，作为一个 Tauri State 注册。
//! 功能等价于四个独立 State 类型（独立 pool / 独立写锁），但调用点改动更小
//! （`pools.config` vs `ConfigDbPool(pub SqlitePool).0`）。
//!
//! 旧版单库 `blink.db` → 四库的一次性迁移（0.12.0 引入）已移除，不再支持
//! 0.12 之前版本升级；残留的旧 `blink.db` 不读取也不删除。

use crate::utils::paths;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use std::path::PathBuf;
use std::time::Duration;

/// 四库连接池集合——作为单一 Tauri State 注册。
///
/// 各字段独立 `SqlitePool`，独立写锁，互不阻塞。
/// 消费方通过 `app.state::<DbPools>()` 取用，按需选择 `.config` / `.history` / `.ai` / `.cache`。
#[derive(Clone)]
pub struct DbPools {
    /// 配置库——`config` 表（所有设置页 KV）。
    pub config: SqlitePool,
    /// 历史库——`history` / `clipboard_history` 表。
    pub history: SqlitePool,
    /// AI 库——`ai_tool_audit` 表（0.12.2 后加 conversations/messages）。
    pub ai: SqlitePool,
    /// 缓存库——`performance_metrics` / `icon_cache` 表。
    pub cache: SqlitePool,
}

/// 启动后台清理参数——由 `AppConfig` 投影出原始值，避免 infra 层依赖 app 层。
///
/// 各字段含义见 `AppConfig` 对应字段。
pub struct CleanupParams {
    /// 搜索历史是否启用。
    pub search_history_enabled: bool,
    /// 搜索历史保留天数。
    pub search_history_days: u32,
    /// 剪贴板历史是否启用。
    pub clipboard_enabled: bool,
    /// 剪贴板历史保留天数（0=永久）。
    pub clipboard_retention_days: u32,
}

impl DbPools {
    /// 启动后台清理任务（0.12.0 §2.2.4）。
    ///
    /// 统一发起各库的过期数据清理，后台 spawn 不阻塞启动：
    /// - **history 库**：搜索历史（按配置天数）+ 剪贴板历史（按配置天数）
    /// - **ai 库**：审计日志（30 天 + 10000 行上限，无条件）
    /// - **cache 库**：性能指标 + 图标缓存（各自 init 时已 spawn，此处不重复）
    pub fn spawn_startup_cleanup(&self, params: CleanupParams) {
        // ── 历史库：搜索历史清理（enabled=false 跳过） ──
        {
            let pool = self.history.clone();
            let days = params.search_history_days;
            let enabled = params.search_history_enabled;
            tauri::async_runtime::spawn(async move {
                if enabled {
                    crate::data::history::cleanup_old(&pool, days).await;
                }
            });
        }
        // ── 历史库：剪贴板历史清理（按 retention_days，0=永久） ──
        {
            let pool = self.history.clone();
            let days = params.clipboard_retention_days;
            let clip_enabled = params.clipboard_enabled;
            tauri::async_runtime::spawn(async move {
                if clip_enabled && days > 0 {
                    crate::data::clipboard::cleanup_old(&pool, days).await;
                    // 0.26.9：文件路径历史复用同一保留期；采集关闭后清理仍工作
                    crate::data::clipboard_files::cleanup_old_files(&pool, days).await;
                }
            });
        }
        // ── AI 库：审计日志清理（30 天 + 10000 行上限，无条件） ──
        {
            let pool = self.ai.clone();
            tauri::async_runtime::spawn(async move {
                crate::data::ai_audit::cleanup_old(&pool).await;
            });
        }
        // ── 缓存库：剪贴板图片清理（7 天，与文本剪贴板默认保留天数对齐） ──
        // 0.17.0：cleanup_old_images 之前是 dead code，现在接通。
        {
            let pool = self.cache.clone();
            tauri::async_runtime::spawn(async move {
                crate::data::clipboard_images::cleanup_old_images(&pool, 7).await;
            });
        }
        // 缓存库（performance_metrics / icon_cache）的清理已在各自 init_db 时 spawn，此处不重复。

        // ── 0.17.7: 回收站过期便签清理（30 天） ──
        {
            let pool = self.history.clone();
            tauri::async_runtime::spawn(async move {
                crate::data::sticky::cleanup_trashed(&pool, 30).await;
            });
        }

        // ── 0.17.8: 过期权限记忆清理（启动时批量删除过期行） ──
        {
            let pool = self.config.clone();
            tauri::async_runtime::spawn(async move {
                crate::data::permission_memory::cleanup_expired(&pool).await;
            });
        }

        // ── 0.17.0: 按需 VACUUM（freelist 占比超 20% 则收缩） ──
        // 在所有清理之后执行，启动时无用户交互查询，VACUUM 独占连接影响可忽略。
        {
            let history = self.history.clone();
            let ai = self.ai.clone();
            let cache = self.cache.clone();
            tauri::async_runtime::spawn(async move {
                crate::data::vacuum_if_needed(&history, 0.2).await;
                crate::data::vacuum_if_needed(&ai, 0.2).await;
                crate::data::vacuum_if_needed(&cache, 0.2).await;
            });
        }
    }
}

/// 数据目录：%APPDATA%\blink\
/// 统一走 `paths::app_data_dir()`，见 `infra::utils::paths`。
fn data_dir() -> PathBuf {
    paths::app_data_dir()
}

/// 创建并初始化四库连接池。
///
/// **调用时机**：`main.rs` setup 阶段，在所有其他初始化之前。
///
/// **流程**：
/// 1. 确保数据目录存在
/// 2. 创建四个独立 pool
/// 3. 各库建表（IF NOT EXISTS）
pub async fn init_all() -> Result<DbPools, String> {
    let dir = data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    // 创建四个独立 pool
    let config = create_pool(&paths::db_path("blink_config.db")).await?;
    let history = create_pool(&paths::db_path("blink_history.db")).await?;
    let ai = create_pool(&paths::db_path("blink_ai.db")).await?;
    let cache = create_pool(&paths::db_path("blink_cache.db")).await?;

    // 各库建表
    init_config_schema(&config).await?;
    init_history_schema(&history).await?;
    init_ai_schema(&ai).await?;
    init_cache_schema(&cache).await?;

    tracing::info!("DB 四层拆分初始化完成（config/history/ai/cache 各独立 pool）");

    Ok(DbPools {
        config,
        history,
        ai,
        cache,
    })
}

/// 创建单个 SQLite pool。
///
/// **SQLite 优化**（0.19.15 性能修复）：
/// - `journal_mode=WAL`：读写不互斥（WAL 允许并发读）
/// - `synchronous=NORMAL`：WAL 模式下安全，减少 fsync 频率
/// - `busy_timeout=5s`：锁冲突时等待而非立即失败
/// - `mmap_size=256MB`：内存映射 I/O，避免 read() 系统调用开销
/// - `cache_size=20MB`：SQLite 内部页面缓存，减少磁盘读取
///
/// 用 `SqliteConnectOptions` 确保 pool 中**每个连接**都设置 PRAGMA
/// （原先 `.execute("PRAGMA ...")` 只设置第一个连接）。
///
/// **背景**：原先 `max_connections(1)` + 默认 DELETE journal + 无 mmap/cache 导致
/// Alt+C 搜索延迟 ~315ms——即使加了 WAL 也不改善，因为查询本身需要从磁盘读取页面。
/// 覆盖索引 + mmap + cache 三管齐下后降至个位数毫秒。
async fn create_pool(path: &PathBuf) -> Result<SqlitePool, String> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(Duration::from_secs(5))
        .pragma("mmap_size", "268435456") // 256MB mmap
        .pragma("cache_size", "-20000") // 20MB page cache
        .pragma("temp_store", "MEMORY"); // 临时表用内存

    SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .map_err(|e| format!("connect {}: {e}", path.display()))
}

// ── 各库建表 ─────────────────────────────────────────────────────────────────

/// 配置库：config 表 + ai_permission_memory 表（0.17.8）
async fn init_config_schema(pool: &SqlitePool) -> Result<(), String> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS config (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at INTEGER NOT NULL DEFAULT 0
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;

    // 0.17.8: AI 权限记忆表（跨会话持久化用户对危险 tool 的信任授权）
    crate::data::permission_memory::init_db(pool)
        .await
        .map_err(|e| e.to_string())?;

    Ok(())
}

/// 历史库：history + clipboard_history 表
async fn init_history_schema(pool: &SqlitePool) -> Result<(), String> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS history (
            lnk_path TEXT PRIMARY KEY,
            hit_count INTEGER NOT NULL DEFAULT 0,
            last_used_at INTEGER NOT NULL DEFAULT 0
        )",
    )
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;

    // clipboard_history 表由 clipboard::init_db 创建（保持现有代码不变）
    crate::data::clipboard::init_db(pool)
        .await
        .map_err(|e| e.to_string())?;

    // clipboard_files 表（0.26.9：文件路径历史，纯文本无 BLOB，同库分管）
    crate::data::clipboard_files::init_db(pool)
        .await
        .map_err(|e| e.to_string())?;

    // sticky_notes 表（0.16.7：桌面便签持久化）
    crate::data::sticky::init_db(pool)
        .await
        .map_err(|e| e.to_string())?;

    Ok(())
}

/// AI 库：ai_tool_audit 表 + conversations/messages 表（0.12.3）
async fn init_ai_schema(pool: &SqlitePool) -> Result<(), String> {
    crate::data::ai_audit::init_db(pool)
        .await
        .map_err(|e| e.to_string())?;
    crate::data::conversations::init_db(pool)
        .await
        .map_err(|e| e.to_string())?;
    // 0.27.5：提示词库（chat 插入 / editor 预设共用资产）
    crate::data::prompt_library::init_db(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// 缓存库：performance_metrics + icon_cache + clipboard_images 表
async fn init_cache_schema(pool: &SqlitePool) -> Result<(), String> {
    // performance_metrics 由 perf::init 创建
    crate::utils::perf::init(pool)
        .await
        .map_err(|e| e.to_string())?;

    // icon_cache 由 icon::init 创建
    crate::platform::icon::init(pool)
        .await
        .map_err(|e| e.to_string())?;

    // clipboard_images 由 clipboard_images::init_db 创建（0.16.4）
    crate::data::clipboard_images::init_db(pool)
        .await
        .map_err(|e| e.to_string())?;

    Ok(())
}
