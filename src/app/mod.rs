//! 应用层：命令编排、配置管理、服务生命周期

pub mod ai_config;
pub mod autostart;
pub mod audio_transcription_service; // 0.22.16 Handoff 04：一次性 STT 编排
pub mod capture_orchestrator; // 0.22.14：AI 净化截图原子事务 guard
pub mod command_error; // 0.14.7 W3：IPC 边界的结构化错误协议
pub mod commands;
pub mod config;
pub mod config_sync_service; // 0.28.6：WebDAV 配置同步应用服务（SyncLocalEnv 实现）
pub mod content_action; // 0.31.0：内容动作集（句柄→能力输入的解析器 + content_actions / run_content_action）
pub(crate) mod dialogs; // 0.31.5：系统文件对话框的本地化（界面语言 / 中英择一 / 另存为 PNG）
pub(crate) mod quick_panel;
pub mod gif_service; // 0.28.7：GIF 录制编排（会话/控制条/编辑时间轴/导出分派）
pub mod gif_draft; // 0.28.23：录制编辑进度草稿（防抖保存/身份校验恢复）
pub mod media_service; // 0.28.18：单活跃媒体任务、身份/取消与可查询终态
pub mod domain_env; // 0.14.6 §2.2：TauriDomainEnv——DomainEnv trait 的 Tauri 实现
pub mod editor; // 0.23.1：单 EditorSession 服务（会话身份/窗口绑定/保存分派）
pub mod image_editor; // 0.31.8：图片编辑会话服务（会话身份/类型化提交目标/提交分派）
pub mod data_maintenance; // 0.28.21：启动/定期回收草稿残留、过期素材和日志
pub mod editor_draft; // 修复：编辑器恢复草稿存储（原子持久化 + 单调 revision 水位）
pub mod editor_transform; // 0.23.4：编辑器 AI 整理编排（全局单活跃/只产候选）
pub mod local_engine; // 0.22.3：本地引擎生命周期编排服务（EngineManager + EngineRegistry）
pub mod mcp_server_runtime; // 0.19.13：主进程 Streamable HTTP MCP Server 生命周期管理
#[cfg(test)]
mod skill_help_e2e; // 0.25.4：CLI help → skill e2e（测试对象是 bin 的 clap Cli）
pub mod plugin_surface; // 0.28.2：插件独立窗口面（会话表/复用/预算/生命周期关闭）
pub mod service;
pub mod setting_service;
pub(crate) mod sticky_host; // 0.31.9：便签宿主（桌面便签、面板便签栏与便签能力共用的显隐编排）
pub mod stt_config;
pub mod tray; // 系统托盘菜单构建 + 文案 i18n（运行时热切换）
pub mod update_reminder; // 0.26.20 更新提醒：后台静默检查 + 建议槽/托盘提示状态
pub mod voice; // 0.10：语音管线编排(hold→录音→STT→注入)
pub mod window_orchestrator; // 0.21.14：窗口业务编排（从 infra 上移）

// 0.21.14：窗口事件回调类型——infra 层通过 Tauri state 消费，不反向依赖 domain。
pub use window_orchestrator::{ChatCloseCallback, WelcomeCloseCallback};
