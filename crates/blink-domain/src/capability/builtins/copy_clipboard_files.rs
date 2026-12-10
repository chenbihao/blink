//! 0.26.9：把文件条目的路径列表写回系统剪贴板（CF_HDROP）。
//!
//! 路径来源二选一：剪贴板文件条目（`id`，经领域服务查库取路径），或直接给出
//! 路径列表（`paths`，0.31.1 内容动作集的 `Path` / `Paths` 句柄——用户在主窗
//! 右键的文件条目）。两条来源都在写回前过同一道路径形态校验。
//! 写回按**复制语义**：不继承剪切标记、不预检路径存在性、不发送粘贴键；
//! 历史路径已失效时仍可复制，目标应用决定如何处理。

use crate::capability::{
    AiDefault, Capability, CapabilityError, CapabilityPolicy, CapabilityResult, CapabilitySchema,
    ConfirmationPolicy, DangerClass, InvokeContext, McpDefault, OriginSet, RuntimeRequirement,
};
use blink_infra::platform::clipboard::dropfiles;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// 写回前的路径形态校验（条目路径与直接给出的路径同一道）：非空、无内嵌 NUL、
/// 绝对且非设备命名空间、数量与合计长度有界。
pub(crate) fn validate_write_paths(paths: &[String]) -> Result<(), CapabilityError> {
    dropfiles::validate_paths(paths).map_err(|rejected| CapabilityError::InvalidArgs {
        detail: format!("路径列表无效（{}），未写入剪贴板", rejected.reason()),
    })
}

/// 路径来源二选一。两种形态各自严格（拒未知字段），按序尝试——同时给出
/// `id` 与 `paths` 时两者都不匹配，整体拒绝。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Paths {
    paths: Vec<String>,
}

enum Request {
    Entry { id: String },
    Paths { paths: Vec<String> },
}

fn parse_request(args: Value) -> Result<Request, serde_json::Error> {
    match serde_json::from_value::<Entry>(args.clone()) {
        Ok(entry) => Ok(Request::Entry { id: entry.id }),
        Err(_) => {
            serde_json::from_value::<Paths>(args).map(|paths| Request::Paths { paths: paths.paths })
        }
    }
}

pub struct CopyClipboardFiles;
#[async_trait::async_trait]
impl Capability for CopyClipboardFiles {
    fn id(&self) -> &str {
        "copy_clipboard_files"
    }
    fn schema(&self) -> CapabilitySchema {
        CapabilitySchema {
            name: self.id().into(),
            description: "Copy files to the system clipboard as a file list (CF_HDROP). Give a clipboard file-list entry id, or the paths directly (exactly one of them)"
                .into(),
            parameters: json!({"type":"object","properties":{
                "id":{"type":"string","description":"clipboard_files 条目 id（与 paths 二选一）"},
                "paths":{"type":"array","minItems":1,"maxItems":256,"items":{"type":"string"},
                    "description":"要复制的文件路径列表（与 id 二选一）"}},
                "additionalProperties":false}),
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
        let request: Request = parse_request(args).map_err(|e| CapabilityError::InvalidArgs {
            detail: format!("须提供剪贴板文件条目 id 或路径列表 paths 之一: {e}"),
        })?;
        let paths = match request {
            Request::Entry { id } => {
                let pools = ctx.env.db_pools();
                blink_infra::data::clipboard_files::get_paths_by_id(&pools.history, &id)
                    .await
                    .ok_or_else(|| CapabilityError::InvalidState {
                        detail: "文件条目不存在或已删除".into(),
                    })?
                    .paths
            }
            Request::Paths { paths } => paths,
        };
        validate_write_paths(&paths)?;
        let count = paths.len();
        crate::clipboard::write_file_list(
            paths,
            crate::clipboard::ClipboardWriteSource::HistoryRepost,
        )
        .await
        .map_err(|e| CapabilityError::Permission {
            detail: e.to_string(),
        })?;
        tracing::debug!(count, "文件条目已写回剪贴板 (CF_HDROP)");
        Ok(CapabilityResult::Done {
            summary: format!("已复制 {count} 个文件路径到剪贴板，粘贴由目标应用决定"),
        })
    }
}
inventory::submit!(crate::capability::CapabilityEntry {
    factory: || Arc::new(CopyClipboardFiles) as Arc<dyn Capability>
});

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn policy_is_local_explicit_and_registered() {
        let registry = crate::capability::CapabilityRegistry::new();
        assert!(registry.get("copy_clipboard_files").is_some());
        let policy = CopyClipboardFiles.policy();
        assert!(
            policy
                .allowed_origins
                .contains(crate::capability::InvocationOrigin::LocalSurface)
        );
        assert!(
            !policy
                .allowed_origins
                .contains(crate::capability::InvocationOrigin::Mcp)
        );
    }
    #[test]
    fn request_takes_an_entry_or_paths_but_not_both_or_neither() {
        assert!(matches!(
            parse_request(json!({"id":"x"})).unwrap(),
            Request::Entry { .. }
        ));
        assert!(matches!(
            parse_request(json!({"paths":["C:\\a"]})).unwrap(),
            Request::Paths { .. }
        ));
        for invalid in [
            json!({}),
            json!({"id":"x","paths":["C:\\a"]}),
            json!({"ids":["x"]}),
            json!({"paths":"C:\\a"}),
        ] {
            assert!(parse_request(invalid.clone()).is_err(), "应拒绝 {invalid}");
        }
    }
    #[test]
    fn write_paths_are_shape_checked_before_touching_the_clipboard() {
        assert!(validate_write_paths(&[r"C:\a.txt".to_string()]).is_ok());
        for invalid in [
            vec![],
            vec![r".\relative\a.txt".to_string()],
            vec![r"\\.\PIPE\x".to_string()],
            vec!["C:\\a\0b".to_string()],
        ] {
            assert!(
                matches!(
                    validate_write_paths(&invalid),
                    Err(CapabilityError::InvalidArgs { .. })
                ),
                "应拒绝 {invalid:?}"
            );
        }
    }
}
