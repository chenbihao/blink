//! 贴图右键菜单的行构建回归（0.31.3）：菜单由内容动作目录驱动 + 本地项，三段式；
//! 随窗口状态变化的文案盖在目录行上；mini 态只留重置缩放与关闭；目录迟到 / 失败
//! 时本地项仍可用。目录行取共享 wire fixture（content-actions-image.json 的 pin
//! 一份，同时由 Rust 序列化测试比对：cargo test -p blink-domain content_action）。
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';

const strip = source => source
    .replace(/^import[\s\S]*?from\s+["'][^"']+["'];\s*/gm, '')
    .replace(/^export /gm, '');
const fixture = JSON.parse(readFileSync(new URL('../shared/fixtures/content-actions-image.json', import.meta.url), 'utf8'));

function load() {
    const context = vm.createContext({
        // 只回 key：断言的是“文案取自哪里”，不是译文本身
        t: (key, values) => key + (values?.message ? ':' + values.message : ''),
    });
    vm.runInContext(strip(readFileSync(new URL('../shared/content-menu.js', import.meta.url), 'utf8')), context);
    vm.runInContext(strip(readFileSync(new URL('./pin-menu.js', import.meta.url), 'utf8')), context);
    // `const` 声明不挂在上下文的全局对象上，按名取出来。
    return vm.runInContext('({pinMenuRows, renderPinMenu, PIN_MENU})', context);
}

const {pinMenuRows, PIN_MENU} = load();
// vm 上下文里建出来的数组 / 对象原型不同，严格深比较前先还原成普通对象
const plain = value => JSON.parse(JSON.stringify(value));
const same = (actual, expected) => assert.deepEqual(plain(actual), plain(expected));
const ids = rows => rows.filter(row => !row.separator).map(row => row.id);
const rowOf = (rows, id) => rows.find(row => row.id === id);

test('贴图菜单由目录驱动：目录行的 id、文案与先后都来自目录，组间分隔', () => {
    const rows = pinMenuRows({actions: fixture.pin.zh});
    same(ids(rows), [
        'pin.edit', 'image.ocr', 'image.translate', 'image.stage_quick_panel', 'image.ask_ai',
        'image.save_to_clipboard', 'image.save_as', 'pin.reset_zoom', 'pin.close',
    ]);
    same(
        rows.map(row => (row.separator ? '|' : row.label)),
        [
            '编辑图片', '|', '识别文字', '翻译图片', '|', '暂存到快捷面板', '问 AI', '|',
            '保存到剪贴板', '另存为…', '|', 'pin.menu.reset_zoom', 'pin.menu.close',
        ],
        '三段式：[目录行按组分隔] │ [管理项]，组内保持目录先后',
    );
    // 换一种语言，目录标题随之切换——贴图窗口不自己存一份文案。
    const english = pinMenuRows({actions: fixture.pin.en});
    assert.equal(rowOf(english, 'image.translate').label, 'Translate Image');
    assert.equal(rowOf(english, 'pin.edit').label, 'Edit Image');
    assert.equal(PIN_MENU.resetZoom, 'pin.reset_zoom');
    assert.equal(PIN_MENU.close, 'pin.close');
});

test('有划选时才出“复制选中文字”，排在目录段之前', () => {
    assert.equal(rowOf(pinMenuRows({actions: fixture.pin.zh}), PIN_MENU.copySelection), undefined);
    const rows = pinMenuRows({actions: fixture.pin.zh, hasSelection: true});
    same(
        rows.slice(0, 3).map(row => row.id ?? '|'),
        ['pin.copy_selection', '|', 'pin.edit'],
    );
});

test('随窗口状态变化的文案盖在对应目录行上，其余行原样', () => {
    const base = pinMenuRows({actions: fixture.pin.zh});
    assert.equal(rowOf(base, 'image.ocr').label, '识别文字');
    assert.equal(rowOf(base, 'image.ocr').disabled, false);
    assert.equal(rowOf(base, 'image.translate').label, '翻译图片');

    // 原文识别层挂着：“识别文字”变“关闭识别”
    const recognized = pinMenuRows({actions: fixture.pin.zh, sourceLayer: true});
    assert.equal(rowOf(recognized, 'image.ocr').label, 'pin.menu.close_ocr');
    assert.equal(rowOf(recognized, 'image.translate').label, '翻译图片');

    // 译文已覆盖原图：“翻译图片”变“还原原图”
    const overlaid = pinMenuRows({actions: fixture.pin.zh, translated: true, sourceLayer: true});
    assert.equal(rowOf(overlaid, 'image.translate').label, 'pin.menu.restore_original');

    // 翻译进行中：两项都不可点
    const translating = pinMenuRows({actions: fixture.pin.zh, translating: true});
    assert.equal(rowOf(translating, 'image.translate').label, 'pin.menu.translating');
    assert.equal(rowOf(translating, 'image.translate').disabled, true);
    assert.equal(rowOf(translating, 'image.ocr').disabled, true);
    assert.equal(rowOf(translating, 'image.ask_ai').disabled, false, "其余动作不受影响");
    const recognizing = pinMenuRows({actions: fixture.pin.zh, recognizing: true});
    assert.equal(rowOf(recognizing, 'image.ocr').disabled, true);
    assert.equal(rowOf(recognizing, 'image.translate').disabled, true);
    assert.equal(rowOf(recognizing, 'image.translate').label, '翻译图片', "识别中不改翻译的文案");
});

test('暂存行在暂存进行中、或图片版本还不可知时不可点', () => {
    const stage = 'image.stage_quick_panel';
    assert.equal(rowOf(pinMenuRows({actions: fixture.pin.zh}), stage).disabled, false);
    assert.equal(rowOf(pinMenuRows({actions: fixture.pin.zh, staging: true}), stage).disabled, true);
    assert.equal(rowOf(pinMenuRows({actions: fixture.pin.zh, versionKnown: false}), stage).disabled, true);
    assert.equal(rowOf(pinMenuRows({actions: fixture.pin.zh, staging: true}), 'pin.edit').disabled, false);
});

test('mini 态只保留重置缩放与关闭，不看目录也不看划选', () => {
    same(pinMenuRows({actions: fixture.pin.zh, mini: true, hasSelection: true}), [
        {id: 'pin.reset_zoom', label: 'pin.menu.reset_zoom', disabled: false},
        {id: 'pin.close', label: 'pin.menu.close', disabled: false},
    ]);
    // 目录还没到、甚至加载失败，mini 态也是这两项
    same(ids(pinMenuRows({mini: true, hasSelection: true})), ['pin.reset_zoom', 'pin.close']);
});

test('目录未到时先出不可点的占位行，加载失败换成失败态——本地项始终可用', () => {
    same(pinMenuRows({}), [
        {id: null, label: 'content.loading', disabled: true},
        {separator: true},
        {id: 'pin.reset_zoom', label: 'pin.menu.reset_zoom', disabled: false},
        {id: 'pin.close', label: 'pin.menu.close', disabled: false},
    ]);
    const failed = pinMenuRows({actions: undefined, failed: true, hasSelection: true});
    same(
        failed.map(row => row.separator ? '|' : `${row.id ?? ''}:${row.label}:${row.disabled}`),
        ['pin.copy_selection:pin.menu.copy_selection:false', '|', ':content.failed:true', '|',
            'pin.reset_zoom:pin.menu.reset_zoom:false', 'pin.close:pin.menu.close:false'],
    );
    // 目录为空（贴图已被回收等）：内容段不出，也不留空分隔线。
    same(ids(pinMenuRows({actions: []})), ['pin.reset_zoom', 'pin.close']);
    assert.equal(pinMenuRows({actions: []}).some(row => row.separator), false);
    // 目录只有一组时不产生分隔线。
    same(
        pinMenuRows({actions: fixture.pin.zh.filter(action => action.group === 'destinations')})
            .map(row => row.separator ? '|' : row.id),
        ['image.stage_quick_panel', 'image.ask_ai', '|', 'pin.reset_zoom', 'pin.close'],
    );
});

test('渲染：动作行是带 data-action 的按钮，占位行不可点且没有动作，分隔线是 .ctx-sep', () => {
    const created = [];
    const menu = {
        children: [],
        replaceChildren(...nodes) {
            this.children = nodes;
        },
    };
    const context = vm.createContext({
        t: key => key,
        document: {
            createElement(tag) {
                const node = {tag, dataset: {}};
                created.push(node);
                return node;
            },
        },
    });
    vm.runInContext(strip(readFileSync(new URL('../shared/content-menu.js', import.meta.url), 'utf8')), context);
    vm.runInContext(strip(readFileSync(new URL('./pin-menu.js', import.meta.url), 'utf8')), context);
    context.rows = pinMenuRows({hasSelection: true});
    context.menu = menu;
    vm.runInContext('renderPinMenu(menu, rows)', context);

    same(menu.children.map(node => node.tag), [
        'button', 'div', 'button', 'div', 'button', 'button',
    ]);
    const [copy, separator, loading, , reset, close] = menu.children;
    assert.equal(copy.dataset.action, 'pin.copy_selection');
    assert.equal(copy.textContent, 'pin.menu.copy_selection');
    assert.equal(copy.type, 'button');
    assert.equal(copy.disabled, false);
    assert.equal(separator.className, 'ctx-sep');
    // 占位行没有动作 id 且禁用：点击分发不会把它当成一个动作。
    assert.equal(loading.dataset.action, undefined);
    assert.equal(loading.disabled, true);
    assert.equal(loading.textContent, 'content.loading');
    assert.equal(reset.dataset.action, 'pin.reset_zoom');
    assert.equal(close.dataset.action, 'pin.close');
});
