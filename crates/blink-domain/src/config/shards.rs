//! 配置分片 struct 定义（0.14.6 §2.1 从 `app/config.rs` 迁入）。
//!
//! 包含 AppConfig 的 6 个分片 + 引擎配置分片 + ContextConfig + ScreenshotConfig。
//! ConfigKey impl 随各自 struct 定义一起。

use serde::{Deserialize, Serialize};

use super::store::ConfigKey;

// ── HotkeyConfig ─────────────────────────────────────────────────────────────

/// 快捷键配置。
///
/// **0.8.8 分片扩展**：原只承载按键数据,现在合并 `tap_threshold` / `grace_period`
/// 两字段,让 `app.hotkey` KV 分片包含所有"热键行为"配置(对齐 phases/0.8 §8.4)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotkeyConfig {
    pub modifiers: Vec<String>,
    pub key: String,
    pub display: String,
    #[serde(default = "default_tap_threshold")]
    pub tap_threshold: u64,
    #[serde(default = "default_grace_period")]
    pub grace_period: u64,
    /// 仅当前台为其他应用的全屏窗口时让出快捷键。
    #[serde(default = "default_true")]
    pub pause_in_fullscreen: bool,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            modifiers: vec!["alt".to_string()],
            key: " ".to_string(),
            display: "Alt+Space".to_string(),
            tap_threshold: default_tap_threshold(),
            grace_period: default_grace_period(),
            pause_in_fullscreen: default_true(),
        }
    }
}

impl ConfigKey for HotkeyConfig {
    const KEY: &'static str = "app.hotkey";
}

fn default_tap_threshold() -> u64 {
    300
}
fn default_grace_period() -> u64 {
    500
}

// ── AppearanceConfig ──────────────────────────────────────────────────────────

/// 0.22.13：引导向导当前版本。
///
/// welcome 引导页随二进制发布、始终渲染最新内容；发布新引导时本值 +1，
/// 启动时 `onboarding_version < ONBOARDING_VERSION` 即弹出引导，完成/跳过后写回本值。
/// 存量老用户（0.22.13 前的记录）一次性迁移为 0（未完成当前版），升级后补看一次新版向导。
/// 0.25.28：v2——第 4 步新增「丝滑小妙招」入口（等同完成引导并直达设置页指南 tab）。
pub const ONBOARDING_VERSION: u32 = 2;

/// 外观配置分片，包含主窗口底色与本机磨砂偏好。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppearanceConfig {
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_false")]
    pub auto_start: bool,
    #[serde(default = "default_log_level")]
    pub log_level: String,
    /// AI HTTP 请求/响应体日志开关（0.21.16，默认关）。体量极大（带 MCP 工具池的请求体
    /// 一次可达几十 KB），仅排查 provider 兼容问题时开启；开启后以 debug 级打印。
    #[serde(default = "default_false")]
    pub ai_http_body_log: bool,
    #[serde(default = "default_window_opacity")]
    pub window_opacity: f64,
    #[serde(default = "default_true")]
    pub window_acrylic: bool,
    /// 0.22.13：已完成/看过的最新引导版本。None = 0.22.13 前的存量记录
    /// （见 `app_config::get_config` 一次性迁移）；Some(n) = 已完成至第 n 版。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onboarding_version: Option<u32>,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            language: default_language(),
            auto_start: false,
            log_level: default_log_level(),
            ai_http_body_log: false,
            window_opacity: default_window_opacity(),
            window_acrylic: true,
            onboarding_version: None,
        }
    }
}

impl ConfigKey for AppearanceConfig {
    const KEY: &'static str = "app.appearance";
}

// ── SearchConfig ──────────────────────────────────────────────────────────────

/// 主窗口列表滚轮策略，普通搜索与剪贴板共用。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WheelMode {
    #[default]
    Step,
    Page,
}

/// 搜索行为分片。历史 / 结果数 / 分页 / 滚轮 / surface takeover。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchConfig {
    #[serde(default = "default_true")]
    pub search_history_enabled: bool,
    #[serde(default = "default_30")]
    pub search_history_days: u32,
    #[serde(default = "default_50")]
    pub max_results: u32,
    #[serde(default = "default_page_size")]
    pub page_size: u32,
    #[serde(default)]
    pub wheel_mode: WheelMode,
    #[serde(default = "default_surface_takeover_enabled")]
    pub surface_takeover_enabled: bool,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            search_history_enabled: true,
            search_history_days: 30,
            max_results: 50,
            page_size: default_page_size(),
            wheel_mode: WheelMode::default(),
            surface_takeover_enabled: true,
        }
    }
}

impl ConfigKey for SearchConfig {
    const KEY: &'static str = "app.search";
}

// ── SuggestionConfig ──────────────────────────────────────────────────────────

/// 建议行为分片。autosuggest + proactive + 0.24 双槽门槛/降频 + 展示策略开关组。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuggestionConfig {
    #[serde(default = "default_true")]
    pub autosuggest_enabled: bool,
    #[serde(default = "default_autosuggest_min_score")]
    pub autosuggest_min_score: f64,
    #[serde(default = "default_autosuggest_tab_key")]
    pub autosuggest_tab_key: String,
    #[serde(default = "default_false")]
    pub proactive_enabled: bool,
    #[serde(default = "default_5")]
    pub empty_query_topn: u32,
    /// Secondary 槽门槛（0.24 §3.4）：精确挡掉 0.55 兜底——第二槽也该是有把握的建议。
    #[serde(default = "default_secondary_min_rank")]
    pub secondary_min_rank: f64,
    /// 建议降频（0.24 §3.8 会话级抑制，设置页文案"建议降频"）：同 (kind, origin,
    /// 指纹) 连续 3 次未采纳 → 本会话抑制该候选。默认开（触发条件保守、误杀成本低）。
    #[serde(default = "default_true")]
    pub suppress_repeated: bool,
    /// 输入补全显示开关（0.24 §5.6 设置投影）：Completion 影子候选（首拼 → keyword）。
    #[serde(default = "default_true")]
    pub completion_enabled: bool,
    /// 环境建议显示开关：awareness 派生候选（选区/剪贴板翻译与 AI）。
    /// query 派生候选（如直接输入英文的翻译）不受此开关影响——它是输入意图不是环境。
    #[serde(default = "default_true")]
    pub context_suggestion_enabled: bool,
    /// AI 兜底建议显示开关：AskAi 候选（AI Provider 可用性 `ai_available` 之上的
    /// 建议域独立闸——关建议不连坐 AI 功能本身，AI Provider 配置留在其真源）。
    #[serde(default = "default_true")]
    pub ai_suggestion_enabled: bool,
    /// 第二建议槽显示开关（secondary 槽）：关闭时只出 primary 单槽。
    #[serde(default = "default_true")]
    pub secondary_enabled: bool,
}

impl Default for SuggestionConfig {
    fn default() -> Self {
        Self {
            autosuggest_enabled: true,
            autosuggest_min_score: 0.7,
            autosuggest_tab_key: "Tab".to_string(),
            proactive_enabled: false,
            empty_query_topn: 5,
            secondary_min_rank: default_secondary_min_rank(),
            suppress_repeated: true,
            completion_enabled: true,
            context_suggestion_enabled: true,
            ai_suggestion_enabled: true,
            secondary_enabled: true,
        }
    }
}

impl ConfigKey for SuggestionConfig {
    const KEY: &'static str = "app.suggestion";
}

fn default_secondary_min_rank() -> f64 {
    0.60
}

// ── ChordConfig ───────────────────────────────────────────────────────────────

/// Chord 交互分片。总开关 + 提示可见性 + 键位绑定（0.10.7）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChordConfig {
    #[serde(default = "default_true")]
    pub chord_enabled: bool,
    #[serde(default = "default_true")]
    pub chord_hint_visible: bool,
    #[serde(default)]
    pub bindings: crate::chord::ChordBindings,
}

impl Default for ChordConfig {
    fn default() -> Self {
        Self {
            chord_enabled: true,
            chord_hint_visible: true,
            bindings: crate::chord::ChordBindings::default(),
        }
    }
}

impl ConfigKey for ChordConfig {
    const KEY: &'static str = "app.chord";
}

// ── QuickPanelConfig（0.31.16）───────────────────────────────────────────────

/// 工作台配置分片——key = `"app.quick_panel"`。
///
/// `hide_on_blur`（0.31.16）：工作台失焦隐藏开关。默认开启，与主窗口失焦
/// 隐藏同行为；关闭后工作台成为常驻窗口，切走前台应用不收起。chord 设置页
/// 与工作台选项菜单双入口读写本字段。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuickPanelConfig {
    #[serde(default = "default_true")]
    pub hide_on_blur: bool,
}

impl Default for QuickPanelConfig {
    fn default() -> Self {
        Self { hide_on_blur: default_true() }
    }
}

impl ConfigKey for QuickPanelConfig {
    const KEY: &'static str = "app.quick_panel";
}

// ── DisableConfig ─────────────────────────────────────────────────────────────

/// 三类 disable 黑名单聚合分片。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DisableConfig {
    #[serde(default)]
    pub disabled_builtin_actions: Vec<String>,
    #[serde(default)]
    pub disabled_context_bindings: Vec<String>,
    #[serde(default)]
    pub disabled_chord_actions: Vec<String>,
}

impl ConfigKey for DisableConfig {
    const KEY: &'static str = "app.disable";
}

// ── StartMenuConfig ───────────────────────────────────────────────────────────

/// 应用搜索配置（StartMenuEngine）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartMenuConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_3")]
    pub scan_depth: u32,
    #[serde(default = "default_true")]
    pub include_uwp: bool,
    #[serde(default = "default_true")]
    pub include_system_shortcuts: bool,
    #[serde(default)]
    pub discover_system_settings: bool,
}

impl Default for StartMenuConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            scan_depth: 3,
            include_uwp: true,
            include_system_shortcuts: true,
            discover_system_settings: false,
        }
    }
}

impl ConfigKey for StartMenuConfig {
    const KEY: &'static str = "engine:start_menu";
}

// ── CalcConfig ────────────────────────────────────────────────────────────────

/// 计算器配置（CalcEngine）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalcConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for CalcConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl ConfigKey for CalcConfig {
    const KEY: &'static str = "engine:calc";
}

// ── FileSearchConfig ──────────────────────────────────────────────────────────

/// 文件搜索配置（FileEngine）。
///
/// 数据源模式 `data_source`：
/// - `"auto"`（默认）：用户 Everything HTTP → 托管 Everything 实例（0.26.14，
///   按需懒启动）→ 降级本地扫描
/// - `"everything"`：只用用户 Everything HTTP，不可用则无文件结果
/// - `"managed"`：只用 blink 托管的 Everything 实例（0.26.14）
/// - `"local"`：只用本地目录扫描，不尝试 Everything
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileSearchConfig {
    #[serde(default = "default_file_search_enabled")]
    pub enabled: bool,
    #[serde(default = "default_data_source")]
    pub data_source: String,
    /// 探测/连接已有 Everything 服务的 HTTP 端口（0.26.23 起为唯一用户端口：
    /// 托管实例监听端口内部从 `DEFAULT_MANAGED_PORT` 起避让分配，不再暴露配置）。
    #[serde(default = "default_file_search_everything_port")]
    pub everything_port: u16,
    #[serde(default = "default_file_search_max_results")]
    pub max_results: u32,
    #[serde(default = "default_local_dirs")]
    pub local_dirs: Vec<String>,
    #[serde(default = "default_local_max_depth")]
    pub local_max_depth: u32,
    #[serde(default = "default_local_cache_ttl")]
    pub local_cache_ttl_sec: u64,
    #[serde(default = "default_local_max_results")]
    pub local_max_results: u32,
    /// 0.26.14：`auto` 链中启用托管 Everything 实例（用户未装 Everything 时
    /// 设置页一键下载受管 1.4 便携版）。默认开——链路仍先探测用户实例。
    #[serde(default = "default_true")]
    pub managed_everything_enabled: bool,
}

impl Default for FileSearchConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            data_source: "auto".to_string(),
            everything_port: 80,
            max_results: 20,
            local_dirs: default_local_dirs(),
            local_max_depth: 3,
            local_cache_ttl_sec: 300,
            local_max_results: 50,
            managed_everything_enabled: true,
        }
    }
}

// ── WebLinksConfig（0.26.12）──────────────────────────────────────────────────

/// 单条超链/搜索引擎条目（0.26.12）。
///
/// 是否搜索型由 `url_template` 含 `{query}` 推导（无独立字段）：搜索型只在
/// keyword 触发时出现，直达型额外参与 Mixed 混排召回。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WebLinkEntry {
    /// 稳定 id（新增时生成，编辑保持不变；SearchItem 去重键用它）。
    pub id: String,
    /// 显示名（参与混排 fuzzy 与拼音首字母召回）。
    pub name: String,
    /// 触发词：`<keyword>` 打开主页，`<keyword> <arg>` 前缀搜索。
    /// 不含空白、非保留前缀 `ai`、不与 engine/插件触发词冲突（保存时校验，
    /// 加载时 warn 跳过——运行期插件 trigger 变化可能后来占用）。
    pub keyword: String,
    /// 无参数时打开的主页。留空则从搜索模板提取 origin；旧直达 URL 原样保留。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub home_url: String,
    /// URL 模板；每个 `{query}` 替换为 UTF-8 percent-encoding 后的参数。
    /// 可为空（仅配置主页时）。保留字段名以兼容既有配置。
    #[serde(default)]
    pub url_template: String,
    /// 条目开关；false 不注册 keyword、不参与混排。
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// 快捷超链配置分片（WebEngine，0.26.12）。
///
/// `seeded` 区分「从未生成默认表」与「用户清空」——启动时 `seeded=false` 写入
/// 种子表并置 true（仿 0.21.10 `exposure_seeded`），此后用户清空不会回生默认表。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebLinksConfig {
    #[serde(default)]
    pub entries: Vec<WebLinkEntry>,
    #[serde(default)]
    pub seeded: bool,
}

impl Default for WebLinksConfig {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            seeded: false,
        }
    }
}

impl ConfigKey for WebLinksConfig {
    const KEY: &'static str = "app.weblinks";
}

impl WebLinksConfig {
    /// 升级未改动的种子主页/搜索地址，不覆盖用户自定义地址或已清空的表。
    pub fn upgrade_home_urls(&mut self) -> bool {
        let mut changed = false;
        // 只升级旧默认 GitHub 直达地址；保留名称、触发词、禁用状态及自定义 URL。
        for entry in &mut self.entries {
            if entry.id == "github"
                && entry.home_url.is_empty()
                && matches!(
                    entry.url_template.as_str(),
                    "https://github.com" | "https://github.com/"
                )
            {
                entry.home_url = "https://github.com/".into();
                entry.url_template = "https://github.com/search?q={query}&ref=opensearch".into();
                changed = true;
            }
        }
        for seed in Self::seed().entries.into_iter().filter(|e| !e.home_url.is_empty()) {
            if let Some(entry) = self.entries.iter_mut().find(|e|
                e.id == seed.id && e.url_template == seed.url_template && e.home_url.is_empty()) {
                entry.home_url = seed.home_url;
                changed = true;
            }
        }
        changed
    }

    /// 首次种子表。Google 收录但默认禁用——默认网络环境可达性不稳定，
    /// 收录可自行启用而非缺席（2026-10 定案）。
    pub fn seed() -> Self {
        fn entry(id: &str, name: &str, keyword: &str, url: &str, enabled: bool) -> WebLinkEntry {
            WebLinkEntry {
                id: id.to_string(),
                name: name.to_string(),
                keyword: keyword.to_string(),
                home_url: if id == "bilibili" { "https://www.bilibili.com/".to_string() } else { String::new() },
                url_template: url.to_string(),
                enabled,
            }
        }
        Self {
            entries: vec![
                entry("bing", "Bing", "bing", "https://www.bing.com/search?q={query}", true),
                entry("baidu", "百度", "bd", "https://www.baidu.com/s?wd={query}", true),
                entry(
                    "github",
                    "GitHub",
                    "gh",
                    "https://github.com/search?q={query}&ref=opensearch",
                    true,
                ),
                entry(
                    "bilibili",
                    "Bilibili",
                    "bili",
                    "https://search.bilibili.com/all?keyword={query}",
                    true,
                ),
                entry(
                    "zhihu",
                    "知乎",
                    "zh",
                    "https://www.zhihu.com/search?type=content&q={query}",
                    true,
                ),
                entry(
                    "wikipedia",
                    "Wikipedia",
                    "wiki",
                    "https://en.wikipedia.org/w/index.php?search={query}",
                    true,
                ),
                entry(
                    "google",
                    "Google",
                    "g",
                    "https://www.google.com/search?q={query}",
                    false,
                ),
            ],
            seeded: true,
        }
    }
}

// ── BookmarksConfig（0.26.13）─────────────────────────────────────────────────

/// 浏览器书签配置分片（BookmarkEngine，0.26.13）。
///
/// 书签属敏感数据：v1 只服务本地搜索，不注册 Capability、不进 AI/MCP 出口。
/// `keyword` 触发词独占（`bm rust`）；`mix_into_global` 默认关——书签量大，
/// 混排会淹没常规应用结果，开启后仅最近 `MIXED_PREFILTER_POOL` 条参与召回。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookmarksConfig {
    /// 引擎总开关；false 不注册 keyword、不扫描、不混排。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 独占触发词（默认 `bm`）。不含空白、非保留前缀 `ai`、不与 engine/插件
    /// 触发词冲突（保存时校验，加载时 warn 跳过注册）。
    #[serde(default = "default_bookmark_keyword")]
    pub keyword: String,
    /// 参与常规混排（默认关，2026-10-18 定案）。热切换即时生效——
    /// `takeover_only()` 读运行时快照。
    #[serde(default)]
    pub mix_into_global: bool,
    /// 启用的 Chromium 系浏览器（`chrome` / `edge` / `brave`，仅根目录不同）。
    #[serde(default = "default_bookmark_browsers")]
    pub browsers: Vec<String>,
    /// 内存索引条目上限（超出截断 + 日志 + 设置页提示）。默认 50k。
    #[serde(default = "default_bookmark_max_entries")]
    pub max_entries: u32,
}

impl Default for BookmarksConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            keyword: default_bookmark_keyword(),
            mix_into_global: false,
            browsers: default_bookmark_browsers(),
            max_entries: default_bookmark_max_entries(),
        }
    }
}

impl ConfigKey for BookmarksConfig {
    const KEY: &'static str = "app.bookmarks";
}

fn default_bookmark_keyword() -> String {
    "bm".to_string()
}

fn default_bookmark_browsers() -> Vec<String> {
    vec!["chrome".to_string(), "edge".to_string(), "brave".to_string()]
}

fn default_bookmark_max_entries() -> u32 {
    50_000
}

// ── UpdateConfig（0.26.20）───────────────────────────────────────────────────

/// 更新提醒分片（0.26.20）：自动检查开关 + 检查状态三项。
///
/// `latest_version` 只记录「最近一次成功检查得到的最新发布版」；是否构成
/// 「可用更新」由 app 层结合当前应用版本与 `dismissed_version` 判定
/// （domain 不感知应用版本号，`env!("CARGO_PKG_VERSION")` 是 bin 侧概念）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateConfig {
    /// 自动检查总开关（默认开）。关闭 = 后台静默检查不跑、建议槽与托盘版本
    /// 提示不出现；设置页手动「检查更新」与主窗口内置动作不受影响（用户主动
    /// 行为不拦）。
    #[serde(default = "default_true")]
    pub auto_check_enabled: bool,
    /// 最近一次检查时间（Unix 秒，0 = 从未）。后台 24h 节流判据；失败也推进——
    /// 24h 内最多一次尝试，避免断网场景每小时重试打满 GitHub 匿名限流。
    #[serde(default)]
    pub last_check: i64,
    /// 最近一次成功检查得到的最新版本（空串 = 未知）。
    #[serde(default)]
    pub latest_version: String,
    /// 用户已读屏蔽的版本（建议槽 Tab 采纳或显式关闭时记录；发布更新的版本
    /// 后自动恢复提示）。
    #[serde(default)]
    pub dismissed_version: String,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            auto_check_enabled: true,
            last_check: 0,
            latest_version: String::new(),
            dismissed_version: String::new(),
        }
    }
}

impl ConfigKey for UpdateConfig {
    const KEY: &'static str = "app.update";
}

// ── NetworkConfig（0.27.4，第 9 配置分片）────────────────────────────────────

/// 网络代理配置分片（phase 0.27 §8.4）。
///
/// KV key `network`，值形如 `{ "http": null|"http://host:port", "https": ... }`。
/// **空配置语义（完全显式直连）**：未配置 = 忽略 `HTTP_PROXY`/`HTTPS_PROXY`
/// 等环境变量、不读 Windows 系统代理、不做升级检测提示。loopback 恒直连。
/// 存量用户的 `engine:_global_proxy` 值在 app 启动时一次性迁移到本分片。
///
/// `prefer_cn_mirror` 是「优先使用国内镜像下载」本机偏好（默认开启），
/// 对有可用镜像的受管公开下载优先使用镜像，失败后自动尝试官方源。该分片整体
/// 不随 WebDAV 同步（config_sync/portable FIXED_SHARDS 不含 `network`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NetworkConfig {
    /// HTTP 协议出网代理（`http://host:port`）；None = 该协议直连。
    #[serde(default)]
    pub http: Option<String>,
    /// HTTPS 协议出网代理；None = 该协议直连。
    #[serde(default)]
    pub https: Option<String>,
    /// 优先使用国内镜像下载，官方源兜底。
    #[serde(default = "default_true")]
    pub prefer_cn_mirror: bool,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            http: None,
            https: None,
            prefer_cn_mirror: true,
        }
    }
}

impl ConfigKey for NetworkConfig {
    const KEY: &'static str = "network";
}

impl NetworkConfig {
    /// 从前端原始输入构造（空串/空白归一 None），并交给 net 工厂校验。
    pub fn from_raw(http: &str, https: &str) -> Result<Self, blink_infra::net::NetPolicyError> {
        let policy = blink_infra::net::NetPolicy::from_raw(http, https)?;
        Ok(Self {
            http: policy.http,
            https: policy.https,
            ..Self::default()
        })
    }

    /// 转换为 infra net 工厂的策略快照。
    pub fn to_policy(&self) -> blink_infra::net::NetPolicy {
        blink_infra::net::NetPolicy {
            http: self.http.clone(),
            https: self.https.clone(),
        }
    }

    /// 是否配置了任一代理（false = 完全显式直连）。
    pub fn has_proxy(&self) -> bool {
        self.http.as_deref().is_some_and(|s| !s.trim().is_empty())
            || self.https.as_deref().is_some_and(|s| !s.trim().is_empty())
    }
}

// ── ContextConfig ─────────────────────────────────────────────────────────────

/// Context 层配置：控制唤起时的环境采集行为。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub clipboard_enabled: bool,
    #[serde(default = "default_true")]
    pub selection_enabled: bool,
    /// 文件选中感知（0.27.3）：Explorer/桌面选中项经 Shell COM 采集，
    /// 供复制路径/定位建议。默认开。
    #[serde(default = "default_true")]
    pub file_selection_enabled: bool,
    #[serde(default)]
    pub sensitive_apps: Vec<String>,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            clipboard_enabled: true,
            selection_enabled: true,
            file_selection_enabled: true,
            sensitive_apps: Vec::new(),
        }
    }
}

impl ConfigKey for ContextConfig {
    const KEY: &'static str = "context:config";
}

impl ContextConfig {
    /// 判断进程名是否在敏感应用黑名单（大小写不敏感）。
    pub fn is_sensitive(&self, process_name: &str) -> bool {
        let name = process_name.to_ascii_lowercase();
        self.sensitive_apps
            .iter()
            .any(|s| s.trim().eq_ignore_ascii_case(&name))
    }
}

// ── ScreenshotConfig ──────────────────────────────────────────────────────────

/// 截图翻译图层（译文盖回图片）的配色档位（0.29.4）。
///
/// 界面上是一个下拉，前端内部拆成「背景策略 × 字色模式」两个维度：
/// [`TranslateOverlayStyle::BlurNeutral`] = 高斯模糊底 + 按底色深浅自动选的中性字；
/// [`TranslateOverlayStyle::Sampled`] = 平均色底 + 采样原文字色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum TranslateOverlayStyle {
    /// 模糊背景：模糊底配以中性字色。
    BlurNeutral,
    /// 算法增强识别颜色：还原原文字色与背景色，彩色文字更贴近原图。
    #[default]
    Sampled,
}

/// 截图 overlay 配置分片。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotConfig {
    #[serde(default)]
    pub toolbar_layout: super::screenshot_layout::ScreenshotToolbarLayout,
    #[serde(default = "default_true")]
    pub prewarm_ocr: bool,
    /// 长截图诊断开关（0.17.x 从 localStorage 迁移到 SQLite 配置库）。
    #[serde(default)]
    pub scroll_debug: bool,
    /// OCR 诊断开关（0.17.5：开启后截图工具栏显示 OCR 诊断按钮）。
    #[serde(default)]
    pub ocr_debug: bool,
    /// 控件级智能吸附（0.18.2：UIA 逐层 BFS 收集控件矩形，悬停吸附到子控件）。
    /// 默认开启；关闭后截图拖拽仅窗口级吸附。
    #[serde(default = "default_true")]
    pub control_snap: bool,
    /// 控件吸附 BFS 最大深度（0.18.2：控制 UIA 树遍历几层子元素）。
    /// 默认 15。范围 1-20。值越大能识别更深层的控件，但 COM 调用更多、超时风险更大。
    #[serde(default = "default_control_snap_depth")]
    pub control_snap_depth: u32,
    /// 控件吸附超时毫秒数（0.18.2：BFS deadline，超时后返回已收集的部分结果）。
    /// 默认 1000。异步收集不阻塞 overlay，宽松超时让更多应用在 budget 内到达有用控件层。
    #[serde(default = "default_control_snap_deadline_ms")]
    pub control_snap_deadline_ms: u32,
    /// 控件吸附最小尺寸（0.18.2：物理像素，控件宽或高低于此值则完全跳过：不收集为 hint 也不展开子树）。
    /// 默认 50。范围 1-200。跳过微型控件以节省 COM 调用预算。
    #[serde(default = "default_control_snap_min_size")]
    pub control_snap_min_size: u32,
    /// 窗口边缘吸附半径（0.21.x：控件级吸附开启时，鼠标落在窗口四边 R px 内吸附整个窗口，
    /// 保证在控件铺满窗口时仍能选到整窗）。默认 10。范围 1-200。
    #[serde(default = "default_window_edge_snap")]
    pub window_edge_snap: u32,
    /// 预选挖洞遮罩（0.25.14：智能吸附预选框内部不再被整屏暗罩盖住，框内提亮、
    /// 框外保持暗罩，对标 PixPin）。默认开启；关闭后回退整屏暗罩视觉。
    #[serde(default = "default_true")]
    pub preselection_cutout: bool,
    /// 翻译图层颜色渲染（0.29.4）：译文盖回图片时的底与字色。
    /// 默认「算法增强识别颜色」，旧配置缺此字段时沿用同一默认值。
    /// 本机配置，不参与跨设备同步（与 `toolbar_layout` 以外的截图字段一致）。
    #[serde(default)]
    pub translate_overlay_style: TranslateOverlayStyle,
}

impl Default for ScreenshotConfig {
    fn default() -> Self {
        Self {
            toolbar_layout: Default::default(),
            prewarm_ocr: true,
            scroll_debug: false,
            ocr_debug: false,
            control_snap: true,
            control_snap_depth: default_control_snap_depth(),
            control_snap_deadline_ms: default_control_snap_deadline_ms(),
            control_snap_min_size: default_control_snap_min_size(),
            window_edge_snap: default_window_edge_snap(),
            preselection_cutout: true,
            translate_overlay_style: TranslateOverlayStyle::default(),
        }
    }
}

impl ConfigKey for ScreenshotConfig {
    const KEY: &'static str = "screenshot:config";
}

// ── 默认值函数 ─────────────────────────────────────────────────────────────────

fn default_language() -> String {
    "zh".to_string()
}

fn default_log_level() -> String {
    "error".to_string()
}

fn default_surface_takeover_enabled() -> bool {
    true
}

pub(super) fn default_window_opacity() -> f64 {
    0.75
}

fn default_theme() -> String {
    "auto".to_string()
}

fn default_true() -> bool {
    true
}

fn default_false() -> bool {
    false
}

fn default_30() -> u32 {
    30
}

fn default_50() -> u32 {
    50
}

fn default_page_size() -> u32 {
    9
}

fn default_3() -> u32 {
    3
}

fn default_5() -> u32 {
    5
}

fn default_control_snap_depth() -> u32 {
    15
}

fn default_control_snap_deadline_ms() -> u32 {
    1000
}

fn default_control_snap_min_size() -> u32 {
    50
}

fn default_window_edge_snap() -> u32 {
    10
}

fn default_autosuggest_min_score() -> f64 {
    0.7
}

fn default_autosuggest_tab_key() -> String {
    "Tab".to_string()
}

fn default_file_search_enabled() -> bool {
    true
}

fn default_data_source() -> String {
    "auto".to_string()
}

fn default_file_search_everything_port() -> u16 {
    80
}

fn default_file_search_max_results() -> u32 {
    20
}

fn default_local_dirs() -> Vec<String> {
    vec![
        "Desktop".to_string(),
        "Documents".to_string(),
        "Downloads".to_string(),
        "StartMenu".to_string(),
    ]
}

fn default_local_max_depth() -> u32 {
    3
}

fn default_local_cache_ttl() -> u64 {
    300
}

fn default_local_max_results() -> u32 {
    50
}

// ── AiPermissionConfig（0.17.8）──────────────────────────────────────────────────

/// AI 权限记忆配置分片——第 9 个 KV，key = `"app.ai_permission"`。
///
/// 控制 AI 危险操作确认的跨会话持久化记忆行为。
/// 独立于 `AIConfig`（第 7 分片），因为权限记忆是用户安全偏好，
/// 不应与 AI provider/model 配置耦合。
///
/// **设计**（见 phases/0.17-enhancement-polish.md §3.10 定案 4）：
/// - `memory_enabled`：总开关，默认 true。关闭时不查 DB，DB 数据保留。
/// - `memory_days`：记忆天数，默认 7。太短频繁确认体验差，太长安全性降低。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiPermissionConfig {
    /// 权限记忆总开关。默认 true——用户确认一次后在配置天数内不再重复询问。
    /// 关闭时 `is_trusted` 不查 DB 直接返回 false，DB 数据保留（重新开启后恢复）。
    #[serde(default = "default_true")]
    pub memory_enabled: bool,

    /// 记忆天数。默认 7 天。
    #[serde(default = "default_permission_days")]
    pub memory_days: u64,
}

impl Default for AiPermissionConfig {
    fn default() -> Self {
        Self {
            memory_enabled: true,
            memory_days: default_permission_days(),
        }
    }
}

impl ConfigKey for AiPermissionConfig {
    const KEY: &'static str = "app.ai_permission";
}

fn default_permission_days() -> u64 {
    7
}

// ── AiCapabilityAccessConfig（0.21.5）──────────────────────────────────────────

/// AI Capability 出口授权配置分片——key = `"ai.capability_access"`。
///
/// 控制哪些 Capability 可以进入 AI tool 池。
///
/// **设计**（见 phases/0.21 §3.4）：
/// - `schema_version`：配置 schema 版本，当前固定为 1。
/// - `profile`：初始化来源标记（`"recommended"` = 首次升级自动生成）。
///   只记录初始化来源，不在每次启动重新套默认；一旦持久化，后续只读 `enabled_capabilities`。
/// - `enabled_capabilities`：用户授权的 Capability id 集合，是 AI tool 池的唯一真源。
///
/// **推荐集合生成规则**（§3.4）：
/// - 代码允许 `LocalAi` 且 `DangerClass::Safe` 的普通生产能力默认开启。
/// - Safe + sensitive 的普通读取能力也默认开启，但调用时仍走 sensitive 确认。
/// - Dangerous、仅本地、诊断信息采集和诊断恢复类默认关闭。
/// - 用户修改后以持久化的 capability id 集合为真源；未来新增 Capability 不自动进入已有用户的 allowlist。
/// - 纯对话模式仍为空 tool 池.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiCapabilityAccessConfig {
    /// Schema 版本。当前固定为 1。
    #[serde(default = "default_ai_access_schema_version")]
    pub schema_version: u32,

    /// 初始化来源标记。`"recommended"` = 首次升级自动生成推荐集合。
    /// 只记录来源，不重新套默认。
    #[serde(default = "default_ai_access_profile")]
    pub profile: String,

    /// 用户授权的 Capability id 集合——AI tool 池的唯一真源。
    #[serde(default)]
    pub enabled_capabilities: Vec<String>,

    /// 种子状态标记。`false` = 未初始化，需要首次生成推荐集合；
    /// `true` = 已生成过推荐集合，用户关闭全部能力后应保持为空。
    /// 0.21.11 新增，解决用户清空 allowlist 后重启又被重新填充的问题。
    #[serde(default)]
    pub seeded: bool,
}

impl Default for AiCapabilityAccessConfig {
    fn default() -> Self {
        Self {
            schema_version: default_ai_access_schema_version(),
            profile: default_ai_access_profile(),
            enabled_capabilities: Vec::new(),
            seeded: false,
        }
    }
}

impl ConfigKey for AiCapabilityAccessConfig {
    const KEY: &'static str = "ai.capability_access";
}

fn default_ai_access_schema_version() -> u32 {
    1
}

fn default_ai_access_profile() -> String {
    "recommended".to_string()
}

// ── SyncSettingsConfig（0.28.6）───────────────────────────────────────────────

/// 最近一次同步结果摘要（仅展示用）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LastSyncRecord {
    pub revision: u64,
    /// Unix 秒。
    pub at: i64,
    /// 粗粒度结果：up_to_date / done / awaiting_resolution / error。
    pub outcome: String,
}

/// WebDAV 同步连接信息分片——**全部留本机**（phase §3.5：WebDAV 登录信息
/// 不漫游）。密码只在 CM（`SecretRef::webdav_password()`），KV 不存。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SyncSettingsConfig {
    /// 规范化后的根 URL（空 = 未配置）。
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync: Option<LastSyncRecord>,
}

impl ConfigKey for SyncSettingsConfig {
    const KEY: &'static str = "sync:settings";
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 0.24 §3.4/§3.8/§5.6：SuggestionConfig 默认值钉死——展示策略开关组全开、
    /// 降频默认开、secondary 门槛 0.60（精确挡掉 0.55 兜底）。
    #[test]
    fn suggestion_config_defaults() {
        let c = SuggestionConfig::default();
        assert!(c.autosuggest_enabled);
        assert!((c.autosuggest_min_score - 0.7).abs() < 1e-9);
        assert_eq!(c.autosuggest_tab_key, "Tab");
        assert!((c.secondary_min_rank - 0.60).abs() < 1e-9);
        assert!(c.suppress_repeated);
        assert!(c.completion_enabled);
        assert!(c.context_suggestion_enabled);
        assert!(c.ai_suggestion_enabled);
        assert!(c.secondary_enabled);
        assert!(!c.proactive_enabled);
        assert_eq!(c.empty_query_topn, 5);
    }

    /// 旧格式 KV（0.24.5 前只有 enabled/min_score/tab_key）反序列化不得误关新特性：
    /// 五个新开关与 secondary_min_rank 走 serde 默认（phase §5.6 设置投影验收）。
    #[test]
    fn suggestion_config_legacy_json_keeps_new_defaults() {
        let legacy = r#"{"autosuggest_enabled":true,"autosuggest_min_score":0.8,"autosuggest_tab_key":"ArrowRight"}"#;
        let c: SuggestionConfig = serde_json::from_str(legacy).unwrap();
        assert!((c.autosuggest_min_score - 0.8).abs() < 1e-9);
        assert_eq!(c.autosuggest_tab_key, "ArrowRight");
        assert!(c.suppress_repeated);
        assert!(c.completion_enabled);
        assert!(c.context_suggestion_enabled);
        assert!(c.ai_suggestion_enabled);
        assert!(c.secondary_enabled);
        assert!((c.secondary_min_rank - 0.60).abs() < 1e-9);
    }

    /// 空 JSON / 部分字段 → 全默认（KV 损坏时的 `unwrap_or_default` 同语义兜底）。
    #[test]
    fn suggestion_config_empty_json_defaults() {
        let c: SuggestionConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(c, SuggestionConfig::default());
    }

    /// 0.26.13：旧分片（无 bookmarks 字段）反序列化必须得到 `bm` 默认触发词、
    /// 混排默认关、三浏览器默认启用；显式 false/空表保持用户选择。
    #[test]
    fn bookmarks_config_legacy_json_keeps_defaults() {
        let legacy = r#"{"enabled":true,"keyword":"shuqian"}"#;
        let c: BookmarksConfig = serde_json::from_str(legacy).unwrap();
        assert_eq!(c.keyword, "shuqian");
        assert!(!c.mix_into_global, "混排默认关");
        assert_eq!(c.browsers, ["chrome", "edge", "brave"]);
        assert_eq!(c.max_entries, 50_000);

        let empty: BookmarksConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(empty.keyword, "bm");
        assert!(empty.enabled);

        let cleared = r#"{"browsers":["edge"]}"#;
        let c: BookmarksConfig = serde_json::from_str(cleared).unwrap();
        assert_eq!(c.browsers, ["edge"]);
    }

    /// 0.26.20：旧分片（无 update 字段）反序列化保持默认——自动检查开、
    /// 从未检查、版本未知、未屏蔽；显式关闭与已记录状态原样保留。
    #[test]
    fn update_config_legacy_json_keeps_defaults() {
        let empty: UpdateConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, UpdateConfig::default());

        let legacy = r#"{"latest_version":"0.26.21","last_check":1770000000}"#;
        let c: UpdateConfig = serde_json::from_str(legacy).unwrap();
        assert!(c.auto_check_enabled, "缺字段的开关默认开");
        assert_eq!(c.latest_version, "0.26.21");
        assert_eq!(c.last_check, 1770000000);
        assert_eq!(c.dismissed_version, "");

        let off = r#"{"auto_check_enabled":false,"latest_version":"0.26.21","dismissed_version":"0.26.21"}"#;
        let c: UpdateConfig = serde_json::from_str(off).unwrap();
        assert!(!c.auto_check_enabled);
        assert_eq!(c.dismissed_version, "0.26.21");
    }

    /// 0.25.14：旧分片（无 preselection_cutout 字段）反序列化必须默认开启挖洞，
    /// 升级零迁移；显式 false 保持关闭。
    #[test]
    fn screenshot_config_legacy_json_keeps_cutout_default() {
        let legacy = r#"{"prewarm_ocr":true,"window_edge_snap":10}"#;
        let c: ScreenshotConfig = serde_json::from_str(legacy).unwrap();
        assert!(c.preselection_cutout, "旧配置缺字段应默认开启挖洞遮罩");
        let off = r#"{"prewarm_ocr":true,"preselectionCutout":false}"#;
        let c: ScreenshotConfig = serde_json::from_str(off).unwrap();
        assert!(!c.preselection_cutout, "显式关闭（camelCase）应保持关闭");
        let empty: ScreenshotConfig = serde_json::from_str("{}").unwrap();
        let default = ScreenshotConfig::default();
        assert_eq!(empty.prewarm_ocr, default.prewarm_ocr);
        assert_eq!(empty.control_snap, default.control_snap);
        assert_eq!(empty.window_edge_snap, default.window_edge_snap);
        assert_eq!(empty.preselection_cutout, default.preselection_cutout);
    }

    #[test]
    fn screenshot_config_defaults_to_sampled_and_preserves_saved_blur() {
        let legacy = r#"{"prewarmOcr":true,"windowEdgeSnap":10}"#;
        let c: ScreenshotConfig = serde_json::from_str(legacy).unwrap();
        assert_eq!(c.translate_overlay_style, TranslateOverlayStyle::Sampled);
        let c: ScreenshotConfig =
            serde_json::from_str(r#"{"translateOverlayStyle":"blurNeutral"}"#).unwrap();
        assert_eq!(
            c.translate_overlay_style,
            TranslateOverlayStyle::BlurNeutral
        );
        let json = serde_json::to_value(ScreenshotConfig::default()).unwrap();
        assert_eq!(json["translateOverlayStyle"], "sampled");
        assert_eq!(
            json["translateOverlayStyle"],
            serde_json::to_value(TranslateOverlayStyle::default()).unwrap()
        );
    }

    #[test]
    fn appearance_and_network_defaults_preserve_explicit_values() {
        let appearance = AppearanceConfig::default();
        let omitted: AppearanceConfig = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
        assert!(appearance.window_acrylic && omitted.window_acrylic);
        assert_eq!(appearance.window_opacity, 0.75);
        assert_eq!(omitted.window_opacity, 0.75);
        let saved: AppearanceConfig =
            serde_json::from_str(r#"{"window_acrylic":false,"window_opacity":1.0}"#).unwrap();
        assert!(!saved.window_acrylic);
        assert_eq!(saved.window_opacity, 1.0);

        let network: NetworkConfig = serde_json::from_str("{}").unwrap();
        assert!(network.prefer_cn_mirror);
        assert_eq!(network, NetworkConfig::default());
        assert!(NetworkConfig::from_raw("", "").unwrap().prefer_cn_mirror);
        let saved: NetworkConfig = serde_json::from_str(r#"{"prefer_cn_mirror":false}"#).unwrap();
        assert!(!saved.prefer_cn_mirror);
    }
}
