//! `write_clipboard` Capability（0.9.7 Step 2）。
//!
//! 写入剪贴板 → `Done`。图/文双模式。
//!
//! - `text` 模式：写 CF_UNICODETEXT（新写函数 `write_text_to_clipboard`）；来源标签
//!   按调用方定——本地界面发起 = 用户显式复制，AI / CLI / MCP = Capability 写入
//! - `image_ref` 模式：写 PNG（0.31.0 起走 `write_png_repost_or_new` 回贴分流，
//!   与本地菜单“保存到剪贴板”同一语义：在库顶置原条目、不在库才入库）
//! - `image_bytes` 模式：写 CF_DIB（复用 `write_bgra_to_clipboard`，需 width/height）
//!
//! 这是截图链路的编排终点（screenshot → write_clipboard），
//! 也是 AI "把结果写到剪贴板" 的通用出口。

use std::sync::Arc;

use serde_json::{Value, json};

use super::image_input::{parse_byte_array, resolve_image_ref};
use crate::capability::{
    AiDefault, Capability, CapabilityError, CapabilityPolicy, CapabilityResult, CapabilitySchema,
    ConfirmationPolicy, DangerClass, InvocationOrigin, InvokeContext, McpDefault, OriginSet,
    RuntimeRequirement,
};
use crate::clipboard::ClipboardWriteSource;

/// `write_clipboard` — 写入系统剪贴板（文本或图片）。
///
/// 入参：
/// - `{ "text": "..." }` — 写文本
/// - `{ "image_ref": "rref_..." }` — 写图片（来自截图/剪贴板等能力返回的图片引用，
///   PNG 格式，0.31.0 起走回贴分流）
/// - `{ "image_bytes": [...], "width": int, "height": int }` — 写图片（BGRA 格式）
///
/// 出参：`Done { summary }`。
pub struct WriteClipboard;

#[async_trait::async_trait]
impl Capability for WriteClipboard {
    fn id(&self) -> &str {
        "write_clipboard"
    }

    fn schema(&self) -> CapabilitySchema {
        CapabilitySchema {
            name: "write_clipboard".into(),
            description: "写入系统剪贴板。支持文本（text）、图片引用（image_ref，来自截图/剪贴板等能力返回）或 BGRA 图片（image_bytes + width + height）。三种模式互斥。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "text": {
                        "type": "string",
                        "description": "要写入的文本内容"
                    },
                    "image_ref": {
                        "type": "string",
                        "description": "图片引用（来自 read_clipboard/screenshot 等能力返回的 image_ref，写入为 PNG）"
                    },
                    "image_bytes": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "BGRA 像素字节数组（需同时给 width/height）"
                    },
                    "width": {
                        "type": "integer",
                        "description": "图片宽度（像素，image_bytes 模式必填）"
                    },
                    "height": {
                        "type": "integer",
                        "description": "图片高度（像素，image_bytes 模式必填）"
                    }
                }
            }),
            ..Default::default()
        }
    }

    fn policy(&self) -> CapabilityPolicy {
        CapabilityPolicy {
            allowed_origins: OriginSet::ALL,
            runtime_requirement: RuntimeRequirement::NONE,
            danger: DangerClass::Safe,
            sensitive: false,
            ai_default: AiDefault::On,
            mcp_default: McpDefault::DefaultOff,
            confirmation: ConfirmationPolicy::safe(),
        }
    }
    async fn invoke(
        &self,
        args: Value,
        ctx: &InvokeContext<'_>,
    ) -> Result<CapabilityResult, CapabilityError> {
        // 优先 text 模式（clone 成 String——spawn_blocking 要求 'static）
        if let Some(text) = args.get("text").and_then(Value::as_str).map(str::to_string) {
            // text 与 image_ref/image_bytes 互斥
            if args.get("image_ref").is_some() || args.get("image_bytes").is_some() {
                return Err(CapabilityError::InvalidArgs {
                    detail: "text 与 image_ref/image_bytes 不能同时提供".into(),
                });
            }
            let len = text.chars().count();
            // 写入来源按调用方定：本地界面发起的是用户在 Blink 里的显式复制（内容动作
            // “复制”、建议条“复制路径”），监听器记 `blink:app`（展示为 Blink）；
            // AI / CLI / MCP 写入才记 `blink:ai`。一律记 Capability 会把用户自己复制的
            // 历史条目在“删旧留新”后错标成 AI（0.31.1）。
            let source = ClipboardWriteSource::for_text_origin(ctx.origin);
            crate::clipboard::write_text(text, source)
                .await
                .map_err(|e| CapabilityError::Internal {
                    detail: e.to_string(),
                })?;

            return Ok(CapabilityResult::Done {
                summary: format!("已写入文本（{len} 字）"),
            });
        }

        // image_ref 模式（0.19.4；0.31.0 起走回贴分流）：从 ResourceStore 解析 PNG，
        // 按“保存到剪贴板”的统一语义写回——已在库则顶置原条目（保留真实来源），
        // 不在库才作为新内容入库。AI 经本能力写图与本地菜单同一套语义。
        if args.get("image_ref").is_some() {
            // image_ref 与 image_bytes 互斥
            if args.get("image_bytes").is_some() {
                return Err(CapabilityError::InvalidArgs {
                    detail: "image_ref 与 image_bytes 不能同时提供".into(),
                });
            }
            // resolve_image_ref 返回 Bytes（零拷贝），写回需要 Vec
            let png_bytes = resolve_image_ref(
                &args,
                ctx.env.resource_store().map(|store| store.as_ref()),
                crate::resource::ResourceUse::DecodeImage,
            )?;
            // 不在库时的新内容来源按调用方定：本地界面的「保存到剪贴板」沿用贴图保存的语义
            //（回贴），AI / CLI / MCP 写入仍记 Capability（`blink:ai`），与 0.31.0 之前一致。
            let new_source = if matches!(ctx.origin, InvocationOrigin::LocalSurface) {
                ClipboardWriteSource::PinSave
            } else {
                ClipboardWriteSource::Capability
            };
            crate::clipboard::write_png_repost_or_new(
                &ctx.env.db_pools().cache,
                png_bytes.to_vec(),
                new_source,
            )
            .await
            .map_err(|e| CapabilityError::Internal {
                detail: e.to_string(),
            })?;

            return Ok(CapabilityResult::Done {
                summary: "已写入图片".into(),
            });
        }

        // image_bytes 模式（BGRA）
        let width = parse_dimension(&args, "width")?;
        let height = parse_dimension(&args, "height")?;
        let pixels = parse_byte_array(&args, "image_bytes")?;

        crate::clipboard::write_bgra(
            pixels,
            width,
            height,
            ClipboardWriteSource::Capability,
        )
        .await
        .map_err(|e| match e {
            crate::clipboard::ClipboardError::PixelLengthMismatch { .. }
            | crate::clipboard::ClipboardError::PixelSizeOverflow { .. } => {
                CapabilityError::InvalidArgs {
                    detail: e.to_string(),
                }
            }
            _ => CapabilityError::Internal {
                detail: e.to_string(),
            },
        })?;

        Ok(CapabilityResult::Done {
            summary: format!("已写入图片（{width}x{height}）"),
        })
    }
}

fn parse_dimension(args: &Value, key: &str) -> Result<u32, CapabilityError> {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| CapabilityError::InvalidArgs {
            detail: format!("image 模式缺少或无效的 {key}"),
        })
}

inventory::submit!(crate::capability::CapabilityEntry {
    factory: || Arc::new(WriteClipboard) as Arc<dyn Capability>,
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_is_write_clipboard() {
        assert_eq!(WriteClipboard.id(), "write_clipboard");
    }

    #[test]
    fn schema_supports_text_and_image() {
        let s = WriteClipboard.schema();
        assert!(s.parameters["properties"]["text"]["type"] == "string");
        assert!(s.parameters["properties"]["image_bytes"]["type"] == "array");
        assert!(s.parameters["properties"]["width"]["type"] == "integer");
        assert!(s.parameters["properties"]["image_ref"]["type"] == "string");
    }

    #[test]
    fn schema_description_mentions_both_modes() {
        let s = WriteClipboard.schema();
        assert!(s.description.contains("文本"));
        assert!(s.description.contains("图片"));
    }
}
