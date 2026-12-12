//! 插件 tool 的 Capability 适配器（0.13.7）——让插件能力注册进 CapabilityRegistry。
//!
//! **演进背景**：0.9.3 起，插件 tool 通过 `PluginActionAdapter`（impl 旧 `Action`）注册进
//! 旧 `ActionRegistry`，靠 `ActionOutcome::Items` 借用 Capability 的 Items 模型。0.13.7
//! 收敛双体系——插件 tool 的语义本就是「纯计算→返回结果」（入参→出参，不碰 UI），
//! 天然属于 Capability 范畴。迁移后：
//! - 插件进 `CapabilityRegistry`，与 `search_files` / `read_clipboard` 等并列
//! - 0.21.7 删除 execution 模块后，旧 `ActionOutcome` 已不存在
//! - 插件 `ToolDef.sensitive` 字段有处安放（`CapabilitySchema.sensitive`）
//!
//! AI 路由层通过 `CapabilityRegistry::get(id)` 拿到本 adapter，调 `invoke()` 时走
//! JSONL ToolCall IPC 到插件子进程，返回 `CapabilityResult::Items`。
//!
//! **危险操作**：`danger_class == Dangerous` 的插件 tool 仍可被 AI 调用，但
//! `CapabilityTool::call`（tool_adapter.rs）的 `check_dangerous_confirm` 会挂起等用户
//! 确认——弹窗在 DynamicTool 适配层，不进 `cap.invoke()`，不破坏 Capability「不碰 UI」铁则。

use std::sync::Arc;

use serde_json::Value;

use crate::capability::{
    Capability, CapabilityError, CapabilityPolicy, CapabilityResult, CapabilitySchema,
    ConfirmationPolicy, DangerClass, InvokeContext, ProjectionRule,
};
use crate::plugin::manifest::{DangerClassDef, ToolDef};

use super::process::{PluginError, PluginHandle};

/// 构造插件 tool 的全局唯一 id。
///
/// 格式：`{plugin_id}_{tool_name}`，其中 plugin_id 中的 `.` 也替换为 `_`。
///
/// **为什么不用 `:` 分隔**：Anthropic / OpenAI 协议要求 tool name 匹配
/// `^[a-zA-Z0-9_-]+$`，`:` 和 `.` 均不合法，会导致 400 Bad Request。
/// 旧格式 `builtin.translate:translate` → 新格式 `builtin_translate_translate`。
///
/// 此函数是构造插件 tool id 的**唯一入口**——service.rs / commands.rs 等消费方
/// 必须调此函数而非自行拼接，保证 id 格式一致。
pub fn plugin_tool_id(plugin_id: &str, tool_name: &str) -> String {
    let sanitized = plugin_id.replace('.', "_");
    format!("{sanitized}_{tool_name}")
}

/// 插件 tool 的 Capability 适配器——桥接 `Capability` trait 与插件 JSONL IPC。
///
/// 启动时由 `main.rs` 遍历插件 manifest 的 `tools` 字段创建，
/// 注册进 `CapabilityRegistry` 与 builtin 能力（search_files 等）并列。
pub struct PluginCapabilityAdapter {
    plugin: Arc<PluginHandle>,
    /// manifest 中的原始 tool name（如 "translate"）——传给插件子进程用。
    tool_name: String,
    /// 全局唯一 id = `plugin_tool_id(plugin_id, tool_name)`——注册进 CapabilityRegistry 的 key。
    /// 仅含 `[a-zA-Z0-9_]`，满足 Anthropic / OpenAI tool name 正则 `^[a-zA-Z0-9_-]+$`。
    id: String,
    schema: CapabilitySchema,
    danger: DangerClass,
    /// manifest 投影规则（0.14.3）。Some → 轨道 A（插件返回纯 data，core 投影）。
    /// 当前所有插件 tool 均配 projection，走轨道 A。
    projection: Option<ProjectionRule>,
}

impl PluginCapabilityAdapter {
    /// 从 manifest `ToolDef` + 插件句柄构造。
    pub fn new(plugin: Arc<PluginHandle>, tool_def: &ToolDef) -> Self {
        let plugin_id = plugin.id().to_string();
        let id = plugin_tool_id(&plugin_id, &tool_def.name);
        let schema = CapabilitySchema {
            name: id.clone(),
            description: tool_def.description.clone(),
            parameters: tool_def.parameters.clone(),
            sensitive: tool_def.sensitive,
        };
        let danger = match tool_def.danger_class {
            DangerClassDef::Safe => DangerClass::Safe,
            DangerClassDef::Dangerous => DangerClass::Dangerous,
        };

        Self {
            plugin,
            tool_name: tool_def.name.clone(),
            id,
            schema,
            danger,
            projection: tool_def.projection.clone(),
        }
    }
}

#[async_trait::async_trait]
impl Capability for PluginCapabilityAdapter {
    fn belongs_to_plugin(&self, plugin: &super::PluginHandle) -> bool {
        std::ptr::eq(self.plugin.as_ref(), plugin)
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn schema(&self) -> CapabilitySchema {
        self.schema.clone()
    }

    fn danger_class(&self) -> DangerClass {
        self.danger
    }

    // 0.21.0: policy 从 danger + schema.sensitive 投影，保持与旧 danger_class + sensitive 语义一致
    fn policy(&self) -> CapabilityPolicy {
        let danger = self.danger;
        let sensitive = self.schema.sensitive;
        CapabilityPolicy {
            danger,
            sensitive,
            confirmation: if danger == DangerClass::Dangerous {
                ConfirmationPolicy::dangerous(true)
            } else if sensitive {
                ConfirmationPolicy::sensitive()
            } else {
                ConfirmationPolicy::safe()
            },
            ..Default::default()
        }
    }

    fn projection(&self) -> Option<ProjectionRule> {
        self.projection.clone()
    }

    async fn invoke(
        &self,
        args: Value,
        ctx: &InvokeContext<'_>,
    ) -> Result<CapabilityResult, CapabilityError> {
        let plugin_id = self.plugin.id();
        let plugin_engine = ctx
            .env
            .plugin_engine()
            .ok_or_else(|| CapabilityError::Internal {
                detail: "当前运行模式未初始化插件引擎".into(),
            })?;
        // 0.25.16:喂插件进程用 resolved（CM 密钥已还原明文）——与 query_subset 同口径
        if !plugin_engine.is_enabled(plugin_id) {
            return Err(CapabilityError::InvalidState {
                detail: "插件已禁用，请先在设置中启用".into(),
            });
        }
        // 0.28.1 代次复核：本 adapter 绑定的 handle 必须仍是当前快照成员。
        // 插件更新/卸载发布新集合后，旧 adapter（持旧 Arc）在此拒绝——
        // 旧确认、旧 schema 不授权新实现，也不能借旧 Arc 复活旧实现。
        if !plugin_engine.is_active_handle(plugin_id, &self.plugin) {
            return Err(CapabilityError::InvalidState {
                detail: "插件已更新或卸载，此工具代次已失效".into(),
            });
        }
        let started = std::time::Instant::now();
        let deadline = ctx.deadline.map_or(
            started + std::time::Duration::from_millis(self.plugin.manifest().timeout_ms()),
            |d| {
                d.min(
                    started + std::time::Duration::from_millis(self.plugin.manifest().timeout_ms()),
                )
            },
        );
        let settings = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            plugin_engine.resolved_settings(plugin_id),
        )
        .await
        .map_err(|_| CapabilityError::Timeout {
            detail: "等待插件配置快照超时".into(),
        })?;

        if !plugin_engine.is_enabled(plugin_id) {
            return Err(CapabilityError::InvalidState {
                detail: "插件已禁用，请先在设置中启用".into(),
            });
        }
        tracing::debug!(
            plugin = %plugin_id,
            tool = %self.tool_name,
            "插件 tool-call 执行（Capability 路径）"
        );

        // 铁则 1 前置检查：deadline 已过则不启动插件进程
        if ctx.is_expired() {
            return Err(CapabilityError::Timeout {
                detail: format!("插件 tool {} 截止时刻已过，不启动", self.tool_name),
            });
        }

        // 0.17.10: projection 规则用于展示出口（to_display_text），invoke 只做规范化（normalize）。
        // normalize 不读 pointer / item_pointer / item_desc_pointer，data 保留完整原始值。
        let projection = self
            .projection
            .as_ref()
            .ok_or_else(|| CapabilityError::Internal {
                detail: format!("插件 tool {} 未配置 projection", self.tool_name),
            })?;

        let raw = self
            .plugin
            .execute_tool_raw(&self.tool_name, &args, settings.as_ref(), Some(deadline))
            .await
            .map_err(plugin_capability_error)?;

        tracing::info!(
            plugin = %plugin_id,
            tool = %self.tool_name,
            "插件 tool-call 完成（轨道 A 纯数据）"
        );

        let mut result = crate::capability::normalize(&raw.data, projection);
        // 插件带的 desc（如翻译引擎标注）注入结果——AI 出口不读 desc，命令/展示层可读
        if let Some(desc) = raw.desc.as_ref() {
            apply_result_desc(&mut result, desc);
        }
        Ok(result)
    }
}

/// 使用既有 Backend 分类通道，保留插件稳定 code，未知 code 同样可诊断。
fn plugin_capability_error(error: PluginError) -> CapabilityError {
    match error {
        PluginError::Timeout => CapabilityError::Timeout {
            detail: "插件查询超时".into(),
        },
        PluginError::PluginReturned(payload) => CapabilityError::Backend {
            retryable: matches!(
                payload.code.as_str(),
                "busy" | "rate_limited" | "network_failed" | "timeout"
            ),
            category: payload.code,
            message: payload.message,
            detail: None,
        },
        PluginError::Busy => CapabilityError::Backend {
            category: "busy".into(),
            message: "插件忙，请稍后重试".into(),
            detail: None,
            retryable: true,
        },
        other => CapabilityError::Internal {
            detail: other.to_string(),
        },
    }
}

/// 把插件侧 desc 注入规范化结果（Text 写 desc 字段；Items 写首项 desc）。
///
/// desc 是"给人看的元信息"通道：`to_rig_tool_result`（AI 出口）不读 desc，
/// 命令层（如 translate_text 读实际使用的引擎）与展示出口可以读。
fn apply_result_desc(result: &mut CapabilityResult, desc: &str) {
    match result {
        CapabilityResult::Text { desc: d, .. } => *d = Some(desc.to_string()),
        CapabilityResult::Items { items } => {
            if let Some(first) = items.first_mut() {
                first.desc = Some(desc.to_string());
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plugin_error_code_and_message_survive_capability_mapping() {
        for (code, retryable) in [
            ("authentication_failed", false),
            ("rate_limited", true),
            ("location_not_configured", false),
            ("network_failed", true),
            ("custom_provider_error", false),
        ] {
            let error = plugin_capability_error(PluginError::PluginReturned(
                super::super::protocol::PluginErrorPayload {
                    code: code.into(),
                    message: "服务失败".into(),
                },
            ));
            let value = serde_json::to_value(error).unwrap();
            assert_eq!(value["category"], code);
            assert_eq!(value["message"], "服务失败");
            assert_eq!(value["retryable"], retryable);
        }
        assert!(matches!(
            plugin_capability_error(PluginError::Timeout),
            CapabilityError::Timeout { .. }
        ));
    }
    use crate::plugin::manifest::ToolDef;

    #[test]
    fn adapter_id_matches_tool_name() {
        // 验证 schema 映射正确——id 带 plugin_id 前缀（下划线分隔）
        let tool_def = ToolDef {
            name: "translate".into(),
            description: "翻译文本".into(),
            parameters: serde_json::json!({ "type": "object", "properties": {} }),
            danger_class: DangerClassDef::Safe,
            ..Default::default()
        };
        let id = plugin_tool_id("myplugin", &tool_def.name);
        assert_eq!(id, "myplugin_translate");
        assert_eq!(tool_def.description, "翻译文本");
    }

    #[test]
    fn danger_class_maps_correctly() {
        assert_eq!(
            match DangerClassDef::Safe {
                DangerClassDef::Safe => DangerClass::Safe,
                DangerClassDef::Dangerous => DangerClass::Dangerous,
            },
            DangerClass::Safe
        );
        assert_eq!(
            match DangerClassDef::Dangerous {
                DangerClassDef::Safe => DangerClass::Safe,
                DangerClassDef::Dangerous => DangerClass::Dangerous,
            },
            DangerClass::Dangerous
        );
    }

    #[test]
    fn id_uses_plugin_prefix_format() {
        // 验证 id 格式 = plugin_tool_id(plugin_id, tool_name)——全局唯一
        // 且仅含 [a-zA-Z0-9_]，满足 Anthropic/OpenAI tool name 正则 ^[a-zA-Z0-9_-]+$
        let id = plugin_tool_id("my_translator", "translate");
        assert_eq!(id, "my_translator_translate");
    }

    #[test]
    fn plugin_tool_id_sanitizes_dots() {
        // builtin.translate:translate → builtin_translate_translate
        let id = plugin_tool_id("builtin.translate", "translate");
        assert_eq!(id, "builtin_translate_translate");
        assert!(
            id.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        );
    }

    #[test]
    fn apply_result_desc_injects_text_and_items() {
        use crate::capability::{ProjectionRule, ResultShape, normalize};

        // Text 形态：desc 写入 Text.desc
        let rule = ProjectionRule {
            result_shape: Some(ResultShape::Text),
            ..Default::default()
        };
        let mut text = normalize(&serde_json::json!("你好"), &rule);
        apply_result_desc(&mut text, "阿里翻译 (ali)");
        match &text {
            CapabilityResult::Text { desc, .. } => {
                assert_eq!(desc.as_deref(), Some("阿里翻译 (ali)"))
            }
            _ => panic!("应是 Text"),
        }

        // Items 形态：desc 写入首项
        let rule = ProjectionRule {
            result_shape: Some(ResultShape::Items),
            items_pointer: Some("$".into()),
            ..Default::default()
        };
        let mut items = normalize(&serde_json::json!(["a", "b"]), &rule);
        apply_result_desc(&mut items, "已降级: 百度翻译 (baidu)");
        match &items {
            CapabilityResult::Items { items } => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].desc.as_deref(), Some("已降级: 百度翻译 (baidu)"));
                assert!(items[1].desc.is_none());
            }
            _ => panic!("应是 Items"),
        }
    }
}
