import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';
import {createConfigRefresher} from '../shared/config-sync.js';

const load = name => readFileSync(new URL(name, import.meta.url), 'utf8')
    .replace(/^import[\s\S]*?from\s+["'][^"']+["'];\s*/gm, '').replace(/^export /gm, '');
const page = readFileSync(new URL('../../index.html', import.meta.url), 'utf8');
const startupScript = page.match(/<script>\s*([\s\S]*?__BLINK_WINDOW_OPACITY__[\s\S]*?)<\/script>/);
assert.ok(startupScript && startupScript.index < page.indexOf('href="css/entries/main.css"'));
const flush = async () => { for (let i = 0; i < 8; i++) await Promise.resolve(); };

function setup(startupOpacity) {
    const listeners = new Map();
    const calls = {enter: 0, reset: 0, search: 0, focus: 0, configs: []};
    const reads = [];
    const styles = new Map();
    let active = false, resolveSnapshot;
    const snapshot = new Promise(resolve => { resolveSnapshot = resolve; });
    const noop = () => {};
    const node = () => ({value: '', offsetHeight: 100, style: {}, addEventListener: noop, focus: () => calls.focus++});
    const context = vm.createContext({
        listNavigation: {reset: noop, refreshFromConfigData: cfg => calls.configs.push(cfg.wheel_mode)},
        appEl: node(), queryEl: node(), aiQueryEl: node(), console,
        EVENTS: new Proxy({}, {get: (_, key) => key}),
        listen: (name, callback) => { listeners.set(name, callback); return Promise.resolve(noop); },
        invoke: name => name === 'get_main_window_layout_state' ? snapshot : new Promise((resolve, reject) => reads.push({resolve, reject})),
        createConfigRefresher,
        applyThemeFromConfigData: noop, applyI18nFromConfigData: noop,
        window: {__BLINK_WINDOW_OPACITY__: startupOpacity},
        autosuggestConfig: {refreshFromConfigData: noop},
        chord: {refreshFromConfigData: () => Promise.resolve()},
        resetSuggestionSession: () => Promise.resolve(),
        resizeWindow: () => Promise.resolve(), requestAnimationFrame: () => 1, cancelAnimationFrame: noop,
        document: {
            addEventListener: noop,
            documentElement: {
                style: {setProperty: (key, value) => styles.set(key, value)},
            },
        },
        clipboardMode: {
            enter: () => { if (!active) { active = true; calls.enter++; } },
            reset: () => { if (active) { active = false; calls.reset++; } },
            isActive: () => active,
        },
        inputState: {inChordStandby: () => false, forceClearReadOnly: noop, onShown: noop, reevaluate: noop},
        aiMode: {isActive: () => false}, cmdMode: {reset: noop},
        ghost: {unfreeze: noop}, dictation: {resetOnShown: noop},
        search: {reset: noop, fetchContextSuggestions: () => calls.search++},
        results: {clear: noop, refreshMaxResultsFromConfigData: noop},
    });
    vm.runInContext(startupScript[1], context);
    vm.runInContext(load('./window-size.js') + '\n' + load('./lifecycle.js'), context);
    context.init();
    return {calls, reads, styles, resolveSnapshot, emit: (name, payload) => listeners.get(name)({payload})};
}

{
    const h = setup();
    h.resolveSnapshot({revision: 1, visible: true, clipboard: true});
    await flush();
    assert.equal(h.calls.enter, 1, '初次 SHOWN 丢失时从快照恢复剪贴板模式');
    assert.equal(h.calls.search, 0, '快照恢复不启动普通上下文搜索');
}

{
    const h = setup();
    h.emit('SHOWN', {revision: 3, clipboard: true});
    h.resolveSnapshot({revision: 1, visible: false, clipboard: false});
    await flush();
    assert.equal(h.calls.reset, 0, '迟到初始化快照不清理新会话');
    h.emit('HIDDEN', {revision: 4});
    h.emit('SHOWN', {revision: 5, clipboard: true});
    h.emit('HIDDEN', {revision: 4});
    h.emit('SHOWN', {revision: 3, clipboard: false});
    assert.equal(h.calls.enter, 2);
    assert.equal(h.calls.reset, 1, '旧 HIDDEN/SHOWN 不清理后来唤起的列表');
}

{
    const h = setup();
    h.emit('SHOWN', {revision: 1, clipboard: false});
    assert.equal(h.calls.search, 1);
    h.emit('CHORD_ENTER_MODE', {revision: 1, mode: 'clipboard', preserveQuery: true});
    assert.equal(h.calls.enter, 1, '可见窗口无需再次 SHOWN 即可切换模式');
    assert.equal(h.calls.search, 1, '切模式不重复启动普通搜索');
    h.emit('HIDDEN', {revision: 2});
    h.emit('CHORD_ENTER_MODE', {revision: 1, mode: 'clipboard'});
    assert.equal(h.calls.enter, 1, '旧会话模式事件不能重新激活剪贴板');
}

{
    const h = setup(0.55);
    assert.equal(h.styles.get('--glass-opacity'), 0.55, '首帧直接使用原生启动快照');
    await flush();
    assert.equal(h.reads.length, 1, '先订阅配置广播，再做启动读取');
    h.emit('SHOWN', {revision: 1, clipboard: true});
    h.emit('CONFIG_CHANGED', {key: 'app.search'});
    h.reads[0].resolve({wheel_mode: 'page', main_window_opacity: 0.2});
    await flush();
    assert.deepEqual(h.calls.configs, [], '配置广播前的旧读取不能覆盖新设置');
    assert.equal(h.styles.get('--glass-opacity'), 0.55, '最新 IPC 返回前保留首帧透明度');
    assert.equal(h.reads.length, 2, '并发失效合并为一次最新读取');
    h.reads[1].resolve({wheel_mode: 'step', main_window_opacity: 0.7});
    await flush();
    assert.deepEqual(h.calls.configs, ['step'], '剪贴板 SHOWN 也刷新配置');
    assert.equal(h.styles.get('--glass-opacity'), 0.7);
    h.emit('CONFIG_CHANGED', {key: 'app.search'});
    await flush();
    h.reads[2].resolve({wheel_mode: 'page', main_window_opacity: 1});
    await flush();
    assert.deepEqual(h.calls.configs, ['step', 'page'], '可见会话无需重开即响应配置');
    assert.equal(h.styles.get('--glass-opacity'), 1);
    assert.equal(h.calls.enter, 1, '热刷新不重建剪贴板会话');
    h.emit('HIDDEN', {revision: 2});
    h.emit('CONFIG_CHANGED', {key: 'app.search'});
    await flush();
    h.reads[3].resolve({wheel_mode: 'step', main_window_opacity: 0.65});
    await flush();
    assert.equal(h.calls.configs.at(-1), 'step', '隐藏期间配置仍同步');
    assert.equal(h.styles.get('--glass-opacity'), 0.65);
}

{
    const h = setup(1);
    await flush();
    h.reads[0].resolve({window_opacity: 0.25, window_acrylic: true, main_window_opacity: 1});
    await flush();
    h.emit('SHOWN', {revision: 1, clipboard: false});
    assert.equal(h.styles.get('--glass-opacity'), 1, '等待原生合成时使用实色底');
    assert.equal(h.calls.focus, 1, '等待合成期间仍可立即聚焦');
    await flush();
    const readCount = h.reads.length;
    h.emit('MAIN_WINDOW_GLASS_READY', 0.25);
    assert.equal(h.styles.get('--glass-opacity'), 0.25, '磨砂就绪后立即应用半透明底色');
    h.reads.at(-1).resolve({wheel_mode: 'step', main_window_opacity: 1});
    await flush();
    assert.equal(h.styles.get('--glass-opacity'), 0.25, '在途配置快照不能覆盖就绪事件');
    assert.equal(h.calls.configs.at(-1), 'step', '在途读取中的其他配置仍可提交');
    assert.equal(h.reads.length, readCount, '磨砂就绪不触发完整配置读取');
    h.emit('CONFIG_CHANGED', {key: 'app.appearance'});
    await flush();
    h.reads.at(-1).resolve({window_opacity: 0.45, window_acrylic: true, main_window_opacity: 0.45});
    await flush();
    assert.equal(h.styles.get('--glass-opacity'), 0.45, '后续外观变化继续生效');
}

console.log('main-window lifecycle snapshots, revisions and live configuration passed');
