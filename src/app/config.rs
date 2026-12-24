//! 配置 re-export 垫片。
//!
//! 所有配置类型 + 操作函数已迁入 `domain::config`。
//! 此文件保留 re-export 以避免 app 层大量 import 改动。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tauri::Manager;

pub use crate::domain::config::app_config::*;
pub use crate::domain::config::plugin_config::*;
pub use crate::domain::config::shards::*;
pub use crate::domain::config::store::*;

// ── 输入配置快照刷新 ──────────────────────────────────────────────────────────

/// Hook 配置快照版本。按刷新完成顺序递增，供 reducer 拒绝陈旧消息。
static INPUT_CONFIG_REVISION: AtomicU64 = AtomicU64::new(1);

/// 刷新输入配置快照并推送到 hook 线程。
///
/// 从 DB 读取热键/chord 配置，从 `ChordRegistry` 派生 `exclusive_tap_keys`，
/// 构建完整 `InputConfigSnapshot` 并通过 `InputController::update_config` 发送。
///
/// 启动时及 `hotkey`/`tap_threshold`/`chord_toggles`/`chord_bindings`/
/// `disabled_chord_actions` 任一更新成功后必须调用此函数；
/// 禁止各 command 局部 patch Hook 状态。
pub async fn refresh_input_config(app: &tauri::AppHandle) {
    refresh_input_config_with_registry(app, None).await;
}

/// 刷新输入配置快照（可显式传入 ChordRegistry，绕过 app.state 时序问题）。
///
/// 启动时 ChordRegistry 尚未 `app.manage`，`try_state` 返回 None。
/// HotkeyService::start 通过 `ctx.chord_registry` 显式传入，避免空集。
pub async fn refresh_input_config_with_registry(
    app: &tauri::AppHandle,
    registry: Option<&std::sync::Arc<crate::domain::chord::ChordRegistry>>,
) {
    let pool = &app.state::<crate::infra::data::DbPools>().config;
    let config = get_config(pool).await;
    let chord_cfg = get_chord_config(pool).await;
    let disabled = get_disabled_chord_actions(pool).await;

    let exclusive_tap_keys = if let Some(reg) = registry {
        reg.exclusive_tap_keys(&chord_cfg.bindings, &disabled)
    } else {
        app.try_state::<std::sync::Arc<crate::domain::chord::ChordRegistry>>()
            .map(|reg| reg.exclusive_tap_keys(&chord_cfg.bindings, &disabled))
            .unwrap_or_else(|| {
                tracing::warn!(
                    "refresh_input_config: ChordRegistry 未就绪，exclusive_tap_keys 为空"
                );
                Default::default()
            })
    };

    // 0.22.12：chord 全局快捷键（disabled / voice_input 已在 registry 侧过滤）
    let global_hotkeys = if let Some(reg) = registry {
        reg.global_hotkey_bindings(&chord_cfg.bindings, &disabled)
    } else {
        app.try_state::<std::sync::Arc<crate::domain::chord::ChordRegistry>>()
            .map(|reg| reg.global_hotkey_bindings(&chord_cfg.bindings, &disabled))
            .unwrap_or_else(|| {
                tracing::warn!("refresh_input_config: ChordRegistry 未就绪，global_hotkeys 为空");
                Default::default()
            })
    };

    let snapshot = crate::infra::platform::hotkey::InputConfigSnapshot {
        revision: INPUT_CONFIG_REVISION.fetch_add(1, Ordering::Relaxed),
        hotkey: crate::infra::platform::hotkey::NormalizedHotkey {
            modifiers: config.hotkey.modifiers.clone(),
            key: normalize_legacy_hotkey_key(&config.hotkey.key),
        },
        tap_threshold: Duration::from_millis(config.tap_threshold),
        pause_in_fullscreen: config.hotkey.pause_in_fullscreen,
        chord_enabled: chord_cfg.chord_enabled,
        exclusive_tap_keys,
        voice_hold_enabled: true,
        global_hotkeys: global_hotkeys
            .into_iter()
            .map(|g| crate::infra::platform::hotkey::ResolvedGlobalHotkey {
                action_id: g.action_id,
                follow_chord: g.follow_chord,
                modifiers: g.modifiers,
                key: g.key,
            })
            .collect(),
    };

    crate::infra::platform::hotkey::InputController::update_config(snapshot);
}

/// 主热键旧键名归一（0.26.18）：方向键键名在 `vk_to_key` 中从 "ArrowUp" 等改为
/// "up" 等，旧配置已保存的长名在此映射到新名，避免 hook 匹配与冲突检查失效。
/// 全局快捷键白名单此前不接受方向键，无旧值需要处理。
pub fn normalize_legacy_hotkey_key(key: &str) -> String {
    match key {
        "ArrowUp" => "up".to_string(),
        "ArrowDown" => "down".to_string(),
        "ArrowLeft" => "left".to_string(),
        "ArrowRight" => "right".to_string(),
        other => other.to_string(),
    }
}

// ── 0.21.14：从 infra/data/config.rs 上移的迁移函数 ─────────────────────────
//
// infra 层不反向依赖 domain::plugin::PluginHandle / domain::config::PluginConfig。
// 迁移逻辑只使用 infra::data::config 的 get/set_config primitive + domain 类型构造。

/// 0.4→0.5 自动迁移：为每个插件初始化默认配置（`plugin:<id>` 不存在则写入默认）。
/// 迁移完成后写 marker，下次不再执行。
pub async fn migrate_0_4_to_0_5(
    pool: &sqlx::SqlitePool,
    plugins: &[std::sync::Arc<crate::domain::plugin::PluginHandle>],
) {
    const MARKER_KEY: &str = "migration_0_5_done";

    if crate::infra::data::config::get_config(pool, MARKER_KEY)
        .await
        .is_some()
    {
        return;
    }
    tracing::info!("开始执行 0.4→0.5 配置迁移");

    for plugin in plugins {
        let plugin_id = plugin.id();
        let key = format!("plugin:{plugin_id}");
        if crate::infra::data::config::get_config(pool, &key)
            .await
            .is_none()
        {
            let default_config = crate::domain::config::PluginConfig {
                settings: plugin.manifest().default_settings(),
                ..Default::default()
            };
            match serde_json::to_string(&default_config) {
                Ok(json) => {
                    if let Err(e) = crate::infra::data::config::set_config(pool, &key, &json).await
                    {
                        tracing::warn!(plugin = %plugin_id, error = %e, "插件配置写入失败");
                    } else {
                        tracing::info!(plugin = %plugin_id, "初始化插件默认配置");
                    }
                }
                Err(e) => tracing::warn!(plugin = %plugin_id, error = %e, "插件配置初始化失败"),
            }
        }
    }

    if let Err(e) = crate::infra::data::config::set_config(pool, MARKER_KEY, "1").await {
        tracing::warn!(error = %e, "迁移标记写入失败");
    }
    tracing::info!("0.4→0.5 配置迁移完成");
}

// ── 0.27.4：网络策略启动初始化 ──────────────────────────────────────────────

/// 网络配置启动初始化：legacy `engine:_global_proxy` 一次性迁移 + 返回当前快照。
///
/// 迁移条件（同时满足，保证幂等且不覆盖用户显式保存的空配置）：
/// - `network` 分片 KV 不存在（首次进入 0.27.4）；
/// - legacy 值含非空代理地址且能通过校验。
///
/// legacy 值本身不删除（不再读取，避免误清用户数据）。
pub async fn init_network_config(pool: &sqlx::SqlitePool) -> NetworkConfig {
    match ConfigStore::get_checked::<NetworkConfig>(pool).await {
        Ok(cfg) => cfg,
        Err(reason) => {
            tracing::debug!(%reason, "network 分片缺失，尝试 legacy 迁移");
            let legacy = get_engine_config(pool, "_global_proxy").await;
            let Some(legacy) = legacy else {
                return NetworkConfig::default();
            };
            let http = legacy
                .get("http")
                .and_then(|s| s.as_str())
                .unwrap_or_default();
            let https = legacy
                .get("https")
                .and_then(|s| s.as_str())
                .unwrap_or_default();
            if http.trim().is_empty() && https.trim().is_empty() {
                return NetworkConfig::default();
            }
            match NetworkConfig::from_raw(http, https) {
                Ok(migrated) => {
                    if let Err(e) = ConfigStore::set(pool, &migrated).await {
                        tracing::warn!(%e, "网络配置迁移写入失败，本次按空配置直连");
                        return NetworkConfig::default();
                    }
                    tracing::info!("网络配置：已从 legacy engine:_global_proxy 迁移到 network 分片");
                    migrated
                }
                Err(e) => {
                    tracing::warn!(%e, "legacy 代理配置无效，按空配置直连（请在网络设置重新填写）");
                    NetworkConfig::default()
                }
            }
        }
    }
}
