//! 内容动作集的主窗接入回归（0.31.0 图片；0.31.1 文本与文件；0.31.2 音频）：带条目身份的
//! 结果右键由后端目录驱动。菜单内容与 Rust 序列化 wire fixture 共用同一份核对；IPC 只传
//! 身份不传字节；结果策略（handoff / done / text）与竞态（旧代次点击、迟到结果、
//! 选择变化）按约定承接。
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';
import * as entryModel from './clipboard-entry.js';

const strip = source => source
    .replace(/^import[\s\S]*?from\s+["'][^"']+["'];\s*/gm, '')
    .replace(/^export /gm, '');
const source = strip(readFileSync(new URL('./contextmenu.js', import.meta.url), 'utf8'))
    .replace('import("../shared/tauri.js")', 'Promise.resolve({listen})');
const contentMenu = strip(readFileSync(new URL('../shared/content-menu.js', import.meta.url), 'utf8'));
// 两份 fixture 同时由 Rust 测试比对真实序列化 wire（cargo test -p blink-domain content_action）。
const imageCatalog = JSON.parse(readFileSync(new URL('../shared/fixtures/content-actions-image.json', import.meta.url), 'utf8'));
const textFileCatalog = JSON.parse(readFileSync(new URL('../shared/fixtures/content-actions-text-file.json', import.meta.url), 'utf8'));
const catalogs = {image: imageCatalog.zh, text: textFileCatalog.text_plain.zh, file: textFileCatalog.file_other.zh};

const imageRef = {kind: 'image', id: 'img-1'};
const textRef = {kind: 'text', id: 't1'};
const fileRef = {kind: 'file', id: 'f1'};
/** 条目自带的 `AppEntry.actions`：回车 / 点击走它们；右键菜单由目录驱动时不重复出项。 */
const entryActions = {
    image: ref => [{kind: 'run', runId: 'copy_clipboard_image', hint: 'menu.copy', runArg: ref.id}],
    file: ref => [{kind: 'run', runId: 'copy_clipboard_files', runArg: {id: ref.id}}],
    text: ref => [
        {kind: 'copy', hint: 'menu.copy', hitId: ref.id},
        {kind: 'run', runId: 'edit_text_item', hint: 'menu.edit', runArg: {originRef: ref.id}},
        {kind: 'run', runId: 'pin_text_item', hint: 'menu.sticky', runArg: {originRef: ref.id}},
    ],
};
const PIN_AND_DELETE = ['menu.pin_for_days', 'menu.pin_for_days', 'menu.pin_for_days', 'menu.delete'];

/**
 * @param {object} [options]
 * @param {object} [options.ref] 右键的条目（缺省为图片条目）
 * @param {Array|undefined} [options.refs] 选择集（缺省为单项 `[ref]`；多项时批量菜单接管）
 * @param {boolean} [options.inClipboard]
 * @param {Array} [options.entry] 条目自带的 actions（缺省按条目类型给出）
 * @param {Array|Function|Error|undefined} [options.actions] `content_actions` 的返回；缺省按条目类型取共享 fixture
 * @param {object|Function} [options.outcome] `run_content_action` 的返回（handoff / done / text）
 * @param {object} [options.failure] `run_content_action` 抛出的结构化错误
 * @param {object} [options.overrides] 覆盖注入 contextmenu.js 的依赖
 */
async function setup(options = {}) {
    const {ref = imageRef, refs, inClipboard = true, failure, overrides = {}} = options;
    const outcome = options.outcome ?? {kind: 'handoff'};
    const entry = 'entry' in options ? options.entry : entryActions[ref.kind](ref);
    const actions = 'actions' in options ? options.actions : catalogs[ref.kind];
    let selection = (refs ?? [ref]).map(item => ({...item}));
    // 选择集变化推进 revision：派生会话按 epoch + revision 判定快照是否仍有效。
    let revision = 7, windowRevision = 7, visible = true, displayed;
    // content.recognized* 的标点在模板里（与 i18n zh / en 同文），随 h.lang 切换。
    let lang = 'zh';
    const recognizedTemplates = {
        zh: {"content.recognized": "{message}：{text}", "content.recognized_hint": "{message}（{hint}）：{text}"},
        en: {"content.recognized": "{message}: {text}", "content.recognized_hint": "{message} ({hint}): {text}"},
    };
    const events = new Map(), ipc = [], calls = [];
    const clipboardMode = {
        isActive: () => inClipboard, hasSelection: () => selection.length > 0, prepareContextMenu() {},
        getSelectionSnapshot: () => ({refs: selection.map(item => ({...item})), keys: selection.map(entryModel.refKey),
            epoch: 3, revision}),
        clearSelection() {}, reloadList: options => calls.push({id: 'reload', options}),
    };
    const context = vm.createContext({
        ...entryModel, clipboardMode,
        EVENTS: {CONTEXT_MENU_ACTION: 'action', CONTEXT_MENU_CLOSED: 'closed', SHOWN: 'shown', HIDDEN: 'hidden'},
        getClipboardPreviewContext: () => null, holdClipboardPreview: () => () => {},
        document: {addEventListener: (name, callback) => events.set(name, callback)},
        listen: (name, callback) => events.set(name, callback),
        getContentActions: source => context.invoke('content_actions', {source}),
        runContentAction: (source, actionId, handoff) =>
            context.invoke('run_content_action', {source, actionId, confirm: handoff?.confirm}),
        confirmContentHandoff: (ticket, current) => context.invoke('confirm_content_handoff', {ticket, current}),
        acceptsWindowRevision: next => Number.isSafeInteger(next) && next >= windowRevision,
        visibleWindowRevision: () => visible ? windowRevision : null,
        getSelectedIndex: () => 0,
        recordClipboardHit: id => {calls.push({id: 'hit', ref: id}); return Promise.resolve();},
        copyToClipboard: async text => context.invoke('copy_to_clipboard', {text}),
        openContentEditor: async request => {calls.push({id: 'editor', request});},
        invoke: async (command, args) => {
            ipc.push({command, args});
            if (command === 'content_actions') {
                if (actions instanceof Error) throw actions;
                return typeof actions === 'function' ? actions(args) : actions === undefined ? undefined : structuredClone(actions);
            }
            if (command === 'run_content_action') {
                if (failure) throw failure;
                return typeof outcome === 'function' ? outcome(args) : outcome;
            }
            if (command === 'get_main_window_layout_state') return {revision: windowRevision, visible};
        },
        normalizeError: error => error?.code ? error : {code: 'unknown_error', message: String(error), retryable: false},
        runBuiltinAction: async () => calls.push({id: 'run_builtin_action'}),
        // `count` 用于批量菜单；`{action, text}` 是打开类目录行的“动作 + 目标摘要”模板。
        t: (key, values) => {
            const raw = recognizedTemplates[lang][key];
            if (raw) return raw.replace(/\{(\w+)\}/g, (_, name) => values?.[name] ?? "");
            return key + (values?.count ? ':' + values.count
                : values?.action ? ':' + values.action + ':' + values.text : '');
        },
        getLang: () => 'zh', parseColor: () => null, resultsEl: {contains: () => true}, queryEl: {},
        activateItem: () => calls.push({id: 'activate'}),
        hideWindow: () => calls.push({id: 'hide'}),
        showFeedback: (message, options) => {
            const feedback = {id: 'feedback', message, options};
            displayed = feedback;
            calls.push(feedback);
            return () => {
                if (displayed !== feedback) return;
                displayed = undefined;
                calls.push({id: 'dismiss'});
            };
        },
        showActionError: (action, error) => calls.push({id: 'error', action, error}),
        console, Promise, Math, Date, JSON, setTimeout, clearTimeout,
        ...overrides,
    });
    vm.runInContext(contentMenu, context);
    vm.runInContext(source, context);
    context.init();
    await Promise.resolve();
    return {
        events, ipc, calls, context,
        window(next, shown) {
            windowRevision = next;
            visible = shown;
            events.get(shown ? 'shown' : 'hidden')({payload: {revision: next}});
        },
        set refs(value) {selection = value.map(item => ({...item})); revision += 1;},
        set lang(value) {lang = value;},
        /** 右键指定条目（缺省为本会话的条目）。 */
        open(target = ref) {
            const li = {isConnected: true,
                dataset: {source: 'clipboard', clipboardKind: target.kind, clipboardId: target.id,
                    actions: JSON.stringify(entryActions[target.kind](target))},
                closest() {return this;}, querySelector: () => null};
            events.get('contextmenu')({target: li, preventDefault() {}});
            return li;
        },
        items: () => JSON.parse(vm.runInContext('JSON.stringify(currentItems)', context)),
        menus: () => ipc.filter(call => call.command === 'show_context_menu').map(call => JSON.parse(call.args.items)),
        settle: () => new Promise(resolve => setImmediate(resolve)),
        /** 打开条目菜单，等目录回流后点击指定标题的目录项。 */
        async choose(label) {
            this.open();
            await this.settle();
            const menu = this.items();
            const index = menu.findIndex(item => item.label === label);
            assert.ok(index >= 0, 'menu contains ' + label);
            events.get('action')({payload: {actionId: index, menuId: menu[index].menuId, generation: menu[index].generation}});
            await this.settle();
        },
    };
}

const plain = value => JSON.parse(JSON.stringify(value));
const labels = items => items.filter(item => !item.separator).map(item => item.label);
const runArgs = h => plain(h.ipc.find(call => call.command === 'run_content_action')?.args);
/** 文本结果“编辑”入口的来源描述符：带来源打开编辑器。 */
const capabilitySource = capabilityId => ({kind: 'capability_result', capabilityId});

// ── 图片（0.31.0）────────────────────────────────────────────────────────────

test('目录行按组分隔、保持目录先后，主窗菜单保持纯文本', async () => {
    const h = await setup();
    h.open();
    await h.settle();
    const menu = h.items();
    assert.deepEqual(labels(menu), [...catalogs.image.map(action => action.title), ...PIN_AND_DELETE],
        '内容动作在前，其后是置顶档位与删除');
    const index = label => menu.findIndex(item => item.label === label);
    // 四个内容组之间各有分隔线；内容组与基础菜单之间也有。
    for (const [previous, next] of [['编辑图片', '识别文字'], ['识别文字', '钉到桌面'], ['问 AI', '保存到剪贴板'], ['另存为…', 'menu.pin_for_days']]) {
        assert.ok(menu.slice(index(previous) + 1, index(next)).some(item => item.separator), `${previous} | ${next}`);
    }
    assert.ok(!menu.slice(index('钉到桌面'), index('问 AI')).some(item => item.separator), '同组“去处”不插分隔线');
    assert.ok(menu.every(item => item.icon === undefined), '主窗菜单项不带图标');
    assert.ok(!menu.some(item => ['menu.pin', 'menu.askAiImage', 'menu.editImage', 'menu.copy'].includes(item.label)),
        '手写的图片内容动作与重复的复制项不再出现');
});

test('IPC 只传条目身份；不再签发附件引用或预读 AI 开关', async () => {
    const h = await setup();
    h.open();
    await h.settle();
    assert.deepEqual(plain(h.ipc.find(call => call.command === 'content_actions').args),
        {source: {kind: 'clipboard', entry: imageRef}});
    assert.deepEqual([...new Set(h.ipc.map(call => call.command))].sort(),
        ['content_actions', 'show_context_menu']);
    h.events.get('shown')();
    await h.settle();
    assert.ok(!h.ipc.some(call => call.args?.key === 'app.ai'), '“问 AI”的可用性由后端目录按 AI 开关求值');
});

test('英文目录原样下发：标题不在前端翻译', async () => {
    const h = await setup({actions: imageCatalog.en});
    h.open();
    await h.settle();
    assert.deepEqual(labels(h.items()).slice(0, imageCatalog.en.length), imageCatalog.en.map(action => action.title));
});

test('慢目录先给加载占位与基础菜单，结果回流更新同一菜单并推进代次', async t => {
    t.mock.timers.enable({apis: ['setTimeout']});
    let finish;
    const h = await setup({actions: () => new Promise(resolve => {finish = resolve;})});
    h.open();
    t.mock.timers.tick(32);
    const initial = h.menus()[0];
    assert.equal(initial[0].label, 'content.loading');
    assert.equal(initial[0].disabled, true);
    assert.ok(initial.some(item => item.label === 'menu.delete'), '基础操作随后可用');
    finish(catalogs.image);
    await h.settle();
    assert.equal(h.menus().length, 2);
    const updated = h.menus()[1];
    assert.equal(updated[0].menuId, initial[0].menuId);
    assert.equal(updated[0].generation, initial[0].generation + 1);
    assert.ok(!updated.some(item => item.label === 'content.loading'));
});

test('加载占位期间的点击不执行任何动作；旧代次点击被拒绝', async t => {
    t.mock.timers.enable({apis: ['setTimeout']});
    let finish;
    const h = await setup({actions: () => new Promise(resolve => {finish = resolve;})});
    h.open();
    t.mock.timers.tick(32);
    const initial = h.menus()[0];
    h.events.get('action')({payload: {actionId: 1, menuId: initial[0].menuId, generation: initial[0].generation}});
    assert.equal(h.ipc.filter(call => call.command === 'run_content_action').length, 0);
    finish(catalogs.image);
    await h.settle();
    h.events.get('action')({payload: {actionId: 0, menuId: initial[0].menuId, generation: initial[0].generation}});
    assert.equal(h.ipc.filter(call => call.command === 'run_content_action').length, 0, '旧代次点击不执行新位置的动作');
});

test('点击目录项经 run_content_action 执行；让位由后端执行器负责，前端不再自己隐藏主窗', async () => {
    const h = await setup();
    await h.choose('问 AI');
    assert.deepEqual(runArgs(h), {source: {kind: 'clipboard', entry: imageRef}, actionId: 'image.ask_ai'});
    // 隐藏与开窗失败后的恢复都归后端（限定在发起会话）；各调用面不再各自隐藏。
    assert.deepEqual(h.calls, []);
});

test('另存为取消不算失败；执行失败按动作 id 报错', async () => {
    const cancelled = await setup({failure: {code: 'cancelled', message: '操作已取消', retryable: false}});
    await cancelled.choose('另存为…');
    assert.deepEqual(cancelled.calls, []);

    const h = await setup({failure: {code: 'action_unavailable', message: '另存为…当前不可用', retryable: false,
        detail: {reason: 'disabled_by_user', action: 'image.save_as'}}});
    await h.choose('另存为…');
    assert.equal(h.calls.length, 1);
    assert.equal(h.calls[0].id, 'error');
    assert.equal(h.calls[0].action, 'image.save_as');
    assert.equal(h.calls[0].error.code, 'action_unavailable');
    assert.equal(h.calls[0].error.detail.reason, 'disabled_by_user');
});

test('识别文字：文本写入剪贴板，提示带预览与“编辑”入口，编辑带来源打开', async () => {
    const editSource = {kind: 'capability_result', capabilityId: 'ocr_image'};
    const h = await setup({outcome: {kind: 'text', text: '  第一行\n\n第二行  ', message: '已识别文字并复制', edit_source: editSource}});
    await h.choose('识别文字');
    assert.deepEqual(plain(h.ipc.find(call => call.command === 'copy_to_clipboard').args), {text: '  第一行\n\n第二行  '},
        '写入的是完整原文');
    const feedback = h.calls.find(call => call.id === 'feedback');
    assert.equal(feedback.message, '已识别文字并复制：第一行 第二行', '提示里是折叠空白的单行预览');
    assert.equal(feedback.options.type, 'success');
    assert.deepEqual(plain(h.calls.find(call => call.id === 'reload').options), {force: true}, '识别文本进入历史后刷新列表');
    assert.ok(!h.calls.some(call => call.id === 'hide'));
    assert.equal(feedback.options.actions[0].label, 'menu.edit');
    feedback.options.actions[0].run();
    await h.settle();
    assert.deepEqual(plain(h.calls.find(call => call.id === 'editor').request), {body: '  第一行\n\n第二行  ', source: editSource});
    assert.equal(h.calls.at(-1).id, 'hide', '编辑器接管后主窗让位');
});

test('识别提示附带引擎降级提示，长文本预览截断', async () => {
    const text = '甲'.repeat(80);
    const h = await setup({outcome: {kind: 'text', text, message: '已识别文字并复制',
        hint: '已降级为 Windows OCR', edit_source: {kind: 'capability_result', capabilityId: 'ocr_image'}}});
    await h.choose('识别文字');
    const message = h.calls.find(call => call.id === 'feedback').message;
    assert.ok(message.startsWith('已识别文字并复制（已降级为 Windows OCR）：'));
    assert.ok(message.endsWith('…'));
    assert.equal(message.length, '已识别文字并复制（已降级为 Windows OCR）：'.length + 60 + 1);
});

test('英文界面：提示标点随模板，带与不带引擎提示各一份', async () => {
    const hinted = await setup({outcome: {kind: 'text', text: 'hello', hint: 'Windows OCR',
        message: 'Recognized Text and copied', edit_source: {kind: 'capability_result', capabilityId: 'ocr_image'}}});
    hinted.lang = 'en';
    await hinted.choose('识别文字');
    const feedback = hinted.calls.find(call => call.id === 'feedback');
    assert.equal(feedback.message, 'Recognized Text and copied (Windows OCR): hello');
    assert.equal(feedback.options.actions[0].label, 'menu.edit');

    const plainText = await setup({outcome: {kind: 'text', text: 'hello', message: 'Transcription copied'}});
    plainText.lang = 'en';
    await plainText.choose('识别文字');
    assert.equal(plainText.calls.find(call => call.id === 'feedback').message, 'Transcription copied: hello');
});

test('没有识别到文字：不写剪贴板，给信息提示', async () => {
    const h = await setup({outcome: {kind: 'text', text: ' \n ', message: '已识别文字并复制',
        edit_source: {kind: 'capability_result', capabilityId: 'ocr_image'}}});
    await h.choose('识别文字');
    assert.ok(!h.ipc.some(call => call.command === 'copy_to_clipboard'));
    assert.deepEqual(plain(h.calls), [{id: 'feedback', message: 'content.no_text', options: {type: 'info'}}]);
});

test('目录返回空或异常形态时还原基础菜单；读取失败显示不可点击失败态', async () => {
    for (const ref of [imageRef, textRef, fileRef]) {
        for (const actions of [[], undefined, {unexpected: true}]) {
            const h = await setup({ref, actions});
            h.open();
            await h.settle();
            assert.deepEqual(labels(h.items()), PIN_AND_DELETE, `${ref.kind}: ${JSON.stringify(actions)}`);
        }
    }
    const failed = await setup({ref: textRef, actions: new Error('db down')});
    failed.open();
    await failed.settle();
    const menu = failed.items();
    assert.equal(menu[0].label, 'content.failed');
    assert.equal(menu[0].disabled, true);
    assert.equal(labels(menu).at(-1), 'menu.delete');
});

test('目录加载前条目被移除或切换到别的条目，迟到结果不重开菜单', async () => {
    let finish;
    const h = await setup({actions: () => new Promise(resolve => {finish = resolve;})});
    h.open();
    h.events.get('closed')({payload: {menuId: h.items()[0].menuId}});
    finish(catalogs.image);
    await h.settle();
    assert.deepEqual(h.menus(), []);
});

test('contentMenuRows：组间分隔、组内保持先后、非数组按空目录', async () => {
    const h = await setup();
    const rows = vm.runInContext('contentMenuRows', h.context);
    const input = [
        {id: 'a', group: 'open'}, {id: 'b', group: 'transform'}, {id: 'c', group: 'transform'}, {id: 'd', group: 'output'},
    ];
    const result = rows(input);
    assert.deepEqual(plain(result.map(row => row.separator ? '|' : row.action.id)), ['a', '|', 'b', 'c', '|', 'd']);
    // 插件分组由后端追加在内置分组之后：同样按组变化插分隔线，前端不识别分组名。
    const withPlugins = [...input, {id: 'plugin.acme.tools.summarize', group: 'plugins'}, {id: 'plugin.acme.tools.publish', group: 'plugins'}];
    assert.deepEqual(
        plain(rows(withPlugins).map(row => row.separator ? '|' : row.action.id)),
        ['a', '|', 'b', 'c', '|', 'd', '|', 'plugin.acme.tools.summarize', 'plugin.acme.tools.publish'],
    );
    assert.deepEqual(plain(rows([])), []);
    assert.deepEqual(plain(rows(null)), []);
});

// ── 文本（0.31.1）────────────────────────────────────────────────────────────

test('文本条目菜单由目录驱动：条目自带的复制 / 编辑 / 便签不重复出项，普通搜索里同样提供', async () => {
    for (const inClipboard of [true, false]) {
        const h = await setup({ref: textRef, inClipboard});
        h.open();
        await h.settle();
        const menu = h.items();
        assert.deepEqual(labels(menu), ['编辑', '翻译', '钉为便签', '问 AI', '复制', ...PIN_AND_DELETE]);
        const byLabel = label => menu.find(item => item.label === label);
        assert.equal(byLabel('编辑').shortcut, 'Alt+E');
        assert.equal(byLabel('钉为便签').shortcut, 'Alt+S');
        assert.equal(byLabel('复制').shortcut, inClipboard ? 'Ctrl+C' : undefined,
            '普通搜索里 Ctrl+C 留给输入框的原生复制');
        assert.ok(!h.ipc.some(call => call.command === 'get_clipboard_item_actions'
            || call.command === 'report_clipboard_item_action'), '不再走旧的条目派生与遥测命令');
    }
});

test('目录在首屏预算内回流时只弹一次最终菜单', async () => {
    const h = await setup({ref: textRef});
    h.open();
    assert.equal(h.menus().length, 0, '预算内不先显示 loading');
    await h.settle();
    assert.equal(h.menus().length, 1);
    const menu = h.menus()[0];
    assert.equal(menu[0].label, '编辑');
    assert.equal(menu[0].generation, 1, '目录组更新推进内容代次');
    assert.ok(menu.every(item => item.icon === undefined), '主窗菜单保持纯文本');
    assert.equal(menu.at(-1).label, 'menu.delete');
});

test('链接文本：打开链接行带目标摘要，点击经 run_content_action 打开', async () => {
    const h = await setup({ref: textRef, actions: textFileCatalog.text_url.zh});
    await h.choose('menu.content_target:打开链接:https://example.com/page');
    assert.deepEqual(plain(h.ipc.find(call => call.command === 'content_actions').args),
        {source: {kind: 'clipboard', entry: textRef}});
    assert.deepEqual(runArgs(h), {source: {kind: 'clipboard', entry: textRef}, actionId: 'text.open_url'});
    assert.deepEqual(h.calls, [], '主窗让位归后端，前端不再转发也不再隐藏');
});

test('打开类目标摘要超长时截断；路径文本出打开路径与资源管理器定位', async () => {
    const long = 'https://example.com/' + 'a'.repeat(200);
    const actions = textFileCatalog.text_url.zh.map(action => action.target ? {...action, target: long} : action);
    const h = await setup({ref: textRef, actions});
    h.open();
    await h.settle();
    const label = h.items()[0].label;
    assert.ok(label.startsWith('menu.content_target:打开链接:https://example.com/') && label.endsWith('…'));
    assert.equal(label.length, 'menu.content_target:打开链接:'.length + 40 + 1);

    const path = await setup({ref: textRef, actions: textFileCatalog.text_path.zh});
    path.open();
    await path.settle();
    assert.deepEqual(labels(path.items()).slice(0, 3),
        ['menu.content_target:打开路径:C:\\Users\\docs', 'menu.content_target:资源管理器定位:C:\\Users\\docs', '编辑']);
});

test('复制：经 run_content_action 复制，成功后才回写频率加权；失败如实报错、不计频次', async () => {
    // `text.copy` 的结果策略是 handoff（与后端目录一致）：复制完成即成功，没有 done 提示。
    for (const outcome of [{kind: 'handoff'}, {kind: 'done', message: '已复制'}]) {
        const h = await setup({ref: textRef, outcome});
        await h.choose('复制');
        assert.deepEqual(runArgs(h), {source: {kind: 'clipboard', entry: textRef}, actionId: 'text.copy'});
        assert.equal(h.calls.filter(call => call.id === 'hit').length, 1, '复制成功后计一次频次');
        assert.deepEqual(plain(h.calls.find(call => call.id === 'hit')), {id: 'hit', ref: 't1'});
        assert.ok(!h.calls.some(call => call.id === 'hide'), '主窗让位归后端，前端不隐藏');
    }

    const failed = await setup({ref: textRef,
        failure: {code: 'internal_error', message: '剪贴板正被其他程序占用', retryable: true}});
    await failed.choose('复制');
    assert.deepEqual(runArgs(failed), {source: {kind: 'clipboard', entry: textRef}, actionId: 'text.copy'},
        '仍然经内容动作集发起');
    assert.ok(!failed.calls.some(call => call.id === 'hit'), '复制失败不计频次');
    assert.deepEqual(plain(failed.calls), [{id: 'error', action: 'text.copy',
        error: {code: 'internal_error', message: '剪贴板正被其他程序占用', retryable: true}}], '按动作报错');
});

test('三段式：对象本地项在前，目录项（回流前是加载占位）居中，管理项在后', async t => {
    t.mock.timers.enable({apis: ['setTimeout']});
    // 颜色文本条目：多格式复制与贴便签是对象本地项，不因目录驱动而排到目录之后。
    const overrides = {parseColor: () => ({hex: '#336699', rgb: 'rgb(51, 102, 153)', hsl: 'hsl(210, 46%, 40%)'})};
    const li = {isConnected: true,
        dataset: {source: 'clipboard', clipboardKind: 'text', clipboardId: textRef.id,
            actions: JSON.stringify(entryActions.text(textRef))},
        closest() {return this;}, querySelector: selector => selector === '.item-name' ? {textContent: '#336699'} : null};
    let finish;
    const h = await setup({ref: textRef, actions: () => new Promise(resolve => {finish = resolve;}), overrides});
    h.events.get('contextmenu')({target: li, preventDefault() {}});
    t.mock.timers.tick(32);
    const shape = items => items.map(item => item.separator ? '|' : item.label);
    assert.deepEqual(shape(h.menus()[0]), [
        'menu.copyHex', 'menu.copyRgb', 'menu.copyHsl', '|', 'menu.createStickyFromColor',
        '|', 'content.loading',
        '|', 'menu.pin_for_days', 'menu.pin_for_days', 'menu.pin_for_days', '|', 'menu.delete',
    ]);
    finish(catalogs.text);
    await h.settle();
    assert.deepEqual(shape(h.menus().at(-1)), [
        'menu.copyHex', 'menu.copyRgb', 'menu.copyHsl', '|', 'menu.createStickyFromColor', '|',
        ...catalogs.text.flatMap((action, index, all) => index && all[index - 1].group !== action.group
            ? ['|', action.title] : [action.title]),
        '|', 'menu.pin_for_days', 'menu.pin_for_days', 'menu.pin_for_days', '|', 'menu.delete',
    ], '目录组按组分隔，整体夹在对象本地项与管理项之间');

    // 目录为空：两段直接相接，中间不留空的分隔线或占位。
    const empty = await setup({ref: textRef, actions: [], overrides});
    empty.events.get('contextmenu')({target: li, preventDefault() {}});
    await empty.settle();
    assert.deepEqual(shape(empty.items()), [
        'menu.copyHex', 'menu.copyRgb', 'menu.copyHsl', '|', 'menu.createStickyFromColor',
        '|', 'menu.pin_for_days', 'menu.pin_for_days', 'menu.pin_for_days', '|', 'menu.delete',
    ]);
});

test('编辑、钉为便签与问 AI 经 run_content_action 执行；让位归后端，前端不隐藏主窗', async () => {
    for (const [label, actionId] of [['编辑', 'text.edit'], ['钉为便签', 'text.sticky'], ['问 AI', 'text.ask_ai']]) {
        const h = await setup({ref: textRef});
        await h.choose(label);
        assert.equal(runArgs(h)?.actionId, actionId);
        assert.deepEqual(plain(h.calls), [], '隐藏主窗与失败恢复归后端执行器，前端不重复让位');
    }
});

test('翻译：译文写入剪贴板，提示带预览与“编辑”入口', async () => {
    const editSource = {kind: 'capability_result', capabilityId: 'builtin_translate_translate'};
    const h = await setup({ref: textRef, outcome: {kind: 'text', text: '你好，世界', message: '已翻译并复制', edit_source: editSource}});
    await h.choose('翻译');
    assert.equal(runArgs(h).actionId, 'text.translate');
    assert.deepEqual(plain(h.ipc.find(call => call.command === 'copy_to_clipboard').args), {text: '你好，世界'});
    const feedback = h.calls.find(call => call.id === 'feedback');
    assert.equal(feedback.message, '已翻译并复制：你好，世界');
    assert.deepEqual(plain(h.calls.find(call => call.id === 'reload').options), {force: true}, '译文进入历史后刷新列表');
    feedback.options.actions[0].run();
    await h.settle();
    assert.deepEqual(plain(h.calls.find(call => call.id === 'editor').request), {body: '你好，世界', source: editSource});
});

test('首屏等待期间取消菜单，定时器和迟到结果均不能重开', async t => {
    t.mock.timers.enable({apis: ['setTimeout']});
    let finish;
    const h = await setup({ref: textRef, actions: () => new Promise(resolve => {finish = resolve;})});
    h.open();
    await Promise.resolve(); // 弹窗窗口的监听是异步注册的
    h.events.get('hidden')();
    t.mock.timers.tick(100);
    finish(catalogs.text);
    await h.settle();
    assert.deepEqual(h.menus(), []);
});

test('菜单切换条目后，旧条目的目录结果不更新新会话', async () => {
    let finish;
    const h = await setup({ref: textRef, actions: args => args.source.entry.id === 't1'
        ? new Promise(resolve => {finish = resolve;}) : catalogs.text});
    h.open();
    h.open({kind: 'text', id: 't2'});
    finish(catalogs.text);
    await h.settle();
    const shows = h.menus();
    assert.equal(shows.length, 1, '旧会话及 loading 不闪现，只有 t2 最终菜单');
    assert.ok(shows[0].every(item => item.menuId === shows[0][0].menuId), '最终菜单只属于 t2 会话');
    assert.equal(shows[0][0].label, '编辑');
});

test('初始菜单上的点击遇到目录组更新时不按新位置执行另一操作', async t => {
    t.mock.timers.enable({apis: ['setTimeout']});
    let finish;
    const h = await setup({ref: textRef, actions: () => new Promise(resolve => {finish = resolve;})});
    h.open();
    t.mock.timers.tick(32);
    const initial = h.menus()[0];
    const remove = initial.findIndex(item => item.label === 'menu.delete');
    finish(catalogs.text);
    await h.settle();
    const updated = h.menus()[1];
    assert.notEqual(updated[remove].label, 'menu.delete', '插入目录组使旧下标指向另一操作');
    for (const generation of [initial[remove].generation, null, undefined]) {
        h.events.get('action')({payload: {actionId: remove, menuId: initial[remove].menuId, generation}});
    }
    assert.deepEqual(h.ipc.map(call => call.command), ['content_actions', 'show_context_menu', 'show_context_menu']);
});

test('目录回流与点击都拒绝已改变的选择快照', async () => {
    let finish;
    const pending = await setup({ref: textRef, actions: () => new Promise(resolve => {finish = resolve;})});
    pending.open();
    pending.refs = [{kind: 'text', id: 'new'}];
    finish(catalogs.text);
    await pending.settle();
    assert.deepEqual(pending.menus(), [], '锚点仍连接也不能回写旧选择');

    const clicked = await setup({ref: textRef});
    clicked.open();
    await clicked.settle();
    const menu = clicked.items();
    clicked.refs = [{kind: 'text', id: 'new'}];
    clicked.events.get('action')({payload: {actionId: 0, menuId: menu[0].menuId, generation: menu[0].generation}});
    await clicked.settle();
    assert.deepEqual([clicked.ipc.some(call => call.command === 'run_content_action'), clicked.calls.length], [false, 0],
        '目录就绪后改变选择也不能执行旧目标');
});

test('多选由批量菜单接管：不注入目录组，也不请求目录', async () => {
    const h = await setup({ref: textRef, refs: [{kind: 'text', id: 'a'}, {kind: 'text', id: 'b'}]});
    h.open();
    await h.settle();
    assert.ok(!h.ipc.some(call => call.command === 'content_actions'));
    const menu = h.menus().at(-1);
    assert.ok(menu.some(item => item.label === 'menu.selection_copy:2'), '批量菜单照常显示');
    assert.ok(!menu.some(item => item.label === 'content.loading'), '多选不注入目录组');
});

// ── 文件（0.31.1）────────────────────────────────────────────────────────────

test('文件条目：打开与定位带路径摘要；复制路径完成即提示并刷新，复制文件标注 Ctrl+C', async () => {
    const handoff = {kind: 'handoff'};
    const h = await setup({ref: fileRef, outcome: args => args.actionId === 'file.copy_paths'
        ? {kind: 'done', message: '已复制路径'} : handoff});
    h.open();
    await h.settle();
    const menu = h.items();
    assert.deepEqual(labels(menu), [
        'menu.content_target:打开:C:\\Users\\docs', 'menu.content_target:资源管理器定位:C:\\Users\\docs',
        '复制路径', '复制文件', ...PIN_AND_DELETE]);
    assert.equal(menu.find(item => item.label === '复制文件').shortcut, 'Ctrl+C');
    assert.equal(menu.find(item => item.label === '复制路径').shortcut, undefined, '复制路径不是 Ctrl+C 的语义');
    assert.ok(!menu.some(item => item.label?.startsWith('menu.saveAsImage')), '不再有“存为图片条目”的两段式入口');

    await h.choose('复制路径');
    assert.equal(runArgs(h).actionId, 'file.copy_paths');
    assert.deepEqual(plain(h.calls), [{id: 'feedback', message: '已复制路径', options: {type: 'success'}},
        {id: 'reload', options: {force: true}}], '路径文本作为新条目进入历史：提示并刷新列表，主窗不隐藏');

    const copied = await setup({ref: fileRef});
    await copied.choose('复制文件');
    assert.equal(runArgs(copied).actionId, 'file.copy');
    assert.deepEqual(plain(copied.calls), [], '主窗让位归后端，前端不隐藏');
});

test('图片文件一步继承图片动作；动图、文本文件与多文件按种类给动作', async () => {
    const image = await setup({ref: fileRef, actions: textFileCatalog.file_image.zh});
    image.open();
    await image.settle();
    const menu = image.items();
    assert.ok(!menu.some(item => item.label === '另存为…'), '文件已在磁盘上，不提供另存为');
    assert.equal(menu.find(item => item.label === '保存到剪贴板').shortcut, undefined,
        '文件条目的 Ctrl+C 是“复制文件”');
    assert.equal(menu.find(item => item.label === '复制文件').shortcut, 'Ctrl+C');
    const pin = menu.findIndex(item => item.label === '钉到桌面');
    image.events.get('action')({payload: {actionId: pin, menuId: menu[pin].menuId, generation: menu[pin].generation}});
    await image.settle();
    assert.deepEqual(runArgs(image), {source: {kind: 'clipboard', entry: fileRef}, actionId: 'image.pin'});
    assert.deepEqual(plain(image.calls), [], '主窗让位归后端，前端不隐藏');

    const titles = async key => {
        const h = await setup({ref: fileRef, actions: textFileCatalog[key].zh});
        h.open();
        await h.settle();
        return labels(h.items()).slice(0, textFileCatalog[key].zh.length);
    };
    // 动图仅预览：不提供需要静态解码的图片动作。
    assert.deepEqual(await titles('file_animated'), ['打开', '资源管理器定位', '复制路径', '复制文件']
        .map((title, index) => index < 2 ? `menu.content_target:${title}:C:\\pics\\animation.gif` : title));
    assert.deepEqual(await titles('file_text'), ['打开', '资源管理器定位', '问 AI', '复制路径', '复制文件']
        .map((title, index) => index < 2 ? `menu.content_target:${title}:C:\\notes\\a.md` : title));
    assert.deepEqual(await titles('files'), ['复制路径', '复制文件']);
});

test('文本文件的“问 AI”经 run_content_action 带附件引用打开对话窗', async () => {
    const h = await setup({ref: fileRef, actions: textFileCatalog.file_text.zh});
    await h.choose('问 AI');
    assert.deepEqual(runArgs(h), {source: {kind: 'clipboard', entry: fileRef}, actionId: 'file.ask_ai'});
    assert.deepEqual(plain(h.calls), [], '主窗让位归后端，前端不隐藏');
});

// ── 音频（0.31.2）────────────────────────────────────────────────────────────
// 音频在剪贴板里是文件条目：菜单仍走文件条目的目录会话，只是目录多出转写与发送到 AI 聊天。

const audioCatalog = textFileCatalog.file_audio.zh;

test('音频文件条目的菜单由目录驱动：转写为文字、发送到 AI 聊天各成一组', async () => {
    const h = await setup({ref: fileRef, actions: audioCatalog});
    h.open();
    await h.settle();
    const menu = h.items();
    assert.deepEqual(labels(menu), [
        'menu.content_target:打开:C:\\recordings\\note.wav',
        'menu.content_target:资源管理器定位:C:\\recordings\\note.wav',
        '转写为文字', '发送到 AI 聊天', '复制路径', '复制文件', ...PIN_AND_DELETE]);
    const index = label => menu.findIndex(item => item.label === label);
    for (const [previous, next] of [['资源管理器定位', '转写为文字'], ['转写为文字', '发送到 AI 聊天'], ['发送到 AI 聊天', '复制路径']]) {
        assert.ok(menu.slice(index(previous) + 1, index(next)).some(item => item.separator), `${previous} | ${next}`);
    }
    assert.ok(menu.every(item => item.icon === undefined), '主窗菜单项不带图标');
    assert.deepEqual(plain(h.ipc.find(call => call.command === 'content_actions').args),
        {source: {kind: 'clipboard', entry: fileRef}}, 'IPC 只传文件条目身份');
});

test('转写为文字：点击先给持续提示，转写文本写入剪贴板后由结果提示接替', async () => {
    const editSource = capabilitySource('transcribe_audio');
    const h = await setup({ref: fileRef, actions: audioCatalog,
        outcome: {kind: 'text', text: '  第一句。\n第二句。  ', message: '已转写并复制', edit_source: editSource}});
    await h.choose('转写为文字');
    assert.deepEqual(runArgs(h), {source: {kind: 'clipboard', entry: fileRef}, actionId: 'audio.transcribe'});
    assert.deepEqual(plain(h.ipc.find(call => call.command === 'copy_to_clipboard').args),
        {text: '  第一句。\n第二句。  '}, '写入的是完整转写文本');
    const feedback = h.calls.filter(call => call.id === 'feedback');
    assert.deepEqual(plain(feedback[0]), {id: 'feedback', message: 'content.transcribing', options: {durationMs: 0}},
        '等待引擎与识别期间持续显示');
    assert.equal(feedback.at(-1).message, '已转写并复制：第一句。 第二句。');
    assert.deepEqual(plain(h.calls.find(call => call.id === 'reload').options), {force: true}, '转写文本进入历史后刷新列表');
    feedback.at(-1).options.actions[0].run();
    await h.settle();
    assert.deepEqual(plain(h.calls.find(call => call.id === 'editor').request),
        {body: '  第一句。\n第二句。  ', source: editSource});
    assert.ok(!h.calls.some(call => call.id === 'dismiss'), '结果提示直接接替持续提示');
});

test('重新唤起后，迟到的转写不写剪贴板、不覆盖新任务', async () => {
    const complete = new Map();
    const second = {kind: 'file', id: 'f2'};
    const h = await setup({ref: fileRef, actions: audioCatalog,
        outcome: ({source}) => new Promise(resolve => complete.set(source.entry.id, resolve))});
    await h.choose('转写为文字');
    h.window(8, false);
    h.window(9, true);
    h.refs = [second];
    h.open(second);
    await h.settle();
    const row = h.items().find(item => item.label === '转写为文字');
    const actionId = h.items().findIndex(item => item.label === row.label);
    h.events.get('action')({payload: {actionId, menuId: row.menuId, generation: row.generation}});
    await h.settle();
    const calls = h.calls.length;
    complete.get(fileRef.id)({kind: 'text', message: '已转写并复制', text: '旧结果'});
    await h.settle();
    assert.equal(h.calls.length, calls, '旧动作不结束新的持续提示');
    assert.ok(!h.ipc.some(call => call.command === 'copy_to_clipboard'));

    complete.get(second.id)({kind: 'text', message: '已转写并复制', text: '新结果'});
    await h.settle();
    assert.deepEqual(h.ipc.filter(call => call.command === 'copy_to_clipboard').map(call => call.args.text), ['新结果']);
});

test('让位失败只在本次恢复的主窗提示', async () => {
    for (const [revision, displaysError] of [[9, true], [11, false]]) {
        let reject;
        const h = await setup({outcome: () => new Promise((_, fail) => {reject = fail;})});
        await h.choose('编辑图片');
        h.window(8, false);
        h.window(revision, true);
        reject({code: 'editor_busy', message: '已有编辑任务', detail: {restored_main_revision: 9}});
        await h.settle();
        assert.equal(h.calls.some(call => call.id === 'error' && call.error.code === 'editor_busy'), displaysError);
    }
});

test('识别成功但写入剪贴板失败，保留全文可编辑且只重试写入', async () => {
    const editSource = capabilitySource('ocr_image');
    const text = '第一行\n第二行';
    const writes = [];
    const h = await setup({
        outcome: {kind: 'text', message: '已识别并复制', text, edit_source: editSource},
        overrides: {
            copyToClipboard: async value => {
                writes.push(value);
                if (writes.length === 1) throw new Error('剪贴板被占用');
            },
        },
    });
    await h.choose('识别文字');
    const failure = h.calls.at(-1);
    assert.equal(failure.message, 'content.copy_failed：第一行 第二行');
    assert.equal(failure.options.type, 'error');
    assert.equal(failure.options.durationMs, 0);
    const [edit, retry] = failure.options.actions;
    assert.equal(edit.label, 'menu.edit');
    assert.equal(retry.label, 'content.retry_copy');
    await edit.run();
    assert.deepEqual(plain(h.calls.find(call => call.id === 'editor').request), {body: text, source: editSource});
    await retry.run();
    assert.deepEqual(writes, [text, text]);
    assert.equal(h.ipc.filter(call => call.command === 'run_content_action').length, 1);
    assert.equal(h.calls.at(-1).options.type, 'success');
});

test('转写失败、被取消或没有识别到语音时，持续提示都有收场', async () => {
    const failed = await setup({ref: fileRef, actions: audioCatalog,
        failure: {code: 'unsupported_audio_format', message: '不是受支持的 WAV 音频（需为 PCM 或 32 位浮点采样）', retryable: false}});
    await failed.choose('转写为文字');
    const error = failed.calls.at(-1);
    assert.equal(error.id, 'error');
    assert.equal(error.action, 'audio.transcribe');
    assert.equal(error.error.message, '不是受支持的 WAV 音频（需为 PCM 或 32 位浮点采样）', '后端已按动作给出能据以行动的说明');

    // 取消没有结果提示来接替：显式收场，不留悬挂的“正在转写…”。
    const cancelled = await setup({ref: fileRef, actions: audioCatalog,
        failure: {code: 'cancelled', message: '操作已取消', retryable: false}});
    await cancelled.choose('转写为文字');
    assert.deepEqual(cancelled.calls.map(call => call.id), ['feedback', 'dismiss']);

    const silent = await setup({ref: fileRef, actions: audioCatalog,
        outcome: {kind: 'text', text: ' \n ', message: '已转写并复制', edit_source: capabilitySource('transcribe_audio')}});
    await silent.choose('转写为文字');
    assert.ok(!silent.ipc.some(call => call.command === 'copy_to_clipboard'), '没有识别到语音不写剪贴板');
    assert.deepEqual(plain(silent.calls), [
        {id: 'feedback', message: 'content.transcribing', options: {durationMs: 0}},
        {id: 'feedback', message: 'content.no_text', options: {type: 'info'}},
    ]);
});

test('音频的“发送到 AI 聊天”经 run_content_action 带音频附件打开对话窗', async () => {
    const h = await setup({ref: fileRef, actions: audioCatalog});
    await h.choose('发送到 AI 聊天');
    assert.deepEqual(runArgs(h), {source: {kind: 'clipboard', entry: fileRef}, actionId: 'audio.ask_ai'});
    assert.deepEqual(plain(h.calls), [], '主窗让位归后端，前端不隐藏');
    assert.deepEqual([...new Set(h.ipc.map(call => call.command))].sort(),
        ['content_actions', 'run_content_action', 'show_context_menu'],
        '音频附件引用由后端在执行时签发，前端不再调专用签发命令');
});
