//! Capability 能力协议层（0.9.7）。
//!
//! 一切"做一件事拿一个结果"的统一抽象——供 Action 编排 / AI tool_call /
//! （0.11）CLI 暴露 / MCP server 共享。
//!
//! **与 Action 的根本区别**（文档 §3.4）：
//! - Action 是「交互动作」——含 UI 副作用（弹窗/emit/copy），面向用户
//! - Capability 是「纯能力」——入参→出参，无 UI 假设，面向所有调用方
//!
//! **协议两层投影**（文档 §3.1）：
//! - 协议层（对外）：`invoke(Value) → Result<Value, Error>`，纯 JSON 进出。0.11 CLI/MCP 派生的输入。
//! - 进程内层（对内）：`invoke(args, ctx) → Result<CapabilityResult, CapabilityError>`。0.9.7 落地的形态。
//!
//! 两层是一个东西的两个投影：0.9.7 只实现进程内层，但签名设计保证协议层可零摩擦派生
//! （`args: Value` 已经是纯 JSON，`CapabilityResult` 已经 `Serialize`）。
//!
//! **超时/取消/SLO 三铁则**（文档 §3.5）：
//! - 硬超时：`InvokeContext.deadline`，对齐 `AIProvider::complete` 硬超时铁则
//! - 取消：drop future + seq 校验，复用 AI stream cancel 模式
//! - SLO：`MetricCategory::Capability`，`CapabilityRegistry::invoke` 包装层自动埋点

pub mod builtins; // 0.25.4 crate 化：pub(crate) → pub（bin 侧经 shim 访问） // Step 2 填真实能力（screenshot 等）
// 0.25.1：error.rs 拆至 blink-domain-capability crate（51+ 文件共享错误词汇），此处 re-export 保持旧路径
pub use blink_domain_capability::error;
pub mod policy; // 0.25.4 crate 化：pub(crate) → pub（bin 侧经 shim 访问）
mod projection;
mod registry;
mod result;
mod schema;
pub mod tool_projection; // 0.21.7：从 execution::group 迁入

pub use error::CapabilityError;
#[allow(unused_imports)]
pub use policy::{
    AiDefault, CapabilityPolicy, CaptureCleansePlan, CaptureFn, CaptureResult, CapturedImage,
    ConfirmationPolicy, DangerClass, EditorSourceRef, InvocationOrigin, McpDefault, OriginSet,
    RuntimeCapabilities, RuntimeRequirement, SurfaceError, SurfacePort, WindowActionResult,
};
#[allow(unused_imports)]
pub use projection::{ActionDef, ActionKindDef, ProjectionRule, ResultShape, normalize};
#[allow(unused_imports)]
pub use registry::{CapabilityRegistry, RegistryError};
pub use result::{CapabilityResult, ItemAction, ItemResult, rig_tool_result_to_text};
pub use schema::CapabilitySchema;
pub use tool_projection::{build_capability_tools, inject_plugin_settings};

use serde_json::Value;

// ── inventory 收集（链接期自动注册）──────────────────────────────────────────

/// inventory 收集项——每个 Capability 文件 submit 一行，Registry 启动时自动收集。
///
/// `factory` 是零参函数指针（满足 inventory 的 `'static` 约束）。
/// 有状态能力的运行时依赖通过 `ctx.env` 获取——不在构造时注入。
pub struct CapabilityEntry {
    pub factory: fn() -> std::sync::Arc<dyn Capability>,
}

inventory::collect!(CapabilityEntry);

// ── Capability trait ─────────────────────────────────────────────────────────

/// 原子能力——一切"做一件事拿一个结果"的统一抽象（文档 §3.2）。
///
/// 四种调用方共享同一份 Capability：
/// - Action.execute() 编排它（如 ScreenshotAction 编排 screenshot）
/// - AI tool 直接 tool_call 它（0.10 语音找文件 / Agent 窗口）
/// - （0.11）CLI 派生 `blink screenshot --display 1`
/// - （0.11）MCP server 暴露给外部 Agent
#[async_trait::async_trait]
pub trait Capability: Send + Sync {
    /// 唯一标识（如 `"screenshot"`）。
    fn id(&self) -> &str;

    /// Whether this tool was built from the exact loaded plugin supplying its declaration.
    fn belongs_to_plugin(&self, _plugin: &crate::plugin::PluginHandle) -> bool {
        false
    }

    /// 能力自述——送 LLM 的 tool schema（纯 JSON Schema）。
    /// 被 `CapabilityRegistry::list()` → `build_capability_tools()` 消费。
    fn schema(&self) -> CapabilitySchema;

    /// 出口策略——风险、运行时要求和出口授权的**唯一真源**（0.21.0）。
    ///
    /// Registry 在 invoke 前检查 origin、runtime 和用户授权；
    /// UI 隐藏 / tool list 过滤只是第一层。
    ///
    /// default 返回 `CapabilityPolicy::default()`（全部来源、无运行时要求、Safe）。
    /// 各 Capability 在 0.21.1 逐项覆盖为真实 policy。
    fn policy(&self) -> CapabilityPolicy {
        CapabilityPolicy::default()
    }

    /// 危险等级——从 `policy()` 投影，不再独立维护第二份值。
    ///
    /// **0.21.0**：改为从 `policy().danger` 读取。兼容期保留此方法供
    /// `requires_ai_confirmation()` 和旧调用方使用。
    #[allow(dead_code)] // 0.21 兼容期方法：仅测试调用
    fn danger_class(&self) -> DangerClass {
        self.policy().danger
    }

    /// AI 调用前是否必须经过用户确认。
    ///
    /// 危险副作用与敏感数据读取共用同一条硬边界。所有 AI 入口必须调用本方法，
    /// 避免主窗口与对话窗口分别实现后产生策略漂移。
    ///
    /// **0.21.0**：改为从 `policy()` 投影（`danger == Dangerous || sensitive`）。
    fn requires_ai_confirmation(&self) -> bool {
        self.policy().requires_confirmation()
    }

    /// 确认结果是否允许按工具名记忆。
    ///
    /// 默认从 `policy().confirmation.rememberable` 读取；
    /// 涉及字段级配置写入等每次参数都不同的操作必须返回 false。
    fn ai_confirmation_rememberable(&self) -> bool {
        self.policy().confirmation.rememberable
    }

    /// 纯能力执行：入参 → 出参。不直接操作前端 DOM/事件流，不 emit 前端事件，不弹模态框。
    /// 可产生 OS 级窗口副作用（如 open_url 开浏览器、create_sticky 显示便签窗口）——
    /// 见 `spec-architecture.md §A4`「Capability「不碰 UI」边界定义」。
    ///
    /// 运行时依赖通过 `ctx.env` 获取（满足 inventory 零参构造）。
    /// **硬超时铁则**（§3.5）：长耗时实现方必须在关键 await 点检查 `ctx.is_expired()`
    /// 或用 `tokio::time::timeout_at(ctx.deadline_or_far_future(), ...)` 包裹。
    async fn invoke(
        &self,
        args: Value,
        ctx: &InvokeContext<'_>,
    ) -> Result<CapabilityResult, CapabilityError>;

    /// 展示投影规则（manifest projection）。展示出口（`to_display_text`）用此规则
    /// 从完整 data 挑选展示字段（主标题/副标题）。AI 出口不读此规则。
    ///
    /// default `None`——builtin capability（轨道 B）直接构造 ItemResult，
    /// 不需要 manifest 投影。`PluginCapabilityAdapter` override 返回 manifest 的
    /// `projection` 字段。
    fn projection(&self) -> Option<ProjectionRule> {
        None
    }
}

// ── InvokeContext ────────────────────────────────────────────────────────────

/// invoke 时的运行时上下文——运行时依赖通过 `env` 获取（满足 inventory 零参构造）。
///
/// **0.21.0 扩展**：新增 `origin`（调用来源）和 `runtime`（可用运行时能力），
/// Registry 在 invoke 前据此执行代码级 origin/runtime 门禁。
///
/// 协议层（0.11 CLI/MCP）投影时，ctx 从环境变量/连接读取，不影响实现方。
///
/// **超时铁则**（§3.5 铁则 1，对齐 [0.9 AIProvider §3.3](../../ai/provider.rs)）：
/// `deadline` 为绝对截止时刻。Capability `invoke` 实现方**必须**在长耗时操作前
/// 检查 `is_expired()`，或用 `timeout_at(deadline_or_far_future())` 包裹。
/// 调用方负责传入合理 deadline（AI lane 从 `slo_hard_timeout_ms` 派生）。
///
/// **0.14.6 §2.2**：`app_handle: &tauri::AppHandle` 替换为最小化的
/// `env: &dyn CapabilityEnv`，domain 层不再直接依赖 tauri，且 Capability
/// 在类型层面拿不到事件、窗口或进程控制权限。
pub struct InvokeContext<'a> {
    /// 领域环境——能力通过它访问 managed state（如 `DbPools`、`SearchService`）。
    /// 满足 inventory 零参构造：config 不在构造时注入，在调用时通过 env 自取。
    pub env: &'a dyn crate::event::CapabilityEnv,
    /// 调用来源（0.21.0）——标识谁触发了这次 invoke。
    /// Registry 据此检查 `CapabilityPolicy.allowed_origins`。
    pub origin: InvocationOrigin,
    /// 可用运行时能力（0.21.0）——`surface` 为 None 表示无 GUI 运行时。
    /// Registry 据此检查 `CapabilityPolicy.runtime_requirement`。
    pub runtime: RuntimeCapabilities<'a>,
    /// 绝对截止时刻。`None` = 无超时（仅本地同步编排，如 Alt+A 截图）。
    /// AI lane / 异步编排路径**必须**传 `Some`。
    pub deadline: Option<std::time::Instant>,
}

impl<'a> InvokeContext<'a> {
    /// 是否已超时。Capability 实现方在长耗时循环/网络调用前 poll 此方法。
    pub fn is_expired(&self) -> bool {
        self.deadline
            .map(|d| std::time::Instant::now() >= d)
            .unwrap_or(false)
    }

    /// 转 `tokio::time::Instant` 供 `timeout_at` 用。
    /// `None` 时返回远期 future（不超时）——让实现方无需分支处理。
    pub fn deadline_or_far_future(&self) -> tokio::time::Instant {
        self.deadline
            .map(tokio::time::Instant::from_std)
            .unwrap_or_else(|| tokio::time::Instant::now() + tokio::time::Duration::from_secs(3600))
    }

    /// 当前运行时是否满足指定要求（0.21.0）。
    /// 供 Capability 实现方在 invoke 内做运行时自检（如果需要）。
    #[allow(dead_code)] // 前瞻性 API：0.21.0 铺垫，待 Capability 实现方消费
    pub fn runtime_satisfies(&self, req: RuntimeRequirement) -> bool {
        req.is_satisfied_by(self.runtime.as_requirement())
    }
}

#[cfg(test)]
mod tests {
    // 直接测 is_expired / deadline_or_far_future 的纯逻辑——
    // 这两个方法只读 self.deadline，不碰 app_handle/config，故用镜像函数覆盖
    // （与 execution/mod.rs:216 同模式：避开造 AppHandle 的 UB）。

    fn is_expired(deadline: Option<std::time::Instant>) -> bool {
        deadline
            .map(|d| std::time::Instant::now() >= d)
            .unwrap_or(false)
    }

    fn resolve_to_tokio(deadline: Option<std::time::Instant>) -> tokio::time::Instant {
        deadline
            .map(tokio::time::Instant::from_std)
            .unwrap_or_else(|| tokio::time::Instant::now() + tokio::time::Duration::from_secs(3600))
    }

    #[test]
    fn deadline_none_is_never_expired() {
        assert!(!is_expired(None));
    }

    #[test]
    fn deadline_past_is_expired() {
        let past = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        assert!(is_expired(past));
    }

    #[test]
    fn deadline_future_not_expired() {
        let future = Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
        assert!(!is_expired(future));
    }

    #[test]
    fn none_deadline_resolves_to_far_future() {
        let resolved = resolve_to_tokio(None);
        assert!(resolved > tokio::time::Instant::now());
    }

    #[test]
    fn some_deadline_preserves_value() {
        let d = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let resolved = resolve_to_tokio(Some(d));
        // 转 tokio::Instant 后应代表同一时刻（容许微秒级偏差）
        let diff = resolved.saturating_duration_since(tokio::time::Instant::now());
        assert!(diff.as_secs() >= 29 && diff.as_secs() <= 31);
    }
}
