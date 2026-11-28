import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';

const html = readFileSync(new URL('../../contextmenu-popup.html', import.meta.url), 'utf8');
const source = html.slice(html.indexOf('/** 应用主题'), html.indexOf('let isClickingItem'));

function setup() {
    const vars = {}, attrs = {};
    const documentElement = {
        style: {setProperty(name, value) { vars[name] = value; }},
        setAttribute(name, value) { attrs[name] = value; },
        removeAttribute(name) { delete attrs[name]; },
    };
    const context = vm.createContext({document: {documentElement}, window: {}});
    vm.runInContext(source, context);
    return {vars, attrs, context};
}

test('磨砂生效时按后端下发的窗口透明度绘制底色', () => {
    const {vars, context} = setup();
    for (const opacity of [0.6, '0.6', 0.2, '0.85']) {
        context.applyGlassOpacity(opacity);
        assert.equal(vars['--glass-opacity'], Number(opacity));
    }
});

test('磨砂关闭、实色窗口或参数缺失时保持不透明，不会整块透明', () => {
    const {vars, context} = setup();
    // null 来自 URL 未带 glass 参数：Number(null) 是 0，必须挡住。
    for (const opacity of [1, '1', null, undefined, '', 0, '0', NaN, 'abc', -1, 1.5]) {
        context.applyGlassOpacity(opacity);
        assert.equal(vars['--glass-opacity'], 1, String(opacity));
    }
});

test('重绘入口先应用主题与透明度，再渲染条目；未下发透明度时保持不透明', () => {
    const {vars, attrs, context} = setup();
    const order = [];
    context.renderMenu = items => order.push(items);
    context.window.__renderContextMenu([{label: 'a'}], 'light', 0.7);
    assert.equal(attrs['data-theme'], 'light');
    assert.equal(vars['--glass-opacity'], 0.7);
    assert.deepEqual(order, [[{label: 'a'}]]);

    context.window.__renderContextMenu([], 'dark');
    assert.equal(attrs['data-theme'], undefined);
    assert.equal(vars['--glass-opacity'], 1);
    assert.deepEqual(order[1], []);
});
