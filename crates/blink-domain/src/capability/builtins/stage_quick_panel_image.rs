//! `stage_quick_panel_image` Capability（0.31.0）——把已存储的图片按内容暂存到
//! 快捷面板右栏。
//!
//! 内容动作集“暂存到快捷面板”的动词：只认 `image_ref`，不依赖贴图窗口
//! （贴图窗口发起的暂存命令 `quick_panel_stage_image` 保留，它还负责关闭原
//! 贴图与暂存回执）。需要 GUI_SURFACE 运行时；仅本地出口，AI、MCP 不开放。

use std::sync::Arc;

use serde_json::{Value, json};

use super::image_input::resolve_image_ref;
use crate::capability::{
    AiDefault, Capability, CapabilityError, CapabilityPolicy, CapabilityResult, CapabilitySchema,
    ConfirmationPolicy, DangerClass, InvokeContext, McpDefault, OriginSet, RuntimeRequirement,
};
use crate::resource::ResourceUse;

pub struct StageQuickPanelImage;

#[async_trait::async_trait]
impl Capability for StageQuickPanelImage {
    fn id(&self) -> &str {
        "stage_quick_panel_image"
    }

    fn schema(&self) -> CapabilitySchema {
        CapabilitySchema {
            name: "stage_quick_panel_image".into(),
            description: "Stash a stored image (image_ref) into the Quick Panel image shelf by content, without a pin window".into(),
            parameters: json!({
                "type": "object",
                "required": ["image_ref"],
                "properties": {
                    "image_ref": { "type": "string", "description": "已存储图片的引用" }
                },
                "additionalProperties": false
            }),
            ..Default::default()
        }
    }

    fn policy(&self) -> CapabilityPolicy {
        CapabilityPolicy {
            allowed_origins: OriginSet::LOCAL_SURFACE | OriginSet::LOCAL_COMMAND,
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
        args: Value,
        ctx: &InvokeContext<'_>,
    ) -> Result<CapabilityResult, CapabilityError> {
        let surface = ctx
            .runtime
            .surface
            .ok_or_else(|| CapabilityError::Unsupported {
                required: RuntimeRequirement::GUI_SURFACE.to_string(),
                actual: ctx.runtime.as_requirement().to_string(),
            })?;
        let png = resolve_image_ref(
            &args,
            ctx.env.resource_store().map(|store| store.as_ref()),
            ResourceUse::DecodeImage,
        )?;

        let bytes = png.len();
        let id = surface
            .stage_panel_image(png.to_vec())
            .await
            .map_err(|e| CapabilityError::Internal {
                detail: format!("暂存到快捷面板失败: {e}"),
            })?;

        tracing::info!(id, bytes, "图片已暂存到快捷面板");
        Ok(CapabilityResult::Done {
            summary: format!("图片已暂存到快捷面板（id={id}）"),
        })
    }
}

inventory::submit!(crate::capability::CapabilityEntry {
    factory: || Arc::new(StageQuickPanelImage) as Arc<dyn Capability>,
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::{DefaultResourceStore, ResourceGrantSpec, ReusePolicy};
    use bytes::Bytes;

    #[test]
    fn registered_with_local_safe_policy() {
        let registry = crate::capability::CapabilityRegistry::new();
        assert!(registry.get("stage_quick_panel_image").is_some());
        let policy = StageQuickPanelImage.policy();
        assert_eq!(policy.danger, DangerClass::Safe);
        assert_eq!(policy.runtime_requirement, RuntimeRequirement::GUI_SURFACE);
        assert_eq!(policy.ai_default, AiDefault::Off);
        assert_eq!(policy.mcp_default, McpDefault::Forbidden);
        assert!(!policy.confirmation.required);
        for origin in [
            crate::capability::InvocationOrigin::LocalAi,
            crate::capability::InvocationOrigin::Cli,
            crate::capability::InvocationOrigin::Mcp,
        ] {
            assert!(!policy.allowed_origins.contains(origin));
        }
    }

    /// 暂存只需 DecodeImage 授权：解析器不必为它签发 PinImage / VisionImage 等用途。
    #[test]
    fn staging_resolves_with_a_decode_only_grant() {
        let store = DefaultResourceStore::default();
        let token = store
            .issue_memory(
                Bytes::from(vec![0x89, 0x50, 0x4E, 0x47]),
                "image/png",
                ResourceGrantSpec::new(ResourceUse::DecodeImage, ReusePolicy::Reusable, "test"),
            )
            .unwrap();
        let png = resolve_image_ref(
            &json!({ "image_ref": token.as_str() }),
            Some(&store),
            ResourceUse::DecodeImage,
        )
        .unwrap();
        assert_eq!(png.as_ref(), &[0x89, 0x50, 0x4E, 0x47]);
    }
}
