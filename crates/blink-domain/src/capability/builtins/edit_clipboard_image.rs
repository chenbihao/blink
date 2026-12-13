//! `edit_clipboard_image` Capability（0.21.1）——从 Action 迁移为 Safe GUI Capability。
//!
//! 打开图片编辑器。无参读取当前剪贴板图片（行为自 0.21.1 不变）；0.31.0 起
//! 接受可选 `image_ref`，按句柄编辑已存储的图片，图片字节不经前端周转。
//! 返回“已启动、等待用户”；已有活跃会话时激活现有窗口。
//! 需要 GUI_SURFACE 运行时。AI 推荐 allowlist 默认开启；MCP 代码级禁止。
//!
//! 0.31.8：本能力的编辑会话固定以「复制到剪贴板」为提交目标——能力只拿得到
//! 图片字节、拿不到来源身份，绑不出原位写回的目标；带来源的编辑（应用到贴图、
//! 更新面板图片）由内容动作经应用层图片编辑服务启动，同一个服务、同一份约束。

use std::sync::Arc;

use serde_json::{Value, json};

use super::image_input::resolve_image_ref;
use crate::capability::{
    AiDefault, Capability, CapabilityError, CapabilityPolicy, CapabilityResult, CapabilitySchema,
    ConfirmationPolicy, DangerClass, EditorSourceRef, InvokeContext, McpDefault, OriginSet,
    RuntimeRequirement,
};

pub struct EditClipboardImage;

#[async_trait::async_trait]
impl Capability for EditClipboardImage {
    fn id(&self) -> &str {
        "edit_clipboard_image"
    }

    fn schema(&self) -> CapabilitySchema {
        CapabilitySchema {
            name: "edit_clipboard_image".into(),
            description: "Open an image in the local annotation editor. Without arguments it opens the current clipboard image; with image_ref it opens that stored image. The edited result is copied to the clipboard".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "image_ref": {
                        "type": "string",
                        "description": "已存储图片的引用（image_ref）；省略时读取当前剪贴板图片"
                    }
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
        let surface = ctx
            .runtime
            .surface
            .ok_or_else(|| CapabilityError::Unsupported {
                required: RuntimeRequirement::GUI_SURFACE.to_string(),
                actual: ctx.runtime.as_requirement().to_string(),
            })?;

        // 按句柄取已存储的图片；无 image_ref 时保持原行为：读取当前剪贴板。
        let source = if args.get("image_ref").is_some() {
            let png = resolve_image_ref(
                &args,
                ctx.env.resource_store().map(|store| store.as_ref()),
                crate::resource::ResourceUse::DecodeImage,
            )?;
            EditorSourceRef::StoredImage(png.to_vec())
        } else {
            let content = crate::clipboard::read_current()
                .await
                .map_err(|e| CapabilityError::Internal {
                    detail: format!("读取剪贴板失败: {e}"),
                })?;

            let crate::clipboard::ClipboardContent::ImagePng(png_data) = content else {
                return Err(CapabilityError::InvalidState {
                    detail: "当前剪贴板中没有图片".into(),
                });
            };
            EditorSourceRef::ClipboardImage(png_data)
        };

        surface.hide_main_window("edit_clipboard_image");
        let started_new = surface
            .start_image_editor(source)
            .await
            .map_err(|e| CapabilityError::Internal {
                detail: e.to_string(),
            })?;

        Ok(CapabilityResult::Done {
            summary: if started_new {
                "已启动图片编辑器，等待用户编辑"
            } else {
                "编辑会话已活跃，已激活现有窗口"
            }
            .into(),
        })
    }
}

inventory::submit!(crate::capability::CapabilityEntry {
    factory: || Arc::new(EditClipboardImage) as Arc<dyn Capability>,
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::{DefaultResourceStore, ResourceGrantSpec, ResourceUse, ReusePolicy};
    use bytes::Bytes;

    #[test]
    fn id_is_edit_clipboard_image() {
        assert_eq!(EditClipboardImage.id(), "edit_clipboard_image");
    }

    #[test]
    fn policy_is_safe_gui_ai_on_mcp_forbidden() {
        let p = EditClipboardImage.policy();
        assert_eq!(p.danger, DangerClass::Safe);
        assert_eq!(p.runtime_requirement, RuntimeRequirement::GUI_SURFACE);
        assert_eq!(p.ai_default, AiDefault::On);
        assert_eq!(p.mcp_default, McpDefault::Forbidden);
    }

    #[test]
    fn schema_keeps_image_ref_optional() {
        let schema = EditClipboardImage.schema();
        assert_eq!(schema.parameters["properties"]["image_ref"]["type"], "string");
        assert!(
            schema.parameters.get("required").is_none(),
            "无参调用（读取当前剪贴板）必须保持可用"
        );
    }

    /// 0.31.0：image_ref 只需 DecodeImage 授权——编辑器入口不抬高签发方的授权面。
    #[test]
    fn stored_image_opens_with_a_decode_only_grant() {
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
