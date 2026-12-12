//! CONTENT_ACTION 的漂移守卫（0.31）：前端按 id 分派 / 叠状态的目录条目 id 集中在
//! shared/content-menu.js，不在各窗口各写一份字面量。两份守卫：
//! 1. 常量的每个值都存在于 wire fixture——fixture 由 Rust 序列化测试比对真实目录
//!    （cargo test -p blink-domain content_action），这里接力守住 JS ↔ 后端不漂移；
//! 2. 贴图窗口的分派点（pin.html / pin-menu.js）不再出现裸 id 字面量。
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';

// content-menu.js 依赖 Tauri 桥（api.js / i18n / tauri），node 下不能直接 import，
// 与 pin-menu.test.mjs 同法：剥掉 import 行放进 vm 上下文求值。
const strip = source => source
    .replace(/^import[\s\S]*?from\s+["'][^"']+["'];\s*/gm, '')
    .replace(/^export /gm, '');

function loadContentAction() {
    const context = vm.createContext({});
    vm.runInContext(strip(readFileSync(new URL('./content-menu.js', import.meta.url), 'utf8')), context);
    // `const` 声明不挂在上下文的全局对象上，按名取出来。
    return vm.runInContext('({CONTENT_ACTION})', context);
}

const {CONTENT_ACTION} = loadContentAction();

/** 收集 fixture 里所有目录行的 id：zh / en 两份语言、main / panel / pin 各 surface 全算。 */
function catalogIds(fixture) {
    const ids = new Set();
    const walk = node => {
        if (Array.isArray(node)) return node.forEach(walk);
        if (node && typeof node === 'object') {
            if (typeof node.id === 'string') ids.add(node.id);
            Object.values(node).forEach(walk);
        }
    };
    walk(fixture);
    return ids;
}

const fixtures = ['content-actions-image.json', 'content-actions-text-file.json']
    .map(name => JSON.parse(readFileSync(new URL(`./fixtures/${name}`, import.meta.url), 'utf8')));

test('CONTENT_ACTION 的每个 id 都在后端 wire fixture 里（JS ↔ 后端漂移守卫）', () => {
    const ids = new Set();
    for (const fixture of fixtures) for (const id of catalogIds(fixture)) ids.add(id);
    for (const [key, id] of Object.entries(CONTENT_ACTION)) {
        assert.ok(ids.has(id), `目录 fixture 缺少 ${key} = ${id}：后端目录或 fixture 已变，前端常量要跟着对`);
    }
});

test('常量是冻结的字符串表', () => {
    assert.equal(Object.isFrozen(CONTENT_ACTION), true);
    for (const id of Object.values(CONTENT_ACTION)) {
        assert.equal(typeof id, 'string');
        assert.notEqual(id, '');
    }
});

test('贴图分派点不再各写 id 字面量：pin.html 与 pin-menu.js 只引 CONTENT_ACTION', () => {
    for (const [name, source] of [
        ['pin.html', readFileSync(new URL('../../pin.html', import.meta.url), 'utf8')],
        ['pin-menu.js', readFileSync(new URL('../pin/pin-menu.js', import.meta.url), 'utf8')],
    ]) {
        for (const id of ['image.ocr', 'image.translate', 'image.stage_quick_panel', 'pin.edit']) {
            assert.doesNotMatch(source, new RegExp(`["']${id.replaceAll('.', '\\.')}["']`),
                `${name} 不得再写字面量 "${id}"，改引 CONTENT_ACTION`);
        }
    }
});
