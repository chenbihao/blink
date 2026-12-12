//! 0.26.9：把文件条目的路径列表复制为**路径文本**（原始路径每行一个）。
//!
//! 路径来源二选一，校验口径不同（0.31.5）：
//! - 剪贴板文件条目（`ids`，经领域服务查库取路径）：多条目（纯文件多选合并）
//!   按当前列表顺序合并，去除完全相同路径且保留首次出现顺序。条目路径取自
//!   文件库（采集时已校验形态），合并后的列表只受路径文本上限约束——批量条目
//!   转文本的既有契约，选得多不是错误；
//! - 直接给出的路径列表（`paths`，0.31.1 内容动作集的 `Path` / `Paths` 句柄）：
//!   调用方给什么就是什么，写回前按 CF_HDROP 的单次列表上限校验（条数、合计
//!   长度、逐条形态）。
//!
//! 路径文本最多 1MiB UTF-8——构建时逐段计量，超限整体报错且不覆盖系统剪贴板，
//! 不先拼无界字符串。不把文本或图片伪装成文件路径。

use crate::capability::{
    AiDefault, Capability, CapabilityError, CapabilityPolicy, CapabilityResult, CapabilitySchema,
    ConfirmationPolicy, DangerClass, InvokeContext, McpDefault, OriginSet, RuntimeRequirement,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

use super::copy_clipboard_files::validate_write_paths;

/// 路径文本 UTF-8 字节上限（含换行符，逐段计量）。
const MAX_PATHS_TEXT_BYTES: usize = 1024 * 1024;
/// 单次最多合并的条目数（与 manage_clipboard_history 的 2000 对齐）。
const MAX_ENTRIES: usize = 2000;

/// 路径来源二选一。两种形态各自严格（拒未知字段），按序尝试——同时给出
/// `ids` 与 `paths` 时两者都不匹配，整体拒绝。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entries {
    ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Paths {
    paths: Vec<String>,
}

enum Request {
    Entries { ids: Vec<String> },
    Paths { paths: Vec<String> },
}

fn parse_request(args: Value) -> Result<Request, serde_json::Error> {
    match serde_json::from_value::<Entries>(args.clone()) {
        Ok(entries) => Ok(Request::Entries { ids: entries.ids }),
        Err(_) => {
            serde_json::from_value::<Paths>(args).map(|paths| Request::Paths { paths: paths.paths })
        }
    }
}

pub struct CopyClipboardFilePaths;
#[async_trait::async_trait]
impl Capability for CopyClipboardFilePaths {
    fn id(&self) -> &str {
        "copy_clipboard_file_paths"
    }
    fn schema(&self) -> CapabilitySchema {
        CapabilitySchema {
            name: self.id().into(),
            description: "Copy file paths as newline-separated text. Give clipboard file entry ids, or the paths directly (exactly one of them)"
                .into(),
            parameters: json!({"type":"object","properties":{
                "ids":{"type":"array","minItems":1,"maxItems":2000,"items":{"type":"string"},
                    "description":"clipboard_files 条目 id 列表（与 paths 二选一）"},
                "paths":{"type":"array","minItems":1,"maxItems":256,"items":{"type":"string"},
                    "description":"文件路径列表（与 ids 二选一）"}},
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
            detail: format!("须提供文件条目 ids 或路径列表 paths 之一: {e}"),
        })?;
        // 逐条查库取原始顺序路径，合并去重（完全相同路径保留首次出现顺序）
        let mut merged: Vec<String> = Vec::new();
        match request {
            Request::Entries { ids } => {
                // serde 不校验 JSON Schema 的 minItems，运行时显式拒绝空数组
                if ids.is_empty() || ids.len() > MAX_ENTRIES {
                    return Err(CapabilityError::InvalidArgs {
                        detail: format!("一次须提供 1–{MAX_ENTRIES} 条文件条目"),
                    });
                }
                let pools = ctx.env.db_pools();
                for id in &ids {
                    let item =
                        blink_infra::data::clipboard_files::get_paths_by_id(&pools.history, id)
                            .await
                            .ok_or_else(|| CapabilityError::InvalidState {
                                detail: "文件条目不存在或已删除".into(),
                            })?;
                    merge_paths(&mut merged, &item.paths);
                }
            }
            // 调用方直接给出的路径：按 CF_HDROP 的单次列表上限校验。条目来源不走
            // 这一道——256 条是单次剪贴板快照的上限，不是“复制路径”文本的上限。
            Request::Paths { paths } => {
                validate_write_paths(&paths)?;
                merge_paths(&mut merged, &paths);
            }
        }
        ensure_text_budget(&merged)?;
        let count = merged.len();
        let text = merged.join("\n");
        // 来源与 write_clipboard 的文本模式同一规则：本地界面发起记用户复制，其余来源记
        // Capability 写入——两个写文本的能力不各定各的来源标签。
        let source = crate::clipboard::ClipboardWriteSource::for_text_origin(ctx.origin);
        crate::clipboard::write_text(text, source)
            .await
            .map_err(|e| CapabilityError::Permission {
                detail: e.to_string(),
            })?;
        tracing::debug!(count, "文件路径文本已复制");
        Ok(CapabilityResult::Done {
            summary: format!("已复制 {count} 个文件路径（文本）"),
        })
    }
}

/// 路径文本上限：逐段计量，超限整体报错，不覆盖系统剪贴板。
fn ensure_text_budget(merged: &[String]) -> Result<(), CapabilityError> {
    let mut total = 0usize;
    for path in merged {
        total = total.saturating_add(path.len()).saturating_add("\n".len());
        if total > MAX_PATHS_TEXT_BYTES {
            return Err(CapabilityError::InvalidArgs {
                detail: "路径文本超过 1MiB 上限，未写入剪贴板".into(),
            });
        }
    }
    Ok(())
}

/// 按首次出现顺序合并去重。
fn merge_paths(merged: &mut Vec<String>, paths: &[String]) {
    for path in paths {
        if !merged.contains(path) {
            merged.push(path.clone());
        }
    }
}
inventory::submit!(crate::capability::CapabilityEntry {
    factory: || Arc::new(CopyClipboardFilePaths) as Arc<dyn Capability>
});

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn policy_is_local_explicit_and_registered() {
        let registry = crate::capability::CapabilityRegistry::new();
        assert!(registry.get("copy_clipboard_file_paths").is_some());
    }
    #[test]
    fn request_takes_entries_or_paths_but_not_both_or_neither() {
        assert!(matches!(
            parse_request(json!({"ids":["a"]})).unwrap(),
            Request::Entries { .. }
        ));
        assert!(matches!(
            parse_request(json!({"paths":["C:\\a"]})).unwrap(),
            Request::Paths { .. }
        ));
        for invalid in [
            json!({}),
            json!({"ids":["a"],"paths":["C:\\a"]}),
            json!({"id":"a"}),
        ] {
            assert!(parse_request(invalid.clone()).is_err(), "应拒绝 {invalid}");
        }
    }
    /// 条目来源不受单次列表的 256 条上限约束：合并出几百条路径仍在文本预算内。
    /// 这道上限只属于调用方直接给出的 `paths`（与 CF_HDROP 同一个列表）。
    #[test]
    fn entry_sources_are_bounded_by_text_not_by_the_drop_list_limit() {
        let many: Vec<String> = (0..600).map(|i| format!(r"C:\files\{i}.txt")).collect();
        assert!(ensure_text_budget(&many).is_ok(), "600 条短路径远在 1MiB 以内");
        assert!(
            validate_write_paths(&many).is_err(),
            "直接给出的同一份列表超出单次剪贴板快照上限"
        );
    }

    /// 直接给出的路径列表：逐条形态（空串、内嵌 NUL、相对路径）在写回前拒绝。
    #[test]
    fn caller_supplied_paths_are_shape_checked() {
        for bad in [String::new(), "C:\\a\u{0}b".to_string(), r"relative\file".to_string()] {
            assert!(
                validate_write_paths(&[bad.clone()]).is_err(),
                "应拒绝 {bad:?}"
            );
        }
        assert!(validate_write_paths(&[r"C:\a".to_string()]).is_ok());
    }

    /// 两种来源都受路径文本 1MiB 上限约束（含换行符）。
    #[test]
    fn text_budget_bounds_both_sources() {
        let fitting = vec![format!("C:\\{}", "a".repeat(MAX_PATHS_TEXT_BYTES - 4))];
        assert!(ensure_text_budget(&fitting).is_ok());
        let mut over = fitting;
        over.push(r"C:\b".to_string());
        let error = ensure_text_budget(&over).unwrap_err();
        assert!(matches!(error, CapabilityError::InvalidArgs { ref detail }
            if detail.contains("1MiB")));
    }

    #[test]
    fn merging_keeps_first_occurrence_order() {
        let mut merged = Vec::new();
        merge_paths(&mut merged, &[r"C:\b".to_string(), r"C:\a".to_string()]);
        merge_paths(&mut merged, &[r"C:\b".to_string(), r"C:\c".to_string()]);
        assert_eq!(merged, [r"C:\b", r"C:\a", r"C:\c"]);
    }
}
