//! 插件贡献内容动作的单测：声明的承接与拒绝、适用种类、四道闸、绑参与结果投影。

use std::sync::Arc;

use super::*;
use crate::capability::{
    Capability, CapabilityError, CapabilityResult, CapabilitySchema, InvokeContext,
};
use crate::chord::build_default_registry;
use crate::content_action::FileType;
use crate::content_action::catalog::{ContentActionOutcome, Unavailable, actions_for, project_with};
use crate::content_action::TextForm;
use crate::editor::SourceDescriptor;
use crate::plugin::PluginSettingResolver;

/// 只用来让“目标已注册且可调用”成立的假能力。
struct Stub(&'static str);

#[async_trait::async_trait]
impl Capability for Stub {
    fn id(&self) -> &str {
        self.0
    }
    fn schema(&self) -> CapabilitySchema {
        CapabilitySchema {
            name: self.0.into(),
            ..Default::default()
        }
    }
    async fn invoke(
        &self,
        _args: Value,
        _ctx: &InvokeContext<'_>,
    ) -> Result<CapabilityResult, CapabilityError> {
        unreachable!("目录测试不执行能力")
    }
}

/// 可承接的三个 tool（text 结果 / done 结果 / 另有必填参数但已绑定设置），其余
/// 各差一样：列表型结果、没配 projection、形态留给运行时推断、必填参数没绑定。
const TOOLS: &str = r#"[
    {"name": "summarize", "result_type": "text", "projection": {"result_shape": "text"},
     "parameters": {"type": "object",
                    "properties": {"text": {"type": "string"}, "max_words": {"type": "integer"}},
                    "required": ["text"]}},
    {"name": "shorten", "result_type": "done", "projection": {"result_shape": "done"},
     "parameters": {"type": "object", "properties": {"url": {"type": "string"}}, "required": ["url"]}},
    {"name": "publish", "projection": {"result_shape": "text"},
     "parameters": {"type": "object",
                    "properties": {"text": {"type": "string"}, "channel": {"type": "string"}},
                    "required": ["text", "channel"]},
     "setting_bindings": {"channel": "channel"}},
    {"name": "lookup", "result_type": "items", "projection": {"result_shape": "items"},
     "parameters": {"type": "object", "properties": {"word": {"type": "string"}}}},
    {"name": "bare",
     "parameters": {"type": "object", "properties": {"text": {"type": "string"}}}},
    {"name": "inferred", "projection": {},
     "parameters": {"type": "object", "properties": {"text": {"type": "string"}}}},
    {"name": "greedy", "projection": {"result_shape": "text"},
     "parameters": {"type": "object",
                    "properties": {"text": {"type": "string"}, "max_words": {"type": "integer"}},
                    "required": ["text", "max_words"]}}
]"#;

const DECLS: &str = r#"[
    {"id": "summarize", "title": {"zh": "总结", "en": "Summarize"}, "icon": "sparkles",
     "when": "selection_non_empty", "tool": "summarize", "input": "text"},
    {"id": "shorten", "title": "Shorten link", "icon": "not-a-real-icon",
     "when": "clipboard_is_url", "tool": "shorten", "input": "url"},
    {"id": "publish", "title": {"zh": "发布", "en": "Publish"}, "icon": "send",
     "when": "selection_non_empty", "tool": "publish", "input": "text"},
    {"id": "lookup", "title": "Lookup", "icon": "book-open",
     "when": "selection_non_empty", "tool": "lookup", "input": "word"},
    {"id": "bare", "title": "Bare", "icon": "book-open",
     "when": "selection_non_empty", "tool": "bare", "input": "text"},
    {"id": "inferred", "title": "Inferred", "icon": "book-open",
     "when": "selection_non_empty", "tool": "inferred", "input": "text"},
    {"id": "greedy", "title": "Greedy", "icon": "book-open",
     "when": "selection_non_empty", "tool": "greedy", "input": "text"},
    {"id": "bad-input", "title": "Bad input", "icon": "book-open",
     "when": "selection_non_empty", "tool": "summarize", "input": "max_words"},
    {"id": "bad-tool", "title": "Bad tool", "icon": "book-open",
     "when": "selection_non_empty", "tool": "nope", "input": "text"},
    {"id": "Bad_Id", "title": "Bad id", "icon": "book-open",
     "when": "selection_non_empty", "tool": "summarize", "input": "text"},
    {"id": "summarize", "title": "Duplicate", "icon": "book-open",
     "when": "selection_non_empty", "tool": "summarize", "input": "text"}
]"#;

fn manifest(tools: &str, content_actions: &str) -> PluginManifest {
    serde_json::from_str(&format!(
        r#"{{
            "schema_version": 1, "id": "acme.tools",
            "name": {{"zh": "Acme 工具", "en": "Acme Tools"}}, "version": "1.0.0",
            "tools": {tools},
            "content_actions": {content_actions}
        }}"#
    ))
    .unwrap()
}

const ALL: [&str; 3] = ["acme_tools_summarize", "acme_tools_shorten", "acme_tools_publish"];

fn registry_with(ids: &[&'static str]) -> CapabilityRegistry {
    let registry = CapabilityRegistry::new();
    for id in ids {
        registry.register(Arc::new(Stub(id))).unwrap();
    }
    registry
}

fn ids(
    kind: ContentKind,
    caps: &CapabilityRegistry,
    actions: &[PluginContentAction],
) -> Vec<String> {
    plugin_rows(
        actions,
        kind,
        ContentSurface::Main,
        &PreconditionSnapshot::default(),
        caps,
        &build_default_registry(),
        "zh",
    )
    .into_iter()
    .map(|row| row.id)
    .collect()
}

/// 合规声明按先后成条目：id 带插件前缀、目标能力按 tool 拼出、文案可本地化、
/// 结果策略跟随 tool 的结果形态；图标不在 sprite 里时回退为通用图标。
#[test]
fn valid_declarations_become_actions_in_declaration_order() {
    let actions = actions_from_manifest(&manifest(TOOLS, DECLS));
    let ids: Vec<&str> = actions.iter().map(|action| action.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "plugin.acme.tools.summarize",
            "plugin.acme.tools.shorten",
            "plugin.acme.tools.publish"
        ],
        "不合规的声明跳过，合规的按声明先后保留"
    );

    let summarize = &actions[0];
    assert_eq!(summarize.plugin_id, "acme.tools");
    assert_eq!(summarize.capability_id, "acme_tools_summarize");
    assert_eq!(summarize.title("zh"), "总结");
    assert_eq!(summarize.title("en"), "Summarize");
    assert_eq!(summarize.plugin_name("en"), "Acme Tools");
    assert_eq!(summarize.plugin_name("zh"), "Acme 工具");
    assert_eq!(summarize.icon, "sparkles");
    assert_eq!(
        summarize.result_policy(),
        ResultPolicy::Text {
            message: ("已复制结果", "Result copied"),
            extract: TextExtract::Plain,
        }
    );
    assert!(
        find_plugin_action(&actions, "plugin.acme.tools.summarize").is_some(),
        "执行时原样回传的 id 能找回条目"
    );

    let shorten = &actions[1];
    assert_eq!(shorten.icon, "puzzle", "未知图标回退为通用图标");
    assert_eq!(shorten.capability_id, "acme_tools_shorten");
    assert_eq!(
        shorten.result_policy(),
        ResultPolicy::DoneWithSummary {
            fallback: ("已完成", "Done")
        }
    );
    assert_eq!(
        shorten.title("zh"),
        "Shorten link",
        "纯字符串标题原样返回"
    );
    assert_eq!(actions[2].capability_id, "acme_tools_publish");
}

/// 每种不合规各有一句能定位的原因。
#[test]
fn each_invalid_declaration_has_its_reason() {
    let manifest = manifest(TOOLS, DECLS);
    let decls: Vec<ContentActionDecl> = serde_json::from_str(DECLS).unwrap();
    // 与 `actions_from_manifest` 同样的登记方式：只有通过的声明才登记 id。
    let mut seen = HashSet::new();
    let mut reasons = Vec::new();
    for decl in &decls {
        let reason = hostable_tool(&manifest, decl, &seen).err();
        if reason.is_none() {
            seen.insert(decl.id.clone());
        }
        reasons.push(reason);
    }
    assert_eq!(
        reasons,
        [
            None,
            None,
            None,
            Some("结果形态须为 text 或 done"),
            Some("tool 未配置 projection 或未声明 result_shape"),
            Some("tool 未配置 projection 或未声明 result_shape"),
            Some("tool 另有未绑定到设置的必填参数"),
            Some("input 不是该 tool 的字符串参数"),
            Some("tool 不是本插件声明的 tool"),
            Some("id 须为 1–48 位小写字母、数字或连字符"),
            Some("id 在插件内重复"),
        ]
    );
}

/// 适用条件复用 `context.when` 词汇：链接只给链接文本，非空文本给任意文本；
/// 图片与文件内容不出插件动作。
#[test]
fn conditions_map_onto_text_forms() {
    let actions = actions_from_manifest(&manifest(TOOLS, DECLS));
    let caps = registry_with(&ALL);
    assert_eq!(
        ids(ContentKind::Text(TextForm::Plain), &caps, &actions),
        ["plugin.acme.tools.summarize", "plugin.acme.tools.publish"]
    );
    assert_eq!(
        ids(ContentKind::Text(TextForm::Url), &caps, &actions),
        [
            "plugin.acme.tools.summarize",
            "plugin.acme.tools.shorten",
            "plugin.acme.tools.publish"
        ]
    );
    assert!(ids(ContentKind::Image, &caps, &actions).is_empty());
    assert!(ids(ContentKind::Files, &caps, &actions).is_empty());
    assert!(
        ids(ContentKind::File(FileType::Text), &caps, &actions).is_empty(),
        "文件条目不派生文本动作，插件动作同样不出"
    );

    let path_only = actions_from_manifest(&manifest(
        TOOLS,
        r#"[{"id": "open", "title": "Open", "icon": "folder-open", "when": "clipboard_is_file_path",
            "tool": "shorten", "input": "url"}]"#,
    ));
    assert_eq!(
        ids(ContentKind::Text(TextForm::FilePath), &caps, &path_only),
        ["plugin.acme.tools.open"]
    );
    assert!(ids(ContentKind::Text(TextForm::Url), &caps, &path_only).is_empty());
}

/// 与内置条目过同一套四道闸：目标能力未注册（插件禁用 / 卸载后已撤销）就不出，
/// 原因比“能力不可用”更具体；注册后排在独立的插件分组。
#[test]
fn plugin_rows_share_the_four_gates_with_builtin_actions() {
    let actions = actions_from_manifest(&manifest(TOOLS, DECLS));
    let chords = build_default_registry();
    let snapshot = PreconditionSnapshot::default();

    let revoked = CapabilityRegistry::new();
    assert!(
        ids(ContentKind::Text(TextForm::Url), &revoked, &actions).is_empty(),
        "插件禁用后能力已撤销：不出"
    );
    assert_eq!(
        availability(
            &actions[0],
            ContentKind::Text(TextForm::Plain),
            ContentSurface::Main,
            &snapshot,
            &revoked,
            &chords
        ),
        Err(Unavailable::Plugin("acme_tools_summarize".into()))
    );

    let caps = registry_with(&ALL);
    let url = ContentKind::Text(TextForm::Url);
    // 内置注册表自带内置能力：内置行按分组在前，插件行紧随其后（调用方追加）。
    let mut menu = actions_for(
        url,
        ContentSurface::Main,
        &snapshot,
        &CapabilityRegistry::new(),
        &chords,
        "zh",
        None,
    );
    menu.extend(plugin_rows(
        &actions,
        url,
        ContentSurface::Main,
        &snapshot,
        &caps,
        &chords,
        "en",
    ));
    assert_eq!(
        serde_json::to_value(&menu).unwrap(),
        serde_json::json!([
            {"id": "text.open_url", "title": "打开链接", "icon": "external-link", "group": "open"},
            {"id": "text.edit", "title": "编辑", "icon": "pencil", "group": "open"},
            {"id": "text.sticky", "title": "钉为便签", "icon": "sticky-note", "group": "destinations"},
            {"id": "text.copy", "title": "复制", "icon": "copy", "group": "output"},
            {"id": "plugin.acme.tools.summarize", "title": "Summarize", "icon": "sparkles", "group": "plugins"},
            {"id": "plugin.acme.tools.shorten", "title": "Shorten link", "icon": "puzzle", "group": "plugins"},
            {"id": "plugin.acme.tools.publish", "title": "Publish", "icon": "send", "group": "plugins"},
        ]),
        "wire 形状与内置行一致，插件分组排在内置分组之后"
    );
    // 内容动作的三个 surface 一致提供。
    for surface in [ContentSurface::Main, ContentSurface::QuickPanel, ContentSurface::Pin] {
        assert_eq!(
            plugin_rows(
                &actions,
                url,
                surface,
                &snapshot,
                &caps,
                &chords,
                "zh"
            )
            .len(),
            3,
            "{surface:?}"
        );
    }
}

/// `text_is_non_target_lang` 在种类之外再看正文：目标语言由调用方解析，判定与
/// Context 触发规则同一套启发式；其余条件恒成立。
#[test]
fn language_condition_looks_at_the_text() {
    let actions = actions_from_manifest(&manifest(
        TOOLS,
        r#"[
        {"id": "translate", "title": "Translate", "icon": "languages", "when": "text_is_non_target_lang",
         "tool": "summarize", "input": "text"},
        {"id": "summarize", "title": "Summarize", "icon": "sparkles", "when": "selection_non_empty",
         "tool": "summarize", "input": "text"}
    ]"#,
    ));
    let english = "this is a longer english sentence";
    let translate = find_plugin_action(&actions, "plugin.acme.tools.translate").unwrap();
    assert!(text_condition_met(translate, english, "zh"), "英文文本值得翻成中文");
    assert!(!text_condition_met(translate, english, "en"), "已是目标语言不出");
    assert!(
        !text_condition_met(translate, "https://example.com", "zh"),
        "链接不按待翻译文本处理（沿用判定器）"
    );
    let summarize = find_plugin_action(&actions, "plugin.acme.tools.summarize").unwrap();
    assert!(text_condition_met(summarize, english, "en"));
    assert!(text_condition_met(summarize, "", "zh"));
}

/// 插件设置桩：按 `(插件 id, 设置键)` 给原始值（不限字符串）。
struct Settings(Vec<(&'static str, &'static str, Value)>);

impl PluginSettingResolver for Settings {
    fn get_string(&self, plugin_id: &str, key: &str) -> Option<String> {
        self.get_value(plugin_id, key)
            .and_then(|value| value.as_str().map(str::to_string))
    }

    fn get_value(&self, plugin_id: &str, key: &str) -> Option<Value> {
        self.0
            .iter()
            .find(|(plugin, setting, _)| *plugin == plugin_id && *setting == key)
            .map(|(_, _, value)| value.clone())
    }
}

/// 绑参只把正文交给声明的参数：不 trim、不带别的参数。
#[test]
fn binding_hands_the_text_to_the_declared_parameter() {
    let actions = actions_from_manifest(&manifest(TOOLS, DECLS));
    let none = Settings(vec![]);
    assert_eq!(
        actions[0].bind("  hi  ", Some(&none)).unwrap(),
        serde_json::json!({"text": "  hi  "})
    );
    assert_eq!(
        actions[1].bind("https://example.com", None).unwrap(),
        serde_json::json!({"url": "https://example.com"})
    );
    assert!(actions[0].bindings().next().is_none(), "没有绑定声明的 tool 只带正文");
}

/// 必填参数绑定到设置（0.31.5）：目录校验据此放行，调用时就必须把设置值放进
/// `arguments`——只发正文的话，插件进程在 `arguments` 里找不到自己声明的必填项。
#[test]
fn setting_bound_required_parameters_carry_their_setting_value() {
    let actions = actions_from_manifest(&manifest(TOOLS, DECLS));
    let publish = find_plugin_action(&actions, "plugin.acme.tools.publish").unwrap();
    assert_eq!(publish.bindings().collect::<Vec<_>>(), [("channel", "channel")]);

    // 设置已配置：正文之外带上绑定参数的值。
    let settings = Settings(vec![("acme.tools", "channel", serde_json::json!("#general"))]);
    assert_eq!(
        publish.bind("hello", Some(&settings)).unwrap(),
        serde_json::json!({"text": "hello", "channel": "#general"})
    );
    assert!(publish.missing_setting(Some(&settings)).is_none());

    // 读不到设置、设置是 null 或空字符串：必填绑定无从满足——拒绝，不漏发。
    for missing in [
        Settings(vec![]),
        Settings(vec![("acme.tools", "channel", Value::Null)]),
        Settings(vec![("acme.tools", "channel", serde_json::json!(""))]),
    ] {
        assert_eq!(
            publish.bind("hello", Some(&missing)),
            Err(Unavailable::PluginSetting("channel".into()))
        );
        assert_eq!(
            publish.missing_setting(Some(&missing)).map(|binding| binding.param.as_str()),
            Some("channel")
        );
    }
    assert!(
        publish.missing_setting(None).is_some(),
        "没有插件引擎的运行时读不到设置，必填绑定同样不满足"
    );
}

#[test]
fn a_secret_setting_cannot_satisfy_a_required_argument() {
    let mut manifest = manifest(TOOLS, DECLS);
    manifest.settings_schema = serde_json::from_value(serde_json::json!([{
        "key": "channel", "type": "string", "title": "Channel", "secret": true
    }])).unwrap();

    let actions = actions_from_manifest(&manifest);
    assert!(find_plugin_action(&actions, "plugin.acme.tools.publish").is_none());
    assert!(find_plugin_action(&actions, "plugin.acme.tools.summarize").is_some());
}

/// 可选绑定：设置已配置就带上（非字符串原样），未配置不发送，也不影响可执行；
/// 正文参数即使同时出现在绑定里，也以正文为准。
#[test]
fn optional_bindings_are_sent_when_configured_and_omitted_otherwise() {
    let tools = r#"[{"name": "tone", "projection": {"result_shape": "text"},
        "parameters": {"type": "object",
                       "properties": {"text": {"type": "string"}, "level": {"type": "integer"},
                                      "lang": {"type": "string"}},
                       "required": ["text"]},
        "setting_bindings": {"level": "formality", "lang": "target_lang", "text": "default_text"}}]"#;
    let decls = r#"[{"id": "tone", "title": "Tone", "icon": "sparkles",
                     "when": "selection_non_empty", "tool": "tone", "input": "text"}]"#;
    let action = &actions_from_manifest(&manifest(tools, decls))[0];
    assert_eq!(
        action.bindings().collect::<Vec<_>>(),
        [("lang", "target_lang"), ("level", "formality")],
        "正文参数不进绑定；其余按参数名排序"
    );

    let configured = Settings(vec![
        ("acme.tools", "formality", serde_json::json!(2)),
        ("acme.tools", "target_lang", serde_json::json!("en")),
        ("acme.tools", "default_text", serde_json::json!("ignored")),
    ]);
    assert_eq!(
        action.bind("hi", Some(&configured)).unwrap(),
        serde_json::json!({"text": "hi", "lang": "en", "level": 2}),
        "非字符串设置原样带上；正文不被同名设置覆盖"
    );
    let unconfigured = Settings(vec![
        ("acme.tools", "formality", serde_json::json!("")),
        ("acme.tools", "target_lang", Value::Null),
    ]);
    for settings in [Some(&unconfigured as &dyn PluginSettingResolver), None] {
        assert_eq!(
            action.bind("hi", settings).unwrap(),
            serde_json::json!({"text": "hi"}),
            "未配置的可选绑定不发送"
        );
        assert!(action.missing_setting(settings).is_none());
    }
}

/// 参考示例必须始终可承接：示例腐烂（tool 改名、projection 缺失）在这里早期
/// 暴露，手动验证插件内容动作时不必先排查示例本身。examples 只在 dev 加载。
#[test]
#[cfg(debug_assertions)]
fn shout_example_declares_a_hostable_content_action() {
    let plugins =
        crate::plugin::load_builtin_plugins(&crate::plugin::examples_plugins_dir(), None);
    let shout = plugins
        .iter()
        .find(|plugin| plugin.id() == "example.shout")
        .expect("应从 examples 发现 shout 示例");
    let actions = actions_from_manifest(shout.manifest());
    assert_eq!(actions.len(), 1, "示例声明的那一条应可承接");
    assert_eq!(actions[0].id, "plugin.example.shout.shout");
    assert_eq!(actions[0].capability_id, "example_shout_uppercase");
    assert_eq!((actions[0].title("zh").as_str(), actions[0].icon), ("转成大写", "zap"));
    assert_eq!(
        actions[0].bind("hi", None).unwrap(),
        serde_json::json!({"text": "hi"})
    );
    assert_eq!(
        actions[0].result_policy(),
        ResultPolicy::Text {
            message: ("已复制结果", "Result copied"),
            extract: TextExtract::Plain,
        }
    );
}

/// 结果投影与内置条目同一套：text 结果带出处进轻提示，done 结果以能力的
/// `summary` 为提示语，为空时回退目录文案；非完成结果按内部错误报出。
#[test]
fn plugin_results_project_like_builtin_results() {
    let actions = actions_from_manifest(&manifest(TOOLS, DECLS));
    let summarize = &actions[0];
    assert_eq!(
        project_with(
            summarize.result_policy(),
            &summarize.id,
            &summarize.capability_id,
            CapabilityResult::Text {
                content: "一句话总结".into(),
                desc: Some("Acme".into()),
            },
            "zh",
        )
        .unwrap(),
        ContentActionOutcome::Text {
            text: "一句话总结".into(),
            message: "已复制结果".into(),
            hint: None,
            edit_source: SourceDescriptor::CapabilityResult {
                capability_id: "acme_tools_summarize".into(),
            },
        }
    );
    let shorten = &actions[1];
    // done 工具自己的 summary 就是提示语，不再被目录文案顶掉。
    assert_eq!(
        project_with(
            shorten.result_policy(),
            &shorten.id,
            &shorten.capability_id,
            CapabilityResult::Done {
                summary: "已处理 3 行".into()
            },
            "en",
        )
        .unwrap(),
        ContentActionOutcome::Done {
            message: "已处理 3 行".into()
        }
    );
    // summary 为空（含纯空白）回退目录文案，按语言取。
    for (summary, language, expected) in [
        (String::new(), "zh", "已完成"),
        ("   ".into(), "en", "Done"),
    ] {
        assert_eq!(
            project_with(
                shorten.result_policy(),
                &shorten.id,
                &shorten.capability_id,
                CapabilityResult::Done { summary },
                language,
            )
            .unwrap(),
            ContentActionOutcome::Done {
                message: expected.into()
            },
            "{language}"
        );
    }
    // 非 Done 结果与 done 策略不符：结构化内部错误，不当成成功。
    assert!(matches!(
        project_with(
            shorten.result_policy(),
            &shorten.id,
            &shorten.capability_id,
            CapabilityResult::Text {
                content: "意外文本".into(),
                desc: None,
            },
            "zh",
        ),
        Err(CapabilityError::Internal { .. })
    ));
}

/// 嵌套 `required` 从不决定可承接性：顶层参数里只有 `decl.input`（正文）与
/// `setting_bindings` 绑定的名字会收到值——可选未绑定参数根本不会发送、绑定参数
/// 整个值来自设置，它们子 schema 里的 `required` 均不适用；真正会漏供值的
/// “未绑定的顶层必填”已由 `unbound_required` 检查拒绝。
#[test]
fn nested_required_inside_optional_or_setting_bound_parameters_does_not_block() {
    let tools = r#"[
        {"name": "deploy", "result_type": "done", "projection": {"result_shape": "done"},
         "parameters": {"type": "object",
                        "properties": {
                            "text": {"type": "string"},
                            "opts": {"type": "object",
                                     "properties": {"mode": {"type": "string"}},
                                     "required": ["mode"]}
                        },
                        "required": ["text"]}},
        {"name": "sync", "result_type": "done", "projection": {"result_shape": "done"},
         "parameters": {"type": "object",
                        "properties": {
                            "text": {"type": "string"},
                            "opts": {"type": "object",
                                     "properties": {"mode": {"type": "string"}},
                                     "required": ["mode"]}
                        },
                        "required": ["text", "opts"]},
         "setting_bindings": {"opts": "sync_opts"}},
        {"name": "tag", "result_type": "done", "projection": {"result_shape": "done"},
         "parameters": {"type": "object",
                        "properties": {
                            "text": {"type": "string"},
                            "tags": {"type": "array",
                                     "items": {"type": "object",
                                               "properties": {"name": {"type": "string"}},
                                               "required": ["name"]}}
                        },
                        "required": ["text"]}}
    ]"#;
    let decls = r#"[
        {"id": "deploy", "title": "Deploy", "icon": "send",
         "when": "selection_non_empty", "tool": "deploy", "input": "text"},
        {"id": "sync", "title": "Sync", "icon": "send",
         "when": "selection_non_empty", "tool": "sync", "input": "text"},
        {"id": "tag", "title": "Tag", "icon": "send",
         "when": "selection_non_empty", "tool": "tag", "input": "text"}
    ]"#;
    let actions = actions_from_manifest(&manifest(tools, decls));
    let ids: Vec<&str> = actions.iter().map(|action| action.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "plugin.acme.tools.deploy",
            "plugin.acme.tools.sync",
            "plugin.acme.tools.tag",
        ],
        "可选未绑定 / 设置绑定的对象参数与数组 items 里的嵌套必填都不挡承接"
    );
}
