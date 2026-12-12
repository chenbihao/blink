//! 本地 STT 引擎的就绪保障（0.23 §8.2 决策 11；0.31.5 冷启动 single-flight）。
//!
//! `transcribe_audio` 服务侧维持「不启动、不安装、不切换」，启动由发起转写的
//! 可信入口负责：设置页选文件与对话窗音频附件走 [`spawn_stt_engine_prewarm`]
//! （后台、不等待），内容动作集的“转写”经 [`ensure_stt_engine`] 等到就绪。
//!
//! 设置页启动、附件预热与右键转写可能同时到达。启动不是瞬时的：
//! `EngineManager::start` 在 ready 握手之前就发布了
//! launch snapshot，此刻“有没有连接快照”与“能否处理请求”是两回事；而再来一次
//! `start` 会撞上“启动操作被占用”。所以：
//!
//! - 就绪按「能否处理请求」判定（`EngineStatus::is_available_for_requests`），
//!   不按「有没有连接」；
//! - 同一引擎同一时刻只跑一轮启动，后到的入口等这一轮的 Ready 或失败结果
//!   （[`EngineManager::join_start`]）。

use std::sync::Arc;

use crate::app::local_engine::EngineManager;
use crate::app::stt_config::{LocalSttSelection, SttConfig, SttMode};
use crate::domain::local_engine::{LocalEngineError, ModelInstallState};
use crate::infra::local_engine::runtime::EngineId;

/// 本地 STT 引擎的就绪目标（纯判定）：STT 已启用、本地模式且已选择模型时给出
/// 所选模型；其余情况文件转写无从执行（云端文件转写尚未实现），不启动。
fn stt_ensure_target(config: &SttConfig) -> Option<&LocalSttSelection> {
    if !config.enabled || config.mode != SttMode::Local {
        return None;
    }
    config.local_stt_selection.as_ref()
}

/// 引擎就绪失败的原因（结构化；日志与 IPC 投影都按它分类）。
#[derive(Debug, Clone)]
pub(crate) enum SttEnsureError {
    /// STT 未启用、非本地模式或未选择模型。
    NotConfigured,
    /// 所选模型的 `engine_id` 不是合法引擎 id。
    InvalidEngine(String),
    /// 引擎管理服务未注册。
    ManagerUnavailable,
    /// 所选模型未安装（不自动下载）。
    ModelNotInstalled(String),
    /// 查询引擎运行状态失败。
    Status(LocalEngineError),
    /// 启动失败（环境未就绪、健康检查超时等，`action_hint` 带可行动说明）。
    Start(LocalEngineError),
}

/// 确保本地 STT 引擎已运行——可信入口的 ensure 责任（0.23 §8.2 决策 11）。
///
/// 已在运行返回 `Ok(false)`；否则在所选模型已安装的前提下启动，
/// `EngineManager::start` 通过 ready 握手才返回 `Ok(true)`。未启用 / 非本地
/// 模式 / 未选模型 / 未安装一律不启动，也不自动下载。
///
/// 预热与转写同时到达时共用同一轮启动（见模块文档）：后到的入口拿到的是这一轮
/// 的 Ready 或失败结果，不会把「正在启动」当成「已就绪」。
pub(crate) async fn ensure_stt_engine(app: &tauri::AppHandle) -> Result<bool, SttEnsureError> {
    use tauri::Manager;

    let config = crate::app::stt_config::get_stt_config();
    let selection = stt_ensure_target(&config).ok_or(SttEnsureError::NotConfigured)?;
    let engine_id = EngineId::new(&selection.engine_id)
        .map_err(|_| SttEnsureError::InvalidEngine(selection.engine_id.clone()))?;
    let manager = app
        .try_state::<Arc<EngineManager>>()
        .map(|manager| manager.inner().clone())
        .ok_or(SttEnsureError::ManagerUnavailable)?;

    if let Some(result) = manager.join_start(&engine_id).await {
        return result.map(|()| true).map_err(SttEnsureError::Start);
    }
    let status = manager.get_status(&engine_id).await.map_err(SttEnsureError::Status)?;
    if status.status.is_available_for_requests() {
        return Ok(false);
    }
    let model_id = &selection.model_id;
    let installed = manager.list_models(&engine_id).await.iter().any(|model| {
        model.model_id == *model_id && model.install_state == ModelInstallState::Installed
    });
    if !installed {
        return Err(SttEnsureError::ModelNotInstalled(model_id.clone()));
    }

    let mut adapter_config = crate::app::local_engine::config_source::funasr_adapter_config();
    adapter_config.engine_config["funasr_model"] = serde_json::Value::String(model_id.clone());
    manager.start(&engine_id, adapter_config).await.map_err(SttEnsureError::Start)?;
    Ok(true)
}

/// 后台预热本地 STT 引擎（best-effort，0.23 §8.2 决策 11）。
///
/// 附件签发、选文件这类“转写稍后才发生”的入口用它：不阻塞当前操作，启动失败
/// 只记 warn，转写时返回结构化错误。
pub(crate) fn spawn_stt_engine_prewarm(app: &tauri::AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        match ensure_stt_engine(&app).await {
            Ok(true) => tracing::info!("stt prewarm: 引擎已预热"),
            Ok(false) => tracing::debug!("stt prewarm: 引擎已运行，跳过"),
            Err(SttEnsureError::NotConfigured) => {
                tracing::debug!("stt prewarm: STT 未启用、非本地模式或未选择模型，跳过")
            }
            Err(SttEnsureError::ModelNotInstalled(_)) => {
                tracing::debug!("stt prewarm: 所选模型未安装，跳过（不自动下载）")
            }
            Err(error) => {
                tracing::warn!(?error, "stt prewarm: 引擎预热失败（转写时将返回结构化错误）")
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 文件转写只走本地引擎：未启用、云端模式或未选模型时没有就绪目标，
    /// 预热与“转写”前的引擎就绪都据此直接跳过。
    #[test]
    fn ensure_target_requires_enabled_local_selection() {
        let mut config = SttConfig::default();
        assert!(
            stt_ensure_target(&config).is_none(),
            "默认未启用，且云端模式没有文件转写"
        );
        config.enabled = true;
        assert!(stt_ensure_target(&config).is_none(), "云端模式没有文件转写");
        config.mode = SttMode::Local;
        assert!(stt_ensure_target(&config).is_none(), "未选择本地模型");
        config.local_stt_selection = Some(LocalSttSelection::new("funasr", "sensevoice-small"));
        assert_eq!(
            stt_ensure_target(&config).map(|selection| selection.model_id.as_str()),
            Some("sensevoice-small")
        );
    }
}
