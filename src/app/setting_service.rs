//! 受控设置的 canonical 应用层更新服务（0.19.8）。
//!
//! 设置页 command 与 AI Capability 都通过这里完成持久化、运行时热更新和通知。

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};
use tauri::{Emitter, Manager};

use crate::domain::config::{
    AppearanceConfig, ConfigStore, ManagedSetting, ManagedSettingId, ManagedSettingUpdate,
    SearchConfig, SuggestionConfig,
};
use crate::domain::event_names::EventNames;
use crate::infra::data::clipboard::{self, ClipboardConfig};

static SETTING_UPDATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static MAIN_GLASS_READY: AtomicBool = AtomicBool::new(false);

pub async fn list_managed_settings(app: &tauri::AppHandle) -> Vec<ManagedSetting> {
    let pool = &app.state::<crate::infra::data::DbPools>().config;
    let appearance = ConfigStore::get::<AppearanceConfig>(pool).await;
    let search = ConfigStore::get::<SearchConfig>(pool).await;
    let suggestion = ConfigStore::get::<SuggestionConfig>(pool).await;
    let clipboard = ConfigStore::get::<ClipboardConfig>(pool).await;

    ManagedSettingId::ALL
        .into_iter()
        // 0.20.1: list 不返回旧 clipboard.display_count（已废弃 alias）
        .filter(|id| !matches!(id, ManagedSettingId::ClipboardDisplayCount))
        .map(|id| {
            let current = current_value(id, &appearance, &search, &suggestion, &clipboard);
            id.descriptor(current)
        })
        .collect()
}

pub async fn get_managed_setting(
    app: &tauri::AppHandle,
    id: &str,
) -> Result<ManagedSetting, String> {
    list_managed_settings(app)
        .await
        .into_iter()
        .find(|item| item.id == id)
        .ok_or_else(|| format!("未知或不允许管理的 setting id: {id}"))
}

pub async fn update_managed_setting(
    app: &tauri::AppHandle,
    id: &str,
    expected_old_value: Value,
    value: Value,
) -> Result<ManagedSettingUpdate, String> {
    let _guard = SETTING_UPDATE_LOCK.lock().await;
    let setting_id = ManagedSettingId::parse(id)
        .ok_or_else(|| format!("未知或不允许管理的 setting id: {id}"))?;
    setting_id.validate(&value)?;
    let old_value = get_managed_setting(app, id).await?.current_value;
    if old_value != expected_old_value {
        return Err(format!(
            "设置 {id} 已变化；期望旧值 {expected_old_value}，当前值 {old_value}，请重新查询后再修改"
        ));
    }

    let pool = &app.state::<crate::infra::data::DbPools>().config;
    match setting_id {
        ManagedSettingId::Theme => {
            update_appearance(app, |cfg| {
                if json!(cfg.theme) != expected_old_value {
                    return Err("config_conflict: 主题已变化，请重新读取".into());
                }
                cfg.theme = value.as_str().unwrap().to_string();
                Ok(())
            })
            .await?;
        }
        ManagedSettingId::WindowOpacity => {
            update_appearance(app, |cfg| {
                if json!(cfg.window_opacity) != expected_old_value {
                    return Err("config_conflict: 透明度已变化，请重新读取".into());
                }
                cfg.window_opacity = value.as_f64().unwrap();
                Ok(())
            })
            .await?;
        }
        ManagedSettingId::SearchHistoryEnabled
        | ManagedSettingId::SearchHistoryDays
        | ManagedSettingId::SearchMaxResults
        | ManagedSettingId::SearchPageSize => {
            let mut cfg = ConfigStore::get::<SearchConfig>(pool).await;
            match setting_id {
                ManagedSettingId::SearchHistoryEnabled => {
                    cfg.search_history_enabled = value.as_bool().unwrap()
                }
                ManagedSettingId::SearchHistoryDays => {
                    cfg.search_history_days = value.as_u64().unwrap() as u32
                }
                ManagedSettingId::SearchMaxResults => {
                    cfg.max_results = value.as_u64().unwrap() as u32
                }
                ManagedSettingId::SearchPageSize => cfg.page_size = value.as_u64().unwrap() as u32,
                _ => unreachable!(),
            }
            save_search(app, &cfg).await?;
        }
        ManagedSettingId::AutosuggestEnabled => {
            let mut cfg = ConfigStore::get::<SuggestionConfig>(pool).await;
            cfg.autosuggest_enabled = value.as_bool().unwrap();
            save_suggestion(app, &cfg).await?;
        }
        ManagedSettingId::ClipboardEnabled
        | ManagedSettingId::ClipboardRetentionDays
        | ManagedSettingId::ClipboardMaxItems
        | ManagedSettingId::ClipboardDisplayCount
        | ManagedSettingId::ClipboardDisplayPages
        | ManagedSettingId::ClipboardCandidateLimit => {
            let mut cfg = ConfigStore::get_checked::<ClipboardConfig>(pool).await?;
            match setting_id {
                ManagedSettingId::ClipboardEnabled => cfg.enabled = value.as_bool().unwrap(),
                ManagedSettingId::ClipboardRetentionDays => {
                    cfg.retention_days = value.as_u64().unwrap() as u32
                }
                ManagedSettingId::ClipboardMaxItems => {
                    cfg.max_items = value.as_u64().unwrap() as u32
                }
                ManagedSettingId::ClipboardDisplayCount => {
                    // 0.20.1: 旧 alias 接受写入，换算为 display_pages 存储。
                    // 需要当前 page_size 做换算。
                    let search = ConfigStore::get::<SearchConfig>(pool).await;
                    let page_size = search.page_size.max(1);
                    let raw_count = value.as_u64().unwrap() as u32;
                    cfg.display_pages =
                        clipboard::migrate_display_count_to_pages(raw_count, page_size);
                    tracing::info!(
                        raw_count,
                        page_size,
                        migrated_pages = cfg.display_pages,
                        "clipboard.display_count alias → display_pages 迁移换算"
                    );
                }
                ManagedSettingId::ClipboardDisplayPages => {
                    cfg.display_pages =
                        clipboard::clamp_display_pages(value.as_u64().unwrap() as u32);
                }
                ManagedSettingId::ClipboardCandidateLimit => {
                    cfg.candidate_limit = value.as_u64().unwrap() as u32
                }
                _ => unreachable!(),
            }
            save_clipboard(app, &cfg).await?;
        }
    }

    tracing::info!(setting_id = id, old_value = %old_value, new_value = %value, "受控设置已更新");
    Ok(ManagedSettingUpdate {
        setting_id: id.into(),
        old_value,
        new_value: value,
        immediately_effective: true,
        requires_restart: false,
    })
}

pub async fn apply_general_config(
    app: &tauri::AppHandle,
    general: &crate::domain::config::GeneralConfig,
) -> Result<(), String> {
    let _guard = SETTING_UPDATE_LOCK.lock().await;
    let pool = &app.state::<crate::infra::data::DbPools>().config;
    update_appearance(app, |cfg| {
        cfg.theme = general.theme.clone();
        Ok(())
    })
    .await?;

    let search = SearchConfig {
        search_history_enabled: general.search_history_enabled,
        search_history_days: general.search_history_days,
        max_results: general.max_results,
        page_size: general.page_size,
        ..ConfigStore::get::<SearchConfig>(pool).await
    };
    save_search(app, &search).await
}

pub async fn apply_wheel_mode(
    app: &tauri::AppHandle,
    mode: crate::domain::config::WheelMode,
    expected: Option<crate::domain::config::WheelMode>,
) -> Result<(), String> {
    let _guard = SETTING_UPDATE_LOCK.lock().await;
    let pool = &app.state::<crate::infra::data::DbPools>().config;
    crate::domain::config::list_navigation::update_wheel_mode(pool, mode, expected).await?;
    emit_changed(app, "app.search");
    Ok(())
}

pub async fn apply_window_opacity(app: &tauri::AppHandle, opacity: f64) -> Result<(), String> {
    let _guard = SETTING_UPDATE_LOCK.lock().await;
    update_appearance(app, |cfg| {
        cfg.window_opacity = opacity.clamp(0.2, 1.0);
        Ok(())
    })
    .await
}

pub async fn apply_window_acrylic(
    app: &tauri::AppHandle,
    enabled: bool,
    expected: Option<bool>,
) -> Result<(), String> {
    let _guard = SETTING_UPDATE_LOCK.lock().await;
    update_appearance(app, |cfg| {
        if expected.is_some_and(|previous| previous != cfg.window_acrylic) {
            return Err("config_conflict: 磨砂玻璃设置已变化，请重新读取".into());
        }
        cfg.window_acrylic = enabled;
        Ok(())
    })
    .await
}

pub async fn reset_app_config(app: &tauri::AppHandle) -> Result<(), String> {
    let _guard = SETTING_UPDATE_LOCK.lock().await;
    let defaults = crate::app::config::AppConfig::default();
    crate::app::autostart::reset(app, &defaults).await?;
    sync_app_glass(
        app,
        window_glass_opacity(defaults.window_acrylic, defaults.window_opacity),
    )
    .await;
    Ok(())
}

pub async fn apply_autosuggest(
    app: &tauri::AppHandle,
    update: &crate::domain::config::AutosuggestUpdate,
) -> Result<(), String> {
    let _guard = SETTING_UPDATE_LOCK.lock().await;
    let pool = &app.state::<crate::infra::data::DbPools>().config;
    let current = ConfigStore::get::<SuggestionConfig>(pool).await;
    let cfg = SuggestionConfig {
        autosuggest_enabled: update.enabled,
        autosuggest_min_score: update.min_score.clamp(0.0, 1.0),
        autosuggest_tab_key: update.tab_key.clone(),
        completion_enabled: update.completion_enabled,
        context_suggestion_enabled: update.context_suggestion_enabled,
        ai_suggestion_enabled: update.ai_suggestion_enabled,
        secondary_enabled: update.secondary_enabled,
        suppress_repeated: update.suppress_repeated,
        // 0.28.6：同步通路显式携带才覆盖；设置页旧 payload（None）保持现值。
        proactive_enabled: update.proactive_enabled.unwrap_or(current.proactive_enabled),
        empty_query_topn: update.empty_query_topn.unwrap_or(current.empty_query_topn),
        secondary_min_rank: update.secondary_min_rank.unwrap_or(current.secondary_min_rank),
    };
    save_suggestion(app, &cfg).await
}

pub async fn apply_clipboard(
    app: &tauri::AppHandle,
    patch: Value,
    expected: Option<Value>,
) -> Result<ClipboardConfig, String> {
    let _guard = SETTING_UPDATE_LOCK.lock().await;
    let pool = &app.state::<crate::infra::data::DbPools>().config;
    let previous = ConfigStore::get_checked::<ClipboardConfig>(pool).await?;
    let cfg =
        crate::domain::config::clipboard_config::update_clipboard_config(pool, patch, expected)
            .await?;
    publish_clipboard(app, &cfg, &previous).await;
    Ok(cfg)
}

async fn update_appearance(
    app: &tauri::AppHandle,
    edit: impl Fn(&mut AppearanceConfig) -> Result<(), String>,
) -> Result<(), String> {
    let pool = &app.state::<crate::infra::data::DbPools>().config;
    let appearance = ConfigStore::update(pool, edit).await?;
    sync_app_glass(
        app,
        window_glass_opacity(appearance.window_acrylic, appearance.window_opacity),
    )
    .await;
    emit_changed(app, "app.appearance");
    Ok(())
}

/// 「磨砂质感」只在窗口透明度低于 100% 时生效。
pub fn window_glass_enabled(window_acrylic: bool, window_opacity: f64) -> bool {
    window_acrylic && window_opacity < 1.0
}

pub fn main_window_opacity(window_acrylic: bool, window_opacity: f64) -> f64 {
    if window_acrylic && !MAIN_GLASS_READY.load(Ordering::Acquire) {
        1.0
    } else {
        window_opacity
    }
}

pub(crate) async fn initialize_main_glass(window: tauri::WebviewWindow) {
    let _guard = SETTING_UPDATE_LOCK.lock().await;
    let app = window.app_handle();
    let pool = &app.state::<crate::infra::data::DbPools>().config;
    let appearance = ConfigStore::get::<AppearanceConfig>(pool).await;
    let enabled = window_glass_enabled(appearance.window_acrylic, appearance.window_opacity);
    if sync_main_glass(&window, enabled).await
        && let Err(error) = app.emit_to(
            window.label(),
            EventNames::MAIN_WINDOW_GLASS_READY,
            appearance.window_opacity,
        )
    {
        tracing::warn!(%error, "发送主窗口磨砂就绪通知失败");
    }
}

/// 交给前端绘制的底色不透明度：磨砂生效时沿用窗口透明度，否则保持不透明。
pub fn window_glass_opacity(window_acrylic: bool, window_opacity: f64) -> f64 {
    if window_glass_enabled(window_acrylic, window_opacity) {
        window_opacity
    } else {
        1.0
    }
}

/// 隐藏预热或首次唤起时，先提交原生合成，再把可用的透明度交给页面。
pub(crate) async fn initialize_quick_panel_glass(window: &tauri::WebviewWindow) {
    let _guard = SETTING_UPDATE_LOCK.lock().await;
    let pool = &window.app_handle().state::<crate::infra::data::DbPools>().config;
    let appearance = ConfigStore::get::<AppearanceConfig>(pool).await;
    crate::app::quick_panel::apply_glass(
        window,
        window_glass_opacity(appearance.window_acrylic, appearance.window_opacity),
    )
    .await;
}

async fn sync_app_glass(app: &tauri::AppHandle, opacity: f64) {
    let enabled = opacity < 1.0;
    crate::infra::platform::window::queue_window_glass(app, "context-menu", enabled);
    if let Some(window) = app.get_webview_window("main") {
        sync_main_glass(&window, enabled).await;
    }
    if let Some(window) = app.get_webview_window(crate::app::quick_panel::LABEL) {
        crate::app::quick_panel::apply_glass(&window, opacity).await;
    }
}

async fn sync_main_glass(window: &tauri::WebviewWindow, enabled: bool) -> bool {
    let ready = MAIN_GLASS_READY.load(Ordering::Acquire);
    if ready && enabled {
        return true;
    }
    if !enabled {
        MAIN_GLASS_READY.store(false, Ordering::Release);
    }
    let ready = crate::infra::platform::window::prepare_window_glass(window, enabled)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "主窗口磨砂合成未就绪");
            false
        });
    MAIN_GLASS_READY.store(ready, Ordering::Release);
    ready
}

async fn save_search(app: &tauri::AppHandle, cfg: &SearchConfig) -> Result<(), String> {
    let pool = &app.state::<crate::infra::data::DbPools>().config;
    ConfigStore::update::<SearchConfig>(pool, |current| {
        *current = cfg.clone();
        Ok(())
    })
    .await?;
    if let Some(service) = app.try_state::<std::sync::Arc<crate::domain::search::SearchService>>() {
        service.update_max_results(cfg.max_results as usize);
        // 0.20.1: page_size 变化时同步到 ClipboardEngine
        service.update_clipboard_page_size(cfg.page_size);
    }
    emit_changed(app, "app.search");
    Ok(())
}

async fn save_suggestion(app: &tauri::AppHandle, cfg: &SuggestionConfig) -> Result<(), String> {
    let pool = &app.state::<crate::infra::data::DbPools>().config;
    ConfigStore::set(pool, cfg).await?;
    if let Some(service) = app.try_state::<std::sync::Arc<crate::domain::search::SearchService>>() {
        // 0.24.2：投影完整 runtime 配置（autosuggest 开关/阈值 + secondary 门槛），
        // 与 KeywordProducer 共享的 cell 一并热更新。
        // 0.24.5：加展示策略开关组 + 降频（§5.6 设置投影）。
        service.update_suggestion_config(
            crate::domain::intent::suggestion::coordinator::SuggestionRuntimeConfig {
                autosuggest_enabled: cfg.autosuggest_enabled,
                min_score: cfg.autosuggest_min_score,
                secondary_min_rank: cfg.secondary_min_rank,
                suppress_repeated: cfg.suppress_repeated,
                completion_enabled: cfg.completion_enabled,
                context_suggestion_enabled: cfg.context_suggestion_enabled,
                ai_suggestion_enabled: cfg.ai_suggestion_enabled,
                secondary_enabled: cfg.secondary_enabled,
            },
        );
    }
    emit_changed(app, "app.suggestion");
    Ok(())
}

async fn save_clipboard(app: &tauri::AppHandle, cfg: &ClipboardConfig) -> Result<(), String> {
    let pool = &app.state::<crate::infra::data::DbPools>().config;
    let previous = ConfigStore::get_checked::<ClipboardConfig>(pool).await?;
    ConfigStore::update::<ClipboardConfig>(pool, |current| {
        *current = cfg.clone();
        Ok(())
    })
    .await?;
    publish_clipboard(app, cfg, &previous).await;
    Ok(())
}

async fn publish_clipboard(
    app: &tauri::AppHandle,
    cfg: &ClipboardConfig,
    previous: &ClipboardConfig,
) {
    crate::infra::platform::clipboard::update_runtime_config(cfg);
    if let Some(service) = app.try_state::<std::sync::Arc<crate::domain::search::SearchService>>() {
        // 0.25.29：display_pages 已退役（流式加载），不再转发
        service.update_clipboard_candidate_limit(cfg.candidate_limit);
        service.update_clipboard_search_enabled(cfg.search_enabled);
        service.update_clipboard_retention_days(cfg.retention_days);
    }
    // 保存和运行时更新完成即广播；滚轮等展示项不必等待或触发历史清理。
    emit_changed(app, "clipboard:config");
    let pools = app.state::<crate::infra::data::DbPools>();
    if cfg.retention_days != previous.retention_days {
        crate::infra::data::clipboard::cleanup_old(&pools.history, cfg.retention_days).await;
        // 0.26.9：文件路径历史复用同一保留期
        crate::infra::data::clipboard_files::cleanup_old_files(
            &pools.history,
            cfg.retention_days,
        )
        .await;
    }
    if cfg.max_items != previous.max_items {
        crate::infra::data::clipboard::cleanup_excess(&pools.history, cfg.max_items).await;
    }
    if cfg.max_image_items != previous.max_image_items {
        crate::infra::data::clipboard_images::cleanup_excess_images(
            &pools.cache,
            cfg.max_image_items,
        )
        .await;
    }
    if cfg.max_file_items != previous.max_file_items {
        crate::infra::data::clipboard_files::cleanup_excess_files(
            &pools.history,
            cfg.max_file_items,
        )
        .await;
    }
}

pub(crate) fn emit_changed(app: &tauri::AppHandle, key: &str) {
    if let Err(error) = app.emit(EventNames::CONFIG_CHANGED, json!({ "key": key })) {
        tracing::warn!(%key, %error, "配置已持久化，但变更事件发送失败");
    }
}

fn current_value(
    id: ManagedSettingId,
    appearance: &AppearanceConfig,
    search: &SearchConfig,
    suggestion: &SuggestionConfig,
    clipboard: &ClipboardConfig,
) -> Value {
    match id {
        ManagedSettingId::Theme => json!(appearance.theme),
        ManagedSettingId::WindowOpacity => json!(appearance.window_opacity),
        ManagedSettingId::SearchHistoryEnabled => json!(search.search_history_enabled),
        ManagedSettingId::SearchHistoryDays => json!(search.search_history_days),
        ManagedSettingId::SearchMaxResults => json!(search.max_results),
        ManagedSettingId::SearchPageSize => json!(search.page_size),
        ManagedSettingId::AutosuggestEnabled => json!(suggestion.autosuggest_enabled),
        ManagedSettingId::ClipboardEnabled => json!(clipboard.enabled),
        ManagedSettingId::ClipboardRetentionDays => json!(clipboard.retention_days),
        ManagedSettingId::ClipboardMaxItems => json!(clipboard.max_items),
        // 0.20.1: list 中只返回 display_pages（旧 display_count 不在 list 暴露）
        ManagedSettingId::ClipboardDisplayPages => json!(clipboard.display_pages),
        ManagedSettingId::ClipboardCandidateLimit => json!(clipboard.candidate_limit),
        // 旧 alias 的 current_value 不在 list 中出现（filter 掉了）；
        // 但 get_managed_setting 可能单独查询——返回 display_pages 值以避免暴露旧字段。
        ManagedSettingId::ClipboardDisplayCount => json!(clipboard.display_pages),
    }
}

#[cfg(test)]
mod tests {
    use super::{window_glass_enabled, window_glass_opacity};

    #[test]
    fn glass_needs_acrylic_and_translucent_window() {
        assert!(window_glass_enabled(true, 0.6));
        for (acrylic, opacity) in [(false, 0.6), (true, 1.0), (false, 1.0)] {
            assert!(!window_glass_enabled(acrylic, opacity));
        }
    }

    #[test]
    fn frontend_opacity_follows_window_only_while_glass_is_on() {
        assert_eq!(window_glass_opacity(true, 0.6), 0.6);
        // 磨砂关闭或窗口实色时，右键菜单不能跟着变透明。
        assert_eq!(window_glass_opacity(false, 0.6), 1.0);
        assert_eq!(window_glass_opacity(true, 1.0), 1.0);
    }
}
