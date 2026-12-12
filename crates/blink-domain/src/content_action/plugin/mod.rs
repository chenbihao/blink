//! 插件经 manifest 贡献的内容动作（0.31.3）。
//!
//! 插件只提供数据：manifest 声明“哪种文本 → 哪个 tool、哪个参数”。这里把声明
//! 整理成目录条目，与内置条目过同一套四道闸（[`availability`]）、走同一条执行
//! 路径（`CapabilityRegistry::invoke_instance`，来源 `LocalSurface`）——不新建执行
//! 体系，插件也拿不到界面控制权（phase 0.31 §5.4）。
//!
//! 适用条件复用 Context 触发条件的词汇（`context.when`）：链接 / 文件路径 /
//! 非空文本 / 非目标语言的文本，所以插件动作只适用于文本内容。首版只承接结果
//! 形态为 `text` / `done` 的 tool：图片字节进不了插件进程；列表型结果（词条、
//! 多条候选）需要各 surface 的结果呈现协议，都不在本次范围。
//!
//! 绑参（0.31.5）：正文交给 `input`，其余绑定到设置的参数带上设置值——目录校验
//! 既有“必填参数须绑定到设置”这一条，调用时就得真的把设置值放进 `arguments`。
//! 必填绑定没有可用设置值的条目不出现在菜单里（[`PluginContentAction::missing_setting`]）。

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex, OnceLock};

use serde_json::Value;

use super::catalog::{
    ActionGate, ContentActionGroup, ContentActionInfo, PATH_TEXT, Precondition,
    PreconditionSnapshot, ResultPolicy, URL_TEXT, TextExtract, Unavailable, availability,
};
use super::{ANY_TEXT, ContentKind, ContentSurface};
use crate::capability::tool_projection::setting_configured;
use crate::capability::{CapabilityRegistry, ResultShape};
use crate::chord::ChordRegistry;
use crate::plugin::{
    ContentActionDecl, LocalizableText, ManifestContextWhen, PluginManifest, PluginSettingResolver,
    ToolDef, plugin_tool_id,
};

/// 插件动作 id 的前缀——与内置条目（`image.*` / `text.*` …）不重叠。
const ID_PREFIX: &str = "plugin.";

/// 声明的图标不在前端 sprite 里时的回退：写错图标名会渲染成空白，第三方声明
/// 没有单测可挡，宿主兜底成插件的通用图标。
const FALLBACK_ICON: &str = "puzzle";

/// 前端 sprite 的图标清单（`cargo xtask icons` 生成，约 100 个名字），随二进制
/// 嵌入用于校验插件声明的图标名。嵌入的是 `resources/` 那份副本——xtask 生成、
/// 随二进制发布的运行时资源按惯例放仓库根 `resources/`（同
/// `model_context_windows.json` 先例），frontend 下的那份属于表现层的构建产物，
/// 不归 crate 自己的目录树，按惯例嵌入 resources/ 的副本。
const SPRITE_MANIFEST: &str = include_str!("../../../../../resources/icons/manifest.json");

fn known_icons() -> &'static HashSet<String> {
    static ICONS: OnceLock<HashSet<String>> = OnceLock::new();
    ICONS.get_or_init(|| {
        let manifest: Option<Value> = serde_json::from_str(SPRITE_MANIFEST).ok();
        manifest
            .and_then(|manifest| manifest["icons"].as_array().cloned())
            .map(|icons| {
                icons
                    .iter()
                    .filter_map(|icon| icon.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// 绑定到插件设置的 tool 参数：调用时参数值取自插件的 `setting` 项
/// （manifest `setting_bindings`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingBinding {
    /// tool 的参数名。
    pub param: String,
    /// 插件设置的键。
    pub setting: String,
    /// 该参数在 tool 的顶层 `required` 里：设置没有可用值时这条动作无从执行。
    pub required: bool,
}

/// 一条插件贡献的内容动作——由 manifest 声明整理而来。与内置目录的编译期常量
/// 不同，它是运行时数据：每次请求现取，插件启用 / 更新 / 卸载后下一次右键生效。
#[derive(Debug, Clone)]
pub struct PluginContentAction {
    /// 对外的动作 id：`plugin.{plugin_id}.{id}`，执行时原样回传。
    pub id: String,
    pub plugin_id: String,
    /// 插件显示名（执行前确认的提示用）。
    plugin_name: LocalizableText,
    /// 目标能力：`plugin_tool_id(plugin_id, tool)`。
    pub capability_id: String,
    title: LocalizableText,
    /// Lucide 图标名，已校验在前端 sprite 里（或已回退）。
    icon: &'static str,
    /// `when` 词汇表达的适用文本形态。
    kinds: &'static [ContentKind],
    /// `text_is_non_target_lang`：种类之外还要看一眼正文（见 [`text_condition_met`]）。
    checks_text: bool,
    /// 接收内容正文的参数名。
    input: String,
    /// 其余参数取自插件设置（按参数名排序）。
    bindings: Vec<SettingBinding>,
    /// 结果策略：`text` 结果写入剪贴板并给预览，`done` 结果只提示。
    result: ResultPolicy,
}

impl PluginContentAction {
    /// 菜单行标题（已按 `language` 解析）。
    pub fn title(&self, language: &str) -> String {
        self.title.resolve(language)
    }

    /// 插件显示名（已按 `language` 解析）。
    pub fn plugin_name(&self, language: &str) -> String {
        self.plugin_name.resolve(language)
    }

    /// 绑定到设置的参数——`(参数名, 设置键)`。
    pub fn bindings(&self) -> impl Iterator<Item = (&str, &str)> {
        self.bindings
            .iter()
            .map(|binding| (binding.param.as_str(), binding.setting.as_str()))
    }

    /// 没有可用设置值的必填绑定参数：有则这条动作此刻无从执行，不该出现在
    /// 菜单里。`settings` 为 `None`（没有插件引擎的运行时）时必填绑定一律不满足。
    pub fn missing_setting(
        &self,
        settings: Option<&dyn PluginSettingResolver>,
    ) -> Option<&SettingBinding> {
        self.bindings.iter().find(|binding| {
            binding.required
                && !setting_configured(settings
                    .and_then(|settings| settings.get_value(&self.plugin_id, &binding.setting)).as_ref())
        })
    }

    /// 绑参：正文交给声明的参数；绑定到设置的参数带上设置值（0.31.5）——目录
    /// 校验允许用设置补齐必填参数，调用时就得真的把它们交给插件，不能只发正文、
    /// 让插件进程在 `arguments` 里找不到自己声明的必填项。设置未配置的可选参数
    /// 不发送；必填参数没有值按不可用拒绝。
    ///
    /// 密钥字段只经插件的 `settings` 传递，用密钥补齐必填参数的声明不予承接。
    pub fn bind(
        &self,
        text: &str,
        settings: Option<&dyn PluginSettingResolver>,
    ) -> Result<Value, Unavailable> {
        let mut args = serde_json::Map::new();
        args.insert(self.input.clone(), Value::String(text.to_string()));
        for binding in &self.bindings {
            let value =
                settings.and_then(|settings| settings.get_value(&self.plugin_id, &binding.setting));
            match value {
                Some(value) if setting_configured(Some(&value)) => {
                    args.insert(binding.param.clone(), value);
                }
                // 读不出值而设置也没配置：必填参数补不上，这条动作无从执行。
                _ if binding.required => {
                    return Err(Unavailable::PluginSetting(binding.param.clone()));
                }
                _ => {}
            }
        }
        Ok(Value::Object(args))
    }

    /// 按声明的结果形态得出的结果策略。
    pub fn result_policy(&self) -> ResultPolicy {
        self.result
    }
}

impl ActionGate for PluginContentAction {
    fn id(&self) -> &str {
        &self.id
    }

    fn kinds(&self) -> &[ContentKind] {
        self.kinds
    }

    fn excluded_on(&self) -> &[ContentSurface] {
        // 插件不声明 surface：内容动作只在主窗、快捷面板与贴图窗口发起，三处一致。
        &[]
    }

    fn capability(&self) -> Option<&str> {
        Some(&self.capability_id)
    }

    fn plugin_target(&self) -> bool {
        true
    }

    fn requires(&self) -> &[Precondition] {
        // 插件动作没有额外前置：插件是否启用，就是“目标能力是否仍注册”。
        &[]
    }
}

/// `when` 词汇 → 适用的文本形态。
fn kinds_for(when: ManifestContextWhen) -> &'static [ContentKind] {
    match when {
        ManifestContextWhen::ClipboardIsUrl => URL_TEXT,
        ManifestContextWhen::ClipboardIsFilePath => PATH_TEXT,
        // 条目里的内容恒非空；“非目标语言”要看正文，种类上先按任意文本形态放行。
        ManifestContextWhen::SelectionNonEmpty | ManifestContextWhen::TextIsNonTargetLang => {
            ANY_TEXT
        }
    }
}

/// 声明承接得了时给出目标 tool，否则给出原因。
///
/// 承接不了的声明跳过并告警，不让一条坏声明拖垮整个插件。正文只交给 `input`
/// 一个参数，结果只承接 `text` / `done`——所以 `tool` 必须是本插件声明的、结果
/// 形态明确为这两者之一（插件能力按 `projection` 规范化结果：没配 `projection`
/// 的 tool 调用即失败，形态留给运行时推断的 tool 结果不可预期）、其余必填参数
/// 都绑定到插件设置的 tool；`input` 必须是该 tool 的字符串参数；`id` 形态合法
/// 且插件内唯一。
fn hostable_tool<'a>(
    manifest: &'a PluginManifest,
    decl: &ContentActionDecl,
    seen: &HashSet<String>,
) -> Result<&'a ToolDef, &'static str> {
    let id_ok = !decl.id.is_empty()
        && decl.id.len() <= 48
        && decl
            .id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if !id_ok {
        return Err("id 须为 1–48 位小写字母、数字或连字符");
    }
    if seen.contains(&decl.id) {
        return Err("id 在插件内重复");
    }
    let Some(tool) = manifest.tools.iter().find(|tool| tool.name == decl.tool) else {
        return Err("tool 不是本插件声明的 tool");
    };
    if tool.parameters["properties"][&decl.input]["type"] != "string" {
        return Err("input 不是该 tool 的字符串参数");
    }
    match tool.projection.as_ref().and_then(|rule| rule.result_shape) {
        Some(ResultShape::Text | ResultShape::Done) => {}
        Some(ResultShape::Items | ResultShape::Blob) => {
            return Err("结果形态须为 text 或 done");
        }
        None => return Err("tool 未配置 projection 或未声明 result_shape"),
    }
    for param in tool.parameters["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|param| *param != decl.input)
    {
        let Some(key) = tool.setting_bindings.as_ref().and_then(|bindings| bindings.get(param)) else {
            return Err("tool 另有未绑定到设置的必填参数");
        };
        if manifest.settings_schema.iter().any(|field| field.secret && field.key == *key) {
            return Err("tool 的必填参数不能绑定到密钥设置");
        }
    }
    Ok(tool)
}

/// 已经报过的坏声明 `(插件 id, 声明 id, 原因)`。
///
/// 条目每次请求现算（插件启用 / 更新 / 卸载后下一次右键即生效），同一条坏声明
/// 只在第一次遇到时告警——否则每次右键、每次打开功能目录都会刷一遍。集合只在
/// 一个进程运行期内单调增长，规模以坏声明的去重组合数为上界。
static REPORTED: LazyLock<Mutex<HashSet<(String, String, &'static str)>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

fn report_rejection(manifest_id: &str, decl_id: &str, reason: &'static str) {
    let first = {
        let mut reported = REPORTED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        reported.insert((manifest_id.to_string(), decl_id.to_string(), reason))
    };
    if first {
        tracing::warn!(
            plugin = %manifest_id,
            action = %decl_id,
            reason,
            "插件内容动作声明不合规，跳过"
        );
    }
}

/// 从 manifest 取出可承接的内容动作，保持声明先后。不合规的声明跳过，只在
/// 首次遇到时告警（见上方 `REPORTED`）。
pub fn actions_from_manifest(manifest: &PluginManifest) -> Vec<PluginContentAction> {
    let mut seen = HashSet::new();
    manifest
        .content_actions
        .iter()
        .filter_map(|decl| {
            let tool = match hostable_tool(manifest, decl, &seen) {
                Ok(tool) => tool,
                Err(reason) => {
                    report_rejection(&manifest.id, &decl.id, reason);
                    return None;
                }
            };
            seen.insert(decl.id.clone());
            Some(action_from(manifest, decl, tool))
        })
        .collect()
}

fn action_from(
    manifest: &PluginManifest,
    decl: &ContentActionDecl,
    tool: &ToolDef,
) -> PluginContentAction {
    let icon = match known_icons().get(&decl.icon) {
        Some(icon) => icon.as_str(),
        None => {
            tracing::debug!(
                plugin = %manifest.id,
                action = %decl.id,
                icon = %decl.icon,
                "插件内容动作的图标不在 sprite 中，回退为通用图标"
            );
            FALLBACK_ICON
        }
    };
    let done = tool.projection.as_ref().and_then(|rule| rule.result_shape)
        == Some(ResultShape::Done);
    // 绑定到设置的参数：正文参数本身若也出现在绑定里，以正文为准（不覆盖）。
    let required: Vec<&str> = tool.parameters["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut bindings: Vec<SettingBinding> = tool
        .setting_bindings
        .iter()
        .flat_map(|bindings| bindings.iter())
        .filter(|(param, _)| param.as_str() != decl.input)
        .map(|(param, setting)| SettingBinding {
            param: param.clone(),
            setting: setting.clone(),
            required: required.contains(&param.as_str()),
        })
        .collect();
    bindings.sort_by(|a, b| a.param.cmp(&b.param));
    PluginContentAction {
        id: format!("{ID_PREFIX}{}.{}", manifest.id, decl.id),
        plugin_id: manifest.id.clone(),
        plugin_name: manifest.name.clone(),
        capability_id: plugin_tool_id(&manifest.id, &decl.tool),
        title: decl.title.clone(),
        icon,
        kinds: kinds_for(decl.when),
        checks_text: decl.when == ManifestContextWhen::TextIsNonTargetLang,
        input: decl.input.clone(),
        bindings,
        result: if done {
            ResultPolicy::DoneWithSummary {
                fallback: ("已完成", "Done"),
            }
        } else {
            ResultPolicy::Text {
                message: ("已复制结果", "Result copied"),
                extract: TextExtract::Plain,
            }
        },
    }
}

/// 按 id 在插件贡献的条目里找——执行时原样回传的就是这个 id。
pub fn find_plugin_action<'a>(
    actions: &'a [PluginContentAction],
    id: &str,
) -> Option<&'a PluginContentAction> {
    actions.iter().find(|action| action.id == id)
}

/// `text_is_non_target_lang` 的正文条件：文本值得翻译到 `target_lang`。其余条件
/// 只看文本形态，已由适用种类表达，恒成立。
///
/// `target_lang` 由调用方按 Context 触发规则同一方式解析（插件设置
/// `target_lang`，`auto` / 缺省回退应用语言，见 `plugin::resolve_display_target`）。
pub fn text_condition_met(action: &PluginContentAction, text: &str, target_lang: &str) -> bool {
    !action.checks_text || crate::context::probe::needs_translation(text, target_lang)
}

/// 插件条目里适用于该内容、在该 surface 上可用的行——与内置条目过同一套四道
/// 闸，归入插件分组。
///
/// 插件分组排在内置分组之后：调用方把结果直接追加到
/// [`catalog::actions_for`](super::catalog::actions_for) 的输出后面即得完整菜单。
/// 只收迭代器：正文条件（[`text_condition_met`]）要看解析后的内容，由调用方
/// 先滤掉不满足的条目再交进来。
pub fn plugin_rows<'a>(
    actions: impl IntoIterator<Item = &'a PluginContentAction>,
    kind: ContentKind,
    surface: ContentSurface,
    snapshot: &PreconditionSnapshot,
    caps: &CapabilityRegistry,
    chords: &ChordRegistry,
    language: &str,
) -> Vec<ContentActionInfo> {
    actions
        .into_iter()
        .filter(|action| availability(*action, kind, surface, snapshot, caps, chords).is_ok())
        .map(|action| ContentActionInfo {
            id: action.id.clone(),
            title: action.title(language),
            icon: action.icon,
            group: ContentActionGroup::Plugins,
            target: None,
        })
        .collect()
}

#[cfg(test)]
mod tests;
