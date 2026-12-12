import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';
import * as entryModel from './clipboard-entry.js';

const source = readFileSync(new URL('./contextmenu.js', import.meta.url), 'utf8')
    .replace(/^import[\s\S]*?from\s+["'][^"']+["'];\s*/gm, '')
    .replace('import("../shared/tauri.js")', 'Promise.resolve({listen})')
    .replace(/^export /gm, '');
// 0.31.0：图片条目的内容动作经共享适配器取目录 / 执行，与 contextmenu.js 同上下文装载。
const contentMenu = readFileSync(new URL('../shared/content-menu.js', import.meta.url), 'utf8')
    .replace(/^import[\s\S]*?from\s+["'][^"']+["'];\s*/gm, '')
    .replace(/^export /gm, '');
// 这两份 fixture 同时由 Rust 测试比对真实序列化 wire：目录行（标题 / 图标 / 分组 / 目标摘要）的单一来源。
const contentActions = JSON.parse(readFileSync(new URL('../shared/fixtures/content-actions-image.json', import.meta.url), 'utf8'));
const textFileCatalog = JSON.parse(readFileSync(new URL('../shared/fixtures/content-actions-text-file.json', import.meta.url), 'utf8'));
/** 未指定目录时按条目类型取共享 fixture（普通文本 / 普通文件）。 */
const catalogByKind = {
    image: contentActions.zh, text: textFileCatalog.text_plain.zh, file: textFileCatalog.file_other.zh,
};

async function setup(initialRefs, overrides = {}) {
    let refs = initialRefs, revision = 1;
    const events = new Map(), ipc = [], calls = [], prepared = [], holds = [], releases = [];
    // 内容动作目录与执行结果：缺省按条目类型取共享 fixture、handoff 收尾，测试可覆盖。
    const content = {outcome: {kind: 'handoff'}};
    const clipboardMode = {
        isActive: () => true, hasSelection: () => refs.length > 0, prepareContextMenu(li) {prepared.push(li);},
        getSelectionSnapshot: () => ({refs: refs.map(ref => ({...ref})), keys: refs.map(entryModel.refKey), epoch: 1, revision}),
        clearSelection: task => calls.push({id: 'clear', task}),
        reloadList: options => calls.push({id: 'reload', options}),
    };
    for (const [name, id] of Object.entries({batchCopy: 'copy', batchPaste: 'paste', batchEdit: 'edit', batchSticky: 'sticky', batchDelete: 'delete', batchPin: 'pin'})) {
        clipboardMode[name] = task => calls.push({id, task});
    }
    const context = vm.createContext({
        ...entryModel, clipboardMode, EVENTS: {CONTEXT_MENU_ACTION: 'action', CONTEXT_MENU_CLOSED: 'closed', SHOWN: 'shown', HIDDEN: 'hidden'},
        getClipboardPreviewContext: target => target.previewContext ?? null,
        holdClipboardPreview: context => {holds.push(context); return () => releases.push(context);},
        document: {addEventListener: (name, callback) => events.set(name, callback)},
        listen: (name, callback) => events.set(name, callback),
        // api.js 的两个封装：走同一份 invoke 记录（含测试覆盖的 invoke）。
        getContentActions: source => context.invoke('content_actions', {source}),
        runContentAction: (source, actionId) => context.invoke('run_content_action', {source, actionId}),
        recordClipboardHit: () => Promise.resolve(),
        invoke: async (command, args) => {
            ipc.push({command, args});
            if (command === 'content_actions') {
                const catalog = content.actions ?? catalogByKind[args.source.entry.kind];
                if (catalog instanceof Error) throw catalog;
                return structuredClone(catalog);
            }
            if (command === 'run_content_action') {
                if (content.outcome instanceof Error) throw content.outcome;
                return typeof content.outcome === 'function' ? content.outcome(args) : content.outcome;
            }
        },
        normalizeError: error => error?.code ? error : {code: 'unknown_error', message: String(error), retryable: false},
        copyToClipboard: async text => calls.push({id: 'copy_text', text}),
        openContentEditor: async request => calls.push({id: 'editor', request}),
        t: (key, values) => key + (values?.count ? ':' + values.count : ''),
        getLang: () => 'zh', parseColor: () => null, resultsEl: {contains: () => true}, queryEl: {},
        activateItem: data => calls.push({id: 'activate', data}),
        hideWindow: () => calls.push({id: 'hide'}),
        showFeedback: (message, options) => calls.push({id: 'feedback', message, options}),
        showActionError: (action, error) => calls.push({id: 'error', action, error}),
        console, Promise, Math, Date, JSON, setTimeout, clearTimeout,
        ...overrides,
    });
    vm.runInContext(contentMenu, context);
    vm.runInContext(source, context); context.init(); await Promise.resolve();
    return {
        calls, events, ipc, clipboardMode, prepared, holds, releases, content,
        set refs(value) {refs = value; revision++;},
        open(actions = [], name = '', connected = false) {
            const ref = refs[0];
            const li = {isConnected: connected,
                dataset: {source: 'clipboard', clipboardKind: ref.kind, clipboardId: ref.id, actions: JSON.stringify(actions)},
                closest() {return this;}, querySelector: selector => selector === '.item-name' ? {textContent: name} : null};
            events.get('contextmenu')({target: li, preventDefault() {}});
            return JSON.parse(vm.runInContext('JSON.stringify(currentItems)', context));
        },
        /** 等异步派生（目录 / 智能操作）回流后取当前菜单。 */
        async settled() {
            await new Promise(resolve => setImmediate(resolve));
            return JSON.parse(vm.runInContext('JSON.stringify(currentItems)', context));
        },
        openPreview(ref, actions, selectedText = '', isCurrent = () => true) {
            const li = {isConnected: true,
                dataset: {source: 'clipboard', clipboardKind: ref.kind, clipboardId: ref.id, actions: JSON.stringify(actions)},
                querySelector: () => null};
            const target = {previewContext: {anchor: li, selectedText, isCurrent}, closest: () => null};
            events.get('contextmenu')({target, preventDefault() {}});
            return JSON.parse(vm.runInContext('JSON.stringify(currentItems)', context));
        },
    };
}

test('文件条目不再按文件名猜测图片动作：是否继承由后端目录决定', async () => {
    const h = await setup([{kind: 'file', id: 'image-file'}]);
    // 后端读文件头后下发的目录（GIF / 多文件不会给出图片动作）。
    h.content.actions = textFileCatalog.file_image.zh;
    for (const name of ['picture.png', 'animation.gif', 'document.pdf', 'photo.png +1']) {
        h.open([], name, true);
        const menu = await h.settled();
        assert.ok(menu.some(item => item.label === '编辑图片'), name);
        assert.ok(!menu.some(item => ['menu.saveAsImage', 'menu.saveAsImageAndPin', 'menu.saveAsImageAndEdit',
            'menu.copyFilePaths', '另存为…'].includes(item.label)), name, '两段式入口与手写的文件操作不再出现');
    }
});

test('错误行与悬浮全文的右键菜单复制完整快照，列表刷新不改变复制内容', async () => {
    const copied = [];
    const h = await setup([], {copyToClipboard:async text => copied.push(text)});
    const text = '插件返回错误 (invalid_arguments): ' + '很长的错误内容\n'.repeat(80);
    for (const popup of [false,true]) {
        const li = {dataset:{isError:'true',errorText:text,actions:'[]'},querySelector:()=>null};
        const preview = {dataset:{errorText:text}};
        const target = {closest:selector => selector === 'li' && !popup ? li
            : selector === '.clipboard-text-preview' && popup ? preview : null};
        h.events.get('contextmenu')({target,preventDefault() {}});
        const menu = JSON.parse(h.ipc.filter(call => call.command === 'show_context_menu').at(-1).args.items);
        assert.equal(menu.length,1);
        assert.equal(menu[0].label,'menu.copyError');
        li.dataset.errorText = 'new error';
        preview.dataset.errorText = '';
        h.events.get('action')({payload:{actionId:0,menuId:menu[0].menuId}});
        await Promise.resolve();
        assert.equal(copied.at(-1),text);
    }
});

test('旧菜单回调不会按新菜单的相同数组下标执行', async () => {
    const h = await setup([{kind: 'text', id: 'a'}, {kind: 'image', id: 'b'}]);
    const old = h.open();
    h.refs = [{kind: 'image', id: 'new'}];
    h.open();
    const latest = await h.settled();
    h.events.get('action')({payload: {actionId: 0, menuId: old[0].menuId}});
    assert.equal(h.calls.length, 0);
    const index = latest.findIndex(item => item.label === 'menu.delete');
    h.events.get('action')({payload: {actionId: index, menuId: latest[index].menuId, generation: latest[index].generation}});
    assert.equal(h.calls[0].id, 'delete');
    assert.deepEqual(JSON.parse(JSON.stringify(h.calls[0].task.refs)), [{kind: 'image', id: 'new'}]);
    h.events.get('action')({payload: {actionId: index, menuId: latest[index].menuId, generation: latest[index].generation}});
    assert.equal(h.calls.length, 1, '同一次菜单选择只消费一次');
});
test('菜单文案计数与执行快照来自同一组目标', async () => {
    const h = await setup([{kind: 'text', id: 'a'}, {kind: 'image', id: 'b'}]);
    const menu = h.open();
    assert.equal(menu[0].label, 'menu.selection_copy:1');
    assert.equal(menu[0].shortcut, '');
    h.refs = [{kind: 'text', id: 'different'}];
    h.events.get('action')({payload: {actionId: 0, menuId: menu[0].menuId}});
    assert.deepEqual(JSON.parse(JSON.stringify(h.calls[0].task.refs)), [{kind: 'text', id: 'a'}]);
});
test('混选菜单固定先文本后图片，删除全部置后，点击顺序不改变菜单及目标', async () => {
    const refs = [{kind: 'image', id: 'i1'}, {kind: 'text', id: 't1'},
        {kind: 'image', id: 'i2'}, {kind: 'text', id: 't2'}];
    for (const order of [refs, refs.slice().reverse()]) {
        const h = await setup(order);
        const menu = h.open();
        assert.deepEqual(menu.filter(item => !item.separator).map(item => item.label), [
            'menu.selection_copy:2', 'menu.selection_paste:2', 'menu.selection_edit:2',
            'menu.selection_sticky:2', 'menu.selection_pin:2',
            'menu.delete_scope_text:2', 'menu.delete_scope_image:2', 'menu.delete_scope_all:4',
            'menu.deselect',
        ]);
        for (const scope of ['text', 'image', 'all']) {
            const latest = h.open();
            const actionId = latest.findIndex(item => item.label?.startsWith('menu.delete_scope_' + scope + ':'));
            h.events.get('action')({payload: {actionId, menuId: latest[actionId].menuId}});
            const call = h.calls.at(-1);
            assert.equal(call.id, 'delete');
            assert.deepEqual(JSON.parse(JSON.stringify(call.task.refs)),
                scope === 'all' ? order : order.filter(ref => ref.kind === scope));
        }
    }
});
test('主窗隐藏后已展示的菜单回调失效', async () => {
    const h = await setup([{kind: 'text', id: 'a'}, {kind: 'image', id: 'b'}]);
    const menu = h.open(); h.events.get('hidden')();
    h.events.get('action')({payload: {actionId: 0, menuId: menu[0].menuId}});
    assert.equal(h.calls.length, 0);
});

test('文本的复制由目录下发并标注 Ctrl+C；图片的“保存到剪贴板”由内容动作目录提供', async () => {
    const text = await setup([{kind: 'text', id: 'a'}]);
    text.open([{kind: 'copy', hint: 'menu.copy'}], '', true);
    const textMenu = await text.settled();
    assert.ok(!textMenu.some(item => item.label === 'menu.copy'), '条目自带的复制不与目录项重复出项');
    assert.equal(textMenu.find(item => item.label === '复制').shortcut, 'Ctrl+C');
    assert.deepEqual(JSON.parse(JSON.stringify(text.ipc.find(call => call.command === 'content_actions').args)),
        {source: {kind: 'clipboard', entry: {kind: 'text', id: 'a'}}});

    // 图片：条目自带的复制动作不再出项，改由目录下发的“保存到剪贴板”承担——
    // 剪贴板模式标注 Ctrl+C（与键盘同一语义），经 run_content_action 执行。
    const image = await setup([{kind: 'image', id: 'b'}]);
    image.content.outcome = {kind: 'done', message: '已保存到剪贴板'};
    image.open([{kind: 'run', runId: 'copy_clipboard_image', hint: 'menu.copy', runArg: 'b'}], '', true);
    const menu = await image.settled();
    assert.ok(!menu.some(item => item.label === 'menu.copy'), '不与目录项重复出项');
    const save = menu.findIndex(item => item.label === '保存到剪贴板');
    assert.equal(menu[save].shortcut, 'Ctrl+C');
    assert.deepEqual(JSON.parse(JSON.stringify(image.ipc.find(call => call.command === 'content_actions').args)),
        {source: {kind: 'clipboard', entry: {kind: 'image', id: 'b'}}});
    image.events.get('action')({payload: {actionId: save, menuId: menu[save].menuId, generation: menu[save].generation}});
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(JSON.parse(JSON.stringify(image.ipc.find(call => call.command === 'run_content_action').args)),
        {source: {kind: 'clipboard', entry: {kind: 'image', id: 'b'}}, actionId: 'image.save_to_clipboard'});
    // done：后端下发的提示 + 刷新置顶后的列表；主窗不隐藏。
    assert.deepEqual(JSON.parse(JSON.stringify(image.calls)),
        [{id: 'feedback', message: '已保存到剪贴板', options: {type: 'success'}}, {id: 'reload', options: {force: true}}]);

    image.clipboardMode.isActive = () => false;
    image.open([{kind: 'run', runId: 'copy_clipboard_image', hint: 'menu.copy', runArg: 'b'}], '', true);
    const plain = await image.settled();
    assert.equal(plain.find(item => item.label === '保存到剪贴板').shortcut, undefined,
        '普通搜索中 Ctrl+C 仍用于输入框原生复制');
});

test('未声明操作的新类型单选只提供取消选择，不猜测删除能力', async () => {
    const h = await setup([{kind: 'audio', id: 'future'}]);
    const menu = h.open();
    assert.equal(menu.length, 1);
    assert.equal(menu[0].label, 'menu.deselect');
});

test('旧图片编辑完成不会隐藏后来的选择', async () => {
    let finish;
    const h = await setup([{kind: 'image', id: 'old'}]);
    h.content.outcome = () => new Promise(resolve => {finish = resolve;});
    h.open([], '', true);
    const menu = await h.settled();
    const index = menu.findIndex(item => item.label === '编辑图片');
    h.events.get('action')({payload: {actionId: index, menuId: menu[index].menuId, generation: menu[index].generation}});
    h.refs = [{kind: 'text', id: 'new'}];
    finish({kind: 'handoff'});
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(h.calls.length, 0);
});

test('预览上的让位只看条目与选择：浮层点击后关闭不阻止隐藏，选择已变仍阻止', async () => {
    // 点击后预览面板必然收起（150ms 后 isCurrent 变 false），而 run_content_action 迟于它返回；
    // 让位不能因为浮层已关而不隐藏主窗。
    let finish, current = true;
    const h = await setup([imageRef]);
    h.content.outcome = () => new Promise(resolve => {finish = resolve;});
    h.openPreview(imageRef, imageActions, '', () => current);
    const menu = await h.settled();
    choose(h, menu, '编辑图片');
    current = false;
    finish({kind: 'handoff'});
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(h.calls.map(call => call.id), ['hide'], '浮层关闭后让位仍隐藏主窗');

    // 负例：执行期间选择快照变化，不隐藏后来的内容。
    let finish2;
    const movedOn = await setup([imageRef]);
    movedOn.content.outcome = () => new Promise(resolve => {finish2 = resolve;});
    movedOn.openPreview(imageRef, imageActions, '', () => true);
    const movedMenu = await movedOn.settled();
    choose(movedOn, movedMenu, '编辑图片');
    movedOn.refs = [{kind: 'image', id: 'other'}];
    finish2({kind: 'handoff'});
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(movedOn.calls, [], '执行期间选择已变，不隐藏后来的内容');
});

const textActions = [
    {kind: 'copy', hint: 'menu.copy', hitId: 'preview-text'},
    {kind: 'run', runId: 'edit_text_item', hint: 'menu.edit', runArg: {originRef: 'preview-text'}},
    {kind: 'run', runId: 'pin_text_item', hint: 'menu.sticky', runArg: {originRef: 'preview-text'}},
];
const textRef = {kind: 'text', id: 'preview-text'};
const imageRef = {kind: 'image', id: 'preview-image'};
const imageActions = [{kind: 'run', runId: 'copy_clipboard_image', hint: 'menu.copy', runArg: imageRef.id}];
const choose = (h, menu, label) => {
    const index = menu.findIndex(item => item.label === label);
    assert.ok(index >= 0, 'menu contains ' + label);
    h.events.get('action')({payload: {actionId: index, menuId: menu[index].menuId, generation: menu[index].generation}});
};

test('文本预览复用单项菜单，选区只覆盖复制且不接管列表多选', async () => {
    const copied = [];
    const h = await setup([{kind: 'text', id: 'other'}, imageRef], {copyToClipboard: async text => copied.push(text)});
    const menu = h.openPreview(textRef, textActions, '所选片段\n');
    // 预览右键按所属单项处理：顶部是目录占位（编辑 / 翻译 / 便签 / 问 AI / 复制由目录
    // 下发）；“复制选中文本”只涉及选中片段，留在随即可用的基础菜单里。
    assert.deepEqual(menu.filter(item => !item.separator).map(item => item.label),
        ['content.loading', 'menu.copySelection',
            'menu.pin_for_days', 'menu.pin_for_days', 'menu.pin_for_days', 'menu.delete']);
    assert.equal(menu[0].disabled, true, 'loading 项不可点击');
    assert.equal(menu.find(item => item.label === 'menu.copySelection').shortcut, 'Ctrl+C');
    assert.equal(h.prepared.length, 0, 'preview does not mutate the list selection');
    h.holds[0].selectedText = 'changed selection';
    choose(h, menu, 'menu.copySelection');
    await Promise.resolve();
    assert.deepEqual(copied, ['所选片段\n'], 'copy uses the original selection snapshot');
    assert.equal(h.calls.length, 0, 'does not activate or copy the whole entry');
    h.openPreview(textRef, textActions, '所选片段');
    const settled = await h.settled();
    assert.deepEqual(settled.filter(item => !item.separator).map(item => item.label).slice(0, 6),
        ['编辑', '翻译', '钉为便签', '问 AI', '复制', 'menu.copySelection']);
    for (const label of ['编辑', '钉为便签', 'menu.delete']) {
        // 每次点击都会消费当前菜单：逐项重新打开。
        h.openPreview(textRef, textActions, '所选片段');
        choose(h, await h.settled(), label);
        const call = h.calls.at(-1);
        if (label === 'menu.delete') {
            assert.equal(call.id, 'delete');
            assert.deepEqual(JSON.parse(JSON.stringify(call.task.refs)), [textRef]);
        } else {
            // 编辑 / 便签作用于整条内容：经目录执行，句柄是所属条目而不是选中的片段。
            const run = h.ipc.filter(call => call.command === 'run_content_action').at(-1).args;
            assert.deepEqual(JSON.parse(JSON.stringify(run.source)), {kind: 'clipboard', entry: textRef});
            assert.equal(run.actionId, label === '编辑' ? 'text.edit' : 'text.sticky');
        }
    }
    // 没有选区时不出“复制选中文本”，整条复制由目录的“复制”承担。
    h.openPreview(textRef, textActions);
    assert.ok(!(await h.settled()).some(item => item.label === 'menu.copySelection'));
    h.clipboardMode.isActive = () => false;
    assert.equal(h.openPreview(textRef, textActions, 'selection').find(item => item.label === 'menu.copySelection').shortcut,
        'Ctrl+C', 'preview text selection retains native copy in ordinary search');
});

test('图片预览的内容动作与删除均使用原图单项身份', async () => {
    const h = await setup([textRef, {kind: 'image', id: 'other'}]);
    // 目录行（标题来自共享 fixture）在前，其后是置顶档位与删除。
    for (const label of [...contentActions.zh.map(action => action.title), 'menu.delete']) {
        h.openPreview(imageRef, imageActions);
        const menu = await h.settled();
        const index = menu.findIndex(item => item.label === label);
        assert.ok(index >= 0, 'menu contains ' + label);
        h.events.get('action')({payload: {actionId: index, menuId: menu[index].menuId, generation: menu[index].generation}});
        await new Promise(resolve => setImmediate(resolve));
        const call = h.calls.at(-1);
        if (label === 'menu.delete') {
            assert.equal(call.id, 'delete');
            assert.deepEqual(JSON.parse(JSON.stringify(call.task.refs)), [imageRef]);
        } else {
            const run = h.ipc.filter(call => call.command === 'run_content_action').at(-1).args;
            assert.deepEqual(JSON.parse(JSON.stringify(run.source)), {kind: 'clipboard', entry: imageRef});
            assert.equal(run.actionId, contentActions.zh.find(action => action.title === label).id);
        }
    }
    assert.equal(h.prepared.length, 0);
});

test('预览菜单取消、失败与过期回调正确释放对应会话', async () => {
    const h = await setup([textRef, imageRef]);
    const old = h.openPreview(textRef, textActions);
    const latest = h.openPreview(imageRef, imageActions);
    assert.equal(h.releases.length, 1);
    h.events.get('closed')({payload: {menuId: old[0].menuId}});
    assert.equal(h.releases.length, 1, 'late dismissal must not release the new preview');
    h.events.get('closed')({payload: {menuId: latest[0].menuId}});
    assert.equal(h.releases.length, 2);
    choose(h, latest, 'menu.delete');
    assert.equal(h.calls.length, 0, 'dismissed menus cannot execute stale actions');

    let current = true;
    const stale = h.openPreview(textRef, textActions, '', () => current);
    current = false;
    choose(h, stale, 'menu.delete');
    assert.equal(h.calls.length, 0, 'a cleared or replaced preview cannot execute its menu');

    const failed = await setup([textRef], {
        invoke: async command => {if (command === 'show_context_menu') throw new Error('test popup failure');},
        console: {error() {}},
    });
    failed.events.get('contextmenu')({preventDefault() {}, target: {
        closest: () => null, previewContext: {anchor: {
            isConnected: true,
            dataset: {clipboardKind: 'text', clipboardId: textRef.id, actions: JSON.stringify(textActions)},
            querySelector: () => null,
        }, selectedText: '', isCurrent: () => true},
    }});
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(failed.releases.length, 1, 'popup failure must not leave the hover permanently held');
});

test('菜单存在时 Esc 只关闭菜单并释放预览', async () => {
    const h = await setup([textRef]);
    h.openPreview(textRef, textActions);
    let stopped = false, prevented = false;
    h.events.get('keydown')({key: 'Escape', preventDefault() {prevented = true;}, stopPropagation() {stopped = true;}});
    assert.equal(stopped && prevented, true);
    assert.equal(h.releases.length, 1);
    assert.equal(h.calls.length, 0);
});


test('原平铺菜单只提供置顶 1/3/7 天，按正确小时数提交', async () => {
    const pinned = [];
    const h = await setup([textRef], {pinClipboardEntries: async (...args) => pinned.push(args), queryEl: {focus() {}}});
    h.clipboardMode.isActive = () => false;
    for (const [index, hours] of [24, 72, 168].entries()) {
        const menu = h.open();
        const choices = menu.map((item, actionId) => ({...item, actionId})).filter(item => item.label === 'menu.pin_for_days');
        assert.equal(choices.length, 3);
        assert.equal(menu.some(item => item.children), false);
        const choice = choices[index];
        h.events.get('action')({payload: {actionId: choice.actionId, menuId: choice.menuId, generation: choice.generation}});
        await Promise.resolve();
        assert.equal(pinned.at(-1)[2], hours);
        assert.deepEqual(pinned.at(-1)[1][0], textRef);
    }
});
