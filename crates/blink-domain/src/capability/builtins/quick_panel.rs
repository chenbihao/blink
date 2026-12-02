use std::sync::Arc;

use serde_json::{Value, json};

use crate::capability::{
    AiDefault, Capability, CapabilityError, CapabilityPolicy, CapabilityResult, CapabilitySchema,
    ConfirmationPolicy, DangerClass, InvokeContext, McpDefault, OriginSet, RuntimeRequirement,
};

struct OpenQuickPanel;

#[async_trait::async_trait]
impl Capability for OpenQuickPanel {
    fn id(&self) -> &str {
        crate::quick_panel::OPEN_CAPABILITY
    }

    fn schema(&self) -> CapabilitySchema {
        CapabilitySchema {
            name: self.id().into(),
            description: "Open the Quick Panel window".into(),
            parameters: json!({ "type": "object", "properties": {} }),
            ..Default::default()
        }
    }

    fn policy(&self) -> CapabilityPolicy {
        CapabilityPolicy {
            allowed_origins: OriginSet::LOCAL_SURFACE,
            runtime_requirement: RuntimeRequirement::GUI_SURFACE,
            danger: DangerClass::Safe,
            sensitive: false,
            ai_default: AiDefault::Off,
            mcp_default: McpDefault::Forbidden,
            confirmation: ConfirmationPolicy::safe(),
        }
    }

    async fn invoke(
        &self,
        _: Value,
        ctx: &InvokeContext<'_>,
    ) -> Result<CapabilityResult, CapabilityError> {
        let surface = ctx
            .runtime
            .surface
            .ok_or_else(|| CapabilityError::Unsupported {
                required: RuntimeRequirement::GUI_SURFACE.to_string(),
                actual: ctx.runtime.as_requirement().to_string(),
            })?;
        surface
            .open_quick_panel()
            .map_err(|error| CapabilityError::Internal {
                detail: error.to_string(),
            })?;
        Ok(CapabilityResult::Done {
            summary: "已请求打开快捷面板".into(),
        })
    }
}

inventory::submit!(crate::capability::CapabilityEntry {
    factory: || Arc::new(OpenQuickPanel) as Arc<dyn Capability>,
});
