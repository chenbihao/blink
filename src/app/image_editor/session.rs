//! 图片编辑会话核心（0.31.8）——会话身份、类型化提交目标与提交分派。
//!
//! 与文本编辑的 `EditorSessionService` 同一范式（phase 0.31 §3.0 / §5.9）：宿主
//! 拥有会话身份、提交目标和“已写入”水位，前端只持有工作画布。确认时前端提交
//! 会话标识与合成后的 PNG，写到哪里由会话内保存的目标决定；目标身份（面板条目
//! id、贴图标签与版本）不经前端周转。
//!
//! 这一层不认识 Tauri：窗口、载荷与三类目标的落点都经 [`ImageEditorHost`] 注入
//! （生产实现见 [`super`]，单测传记录桩）。
//!
//! **并发纪律**：打开、提交、显式输出与取消共用一把串行门，guard 覆盖取状态 →
//! 副作用 → 落槽全程——取消不会清掉提交中的会话，迟到的旧窗口请求也进不来。
//! `std::sync::Mutex` 只保护会话槽，guard 绝不跨 `.await`。

use std::future::Future;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use super::OpenImageEditorError;

/// 会话身份：编辑器窗口的每个请求都带上它，宿主按它认请求属于哪一次打开。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionKey {
    pub(crate) session_ref: String,
    pub(crate) generation: u64,
}

/// 图片编辑的提交目标（phase 0.31 §5.9）——只描述“确认后写到哪”。
///
/// `kind` 是随会话交给前端的种类：前端按它显示确认按钮文案，提交时不必回传目标。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub(crate) enum CommitTarget {
    /// 复制到剪贴板：当前剪贴板、剪贴板历史与静态图片文件。编辑后的图片进入
    /// 既有剪贴板采集流程，历史源图和源文件保留。
    Clipboard,
    /// 应用到贴图：原窗口会话与图片版本都匹配才原位替换，保留位置及缩放。
    Pin {
        label: String,
        session: u64,
        version: u64,
    },
    /// 更新面板图片：同一条目原位更新，提升版本。
    PanelImage { id: u64, version: u64 },
}

impl CommitTarget {
    /// 随初始化脚本交给前端的目标种类。
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Clipboard => "clipboard",
            Self::Pin { .. } => "pin",
            Self::PanelImage { .. } => "panel_image",
        }
    }

    /// 同源判定键：来源身份与版本都相同才是同一份内容。剪贴板与图片文件是
    /// 一次性任务，没有稳定身份——再次打开视为别的来源。
    fn source_key(&self) -> Option<String> {
        match self {
            Self::Clipboard => None,
            Self::Pin {
                label,
                session,
                version,
            } => Some(format!("pin:{label}:{session}:{version}")),
            Self::PanelImage { id, version } => Some(format!("panel:{id}:{version}")),
        }
    }
}

/// 打开决策——纯函数产物，由 [`ImageEditorSessions::open`] 执行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenDecision {
    /// 没有活动会话：绑定新会话。
    Create,
    /// 同一来源身份与版本：聚焦已有会话，不重置编辑内容。
    Activate,
    /// 别的来源：保留当前编辑内容和目标，只把现有编辑器带到前台。
    Keep,
}

/// 打开决策纯逻辑：已有会话时，来源身份与版本都匹配才聚焦已有会话；其余
/// 一律不替换——编辑器是单会话窗口，正在编辑的内容不能被后来的请求覆盖。
pub(crate) fn decide_open(active: Option<&CommitTarget>, request: &CommitTarget) -> OpenDecision {
    let Some(active) = active else {
        return OpenDecision::Create;
    };
    match (active.source_key(), request.source_key()) {
        (Some(active_key), Some(request_key)) if active_key == request_key => OpenDecision::Activate,
        _ => OpenDecision::Keep,
    }
}

/// 一次打开的结果：是否新建了会话。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenOutcome {
    Started,
    /// 同一来源再次打开：已有会话被聚焦。
    Reactivated,
    /// 别的来源：现有编辑器的会话原样保留，窗口被带到前台。
    Kept,
}

/// 打开编辑器的来源说明：前端据此选初始化路径，宿主据此摆放窗口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditorSource<'a> {
    /// 当前剪贴板里的图片。
    Clipboard,
    /// 已存储的图片：剪贴板历史、快捷面板、图片文件。
    Stored,
    /// 仍显示着的贴图窗口。编辑器摆到它所在的屏，并在编辑期间降级它的置顶。
    Pin(&'a str),
}

impl EditorSource<'_> {
    /// 随初始化脚本交给前端的来源种类。
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Clipboard => "clipboard",
            Self::Stored => "history",
            Self::Pin(_) => "pin",
        }
    }
}

struct LiveSession {
    key: SessionKey,
    target: CommitTarget,
}

/// 图片编辑会话的运行时落点：窗口、载荷与三类提交目标。
#[async_trait::async_trait]
pub(crate) trait ImageEditorHost: Send + Sync {
    /// 按会话绑定的目标写入。失败不改会话：编辑内容留在窗口里，可重试。
    async fn commit(&self, target: &CommitTarget, png: Vec<u8>) -> Result<(), ImageEditorError>;

    /// 建立编辑载荷并显示编辑器窗口，把会话身份与目标种类交给前端。失败时
    /// 会话未建立（载荷已回滚）。
    fn show(
        &self,
        png: Vec<u8>,
        session: &SessionKey,
        target: &CommitTarget,
        source: EditorSource<'_>,
    ) -> Result<(), OpenImageEditorError>;

    /// 把现有编辑器窗口带到前台。
    fn focus(&self);

    /// 编辑载荷是否仍在。窗口被别的收尾路径关掉后为 `false`。
    fn payload_alive(&self) -> bool;

    /// 会话结束后的窗口收尾：隐藏编辑器、释放载荷、恢复被降级的贴图。幂等。
    async fn finish(&self);
}

/// 图片编辑的结构化错误：经 `CommandError` 投影后前端按 `code` 分类展示。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ImageEditorError {
    /// 请求来自已结束或已被替换的会话（迟到的旧窗口请求、重复的旧确认）。
    #[error("编辑会话已失效")]
    StaleSession,
    /// 目标在编辑期间变了：原位写入被拒绝。编辑内容仍在，可改用复制或另存为。
    #[error("内容已变化，未执行")]
    Conflict {
        /// 目标种类：`pin` / `panel_image`。
        target: &'static str,
        /// 变化的情形：`image_changed`（贴图换图）/ `entry_changed` / `entry_missing`。
        reason: &'static str,
    },
    /// 写入剪贴板失败（被占用等），可重试。
    #[error("写入剪贴板失败: {0}")]
    Clipboard(String),
    /// 保存失败：面板写盘、贴图窗口刷新或重新钉图，可重试。
    #[error("保存失败: {0}")]
    Storage(String),
}

/// 显式输出的失败：会话身份不符，或输出本身没有完成（含用户取消另存为）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputError<E> {
    /// 请求不属于当前会话：没有执行，也不动当前会话。
    Stale,
    /// 输出失败；会话保留，编辑内容仍在。
    Failed(E),
}

/// 单活动图片编辑会话。
#[derive(Default)]
pub(crate) struct ImageEditorSessions {
    active: Mutex<Option<LiveSession>>,
    /// 最近一次提交成功的会话：同一会话的重复确认直接返回，不再写入。
    last_committed: Mutex<Option<SessionKey>>,
    generation: AtomicU64,
    /// 打开、提交、显式输出与取消的串行门。
    gate: tokio::sync::Mutex<()>,
}

impl ImageEditorSessions {
    /// 有活动会话。入口在取图前先看一眼，免得为一次注定只是聚焦的请求去读大图；
    /// 最终取舍仍由 [`Self::open`] 在门内决定。
    pub(crate) fn is_active(&self) -> bool {
        self.lock().as_ref().is_some()
    }

    /// 绑定会话并显示编辑器；已有会话时按 [`decide_open`] 聚焦或保留。
    pub(crate) async fn open(
        &self,
        png: Vec<u8>,
        source: EditorSource<'_>,
        target: CommitTarget,
        host: &dyn ImageEditorHost,
    ) -> Result<OpenOutcome, OpenImageEditorError> {
        let _gate = self.gate.lock().await;
        self.release_orphaned(host).await;
        let decision = {
            let guard = self.lock();
            decide_open(guard.as_ref().map(|live| &live.target), &target)
        };
        match decision {
            OpenDecision::Create => {
                let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
                let key = SessionKey {
                    session_ref: generate_session_ref(),
                    generation,
                };
                host.show(png, &key, &target, source)?;
                *self.lock() = Some(LiveSession { key, target });
                Ok(OpenOutcome::Started)
            }
            OpenDecision::Activate => {
                host.focus();
                Ok(OpenOutcome::Reactivated)
            }
            OpenDecision::Keep => {
                host.focus();
                Ok(OpenOutcome::Kept)
            }
        }
    }

    /// 确认：按会话内保存的目标写入，成功即结束会话。重复确认最多写入一次；
    /// 失败时编辑内容和会话都保留。
    pub(crate) async fn commit(
        &self,
        key: &SessionKey,
        png: Vec<u8>,
        host: &dyn ImageEditorHost,
    ) -> Result<(), ImageEditorError> {
        let _gate = self.gate.lock().await;
        // 双击、丢失响应后的重试：同一会话已经写过了，不再写入。
        if self.last_committed().as_ref() == Some(key) {
            tracing::debug!(session_ref = %key.session_ref, "image editor commit: 重复确认，已写入过");
            return Ok(());
        }
        let Some(target) = self.live_target(key) else {
            return Err(ImageEditorError::StaleSession);
        };
        host.commit(&target, png).await?;
        self.clear();
        *self.last_committed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(key.clone());
        host.finish().await;
        Ok(())
    }

    /// 会话内的显式输出（复制到剪贴板、另存为、钉图）：身份匹配才执行，输出
    /// 完成即结束会话。输出没有完成（含用户取消另存为）时会话保留。
    ///
    /// `key` 为 `None` 表示请求不来自已绑定的会话（例如图片没能载入、前端没有
    /// 会话身份）：按取消编辑器的收尾请求处理，作用于当前会话。
    pub(crate) async fn output<T, E, F>(
        &self,
        key: Option<&SessionKey>,
        host: &dyn ImageEditorHost,
        output: F,
    ) -> Result<T, OutputError<E>>
    where
        F: Future<Output = Result<T, E>>,
    {
        let _gate = self.gate.lock().await;
        if let Some(key) = key
            && self.live_target(key).is_none()
        {
            return Err(OutputError::Stale);
        }
        let value = output.await.map_err(OutputError::Failed)?;
        self.clear();
        host.finish().await;
        Ok(value)
    }

    /// 取消：结束会话，不写入。带身份的迟到取消（会话已结束或已被别的来源
    /// 替换）不动当前会话——窗口里现在是别人的编辑。
    pub(crate) async fn cancel(&self, key: Option<&SessionKey>, host: &dyn ImageEditorHost) {
        let _gate = self.gate.lock().await;
        if let Some(key) = key
            && self.live_target(key).is_none()
        {
            tracing::debug!(session_ref = %key.session_ref, "image editor cancel: 会话已失效，忽略迟到的取消");
            return;
        }
        self.clear();
        host.finish().await;
    }

    /// 窗口被别的收尾路径关掉（载荷已释放）后留下的会话槽：按结束处理，不让
    /// 它把之后的每一次打开都判成“已有会话”。
    async fn release_orphaned(&self, host: &dyn ImageEditorHost) {
        if self.is_active() && !host.payload_alive() {
            tracing::debug!("image editor session: 载荷已释放，回收遗留的会话");
            self.clear();
            host.finish().await;
        }
    }

    fn last_committed(&self) -> std::sync::MutexGuard<'_, Option<SessionKey>> {
        self.last_committed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn live_target(&self, key: &SessionKey) -> Option<CommitTarget> {
        self.lock()
            .as_ref()
            .filter(|live| &live.key == key)
            .map(|live| live.target.clone())
    }

    fn clear(&self) {
        *self.lock() = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<LiveSession>> {
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// 生成不可猜测的会话引用：纳秒时间戳 + 进程内单调计数（本地单用户威胁模型）。
fn generate_session_ref() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default() as u64;
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("ie_{nanos:016x}{seq:04x}")
}
