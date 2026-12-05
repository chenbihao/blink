//! `save_image_as` Capability（0.31.0）——把已存储的图片另存为 PNG 文件。
//!
//! 内容动作集“另存为…”的动词：`image_ref` 指向图片；`path` 省略时弹出保存
//! 对话框（端口只选路径，写盘仍在本能力内），用户取消返回 `Cancelled`。
//! 写盘属危险副作用：仅本地 Surface / Command 出口，AI、MCP 不开放。

use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};

use super::image_input::resolve_image_ref;
use crate::capability::{
    AiDefault, Capability, CapabilityError, CapabilityPolicy, CapabilityResult, CapabilitySchema,
    ConfirmationPolicy, DangerClass, InvokeContext, McpDefault, OriginSet, RuntimeRequirement,
};
use crate::resource::ResourceUse;

/// `save_image_as` — 另存已存储的图片为 PNG 文件。
pub struct SaveImageAs;

/// 默认文件名 `图片_<本地时间>.png`（与图片编辑器“另存为”同一命名风格）。
fn default_file_name() -> String {
    format!("图片_{}.png", chrono::Local::now().format("%Y%m%d_%H%M%S"))
}

/// 校验目标路径：非空且必须是绝对路径（挡脏参数，不解析符号链接）。
fn validate_path(path: &str) -> Result<String, CapabilityError> {
    if path.trim().is_empty() {
        return Err(CapabilityError::InvalidArgs {
            detail: "path 不能为空".into(),
        });
    }
    if !Path::new(path).is_absolute() {
        return Err(CapabilityError::InvalidArgs {
            detail: format!("path 必须是绝对路径: {path}"),
        });
    }
    Ok(path.to_string())
}

/// 写盘核心（同步；调用方负责 `spawn_blocking` 隔离）：同目录临时文件 + 原子替换。
/// 目标已存在时直接替换——是否覆盖由保存对话框（系统级确认）或显式给 `path`
/// 的调用方决定，这里不再二次确认。
pub fn write_image_sync(path: &str, png: &[u8]) -> Result<(), CapabilityError> {
    validate_path(path)?;
    blink_infra::utils::fs::atomic_write_bytes(Path::new(path), png)
        .map(|_| ())
        .map_err(|e| CapabilityError::Internal {
            detail: format!("写入图片失败: {e}"),
        })
}

#[async_trait::async_trait]
impl Capability for SaveImageAs {
    fn id(&self) -> &str {
        "save_image_as"
    }

    fn schema(&self) -> CapabilitySchema {
        CapabilitySchema {
            name: "save_image_as".into(),
            description: "Save a stored image (image_ref) as a PNG file. With path: write there (absolute path required). Without path: show a save dialog first; cancelling returns Cancelled.".into(),
            parameters: json!({
                "type": "object",
                "required": ["image_ref"],
                "properties": {
                    "image_ref": {
                        "type": "string",
                        "description": "已存储图片的引用"
                    },
                    "path": {
                        "type": "string",
                        "description": "目标文件的绝对路径；省略时弹出保存对话框"
                    }
                },
                "additionalProperties": false
            }),
            ..Default::default()
        }
    }

    fn policy(&self) -> CapabilityPolicy {
        CapabilityPolicy {
            // 写盘属危险副作用：仅本地 Surface / Command 入口，AI / MCP / CLI 不开放。
            allowed_origins: OriginSet::LOCAL_SURFACE | OriginSet::LOCAL_COMMAND,
            runtime_requirement: RuntimeRequirement::GUI_SURFACE,
            danger: DangerClass::Dangerous,
            sensitive: false,
            ai_default: AiDefault::Off,
            mcp_default: McpDefault::Forbidden,
            // 用户在对话框里显式选定位置（或调用方显式给 path），不叠加二次确认。
            confirmation: ConfirmationPolicy::safe(),
        }
    }

    async fn invoke(
        &self,
        args: Value,
        ctx: &InvokeContext<'_>,
    ) -> Result<CapabilityResult, CapabilityError> {
        let png = resolve_image_ref(
            &args,
            ctx.env.resource_store().map(|store| store.as_ref()),
            ResourceUse::DecodeImage,
        )?
        .to_vec();

        let (path, from_dialog) = match args.get("path") {
            None | Some(Value::Null) => {
                let surface = ctx.runtime.surface.ok_or_else(|| CapabilityError::Unsupported {
                    required: RuntimeRequirement::GUI_SURFACE.to_string(),
                    actual: ctx.runtime.as_requirement().to_string(),
                })?;
                let default_name = default_file_name();
                let Some(path) = surface
                    .save_image_as_dialog(&default_name)
                    .await
                    .map_err(|e| CapabilityError::Internal {
                        detail: format!("保存对话框失败: {e}"),
                    })?
                else {
                    return Err(CapabilityError::Cancelled);
                };
                (validate_path(&path)?, true)
            }
            Some(Value::String(path)) => (validate_path(path)?, false),
            Some(_) => {
                return Err(CapabilityError::InvalidArgs {
                    detail: "path 应为字符串".into(),
                });
            }
        };

        let bytes = png.len();
        let written = path.clone();
        tokio::task::spawn_blocking(move || write_image_sync(&written, &png))
            .await
            .map_err(|e| CapabilityError::Internal {
                detail: format!("写入任务失败: {e}"),
            })??;

        tracing::info!(path, bytes, from_dialog, "图片已另存为");
        Ok(CapabilityResult::Done {
            summary: format!("图片已另存为 {path}"),
        })
    }
}

inventory::submit!(crate::capability::CapabilityEntry {
    factory: || Arc::new(SaveImageAs) as Arc<dyn Capability>,
});

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("blink-save-image-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn registered_with_local_only_dangerous_policy() {
        let registry = crate::capability::CapabilityRegistry::new();
        assert!(registry.get("save_image_as").is_some());
        let policy = SaveImageAs.policy();
        assert_eq!(policy.danger, DangerClass::Dangerous, "写盘属危险副作用");
        assert!(!policy.confirmation.required, "对话框已由用户显式选定位置");
        assert_eq!(policy.ai_default, AiDefault::Off);
        assert_eq!(policy.mcp_default, McpDefault::Forbidden);
        for origin in [
            crate::capability::InvocationOrigin::LocalAi,
            crate::capability::InvocationOrigin::Cli,
            crate::capability::InvocationOrigin::Mcp,
        ] {
            assert!(!policy.allowed_origins.contains(origin));
        }
    }

    #[test]
    fn schema_requires_image_ref_and_keeps_path_optional() {
        let schema = SaveImageAs.schema();
        let required = schema.parameters["required"].as_array().unwrap();
        assert_eq!(required.len(), 1);
        assert_eq!(required[0], "image_ref");
        assert_eq!(schema.parameters["properties"]["path"]["type"], "string");
    }

    #[test]
    fn rejects_empty_and_relative_paths() {
        assert!(matches!(
            validate_path("  ").unwrap_err(),
            CapabilityError::InvalidArgs { .. }
        ));
        assert!(matches!(
            validate_path("relative.png").unwrap_err(),
            CapabilityError::InvalidArgs { .. }
        ));
    }

    #[test]
    fn writes_then_replaces_atomically() {
        let dir = temp_dir("write");
        let path = dir.join("图片.png").to_string_lossy().to_string();

        write_image_sync(&path, b"png-v1").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"png-v1");

        // 再次另存到同一路径：原子替换，不留临时文件。
        write_image_sync(&path, b"png-v2").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"png-v2");
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name != "图片.png")
            .collect();
        assert!(leftovers.is_empty(), "不得残留临时文件: {leftovers:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
