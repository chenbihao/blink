//! ctx-menu-catalog 单测（0.31.3）：目录异步回流用真实异步（测试控制的 deferred）
//! 验证票据校验——菜单关闭、被下一次打开取代、或首次排版后菜单已不在时，迟到的
//! 目录一律丢弃，不 render、不重排。 pin.html 侧只断言委托结构，竞态语义钉在这里。
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {fillFromCatalog} from './ctx-menu-catalog.js';

/** 手动 resolve/reject 的 deferred：测试控制目录何时到达。 */
function deferred() {
    let resolve;
    let reject;
    const promise = new Promise((res, rej) => {
        resolve = res;
        reject = rej;
    });
    return {promise, resolve, reject};
}

/** 把 flow 各步的调用按序记录下来：'layout' / ['render', actions, failed] / ['error', e]。 */
function recorder() {
    const calls = [];
    return {
        calls,
        layout: async () => {
            calls.push('layout');
        },
        render: (actions, failed) => {
            calls.push(['render', actions, failed]);
        },
        onError: error => {
            calls.push(['error', error]);
        },
    };
}

test('正常路径：layout → load → render(目录行, false) → layout 原地更新并重排', async () => {
    const rec = recorder();
    const rows = [{id: 'image.ask_ai'}, {id: 'image.save_as'}];
    await fillFromCatalog({
        layout: rec.layout,
        current: () => true,
        load: async () => rows,
        render: rec.render,
        onError: rec.onError,
    });
    assert.deepEqual(rec.calls, [
        'layout',
        ['render', rows, false],
        'layout',
    ]);
});

test('目录在途中菜单被关闭：render 不执行，layout 只排了一次', async () => {
    const rec = recorder();
    const rows = [{id: 'image.ask_ai'}];
    let open = true;
    await fillFromCatalog({
        layout: rec.layout,
        current: () => open,
        load: async () => {
            // load 发起后、目录回来前菜单被关掉（hideCtxMenu 作废票据）
            open = false;
            return rows;
        },
        render: rec.render,
        onError: rec.onError,
    });
    assert.deepEqual(rec.calls, ['layout'], '迟到的目录不 render，也不触发第二次排版');
});

test('被下一次右键取代：旧打开的目录回流被丢弃', async () => {
    const rec = recorder();
    const rows = [{id: 'image.ask_ai'}];
    const gate = deferred();
    let open = true;
    const run = fillFromCatalog({
        layout: rec.layout,
        current: () => open,
        load: () => gate.promise,
        render: rec.render,
        onError: rec.onError,
    });
    // load 在途时用户又右键了一次：新票据取代旧票据，旧回流作废
    open = false;
    gate.resolve(rows);
    await run;
    assert.deepEqual(rec.calls, ['layout'], '旧打开不 render 也不重排');
});

test('load 拒绝：onError 上报原错误，render(undefined, true) 换失败态行，仍重排一次', async () => {
    const rec = recorder();
    const failure = new Error('catalog unreachable');
    await fillFromCatalog({
        layout: rec.layout,
        current: () => true,
        load: async () => {
            throw failure;
        },
        render: rec.render,
        onError: rec.onError,
    });
    assert.deepEqual(rec.calls, [
        'layout',
        ['error', failure],
        ['render', undefined, true],
        'layout',
    ]);
});

test('首次排版后菜单已不在（票据已过期）：load 不再发起', async () => {
    const rec = recorder();
    await fillFromCatalog({
        layout: rec.layout,
        current: () => false,
        load: async () => {
            rec.calls.push('load');
            return [];
        },
        render: rec.render,
        onError: rec.onError,
    });
    assert.deepEqual(rec.calls, ['layout'], 'load 与 render 都不执行');
});
