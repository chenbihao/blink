//! diagnostic 域命令（0.14.6 §2.4 从 commands.rs 拆分）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::Manager;
use tauri::Emitter;
use tauri_plugin_dialog::DialogExt;

use crate::app::update_reminder::version_gt;

/// 设置页-存储：获取四库统计信息（0.12.0 DB 四层拆分）。
///
/// 返回各库的行数 + 文件大小 + 路径，前端渲染分区展示。
#[tauri::command]
pub async fn get_storage_info(app: tauri::AppHandle) -> serde_json::Value {
    let pools = app.state::<crate::infra::data::DbPools>();

    // 历史库：history + clipboard_history + clipboard_files 行数
    let history_count = crate::infra::data::history::count(&pools.history).await;
    let clipboard_stats = crate::infra::data::clipboard::get_stats(&pools.history).await;
    let clipboard_count = clipboard_stats
        .get("total")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    // 0.26.9：文件路径历史统计（条数 + 序列化载荷）
    let clipboard_file_stats =
        crate::infra::data::clipboard_files::get_file_stats(&pools.history).await;
    let clipboard_file_count = clipboard_file_stats["file_count"].as_i64().unwrap_or(0);
    let clipboard_file_payload_bytes = clipboard_file_stats["file_payload_bytes"]
        .as_i64()
        .unwrap_or(0);

    // AI 库：ai_tool_audit 行数 + conversations/messages 行数
    let ai_audit_count = crate::infra::data::ai_audit::count(&pools.ai).await;
    let ai_conversation_count =
        crate::infra::data::conversations::count_conversations(&pools.ai).await;
    let ai_message_count = crate::infra::data::conversations::count_messages(&pools.ai).await;

    // 缓存库：performance_metrics + icon_cache 行数
    // 新代码直接用 data 层真源（utils::perf 的 count 是 re-export，仅兼容旧调用点）
    let perf_count = crate::infra::data::perf::count(&pools.cache).await;
    let icon_cache_count = crate::infra::data::icon_cache::count(&pools.cache).await;

    // 0.17.0: 剪贴板图片统计
    let clipboard_image_count = crate::infra::data::clipboard_images::count(&pools.cache).await;
    let clipboard_image_stats =
        crate::infra::data::clipboard_images::get_image_stats(&pools.cache).await;
    let clipboard_image_size_bytes = clipboard_image_stats["total_size_bytes"]
        .as_i64()
        .unwrap_or(0);

    // 文件大小
    let data_dir = crate::infra::utils::paths::app_data_dir();

    serde_json::json!({
        "databases": {
            "config": {
                "name": "配置库",
                "file": "blink_config.db",
                "size_bytes": db_size_bytes(&data_dir, "blink_config.db"),
                "path": data_dir.join("blink_config.db").display().to_string(),
            },
            "history": {
                "name": "历史库",
                "file": "blink_history.db",
                "size_bytes": db_size_bytes(&data_dir, "blink_history.db"),
                "path": data_dir.join("blink_history.db").display().to_string(),
                "history_count": history_count,
                "clipboard_count": clipboard_count,
                "clipboard_file_count": clipboard_file_count,
                "clipboard_file_payload_bytes": clipboard_file_payload_bytes,
            },
            "ai": {
                "name": "AI 库",
                "file": "blink_ai.db",
                "size_bytes": db_size_bytes(&data_dir, "blink_ai.db"),
                "path": data_dir.join("blink_ai.db").display().to_string(),
                "audit_count": ai_audit_count,
                "conversation_count": ai_conversation_count,
                "message_count": ai_message_count,
            },
            "cache": {
                "name": "缓存库",
                "file": "blink_cache.db",
                "size_bytes": db_size_bytes(&data_dir, "blink_cache.db"),
                "path": data_dir.join("blink_cache.db").display().to_string(),
                "perf_count": perf_count,
                "icon_cache_count": icon_cache_count,
                "clipboard_image_count": clipboard_image_count,
                "clipboard_image_size_bytes": clipboard_image_size_bytes,
            },
        },
        "data_dir": data_dir.display().to_string(),
        // 兼容旧前端字段
        "history_count": history_count,
        "db_path": data_dir.display().to_string(),
    })
}

/// 设置页-存储：打开数据文件夹（0.12.0 §2.2.7）。
///
/// 调 `ShellExecuteW("explorer", %APPDATA%\blink)` 打开数据目录。
#[tauri::command]
pub fn open_data_folder() -> Result<(), String> {
    let data_dir = crate::infra::utils::paths::app_data_dir();
    // 目录不存在时先创建，避免 explorer 打开"文档"等默认位置
    if !data_dir.exists()
        && let Err(e) = std::fs::create_dir_all(&data_dir)
    {
        return Err(format!("创建数据目录失败: {e}"));
    }
    std::process::Command::new("explorer.exe")
        .arg(&data_dir)
        .spawn()
        .map_err(|e| format!("打开文件夹失败: {e}"))?;
    Ok(())
}

/// 设置页-存储：清空缓存库（0.12.0 §2.2.7）。
///
/// 清空 performance_metrics + icon_cache 两表。均为可重建缓存，清空无风险。
/// clipboard_images 不在此清--它是用户复制的图片（用户数据），需通过独立的
/// clear_clipboard_images 按钮（有确认）清理。
#[tauri::command]
pub async fn clear_cache_db(app: tauri::AppHandle) -> Result<(), String> {
    let pools = app.state::<crate::infra::data::DbPools>();
    // 清空 performance_metrics
    crate::infra::data::perf::clear_all(&pools.cache)
        .await
        .map_err(|e| format!("清空 performance_metrics 失败: {e}"))?;
    // 清空 icon_cache
    crate::infra::data::icon_cache::clear_all(&pools.cache).await;
    // 0.16.0: VACUUM 收缩数据库文件
    let _ = crate::infra::data::compact(&pools.cache).await;
    tracing::info!("缓存库已清空（performance_metrics + icon_cache）");
    Ok(())
}

/// 设置页-存储：手动优化存储（0.17.0）。
///
/// 对四个数据库（config / history / ai / cache）无条件执行压缩
/// （VACUUM + wal_checkpoint(TRUNCATE)，WAL 模式下才能真正回收空间）。
/// 返回各库压缩前后 freelist 信息与是否成功，供前端展示。
#[tauri::command]
pub async fn optimize_storage(app: tauri::AppHandle) -> serde_json::Value {
    let pools = app.state::<crate::infra::data::DbPools>();

    let mut results = Vec::new();
    for (name, pool) in [
        ("config", &pools.config),
        ("history", &pools.history),
        ("ai", &pools.ai),
        ("cache", &pools.cache),
    ] {
        let before: (i64,) = sqlx::query_as("PRAGMA freelist_count")
            .fetch_one(pool)
            .await
            .unwrap_or((0,));
        // compact = VACUUM + wal_checkpoint(TRUNCATE)，WAL 模式下才能真正回收空间
        let (success, error) = match crate::infra::data::compact(pool).await {
            Ok(()) => (true, None),
            Err(e) => (false, Some(e)),
        };
        let after: (i64,) = sqlx::query_as("PRAGMA freelist_count")
            .fetch_one(pool)
            .await
            .unwrap_or((0,));
        tracing::info!(
            db = name,
            before = before.0,
            after = after.0,
            success,
            "optimize_storage: compact 完成"
        );
        results.push(serde_json::json!({
            "db": name,
            "freelist_before": before.0,
            "freelist_after": after.0,
            "success": success,
            "error": error,
        }));
    }

    serde_json::json!({ "results": results })
}

/// 设置页-关于：应用元信息（版本/名称/描述/仓库）。
/// 版本从 Cargo.toml 编译期注入（`CARGO_PKG_*`），tauri.conf.json 版本单独在 bundle 层使用。
/// CI release workflow 会根据 git tag 自动同步两处版本；本地开发手动维护 Cargo.toml 即可。
#[tauri::command]
pub fn get_app_info() -> serde_json::Value {
    serde_json::json!({
        "name": env!("CARGO_PKG_NAME"),
        "version": env!("CARGO_PKG_VERSION"),
        "description": env!("CARGO_PKG_DESCRIPTION"),
        "license": env!("CARGO_PKG_LICENSE"),
        "repository": env!("CARGO_PKG_REPOSITORY"),
    })
}

/// 读取网络策略的代理 URL（tauri updater 注入用，https 优先）。
///
/// 0.27.4：网络配置迁移到 `network` 分片/net 工厂后，代理统一从快照取。
fn updater_proxy_url() -> Option<String> {
    let policy = crate::infra::net::global().policy();
    policy.https.clone().or(policy.http)
}

/// 一条发布的更新说明（待更新列表与「更新日志」共用）。
#[derive(Clone, Debug, Default)]
pub(crate) struct ReleaseEntry {
    pub version: String,
    pub notes: String,
    pub release_url: String,
    /// GitHub release 的 prerelease 标记（以发布页的开关为准，不看 tag 文本）。
    /// 0.31.12：更新日志保留预发布条目，包含预发布的检查也会给出带标记的待更新列表。
    pub prerelease: bool,
}

/// 一次检查的结果（0.26.20 从 check_update command 提取，供设置页手动检查 /
/// 后台静默任务 / 主窗口内置动作三路共用）。Clone 供结果条目构造测试复用基准。
#[derive(Clone, Debug, Default)]
pub(crate) struct UpdateCheckOutcome {
    pub has_update: bool,
    pub current_version: String,
    pub latest_version: String,
    /// `latest_version` 是否为预发布版——只有包含预发布的检查可能为 true。
    pub latest_is_prerelease: bool,
    pub release_url: String,
    pub release_notes: String,
    /// 从新到旧。
    pub updates: Vec<ReleaseEntry>,
    /// 不做版本比较的最近已发布条目（含当前版本与更早版本，0.31.12 起含预发布），
    /// 供「更新日志」入口展示。镜像降级/失败路径为空。
    pub recent_updates: Vec<ReleaseEntry>,
    /// Some(错误描述) = 网络失败 / API 异常；此时 has_update 恒 false。
    pub error: Option<String>,
    /// 0.27.4 §3.6：主链（GitHub API）不可达、镜像 latest.json 判出版本。
    /// true = 版本可检查、多版本更新说明不可用；包含预发布的检查此时还表示
    /// 预发布部分未能检查（镜像清单只代表正式版）。
    pub degraded: bool,
    /// 降级详情（`degraded = true` 时必有）：主链为何失败、清单由谁应答。
    /// 0.31.26：界面文案据此如实说明原因，不再把限流、接口异常一律说成「主站不可达」。
    pub degraded_detail: Option<DegradedInfo>,
}

/// 降级详情：主链失败原因 + latest.json 的应答来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DegradedInfo {
    pub cause: MainChainCause,
    pub via: MirrorSource,
}

/// 主链（GitHub API）失败的原因分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MainChainCause {
    /// 连接层面失败：断网、DNS、TLS、超时——「主站不可达」。
    Unreachable,
    /// GitHub 匿名限流（429，或 403 且剩余额度为 0）。
    RateLimited,
    /// 其它非 2xx 响应。
    Http,
    /// 2xx 但响应体不是预期的 releases JSON。
    Parse,
}

impl MainChainCause {
    /// 前端 JSON 与日志用的稳定标识。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::RateLimited => "rate_limited",
            Self::Http => "http",
            Self::Parse => "parse",
        }
    }
}

/// latest.json 的应答来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MirrorSource {
    /// GitHub 主站自己的清单地址（`github.com/.../releases/latest/download/`）。
    Official,
    /// 加速代理。
    Proxy,
}

impl MirrorSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Official => "official",
            Self::Proxy => "proxy",
        }
    }
}

/// 主链一次尝试的失败：结构化原因 + 给用户看的描述（进「检查失败」文案）。
#[derive(Clone, Debug, thiserror::Error)]
#[error("{detail}")]
pub(crate) struct MainChainFailure {
    pub cause: MainChainCause,
    detail: String,
}

impl MainChainFailure {
    fn new(cause: MainChainCause, detail: impl Into<String>) -> Self {
        Self {
            cause,
            detail: detail.into(),
        }
    }

    fn transport(e: reqwest::Error) -> Self {
        Self::new(MainChainCause::Unreachable, e.to_string())
    }

    fn parse(e: reqwest::Error) -> Self {
        Self::new(MainChainCause::Parse, format!("响应解析失败: {e}"))
    }

    fn status(status: reqwest::StatusCode, headers: &reqwest::header::HeaderMap) -> Self {
        let cause = if is_rate_limited(status, headers) {
            MainChainCause::RateLimited
        } else {
            MainChainCause::Http
        };
        Self::new(cause, format!("GitHub API 返回 {status}"))
    }
}

/// GitHub 限流的两种形态：429，或 403 且剩余额度为 0（其它 403 不算限流）。
fn is_rate_limited(status: reqwest::StatusCode, headers: &reqwest::header::HeaderMap) -> bool {
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return true;
    }
    status == reqwest::StatusCode::FORBIDDEN
        && headers
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            == Some("0")
}

/// 检查 GitHub Release 是否有新版本（0.26.20 提取为共享函数；0.27.4 降级改造）。
///
/// 主链（§3.6）：GitHub API `/repos/{owner/repo}/releases?per_page=10`（时间倒序）
/// → 取第一条非 prerelease 为「最新发布版」→ `version_gt` 比较；全部大于当前
/// 版本的已发布条目作为 `updates` 数组（跳版升级可见中间各版内容）。
///
/// **包含预发布**（0.31.12，`include_prerelease = true`）：不再跳过 prerelease，
/// 在高于当前版本的发布里取版本号最高者为最新版，待更新列表按版本号降序。
/// 只有设置页「检查预发布版」传 true；后台静默检查与主窗口动作只看正式版。
///
/// **三级检查**（0.31.26 修订，编排见 [`run_update_check`]）：主链直连 → 主链经
/// 代理重试（同一个接口地址加代理前缀，数据与直连完全相同，拿到即全量结果）
/// → 镜像 `latest.json` **只判版本**（`degraded = true`，版本可检查、说明不可用）。
/// 镜像也全失败才是「检查失败」，不能报「已是最新」。镜像清单只代表正式版，
/// 包含预发布的检查同样降级为正式版结果。各级逐请求限时（[`CheckTimeouts`]），
/// 整体受 [`UPDATE_CHECK_BUDGET`] 封顶。
///
/// **网络策略**：client 经 net 工厂 Update 类别——按所选 scheme 走代理，
/// 空配置显式直连（§3.5）；镜像同样遵守网络策略，不静默旁路直连。
pub(crate) async fn perform_update_check(
    _app: &tauri::AppHandle,
    include_prerelease: bool,
) -> UpdateCheckOutcome {
    let current = env!("CARGO_PKG_VERSION");
    let repo = env!("CARGO_PKG_REPOSITORY");
    // 从 "https://github.com/owner/repo" 提取 "owner/repo"
    let repo_path = repo
        .trim_start_matches("https://github.com/")
        .trim_start_matches("http://github.com/")
        .trim_end_matches('/');

    let api_url = format!("https://api.github.com/repos/{repo_path}/releases?per_page=10");
    let client = crate::infra::net::client(crate::infra::net::RequestCategory::Update);
    let plan = CheckPlan::production(&client, &api_url, repo_path);

    tokio::time::timeout(
        UPDATE_CHECK_BUDGET,
        run_update_check(&plan, repo_path, current, include_prerelease),
    )
    .await
    .unwrap_or_else(|_| error_outcome(current, "更新检查超时".to_string()))
}

/// 一次检查用到的地址与时限。生产由仓库地址展开；测试注入本地桩与短时限。
struct CheckPlan<'a> {
    client: &'a reqwest::Client,
    /// GitHub API 的 releases 列表地址（主链）。
    api_url: String,
    /// 主链失败后依次重试的「API 经代理」地址（`{代理}/{api_url}`）。
    proxied_api_urls: Vec<String>,
    /// latest.json 的候选地址（官方在前或代理在前，随「国内镜像优先」偏好）。
    manifest_urls: Vec<ManifestCandidate>,
    timeouts: CheckTimeouts,
}

/// latest.json 的一个候选地址及其身份。
struct ManifestCandidate {
    url: String,
    source: MirrorSource,
}

/// 各阶段单次请求的时限。0.31.26：逐请求限时，取代「主链 + 全部候选共用一个
/// 总预算」——一个黑洞请求就能吃光旧预算，后面的镜像永远轮不到。
#[derive(Clone, Copy)]
struct CheckTimeouts {
    /// 主链直连。
    main_chain: Duration,
    /// 每次经代理的 API 重试、每个 latest.json 候选。
    candidate: Duration,
}

impl Default for CheckTimeouts {
    fn default() -> Self {
        Self {
            // 与 Update 类别 client 自身的总超时对齐，不额外收紧主链
            main_chain: Duration::from_secs(10),
            // 正常应答的代理取 latest.json 实测 0.7–4.3s
            candidate: Duration::from_secs(6),
        }
    }
}

impl<'a> CheckPlan<'a> {
    /// 由仓库地址展开全部候选。代理清单与「国内镜像优先」偏好沿用
    /// `infra::utils::mirrors` 的同一份真源，不在此另列。
    fn production(client: &'a reqwest::Client, api_url: &str, repo_path: &str) -> Self {
        use crate::infra::utils::mirrors::{CandidateKind, github_proxy_candidates_with_identity, prefer_cn_mirror};
        let prefer = prefer_cn_mirror();
        let endpoint = format!("https://github.com/{repo_path}/releases/latest/download/latest.json");
        let manifest_urls = github_proxy_candidates_with_identity(&endpoint, prefer)
            .into_iter()
            .map(|c| ManifestCandidate {
                url: c.url,
                source: match c.kind {
                    CandidateKind::Official => MirrorSource::Official,
                    _ => MirrorSource::Proxy,
                },
            })
            .collect();
        // API 重试只走代理：直连那一次已经失败，不必再试
        let proxied_api_urls = github_proxy_candidates_with_identity(api_url, prefer)
            .into_iter()
            .filter(|c| c.kind != CandidateKind::Official)
            .map(|c| c.url)
            .collect();
        Self {
            client,
            api_url: api_url.to_string(),
            proxied_api_urls,
            manifest_urls,
            timeouts: CheckTimeouts::default(),
        }
    }
}

/// 三级检查的编排（纯编排，不依赖 app 状态，供单测注入桩地址）：
/// 主链直连 → 主链经代理（全量结果）→ 镜像 latest.json（只判版本，降级）。
/// 前一级成功即返回，不白等后一级。
async fn run_update_check(
    plan: &CheckPlan<'_>,
    repo_path: &str,
    current: &str,
    include_prerelease: bool,
) -> UpdateCheckOutcome {
    let main_failure = match main_chain_attempt(
        plan.client,
        &plan.api_url,
        repo_path,
        current,
        include_prerelease,
        plan.timeouts.main_chain,
    )
    .await
    {
        Ok(outcome) => return outcome,
        Err(failure) => failure,
    };
    tracing::warn!(
        cause = main_failure.cause.as_str(),
        error = %main_failure,
        include_prerelease,
        "check_update: GitHub API 主链失败，尝试经代理重试"
    );

    // 主链经代理重试：拿到的是与直连完全相同的数据（说明、多版本列表、预发布
    // 标记）。不转发 API 的代理直接 403，不耗时
    for url in &plan.proxied_api_urls {
        match main_chain_attempt(
            plan.client,
            url,
            repo_path,
            current,
            include_prerelease,
            plan.timeouts.candidate,
        )
        .await
        {
            Ok(outcome) => {
                tracing::info!(
                    proxy = %url,
                    latest = %outcome.latest_version,
                    has_update = outcome.has_update,
                    "check_update: 主链经代理恢复（结果与直连同源同量）"
                );
                return outcome;
            }
            Err(failure) => {
                tracing::debug!(
                    proxy = %url,
                    error = %failure,
                    "check_update: API 经该代理重试失败"
                );
            }
        }
    }

    match check_via_mirror_latest(plan, repo_path, current).await {
        Ok((mut outcome, via)) => {
            outcome.degraded = true;
            outcome.degraded_detail = Some(DegradedInfo {
                cause: main_failure.cause,
                via,
            });
            tracing::info!(
                cause = main_failure.cause.as_str(),
                via = via.as_str(),
                latest = %outcome.latest_version,
                has_update = outcome.has_update,
                "check_update: 镜像降级（版本可检查、说明不可用）"
            );
            outcome
        }
        Err(mirror_error) => {
            tracing::warn!(%mirror_error, "check_update: 镜像 latest.json 亦不可达");
            error_outcome(
                current,
                format!("检查失败：{main_failure}；镜像亦不可达（{mirror_error}）"),
            )
        }
    }
}

/// 主链单次尝试（直连或经代理），带该次请求的时限。
async fn main_chain_attempt(
    client: &reqwest::Client,
    api_url: &str,
    repo_path: &str,
    current: &str,
    include_prerelease: bool,
    limit: Duration,
) -> Result<UpdateCheckOutcome, MainChainFailure> {
    tokio::time::timeout(
        limit,
        check_via_github_api(client, api_url, repo_path, current, include_prerelease),
    )
    .await
    .unwrap_or_else(|_| Err(MainChainFailure::new(MainChainCause::Unreachable, "请求超时")))
}

/// 主链一次请求：GitHub API releases 列表 → 完整 outcome（notes + 多版本 updates）。
/// `api_url` 既可以直连，也可以是加了代理前缀的同一地址（0.31.26）——响应体
/// 因此可能经第三方代理转发，字段进界面前一律过 [`release_version`] /
/// [`release_page_url`] 校验。
///
/// 返回 `Err` 表示这次请求不可用（网络错误 / 非 2xx / 解析失败），由调用方
/// 决定是否换源或走镜像降级。
async fn check_via_github_api(
    client: &reqwest::Client,
    api_url: &str,
    repo_path: &str,
    current: &str,
    include_prerelease: bool,
) -> Result<UpdateCheckOutcome, MainChainFailure> {
    let resp = client
        .get(api_url)
        .send()
        .await
        .map_err(MainChainFailure::transport)?;
    let status = resp.status();
    if !status.is_success() {
        return Err(MainChainFailure::status(status, resp.headers()));
    }
    let releases = resp
        .json::<Vec<serde_json::Value>>()
        .await
        .map_err(MainChainFailure::parse)?;

    // 0.25.19：全部待更新版本（> 当前版本，从新到旧），供前端分组展示
    let pending = collect_pending_updates(&releases, current, include_prerelease);
    // 0.28.9：最近已发布条目（含当前版本），供「更新日志」入口随时可看
    let recent = collect_recent_updates(&releases, RECENT_UPDATES_LIMIT);

    let mut latest = if include_prerelease {
        // 最新版 = 待更新列表首位（已按版本号降序）；没有更高的发布即无更新。
        // 列表按创建时间排序、预发布与正式版交错，不能取第一条
        pending.first().cloned().unwrap_or_default()
    } else {
        // 「最新发布版」= 列表第一条非 prerelease（GitHub /releases 按创建时间倒序）
        releases
            .iter()
            .find(|r| !is_prerelease(r))
            .and_then(release_entry)
            .unwrap_or_default()
    };
    if latest.release_url.is_empty() {
        latest.release_url = format!("https://github.com/{repo_path}/releases/latest");
    }

    let has_update = version_gt(&latest.version, current);
    if has_update {
        tracing::info!(
            current,
            latest = %latest.version,
            prerelease = latest.prerelease,
            pending = pending.len(),
            "发现新版本"
        );
    } else {
        tracing::debug!(current, latest = %latest.version, "已是最新版本");
    }

    Ok(UpdateCheckOutcome {
        has_update,
        current_version: current.to_string(),
        latest_version: latest.version,
        latest_is_prerelease: latest.prerelease,
        release_url: latest.release_url,
        release_notes: latest.notes,
        updates: pending,
        recent_updates: recent,
        error: None,
        degraded: false,
        degraded_detail: None,
    })
}

/// 镜像降级（§3.6）：latest.json **只判版本**。
///
/// latest.json（tauri updater 产物）只含最新一版的 `version`/`notes`，无
/// 多版本 releases 列表——降级语义固定为「版本可检查、说明不可用」，
/// 不用单版 notes 冒充完整更新日志。全部候选失败返回 Err（调用方报检查失败）；
/// 成功时一并返回应答的候选身份（官方 / 代理），界面据此如实标注。
/// 每个候选各自限时，一个候选黑洞不会拖垮后面的候选。
async fn check_via_mirror_latest(
    plan: &CheckPlan<'_>,
    repo_path: &str,
    current: &str,
) -> Result<(UpdateCheckOutcome, MirrorSource), String> {
    let mut last_error = String::new();
    for candidate in &plan.manifest_urls {
        let json = match fetch_latest_json(plan.client, &candidate.url, plan.timeouts.candidate).await {
            Ok(json) => json,
            Err(e) => {
                tracing::debug!(
                    source = candidate.source.as_str(),
                    error = %e,
                    "check_update: latest.json 候选不可用"
                );
                last_error = e;
                continue;
            }
        };
        // 版本校验：清单契约是纯 semver（xtask 写入的就是纯 semver）。非 semver
        // 的值不进界面——它会原样出现在状态行里
        let Some(version) = json["version"].as_str().map(str::trim).filter(|v| !v.is_empty())
        else {
            last_error = "latest.json 缺少 version 字段".to_string();
            continue;
        };
        let version = version.trim_start_matches('v').to_string();
        if semver::Version::parse(&version).is_err() {
            last_error = "latest.json 版本号无效".to_string();
            continue;
        }
        let has_update = version_gt(&version, current);
        return Ok((
            UpdateCheckOutcome {
                has_update,
                current_version: current.to_string(),
                latest_version: version,
                latest_is_prerelease: false, // 镜像清单是 latest，只代表正式版
                release_url: format!("https://github.com/{repo_path}/releases/latest"),
                release_notes: String::new(),
                updates: Vec::new(),
                recent_updates: Vec::new(),
                error: None,
                degraded: false, // 由调用方统一置位
                degraded_detail: None,
            },
            candidate.source,
        ));
    }
    Err(last_error)
}

/// 取一个 latest.json 候选并解析为 JSON；错误描述可直接进用户可见的检查失败文案。
async fn fetch_latest_json(
    client: &reqwest::Client,
    url: &str,
    limit: Duration,
) -> Result<serde_json::Value, String> {
    tokio::time::timeout(limit, async {
        let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        resp.json::<serde_json::Value>()
            .await
            .map_err(|e| format!("latest.json 解析失败: {e}"))
    })
    .await
    .map_err(|_| "请求超时".to_string())?
}

/// 构造失败结果（`has_update` 恒 false，`latest_version` 留空）。
fn error_outcome(current: &str, error: String) -> UpdateCheckOutcome {
    UpdateCheckOutcome {
        has_update: false,
        current_version: current.to_string(),
        latest_version: String::new(),
        latest_is_prerelease: false,
        release_url: String::new(),
        release_notes: String::new(),
        updates: Vec::new(),
        recent_updates: Vec::new(),
        error: Some(error),
        degraded: false,
        degraded_detail: None,
    }
}

/// 整个检查（三级全部走完）的总时限，封顶用户等待时间。各级单次时限见
/// [`CheckTimeouts`]：正常网络主链 1–2s 即返回；主链被墙时最坏也要给后面的
/// 代理候选留出机会，所以总预算必须明显大于单次时限（0.31.26：15s → 30s）。
const UPDATE_CHECK_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);

/// 设置页-关于：检查 GitHub Release 是否有新版本（0.25.19 起一次拉取最近多条）。
///
/// 返回 JSON：
/// - 成功：`{ has_update, current_version, latest_version, latest_is_prerelease,
///   release_url, release_notes, updates: [{version, notes, release_url, prerelease}],
///   recent_updates: [{version, notes, release_url, prerelease}] }`
///   （updates 为待更新版本；recent_updates 为最近若干已发布版本——含当前
///   版本、更早版本与预发布，供「更新日志」入口展示；updates 从新到旧，
///   recent_updates 按发布时间从新到旧，均可为空数组）
/// - 网络失败：`{ has_update: false, current_version, error: "..." }`
///
/// 0.26.20：网络与解析逻辑提取为 [`perform_update_check`]（与后台静默检查共用）；
/// 命令侧同时经 `update_reminder::record_check_outcome` 落库检查状态（手动
/// 检查也推进 24h 节流与 `latest_version`，后台任务不重复查）。
///
/// 0.31.12：`include_prerelease`（默认 false）对应「检查预发布版」按钮。包含预发布
/// 的检查是一次性查询，**不写入提醒状态**——建议槽与托盘提示始终只认正式版。
#[tauri::command]
pub async fn check_update(
    app: tauri::AppHandle,
    include_prerelease: Option<bool>,
) -> serde_json::Value {
    let include_prerelease = include_prerelease.unwrap_or(false);
    let outcome = perform_update_check(&app, include_prerelease).await;
    if !include_prerelease {
        let latest = outcome.error.is_none().then(|| outcome.latest_version.clone());
        crate::app::update_reminder::record_check_outcome(&app, latest.as_deref()).await;
    }
    outcome_to_json(&outcome)
}

/// 记录「已读屏蔽」：把当前可用更新版本写入 `dismissed_version`（0.26.20）。
/// 建议槽的显式关闭与 Tab 采纳都调用本命令——用户已知情，本版本不再出现；
/// 发布更新的版本后自动恢复提示。无可用版本时 no-op。
#[tauri::command]
pub async fn dismiss_update_version(app: tauri::AppHandle) -> Result<(), String> {
    crate::app::update_reminder::dismiss_latest(&app).await;
    Ok(())
}

/// 检查结果 → 前端 JSON（设置页 check_update 命令专用；主窗口内置动作走
/// run_builtin_action 的 ReturnItems 协议，条目由 update_reminder::check_result_items 构造）。
fn outcome_to_json(outcome: &UpdateCheckOutcome) -> serde_json::Value {
    if let Some(error) = &outcome.error {
        return serde_json::json!({
            "has_update": false,
            "current_version": outcome.current_version,
            "error": error,
        });
    }
    serde_json::json!({
        "has_update": outcome.has_update,
        "current_version": outcome.current_version,
        "latest_version": outcome.latest_version,
        "release_url": outcome.release_url,
        "release_notes": outcome.release_notes,
        "degraded": outcome.degraded,
        // 降级时如实带出原因与来源（前端按真实 wire 字段名消费）；非降级为 null
        "degraded_cause": outcome.degraded_detail.map(|d| d.cause.as_str()),
        "degraded_via": outcome.degraded_detail.map(|d| d.via.as_str()),
        "latest_is_prerelease": outcome.latest_is_prerelease,
        "updates": release_entries_json(&outcome.updates),
        "recent_updates": release_entries_json(&outcome.recent_updates),
    })
}

/// 更新说明条目 → 前端 JSON 数组（`prerelease` 供前端打「预发布」标签）。
fn release_entries_json(entries: &[ReleaseEntry]) -> Vec<serde_json::Value> {
    entries
        .iter()
        .map(|e| {
            serde_json::json!({
                "version": e.version,
                "notes": e.notes,
                "release_url": e.release_url,
                "prerelease": e.prerelease,
            })
        })
        .collect()
}

/// 一条 release 是否标记为预发布（GitHub release 的 prerelease 开关，不看 tag 文本）。
fn is_prerelease(release: &serde_json::Value) -> bool {
    release["prerelease"].as_bool().unwrap_or(false)
}

/// release 的版本号（tag 去掉前导 `v`）；没有 `tag_name`，或含 semver 以外的字符
/// 时为 None。版本号会原样进界面文本，字符白名单是对网络来源（含经代理转发的
/// API 响应）的兜底：HTML 元字符在这里就被拒掉。
fn release_version(release: &serde_json::Value) -> Option<&str> {
    release["tag_name"]
        .as_str()
        .map(|t| t.trim_start_matches('v'))
        .filter(|v| is_safe_version(v))
}

fn is_safe_version(version: &str) -> bool {
    !version.is_empty()
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

/// release 页面链接：只接受 github.com 的 https 地址。主链数据可能经第三方代理
/// 转发，其它 host 的链接不进界面（该链接由用户点击后在浏览器打开）。
fn release_page_url(raw: &str) -> String {
    let accepted = reqwest::Url::parse(raw).is_ok_and(|u| {
        u.scheme() == "https" && u.host_str() == Some("github.com")
    });
    if accepted {
        raw.to_string()
    } else {
        String::new()
    }
}

/// release → 更新说明条目；正文经 `extract_changelog` 过滤 release 模板段。
/// 版本号不合法的条目整体丢弃（`release_version` 为 None）。
fn release_entry(release: &serde_json::Value) -> Option<ReleaseEntry> {
    Some(ReleaseEntry {
        version: release_version(release)?.to_string(),
        notes: extract_changelog(release["body"].as_str().unwrap_or("")),
        release_url: release_page_url(release["html_url"].as_str().unwrap_or("")),
        prerelease: is_prerelease(release),
    })
}

/// 版本号比较（`a` 高返回 `Greater`），与 `version_gt` 同一套 semver + 回退规则。
fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    if version_gt(a, b) {
        std::cmp::Ordering::Greater
    } else if version_gt(b, a) {
        std::cmp::Ordering::Less
    } else {
        std::cmp::Ordering::Equal
    }
}

/// 从 release 数组筛出待更新条目（0.25.19）：跳过不大于当前版本的条目，每条经
/// `extract_changelog` 过滤模板。
///
/// 默认跳过 prerelease，保持 GitHub 返回的时间倒序（新→旧）。包含预发布时
/// （0.31.12）不跳过 prerelease，并改为按版本号降序——接口列表按创建时间排序，
/// 预发布与正式版交错（正式热修可能晚于 beta 发布），首位必须是版本号最高者。
fn collect_pending_updates(
    releases: &[serde_json::Value],
    current: &str,
    include_prerelease: bool,
) -> Vec<ReleaseEntry> {
    let mut pending: Vec<ReleaseEntry> = releases
        .iter()
        .filter(|r| include_prerelease || !is_prerelease(r))
        .filter(|r| release_version(r).is_some_and(|v| version_gt(v, current)))
        .filter_map(release_entry)
        .collect();
    if include_prerelease {
        // 降序：让「高」的一侧排前面
        pending.sort_by(|a, b| compare_versions(&b.version, &a.version));
    }
    pending
}

/// 「更新日志」入口展示的最近发布条目数（GitHub 单次拉 per_page=10，
/// 取前 5 条足够看「最近更新了什么」）。
const RECENT_UPDATES_LIMIT: usize = 5;

/// 从 release 数组取最近已发布条目（0.28.9）：不做版本比较（当前版本与更早
/// 版本都在内），每条经 `extract_changelog` 过滤模板，保持 GitHub 返回的时间
/// 倒序（新→旧），最多 `limit` 条。
///
/// 0.31.12：预发布条目也保留并带 `prerelease` 标记——「更新日志」是发布历史，
/// 预发布版上的用户同样要能看到自己这一版；是否提示更新由待更新列表决定。
fn collect_recent_updates(releases: &[serde_json::Value], limit: usize) -> Vec<ReleaseEntry> {
    releases.iter().filter_map(release_entry).take(limit).collect()
}

/// 从 release body 截取实际更新内容：release.yml 固定模板的
/// 「下载方式 + SmartScreen 提示」样板段在「### 更新日志」标记之前，滤掉后
/// 只保留其后的正文；无标记（手工编辑/历史 release）时原样返回，宁多勿缺。
fn extract_changelog(notes: &str) -> String {
    match notes.split_once("### 更新日志") {
        Some((_, changelog)) => changelog.trim().to_string(),
        None => notes.trim().to_string(),
    }
}

// ── 0.25.10 应用内一键更新（tauri-plugin-updater）──────────────────────────

/// 一键更新任务互斥标志——防止重复点击造成并发下载/安装。
/// 成功路径上进程会被安装器 exit(0) 接管，标志无需复位也无害（进程即终态）；
/// 所有可返回的错误路径与防御分支都显式复位。
static UPDATE_INSTALL_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

/// 进度事件发送 helper（stage: downloading / installing / failed）。
fn emit_update_progress(
    app: &tauri::AppHandle,
    stage: &str,
    downloaded: u64,
    total: Option<u64>,
    error: Option<&str>,
) {
    if let Err(e) = app.emit(
        crate::infra::event_names::EventNames::UPDATE_INSTALL_PROGRESS,
        serde_json::json!({
            "stage": stage,
            "downloaded": downloaded,
            "total": total,
            "error": error,
        }),
    ) {
        tracing::debug!(%e, "emit UPDATE_INSTALL_PROGRESS 失败");
    }
}

/// updater 清单地址（0.31.12 提取为纯函数，供单测覆盖）。
///
/// - 不指定目标版本：`releases/latest/download/latest.json`。GitHub 把 `latest`
///   指向最新的**非预发布**版本，这份清单只代表正式版。
/// - 指定目标版本（关于页选中的是预发布版）：按 tag 取
///   `releases/download/v{版本}/latest.json`。版本号先过 semver 校验再拼进 URL，
///   拒绝路径片段等任意字符；取回的清单还须与目标版本一致（[`manifest_matches_target`]）。
fn updater_manifest_endpoint(repo: &str, target_version: Option<&str>) -> Result<String, String> {
    let Some(target) = target_version else {
        return Ok(format!("{repo}/releases/latest/download/latest.json"));
    };
    let parsed = semver::Version::parse(target)
        .map_err(|_| format!("目标版本号无效: {target}"))?;
    Ok(format!("{repo}/releases/download/v{parsed}/latest.json"))
}

/// 清单版本是否就是用户选定的目标版本（按 SemVer 优先级比较，build metadata 不参与）。
/// 注意 `Version` 的 `==` 与 `Ord` 都会比较 build metadata，忽略它只能用 `cmp_precedence`。
/// 清单与 tag 对不上时拒绝安装，保证装的就是关于页展示的那一版。
fn manifest_matches_target(manifest_version: &str, target: &str) -> bool {
    match (
        semver::Version::parse(manifest_version),
        semver::Version::parse(target),
    ) {
        (Ok(manifest), Ok(target)) => manifest.cmp_precedence(&target).is_eq(),
        _ => false,
    }
}

/// 构建 updater（注入全局代理与 endpoint 候选链）并检查是否有可用更新。
///
/// endpoint 候选链：主站清单 → 加速代理（签名只校验文件字节，与源无关）；
/// 清单地址见 [`updater_manifest_endpoint`]。
/// 本函数内部可用 `?` 自由早退——互斥标志的复位统一由调用方负责。
async fn check_updater_update(
    app: &tauri::AppHandle,
    target_version: Option<&str>,
) -> Result<Option<tauri_plugin_updater::Update>, String> {
    use tauri_plugin_updater::UpdaterExt;

    let proxy_url = updater_proxy_url();
    let repo = env!("CARGO_PKG_REPOSITORY").trim_end_matches('/');
    let endpoint = updater_manifest_endpoint(repo, target_version)?;
    let endpoints = crate::infra::utils::mirrors::github_proxy_candidates(&endpoint)
        .iter()
        .map(|u| tauri::Url::parse(u).map_err(|e| format!("更新地址无效 {u}: {e}")))
        .collect::<Result<Vec<_>, String>>()?;

    let mut builder = app.updater_builder();
    builder = builder
        .endpoints(endpoints)
        .map_err(|e| format!("更新地址配置失败: {e}"))?;
    if let Some(ref proxy) = proxy_url {
        match tauri::Url::parse(proxy) {
            Ok(u) => builder = builder.proxy(u),
            Err(e) => tracing::warn!(proxy = %proxy, %e, "install_update: 代理配置无效，回退直连"),
        }
    }
    builder = builder.on_before_exit(|| {
        tracing::info!("install_update: 应用即将退出，由安装器接管（passive 安装 + 自动重启）");
    });

    let updater = builder
        .build()
        .map_err(|e| format!("更新器初始化失败: {e}"))?;
    let update = updater
        .check()
        .await
        .map_err(|e| format!("检查更新失败: {e}"))?;
    if let (Some(target), Some(update)) = (target_version, &update)
        && !manifest_matches_target(&update.version, target)
    {
        return Err(format!(
            "更新清单版本 {} 与所选版本 {target} 不一致",
            update.version
        ));
    }
    Ok(update)
}

/// 设置页-关于：一键下载并安装更新。
///
/// 流程：拉取 latest.json（主站 → 加速代理候选链，见
/// `infra::utils::mirrors::github_proxy_candidates`）→ minisign 验签（公钥嵌在
/// tauri.conf.json）→ 版本比较（仅升不降）→ 下载（进度经 `UPDATE_INSTALL_PROGRESS`
/// 事件推送，≥200ms 节流）→ 启动 NSIS 安装器（passive 进度条）→ 应用退出，
/// 安装完成后自动重启。
///
/// 检查在本 command 内同步执行：返回 `{status: "no_update"}` 或
/// `{status: "started", version}`；下载/安装在后台任务进行，结果只通过事件
/// 表达——检查阶段失败走 invoke 错误通道，下载阶段失败走 failed 事件
/// （此时 invoke 已返回，只能靠事件）。
///
/// 0.31.12：`target_version`（可选）是关于页选中的预发布版版本号。不传时沿用
/// latest 清单（正式版）；传入时按 tag 取该版本的清单（`releases/latest` 不会指向
/// 预发布版）。由前端传版本号而不是后端再查一次接口：安装时接口可能正好不可达，
/// 且用户装的就是他看过说明的那一版。
#[tauri::command]
pub async fn install_update(
    app: tauri::AppHandle,
    target_version: Option<String>,
) -> Result<serde_json::Value, String> {
    // debug 构建（cargo tauri dev / xtask release --debug）没有安装器注册信息，
    // 安装器无法完成覆盖安装，直接给出可行动的错误而不是让插件报 cryptic 错误
    if cfg!(debug_assertions) {
        return Err("开发模式不支持应用内更新（未走安装器），请使用 release 安装包".into());
    }

    if UPDATE_INSTALL_IN_PROGRESS
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("更新任务进行中，请等待完成或重启应用".into());
    }

    // 检查阶段：任何失败路径（含无更新）都必须复位互斥标志后再返回
    let update = match check_updater_update(&app, target_version.as_deref()).await {
        Ok(Some(update)) => update,
        Ok(None) => {
            UPDATE_INSTALL_IN_PROGRESS.store(false, Ordering::Release);
            tracing::debug!("install_update: 无可用更新");
            return Ok(serde_json::json!({ "status": "no_update" }));
        }
        Err(e) => {
            UPDATE_INSTALL_IN_PROGRESS.store(false, Ordering::Release);
            tracing::warn!(%e, "install_update: 检查更新失败");
            return Err(e);
        }
    };
    let install_version = update.version.clone();
    let version_for_task = install_version.clone();
    tracing::info!(version = %install_version, "install_update: 开始下载更新");

    // 0.28.27：安装包接入镜像候选——描述文件（latest.json）端点候选链之外，
    // 安装包本体 URL 也按「国内镜像优先」偏好展开（GitHub release 资产 → 官方
    // 主站 + 加速代理）。字节经共享下载内核累积后交 `update.install(bytes)`
    // 走插件原生验签（minisign 公钥在 tauri.conf.json）——镜像只换传输源，
    // 不放宽签名校验。磁盘暂存文件仅作传输中转，安装读取内存字节。
    let package_url = update.download_url.as_str().to_string();
    let package_candidates = crate::infra::utils::mirrors::download_candidates(&package_url);
    tracing::debug!(
        version = %install_version,
        package = %crate::infra::utils::download::sanitize_url_for_log(&package_url),
        candidates = package_candidates.len(),
        mirror_first = crate::infra::utils::mirrors::prefer_cn_mirror(),
    );

    let app_for_task = app.clone();
    tauri::async_runtime::spawn(async move {
        // 共享进度快照：下载闭包写入，下载完成闭包与错误路径读取。
        let progress = std::sync::Arc::new(std::sync::Mutex::new((0u64, None::<u64>)));

        let client = crate::infra::net::client(crate::infra::net::RequestCategory::Update);
        let limits = crate::infra::utils::download::StreamLimits {
            request_timeout: std::time::Duration::from_secs(600),
            stall_timeout: std::time::Duration::from_secs(60),
            max_bytes: Some(crate::infra::utils::download::UPDATE_PACKAGE_MAX_BYTES),
            deadline: None,
        };
        let prog_chunk = progress.clone();
        let app_chunk = app_for_task.clone();
        let tmp_path = updater_tmp_path();
        let mut bytes: Option<Vec<u8>> = None;
        let mut last_err: Option<String> = None;
        for candidate in &package_candidates {
            // 换源后进度从 0 重新计数（内核回调累计字节）
            let mut last_emit: Option<std::time::Instant> = None;
            let hash = std::sync::Mutex::new(Vec::<u8>::new());
            let result = crate::infra::utils::download::stream_to_file(
                &client,
                candidate,
                std::path::Path::new(&tmp_path),
                &limits,
                None,
                |chunk, total| {
                    let mut p = prog_chunk.lock().unwrap();
                    p.0 = chunk;
                    p.1 = total;
                    drop(p);
                    // 节流：≥200ms 才发一条，避免 IPC 事件洪泛
                    let now = std::time::Instant::now();
                    if last_emit
                        .map_or(true, |t| now.duration_since(t) >= std::time::Duration::from_millis(200))
                    {
                        last_emit = Some(now);
                        let p = prog_chunk.lock().unwrap();
                        emit_update_progress(&app_chunk, "downloading", p.0, p.1, None);
                    }
                },
                |chunk: &[u8]| hash.lock().unwrap().extend_from_slice(chunk),
            )
            .await;
            match result {
                Ok(outcome) => {
                    bytes = Some(hash.into_inner().unwrap());
                    tracing::info!(
                        url = %crate::infra::utils::download::sanitize_url_for_log(candidate),
                        bytes = outcome.bytes,
                        speed = %crate::infra::utils::download::format_speed(outcome.bytes, outcome.elapsed),
                        "更新安装包下载完成（待验签安装）"
                    );
                    break;
                }
                Err(crate::infra::utils::download::AttemptError::Local { reason }) => {
                    last_err = Some(reason);
                    break;  // 本地错误不换源
                }
                Err(crate::infra::utils::download::AttemptError::Retryable { reason }) => {
                    tracing::warn!(
                        url = %crate::infra::utils::download::sanitize_url_for_log(candidate),
                        error = %reason,
                        "更新安装包下载失败"
                    );
                    last_err = Some(reason);
                }
                Err(crate::infra::utils::download::AttemptError::Cancelled) => {
                    last_err = Some("已取消".into());
                    break;
                }
            }
        }
        let _ = std::fs::remove_file(&tmp_path);

        if bytes.is_none() {
            let message = last_err.unwrap_or_else(|| "无可用下载源".into());
            tracing::warn!(version = %version_for_task, error = %message, "install_update: 安装包下载失败");
            let (downloaded, total) = *progress.lock().unwrap();
            emit_update_progress(&app_for_task, "failed", downloaded, total, Some(&message));
            UPDATE_INSTALL_IN_PROGRESS.store(false, Ordering::Release);
            return;
        }

        // 验签 + 安装（插件原生 install：minisign 验签失败即拒绝安装）
        let prog_finish = progress.clone();
        let app_for_finish = app_for_task.clone();
        let (downloaded, total) = *prog_finish.lock().unwrap();
        emit_update_progress(&app_for_finish, "installing", downloaded, total, None);
        let install_result = update.install(bytes.unwrap());
        match install_result {
            Ok(()) => {
                // Windows 上安装阶段进程会被 exit(0)，正常不应到达这里；
                // 防御性复位，避免标志位卡死
                UPDATE_INSTALL_IN_PROGRESS.store(false, Ordering::Release);
                tracing::info!(
                    version = %version_for_task,
                    "install_update: 下载安装流程返回（预期进程已被安装器接管）"
                );
            }
            Err(e) => {
                UPDATE_INSTALL_IN_PROGRESS.store(false, Ordering::Release);
                tracing::warn!(version = %version_for_task, error = %e, "install_update: 下载/安装失败");
                let (downloaded, total) = *progress.lock().unwrap();
                emit_update_progress(
                    &app_for_task,
                    "failed",
                    downloaded,
                    total,
                    Some(&e.to_string()),
                );
            }
        }
    });

    Ok(serde_json::json!({ "status": "started", "version": install_version }))
}

/// 更新安装包下载暂存路径（共享内核按文件落盘；字节同时累积在内存供验签安装，
/// 该临时文件仅作传输中转，安装读取内存字节，不信任磁盘暂存）。
fn updater_tmp_path() -> String {
    std::env::temp_dir()
        .join(format!("blink-updater-{}.exe", std::process::id()))
        .display()
        .to_string()
}

/// 打开当天日志文件（资源管理器中定位；文件不存在则打开文件夹）。
#[tauri::command]
pub fn open_log_file() -> Result<(), String> {
    let path = crate::infra::utils::logging::current_log_file();
    let arg = if path.exists() {
        format!("/select,{}", path.display())
    } else {
        // 当天尚无日志（如 error 级未产生），直接打开文件夹
        crate::infra::utils::logging::log_dir()
            .display()
            .to_string()
    };
    std::process::Command::new("explorer.exe")
        .arg(arg)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// 打开日志文件夹。
#[tauri::command]
pub fn open_log_dir() -> Result<(), String> {
    std::process::Command::new("explorer.exe")
        .arg(crate::infra::utils::logging::log_dir())
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// 手动清理旧日志文件（保留当天，日期按 UTC 与 appender 命名对齐）。
/// 返回删除的文件数；单个文件删除失败只记 warn 不中断。
#[tauri::command]
pub fn clean_old_logs() -> Result<usize, String> {
    let dir = crate::infra::utils::logging::log_dir();
    let removed = crate::infra::utils::logging::cleanup_all_but_today(&dir);
    tracing::info!(removed, "手动清理旧日志完成");
    Ok(removed)
}

/// 获取日志路径信息（供设置页显示）。
#[tauri::command]
pub fn get_log_info() -> serde_json::Value {
    serde_json::json!({
        "dir": crate::infra::utils::logging::log_dir().to_string_lossy(),
        "current_file": crate::infra::utils::logging::current_log_file().to_string_lossy(),
    })
}

/// 焦点元素 UIA 诊断（0.25.21）：返回最近一次焦点捕获（热键唤起 show 前捕获的
/// 目标应用焦点元素）与当前系统焦点的 ControlType/ClassName/进程信息。
///
/// 用途：实测各编辑器（Typora/记事本/Obsidian/终端）暴露的控件类型真值，
/// 定稿 `is_text_input_control` 白名单与 caret 兜底策略。诊断流程：
/// 目标应用输入框聚焦 → Alt+C/Alt+Space 唤起 → devtools 调用本命令看 `captured`。
#[tauri::command]
pub async fn debug_uia_focus() -> Result<serde_json::Value, String> {
    // COM 属性读是跨进程阻塞调用（spec-backend：阻塞走 spawn_blocking）
    let current =
        tauri::async_runtime::spawn_blocking(crate::infra::platform::uia::current_focus_info)
            .await
            .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "captured": crate::infra::platform::uia::last_capture_info(),
        "current": current,
    }))
}

/// 获取性能统计概览（设置页 → 调试 Tab）。
#[tauri::command]
pub async fn get_perf_overview(app: tauri::AppHandle) -> serde_json::Value {
    let pool = &app.state::<crate::infra::data::DbPools>().cache;
    crate::infra::utils::perf::get_overview(pool).await
}

/// 查询指定指标的 P50/P90/P99。
#[tauri::command]
pub async fn get_perf_percentiles(
    app: tauri::AppHandle,
    category: String,
    name: String,
    limit: Option<i64>,
) -> serde_json::Value {
    let pool = &app.state::<crate::infra::data::DbPools>().cache;
    crate::infra::utils::perf::query_percentiles(pool, &category, &name, limit.unwrap_or(100)).await
}

/// 查询慢查询日志。
#[tauri::command]
pub async fn get_perf_slow_queries(
    app: tauri::AppHandle,
    category: String,
    threshold_ms: f64,
    limit: Option<i64>,
) -> Vec<crate::infra::utils::perf::PerformanceMetric> {
    let pool = &app.state::<crate::infra::data::DbPools>().cache;
    crate::infra::utils::perf::query_slow(pool, &category, threshold_ms, limit.unwrap_or(20)).await
}

/// 查询最近 N 条性能指标。
#[tauri::command]
pub async fn get_perf_recent(
    app: tauri::AppHandle,
    limit: Option<i64>,
) -> Vec<crate::infra::utils::perf::PerformanceMetric> {
    let pool = &app.state::<crate::infra::data::DbPools>().cache;
    crate::infra::utils::perf::query_recent(pool, limit.unwrap_or(100)).await
}

/// 导出性能报告（JSON 格式）。
/// 弹出保存文件对话框，用户选择路径后写入文件，返回保存的路径（取消时返回 null）。
#[tauri::command]
pub async fn export_perf_report(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let pool = &app.state::<crate::infra::data::DbPools>().cache;
    let report = crate::infra::utils::perf::export_report(pool).await;

    // 弹出保存文件对话框
    let default_name = format!(
        "blink-perf-report-{}.json",
        chrono::Local::now().format("%Y-%m-%d")
    );

    let file_path = app
        .dialog()
        .file()
        .set_title("导出性能报告")
        .add_filter("JSON 文件", &["json"])
        .set_file_name(&default_name)
        .blocking_save_file()
        .and_then(|p| match p {
            tauri_plugin_dialog::FilePath::Path(path) => path.to_str().map(|s| s.to_string()),
            tauri_plugin_dialog::FilePath::Url(url) => Some(url.to_string()),
        });

    let Some(path) = file_path else {
        return Ok(None); // 用户取消了
    };

    // 写入文件
    let json_str = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    tokio::fs::write(&path, json_str)
        .await
        .map_err(|e| e.to_string())?;

    tracing::info!(path = %path, "性能报告已导出");
    Ok(Some(path))
}

/// 清除全部性能指标数据。
#[tauri::command]
pub async fn clear_perf_data(app: tauri::AppHandle) -> Result<u64, String> {
    let pool = &app.state::<crate::infra::data::DbPools>().cache;
    let rows = crate::infra::data::perf::clear_all(pool).await?;
    let _ = crate::infra::data::compact(pool).await; // VACUUM + WAL checkpoint 回收空间
    Ok(rows)
}

/// 0.13.6: CLI 能力识别——从 `--help` 输出生成 SKILL.md 模板。
///
/// 纯文本解析，零 LLM 依赖。生成的模板供用户 review 编辑。
/// 识别后保存到 `%APPDATA%\blink\skills\<tool-name>\SKILL.md`。
#[tauri::command]
pub async fn recognize_cli_tool(
    cli_path: String,
) -> Result<crate::domain::ai::cli_recognizer::CliRecognitionResult, String> {
    crate::domain::ai::cli_recognizer::recognize_cli(&cli_path).await
}

/// 获取文件大小（字节），不存在返回 0。
fn file_size(path: &std::path::Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// WAL 模式下数据库的真实磁盘占用 = `.db` + `-wal` + `-shm` 三文件之和。
///
/// 只统计 `.db` 会漏掉未 checkpoint 的 WAL 数据，数字严重偏小（实测缓存库
/// `.db` 60KB 而 `-wal` 达 2.8MB）。存储页展示与清理统计都用此口径。
fn db_size_bytes(data_dir: &std::path::Path, file: &str) -> u64 {
    let mut total = file_size(&data_dir.join(file));
    total += file_size(&data_dir.join(format!("{file}-wal")));
    total += file_size(&data_dir.join(format!("{file}-shm")));
    total
}

/// 语义化版本比较：a > b 则返回 true。
///
/// 优先用 `semver` 库严格比较（支持 pre-release / build metadata），
/// 解析失败时 fallback 到简单数字比较（兼容非标准版本号如 `0.9`）。
/// 0.26.20：version_gt / version_gt_fallback 迁至 `app::update_reminder`
///（检查结果与「可用更新」判定共用同一比较）。

/// 递归计算目录大小（字节）。
pub(crate) fn dir_size_bytes(path: &std::path::Path) -> u64 {
    let mut total = 0u64;
    for entry in walkdir::WalkDir::new(path)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if entry.file_type().is_file() {
            total += entry.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    total
}

/// 字节 → MB（保留两位小数）。
pub(crate) fn bytes_to_mb(bytes: u64) -> f64 {
    ((bytes as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0
}

// ── 0.16.6 卸载清理能力 ──────────────────────────────────────────────────────

/// 设置页-存储：获取完整清理信息（0.16.6）。
///
/// 探测 Blink 在系统中占用的全部数据，供用户在"一键清理"前确认范围：
/// - 四库 SQLite 文件总大小
/// - 日志目录大小
/// - Python/STT 环境目录大小
/// - Skills 目录大小
/// - Credential Manager 中 `blink/*` 密钥条数
#[tauri::command]
pub async fn get_cleanup_info() -> serde_json::Value {
    let data_dir = crate::infra::utils::paths::app_data_dir();

    // 数据目录总大小
    let data_dir_size = if data_dir.exists() {
        dir_size_bytes(&data_dir)
    } else {
        0
    };

    // 四库文件大小
    let db_files = [
        "blink_config.db",
        "blink_history.db",
        "blink_ai.db",
        "blink_cache.db",
    ];
    let db_total: u64 = db_files.iter().map(|f| db_size_bytes(&data_dir, f)).sum();

    // 日志目录
    let logs_dir = crate::infra::utils::paths::logs_dir();
    let logs_size = if logs_dir.exists() {
        dir_size_bytes(&logs_dir)
    } else {
        0
    };

    // Python/STT 环境
    let python_dir = crate::infra::utils::paths::python_dir();
    let python_size = if python_dir.exists() {
        dir_size_bytes(&python_dir)
    } else {
        0
    };

    // Skills 目录
    let skills_dir = crate::infra::utils::paths::skills_global_dir();
    let skills_size = if skills_dir.exists() {
        dir_size_bytes(&skills_dir)
    } else {
        0
    };

    // Credential Manager 中 blink 密钥条数
    // 0.25.16-fix: 全量枚举 + Rust 端 contains 过滤——原 `blink*` 前缀过滤自 0.17.11
    // 起漏计 v1 命名（{pid}/key.blink）；而 `*blink*` 通配 CredEnumerateW 不支持
    // （ERROR_NOT_FOUND 被当空列表），故不依赖 CM 通配语法，三代命名一处覆盖
    #[cfg(target_os = "windows")]
    let secret_count = {
        match crate::infra::platform::secret::enumerate_blink_secrets_anywhere() {
            Ok(secrets) => secrets.len(),
            Err(e) => {
                tracing::warn!(error = %e, "get_cleanup_info: 枚举密钥失败");
                0
            }
        }
    };
    #[cfg(not(target_os = "windows"))]
    let secret_count = 0usize;

    serde_json::json!({
        "data_dir": data_dir.display().to_string(),
        "data_dir_size_mb": bytes_to_mb(data_dir_size),
        "db_total_mb": bytes_to_mb(db_total),
        "logs_size_mb": bytes_to_mb(logs_size),
        "python_size_mb": bytes_to_mb(python_size),
        "skills_size_mb": bytes_to_mb(skills_size),
        "secret_count": secret_count,
    })
}

/// 设置页-存储：一键清理全部 Blink 数据（0.16.6 + 0.17.11 顺序调整）。
///
/// 清理范围：
/// 1. **先读 AIConfig 拿到 provider id 列表**（0.17.11——删数据目录后配置不可读）
/// 2. 关闭 DB 连接池
/// 3. 删除 `%APPDATA%\blink` 整个数据目录（含四库、日志、Python 环境、Skills 等）
/// 4. 批量删除密钥（按步骤 1 读到的 id 列表逐个调 `delete_secret`）
///
/// **默认拒绝**——前端必须弹确认对话框（默认选否），用户明确点确认后才调用。
/// 返回每个清理目标的 `Result`，前端按项展示成功/失败。
#[tauri::command]
pub async fn cleanup_all_data(app: tauri::AppHandle) -> serde_json::Value {
    let mut results: Vec<(String, Result<(), String>)> = Vec::new();

    // 0.17.11: 先读 AIConfig 拿到要清理的 provider id 列表
    // （删数据目录后配置不可读，delete_all_blink_secrets 需要这个列表）
    use crate::infra::platform::secret::SecretRef;
    let secret_refs: Vec<SecretRef> = {
        let pools = app.state::<crate::infra::data::DbPools>();
        let ai_config =
            crate::app::config::ConfigStore::get::<crate::app::ai_config::AIConfig>(&pools.config)
                .await;
        let mut refs: Vec<SecretRef> = ai_config
            .providers
            .iter()
            .filter(|p| p.kind.requires_secret())
            .map(|p| SecretRef::ai(&p.id))
            .collect();
        // STT 云端密钥也需清理（SecretRef::stt_cloud，v2 命名 blink:stt:cloud:key）
        refs.push(SecretRef::stt_cloud());
        // 插件密钥字段也需清理（0.25.16——从已加载 manifest 的 secret 字段收集；
        // 删数据目录后插件配置不可读，但 manifest 在内存 PluginEngine 里仍可用）
        if let Some(engine) =
            app.try_state::<std::sync::Arc<crate::domain::plugin::PluginEngine>>()
        {
            for plugin in engine.all_plugins() {
                for f in plugin.manifest().settings_schema.iter().filter(|f| f.secret) {
                    refs.push(SecretRef::plugin(plugin.id(), &f.key));
                }
            }
        }
        refs
    };

    // 1. 关闭 DB 连接池（释放文件占用，否则 remove_dir_all 会失败）
    {
        let pools = app.state::<crate::infra::data::DbPools>();
        let db_names = ["config", "history", "ai", "cache"];
        let pools_vec = [
            pools.config.clone(),
            pools.history.clone(),
            pools.ai.clone(),
            pools.cache.clone(),
        ];
        for (name, pool) in db_names.iter().zip(pools_vec.iter()) {
            tracing::info!("cleanup_all_data: 关闭 {name} 库连接池");
            pool.close().await;
        }
    }

    // 2. 删除数据目录
    let data_dir = crate::infra::utils::paths::app_data_dir();
    if data_dir.exists() {
        tracing::info!(path = %data_dir.display(), "cleanup_all_data: 删除数据目录");
        match std::fs::remove_dir_all(&data_dir) {
            Ok(()) => {
                tracing::info!("cleanup_all_data: 数据目录已删除");
                results.push(("数据目录".to_string(), Ok(())));
            }
            Err(e) => {
                tracing::warn!(error = %e, "cleanup_all_data: 删除数据目录失败");
                results.push((
                    "数据目录".to_string(),
                    Err(format!("删除数据目录失败: {e}")),
                ));
            }
        }
    } else {
        results.push(("数据目录".to_string(), Ok(()))); // 目录不存在视为成功
    }

    // 3. 清理密钥（0.17.11: 按步骤 0 读到的引用列表逐个删；0.25.15 入参改 SecretRef）
    #[cfg(target_os = "windows")]
    {
        let delete_results =
            crate::infra::platform::secret::delete_all_blink_secrets(&secret_refs);
        let mut secret_ok = true;
        let mut secret_errors = Vec::new();
        for (target, result) in delete_results {
            match result {
                Ok(()) => {}
                Err(e) => {
                    secret_ok = false;
                    secret_errors.push(format!("{target}: {e}"));
                }
            }
        }
        if secret_ok {
            results.push(("密钥清理".to_string(), Ok(())));
        } else {
            results.push(("密钥清理".to_string(), Err(secret_errors.join("; "))));
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        results.push(("密钥清理".to_string(), Ok(())));
    }

    // 汇总
    let success_count = results.iter().filter(|(_, r)| r.is_ok()).count();
    let failed_count = results.len() - success_count;

    tracing::info!(success_count, failed_count, "cleanup_all_data: 清理完成");

    serde_json::json!({
        "results": results.iter().map(|(target, result)| {
            serde_json::json!({
                "target": target,
                "success": result.is_ok(),
                "error": result.as_ref().err(),
            })
        }).collect::<Vec<_>>(),
        "success_count": success_count,
        "failed_count": failed_count,
    })
}

/// 打开主题调试窗口（0.25.11）：设置页"调试"Tab 入口。
///
/// 纯静态单页验收工具（theme-debug.html），窗口 close=hide 外壳复用、不预热不常驻，
/// 不参与 Alt+Space 主链路。
#[tauri::command]
pub async fn show_theme_debug_cmd(app: tauri::AppHandle) -> Result<(), String> {
    crate::infra::platform::window::show_theme_debug_window(&app)
}

#[cfg(test)]
mod tests {
    use super::{
        CheckPlan, CheckTimeouts, ManifestCandidate, MirrorSource, collect_pending_updates,
        collect_recent_updates, extract_changelog, manifest_matches_target, updater_manifest_endpoint,
    };

    /// release.yml 生成的完整模板形态（照抄 `.github/workflows/release.yml` 的 body 块）
    const TEMPLATE_BODY: &str = "## Blink v0.25.17\n\n### 下载\n- **MSI 安装包**（`.msi`）：标准 Windows 安装程序\n- **NSIS 安装包**（`-setup.exe`）：轻量安装程序\n\n> 首次运行未签名，Windows SmartScreen 可能拦截，点击「更多信息 → 仍要运行」即可。\n\n### 更新日志\n\n新增一键自动更新功能，优化浅色主题表现。\n\n调整快捷键支持单功能键。";

    #[test]
    fn changelog_extracts_body_after_marker_and_drops_template() {
        let out = extract_changelog(TEMPLATE_BODY);
        assert!(out.starts_with("新增一键自动更新功能"));
        assert!(out.ends_with("调整快捷键支持单功能键。"));
        assert!(!out.contains("MSI 安装包"));
        assert!(!out.contains("SmartScreen"));
        assert!(!out.contains("### 更新日志"));
    }

    #[test]
    fn changelog_falls_back_to_full_body_without_marker() {
        let manual = "手工编辑的 release，没有模板段";
        assert_eq!(extract_changelog(manual), manual);
    }

    #[test]
    fn changelog_empty_body_stays_empty() {
        assert_eq!(extract_changelog(""), "");
        assert_eq!(extract_changelog("  \n "), "");
    }

    /// 构造 GitHub `/releases` 列表条目（含模板 body 的最小形态）
    fn release_item(tag: &str, prerelease: bool, changelog: &str) -> serde_json::Value {
        serde_json::json!({
            "tag_name": tag,
            "prerelease": prerelease,
            "html_url": format!("https://github.com/chenbihao/blink/releases/tag/{tag}"),
            "body": format!("## Blink {tag}\n\n### 下载\n- **MSI 安装包**\n\n### 更新日志\n\n{changelog}"),
        })
    }

    #[test]
    fn pending_updates_keeps_newer_stable_releases_in_api_order() {
        // GitHub /releases 按创建时间倒序——fixture 顺序即真实返回顺序
        let releases = vec![
            release_item("v0.25.20", false, "乙功能"),
            release_item("v0.25.21-beta", true, "预发布不进列表"),
            release_item("v0.25.19", false, "甲功能"),
            release_item("v0.25.18", false, "当前版本不进列表"),
        ];
        let out = collect_pending_updates(&releases, "0.25.18", false);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].version, "0.25.20");
        assert_eq!(out[1].version, "0.25.19");
        assert!(out[0].notes.contains("乙功能"));
        assert!(!out[0].notes.contains("MSI 安装包"));
        assert!(out[0].release_url.ends_with("/tag/v0.25.20"));
        assert!(!out[0].prerelease);
    }

    #[test]
    fn pending_updates_empty_when_nothing_newer() {
        let releases = vec![
            release_item("v0.25.18", false, "当前版本"),
            release_item("v0.25.19-beta", true, "预发布"),
        ];
        assert!(collect_pending_updates(&releases, "0.25.18", false).is_empty());
        assert!(collect_pending_updates(&[], "0.25.18", false).is_empty());
        assert!(collect_pending_updates(&[], "0.25.18", true).is_empty());
    }

    /// 0.31.12：包含预发布时不跳过 prerelease，并按版本号降序——接口列表按创建
    /// 时间排序，正式热修（0.25.20）可以晚于更高的 beta（0.26.0-beta.1）发布。
    #[test]
    fn pending_updates_inclusive_keeps_prereleases_sorted_by_version() {
        let releases = vec![
            release_item("v0.25.20", false, "正式热修"),
            release_item("v0.26.0-beta.1", true, "下一个大版本预览"),
            release_item("v0.25.19", false, "甲功能"),
            release_item("v0.25.18-beta", true, "低于当前的预发布"),
            release_item("v0.25.18", false, "当前版本"),
        ];
        let out = collect_pending_updates(&releases, "0.25.18", true);
        let versions: Vec<&str> = out.iter().map(|e| e.version.as_str()).collect();
        assert_eq!(versions, ["0.26.0-beta.1", "0.25.20", "0.25.19"]);
        assert!(out[0].prerelease, "预发布标记透传给前端打标签");
        assert!(!out[1].prerelease);

        // 对照：稳定模式仍是接口顺序且不含预发布
        let stable = collect_pending_updates(&releases, "0.25.18", false);
        let versions: Vec<&str> = stable.iter().map(|e| e.version.as_str()).collect();
        assert_eq!(versions, ["0.25.20", "0.25.19"]);
    }

    /// 0.28.9：recent 不做版本比较——当前版本与更早版本都在内，保持时间倒序，
    /// 截断到 limit。0.31.12：预发布条目保留并带 prerelease 标记——「更新日志」
    /// 是发布历史，预发布版上的用户也要能看到自己这一版。
    #[test]
    fn recent_updates_includes_current_older_and_prereleases_in_api_order() {
        let releases = vec![
            release_item("v0.25.20", false, "乙功能"),
            release_item("v0.25.21-beta", true, "预发布"),
            release_item("v0.25.19", false, "当前版本日志"),
            release_item("v0.25.18", false, "更早版本"),
        ];
        let out = collect_recent_updates(&releases, 5);
        let versions: Vec<&str> = out.iter().map(|e| e.version.as_str()).collect();
        assert_eq!(versions, ["0.25.20", "0.25.21-beta", "0.25.19", "0.25.18"]);
        assert!(out[1].prerelease, "预发布标记透传给前端打标签");
        assert!(!out[0].prerelease);
        assert!(out[2].notes.contains("当前版本日志"));
        assert!(!out[0].notes.contains("MSI 安装包"), "模板段应被过滤");
        assert!(out[3].release_url.ends_with("/tag/v0.25.18"));
    }

    /// 0.28.9：recent 截断到 limit（超出部分丢弃），空列表返回空。
    #[test]
    fn recent_updates_truncates_to_limit_and_handles_empty() {
        let releases: Vec<serde_json::Value> = (0..8)
            .map(|i| release_item(&format!("v0.25.{:02}", 30 - i), false, "x"))
            .collect();
        assert_eq!(collect_recent_updates(&releases, 5).len(), 5);
        assert_eq!(collect_recent_updates(&releases, 5)[0].version, "0.25.30");
        assert!(collect_recent_updates(&[], 5).is_empty());
    }

    /// 0.31.12：updater 清单地址——不指定目标走 latest（只代表正式版），指定预发布
    /// 版本按 tag 取；版本号过 semver 校验后才拼进 URL。预发布段的写法不受限
    /// （打包阶段才要求数字版本号，见 release.yml）。
    #[test]
    fn updater_manifest_endpoint_by_target() {
        let repo = "https://github.com/chenbihao/blink";
        assert_eq!(
            updater_manifest_endpoint(repo, None).unwrap(),
            "https://github.com/chenbihao/blink/releases/latest/download/latest.json"
        );
        assert_eq!(
            updater_manifest_endpoint(repo, Some("0.28.0-beta.1")).unwrap(),
            "https://github.com/chenbihao/blink/releases/download/v0.28.0-beta.1/latest.json"
        );
        assert_eq!(
            updater_manifest_endpoint(repo, Some("0.28.0-1")).unwrap(),
            "https://github.com/chenbihao/blink/releases/download/v0.28.0-1/latest.json"
        );
        for bad in ["", "../latest", "0.28.0/latest.json", "v0.28.0", "0.28.0 beta"] {
            assert!(updater_manifest_endpoint(repo, Some(bad)).is_err(), "应拒绝：{bad:?}");
        }
    }

    /// 0.31.12：取回的清单版本必须等于所选目标（按 SemVer 优先级比较）。
    #[test]
    fn manifest_must_match_selected_target() {
        assert!(manifest_matches_target("0.28.0-beta.1", "0.28.0-beta.1"));
        assert!(
            manifest_matches_target("0.28.0-beta.1+build.5", "0.28.0-beta.1"),
            "build metadata 不参与比较"
        );
        assert!(!manifest_matches_target("0.28.0", "0.28.0-beta.1"));
        assert!(!manifest_matches_target("0.28.0-beta.2", "0.28.0-beta.1"));
        assert!(!manifest_matches_target("not-semver", "0.28.0-beta.1"));
    }

    // ── 0.27.4 主链/镜像降级（本地 TcpListener 桩，沿用 wire_tests 手法）──────

    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{SocketAddr, TcpListener};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// 单用途 HTTP 桩：按序服务 n 个请求，回写固定 body；记录请求 path。
    fn spawn_http_stub(responses: Vec<(u16, String)>) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
        spawn_http_stub_with(
            responses
                .into_iter()
                .map(|(status, body)| (status, body, Vec::new()))
                .collect(),
        )
    }

    /// 带自定义响应头的桩（限流场景要带 `x-ratelimit-remaining`）。
    fn spawn_http_stub_with(
        responses: Vec<(u16, String, Vec<&'static str>)>,
    ) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = paths.clone();
        std::thread::spawn(move || {
            for (status, body, extra_headers) in responses {
                let Ok((stream, _)) = listener.accept() else { break };
                let mut reader = BufReader::new(stream);
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() {
                    break;
                }
                let path = request_line.split_whitespace().nth(1).unwrap_or("").to_string();
                sink.lock().unwrap().push(path);
                let mut content_length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() {
                        break;
                    }
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
                if content_length > 0 {
                    let mut body = vec![0u8; content_length];
                    let _ = reader.read_exact(&mut body);
                }
                let reason = match status {
                    200 => "OK",
                    404 => "Not Found",
                    _ => "Error",
                };
                let extra = extra_headers
                    .iter()
                    .map(|h| format!("{h}\r\n"))
                    .collect::<String>();
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len(),
                );
                let _ = reader.get_mut().write_all(response.as_bytes());
                let _ = reader.get_mut().flush();
            }
        });
        (addr, paths)
    }

    fn stub_client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(5))
            .connect_timeout(std::time::Duration::from_secs(3))
            .build()
            .expect("client")
    }

    /// 黑洞桩：接下连接后一直不回包，模拟被墙到超时的候选。比「连一个没人监听
    /// 的端口」更适合做传输失败夹具——Windows 上连接被拒要重试 SYN，耗时不可控。
    fn spawn_silent_stub() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                // 握住连接、不读不写，直到对端放弃；时限由被测方的候选超时决定
                std::thread::sleep(Duration::from_secs(5));
                drop(stream);
            }
        });
        addr
    }

    /// 一个此刻无人监听的本地端口（连上去最终被拒；Windows 上可能要 1–2s）。
    fn closed_port() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr")
    }

    fn official(url: impl Into<String>) -> ManifestCandidate {
        ManifestCandidate {
            url: url.into(),
            source: MirrorSource::Official,
        }
    }

    fn proxied(url: impl Into<String>) -> ManifestCandidate {
        ManifestCandidate {
            url: url.into(),
            source: MirrorSource::Proxy,
        }
    }

    /// 测试用检查计划：地址全部指向本地桩，时限取短值（不拖慢测试）。
    fn test_plan(
        client: &reqwest::Client,
        api_url: impl Into<String>,
        proxied_api_urls: Vec<String>,
        manifest_urls: Vec<ManifestCandidate>,
    ) -> CheckPlan<'_> {
        CheckPlan {
            client,
            api_url: api_url.into(),
            proxied_api_urls,
            manifest_urls,
            timeouts: CheckTimeouts {
                main_chain: Duration::from_millis(500),
                candidate: Duration::from_millis(400),
            },
        }
    }

    fn releases_body(tags: &[(&str, bool, &str)]) -> String {
        let releases: Vec<serde_json::Value> = tags
            .iter()
            .map(|(tag, pre, notes)| release_item(tag, *pre, notes))
            .collect();
        serde_json::to_string(&releases).expect("releases 序列化")
    }

    /// 主链成功：releases 列表解析出完整 outcome（notes + 多版本 pending）。
    #[tokio::test]
    async fn main_chain_github_api_parses_full_outcome() {
        let releases = serde_json::json!([
            release_item("v0.27.4", false, "主链更新日志"),
            release_item("v0.27.5-beta", true, "预发布"),
            release_item("v0.27.3", false, "上一版"),
        ])
        .to_string();
        let (addr, _) = spawn_http_stub(vec![(200, releases)]);
        let url = format!("http://{addr}/repos/o/r/releases?per_page=10");

        let out = super::check_via_github_api(&stub_client(), &url, "o/r", "0.27.3", false)
            .await
            .expect("主链应成功");
        assert!(out.has_update);
        assert_eq!(out.latest_version, "0.27.4");
        assert!(!out.latest_is_prerelease);
        assert!(out.release_notes.contains("主链更新日志"));
        assert_eq!(out.updates.len(), 1, "只有 0.27.4 > 0.27.3");
        // recent 含当前版本（0.27.3）且不做版本比较；预发布条目保留（0.31.12）
        let recent_versions: Vec<&str> =
            out.recent_updates.iter().map(|e| e.version.as_str()).collect();
        assert_eq!(recent_versions, ["0.27.4", "0.27.5-beta", "0.27.3"]);
        assert!(out.recent_updates[1].prerelease);
        assert!(!out.degraded);
        assert!(out.error.is_none());
    }

    /// 0.31.12：包含预发布——最新版取版本号最高者（不是接口第一条），待更新列表
    /// 按版本号降序；同一份返回在稳定模式下结果不变。
    #[tokio::test]
    async fn main_chain_inclusive_picks_highest_version() {
        // 正式热修（0.27.4）晚于更高的 beta（0.28.0-beta.1）发布，排在接口第一条
        let releases = serde_json::json!([
            release_item("v0.27.4", false, "正式热修"),
            release_item("v0.28.0-beta.1", true, "预发布说明"),
            release_item("v0.27.3", false, "上一版"),
        ])
        .to_string();
        let (addr, _) = spawn_http_stub(vec![(200, releases.clone())]);
        let url = format!("http://{addr}/repos/o/r/releases?per_page=10");

        let out = super::check_via_github_api(&stub_client(), &url, "o/r", "0.27.3", true)
            .await
            .expect("主链应成功");
        assert!(out.has_update);
        assert_eq!(out.latest_version, "0.28.0-beta.1");
        assert!(out.latest_is_prerelease);
        assert!(out.release_notes.contains("预发布说明"));
        assert!(out.release_url.ends_with("/tag/v0.28.0-beta.1"));
        let pending: Vec<&str> = out.updates.iter().map(|e| e.version.as_str()).collect();
        assert_eq!(pending, ["0.28.0-beta.1", "0.27.4"], "按版本号降序，不是接口顺序");

        let (addr, _) = spawn_http_stub(vec![(200, releases)]);
        let url = format!("http://{addr}/repos/o/r/releases?per_page=10");
        let stable = super::check_via_github_api(&stub_client(), &url, "o/r", "0.27.3", false)
            .await
            .expect("主链应成功");
        assert_eq!(stable.latest_version, "0.27.4");
        assert!(!stable.latest_is_prerelease);
        let pending: Vec<&str> = stable.updates.iter().map(|e| e.version.as_str()).collect();
        assert_eq!(pending, ["0.27.4"], "稳定模式不含预发布");
    }

    /// 0.31.12：已在预发布版上——稳定模式不被更低的正式版打扰（已是最新），
    /// 包含预发布能找到下一个 beta。
    #[tokio::test]
    async fn main_chain_on_prerelease_build() {
        let releases = serde_json::json!([
            release_item("v0.28.0-beta.2", true, "下一个 beta"),
            release_item("v0.28.0-beta.1", true, "当前版本"),
            release_item("v0.27.4", false, "更低的正式版"),
        ])
        .to_string();

        let (addr, _) = spawn_http_stub(vec![(200, releases.clone())]);
        let url = format!("http://{addr}/repos/o/r/releases");
        let stable = super::check_via_github_api(&stub_client(), &url, "o/r", "0.28.0-beta.1", false)
            .await
            .expect("主链应成功");
        assert!(!stable.has_update, "正式版 0.27.4 低于当前预发布版");
        assert_eq!(stable.latest_version, "0.27.4");
        assert!(stable.updates.is_empty());

        let (addr, _) = spawn_http_stub(vec![(200, releases)]);
        let url = format!("http://{addr}/repos/o/r/releases");
        let inclusive = super::check_via_github_api(&stub_client(), &url, "o/r", "0.28.0-beta.1", true)
            .await
            .expect("主链应成功");
        assert!(inclusive.has_update);
        assert_eq!(inclusive.latest_version, "0.28.0-beta.2");
        assert!(inclusive.latest_is_prerelease);
    }

    /// 主链非 2xx / 坏 JSON → Err（由调用方决定降级）；原因分别是 Http 与 Parse。
    #[tokio::test]
    async fn main_chain_non_2xx_and_bad_json_return_err() {
        let (addr, _) = spawn_http_stub(vec![(404, "{}".to_string())]);
        let url = format!("http://{addr}/releases");
        let err = super::check_via_github_api(&stub_client(), &url, "o/r", "0.27.3", false)
            .await
            .expect_err("404 应失败");
        assert_eq!(err.cause, super::MainChainCause::Http);
        assert_eq!(err.to_string(), "GitHub API 返回 404 Not Found");

        let (addr2, _) = spawn_http_stub(vec![(200, "not json".to_string())]);
        let url2 = format!("http://{addr2}/releases");
        let err = super::check_via_github_api(&stub_client(), &url2, "o/r", "0.27.3", true)
            .await
            .expect_err("坏 JSON 应失败");
        assert_eq!(err.cause, super::MainChainCause::Parse);
        assert!(err.to_string().starts_with("响应解析失败"), "{}", err);

        // 连接被拒 → Unreachable（「主站不可达」）
        let url3 = format!("http://{}/releases", closed_port());
        let err = super::check_via_github_api(&stub_client(), &url3, "o/r", "0.27.3", false)
            .await
            .expect_err("连接被拒应失败");
        assert_eq!(err.cause, super::MainChainCause::Unreachable);
    }

    /// 限流判定：429 恒算；403 只在剩余额度为 0 时算（其它 403 是普通接口错误）。
    #[tokio::test]
    async fn rate_limit_is_429_or_403_with_no_quota() {
        use super::is_rate_limited;
        use reqwest::header::{HeaderMap, HeaderValue};
        use reqwest::StatusCode;

        let headers = |value: &str| {
            let mut map = HeaderMap::new();
            map.insert("x-ratelimit-remaining", HeaderValue::from_str(value).unwrap());
            map
        };
        assert!(is_rate_limited(StatusCode::TOO_MANY_REQUESTS, &HeaderMap::new()));
        assert!(is_rate_limited(StatusCode::FORBIDDEN, &headers("0")));
        assert!(!is_rate_limited(StatusCode::FORBIDDEN, &HeaderMap::new()));
        assert!(!is_rate_limited(StatusCode::FORBIDDEN, &headers("12")));
        assert!(!is_rate_limited(
            StatusCode::INTERNAL_SERVER_ERROR,
            &headers("0")
        ));

        // 403 + 额度为 0 经主链归为 RateLimited，而不是笼统的接口错误
        let (addr, _) = spawn_http_stub_with(vec![(
            403,
            r#"{"message":"API rate limit exceeded"}"#.to_string(),
            vec!["x-ratelimit-remaining: 0"],
        )]);
        let url = format!("http://{addr}/releases");
        let err = super::check_via_github_api(&stub_client(), &url, "o/r", "0.27.3", false)
            .await
            .expect_err("限流应失败");
        assert_eq!(err.cause, super::MainChainCause::RateLimited);
        assert_eq!(err.to_string(), "GitHub API 返回 403 Forbidden");
    }

    /// 0.31.26：主链被限流 → 同一接口经代理重试拿到完整结果（说明、多版本列表、
    /// 预发布标记俱全），不算降级，不再去拉 latest.json。
    #[tokio::test]
    async fn proxied_main_chain_recovers_full_result() {
        use super::run_update_check;
        let client = stub_client();
        let (main_addr, main_paths) = spawn_http_stub_with(vec![(
            403,
            "{}".to_string(),
            vec!["x-ratelimit-remaining: 0"],
        )]);
        let (proxy_addr, proxy_paths) = spawn_http_stub(vec![(
            200,
            releases_body(&[
                ("v0.27.4", false, "经代理拿到的更新日志"),
                ("v0.27.5-beta", true, "预发布说明"),
                ("v0.27.3", false, "当前版本"),
            ]),
        )]);
        let api_url = format!("http://{main_addr}/repos/o/r/releases?per_page=10");
        let proxied_api = format!("http://{proxy_addr}/https://api.github.com/repos/o/r/releases?per_page=10");
        let plan = test_plan(&client, api_url, vec![proxied_api], Vec::new());

        let out = run_update_check(&plan, "o/r", "0.27.3", true).await;

        assert_eq!(main_paths.lock().unwrap().len(), 1, "直连只试一次");
        assert_eq!(
            proxy_paths.lock().unwrap().as_slice(),
            ["/https://api.github.com/repos/o/r/releases?per_page=10"],
            "代理地址 = 代理前缀 + 原接口地址"
        );
        assert!(!out.degraded, "经代理恢复是全量结果，不是降级");
        assert!(out.degraded_detail.is_none());
        assert!(out.error.is_none());
        assert!(out.has_update);
        assert_eq!(out.latest_version, "0.27.5-beta", "包含预发布的语义与直连一致");
        assert!(out.latest_is_prerelease);
        // 最新版是版本号最高的 beta，说明取它的；正式版 0.27.4 的说明在待更新列表里
        assert!(out.release_notes.contains("预发布说明"));
        assert!(out.updates[1].notes.contains("经代理拿到的更新日志"));
        let pending: Vec<&str> = out.updates.iter().map(|e| e.version.as_str()).collect();
        assert_eq!(pending, ["0.27.5-beta", "0.27.4"]);
        assert_eq!(out.recent_updates.len(), 3, "更新日志同样可用");
    }

    /// 0.31.26：代理重试逐个换源——第一个代理不转发 API（403），第二个可用。
    #[tokio::test]
    async fn proxied_main_chain_falls_through_to_next_proxy() {
        use super::run_update_check;
        let client = stub_client();
        let (main_addr, _) = spawn_http_stub_with(vec![(
            403,
            "{}".to_string(),
            vec!["x-ratelimit-remaining: 0"],
        )]);
        let (refusing_addr, refusing_paths) =
            spawn_http_stub(vec![(403, "only github.com paths".to_string())]);
        let (working_addr, _) = spawn_http_stub(vec![(200, releases_body(&[("v0.27.4", false, "说明")]))]);
        let plan = test_plan(
            &client,
            format!("http://{main_addr}/repos/o/r/releases"),
            vec![
                format!("http://{refusing_addr}/https://api.github.com/repos/o/r/releases"),
                format!("http://{working_addr}/https://api.github.com/repos/o/r/releases"),
            ],
            Vec::new(),
        );

        let out = run_update_check(&plan, "o/r", "0.27.3", false).await;

        assert_eq!(refusing_paths.lock().unwrap().len(), 1);
        assert!(!out.degraded);
        assert!(out.has_update);
        assert_eq!(out.latest_version, "0.27.4");
    }

    /// 0.31.26：主链与全部代理都连不上（连上不回包直到超时）→ 镜像 latest.json
    /// 判出版本；降级详情如实记为「主站不可达 + 经代理」。清单里的 notes 不采用
    /// ——降级语义固定为只判版本。
    #[tokio::test]
    async fn all_chains_unreachable_degrades_via_proxy_with_cause() {
        use super::{DegradedInfo, MainChainCause, MirrorSource, run_update_check};
        let client = stub_client();
        let latest = serde_json::json!({
            "version": "0.27.4",
            "notes": "镜像也有 notes，但降级语义固定不采用",
            "platforms": {},
        })
        .to_string();
        let (mirror_addr, _) = spawn_http_stub(vec![(200, latest)]);
        let plan = test_plan(
            &client,
            format!("http://{}/repos/o/r/releases", spawn_silent_stub()),
            vec![format!(
                "http://{}/https://api.github.com/repos/o/r/releases",
                spawn_silent_stub()
            )],
            vec![proxied(format!("http://{mirror_addr}/latest.json"))],
        );

        let out = run_update_check(&plan, "o/r", "0.27.3", false).await;

        assert!(out.degraded);
        assert_eq!(
            out.degraded_detail,
            Some(DegradedInfo {
                cause: MainChainCause::Unreachable,
                via: MirrorSource::Proxy,
            })
        );
        assert!(out.has_update);
        assert_eq!(out.latest_version, "0.27.4");
        assert!(!out.latest_is_prerelease, "镜像清单是 latest，只代表正式版");
        assert!(out.release_notes.is_empty(), "降级仍不提供更新说明");
        assert!(out.updates.is_empty(), "latest.json 无多版本列表");
        assert!(out.error.is_none());
    }

    /// 0.31.26：主链被限流、代理不可用，清单由官方地址应答——原因是「限流」，
    /// 来源是「官方」，不能再说成「主站不可达，经镜像检查」。
    #[tokio::test]
    async fn rate_limited_degrade_reports_cause_and_official_source() {
        use super::{DegradedInfo, MainChainCause, MirrorSource, run_update_check};
        let client = stub_client();
        let (main_addr, _) = spawn_http_stub_with(vec![(
            403,
            "{}".to_string(),
            vec!["x-ratelimit-remaining: 0"],
        )]);
        let latest = serde_json::json!({"version": "0.27.3", "platforms": {}}).to_string();
        let (mirror_addr, _) = spawn_http_stub(vec![(200, latest)]);
        let plan = test_plan(
            &client,
            format!("http://{main_addr}/repos/o/r/releases"),
            vec![format!(
                "http://{}/https://api.github.com/repos/o/r/releases",
                spawn_silent_stub()
            )],
            vec![official(format!("http://{mirror_addr}/releases/latest/download/latest.json"))],
        );

        let out = run_update_check(&plan, "o/r", "0.27.3", false).await;

        assert!(!out.has_update, "镜像版本不高于当前：降级 + 无更新（不是失败）");
        assert_eq!(out.latest_version, "0.27.3");
        assert!(out.error.is_none());
        assert_eq!(
            out.degraded_detail,
            Some(DegradedInfo {
                cause: MainChainCause::RateLimited,
                via: MirrorSource::Official,
            })
        );
    }

    /// 0.31.26：一个候选黑洞（连上不回包）只耗掉自己的时限，下一个候选照常应答。
    #[tokio::test]
    async fn silent_candidate_times_out_and_next_candidate_answers() {
        use super::{MirrorSource, run_update_check};
        let client = stub_client();
        let (main_addr, _) = spawn_http_stub_with(vec![(
            403,
            "{}".to_string(),
            vec!["x-ratelimit-remaining: 0"],
        )]);
        let latest = serde_json::json!({"version": "0.27.4", "platforms": {}}).to_string();
        let (mirror_addr, _) = spawn_http_stub(vec![(200, latest)]);
        let plan = test_plan(
            &client,
            format!("http://{main_addr}/repos/o/r/releases"),
            Vec::new(),
            vec![
                proxied(format!("http://{}/latest.json", spawn_silent_stub())),
                proxied(format!("http://{mirror_addr}/latest.json")),
            ],
        );

        let started = std::time::Instant::now();
        let out = run_update_check(&plan, "o/r", "0.27.3", false).await;
        let elapsed = started.elapsed();

        assert!(out.has_update, "黑洞候选之后仍拿到结果");
        assert_eq!(out.latest_version, "0.27.4");
        assert_eq!(out.degraded_detail.map(|d| d.via), Some(MirrorSource::Proxy));
        assert!(
            elapsed >= plan.timeouts.candidate,
            "至少等满了黑洞候选的时限，实际 {elapsed:?}"
        );
        assert!(
            elapsed < plan.timeouts.candidate * 3,
            "没有按 client 的 5s 总超时干等，实际 {elapsed:?}"
        );
    }

    /// 镜像清单的版本号必须是 semver：异常值不进界面，换下一个候选。
    #[tokio::test]
    async fn mirror_latest_json_with_invalid_version_is_skipped() {
        use super::run_update_check;
        let client = stub_client();
        let (main_addr, _) = spawn_http_stub_with(vec![(
            403,
            "{}".to_string(),
            vec!["x-ratelimit-remaining: 0"],
        )]);
        let (bad_addr, _) = spawn_http_stub(vec![(
            200,
            serde_json::json!({"version": "999.0.0.<img src=x onerror=alert(1)>", "platforms": {}})
                .to_string(),
        )]);
        let (good_addr, _) = spawn_http_stub(vec![(
            200,
            serde_json::json!({"version": "0.27.4", "platforms": {}}).to_string(),
        )]);
        let plan = test_plan(
            &client,
            format!("http://{main_addr}/repos/o/r/releases"),
            Vec::new(),
            vec![
                proxied(format!("http://{bad_addr}/latest.json")),
                proxied(format!("http://{good_addr}/latest.json")),
            ],
        );

        let out = run_update_check(&plan, "o/r", "0.27.3", false).await;

        assert!(out.has_update);
        assert_eq!(out.latest_version, "0.27.4", "非法版本号被跳过");
    }

    /// 全部候选失败才报检查失败，且不报「已是最新」。
    #[tokio::test]
    async fn mirror_all_fail_returns_err_not_latest() {
        use super::run_update_check;
        let client = stub_client();
        // 缺 version 字段 + 候选连上不回包：全部候选失败
        let (bad_addr, _) = spawn_http_stub(vec![(200, r#"{"notes":"no version"}"#.to_string())]);
        let plan = test_plan(
            &client,
            format!("http://{}/repos/o/r/releases", closed_port()),
            Vec::new(),
            vec![
                proxied(format!("http://{bad_addr}/mirror0/latest.json")),
                proxied(format!("http://{}/mirror1/latest.json", spawn_silent_stub())),
            ],
        );

        let out = run_update_check(&plan, "o/r", "0.27.3", false).await;

        let err = out.error.expect("坏响应 + 连接失败必须整体失败，不得报「已是最新」");
        assert!(!out.has_update);
        assert!(err.contains("镜像亦不可达"), "{err}");
        assert!(out.degraded_detail.is_none(), "检查失败不是降级");
    }

    /// 生产候选展开：API 重试只含「代理前缀 + 接口地址」，latest.json 候选 =
    /// 官方清单 + 全部代理。不断言顺序——它随「国内镜像优先」偏好（进程级状态）变。
    #[test]
    fn production_plan_covers_proxies_and_official_manifest() {
        let client = stub_client();
        let api_url = "https://api.github.com/repos/o/r/releases?per_page=10";
        let plan = CheckPlan::production(&client, api_url, "o/r");

        assert_eq!(plan.proxied_api_urls.len(), 3, "{:?}", plan.proxied_api_urls);
        for url in &plan.proxied_api_urls {
            assert!(url.starts_with("https://") && url.ends_with(api_url), "{url}");
            assert_ne!(url, api_url, "直连那一次不在重试列表里");
        }

        let official: Vec<&str> = plan
            .manifest_urls
            .iter()
            .filter(|c| c.source == MirrorSource::Official)
            .map(|c| c.url.as_str())
            .collect();
        assert_eq!(
            official,
            ["https://github.com/o/r/releases/latest/download/latest.json"]
        );
        let proxies: Vec<&ManifestCandidate> = plan
            .manifest_urls
            .iter()
            .filter(|c| c.source == MirrorSource::Proxy)
            .collect();
        assert_eq!(proxies.len(), 3);
        for candidate in proxies {
            assert!(candidate.url.ends_with("/releases/latest/download/latest.json"), "{}", candidate.url);
        }
    }

    /// 真实网络验证（默认跳过）。维护 `mirrors::GH_PROXY_HOSTS` 时手动跑：
    /// `cargo test --bin blink real_network_sources -- --ignored`
    /// 按生产地址展开逐个实连，断言至少一个代理能转发 GitHub API、至少一个
    /// latest.json 候选可用；失败信息里带每个候选的结果。
    #[tokio::test]
    #[ignore = "依赖真实网络与第三方代理"]
    async fn real_network_sources_still_serve_update_data() {
        let client = crate::infra::net::client(crate::infra::net::RequestCategory::Update);
        let repo_path = env!("CARGO_PKG_REPOSITORY").trim_start_matches("https://github.com/");
        let api_url = format!("https://api.github.com/repos/{repo_path}/releases?per_page=10");
        let plan = CheckPlan::production(&client, &api_url, repo_path);

        // 版本取一个必低于线上最新版的值，拿到结果即说明接口数据可用
        let mut api: Vec<(String, Result<(), String>)> = Vec::new();
        for url in &plan.proxied_api_urls {
            let result = super::check_via_github_api(&client, url, repo_path, "0.0.1", false)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string());
            api.push((url.clone(), result));
        }
        assert!(
            api.iter().any(|(_, result)| result.is_ok()),
            "没有代理能转发 GitHub API：{api:#?}"
        );

        let (latest, _) = super::check_via_mirror_latest(&plan, repo_path, "0.0.1")
            .await
            .expect("没有可用的 latest.json 候选");
        assert!(!latest.latest_version.is_empty());
    }

    /// 经代理转发的 API 响应属于不可信输入：版本号只收 semver 字符集，
    /// 页面链接只收 github.com 的 https 地址。
    #[test]
    fn release_entry_rejects_unsafe_version_and_foreign_links() {
        let entry = |tag: &str, url: &str| {
            serde_json::json!({"tag_name": tag, "prerelease": false, "body": "说明", "html_url": url})
        };

        assert!(super::release_entry(&entry("v0.27.4", "https://github.com/o/r/releases/tag/v0.27.4")).is_some());
        assert!(super::release_entry(&entry("v0.28.0-beta.1", "")).is_some(), "版本号合法即可");
        assert!(
            super::release_entry(&entry("v999.0.0.<img src=x onerror=alert(1)>", "https://github.com/o/r")).is_none(),
            "带 HTML 元字符的版本号整条丢弃"
        );
        assert!(super::release_entry(&entry("", "https://github.com/o/r")).is_none());

        let link = |url: &str| super::release_entry(&entry("v0.27.4", url)).unwrap().release_url;
        assert_eq!(link("https://github.com/o/r/releases/tag/v0.27.4"), "https://github.com/o/r/releases/tag/v0.27.4");
        assert_eq!(link("https://evil.example/phishing"), "", "非 github.com 的链接不进界面");
        assert_eq!(link("http://github.com/o/r/releases"), "", "必须 https");
        assert_eq!(link("https://github.com.evil.example/"), "", "host 必须恰好是 github.com");
        assert_eq!(link("javascript:alert(1)"), "");
    }
}
