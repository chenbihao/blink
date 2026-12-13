//! `sticky_manager` Capability（0.21.1）——从 Action 迁移为 Safe GUI Capability。
//!
//! 打开便签管理即完成，需要 GUI_SURFACE 运行时。0.31.9 起便签管理就是快捷面板的
//! 便签栏：列出全部便签，可收起、放出和编辑；独立的管理窗口已退役。能力 ID 与
//! 授权不变，带 `id` 时定位到那条便签。
//!
//! AI 推荐 allowlist 默认开启；MCP 代码级禁止（GUI 副作用）。

use std::sync::Arc;

use serde_json::{Value, json};

use crate::capability::{
    AiDefault, Capability, CapabilityError, CapabilityPolicy, CapabilityResult, CapabilitySchema,
    ConfirmationPolicy, DangerClass, InvokeContext, McpDefault, OriginSet, RuntimeRequirement,
};

pub struct StickyManager;

/// 可选的定位目标：空白或缺失表示只打开便签栏。
fn locate_target(args: &Value) -> Result<Option<&str>, CapabilityError> {
    match args.get("id") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id)) => Ok(Some(id.trim()).filter(|id| !id.is_empty())),
        Some(_) => Err(CapabilityError::InvalidArgs {
            detail: "sticky_manager: id 参数类型错误，应为便签 id 字符串".into(),
        }),
    }
}

#[async_trait::async_trait]
impl Capability for StickyManager {
    fn id(&self) -> &str {
        "sticky_manager"
    }

    fn schema(&self) -> CapabilitySchema {
        CapabilitySchema {
            name: self.id().into(),
            description: "打开快捷面板的便签栏，其中列出全部便签，可收起、放到桌面或在编辑器中打开。可选传入便签 id，定位到那条便签。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "要定位到的便签 id，可省略" }
                }
            }),
            ..Default::default()
        }
    }

    fn policy(&self) -> CapabilityPolicy {
        CapabilityPolicy {
            allowed_origins: OriginSet::ALL_LOCAL,
            runtime_requirement: RuntimeRequirement::GUI_SURFACE,
            danger: DangerClass::Safe,
            sensitive: false,
            ai_default: AiDefault::On,
            mcp_default: McpDefault::Forbidden,
            confirmation: ConfirmationPolicy::safe(),
        }
    }

    async fn invoke(
        &self,
        args: Value,
        ctx: &InvokeContext<'_>,
    ) -> Result<CapabilityResult, CapabilityError> {
        let sticky_id = locate_target(&args)?;
        let surface = ctx
            .runtime
            .surface
            .ok_or_else(|| CapabilityError::Unsupported {
                required: RuntimeRequirement::GUI_SURFACE.to_string(),
                actual: ctx.runtime.as_requirement().to_string(),
            })?;
        surface.hide_main_window("sticky_manager");
        surface
            .open_sticky_manager(sticky_id)
            .map_err(|e| CapabilityError::Internal {
                detail: e.to_string(),
            })?;
        Ok(CapabilityResult::Done {
            summary: "已打开便签管理".into(),
        })
    }
}

inventory::submit!(crate::capability::CapabilityEntry {
    factory: || Arc::new(StickyManager) as Arc<dyn Capability>,
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_is_sticky_manager() {
        assert_eq!(StickyManager.id(), "sticky_manager");
    }

    #[test]
    fn policy_is_safe_gui_ai_on_mcp_forbidden() {
        let p = StickyManager.policy();
        assert_eq!(p.danger, DangerClass::Safe);
        assert_eq!(p.runtime_requirement, RuntimeRequirement::GUI_SURFACE);
        assert_eq!(p.ai_default, AiDefault::On);
        assert_eq!(p.mcp_default, McpDefault::Forbidden);
    }

    #[test]
    fn the_note_to_locate_is_optional() {
        assert_eq!(locate_target(&json!({})).unwrap(), None);
        assert_eq!(locate_target(&json!({"id": null})).unwrap(), None);
        assert_eq!(
            locate_target(&json!({"id": "  "})).unwrap(),
            None,
            "空白等同于没给"
        );
        assert_eq!(
            locate_target(&json!({"id": " sticky_1 "})).unwrap(),
            Some("sticky_1")
        );
        assert!(matches!(
            locate_target(&json!({"id": 7})),
            Err(CapabilityError::InvalidArgs { .. })
        ));
    }
}
