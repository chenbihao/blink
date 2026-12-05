//! 0.31.0 内容动作集的主窗接入回归：图片条目右键由后端目录驱动。
//! 菜单内容与 Rust 序列化 wire fixture 共用同一份核对；IPC 只传身份不传字节；
//! 结果策略（handoff / done / text）与竞态（旧代次点击、迟到结果）按约定承接。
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
// 该 fixture 同时由 Rust 测试比对真实序列化 wire（cargo test -p blink-domain content_action）。
const catalog = JSON.parse(readFileSync(new URL('../shared/fixtures/content-actions-image.json', import.meta.url), 'utf8'));
const imageRef = {kind: 'image', id: 'img-1'};
const entryActions = [{kind: 'run', runId: 'copy_clipboard_image', hint: 'menu.copy', runArg: imageRef.id}];

/**
 * @param {object} [options]
 * @param {boolean} [options.inClipboard]
 * @param {Array|Function|Error|undefined} [options.actions] `content_actions` 的返回；缺省为共享 fixture
 * @param {object|Function} [options.outcome] `run_content_action` 的返回（handoff / done / text）
 * @param {object} [options.failure] `run_content_action` 抛出的结构化错误
 * @param {object} [options.overrides] 覆盖注入 contextmenu.js 的依赖
 */
async function setup(options = {}) {
    const {inClipboard = true, failure, overrides = {}} = options;
    const outcome = options.outcome ?? {kind: 'handoff'};
    const actions = 'actions' in options ? options.actions : catalog.zh;
    const events = new Map(), ipc = [], calls = [];
    const clipboardMode = {
        isActive: () => inClipboard, hasSelection: () => true, prepareContextMenu() {},
        getSelectionSnapshot: () => ({refs: [imageRef], keys: [entryModel.refKey(imageRef)], epoch: 3, revision: 7}),
        clearSelection() {}, reloadList: options => calls.push({id: 'reload', options}),
    };
    const context = vm.createContext({
        ...entryModel, clipboardMode,
        EVENTS: {CONTEXT_MENU_ACTION: 'action', CONTEXT_MENU_CLOSED: 'closed', SHOWN: 'shown', HIDDEN: 'hidden'},
        getClipboardPreviewContext: () => null, holdClipboardPreview: () => () => {},
        document: {addEventListener: (name, callback) => events.set(name, callback)},
        listen: (name, callback) => events.set(name, callback),
        getContentActions: source => context.invoke('content_actions', {source}),
        runContentAction: (source, actionId) => context.invoke('run_content_action', {source, actionId}),
        copyToClipboard: async text => context.invoke('copy_to_clipboard', {text}),
        openContentEditor: async request => {calls.push({id: 'editor', request});},
        invoke: async (command, args) => {
            ipc.push({command, args});
            if (command === 'content_actions') {
                if (actions instanceof Error) throw actions;
                return typeof actions === 'function' ? actions() : actions === undefined ? undefined : structuredClone(actions);
            }
            if (command === 'run_content_action') {
                if (failure) throw failure;
                return typeof outcome === 'function' ? outcome(args) : outcome;
            }
        },
        normalizeError: error => error?.code ? error : {code: 'unknown_error', message: String(error), retryable: false},
        runBuiltinAction: async () => calls.push({id: 'run_builtin_action'}),
        t: (key, values) => key + (values?.count ? ':' + values.count : ''), getLang: () => 'zh',
        parseColor: () => null, resultsEl: {contains: () => true}, queryEl: {},
        activateItem: () => calls.push({id: 'activate'}),
        hideWindow: () => calls.push({id: 'hide'}),
        showFeedback: (message, options) => calls.push({id: 'feedback', message, options}),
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
        open() {
            const li = {isConnected: true,
                dataset: {source: 'clipboard', clipboardKind: imageRef.kind, clipboardId: imageRef.id,
                    actions: JSON.stringify(entryActions)},
                closest() {return this;}, querySelector: () => null};
            events.get('contextmenu')({target: li, preventDefault() {}});
        },
        items: () => JSON.parse(vm.runInContext('JSON.stringify(currentItems)', context)),
        menus: () => ipc.filter(call => call.command === 'show_context_menu').map(call => JSON.parse(call.args.items)),
        settle: () => new Promise(resolve => setImmediate(resolve)),
        /** 打开图片条目菜单，等目录回流后点击指定标题的目录项。 */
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

test('目录行按组分隔、保持目录先后，主窗菜单保持纯文本', async () => {
    const h = await setup();
    h.open();
    await h.settle();
    const menu = h.items();
    assert.deepEqual(labels(menu), [...catalog.zh.map(action => action.title),
        'menu.pin_for_days', 'menu.pin_for_days', 'menu.pin_for_days', 'menu.delete'],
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
        {source: {kind: 'clipboard', entry: {kind: 'image', id: 'img-1'}}});
    assert.deepEqual([...new Set(h.ipc.map(call => call.command))].sort(),
        ['content_actions', 'show_context_menu']);
    h.events.get('shown')();
    await h.settle();
    assert.ok(!h.ipc.some(call => call.args?.key === 'app.ai'), '“问 AI”的可用性由后端目录按 AI 开关求值');
});

test('英文目录原样下发：标题不在前端翻译', async () => {
    const h = await setup({actions: catalog.en});
    h.open();
    await h.settle();
    assert.deepEqual(labels(h.items()).slice(0, catalog.en.length), catalog.en.map(action => action.title));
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
    finish(catalog.zh);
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
    finish(catalog.zh);
    await h.settle();
    h.events.get('action')({payload: {actionId: 0, menuId: initial[0].menuId, generation: initial[0].generation}});
    assert.equal(h.ipc.filter(call => call.command === 'run_content_action').length, 0, '旧代次点击不执行新位置的动作');
});

test('点击目录项经 run_content_action 执行；handoff 时主窗让位', async () => {
    const h = await setup();
    h.open();
    await h.settle();
    const menu = h.items();
    const index = menu.findIndex(item => item.label === '问 AI');
    h.events.get('action')({payload: {actionId: index, menuId: menu[index].menuId, generation: menu[index].generation}});
    await h.settle();
    assert.deepEqual(plain(h.ipc.find(call => call.command === 'run_content_action').args),
        {source: {kind: 'clipboard', entry: {kind: 'image', id: 'img-1'}}, actionId: 'image.ask_ai'});
    assert.deepEqual(h.calls.map(call => call.id), ['hide']);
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

test('没有识别到文字：不写剪贴板，给信息提示', async () => {
    const h = await setup({outcome: {kind: 'text', text: ' \n ', message: '已识别文字并复制',
        edit_source: {kind: 'capability_result', capabilityId: 'ocr_image'}}});
    await h.choose('识别文字');
    assert.ok(!h.ipc.some(call => call.command === 'copy_to_clipboard'));
    assert.deepEqual(plain(h.calls), [{id: 'feedback', message: 'content.no_text', options: {type: 'info'}}]);
});

test('写剪贴板失败按复制失败提示，不谎报已复制', async () => {
    const h = await setup({
        outcome: {kind: 'text', text: '文字', message: '已识别文字并复制',
            edit_source: {kind: 'capability_result', capabilityId: 'ocr_image'}},
        overrides: {copyToClipboard: async () => {throw 'clipboard busy';}},
    });
    await h.choose('识别文字');
    assert.deepEqual(plain(h.calls), [{id: 'feedback', message: 'content.copy_failed', options: {type: 'error'}}]);
});

test('目录返回空或异常形态时还原基础菜单；读取失败显示不可点击失败态', async () => {
    for (const actions of [[], undefined, {unexpected: true}]) {
        const h = await setup({actions});
        h.open();
        await h.settle();
        assert.deepEqual(labels(h.items()), ['menu.pin_for_days', 'menu.pin_for_days', 'menu.pin_for_days', 'menu.delete']);
    }
    const failed = await setup({actions: new Error('db down')});    failed.open();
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
    finish(catalog.zh);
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
    assert.deepEqual(plain(rows([])), []);
    assert.deepEqual(plain(rows(null)), []);
});
