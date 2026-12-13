//! 桌面便签域（0.16.7；0.31.9 便签统一管理）。
//!
//! 架构定位：domain 层负责业务规则（关闭与收起、空白草稿判定、恢复策略、日志隐私），
//! infra/data/sticky.rs 负责纯 DB 读写。
//!
//! **不 use tauri**——domain 保持框架无关（0.15 收敛铁则）。
//! IPC 桥接在 app/commands/sticky.rs。
//!
//! 设计见 phases/0.16-clipboard-polish.md §3.8-§3.10 与 phases/0.31 §5.10。

pub use blink_infra::data::sticky::{StickyColor, StickyFormat, StickyNote};

use sqlx::SqlitePool;
use std::collections::HashSet;
use std::sync::Mutex;

/// 便签错误——可序列化，IPC 边界保留 `kind` 字段供前端分类展示（spec §4.1）。
///
/// domain 层用此类型替代 `Result<_, String>`；command 层经
/// `CommandError::from(StickyError)` 投影为稳定 `{code, message, detail, retryable}`
/// wire schema（app/command_error.rs）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StickyError {
    /// 数据库错误（连接失败 / 约束冲突 / 序列化失败等）。
    #[error("数据库错误: {detail}")]
    Db { detail: String },
    /// 便签不存在（id 无效或已被丢弃）。
    #[error("便签不存在: {id}")]
    NotFound { id: String },
    /// 乐观并发冲突，调用方应重新读取后再决定是否更新。
    #[error("便签已被修改: {id}（期望版本 {expected_updated_at}，当前版本 {actual_updated_at}）")]
    Conflict {
        id: String,
        expected_updated_at: i64,
        actual_updated_at: i64,
    },
}

/// 便签正文变更来源；用于前端去重/刷新，不携带正文。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StickyChangeSource {
    UserWindow,
    ContentEditor,
    Capability,
}

impl StickyChangeSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserWindow => "sticky",
            Self::ContentEditor => "content-editor",
            Self::Capability => "capability",
        }
    }
}

/// 跨 DB、窗口与事件通知的便签编排错误。
#[derive(Debug, thiserror::Error)]
pub enum StickyWorkflowError {
    #[error(transparent)]
    Sticky(#[from] StickyError),
    #[error("便签界面同步失败: {detail}")]
    SideEffect { detail: String },
}

/// 关闭便签的结果（0.20.0 引入原子关闭；0.31.9 改为保存并收起）。
///
/// `close_note` 在一次提交内完成 revision 校验、最终保存和收起或丢弃的决策。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StickyCloseOutcome {
    /// 便签已收起；`updated_at` 是便签此时的 revision（正文有变时是新的）。
    Collapsed { updated_at: i64 },
    /// 本次新建、从未写过正文的空白草稿已丢弃。
    Discarded,
}

impl From<blink_infra::data::sticky::StickyCloseDbOutcome> for StickyCloseOutcome {
    fn from(outcome: blink_infra::data::sticky::StickyCloseDbOutcome) -> Self {
        use blink_infra::data::sticky::StickyCloseDbOutcome;
        match outcome {
            StickyCloseDbOutcome::Collapsed { updated_at } => Self::Collapsed { updated_at },
            StickyCloseDbOutcome::Discarded => Self::Discarded,
        }
    }
}

impl From<String> for StickyError {
    fn from(s: String) -> Self {
        StickyError::Db { detail: s }
    }
}

/// 便签服务：封装保存、关闭和恢复策略。
///
/// **防抖**（§3.9）：前端做输入防抖，500ms 停顿后调后端写库。
/// 后端提供即时写库能力，不额外做防抖——防抖在调用方（前端 JS）做更合适，
/// 避免后端持有未保存状态。
///
/// **关闭**（0.31.9）：`×`、`Esc` 与窗口关闭都是保存最后一版正文后收起。只有本次
/// 运行新建、且从未写过正文的空白草稿会在关闭时直接丢弃；它们登记在
/// `blank_drafts` 里，进程重启后不再有「本次新建」的便签。
///
/// **恢复**（§3.9）：启动时异步读取所有便签，`visible=true` 的恢复窗口。
/// 恢复在主窗口服务 ready 后走旁路，不阻塞 Alt+Space。单条恢复失败只记录并跳过。
pub struct StickyService {
    history_pool: SqlitePool,
    /// 本次运行新建、且还没写过正文的便签 id。
    blank_drafts: Mutex<HashSet<String>>,
}

impl StickyService {
    pub fn new(history_pool: SqlitePool) -> Self {
        Self {
            history_pool,
            blank_drafts: Mutex::new(HashSet::new()),
        }
    }

    /// 创建新便签。空白便签登记为空白草稿，关闭时可以直接丢弃。
    pub async fn create_note(
        &self,
        content: &str,
        color: StickyColor,
    ) -> Result<StickyNote, StickyError> {
        let note = StickyNote {
            id: blink_infra::data::sticky::generate_id(),
            content: content.to_string(),
            format: StickyFormat::default(),
            color,
            visible: true,
            x: 0,
            y: 0,
            width: blink_infra::data::sticky::DEFAULT_WIDTH,
            height: blink_infra::data::sticky::DEFAULT_HEIGHT,
            always_on_top: true,
            created_at: 0,
            updated_at: 0,
        };
        blink_infra::data::sticky::create(&self.history_pool, &note)
            .await
            .map_err(|e| StickyError::Db { detail: e })?;
        // 回读：created_at / updated_at 由数据库生成，返回的实体要能直接当 revision 用。
        let created = blink_infra::data::sticky::get(&self.history_pool, &note.id)
            .await
            .unwrap_or(note);
        if is_blank(&created.content) {
            self.blank_drafts.lock().unwrap().insert(created.id.clone());
        }
        tracing::info!(
            sticky_id = %created.id,
            color = %created.color.as_str(),
            "便签已创建"
        );
        Ok(created)
    }

    /// 获取便签。
    pub async fn get_note(&self, id: &str) -> Option<StickyNote> {
        blink_infra::data::sticky::get(&self.history_pool, id).await
    }

    /// 获取一条便签；不存在与读库失败分别报错。
    pub async fn get_existing_note(&self, id: &str) -> Result<StickyNote, StickyError> {
        blink_infra::data::sticky::get_result(&self.history_pool, id)
            .await
            .map_err(|detail| StickyError::Db { detail })?
            .ok_or_else(|| StickyError::NotFound { id: id.to_string() })
    }

    /// 列出全部便签（在桌面上的与已收起的）。
    pub async fn list_notes(&self) -> Vec<StickyNote> {
        blink_infra::data::sticky::list(&self.history_pool).await
    }

    /// 更新正文；传入 revision 时执行乐观并发校验，返回新的 revision。
    ///
    /// 写入过非空正文之后，便签就不再是空白草稿。
    pub async fn update_content(
        &self,
        id: &str,
        content: &str,
        expected_updated_at: Option<i64>,
    ) -> Result<i64, StickyError> {
        use blink_infra::data::sticky::StickyWriteOutcome;

        let outcome = blink_infra::data::sticky::update_content(
            &self.history_pool,
            id,
            content,
            expected_updated_at,
        )
        .await
        .map_err(|e| StickyError::Db { detail: e })?;
        let updated_at = match outcome {
            StickyWriteOutcome::Applied { updated_at } => updated_at,
            StickyWriteOutcome::NotFound => {
                return Err(StickyError::NotFound { id: id.to_string() });
            }
            StickyWriteOutcome::Conflict { actual_updated_at } => {
                return Err(StickyError::Conflict {
                    id: id.to_string(),
                    expected_updated_at: expected_updated_at.unwrap_or_default(),
                    actual_updated_at,
                });
            }
        };
        if !is_blank(content) {
            self.blank_drafts.lock().unwrap().remove(id);
        }
        Ok(updated_at)
    }

    /// 更新便签外观（颜色 + 可选格式）。返回新的 `updated_at`。
    pub async fn update_appearance(
        &self,
        id: &str,
        color: StickyColor,
        format: Option<StickyFormat>,
    ) -> Result<i64, StickyError> {
        blink_infra::data::sticky::update_appearance(
            &self.history_pool,
            id,
            &color,
            format.as_ref(),
        )
        .await
        .map_err(|e| StickyError::Db { detail: e })?;
        let note = blink_infra::data::sticky::get(&self.history_pool, id)
            .await
            .ok_or_else(|| StickyError::NotFound { id: id.to_string() })?;
        tracing::debug!(sticky_id = %id, color = %color.as_str(), "便签外观已更新");
        Ok(note.updated_at)
    }

    /// 更新便签窗口几何。返回新的 `updated_at`。
    pub async fn update_geometry(
        &self,
        id: &str,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> Result<i64, StickyError> {
        use blink_infra::data::sticky::StickyWriteOutcome;

        let outcome = blink_infra::data::sticky::update_geometry(
            &self.history_pool,
            id,
            x,
            y,
            width,
            height,
        )
        .await
        .map_err(|detail| StickyError::Db { detail })?;
        match outcome {
            StickyWriteOutcome::Applied { updated_at } => Ok(updated_at),
            StickyWriteOutcome::NotFound => Err(StickyError::NotFound { id: id.to_string() }),
            StickyWriteOutcome::Conflict { .. } => Err(StickyError::Db {
                detail: format!("便签几何更新状态冲突: {id}"),
            }),
        }
    }

    /// 设置便签可见性。
    ///
    /// 返回便签当前的 `updated_at`。可见性不是正文：收起与放出都不推进 revision，
    /// 拿着这个 revision 的窗口和编辑器下一次写入照常通过校验（0.31.9）。
    pub async fn set_visible(&self, id: &str, visible: bool) -> Result<i64, StickyError> {
        self.write_visibility(id, visible, None).await
    }

    /// 设置便签可见性，只在便签仍是调用方读到的版本时生效。
    ///
    /// 面板收起桌面便签时用：桌面窗口先保存最后一版正文并回报新的 revision，
    /// 这里按它提交收起，迟到的收起不会盖住别处刚写入的正文。
    pub async fn set_visible_if_current(
        &self,
        id: &str,
        visible: bool,
        revision: i64,
    ) -> Result<i64, StickyError> {
        self.write_visibility(id, visible, Some(revision)).await
    }

    async fn write_visibility(
        &self,
        id: &str,
        visible: bool,
        expected_updated_at: Option<i64>,
    ) -> Result<i64, StickyError> {
        use blink_infra::data::sticky::StickyWriteOutcome;

        let outcome = blink_infra::data::sticky::set_visible_checked(
            &self.history_pool,
            id,
            visible,
            expected_updated_at,
        )
        .await
        .map_err(|detail| StickyError::Db { detail })?;
        let updated_at = match outcome {
            StickyWriteOutcome::Applied { updated_at } => updated_at,
            StickyWriteOutcome::NotFound => {
                return Err(StickyError::NotFound { id: id.to_owned() });
            }
            StickyWriteOutcome::Conflict { actual_updated_at } => {
                return Err(StickyError::Conflict {
                    id: id.to_owned(),
                    expected_updated_at: expected_updated_at.unwrap_or_default(),
                    actual_updated_at,
                });
            }
        };
        tracing::info!(sticky_id = %id, visible, updated_at, "便签可见性已变更");
        Ok(updated_at)
    }

    /// 设置便签置顶。
    ///
    /// 返回新的 `updated_at`（P0-1：前端 mutation queue 需要 revision 跟踪）。
    pub async fn set_always_on_top(
        &self,
        id: &str,
        always_on_top: bool,
    ) -> Result<i64, StickyError> {
        let updated_at =
            blink_infra::data::sticky::set_always_on_top(&self.history_pool, id, always_on_top)
                .await
                .map_err(|e| StickyError::Db { detail: e })?;
        Ok(updated_at)
    }

    /// 这条便签是否为本次新建、从未写过正文的空白草稿。
    pub fn is_blank_draft(&self, id: &str) -> bool {
        self.blank_drafts.lock().unwrap().contains(id)
    }

    /// 关闭便签（0.20.0 原子关闭；0.31.9 改为保存并收起）。
    ///
    /// 在一次提交内完成：revision 校验 → 保存最后一版正文（有变才写）→ 收起。空白草稿
    /// （见 [`Self::is_blank_draft`]）且正文为空时直接丢弃，不留一条空便签；
    /// 写过正文的便签即使被清空也只是收起。
    ///
    /// `final_content` 是窗口里的最后一版正文。便签正被独立编辑器持有编辑租约时
    /// 不走这里：那便签窗口只读，没有要保存的正文，由宿主只改可见性。
    /// 返回 `StickyCloseOutcome` 表示最终状态；冲突与存储失败走 `StickyError`，
    /// 此时窗口内容与数据库都不变。
    pub async fn close_note(
        &self,
        id: &str,
        final_content: &str,
        expected_updated_at: i64,
    ) -> Result<StickyCloseOutcome, StickyError> {
        use blink_infra::data::sticky::{StickyCloseDbOutcome, StickyWriteOutcome};

        let outcome = blink_infra::data::sticky::collapse_note(
            &self.history_pool,
            id,
            final_content,
            expected_updated_at,
            self.is_blank_draft(id),
        )
        .await
        .map_err(|e| StickyError::Db { detail: e })?;

        match outcome {
            Ok(outcome) => {
                self.blank_drafts.lock().unwrap().remove(id);
                match outcome {
                    StickyCloseDbOutcome::Collapsed { .. } => tracing::info!(
                        sticky_id = %id,
                        content_len = final_content.len(),
                        "便签已关闭：正文已保存并收起"
                    ),
                    StickyCloseDbOutcome::Discarded => {
                        tracing::info!(sticky_id = %id, "便签已关闭：空白草稿已丢弃");
                    }
                }
                Ok(outcome.into())
            }
            Err(StickyWriteOutcome::NotFound) => Err(StickyError::NotFound { id: id.to_string() }),
            Err(StickyWriteOutcome::Conflict { actual_updated_at }) => Err(StickyError::Conflict {
                id: id.to_string(),
                expected_updated_at,
                actual_updated_at,
            }),
            Err(StickyWriteOutcome::Applied { .. }) => {
                unreachable!("close_note 失败分类不含 Applied")
            }
        }
    }

    /// 永久移除便签（0.31.11）。
    ///
    /// `expected_updated_at` 是确认移除时的 revision：过期时返回 Conflict——
    /// 另一个入口已经改过这条便签，移除决定要按最新内容重新确认。删除与
    /// 已移除登记在同一事务提交（infra），迁移备份的自动恢复按登记跳过，
    /// 移除过的便签不会随旧备份回来。
    pub async fn remove_note(&self, id: &str, expected_updated_at: i64) -> Result<(), StickyError> {
        use blink_infra::data::sticky::StickyWriteOutcome;

        match blink_infra::data::sticky::remove(&self.history_pool, id, expected_updated_at)
            .await
            .map_err(|e| StickyError::Db { detail: e })?
        {
            StickyWriteOutcome::Applied { .. } => {
                self.blank_drafts.lock().unwrap().remove(id);
                Ok(())
            }
            StickyWriteOutcome::NotFound => Err(StickyError::NotFound { id: id.to_string() }),
            StickyWriteOutcome::Conflict { actual_updated_at } => Err(StickyError::Conflict {
                id: id.to_string(),
                expected_updated_at,
                actual_updated_at,
            }),
        }
    }

    /// 恢复服务：启动时异步加载所有便签。
    ///
    /// 返回 `visible=true` 的便签列表（需恢复窗口）。收起的便签不恢复窗口，
    /// 留在快捷面板的便签栏里等用户放出。
    pub async fn load_for_recovery(&self) -> Vec<StickyNote> {
        let all = blink_infra::data::sticky::list(&self.history_pool).await;
        let total = all.len();
        let visible: Vec<_> = all.into_iter().filter(|n| n.visible).collect();
        let visible_count = visible.len();
        tracing::info!(total, visible_count, "便签恢复：加载完成");
        visible
    }
}

/// 正文是否为空（按 Unicode 空白判断，与 `collapse_note` 的判定一致）。
fn is_blank(content: &str) -> bool {
    content.trim_matches(char::is_whitespace).is_empty()
}

#[cfg(test)]
mod service_tests {
    use super::*;
    use blink_infra::data::sticky::init_db;

    async fn service() -> (StickyService, tempfile::TempDir) {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        init_db(&pool, dir.path()).await.unwrap();
        (StickyService::new(pool), dir)
    }

    /// 读回便签；已被丢弃时为 None。
    async fn stored(service: &StickyService, id: &str) -> Option<StickyNote> {
        service.get_note(id).await
    }

    #[tokio::test]
    async fn a_blank_note_created_this_run_is_discarded_when_closed() {
        let (service, _dir) = service().await;
        let draft = service
            .create_note("", StickyColor::default())
            .await
            .unwrap();
        assert!(service.is_blank_draft(&draft.id));
        assert_eq!(
            service
                .close_note(&draft.id, "", draft.updated_at)
                .await
                .unwrap(),
            StickyCloseOutcome::Discarded
        );
        assert!(
            stored(&service, &draft.id).await.is_none(),
            "不留一条空便签"
        );
        assert!(!service.is_blank_draft(&draft.id));
    }

    #[tokio::test]
    async fn once_text_was_written_the_note_is_only_ever_collapsed() {
        let (service, _dir) = service().await;
        let note = service
            .create_note("", StickyColor::default())
            .await
            .unwrap();
        let revision = service
            .update_content(&note.id, "写过", Some(note.updated_at))
            .await
            .unwrap();
        assert!(!service.is_blank_draft(&note.id));
        // 写过之后又清空：仍然只是收起。
        let cleared = service
            .update_content(&note.id, "", Some(revision))
            .await
            .unwrap();
        let closed = service.close_note(&note.id, "", cleared).await.unwrap();
        let StickyCloseOutcome::Collapsed { updated_at } = closed else {
            panic!("a note that once had text is collapsed, got {closed:?}")
        };
        assert_eq!(updated_at, cleared, "正文没变：只收起，不产生新版本");
        let kept = stored(&service, &note.id).await.unwrap();
        assert!(!kept.visible);
        assert_eq!(kept.content, "");
    }

    #[tokio::test]
    async fn a_note_created_with_text_is_never_a_blank_draft() {
        let (service, _dir) = service().await;
        let note = service
            .create_note("正文", StickyColor::default())
            .await
            .unwrap();
        assert!(!service.is_blank_draft(&note.id));
        assert!(matches!(
            service
                .close_note(&note.id, "正文", note.updated_at)
                .await
                .unwrap(),
            StickyCloseOutcome::Collapsed { .. }
        ));
    }

    #[tokio::test]
    async fn moving_or_recoloring_a_blank_draft_does_not_save_it() {
        let (service, _dir) = service().await;
        let draft = service
            .create_note("", StickyColor::default())
            .await
            .unwrap();
        let moved = service
            .update_geometry(&draft.id, 40, 50, 300, 400)
            .await
            .unwrap();
        let recolored = service
            .update_appearance(&draft.id, StickyColor::Blue, None)
            .await
            .unwrap();
        assert!(
            service.is_blank_draft(&draft.id),
            "没写过正文，仍是空白草稿"
        );
        assert_eq!(
            service.close_note(&draft.id, "", recolored).await.unwrap(),
            StickyCloseOutcome::Discarded
        );
        assert!(moved < recolored);
    }

    #[tokio::test]
    async fn showing_or_hiding_never_moves_the_revision_an_editor_holds() {
        let (service, _dir) = service().await;
        let note = service
            .create_note("原稿", StickyColor::default())
            .await
            .unwrap();
        // 独立编辑器持有租约并保存了一次：它手里的 revision 就是这次保存带回的。
        let held = service
            .update_content(&note.id, "编辑器里的", Some(note.updated_at))
            .await
            .unwrap();
        assert_eq!(
            service
                .set_visible_if_current(&note.id, false, held)
                .await
                .unwrap(),
            held,
            "收起不推进 revision"
        );
        assert!(!stored(&service, &note.id).await.unwrap().visible);
        assert_eq!(
            service.set_visible(&note.id, true).await.unwrap(),
            held,
            "放出也一样"
        );
        // 编辑器带着收起之前的 revision 继续保存：不误报冲突，仍写同一条便签。
        let next = service
            .update_content(&note.id, "收起后继续写", Some(held))
            .await
            .unwrap();
        assert!(next > held);
        assert_eq!(
            stored(&service, &note.id).await.unwrap().content,
            "收起后继续写"
        );
        // 版本校验照常生效：带着过期版本的收起被拦下。
        assert!(matches!(
            service
                .set_visible_if_current(&note.id, false, held)
                .await
                .unwrap_err(),
            StickyError::Conflict { .. }
        ));
    }

    #[tokio::test]
    async fn a_stale_close_reports_conflict_and_keeps_the_note() {
        let (service, _dir) = service().await;
        let draft = service
            .create_note("", StickyColor::default())
            .await
            .unwrap();
        // 别的入口先写了正文，便签窗口手里的 revision 已过期。
        service
            .update_content(&draft.id, "他方写入", Some(draft.updated_at))
            .await
            .unwrap();
        let error = service
            .close_note(&draft.id, "", draft.updated_at)
            .await
            .unwrap_err();
        assert!(matches!(error, StickyError::Conflict { .. }));
        let kept = stored(&service, &draft.id).await.unwrap();
        assert_eq!(
            kept.content, "他方写入",
            "过期版本既不覆盖正文，也不丢掉草稿"
        );
        assert!(kept.visible);

        // 便签已经不在了：明确报不存在。
        let gone = service
            .create_note("", StickyColor::default())
            .await
            .unwrap();
        let revision = stored(&service, &gone.id).await.unwrap().updated_at;
        service.close_note(&gone.id, "", revision).await.unwrap();
        assert!(matches!(
            service
                .close_note(&gone.id, "", revision)
                .await
                .unwrap_err(),
            StickyError::NotFound { .. }
        ));
    }

    #[tokio::test]
    async fn removal_requires_the_confirmed_revision_and_is_final() {
        let (service, _dir) = service().await;
        let note = service
            .create_note("要删的便签", StickyColor::default())
            .await
            .unwrap();
        // 别的入口先改了正文：确认时的版本已过期，移除被拦下。
        let newer = service
            .update_content(&note.id, "他方写入", Some(note.updated_at))
            .await
            .unwrap();
        assert!(matches!(
            service.remove_note(&note.id, note.updated_at).await.unwrap_err(),
            StickyError::Conflict { .. }
        ));
        assert!(service.get_note(&note.id).await.is_some(), "过期版本不删除");

        // 版本对上：删除落地，再也读不到。
        service.remove_note(&note.id, newer).await.unwrap();
        assert!(service.get_note(&note.id).await.is_none());
        assert!(matches!(
            service.remove_note(&note.id, newer).await.unwrap_err(),
            StickyError::NotFound { .. }
        ));
    }

    #[tokio::test]
    async fn a_draft_from_an_earlier_run_is_collapsed_not_discarded() {
        // 重启之后没有「本次新建」的便签：同样的空白便签只是收起。
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        init_db(&pool, dir.path()).await.unwrap();
        let first = StickyService::new(pool.clone());
        let blank = first.create_note("", StickyColor::default()).await.unwrap();
        let restarted = StickyService::new(pool);
        assert!(!restarted.is_blank_draft(&blank.id));
        assert!(matches!(
            restarted
                .close_note(&blank.id, "", blank.updated_at)
                .await
                .unwrap(),
            StickyCloseOutcome::Collapsed { .. }
        ));
        assert!(stored(&restarted, &blank.id).await.is_some());
    }
}

// ── 0.20.0 derive_sticky_title ──────────────────────────────────────────────
//
// dead_code 说明：这组 Markdown 清洗 + 标题派生函数是 0.20.0 为便签窗口标题
// 准备的，当前前端走 content 截断显示标题，后端 derive 路径待消费。
// 函数互相调用组成内部闭环，整体标记 dead_code。

/// 便签标题最大字符数。
#[allow(dead_code)]
const STICKY_TITLE_MAX_CHARS: usize = 48;

/// 从便签内容派生窗口标题（0.20.0）。
///
/// 规则：
/// 1. 取第一条非空行
/// 2. 剥离常见 Markdown 前缀（`#`/`-`/`*`/`>`/`1.` 等）和行内标记（`**bold**`/`*italic*`/`~~strike~~`/`` `code` `` 等）
/// 3. 按 Unicode 字符安全截断到 48 字符
/// 4. 空内容回退本地化"便签"（locale 为 "zh" 时返回中文，其他返回 "Sticky"）
///
/// **安全要求**：对中文、emoji、组合字符安全截断（按 char，不按 byte）。
#[allow(dead_code)] // 0.20.0 标题派生：前端当前走 content 截断，后端路径待消费
pub fn derive_sticky_title(content: &str, locale: &str) -> String {
    // 1. 取第一条非空行
    let first_line = content
        .lines()
        .map(|l| l.trim_matches(|c: char| c.is_whitespace()))
        .find(|l| !l.is_empty())
        .unwrap_or("");

    // 2. 剥离 Markdown 前缀和行内标记
    let cleaned = strip_markdown(first_line);

    // 3. 截断
    let title: String = cleaned.chars().take(STICKY_TITLE_MAX_CHARS).collect();

    // 4. 空回退
    if title.is_empty() {
        return fallback_title(locale);
    }

    title
}

/// 剥离常见 Markdown 标记，返回纯文本。
#[allow(dead_code)] // 内部函数，被 derive_sticky_title 调用
fn strip_markdown(s: &str) -> String {
    let mut result = s.to_string();

    // 剥离行首 Markdown 前缀（标题 `#`/`##`/`###`、引用 `>`、列表 `-`/`*`/`+`、有序 `1.`/`2.`）
    result = strip_leading_md_prefix(&result);

    // 剥离行内标记
    // **bold** / __bold__
    result = strip_inline_pairs(&result, "**");
    result = strip_inline_pairs(&result, "__");
    // *italic* / _italic_（单字符，谨慎处理）
    result = strip_inline_pairs(&result, "*");
    result = strip_inline_pairs(&result, "_");
    // ~~strike~~
    result = strip_inline_pairs(&result, "~~");
    // `code` / ```code```
    result = strip_inline_pairs(&result, "`");

    // 剥离 Markdown 链接 [text](url) → text
    strip_md_links(&result)
}

/// 剥离行首 Markdown 前缀。
#[allow(dead_code)] // 内部函数，被 strip_markdown 调用
fn strip_leading_md_prefix(s: &str) -> String {
    let trimmed = s.trim_start();
    // 标题前缀 # / ## / ###
    if let Some(rest) = strip_heading(trimmed) {
        return rest.trim_start().to_string();
    }
    // 引用 >
    if let Some(rest) = trimmed.strip_prefix('>') {
        return rest.trim_start().to_string();
    }
    // 任务列表 - [ ] / - [x]（先于无序列表检查，因为也以 - 开头）
    if let Some(rest) = strip_task_list(trimmed) {
        return rest.trim_start().to_string();
    }
    // 无序列表 - / * / +
    if (trimmed.starts_with("- ") || trimmed.starts_with("* ") || trimmed.starts_with("+ "))
        || trimmed == "-"
        || trimmed == "*"
        || trimmed == "+"
    {
        return trimmed[1..].trim_start().to_string();
    }
    // 有序列表 1. / 2. 等
    if let Some(rest) = strip_ordered_list(trimmed) {
        return rest.trim_start().to_string();
    }
    trimmed.to_string()
}

/// 剥离 `#`/`##`/`###` 等标题前缀，返回剩余内容。
#[allow(dead_code)] // 内部函数
fn strip_heading(s: &str) -> Option<String> {
    let hash_count = s.chars().take_while(|&c| c == '#').count();
    if hash_count > 0 && hash_count <= 6 {
        let rest = &s[hash_count..];
        // 必须后跟空格或到行尾才算标题
        if rest.is_empty() || rest.starts_with(' ') {
            return Some(rest.to_string());
        }
    }
    None
}

/// 剥离有序列表前缀 `1.` / `10.` 等。
#[allow(dead_code)] // 内部函数
fn strip_ordered_list(s: &str) -> Option<String> {
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || digits.len() > 3 {
        return None;
    }
    let rest = &s[digits.len()..];
    if rest.starts_with('.') || rest.starts_with(')') {
        return Some(rest[1..].to_string());
    }
    None
}

/// 剥离任务列表前缀 `- [ ]` / `- [x]` / `* [ ]` 等。
#[allow(dead_code)] // 内部函数
fn strip_task_list(s: &str) -> Option<String> {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() >= 5 {
        // - [ ] 或 - [x]
        if (chars[0] == '-' || chars[0] == '*' || chars[0] == '+')
            && chars[1] == ' '
            && chars[2] == '['
            && (chars[3] == ' ' || chars[3].is_ascii_alphabetic())
            && chars[4] == ']'
        {
            return Some(s.chars().skip(5).collect());
        }
    }
    None
}

/// 剥离行内标记对（如 `**bold**` → `bold`）。
/// 移除所有出现的 marker 对，保留中间文本。
#[allow(dead_code)] // 内部函数
fn strip_inline_pairs(s: &str, marker: &str) -> String {
    let marker_chars: Vec<char> = marker.chars().collect();
    let chars: Vec<char> = s.chars().collect();
    let mlen = marker_chars.len();
    let mut result = String::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        // 检查是否匹配 marker
        if i + mlen <= chars.len() && chars[i..i + mlen] == marker_chars[..] {
            // 找到匹配的闭合 marker
            if let Some(end) = find_closing_marker(&chars, i + mlen, &marker_chars) {
                // 提取中间文本
                for c in &chars[i + mlen..end] {
                    result.push(*c);
                }
                i = end + mlen;
                continue;
            }
        }
        result.push(chars[i]);
        i += 1;
    }
    result
}

/// 从 start 开始查找匹配的闭合 marker。
#[allow(dead_code)] // 内部函数
fn find_closing_marker(chars: &[char], start: usize, marker: &[char]) -> Option<usize> {
    let mlen = marker.len();
    let mut i = start;
    while i + mlen <= chars.len() {
        if chars[i..i + mlen] == *marker {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// 剥离 Markdown 链接 `[text](url)` → `text`。
#[allow(dead_code)] // 内部函数
fn strip_md_links(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut result = String::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '[' {
            // 查找 ]
            if let Some(bracket_end) = find_char(&chars, i + 1, ']') {
                // 检查后面是否跟 (
                if bracket_end + 1 < chars.len() && chars[bracket_end + 1] == '(' {
                    // 提取 [text] 中的 text
                    for c in &chars[i + 1..bracket_end] {
                        result.push(*c);
                    }
                    // 跳过 [text](url)
                    if let Some(paren_end) = find_char(&chars, bracket_end + 2, ')') {
                        i = paren_end + 1;
                        continue;
                    }
                }
            }
        }
        result.push(chars[i]);
        i += 1;
    }
    result
}

/// 从 start 开始查找目标字符。
#[allow(dead_code)] // 内部函数
fn find_char(chars: &[char], start: usize, target: char) -> Option<usize> {
    (start..chars.len()).find(|&i| chars[i] == target)
}

/// 本地化回退标题。
#[allow(dead_code)] // 内部函数
fn fallback_title(locale: &str) -> String {
    match locale {
        "zh" => "便签".to_string(),
        _ => "Sticky".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_title_empty() {
        assert_eq!(derive_sticky_title("", "zh"), "便签");
        assert_eq!(derive_sticky_title("", "en"), "Sticky");
        assert_eq!(derive_sticky_title("   \n  \n  ", "zh"), "便签");
    }

    #[test]
    fn derive_title_plain_text() {
        assert_eq!(derive_sticky_title("hello world", "zh"), "hello world");
        assert_eq!(derive_sticky_title("你好世界", "zh"), "你好世界");
    }

    #[test]
    fn derive_title_first_non_empty_line() {
        assert_eq!(derive_sticky_title("\n\nhello\nworld", "zh"), "hello");
        assert_eq!(derive_sticky_title("  \n  first line", "zh"), "first line");
    }

    #[test]
    fn derive_title_strips_heading() {
        assert_eq!(derive_sticky_title("# Title", "zh"), "Title");
        assert_eq!(derive_sticky_title("## Subtitle", "zh"), "Subtitle");
        assert_eq!(derive_sticky_title("### H3", "zh"), "H3");
    }

    #[test]
    fn derive_title_strips_list() {
        assert_eq!(derive_sticky_title("- item", "zh"), "item");
        assert_eq!(derive_sticky_title("* item", "zh"), "item");
        assert_eq!(derive_sticky_title("+ item", "zh"), "item");
        assert_eq!(derive_sticky_title("1. first", "zh"), "first");
        assert_eq!(derive_sticky_title("10. tenth", "zh"), "tenth");
    }

    #[test]
    fn derive_title_strips_task_list() {
        assert_eq!(derive_sticky_title("- [ ] todo", "zh"), "todo");
        assert_eq!(derive_sticky_title("- [x] done", "zh"), "done");
        assert_eq!(derive_sticky_title("* [ ] task", "zh"), "task");
    }

    #[test]
    fn derive_title_strips_bold() {
        assert_eq!(derive_sticky_title("**bold**", "zh"), "bold");
        assert_eq!(
            derive_sticky_title("text **bold** end", "zh"),
            "text bold end"
        );
        assert_eq!(derive_sticky_title("__bold__", "zh"), "bold");
    }

    #[test]
    fn derive_title_strips_italic() {
        assert_eq!(derive_sticky_title("*italic*", "zh"), "italic");
        assert_eq!(
            derive_sticky_title("text *italic* end", "zh"),
            "text italic end"
        );
    }

    #[test]
    fn derive_title_strips_strike() {
        assert_eq!(derive_sticky_title("~~strike~~", "zh"), "strike");
        assert_eq!(
            derive_sticky_title("text ~~strike~~ end", "zh"),
            "text strike end"
        );
    }

    #[test]
    fn derive_title_strips_code() {
        assert_eq!(derive_sticky_title("`code`", "zh"), "code");
        assert_eq!(
            derive_sticky_title("text `code` end", "zh"),
            "text code end"
        );
    }

    #[test]
    fn derive_title_strips_links() {
        assert_eq!(derive_sticky_title("[text](url)", "zh"), "text");
        assert_eq!(
            derive_sticky_title("see [link](http://x.com)", "zh"),
            "see link"
        );
    }

    #[test]
    fn derive_title_strips_quote() {
        assert_eq!(derive_sticky_title("> quote", "zh"), "quote");
        assert_eq!(derive_sticky_title(">> nested", "zh"), "> nested");
    }

    #[test]
    fn derive_title_truncates_long_text() {
        let long = "a".repeat(100);
        let title = derive_sticky_title(&long, "zh");
        assert_eq!(title.chars().count(), 48);
        assert_eq!(title, "a".repeat(48));
    }

    #[test]
    fn derive_title_truncates_long_chinese() {
        let long = "你".repeat(100);
        let title = derive_sticky_title(&long, "zh");
        assert_eq!(title.chars().count(), 48);
    }

    #[test]
    fn derive_title_emoji_safe() {
        let title = derive_sticky_title("🎉🚀✨ party time", "zh");
        assert_eq!(title, "🎉🚀✨ party time");
    }

    #[test]
    fn derive_title_combined_markdown() {
        assert_eq!(derive_sticky_title("# **Bold Title**", "zh"), "Bold Title");
        assert_eq!(derive_sticky_title("- [x] ~~deleted~~", "zh"), "deleted");
        assert_eq!(
            derive_sticky_title("## [Link Title](http://x.com)", "zh"),
            "Link Title"
        );
    }

    #[test]
    fn derive_title_truncates_markdown_then_plain() {
        // 先剥离 markdown，再截断
        let long_bold = format!("**{}**", "a".repeat(100));
        let title = derive_sticky_title(&long_bold, "zh");
        assert_eq!(title.chars().count(), 48);
        assert_eq!(title, "a".repeat(48));
    }
}
