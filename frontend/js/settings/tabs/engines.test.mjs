import {test} from 'node:test';
import assert from 'node:assert/strict';

const tick = () => new Promise(resolve => setTimeout(resolve, 0));
const flush = async () => { await tick(); await tick(); await tick(); };
function element(id) {
    return {id, value: '', checked: false, disabled: false, hidden: false, dataset: {}, textContent: '',
        listeners: new Map(), classList: {add() {}, remove() {}, toggle() {}},
        addEventListener(name, listener) { this.listeners.set(name, listener); },
        removeAttribute(name) { delete this[name]; },
    };
}
const ids = ['file-search-enabled', 'everything-port', 'everything-max-results',
    'everything-status', 'probe-everything', 'managed-everything-detail', 'managed-everything-service-status',
    'file-search-active-source', 'bookmarks-enabled', 'bookmarks-keyword', 'bookmarks-mix', 'bookmarks-error',
    'bookmarks-browser-chrome', 'bookmarks-browser-edge', 'bookmarks-browser-brave', 'bookmarks-status', 'bookmarks-refresh',
    'start-menu-enabled', 'start-menu-scan-depth', 'start-menu-include-uwp', 'start-menu-include-system',
    'start-menu-discover-settings', 'system-entry-status', 'system-entry-retry'];
const nodes = new Map(ids.map(id => [id, element(id)]));
const doc = new EventTarget();
doc.hidden = false;
doc.getElementById = id => nodes.get(id) || null;
doc.querySelectorAll = () => [];
doc.querySelector = () => ({});
globalThis.document = doc;
globalThis.window = globalThis;
globalThis.addEventListener = () => {};
const intervals = [];
globalThis.setInterval = callback => { intervals.push(callback); return intervals.length; };

let fileConfig = {enabled: true, everything_port: 80, max_results: 20};
let fileStatus = {userAvailable: false, userPort: 80, installed: true, running: true, port: 52822,
    activeSource: 'managed', indexStatus: {state: 'ready'}, indexCount: 1200};
let bookmarkStatus = {enabled: true, scanning: false, entries: 5, failedFiles: 0, truncated: false};
let readBookmarks = async () => structuredClone(bookmarkStatus);
let refreshBookmarks = async () => ({...bookmarkStatus, scanning: true});
let refreshCalls = 0;
const saves = [];
globalThis.__TAURI__ = {event: {listen: async () => () => {}}, core: {invoke: async (command, args) => {
    if (command === 'get_engine_config') return structuredClone(fileConfig);
    if (command === 'get_file_search_status' || command === 'probe_everything') return structuredClone(fileStatus);
    if (command === 'get_calc_config') return {enabled: true};
    if (command === 'get_start_menu_config') return {enabled: false, scan_depth: 3};
    if (command === 'get_config_section') return {enabled: true, keyword: 'bm', browsers: ['chrome'], mix_into_global: false};
    if (command === 'get_bookmarks_status') return readBookmarks();
    if (command === 'refresh_bookmarks') { refreshCalls++; return refreshBookmarks(); }
    if (command === 'set_config') {
        saves.push(structuredClone(args));
        if (args.key === 'file_search') Object.assign(fileConfig, args.value);
        return;
    }
    throw new Error(command);
}}};
const {initEnginesTab} = await import('./engines.js');
initEnginesTab({});
await flush();
const control = id => nodes.get(id);
const change = id => control(id).listeners.get('change')({currentTarget: control(id)});
const clickRefresh = () => control('bookmarks-refresh').listeners.get('click')();
const poll = async () => { intervals[0](); await flush(); };

test('用户实例离线时仍可修改其端口，补丁不含已收敛的托管端口字段', async () => {
    assert.equal(control('everything-port').value, 80);
    control('everything-port').value = '7788';
    await change('everything-port');
    assert.equal(saves.at(-1).value.everything_port, 7788);
    assert.equal(Object.hasOwn(saves.at(-1).value, 'managed_everything_port'), false);
    // 状态轮询不回填/不覆盖用户正在编辑的端口（0.26.23 单端口收敛）
    await poll();
    assert.equal(control('everything-port').value, '7788');
});

test('无效端口不保存，也不阻断其他设置字段保存', async () => {
    const count = saves.length;
    control('everything-port').value = '1.5';
    await change('everything-port');
    assert.equal(saves.length, count);
    control('file-search-enabled').checked = false;
    await change('file-search-enabled');
    assert.equal(saves.at(-1).value.enabled, false);
    assert.equal(Object.hasOwn(saves.at(-1).value, 'everything_port'), false);
});

test('刷新托管索引状态时区分加载、空索引、探测异常和就绪', async () => {
    const detail = control('managed-everything-detail');
    const service = control('managed-everything-service-status');
    const refresh = control('probe-everything').listeners.get('click');
    fileStatus = {...fileStatus, indexCount: 0, activeSource: 'local',
        indexStatus: {state: 'loading', seconds: 45}, serviceInstalled: true, serviceRunning: true};
    await refresh();
    assert.match(detail.textContent, /正在加载或更新索引.*45 秒.*本地目录扫描/);
    assert.equal(service.textContent, '运行中');

    fileStatus = {...fileStatus, indexStatus: {state: 'empty'}, serviceRunning: false};
    await refresh();
    assert.match(detail.textContent, /索引已加载，当前 0 条/);
    assert.equal(service.textContent, '已停止');

    fileStatus = {...fileStatus, indexCount: null, activeSource: 'everything',
        indexStatus: {state: 'probe_failed', error: {kind: 'http_status', code: 503}}};
    await refresh();
    assert.match(detail.textContent, /HTTP 探测返回状态码 503/);
    assert.doesNotMatch(detail.textContent, /本地目录扫描/);

    fileStatus = {...fileStatus, indexStatus: {state: 'probe_failed', error: {kind: 'ipc_timeout'}}};
    await refresh();
    assert.match(detail.textContent, /本地状态接口响应超时/);

    fileStatus = {...fileStatus, indexStatus: {state: 'ready'}, indexCount: 4308867, activeSource: 'managed'};
    await refresh();
    assert.equal(detail.textContent, '已索引 4,308,867 个文件和文件夹');
    assert.equal(control('file-search-active-source').textContent, 'Blink 托管 Everything');
});

test('手动刷新单飞、旧读取不能覆盖新状态，轮询回填完成后的条数', async () => {
    let finishOld, finishRefresh;
    readBookmarks = () => new Promise(resolve => { finishOld = resolve; });
    intervals[0](); await tick();
    refreshBookmarks = () => new Promise(resolve => { finishRefresh = resolve; });
    const pending = clickRefresh();
    assert.equal(control('bookmarks-refresh').disabled, true);
    await clickRefresh();
    assert.equal(refreshCalls, 1);
    finishOld({enabled: false, scanning: false, entries: 0}); await flush();
    assert.equal(control('bookmarks-refresh').disabled, true);
    finishRefresh({...bookmarkStatus, scanning: true}); await pending;
    assert.equal(control('bookmarks-refresh').disabled, true);
    assert.equal(control('bookmarks-status').textContent, '索引中…');
    bookmarkStatus = {...bookmarkStatus, entries: 12};
    readBookmarks = async () => structuredClone(bookmarkStatus);
    await poll();
    assert.equal(control('bookmarks-status').textContent, '已索引 12 条');
    assert.equal(control('bookmarks-refresh').disabled, false);
});

test('刷新失败可重试，部分文件失败如实显示，禁用后不发起刷新', async () => {
    refreshBookmarks = async () => { throw new Error('fixture IPC error'); };
    await clickRefresh();
    assert.match(control('bookmarks-status').textContent, /刷新请求失败/);
    assert.equal(control('bookmarks-refresh').disabled, false);
    bookmarkStatus = {...bookmarkStatus, failedFiles: 1};
    await poll();
    assert.match(control('bookmarks-status').textContent, /12.*1 个文件暂不可读/);
    bookmarkStatus = {...bookmarkStatus, enabled: false};
    await poll();
    assert.equal(control('bookmarks-refresh').disabled, true);
    const before = refreshCalls;
    await clickRefresh();
    assert.equal(refreshCalls, before);
    assert.equal(control('bookmarks-status').textContent, '已禁用');
});
