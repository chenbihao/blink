//! 桌面便签持久化（0.16.7；0.31.9 便签统一管理）。
//!
//! 独立表 `sticky_notes`，放在 `blink_history.db`（与 history / clipboard_history 同库不同表）。
//! "清除历史"只 DELETE history / clipboard_history，不触碰 sticky_notes——
//! 只有应用卸载全量清理可以移除。
//!
//! **状态模型（0.31.9）**：`visible` 表达「桌面上 / 已收起」，全部便签都进快捷面板的
//! 便签栏。回收站功能退役：`trashed` / `deleted_at` 两列只为降级到旧版后仍能打开而
//! 保留，新代码不读也不写（插入走列默认值）；首次升级把旧回收站条目一次性转为
//! 「已收起」，转换前先落一份可恢复的备份。
//!
//! 设计见 phases/0.16-clipboard-polish.md §3.8/§3.9 与 phases/0.31 §5.10。

use sqlx::{Connection, SqlitePool};
use std::path::{Path, PathBuf};

/// 带状态判定的便签写入结果。
///
/// 0.19.5：写入不能再把 `rows_affected == 0` 当成功。领域层据此区分不存在和
/// 乐观并发冲突，避免 AI 静默覆盖或对不存在记录谎报成功。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StickyWriteOutcome {
    Applied { updated_at: i64 },
    NotFound,
    Conflict { actual_updated_at: i64 },
}

/// 便签颜色（有限色板，§3.11）。
///
/// 序列化值与前端 CSS class 后缀对应：`sticky-color-yellow` 等。
/// 默认黄色（§3.11「默认黄色」）。Theme 变体跟随 accent 色供用户选择，但不作默认。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum StickyColor {
    Theme,
    #[default]
    Yellow,
    Pink,
    Purple,
    Blue,
    Green,
    Gray,
}

impl StickyColor {
    /// 数据库存储用字符串。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::Yellow => "yellow",
            Self::Pink => "pink",
            Self::Purple => "purple",
            Self::Blue => "blue",
            Self::Green => "green",
            Self::Gray => "gray",
        }
    }

    /// 从数据库字符串解析。
    pub fn from_str(s: &str) -> Self {
        match s {
            "yellow" => Self::Yellow,
            "pink" => Self::Pink,
            "purple" => Self::Purple,
            "blue" => Self::Blue,
            "green" => Self::Green,
            "gray" => Self::Gray,
            "theme" => Self::Theme,
            _ => Self::Yellow, // 兜底：未知值回退默认黄色
        }
    }
}

/// 内容格式（§3.8）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum StickyFormat {
    #[default]
    Plain,
    Markdown,
}

impl StickyFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Markdown => "markdown",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "markdown" => Self::Markdown,
            _ => Self::Plain,
        }
    }
}

/// 便签实体（§3.8 字段定义）。
///
/// `visible` 表达「桌面上 / 已收起」（0.31.9）：收起的便签保留正文、颜色和几何，
/// 从快捷面板的便签栏按原几何放回桌面。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StickyNote {
    /// 唯一 id（`sticky_{timestamp_nanos}`）
    pub id: String,
    /// 正文内容
    pub content: String,
    /// 格式：plain | markdown
    #[serde(default)]
    pub format: StickyFormat,
    /// 颜色
    #[serde(default)]
    pub color: StickyColor,
    /// 是否在桌面上（false = 已收起）
    #[serde(default = "default_true")]
    pub visible: bool,
    /// 窗口 x（物理像素）
    #[serde(default)]
    pub x: i32,
    /// 窗口 y（物理像素）
    #[serde(default)]
    pub y: i32,
    /// 窗口宽度（物理像素）
    #[serde(default = "default_width")]
    pub width: i32,
    /// 窗口高度（物理像素）
    #[serde(default = "default_height")]
    pub height: i32,
    /// 是否置顶
    #[serde(default = "default_true")]
    pub always_on_top: bool,
    /// 创建时间（Unix 秒）
    pub created_at: i64,
    /// 更新时间（Unix 秒），同时是写入的 revision
    pub updated_at: i64,
}

fn default_true() -> bool {
    true
}
fn default_width() -> i32 {
    280
}
fn default_height() -> i32 {
    320
}

/// 默认窗口尺寸（逻辑像素，前端创建时用）。
/// 0.18.3：偏窄偏高，更符合便签直觉。
pub const DEFAULT_WIDTH: i32 = 280;
pub const DEFAULT_HEIGHT: i32 = 320;

/// 一行便签，不含遗留的回收站两列。
type Row = (
    String,
    String,
    String,
    String,
    i64,
    i64,
    i64,
    i64,
    i64,
    i64,
    i64,
    i64,
);

/// `sticky_notes` 的列定义。遗留的 `trashed` / `deleted_at` 保留在表里，
/// 降级到旧版后表结构仍完整。
macro_rules! sticky_notes_table {
    ($prefix:literal) => {
        concat!(
            $prefix,
            "sticky_notes (
            id TEXT PRIMARY KEY,
            content TEXT NOT NULL DEFAULT '',
            format TEXT NOT NULL DEFAULT 'plain',
            color TEXT NOT NULL DEFAULT 'yellow',
            visible INTEGER NOT NULL DEFAULT 1,
            x INTEGER NOT NULL DEFAULT 0,
            y INTEGER NOT NULL DEFAULT 0,
            width INTEGER NOT NULL DEFAULT 280,
            height INTEGER NOT NULL DEFAULT 320,
            always_on_top INTEGER NOT NULL DEFAULT 1,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            trashed INTEGER NOT NULL DEFAULT 0,
            deleted_at INTEGER
        )"
        )
    };
}
const CREATE_TABLE: &str = sticky_notes_table!("CREATE TABLE IF NOT EXISTS ");
/// 备份文件里的表：与迁移前的 `sticky_notes` 同构，旧版也能直接打开。
const CREATE_BACKUP_TABLE: &str = sticky_notes_table!("CREATE TABLE ");

// SQL 一律写成静态字面量：sqlx 0.9 只接受编译期已知的语句，动态拼接的字符串不收。
const SELECT_BY_ID: &str = "SELECT id, content, format, color, visible, x, y, width, height, always_on_top, created_at, updated_at FROM sticky_notes WHERE id = ?1";
const SELECT_ALL: &str = "SELECT id, content, format, color, visible, x, y, width, height, always_on_top, created_at, updated_at FROM sticky_notes ORDER BY updated_at DESC";
const INSERT_NOTE: &str = "INSERT INTO sticky_notes (id, content, format, color, visible, x, y, width, height, always_on_top, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)";

/// 迁移标记表。标记与它记录的迁移在同库同事务提交（0.31.9）。
const MIGRATIONS_TABLE: &str = "CREATE TABLE IF NOT EXISTS sticky_migrations (
            name TEXT PRIMARY KEY,
            applied_at INTEGER NOT NULL
        )";

/// 已被用户永久移除的便签（0.31.11）。删除便签与登记 id 在同一事务提交；
/// 迁移备份的自动恢复按它跳过——降级再升级后，移除过的便签不再回来。
const REMOVED_TABLE: &str = "CREATE TABLE IF NOT EXISTS sticky_removed_notes (
            id TEXT PRIMARY KEY,
            removed_at INTEGER NOT NULL
        )";

/// 0.31.9 一次性迁移的标记名：旧回收站便签转为「已收起」。
const TRASH_TO_COLLAPSED: &str = "trash_to_collapsed_0_31_9";

/// 迁移前便签表备份的文件名，位于数据目录的 `backup\` 下。
pub const PRE_MIGRATION_BACKUP: &str = "sticky-notes-before-0.31.9.db";

/// 备份里的一行：便签本身，加上它当时的回收站状态。
///
/// 回收站两列是遗留数据，只随备份原样保存，不进 [`StickyNote`]。
#[derive(Clone, Debug, PartialEq)]
struct LegacyRow {
    note: StickyNote,
    /// 当时是否在回收站。
    trashed: i64,
    /// 当时进入回收站的时间。
    deleted_at: Option<i64>,
}

impl<'r> sqlx::FromRow<'r, sqlx::sqlite::SqliteRow> for LegacyRow {
    fn from_row(row: &'r sqlx::sqlite::SqliteRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row;
        Ok(Self {
            note: row_to_note((
                row.try_get("id")?,
                row.try_get("content")?,
                row.try_get("format")?,
                row.try_get("color")?,
                row.try_get("visible")?,
                row.try_get("x")?,
                row.try_get("y")?,
                row.try_get("width")?,
                row.try_get("height")?,
                row.try_get("always_on_top")?,
                row.try_get("created_at")?,
                row.try_get("updated_at")?,
            )),
            trashed: row.try_get("trashed")?,
            deleted_at: row.try_get("deleted_at")?,
        })
    }
}

/// 初始化 sticky_notes 表。
///
/// 0.31.9：不再按 `visible = false` 删除活跃便签——收起的便签从此是正常状态。
pub async fn init_db(pool: &SqlitePool, backup_dir: &Path) -> Result<(), String> {
    sqlx::query(CREATE_TABLE)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;

    sqlx::query("CREATE INDEX IF NOT EXISTS idx_sticky_updated ON sticky_notes(updated_at)")
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;

    // 0.31.11：永久移除的便签登记表，随删除在同一事务写入。
    sqlx::query(REMOVED_TABLE)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;

    // 0.17.7 迁移：为更早的数据库补上遗留的两列
    migrate_add_trashed_columns(pool).await?;

    // 0.31.9：旧回收站条目一次性转为「已收起」。备份或写入失败都向上返回，
    // 标记不会提交，下次启动重试。
    let backup_path = backup_dir.join(PRE_MIGRATION_BACKUP);
    migrate_trash_to_collapsed(pool, &backup_path).await?;

    // 旧版启动会删除已收起的便签（降级后发生）。备份里还在的，回到便签栏。
    match restore_missing_notes(pool, &backup_path).await {
        Ok(0) => {}
        Ok(restored) => tracing::info!(
            restored,
            "sticky 降级恢复：已从迁移前备份找回便签（保持收起）"
        ),
        Err(error) => tracing::warn!(%error, "sticky 降级恢复：读取迁移前备份失败"),
    }

    tracing::debug!("sticky_notes 表已初始化");
    Ok(())
}

/// 检测并添加 `trashed` / `deleted_at` 列（0.17.7 迁移）。
async fn migrate_add_trashed_columns(pool: &SqlitePool) -> Result<(), String> {
    let columns: Vec<(String,)> =
        sqlx::query_as("SELECT name FROM pragma_table_info('sticky_notes')")
            .fetch_all(pool)
            .await
            .map_err(|e| e.to_string())?;

    let has_trashed = columns.iter().any(|(name,)| name == "trashed");
    let has_deleted_at = columns.iter().any(|(name,)| name == "deleted_at");

    if !has_trashed {
        sqlx::query("ALTER TABLE sticky_notes ADD COLUMN trashed INTEGER NOT NULL DEFAULT 0")
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
        tracing::info!("sticky 迁移：已添加 trashed 列");
    }

    if !has_deleted_at {
        sqlx::query("ALTER TABLE sticky_notes ADD COLUMN deleted_at INTEGER")
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
        tracing::info!("sticky 迁移：已添加 deleted_at 列");
    }

    Ok(())
}

/// 0.31.9 一次性、可重试的迁移：现存回收站便签转为「已收起」。
///
/// 保留 ID、正文、颜色与几何，只把可见性记为收起；之后隐藏便签与回收站便签在
/// 同一份列表里。首次迁移前先把整张便签表落到 `backup_path`，之后的重试不覆盖。
/// 转换与完成标记同事务提交：中途失败则两者都不落盘，下次启动从头再来。
async fn migrate_trash_to_collapsed(pool: &SqlitePool, backup_path: &Path) -> Result<(), String> {
    sqlx::query(MIGRATIONS_TABLE)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;

    let applied: Option<(String,)> =
        sqlx::query_as("SELECT name FROM sticky_migrations WHERE name = ?1")
            .bind(TRASH_TO_COLLAPSED)
            .fetch_optional(pool)
            .await
            .map_err(|e| e.to_string())?;
    if applied.is_some() {
        return Ok(());
    }

    if backup_path.try_exists().map_err(|error| error.to_string())? {
        // 上一次启动可能在写完备份后、提交迁移前退出。先确认备份仍能读取。
        read_backup(backup_path).await?;
    } else {
        let rows = read_pool_rows(pool).await?;
        // 没有便签就没有什么可丢的：全新安装不落备份文件。
        if !rows.is_empty() {
            write_backup(backup_path, &rows).await?;
            tracing::info!(
                count = rows.len(),
                path = %backup_path.display(),
                "sticky 迁移：已备份迁移前的便签表"
            );
        }
    }

    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    let moved = sqlx::query(
        "UPDATE sticky_notes SET trashed = 0, deleted_at = NULL, visible = 0 WHERE trashed = 1",
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();
    sqlx::query("INSERT OR IGNORE INTO sticky_migrations (name, applied_at) VALUES (?1, ?2)")
        .bind(TRASH_TO_COLLAPSED)
        .bind(chrono::Utc::now().timestamp())
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;

    if moved > 0 {
        tracing::info!(moved, "sticky 迁移：回收站便签已转为「已收起」");
    }
    Ok(())
}

/// 把迁移前读到的便签表写成一个独立的 SQLite 文件。
///
/// 先写临时文件、写完再改名：备份要么完整，要么不存在，失败的迁移可以重试。
async fn write_backup(path: &Path, rows: &[LegacyRow]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "备份路径没有父目录".to_string())?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let temporary = temporary_path(path);
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&temporary)
        .create_if_missing(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Delete);
    let written = async {
        let mut backup = sqlx::SqliteConnection::connect_with(&options)
            .await
            .map_err(|e| e.to_string())?;
        let mut tx = backup.begin().await.map_err(|e| e.to_string())?;
        sqlx::query(CREATE_BACKUP_TABLE)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        for row in rows {
            insert_legacy_row(&mut *tx, row).await?;
        }
        tx.commit().await.map_err(|e| e.to_string())?;
        backup.close().await.map_err(|e| e.to_string())
    }
    .await;
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(error.to_string());
    }
    tracing::debug!(count = rows.len(), path = %path.display(), "sticky 备份已写入");
    Ok(())
}

/// 同目录下的临时文件名。
fn temporary_path(path: &Path) -> PathBuf {
    let stamp = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
    path.with_file_name(format!(
        "{}.{stamp}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("backup")
    ))
}

/// 连同遗留的回收站两列读出一行便签。
const LEGACY_SELECT: &str = concat!(
    "SELECT id, content, format, color, visible, x, y, width, height, always_on_top, created_at, updated_at, trashed, deleted_at",
    " FROM sticky_notes ORDER BY id"
);

async fn read_pool_rows(pool: &SqlitePool) -> Result<Vec<LegacyRow>, String> {
    let mut db = pool.acquire().await.map_err(|e| e.to_string())?;
    read_legacy_rows(&mut *db).await
}

async fn read_legacy_rows(db: &mut sqlx::SqliteConnection) -> Result<Vec<LegacyRow>, String> {
    sqlx::query_as::<_, LegacyRow>(LEGACY_SELECT)
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())
}

/// 写入一行便签，连同遗留的两列。
async fn insert_legacy_row(db: &mut sqlx::SqliteConnection, row: &LegacyRow) -> Result<u64, String> {
    let note = &row.note;
    sqlx::query(concat!(
        "INSERT OR IGNORE INTO sticky_notes (id, content, format, color, visible, x, y, width, height,",
        " always_on_top, created_at, updated_at, trashed, deleted_at)",
        " VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"
    ))
    .bind(&note.id)
    .bind(&note.content)
    .bind(note.format.as_str())
    .bind(note.color.as_str())
    .bind(note.visible as i64)
    .bind(note.x as i64)
    .bind(note.y as i64)
    .bind(note.width as i64)
    .bind(note.height as i64)
    .bind(note.always_on_top as i64)
    .bind(note.created_at)
    .bind(note.updated_at)
    .bind(row.trashed)
    .bind(row.deleted_at)
    .execute(db)
    .await
    .map(|result| result.rows_affected())
    .map_err(|e| e.to_string())
}

async fn read_backup(path: &Path) -> Result<Vec<LegacyRow>, String> {
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(path).read_only(true);
    let mut backup = sqlx::SqliteConnection::connect_with(&options)
        .await
        .map_err(|e| e.to_string())?;
    read_legacy_rows(&mut backup).await
}

/// 把备份里还在、库里已经没有的便签恢复回来，一律保持收起。
///
/// 旧版启动时会删除已收起的活跃便签，降级一次就会丢掉它们；再升级时由这里找回。
/// 用户在 0.31.11 之后永久移除的便签不在此列（`sticky_removed_notes` 里有登记）：
/// 移除是用户明确作出的决定，不随备份恢复回来。
/// 返回恢复的条数；备份不存在时什么也不做。
pub async fn restore_missing_notes(pool: &SqlitePool, backup_path: &Path) -> Result<usize, String> {
    if !backup_path.try_exists().map_err(|error| error.to_string())? {
        return Ok(0);
    }
    let rows = read_backup(backup_path).await?;
    let removed: Vec<(String,)> =
        sqlx::query_as("SELECT id FROM sticky_removed_notes")
            .fetch_all(pool)
            .await
            .map_err(|e| e.to_string())?;
    let removed: std::collections::HashSet<String> = removed.into_iter().map(|(id,)| id).collect();
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    let mut restored = 0;
    for mut row in rows {
        if removed.contains(&row.note.id) {
            continue;
        }
        row.note.visible = false;
        row.trashed = 0;
        row.deleted_at = None;
        restored += insert_legacy_row(&mut *tx, &row).await? as usize;
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(restored)
}

/// 生成唯一便签 ID。
pub fn generate_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("sticky_{timestamp}")
}

/// 从数据库行构造 StickyNote。
fn row_to_note(row: Row) -> StickyNote {
    StickyNote {
        id: row.0,
        content: row.1,
        format: StickyFormat::from_str(&row.2),
        color: StickyColor::from_str(&row.3),
        visible: row.4 != 0,
        x: row.5 as i32,
        y: row.6 as i32,
        width: row.7 as i32,
        height: row.8 as i32,
        always_on_top: row.9 != 0,
        created_at: row.10,
        updated_at: row.11,
    }
}

/// 创建新便签。
pub async fn create(pool: &SqlitePool, note: &StickyNote) -> Result<(), String> {
    let now = chrono::Utc::now().timestamp();
    sqlx::query(INSERT_NOTE)
        .bind(&note.id)
        .bind(&note.content)
        .bind(note.format.as_str())
        .bind(note.color.as_str())
        .bind(note.visible as i64)
        .bind(note.x as i64)
        .bind(note.y as i64)
        .bind(note.width as i64)
        .bind(note.height as i64)
        .bind(note.always_on_top as i64)
        .bind(if note.created_at != 0 {
            note.created_at
        } else {
            now
        })
        .bind(now)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// 按 id 查询单条便签。
///
/// DB 错误时记录 warn 并返回 None（与空结果不可区分，但至少有日志可查）。
pub async fn get(pool: &SqlitePool, id: &str) -> Option<StickyNote> {
    get_result(pool, id)
        .await
        .map_err(|e| {
            tracing::warn!(sticky_id = %id, error = %e, "sticky get 查询失败");
            e
        })
        .ok()
        .flatten()
}

/// 按 id 查询单条便签并保留 DB 错误，供需要精确错误语义的领域路径使用。
pub async fn get_result(pool: &SqlitePool, id: &str) -> Result<Option<StickyNote>, String> {
    let row = sqlx::query_as::<_, Row>(SELECT_BY_ID)
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(row.map(row_to_note))
}

/// 列出全部便签（按 updated_at 倒序）。收起的便签也在其中。
///
/// DB 错误时记录 warn 并返回空 Vec。
pub async fn list(pool: &SqlitePool) -> Vec<StickyNote> {
    sqlx::query_as::<_, Row>(SELECT_ALL)
        .fetch_all(pool)
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "sticky list 查询失败，返回空列表");
            e
        })
        .unwrap_or_default()
        .into_iter()
        .map(row_to_note)
        .collect()
}

/// 更新便签正文内容（自动更新 updated_at）。
///
/// `expected_updated_at` 为 `Some` 时启用乐观并发；更新时间保证单调递增，
/// 即使两次写入发生在同一秒也会产生不同 revision。
pub async fn update_content(
    pool: &SqlitePool,
    id: &str,
    content: &str,
    expected_updated_at: Option<i64>,
) -> Result<StickyWriteOutcome, String> {
    let now = chrono::Utc::now().timestamp();
    let updated_at = match expected_updated_at {
        Some(expected) => sqlx::query_scalar::<_, i64>(
            "UPDATE sticky_notes
                 SET content = ?1,
                     updated_at = CASE WHEN updated_at >= ?2 THEN updated_at + 1 ELSE ?2 END
                 WHERE id = ?3 AND updated_at = ?4
                 RETURNING updated_at",
        )
        .bind(content)
        .bind(now)
        .bind(id)
        .bind(expected)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?,
        None => sqlx::query_scalar::<_, i64>(
            "UPDATE sticky_notes
                 SET content = ?1,
                     updated_at = CASE WHEN updated_at >= ?2 THEN updated_at + 1 ELSE ?2 END
                 WHERE id = ?3
                 RETURNING updated_at",
        )
        .bind(content)
        .bind(now)
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?,
    };

    match updated_at {
        Some(updated_at) => Ok(StickyWriteOutcome::Applied { updated_at }),
        None => classify_failed_write(pool, id).await,
    }
}

/// 一次写入没有落下时，说明便签已不存在，或已被别的入口改过。
async fn classify_failed_write(pool: &SqlitePool, id: &str) -> Result<StickyWriteOutcome, String> {
    let row = sqlx::query_as::<_, (i64,)>("SELECT updated_at FROM sticky_notes WHERE id = ?1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(match row {
        None => StickyWriteOutcome::NotFound,
        Some((actual_updated_at,)) => StickyWriteOutcome::Conflict { actual_updated_at },
    })
}

/// 更新便签外观（颜色 + 格式）。
pub async fn update_appearance(
    pool: &SqlitePool,
    id: &str,
    color: &StickyColor,
    format: Option<&StickyFormat>,
) -> Result<(), String> {
    let now = chrono::Utc::now().timestamp();
    if let Some(fmt) = format {
        sqlx::query(
            "UPDATE sticky_notes SET color = ?1, format = ?2, \
             updated_at = CASE WHEN updated_at >= ?3 THEN updated_at + 1 ELSE ?3 END WHERE id = ?4",
        )
        .bind(color.as_str())
        .bind(fmt.as_str())
        .bind(now)
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    } else {
        sqlx::query(
            "UPDATE sticky_notes SET color = ?1, \
             updated_at = CASE WHEN updated_at >= ?2 THEN updated_at + 1 ELSE ?2 END WHERE id = ?3",
        )
        .bind(color.as_str())
        .bind(now)
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 更新便签窗口几何（位置 + 尺寸）。
pub async fn update_geometry(
    pool: &SqlitePool,
    id: &str,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Result<StickyWriteOutcome, String> {
    let now = chrono::Utc::now().timestamp();
    let updated_at = sqlx::query_scalar::<_, i64>(
        "UPDATE sticky_notes
         SET x = ?1, y = ?2, width = ?3, height = ?4,
             updated_at = CASE WHEN updated_at >= ?5 THEN updated_at + 1 ELSE ?5 END
         WHERE id = ?6
         RETURNING updated_at",
    )
    .bind(x as i64)
    .bind(y as i64)
    .bind(width as i64)
    .bind(height as i64)
    .bind(now)
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;
    match updated_at {
        Some(updated_at) => Ok(StickyWriteOutcome::Applied { updated_at }),
        None => classify_failed_write(pool, id).await,
    }
}

/// 设置便签可见性（收起 = 隐藏，不删除）。
///
/// 返回便签当前的 `updated_at`。可见性不是正文：改它不推进 revision（0.31.9）——
/// 收起与放出之后，手里拿着这个 revision 的窗口和编辑器下一次写入照常通过校验。
pub async fn set_visible(pool: &SqlitePool, id: &str, visible: bool) -> Result<i64, String> {
    match set_visible_checked(pool, id, visible, None).await? {
        StickyWriteOutcome::Applied { updated_at } => Ok(updated_at),
        _ => Err(format!("便签不存在: {id}")),
    }
}

/// 设置便签可见性；`expected_updated_at` 给出时只在便签仍是那个版本时生效。
pub async fn set_visible_checked(
    pool: &SqlitePool,
    id: &str,
    visible: bool,
    expected_updated_at: Option<i64>,
) -> Result<StickyWriteOutcome, String> {
    // SQL 一律写成静态字面量：sqlx 0.9 只接受编译期已知的语句。
    let updated_at = sqlx::query_scalar::<_, i64>(
        "UPDATE sticky_notes
         SET visible = ?1
         WHERE id = ?2 AND (?3 IS NULL OR updated_at = ?3)
         RETURNING updated_at",
    )
    .bind(visible as i64)
    .bind(id)
    .bind(expected_updated_at)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;
    match updated_at {
        Some(updated_at) => Ok(StickyWriteOutcome::Applied { updated_at }),
        None => classify_failed_write(pool, id).await,
    }
}

/// 设置便签置顶状态。
///
/// 返回新的 `updated_at`（P0-1：前端 mutation queue 需要 revision 跟踪）。
pub async fn set_always_on_top(
    pool: &SqlitePool,
    id: &str,
    always_on_top: bool,
) -> Result<i64, String> {
    let now = chrono::Utc::now().timestamp();
    let updated_at = sqlx::query_scalar::<_, i64>(
        "UPDATE sticky_notes
         SET always_on_top = ?1,
             updated_at = CASE WHEN updated_at >= ?2 THEN updated_at + 1 ELSE ?2 END
         WHERE id = ?3
         RETURNING updated_at",
    )
    .bind(always_on_top as i64)
    .bind(now)
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;
    updated_at.ok_or_else(|| format!("便签不存在或已回收: {id}"))
}

/// 关闭便签的结果（0.31.9）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StickyCloseDbOutcome {
    /// 便签已收起；带回它此时的 revision（正文有变时是新的）。
    Collapsed { updated_at: i64 },
    /// 空白草稿已丢弃：库里不再有这条便签。
    Discarded,
}

/// 关闭便签：revision 校验 → 保存最后一版正文 → 收起，一次提交完成（0.31.9）。
///
/// - `final_content` 是窗口里的最后一版正文：与库里的不同才写入并推进 revision，相同
///   就只收起。便签正被独立编辑器持有编辑租约时不走这里：那便签窗口只读，没有要
///   保存的正文，由宿主只改可见性。
/// - `discard_blank` 只对「本次新建、从未写过正文」的空白草稿为真：此时空白正文
///   直接丢弃，不留一条空便签。其他便签即使正文被清空也照常收起。
///
/// 外层 `Err` 为 DB 错误；内层 `Err` 为 NotFound / Conflict 分类，语义与
/// [`update_content`] 一致。过期 revision 既不会覆盖正文，也不会丢掉草稿。
pub async fn collapse_note(
    pool: &SqlitePool,
    id: &str,
    final_content: &str,
    expected_updated_at: i64,
    discard_blank: bool,
) -> Result<Result<StickyCloseDbOutcome, StickyWriteOutcome>, String> {
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    let current = sqlx::query_as::<_, (String, i64)>(
        "SELECT content, updated_at FROM sticky_notes WHERE id = ?1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    let Some((committed, actual_updated_at)) = current else {
        return Ok(Err(StickyWriteOutcome::NotFound));
    };
    if actual_updated_at != expected_updated_at {
        return Ok(Err(StickyWriteOutcome::Conflict { actual_updated_at }));
    }

    let outcome = if discard_blank && final_content.trim_matches(char::is_whitespace).is_empty() {
        let deleted = sqlx::query("DELETE FROM sticky_notes WHERE id = ?1 AND updated_at = ?2")
            .bind(id)
            .bind(expected_updated_at)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected();
        if deleted == 0 {
            return Ok(Err(StickyWriteOutcome::Conflict { actual_updated_at }));
        }
        StickyCloseDbOutcome::Discarded
    } else {
        // 正文没变就只收起，不产生新版本：可见性不是正文。两条语句都是静态字面量。
        let updated_at = if final_content == committed {
            sqlx::query_scalar::<_, i64>(
                "UPDATE sticky_notes
                 SET visible = 0
                 WHERE id = ?1 AND updated_at = ?2
                 RETURNING updated_at",
            )
            .bind(id)
            .bind(expected_updated_at)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| e.to_string())?
        } else {
            let now = chrono::Utc::now().timestamp();
            sqlx::query_scalar::<_, i64>(
                "UPDATE sticky_notes
                 SET content = ?1, visible = 0,
                     updated_at = CASE WHEN updated_at >= ?2 THEN updated_at + 1 ELSE ?2 END
                 WHERE id = ?3 AND updated_at = ?4
                 RETURNING updated_at",
            )
            .bind(final_content)
            .bind(now)
            .bind(id)
            .bind(expected_updated_at)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| e.to_string())?
        };
        match updated_at {
            Some(updated_at) => StickyCloseDbOutcome::Collapsed { updated_at },
            None => return Ok(Err(StickyWriteOutcome::Conflict { actual_updated_at })),
        }
    };
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(Ok(outcome))
}

/// 永久移除便签：删除与登记已移除 id 在同一事务提交（0.31.11）。
///
/// `expected_updated_at` 是确认移除时的 revision：过期时整个事务不生效，返回
/// Conflict——另一个入口已经改过这条便签，移除决定要按最新内容重新确认。
/// 语义与 [`collapse_note`] 的内层错误一致。
pub async fn remove(
    pool: &SqlitePool,
    id: &str,
    expected_updated_at: i64,
) -> Result<StickyWriteOutcome, String> {
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    let current =
        sqlx::query_scalar::<_, i64>("SELECT updated_at FROM sticky_notes WHERE id = ?1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    let Some(actual_updated_at) = current else {
        return Ok(StickyWriteOutcome::NotFound);
    };
    if actual_updated_at != expected_updated_at {
        return Ok(StickyWriteOutcome::Conflict { actual_updated_at });
    }
    sqlx::query("DELETE FROM sticky_notes WHERE id = ?1 AND updated_at = ?2")
        .bind(id)
        .bind(expected_updated_at)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("INSERT OR IGNORE INTO sticky_removed_notes (id, removed_at) VALUES (?1, ?2)")
        .bind(id)
        .bind(chrono::Utc::now().timestamp())
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    tracing::info!(sticky_id = %id, "便签已永久移除：删除与移除登记同事务提交");
    Ok(StickyWriteOutcome::Applied { updated_at: expected_updated_at })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    /// 一个内存库，加上一个放得下备份的临时目录。
    struct Fixture {
        pool: SqlitePool,
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn backup(&self) -> PathBuf {
            self.dir.path().join(PRE_MIGRATION_BACKUP)
        }

        /// 0.31.8 及更早版本的便签表：桌面、隐藏、未固定、回收站各一条，另一条回收站
        /// 便签已过 30 天。固定与否在面板侧栏的 JSON 里，对库而言只是又一条桌面便签。
        async fn legacy() -> Self {
            let pool = SqlitePoolOptions::new()
                .max_connections(1)
                .connect("sqlite::memory:")
                .await
                .unwrap();
            sqlx::query(CREATE_BACKUP_TABLE)
                .execute(&pool)
                .await
                .unwrap();
            let now = chrono::Utc::now().timestamp();
            // 旧版的两条清理：启动时删隐藏便签，以及 30 天后删回收站便签。
            sqlx::query(
                "INSERT INTO sticky_notes (id, content, color, visible, x, y, width, height, created_at, updated_at, trashed, deleted_at)
                 VALUES
                 ('desktop',   '桌面正文',   'yellow', 1, 10,  11,  280, 320, 1, 100, 0, NULL),
                 ('hidden',    '隐藏正文',   'pink',   0, 20,  21,  300, 340, 2, 101, 0, NULL),
                 ('unpinned',  '未固定正文', 'blue',   1, 30,  31,  310, 350, 3, 102, 0, NULL),
                 ('trashed',   '回收站正文', 'green',  1, 40,  41,  320, 360, 4, 103, 1, ?1),
                 ('expired',   '过期回收',   'gray',   0, -50, -51, 330, 370, 5, 104, 1, ?2)",
            )
            .bind(now - 3 * 86400)
            .bind(now - 31 * 86400)
            .execute(&pool)
            .await
            .unwrap();
            Self {
                pool,
                dir: tempfile::tempdir().unwrap(),
            }
        }

        /// 已经是新版的空库。
        async fn fresh() -> Self {
            let fixture = Self {
                pool: SqlitePoolOptions::new()
                    .max_connections(1)
                    .connect("sqlite::memory:")
                    .await
                    .unwrap(),
                dir: tempfile::tempdir().unwrap(),
            };
            init_db(&fixture.pool, fixture.dir.path()).await.unwrap();
            fixture
        }

        /// 连同遗留两列读出整张表，用于对照备份与迁移前的状态。
        async fn legacy_rows(&self) -> Vec<LegacyRow> {
            sqlx::query_as::<_, LegacyRow>(LEGACY_SELECT)
                .fetch_all(&self.pool)
                .await
                .unwrap()
        }

        async fn backup_rows(&self) -> Vec<LegacyRow> {
            let options = SqliteConnectOptions::new()
                .filename(self.backup())
                .read_only(true);
            let mut backup = sqlx::SqliteConnection::connect_with(&options)
                .await
                .unwrap();
            let rows = read_legacy_rows(&mut backup).await.unwrap();
            backup.close().await.unwrap();
            rows
        }

        /// 旧版启动时对便签表做的两条清理。
        async fn run_legacy_startup(&self) {
            sqlx::query("DELETE FROM sticky_notes WHERE visible = 0 AND trashed = 0")
                .execute(&self.pool)
                .await
                .unwrap();
            let cutoff = chrono::Utc::now().timestamp() - 30 * 86400;
            sqlx::query(
                "DELETE FROM sticky_notes WHERE trashed = 1 AND deleted_at IS NOT NULL AND deleted_at < ?1",
            )
            .bind(cutoff)
            .execute(&self.pool)
            .await
            .unwrap();
        }

        async fn raw_get(&self, id: &str) -> Option<LegacyRow> {
            sqlx::query_as::<_, LegacyRow>(
                "SELECT id, content, format, color, visible, x, y, width, height, always_on_top, created_at, updated_at, trashed, deleted_at FROM sticky_notes WHERE id = ?1",
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .unwrap()
        }
    }

    #[test]
    fn color_roundtrip() {
        for c in [
            StickyColor::Theme,
            StickyColor::Yellow,
            StickyColor::Pink,
            StickyColor::Purple,
            StickyColor::Blue,
            StickyColor::Green,
            StickyColor::Gray,
        ] {
            assert_eq!(StickyColor::from_str(c.as_str()), c);
        }
    }

    #[test]
    fn color_default_is_yellow() {
        assert_eq!(StickyColor::default(), StickyColor::Yellow);
    }

    #[test]
    fn format_roundtrip() {
        assert_eq!(
            StickyFormat::from_str(StickyFormat::Plain.as_str()),
            StickyFormat::Plain
        );
        assert_eq!(
            StickyFormat::from_str(StickyFormat::Markdown.as_str()),
            StickyFormat::Markdown
        );
    }

    #[test]
    fn generate_id_has_prefix() {
        let id = generate_id();
        assert!(id.starts_with("sticky_"));
    }

    async fn insert_note(pool: &SqlitePool, id: &str) -> StickyNote {
        let note = StickyNote {
            id: id.into(),
            content: "before".into(),
            format: StickyFormat::Plain,
            color: StickyColor::Yellow,
            visible: true,
            x: 0,
            y: 0,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            always_on_top: true,
            created_at: 0,
            updated_at: 0,
        };
        create(pool, &note).await.unwrap();
        get(pool, id).await.unwrap()
    }

    #[tokio::test]
    async fn upgrade_keeps_every_note_and_collapses_only_what_was_hidden_or_trashed() {
        let fixture = Fixture::legacy().await;
        init_db(&fixture.pool, fixture.dir.path()).await.unwrap();

        let notes = list(&fixture.pool).await;
        let by_id = |id: &str| notes.iter().find(|note| note.id == id).unwrap();
        // 旧版的「可见 = 桌面、隐藏 = 仅管理页」之外，又多了一批从回收站回来的便签。
        assert_eq!(notes.len(), 5, "隐藏、过期与回收站便签都还在");
        assert!(
            by_id("desktop").visible && by_id("unpinned").visible,
            "在桌面的留在桌面"
        );
        for id in ["hidden", "trashed", "expired"] {
            assert!(!by_id(id).visible, "{id} 保持收起");
        }
        // ID、正文、颜色与几何原样保留。
        let hidden = by_id("hidden");
        assert_eq!(hidden.content, "隐藏正文");
        assert_eq!(hidden.color, StickyColor::Pink);
        assert_eq!(
            (hidden.x, hidden.y, hidden.width, hidden.height),
            (20, 21, 300, 340)
        );
        let expired = by_id("expired");
        assert_eq!((expired.x, expired.y), (-50, -51), "副屏负坐标几何保留");
        assert_eq!(expired.color, StickyColor::Gray);
        // 遗留列归零：之后没有哪条便签再被当成「回收站里的」。
        assert!(
            fixture
                .legacy_rows()
                .await
                .iter()
                .all(|row| row.trashed == 0 && row.deleted_at.is_none())
        );
        assert_eq!(
            fixture.raw_get("expired").await.unwrap().note.content,
            "过期回收",
            "30 天回收清理已停用：过期的回收站便签没有被删"
        );
    }

    #[tokio::test]
    async fn migration_is_backed_up_once_and_repeated_upgrades_change_nothing() {
        let fixture = Fixture::legacy().await;
        init_db(&fixture.pool, fixture.dir.path()).await.unwrap();
        let backup = std::fs::read(fixture.backup()).unwrap();
        // 备份是迁移前的原貌：回收站便签仍是回收站便签，隐藏便签的几何没动。
        let backed_up = fixture.backup_rows().await;
        assert_eq!(backed_up.len(), 5);
        let trashed = backed_up
            .iter()
            .find(|row| row.note.id == "trashed")
            .unwrap();
        assert_eq!(
            (
                trashed.note.visible,
                trashed.trashed,
                trashed.deleted_at.is_some()
            ),
            (true, 1, true),
            "回收站便签在备份里仍是回收站便签"
        );
        assert!(
            backed_up
                .iter()
                .any(|row| row.note.id == "hidden" && !row.note.visible && row.trashed == 0)
        );

        let after_first = fixture.legacy_rows().await;
        init_db(&fixture.pool, fixture.dir.path()).await.unwrap();
        init_db(&fixture.pool, fixture.dir.path()).await.unwrap();
        assert_eq!(fixture.legacy_rows().await, after_first, "升级两次结果一致");
        assert_eq!(
            std::fs::read(fixture.backup()).unwrap(),
            backup,
            "重试与重启都不覆盖备份"
        );
        let markers: Vec<(String,)> = sqlx::query_as("SELECT name FROM sticky_migrations")
            .fetch_all(&fixture.pool)
            .await
            .unwrap();
        assert_eq!(markers, vec![(TRASH_TO_COLLAPSED.to_string(),)]);
        // 临时文件都已改名，目录里只有备份本身。
        let left: Vec<_> = std::fs::read_dir(fixture.dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, [PRE_MIGRATION_BACKUP.to_string()]);
    }

    #[tokio::test]
    async fn a_failed_migration_leaves_no_marker_and_is_retried() {
        let fixture = Fixture::legacy().await;
        // 备份目录的位置被一个文件占住，备份写不下去：迁移不继续，标记不提交。
        let blocked = fixture.dir.path().join("blocked");
        std::fs::write(&blocked, b"not a directory").unwrap();
        let error = init_db(&fixture.pool, &blocked).await.unwrap_err();
        assert!(!error.is_empty());
        let markers: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sticky_migrations")
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        assert_eq!(markers, 0, "失败的迁移没有留下完成标记");
        assert_eq!(
            fixture.raw_get("trashed").await.unwrap().trashed,
            1,
            "回收站便签原样未动"
        );

        // 目录可用后重试：这一次备份、转换与标记一起落下。
        init_db(&fixture.pool, fixture.dir.path()).await.unwrap();
        assert!(fixture.backup().exists());
        assert_eq!(fixture.raw_get("trashed").await.unwrap().trashed, 0);
    }

    #[tokio::test]
    async fn an_unreadable_backup_does_not_authorize_first_migration() {
        let fixture = Fixture::legacy().await;
        std::fs::write(fixture.backup(), b"incomplete backup").unwrap();

        assert!(init_db(&fixture.pool, fixture.dir.path()).await.is_err());
        assert_eq!(fixture.raw_get("trashed").await.unwrap().trashed, 1);
        let markers: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sticky_migrations")
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        assert_eq!(markers, 0);
    }

    #[tokio::test]
    async fn notes_deleted_by_a_downgraded_version_come_back_collapsed() {
        let fixture = Fixture::legacy().await;
        init_db(&fixture.pool, fixture.dir.path()).await.unwrap();

        // 降级到旧版并启动：已收起的活跃便签被它删掉。
        fixture.run_legacy_startup().await;
        let remaining: Vec<String> = list(&fixture.pool)
            .await
            .into_iter()
            .map(|note| note.id)
            .collect();
        assert_eq!(remaining, ["unpinned", "desktop"], "旧版只留下桌面上的便签");

        // 再升级：备份里还在、库里没有的便签回到便签栏，保持收起，内容与几何不变。
        init_db(&fixture.pool, fixture.dir.path()).await.unwrap();
        let notes = list(&fixture.pool).await;
        assert_eq!(notes.len(), 5);
        for id in ["hidden", "trashed", "expired"] {
            let note = notes.iter().find(|note| note.id == id).unwrap();
            assert!(!note.visible, "{id} 收起着回来");
        }
        let hidden = notes.iter().find(|note| note.id == "hidden").unwrap();
        assert_eq!(
            (hidden.content.as_str(), &hidden.color, (hidden.x, hidden.y)),
            ("隐藏正文", &StickyColor::Pink, (20, 21))
        );
        assert_eq!(
            fixture.raw_get("desktop").await.unwrap().note.content,
            "桌面正文",
            "一直在桌面的便签没有被重建"
        );

        // 没有再丢过便签时，恢复什么都不做。
        assert_eq!(
            restore_missing_notes(&fixture.pool, &fixture.backup())
                .await
                .unwrap(),
            0
        );
        assert_eq!(list(&fixture.pool).await.len(), 5);
    }

    #[tokio::test]
    async fn removal_is_recorded_in_the_same_transaction_and_checked_against_the_revision() {
        let fixture = Fixture::fresh().await;
        let pool = &fixture.pool;
        let note = insert_note(pool, "doomed").await;

        // 版本过期：整个事务不生效，便签还在，也没有移除登记。
        assert_eq!(
            remove(pool, "doomed", note.updated_at - 1).await.unwrap(),
            StickyWriteOutcome::Conflict { actual_updated_at: note.updated_at }
        );
        assert!(get(pool, "doomed").await.is_some());
        let removed: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sticky_removed_notes")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(removed, 0);

        // 不存在的便签报 NotFound。
        assert_eq!(
            remove(pool, "missing", 1).await.unwrap(),
            StickyWriteOutcome::NotFound
        );

        // 版本对上：便签删除，移除登记同事务落下。
        assert!(matches!(
            remove(pool, "doomed", note.updated_at).await.unwrap(),
            StickyWriteOutcome::Applied { .. }
        ));
        assert!(get(pool, "doomed").await.is_none());
        let removed: Vec<(String,)> = sqlx::query_as("SELECT id FROM sticky_removed_notes")
            .fetch_all(pool)
            .await
            .unwrap();
        assert_eq!(removed, [("doomed".to_string(),)]);
    }

    #[tokio::test]
    async fn notes_removed_by_the_user_do_not_come_back_from_the_backup() {
        let fixture = Fixture::legacy().await;
        init_db(&fixture.pool, fixture.dir.path()).await.unwrap();

        // 用户永久移除两条：一条在桌面上，一条已收起。
        let desktop = get(&fixture.pool, "desktop").await.unwrap();
        let hidden = get(&fixture.pool, "hidden").await.unwrap();
        assert!(matches!(
            remove(&fixture.pool, "desktop", desktop.updated_at).await.unwrap(),
            StickyWriteOutcome::Applied { .. }
        ));
        assert!(matches!(
            remove(&fixture.pool, "hidden", hidden.updated_at).await.unwrap(),
            StickyWriteOutcome::Applied { .. }
        ));

        // 降级到旧版再升级：旧版删掉剩余的已收起便签，备份里被移除过的两条不再回来，
        // 其余缺失的照原规则找回（保持收起）。
        fixture.run_legacy_startup().await;
        init_db(&fixture.pool, fixture.dir.path()).await.unwrap();
        let notes = list(&fixture.pool).await;
        let by_id = |id: &str| notes.iter().find(|note| note.id == id);
        assert!(by_id("desktop").is_none(), "移除过的便签不从备份恢复");
        assert!(by_id("hidden").is_none(), "移除过的便签不从备份恢复");
        assert!(
            by_id("unpinned").is_some_and(|note| note.visible),
            "一直在桌面上的便签原样保留"
        );
        for id in ["trashed", "expired"] {
            let note = by_id(id).unwrap_or_else(|| panic!("{id} 照常找回"));
            assert!(!note.visible, "{id} 保持收起");
        }
    }

    #[tokio::test]
    async fn a_fresh_install_writes_no_backup_and_still_restores_without_one() {
        let fixture = Fixture::fresh().await;
        assert!(!fixture.backup().exists(), "没有旧数据就不产生备份文件");
        insert_note(&fixture.pool, "fresh").await;
        assert_eq!(
            restore_missing_notes(&fixture.pool, &fixture.backup())
                .await
                .unwrap(),
            0
        );
        assert_eq!(list(&fixture.pool).await.len(), 1);
    }

    #[tokio::test]
    async fn optimistic_update_is_monotonic_and_detects_conflict() {
        let fixture = Fixture::fresh().await;
        let pool = &fixture.pool;
        let note = insert_note(pool, "s1").await;

        let first = update_content(pool, "s1", "first", Some(note.updated_at))
            .await
            .unwrap();
        let StickyWriteOutcome::Applied { updated_at } = first else {
            panic!("expected applied")
        };
        assert!(updated_at > note.updated_at);

        let stale = update_content(pool, "s1", "stale", Some(note.updated_at))
            .await
            .unwrap();
        assert_eq!(
            stale,
            StickyWriteOutcome::Conflict {
                actual_updated_at: updated_at
            }
        );
        assert_eq!(get(pool, "s1").await.unwrap().content, "first");
    }

    #[tokio::test]
    async fn writes_on_a_missing_note_report_not_found() {
        let fixture = Fixture::fresh().await;
        let pool = &fixture.pool;
        assert_eq!(
            update_content(pool, "missing", "x", None).await.unwrap(),
            StickyWriteOutcome::NotFound
        );
        assert_eq!(
            update_geometry(pool, "missing", 1, 2, 300, 400)
                .await
                .unwrap(),
            StickyWriteOutcome::NotFound
        );
        assert_eq!(
            collapse_note(pool, "missing", "x", 1, false)
                .await
                .unwrap()
                .unwrap_err(),
            StickyWriteOutcome::NotFound
        );
    }

    #[tokio::test]
    async fn hiding_requires_the_saved_content_revision() {
        let fixture = Fixture::fresh().await;
        let pool = &fixture.pool;
        let note = insert_note(pool, "hide").await;
        let StickyWriteOutcome::Applied { updated_at } =
            update_content(pool, &note.id, "newer body", Some(note.updated_at))
                .await
                .unwrap()
        else {
            panic!("expected content update");
        };
        assert_eq!(
            set_visible_checked(pool, &note.id, false, Some(note.updated_at))
                .await
                .unwrap(),
            StickyWriteOutcome::Conflict {
                actual_updated_at: updated_at
            },
        );
        assert!(get(pool, &note.id).await.unwrap().visible);
        assert!(matches!(
            set_visible_checked(pool, &note.id, false, Some(updated_at))
                .await
                .unwrap(),
            StickyWriteOutcome::Applied { .. }
        ));
        let hidden = get(pool, &note.id).await.unwrap();
        assert!(!hidden.visible);
        assert_eq!(hidden.content, "newer body");
    }

    #[tokio::test]
    async fn geometry_update_changes_revision_and_values() {
        let fixture = Fixture::fresh().await;
        let pool = &fixture.pool;
        let note = insert_note(pool, "geometry").await;
        let outcome = update_geometry(pool, &note.id, 10, 20, 320, 440)
            .await
            .unwrap();
        let StickyWriteOutcome::Applied { updated_at } = outcome else {
            panic!("expected applied")
        };
        assert!(updated_at > note.updated_at);
        let updated = get(pool, &note.id).await.unwrap();
        assert_eq!((updated.x, updated.y), (10, 20));
        assert_eq!((updated.width, updated.height), (320, 440));
    }

    #[tokio::test]
    async fn collapse_saves_the_last_edits_and_hides_in_one_write() {
        let fixture = Fixture::fresh().await;
        let pool = &fixture.pool;
        let note = insert_note(pool, "close").await;
        let collapsed = collapse_note(pool, "close", "最终内容", note.updated_at, false)
            .await
            .unwrap()
            .unwrap();
        let StickyCloseDbOutcome::Collapsed { updated_at } = collapsed else {
            panic!("expected collapsed, got {collapsed:?}")
        };
        assert!(updated_at > note.updated_at, "收起带回新的 revision");
        let closed = get(pool, "close").await.unwrap();
        assert!(!closed.visible);
        assert_eq!(closed.content, "最终内容");
        assert_eq!(closed.updated_at, updated_at, "保存与收起是同一次写入");
    }

    #[tokio::test]
    async fn closing_with_unchanged_text_only_hides() {
        let fixture = Fixture::fresh().await;
        let pool = &fixture.pool;
        let note = insert_note(pool, "same").await;
        // 正文自上次保存以来没变：只收起，不产生新版本。
        assert_eq!(
            collapse_note(pool, "same", "before", note.updated_at, false)
                .await
                .unwrap()
                .unwrap(),
            StickyCloseDbOutcome::Collapsed {
                updated_at: note.updated_at
            }
        );
        let closed = get(pool, "same").await.unwrap();
        assert!(!closed.visible);
        assert_eq!(closed.content, "before");
    }

    #[tokio::test]
    async fn collapse_with_a_stale_revision_changes_nothing() {
        let fixture = Fixture::fresh().await;
        let pool = &fixture.pool;
        let note = insert_note(pool, "stale").await;
        // 另一入口（编辑器、Capability）先写入了正文，revision 前移。
        let StickyWriteOutcome::Applied { updated_at } =
            update_content(pool, "stale", "已被他方保存的内容", Some(note.updated_at))
                .await
                .unwrap()
        else {
            panic!("expected applied")
        };
        assert_eq!(
            collapse_note(pool, "stale", "旧窗口的正文", note.updated_at, false)
                .await
                .unwrap()
                .unwrap_err(),
            StickyWriteOutcome::Conflict {
                actual_updated_at: updated_at
            }
        );
        let still = get(pool, "stale").await.unwrap();
        assert!(still.visible, "冲突时窗口内容保留，便签没有被收起");
        assert_eq!(still.content, "已被他方保存的内容");
    }

    #[tokio::test]
    async fn only_a_blank_draft_is_discarded() {
        let fixture = Fixture::fresh().await;
        let pool = &fixture.pool;

        // 本次新建、从未写过正文的空白草稿（含纯空白）：丢弃，库里不留空便签。
        let draft = insert_note(pool, "draft").await;
        let _ = update_content(pool, "draft", "  \n\t ", Some(draft.updated_at))
            .await
            .unwrap();
        let draft = get(pool, "draft").await.unwrap();
        assert_eq!(
            collapse_note(pool, "draft", "  \n\t ", draft.updated_at, true)
                .await
                .unwrap()
                .unwrap(),
            StickyCloseDbOutcome::Discarded
        );
        assert!(get(pool, "draft").await.is_none());

        // 草稿里已经有了内容：不丢弃，照常保存并收起。
        let written = insert_note(pool, "written").await;
        assert!(matches!(
            collapse_note(pool, "written", "写过的", written.updated_at, true)
                .await
                .unwrap()
                .unwrap(),
            StickyCloseDbOutcome::Collapsed { .. }
        ));
        assert_eq!(get(pool, "written").await.unwrap().content, "写过的");

        // 已保存过的便签即使清空正文也只是收起；非 ASCII 空白同样算空白。
        let saved = insert_note(pool, "saved").await;
        let _ = update_content(pool, "saved", "\u{3000} ", Some(saved.updated_at))
            .await
            .unwrap();
        let saved = get(pool, "saved").await.unwrap();
        assert!(matches!(
            collapse_note(pool, "saved", "\u{3000} ", saved.updated_at, false)
                .await
                .unwrap()
                .unwrap(),
            StickyCloseDbOutcome::Collapsed { .. }
        ));
        assert!(!get(pool, "saved").await.unwrap().visible);

        // 同一条空白便签，只要允许丢弃就会丢：所以「是否空白草稿」只能由宿主按
        // 「本次新建、从未写过正文」来回答，不能看正文。
        let kept = insert_note(pool, "kept").await;
        update_content(pool, "kept", "", Some(kept.updated_at))
            .await
            .unwrap();
        let kept = get(pool, "kept").await.unwrap();
        assert_eq!(
            collapse_note(pool, "kept", "", kept.updated_at, true)
                .await
                .unwrap()
                .unwrap(),
            StickyCloseDbOutcome::Discarded
        );
        assert!(get(pool, "kept").await.is_none());
    }

    #[tokio::test]
    async fn visibility_never_moves_the_revision() {
        let fixture = Fixture::fresh().await;
        let pool = &fixture.pool;
        let note = insert_note(pool, "vis").await;
        // 收起与放出都不是正文：拿着这个 revision 的窗口和编辑器，之后的写入照常通过校验。
        assert_eq!(set_visible(pool, "vis", false).await.unwrap(), note.updated_at);
        assert_eq!(set_visible(pool, "vis", true).await.unwrap(), note.updated_at);
        assert!(matches!(
            update_content(pool, "vis", "收起过也照样写", Some(note.updated_at))
                .await
                .unwrap(),
            StickyWriteOutcome::Applied { .. }
        ));
        // 版本校验照常生效：带着过期版本的收起不会生效。
        assert!(matches!(
            set_visible_checked(pool, "vis", false, Some(note.updated_at))
                .await
                .unwrap(),
            StickyWriteOutcome::Conflict { .. }
        ));
    }

    #[tokio::test]
    async fn set_always_on_top_returns_monotonic_revision() {
        let fixture = Fixture::fresh().await;
        let pool = &fixture.pool;
        let note = insert_note(pool, "aot").await;
        let rev1 = set_always_on_top(pool, "aot", false).await.unwrap();
        assert!(rev1 > note.updated_at);
        let rev2 = set_always_on_top(pool, "aot", true).await.unwrap();
        assert!(rev2 > rev1);
    }

    #[tokio::test]
    async fn writes_on_a_missing_note_return_err() {
        let fixture = Fixture::fresh().await;
        let pool = &fixture.pool;
        assert!(set_visible(pool, "nope", false).await.is_err());
        assert!(set_always_on_top(pool, "nope", true).await.is_err());
    }

    #[tokio::test]
    async fn interleaved_content_and_geometry_revisions_are_monotonic() {
        // P0-1 验收：模拟“几何保存先返回 102，内容保存后返回 101”的乱序场景。
        // 前端 applyRevision 用 max() 保证 revision 不倒退。
        let fixture = Fixture::fresh().await;
        let pool = &fixture.pool;
        let note = insert_note(pool, "inter").await;

        let content_outcome = update_content(pool, "inter", "hello", Some(note.updated_at))
            .await
            .unwrap();
        let StickyWriteOutcome::Applied {
            updated_at: content_rev,
        } = content_outcome
        else {
            panic!("expected applied")
        };

        let geom_outcome = update_geometry(pool, "inter", 10, 20, 300, 400)
            .await
            .unwrap();
        let StickyWriteOutcome::Applied {
            updated_at: geom_rev,
        } = geom_outcome
        else {
            panic!("expected applied")
        };

        assert!(content_rev > note.updated_at);
        assert!(geom_rev > note.updated_at);

        let mut frontend_rev = note.updated_at;
        frontend_rev = frontend_rev.max(geom_rev);
        frontend_rev = frontend_rev.max(content_rev);
        assert_eq!(frontend_rev, geom_rev);
    }
}
