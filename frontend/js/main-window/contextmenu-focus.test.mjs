import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';

// The menu window keeps the keyboard on the row it was on when a menu is drawn
// again in place — its pending rows have arrived — by the row's key, not by its
// position: the rows behind the placeholder all move down. The source is read
// from the page and run as it is.

const html = readFileSync(new URL('../../contextmenu-popup.html', import.meta.url), 'utf8');
const source = html.slice(html.indexOf('/** 渲染菜单项'), html.indexOf('/** 后端复用窗口时通过 eval'));

// Just enough of a page for `renderMenu`: rows that can be focused and clicked.
const text = new WeakMap();
class Node {
    constructor(tag) {
        this.tagName = tag;
        this.children = [];
        this.parentElement = null;
        this.className = '';
        this.dataset = {};
        this.handlers = {};
        this.classList = {
            add: name => {this.className += ' ' + name;},
            remove: name => {this.className = this.className.split(' ').filter(item => item !== name).join(' ');},
            contains: name => this.className.split(' ').includes(name),
        };
    }
    set textContent(value) { text.set(this, String(value)); }
    get textContent() { return (text.get(this) ?? '') + this.children.map(child => child.textContent).join(''); }
    appendChild(child) { child.parentElement = this; this.children.push(child); }
    setAttribute() {}
    addEventListener(type, listener) { (this.handlers[type] ??= []).push(listener); }
    /** Descendants in document order. */
    all() { return this.children.flatMap(child => [child, ...child.all()]); }
    contains(node) { for (let at = node; at; at = at.parentElement) if (at === this) return true; return false; }
    replaceChildren(...nodes) {
        this.children = [];
        // As on a page: the keyboard cannot stay on a row that is gone.
        if (document.activeElement && !nodes.some(node => node.contains(document.activeElement))) document.activeElement = null;
        nodes.forEach(node => this.appendChild(node));
    }
    focus() { document.activeElement = this; }
    click() { for (const listener of this.handlers.click ?? []) listener(); }
}

const menu = new Node('div');
const document = {
    activeElement: null,
    getElementById: () => menu,
    createElement: tag => new Node(tag),
    createDocumentFragment: () => new Node('#fragment'),
    querySelectorAll: () => menu.all().filter(node => node.classList.contains('context-menu-item') && !node.classList.contains('disabled')),
};
const clicks = [];
const context = vm.createContext({document, console, isClickingItem: false,
    renderIcon: () => new Node('svg'), scheduleHeightFit() {},
    invoke: (command, args) => clicks.push({command, args}),
});
vm.runInContext("let displayedMenuId = ''; let displayedGeneration = null;\n" + source, context);

const row = (label, extra = {}) => ({label, ...extra});
const stamp = (menuId, generation, keyboard = false) => items => items.map(item => item.separator
    ? {separator: true, menuId, generation, keyboard} : {...item, menuId, generation, keyboard});
// A stashed image's menu in the Quick Panel, before and after the catalog arrives.
const before = stamp('quick-panel:1:1', 1, true)([
    row('预览', {key: 'preview'}), row('钉回桌面', {key: 'desktop'}), {separator: true},
    row('正在加载操作…', {disabled: true}), {separator: true}, row('从暂存移除', {key: 'remove', danger: true}),
]);
const after = stamp('quick-panel:1:1', 2, true)([
    row('预览', {key: 'preview'}), row('钉回桌面', {key: 'desktop'}), {separator: true},
    row('编辑图片', {key: 'image.edit'}), {separator: true}, row('识别文字', {key: 'image.ocr'}), {separator: true},
    row('问 AI', {key: 'image.ask_ai'}), row('保存到剪贴板', {key: 'image.save_to_clipboard'}), row('另存为…', {key: 'image.save_as'}),
    {separator: true}, row('从暂存移除', {key: 'remove', danger: true}),
]);
const rowsOf = () => menu.all().filter(node => node.classList.contains('context-menu-item'));
const focused = () => document.activeElement?.textContent ?? null;
/** What Enter does on the row that has the keyboard, as the menu window's own key handling does. */
const enter = () => document.activeElement?.click();

test('drawn again in place, the keyboard stays on the row it was on, wherever that row has moved to', () => {
    context.renderMenu(before);
    assert.equal(focused(), '预览', 'a menu asked for from the keyboard starts on its first row');
    assert.ok(!rowsOf().some(node => node.textContent === '正在加载操作…' && document.activeElement === node),
        'and never on the row that is only waiting');
    rowsOf().at(-1).focus();
    assert.equal(focused(), '从暂存移除');
    // The catalog arrives: six rows are inserted above.
    context.renderMenu(after);
    assert.equal(focused(), '从暂存移除', 'still the row the keyboard was on, though it moved from place 5 to place 12');
    enter();
    // The click names the row as the menu does: by its place among all its lines, separators included.
    assert.deepEqual(JSON.parse(JSON.stringify(clicks.at(-1))), {command: 'context_menu_action',
        args: {actionId: after.findIndex(item => !item.separator && item.label === '从暂存移除'), menuId: 'quick-panel:1:1', generation: 2}});
    // A row that did not move is found just the same.
    rowsOf()[1].focus();
    context.renderMenu(after);
    assert.equal(focused(), '钉回桌面');
});

test('a row that is gone, or rows that carry no key, keep the place they were at', () => {
    context.renderMenu(after);
    rowsOf()[2].focus();
    // Drawn again with that row replaced by one that carries no key.
    context.renderMenu(stamp('quick-panel:1:1', 3, true)(after.map((item, at) => at === 3 ? row('别的动作') : item)));
    assert.equal(focused(), '别的动作', 'without a key to go by, the keyboard keeps its place');
});

test('another menu starts over: where the last one stopped has nothing to do with it', () => {
    context.renderMenu(after);
    rowsOf().at(-1).focus();
    // Asked for from the keyboard: the first row.
    context.renderMenu(stamp('quick-panel:1:2', 1, true)(after));
    assert.equal(focused(), '预览');
    rowsOf()[2].focus();
    // Opened with the mouse: no row takes the keyboard.
    context.renderMenu(stamp('quick-panel:1:3', 1)(after));
    assert.equal(focused(), null, 'the row that had it is gone with its menu');
});
