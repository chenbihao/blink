//! OCR 配置分片——第 9 个 KV，key = `"ocr:config"`（0.22.4）。
//!
//! 独立于 AppConfig 门面，独立 opt-in。
//! 老用户首次读拿到 `OcrConfig::default()`，`backend = "auto"`（0.22.10 起），零副作用。
//!
//! ## serde 缺字段回落
//!
//! 所有字段使用 `#[serde(default)]`，旧配置或缺失字段回落到默认值。
//! `backend` 字段使用自定义 deserializer，未知字符串回落到 `Auto`（0.22.10 起默认）。
//!
//! ## 运行时快照
//!
//! `OcrRuntimeSnapshot` 是每次 recognize 开始时的不可变快照，
//! 中途修改配置不改变在途请求。

use blink_infra::local_engine::onnx_ocr::ConfidenceFilter;
use serde::{Deserialize, Serialize};

use super::store::ConfigKey;
use crate::ocr::config::{
    ComputePreference, DEFAULT_IDLE_TTL_SECONDS, OcrBackendKind, OcrLifecycle, PaddleModel,
    validate_idle_ttl,
};

/// OCR 配置分片（0.22.4）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrConfig {
    /// OCR 后端选择：`"auto"` | `"paddleocr"` | `"windows"`。
    ///
    /// 默认 `"auto"`（0.22.10 起：已安装 PaddleOCR 优先并允许冷启动）。
    /// 未知值回落到 `"auto"`。
    #[serde(default = "default_backend", deserialize_with = "deserialize_backend")]
    pub backend: OcrBackendKind,

    /// PaddleOCR 模型档位（仅 `paddleocr` / `auto` 模式生效）。
    ///
    /// 默认 `"tiny"`（唯一通过生产资格门的候选）。
    #[serde(default)]
    pub paddle_model: PaddleModel,

    /// 生命周期策略。
    #[serde(default)]
    pub lifecycle: OcrLifecycle,

    /// 空闲 TTL（秒，仅 `OnDemand` 模式生效）。
    ///
    /// 默认 300（5 分钟）。范围 10-3600。
    #[serde(default = "default_idle_ttl")]
    pub idle_ttl_seconds: u32,

    /// 计算设备偏好（0.22.4 §3.5）。
    ///
    /// 首版只允许 `auto` | `cpu`。
    /// 未验证的 cuda/vulkan/directml 不得开放。
    #[serde(default = "default_compute_preference")]
    pub compute_preference: ComputePreference,

    /// 低置信度区域的置信度下限，多字符区域用（0.29.6）。
    ///
    /// PaddleOCR 给每个识别区域一个 0–1 的置信度；低于下限的区域按图标误识丢弃，
    /// 不进入识别文本与翻译图层。`0` 表示关闭。缺省跟随 [`ConfidenceFilter::default`]。
    /// 仅 PaddleOCR 后端生效（WinRT 不提供置信度）。
    #[serde(default = "default_min_confidence")]
    pub min_confidence: f32,

    /// 恰好一个非空白字符的区域单独使用的下限（0.29.6）。
    ///
    /// 图标单独成框时几乎都被读成 0–1 个字符，所以这一档比 [`Self::min_confidence`] 严。
    #[serde(default = "default_min_single_char_confidence")]
    pub min_single_char_confidence: f32,
}

fn default_backend() -> OcrBackendKind {
    OcrBackendKind::Auto
}

fn default_idle_ttl() -> u32 {
    DEFAULT_IDLE_TTL_SECONDS
}

fn default_compute_preference() -> ComputePreference {
    ComputePreference::Auto
}

fn default_min_confidence() -> f32 {
    ConfidenceFilter::default().min_confidence
}

fn default_min_single_char_confidence() -> f32 {
    ConfidenceFilter::default().min_single_char_confidence
}

/// 自定义 deserializer：未知字符串回落到 `Auto`（0.22.10 起默认）。
fn deserialize_backend<'de, D>(deserializer: D) -> Result<OcrBackendKind, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s: String = Deserialize::deserialize(deserializer).unwrap_or_default();
    match s.as_str() {
        "windows" => Ok(OcrBackendKind::Windows),
        "paddleocr" => Ok(OcrBackendKind::PaddleOcr),
        "auto" => Ok(OcrBackendKind::Auto),
        _ => {
            tracing::warn!(
                value = %s,
                "OcrConfig.backend 未知值，回落到 auto"
            );
            Ok(OcrBackendKind::Auto)
        }
    }
}

impl Default for OcrConfig {
    fn default() -> Self {
        Self {
            backend: default_backend(),
            paddle_model: PaddleModel::default(),
            lifecycle: OcrLifecycle::default(),
            idle_ttl_seconds: default_idle_ttl(),
            compute_preference: default_compute_preference(),
            min_confidence: default_min_confidence(),
            min_single_char_confidence: default_min_single_char_confidence(),
        }
    }
}

/// 是否为有限的 0–1 区间内的数。
fn is_unit_interval(value: f32) -> bool {
    value.is_finite() && (0.0..=1.0).contains(&value)
}

impl OcrConfig {
    /// 校验配置完整性。
    ///
    /// 返回 `Err(message)` 如果有无效值。
    pub fn validate(&self) -> Result<(), String> {
        validate_idle_ttl(self.idle_ttl_seconds)?;

        // 0.22.4 §3.5: compute_preference 首版只允许 auto | cpu
        if !matches!(
            self.compute_preference,
            ComputePreference::Auto | ComputePreference::Cpu
        ) {
            return Err(format!(
                "compute_preference {:?} 未开放，首版只允许 auto 或 cpu",
                self.compute_preference
            ));
        }

        if !is_unit_interval(self.min_confidence) {
            return Err(format!(
                "min_confidence {} 必须在 0–1 之间",
                self.min_confidence
            ));
        }
        if !is_unit_interval(self.min_single_char_confidence) {
            return Err(format!(
                "min_single_char_confidence {} 必须在 0–1 之间",
                self.min_single_char_confidence
            ));
        }

        // paddleocr 模式只允许 production-ready 模型
        if matches!(
            self.backend,
            OcrBackendKind::PaddleOcr | OcrBackendKind::Auto
        ) && !self.paddle_model.is_production_ready()
        {
            return Err(format!(
                "paddle_model {:} 未通过生产资格门，只有 tiny 可用",
                self.paddle_model
            ));
        }

        Ok(())
    }

    /// 是否需要 PaddleOCR 引擎（backend 为 paddleocr 或 auto）。
    #[allow(dead_code)] // 预留：供未来路由逻辑使用
    pub fn needs_paddleocr(&self) -> bool {
        matches!(
            self.backend,
            OcrBackendKind::PaddleOcr | OcrBackendKind::Auto
        )
    }

    /// 转为运行时快照（不可变，每次 recognize 开始时快照）。
    pub fn to_snapshot(&self) -> OcrRuntimeSnapshot {
        OcrRuntimeSnapshot {
            backend: self.backend,
            paddle_model: self.paddle_model,
            lifecycle: self.lifecycle,
            idle_ttl_seconds: self.idle_ttl_seconds,
            compute_preference: self.compute_preference,
        }
    }

    /// 投影为 PaddleOCR 管线的低置信度区域过滤阈值（0.29.6）。
    ///
    /// 每次 recognize 构造请求时调用——设置页改了下限，下一次识别即生效。
    pub fn confidence_filter(&self) -> ConfidenceFilter {
        ConfidenceFilter {
            min_confidence: self.min_confidence,
            min_single_char_confidence: self.min_single_char_confidence,
        }
    }
}

/// OCR 运行时快照（不可变）。
///
/// 每次 recognize 开始时从 `OcrConfig` 快照，
/// 中途修改配置不改变在途请求。
#[derive(Debug, Clone, Copy)]
pub struct OcrRuntimeSnapshot {
    pub backend: OcrBackendKind,
    /// 预留：当前快照逻辑不读取此字段，保留供未来诊断使用。
    #[allow(dead_code)]
    pub paddle_model: PaddleModel,
    pub lifecycle: OcrLifecycle,
    pub idle_ttl_seconds: u32,
    /// 预留：当前快照逻辑不读取此字段，保留供未来诊断使用。
    #[allow(dead_code)]
    pub compute_preference: ComputePreference,
}

impl OcrRuntimeSnapshot {
    /// 是否需要 PaddleOCR。
    pub fn needs_paddleocr(&self) -> bool {
        matches!(
            self.backend,
            OcrBackendKind::PaddleOcr | OcrBackendKind::Auto
        )
    }
}

impl From<&OcrConfig> for OcrRuntimeSnapshot {
    fn from(cfg: &OcrConfig) -> Self {
        cfg.to_snapshot()
    }
}

impl ConfigKey for OcrConfig {
    const KEY: &'static str = "ocr:config";
}

// ── 配置缓存 ──────────────────────────────────────────────────────────────

// Task 15: 改用 LazyLock<RwLock<OcrConfig>>——缓存始终存在，不会因 OnceLock set
// 失败而静默保留旧值。启动加载通过 replace 写入，更新通过 write 写入。
use std::sync::{LazyLock, RwLock};

static CONFIG_CACHE: LazyLock<RwLock<OcrConfig>> =
    LazyLock::new(|| RwLock::new(OcrConfig::default()));
static CONFIG_UPDATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, thiserror::Error)]
pub enum OcrConfigWriteError {
    #[error("OCR 配置校验失败: {0}")]
    Validation(String),
    #[error("保存 OCR 配置失败: {0}")]
    Storage(String),
}

impl From<String> for OcrConfigWriteError {
    fn from(detail: String) -> Self {
        Self::Storage(detail)
    }
}

/// 原子更新持久化分片，并按提交顺序发布运行时配置。
pub async fn update_config(
    pool: &sqlx::SqlitePool,
    update: impl Fn(&mut OcrConfig),
) -> Result<OcrConfig, OcrConfigWriteError> {
    let _guard = CONFIG_UPDATE.lock().await;
    let config =
        blink_domain_config::store::ConfigStore::try_update(pool, |config: &mut OcrConfig| {
            update(config);
            config.validate().map_err(OcrConfigWriteError::Validation)
        })
        .await?;
    update_cache(&config);
    Ok(config)
}

/// 初始化配置缓存（main.rs 启动时调用）。
///
/// 从 SQLite ConfigStore 异步读取后注入缓存。
///
/// **Task 15**: 使用 `write().replace()` 替代 `OnceLock::set()`，
/// 保证多次调用不会静默失败——第二次调用会替换值而非被忽略。
pub fn init_cache(config: OcrConfig) {
    if let Ok(mut guard) = CONFIG_CACHE.write() {
        *guard = config;
    } else {
        tracing::error!("OcrConfig 缓存初始化失败：RwLock write poisoned");
    }
}

/// 从 SQLite ConfigStore 加载并初始化缓存。
///
/// **Task 15**: 可测试的启动加载 helper——与 main.rs 启动路径调用相同的逻辑。
/// 测试可传入 SQLite pool，验证加载 → 缓存 → coordinator snapshot 全链路。
///
/// `ConfigStore::get` 在不存在或解析失败时返回 `OcrConfig::default()`，
/// 所以此函数不会失败——但调用方可用返回值判断是否为默认值。
pub async fn load_and_init_cache(pool: &sqlx::SqlitePool) -> OcrConfig {
    let config: OcrConfig = blink_domain_config::store::ConfigStore::get(pool).await;
    init_cache(config.clone());
    config
}

/// 更新配置缓存（`set_ocr_config` 命令调用后同步）。
///
/// **Task 15**: 不再静默忽略写入失败——如果 RwLock poison 则记录错误。
fn update_cache(config: &OcrConfig) {
    if let Ok(mut guard) = CONFIG_CACHE.write() {
        *guard = config.clone();
    } else {
        tracing::error!("OcrConfig 缓存更新失败：RwLock write poisoned");
    }
}

/// 同步读取配置缓存。
///
/// **Task 15**: LazyLock 保证缓存始终存在，不会返回 "未初始化" 的 default。
/// 默认值仍为 `backend = auto`（0.22.10 起）。
pub fn get_ocr_config() -> OcrConfig {
    CONFIG_CACHE.read().map(|g| g.clone()).unwrap_or_default()
}

/// **Task 15**: 仅供测试——重置缓存为 default。
#[cfg(test)]
pub fn reset_cache_for_test() {
    if let Ok(mut guard) = CONFIG_CACHE.write() {
        *guard = OcrConfig::default();
    }
}

/// **Task 15**: 仅供测试——直接注入缓存值。
#[cfg(test)]
pub fn set_cache_for_test(config: OcrConfig) {
    if let Ok(mut guard) = CONFIG_CACHE.write() {
        *guard = config;
    }
}

// ── 测试 ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    static CACHE_TEST_GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn concurrent_confidence_patches_publish_committed_config() {
        use blink_domain_config::store::ConfigStore;

        let _guard = CACHE_TEST_GATE.lock().await;
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        sqlx::query("CREATE TABLE config (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL)")
            .execute(&pool)
            .await
            .unwrap();
        blink_infra::data::config::set_config(&pool, OcrConfig::KEY, r#"{"futureField":true}"#)
            .await
            .unwrap();

        let (multi, single) = tokio::join!(
            update_config(&pool, |config| config.min_confidence = 0.65),
            update_config(&pool, |config| config.min_single_char_confidence = 0.9),
        );
        multi.unwrap();
        single.unwrap();

        let loaded: OcrConfig = ConfigStore::get_checked(&pool).await.unwrap();
        assert_eq!(loaded.min_confidence, 0.65);
        assert_eq!(loaded.min_single_char_confidence, 0.9);
        assert_eq!(
            get_ocr_config().confidence_filter(),
            loaded.confidence_filter()
        );

        let invalid = update_config(&pool, |config| config.min_confidence = 1.5).await;
        assert!(matches!(invalid, Err(OcrConfigWriteError::Validation(_))));
        assert_eq!(
            get_ocr_config().confidence_filter(),
            loaded.confidence_filter()
        );
        let persisted = blink_infra::data::config::config_value(&pool, OcrConfig::KEY)
            .await
            .unwrap()
            .unwrap();
        let persisted: serde_json::Value = serde_json::from_str(&persisted).unwrap();
        assert_eq!(persisted["futureField"], true);
        assert_eq!(
            serde_json::from_value::<OcrConfig>(persisted)
                .unwrap()
                .confidence_filter(),
            loaded.confidence_filter()
        );
        reset_cache_for_test();
    }

    #[test]
    fn default_is_auto_backend() {
        let cfg = OcrConfig::default();
        assert_eq!(cfg.backend, OcrBackendKind::Auto);
        assert_eq!(cfg.paddle_model, PaddleModel::Tiny);
        assert_eq!(cfg.lifecycle, OcrLifecycle::OnDemand);
        assert_eq!(cfg.idle_ttl_seconds, 300);
        assert_eq!(cfg.compute_preference, ComputePreference::Auto);
        // 0.29.6：阈值缺省只有管线过滤器一处真源
        assert_eq!(cfg.confidence_filter(), ConfidenceFilter::default());
    }

    #[test]
    fn serde_roundtrip() {
        let cfg = OcrConfig {
            backend: OcrBackendKind::PaddleOcr,
            paddle_model: PaddleModel::Tiny,
            lifecycle: OcrLifecycle::OnDemand,
            idle_ttl_seconds: 600,
            compute_preference: ComputePreference::Cpu,
            min_confidence: 0.42,
            min_single_char_confidence: 0.91,
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let back: OcrConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(cfg.backend, back.backend);
        assert_eq!(cfg.paddle_model, back.paddle_model);
        assert_eq!(cfg.idle_ttl_seconds, back.idle_ttl_seconds);
        assert_eq!(cfg.compute_preference, back.compute_preference);
        assert_eq!(cfg.confidence_filter(), back.confidence_filter());
    }

    #[test]
    fn serde_unknown_backend_falls_back_to_auto() {
        let json = r#"{"backend":"unknown_value"}"#;
        let cfg: OcrConfig = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.backend, OcrBackendKind::Auto);
    }

    #[test]
    fn serde_missing_all_fields_uses_defaults() {
        let json = r#"{}"#;
        let cfg: OcrConfig = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.backend, OcrBackendKind::Auto);
        assert_eq!(cfg.paddle_model, PaddleModel::Tiny);
        assert_eq!(cfg.idle_ttl_seconds, 300);
        assert_eq!(cfg.confidence_filter(), ConfidenceFilter::default());
    }

    #[test]
    fn serde_confidence_thresholds_use_camel_case_keys() {
        // 设置页 / 偏好命令走 camelCase；缺字段的旧配置回落到管线缺省
        let json = r#"{"minConfidence":0.25,"minSingleCharConfidence":0.6}"#;
        let cfg: OcrConfig = serde_json::from_str(json).unwrap();
        assert_eq!(
            cfg.confidence_filter(),
            ConfidenceFilter {
                min_confidence: 0.25,
                min_single_char_confidence: 0.6,
            }
        );

        let old = r#"{"backend":"windows","idleTtlSeconds":120}"#;
        let cfg: OcrConfig = serde_json::from_str(old).unwrap();
        assert_eq!(cfg.confidence_filter(), ConfidenceFilter::default());
    }

    #[test]
    fn validate_rejects_confidence_thresholds_outside_unit_interval() {
        for bad in [-0.01_f32, 1.01, f32::NAN, f32::INFINITY] {
            assert!(
                OcrConfig {
                    min_confidence: bad,
                    ..Default::default()
                }
                .validate()
                .is_err(),
                "min_confidence={bad} 应被拒绝"
            );
            assert!(
                OcrConfig {
                    min_single_char_confidence: bad,
                    ..Default::default()
                }
                .validate()
                .is_err(),
                "min_single_char_confidence={bad} 应被拒绝"
            );
        }

        // 0（关闭过滤）与 1 都是合法端点
        assert!(
            OcrConfig {
                min_confidence: 0.0,
                min_single_char_confidence: 1.0,
                ..Default::default()
            }
            .validate()
            .is_ok()
        );
    }

    #[test]
    fn validate_accepts_defaults() {
        let cfg = OcrConfig::default();
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn validate_rejects_non_production_model_with_paddleocr() {
        let cfg = OcrConfig {
            backend: OcrBackendKind::PaddleOcr,
            paddle_model: PaddleModel::Small,
            ..Default::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn validate_rejects_invalid_idle_ttl() {
        let cfg = OcrConfig {
            idle_ttl_seconds: 5,
            ..Default::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn needs_paddleocr_for_paddleocr_and_auto() {
        assert!(
            OcrConfig {
                backend: OcrBackendKind::PaddleOcr,
                ..Default::default()
            }
            .needs_paddleocr()
        );

        assert!(
            OcrConfig {
                backend: OcrBackendKind::Auto,
                ..Default::default()
            }
            .needs_paddleocr()
        );

        assert!(
            !OcrConfig {
                backend: OcrBackendKind::Windows,
                ..Default::default()
            }
            .needs_paddleocr()
        );
    }

    #[test]
    fn snapshot_is_immutable_copy() {
        let cfg = OcrConfig {
            backend: OcrBackendKind::Auto,
            idle_ttl_seconds: 120,
            ..Default::default()
        };
        let snap = cfg.to_snapshot();
        assert_eq!(snap.backend, OcrBackendKind::Auto);
        assert_eq!(snap.idle_ttl_seconds, 120);
        assert!(snap.needs_paddleocr());
    }

    #[test]
    fn validate_rejects_unsupported_compute_preference() {
        // cuda/vulkan/directml 在 0.22.4 未开放
        let cfg = OcrConfig {
            compute_preference: ComputePreference::Cuda,
            ..Default::default()
        };
        assert!(cfg.validate().is_err());

        let cfg = OcrConfig {
            compute_preference: ComputePreference::Vulkan,
            ..Default::default()
        };
        assert!(cfg.validate().is_err());

        let cfg = OcrConfig {
            compute_preference: ComputePreference::Directml,
            ..Default::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn validate_accepts_auto_and_cpu_only() {
        let cfg = OcrConfig {
            compute_preference: ComputePreference::Auto,
            ..Default::default()
        };
        assert!(cfg.validate().is_ok());

        let cfg = OcrConfig {
            compute_preference: ComputePreference::Cpu,
            ..Default::default()
        };
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn serde_compute_preference_roundtrip() {
        let cfg = OcrConfig {
            compute_preference: ComputePreference::Cpu,
            ..Default::default()
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let back: OcrConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(cfg.compute_preference, back.compute_preference);
    }

    #[tokio::test]
    async fn sqlite_persistence_survives_restart() {
        // Task 3: 写入 paddleocr/auto，模拟重启后保持原值
        use blink_domain_config::store::ConfigStore;
        use sqlx::sqlite::SqlitePoolOptions;

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("in-memory pool");
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS config (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at INTEGER NOT NULL DEFAULT 0
        )",
        )
        .execute(&pool)
        .await
        .expect("create config table");

        let config = OcrConfig {
            backend: OcrBackendKind::PaddleOcr,
            paddle_model: PaddleModel::Tiny,
            lifecycle: OcrLifecycle::KeepRunning,
            idle_ttl_seconds: 600,
            compute_preference: ComputePreference::Cpu,
            min_confidence: 0.3,
            min_single_char_confidence: 0.7,
        };

        // 写入
        ConfigStore::set(&pool, &config).await.expect("写入失败");

        // 模拟重启——清空内存缓存后重新读取
        let loaded: OcrConfig = ConfigStore::get(&pool).await;
        assert_eq!(loaded.backend, config.backend);
        assert_eq!(loaded.paddle_model, config.paddle_model);
        assert_eq!(loaded.lifecycle, config.lifecycle);
        assert_eq!(loaded.idle_ttl_seconds, config.idle_ttl_seconds);
        assert_eq!(loaded.compute_preference, config.compute_preference);
        assert_eq!(loaded.confidence_filter(), config.confidence_filter());
    }

    /// Task 15: 验证 load_and_init_cache 全链路——
    /// SQLite 写入 → load_and_init_cache → get_ocr_config 读取 → 值一致。
    #[tokio::test]
    async fn load_and_init_cache_full_chain() {
        use blink_domain_config::store::ConfigStore;
        use sqlx::sqlite::SqlitePoolOptions;

        let _guard = CACHE_TEST_GATE.lock().await;
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("in-memory pool");
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS config (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at INTEGER NOT NULL DEFAULT 0
        )",
        )
        .execute(&pool)
        .await
        .expect("create config table");

        // 写入非默认配置到 SQLite
        let config = OcrConfig {
            backend: OcrBackendKind::PaddleOcr,
            paddle_model: PaddleModel::Tiny,
            lifecycle: OcrLifecycle::KeepRunning,
            idle_ttl_seconds: 600,
            compute_preference: ComputePreference::Cpu,
            ..Default::default()
        };
        ConfigStore::set(&pool, &config).await.expect("写入失败");

        // Task 15: 通过 load_and_init_cache 加载（与 main.rs 启动路径相同）
        let loaded = load_and_init_cache(&pool).await;
        assert_eq!(loaded.backend, config.backend);
        assert_eq!(loaded.compute_preference, config.compute_preference);

        // 验证内存缓存与 SQLite 一致
        let cached = get_ocr_config();
        assert_eq!(cached.backend, config.backend);
        assert_eq!(cached.compute_preference, config.compute_preference);
    }

    /// Task 15: 验证 default 值——SQLite 为空时 load_and_init_cache 返回 default。
    #[tokio::test]
    async fn load_and_init_cache_defaults_when_empty() {
        use sqlx::sqlite::SqlitePoolOptions;

        let _guard = CACHE_TEST_GATE.lock().await;
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("in-memory pool");
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS config (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at INTEGER NOT NULL DEFAULT 0
        )",
        )
        .execute(&pool)
        .await
        .expect("create config table");

        // 重置缓存为非默认值，验证 load 会覆盖
        set_cache_for_test(OcrConfig {
            backend: OcrBackendKind::PaddleOcr,
            ..Default::default()
        });

        // SQLite 无配置——load_and_init_cache 返回 default（0.22.10 起为 Auto）
        let loaded = load_and_init_cache(&pool).await;
        assert_eq!(loaded.backend, OcrBackendKind::Auto);
        assert_eq!(loaded.compute_preference, ComputePreference::Auto);

        // 缓存也应为 default
        let cached = get_ocr_config();
        assert_eq!(cached.backend, OcrBackendKind::Auto);

        // 清理
        reset_cache_for_test();
    }

    /// Task 15: 验证 update_cache 不静默失败——多次调用 init_cache 可覆盖。
    #[tokio::test]
    async fn init_cache_replaceable() {
        let _guard = CACHE_TEST_GATE.lock().await;
        // 第一次 init
        init_cache(OcrConfig {
            backend: OcrBackendKind::PaddleOcr,
            ..Default::default()
        });
        assert_eq!(get_ocr_config().backend, OcrBackendKind::PaddleOcr);

        // 第二次 init——应该覆盖，不被忽略
        init_cache(OcrConfig {
            backend: OcrBackendKind::Auto,
            ..Default::default()
        });
        assert_eq!(get_ocr_config().backend, OcrBackendKind::Auto);

        // update_cache 也应覆盖
        update_cache(&OcrConfig {
            backend: OcrBackendKind::Windows,
            ..Default::default()
        });
        assert_eq!(get_ocr_config().backend, OcrBackendKind::Windows);

        // 清理
        reset_cache_for_test();
    }
}
