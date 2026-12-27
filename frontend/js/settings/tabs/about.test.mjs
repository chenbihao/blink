import test from 'node:test';
import {readFile} from 'node:fs/promises';
import assert from 'node:assert/strict';
import {TestElement} from './weather-settings-test-helpers.mjs';

// about.js 的检查范围、结果与序号是模块级状态；下面的用例按顺序执行，后一个从前一个的状态接着走。
globalThis.window = {addEventListener() {}, sessionStorage: {getItem: () => 'true', setItem() {}}, localStorage: {removeItem() {}}};
const {initAboutTab, onAboutTabActivated} = await import('./about.js');

const RELEASE_URL = 'https://github.com/chenbihao/blink/releases/tag/v0.32.0-beta.1';
const beta = {has_update: true, current_version: '0.31.11', latest_version: '0.32.0-beta.1',
    latest_is_prerelease: true, release_url: RELEASE_URL, release_notes: 'beta 说明', degraded: false,
    updates: [{version: '0.32.0-beta.1', notes: 'beta 说明', release_url: RELEASE_URL, prerelease: true}]};
const stable = {has_update: true, current_version: '0.31.11', latest_version: '0.31.12',
    latest_is_prerelease: false, release_url: RELEASE_URL, release_notes: '正式版说明', degraded: false,
    updates: [{version: '0.31.12', notes: '正式版说明', release_url: RELEASE_URL, prerelease: false}]};

function deferred() {
    let resolve;
    const promise = new Promise((done) => { resolve = done; });
    return {promise, resolve};
}

const nodes = new Map();
const byId = (id, classes = '') => {
    if (!nodes.has(id)) nodes.set(id, new TestElement(classes));
    return nodes.get(id);
};
const updateEl = byId('about-update');
// 状态行按 DOM 构建（0.31.26：文本进 textContent，「查看」是 append 进来的链接）。
// 真实 DOM 里写 textContent 会替换全部子节点；TestElement 只把它当字符串，这里补上
let updateText = '';
Object.defineProperty(updateEl, 'textContent', {
    get: () => updateText,
    set: (value) => {
        updateText = value;
        updateEl.children.length = 0;
    },
});
updateEl.append = (...nodes) => {
    for (const node of nodes) updateEl.children.push(typeof node === 'string' ? {text: node} : node);
};
const notesEl = byId('about-release-notes');
// 真实 DOM 里给 innerHTML 赋值会替换全部子节点；TestElement 只把它当字符串，
// 这里补上清空行为，children 才始终是最近一次渲染的分组
let notesHtml = '';
Object.defineProperty(notesEl, 'innerHTML', {
    get: () => notesHtml,
    set: (value) => {
        notesHtml = value;
        notesEl.children.length = 0;
    },
});
const progress = byId('about-update-progress');
const bar = byId('about-update-progress-bar');
bar.style = {};
const source = byId('about-update-source');
const rate = byId('about-update-rate');
const installBtn = byId('about-install-update', 'about-install-btn');
const btn = byId('about-check-update', 'about-check-btn');
const preBtn = byId('about-check-prerelease', 'about-check-btn');
const notesBtn = byId('about-view-notes', 'about-check-btn');
byId('about-auto-check').checked = true;
byId('about-version');
byId('developer-mode-status');
byId('developer-mode-hide');
byId('developer-mode-controls');
const document = new TestElement();
document.getElementById = id => nodes.get(id) ?? null;
// 真实 DOM 里给元素写 textContent 会同步反映到 innerHTML（markdown.js 的 escapeHtml 靠这一点取转义结果）
document.createElement = (tag) => {
    const el = new TestElement(tag);
    let text = '';
    Object.defineProperty(el, 'textContent', {
        get: () => text,
        set: (value) => {
            text = value;
            el.innerHTML = value;
        },
    });
    return el;
};
document.documentElement = new TestElement();
globalThis.document = document;

let sendProgress;
let installResult;
const calls = [];
const checks = [];
window.__TAURI__ = {
    core: {invoke: (command, args) => {
        calls.push({command, args});
        if (command === 'check_update') {
            const check = deferred();
            checks.push(check);
            return check.promise;
        }
        if (command === 'get_config_section') return Promise.resolve({auto_check_enabled: true});
        if (command === 'get_app_info') return Promise.resolve({version: '0.31.11'});
        if (command === 'install_update') return installResult?.() ?? Promise.resolve({status: 'started', version: '0.0.0'});
        throw new Error(`unexpected command: ${command}`);
    }},
    event: {listen: (_, handler) => {
        sendProgress = payload => handler({payload});
        return Promise.resolve(() => {});
    }},
};
const lastCall = command => calls.filter(call => call.command === command).at(-1);
const flush = () => new Promise(resolve => setImmediate(resolve));

initAboutTab();
await flush();

test('「更新日志」补查被后发起的检查取代时不再渲染', async () => {
    const opening = notesBtn.fire('click');
    await flush();
    assert.equal(lastCall('check_update').args.includePrerelease, false, '还没手动查过时按正式版范围补查');
    const superseded = checks.at(-1);
    const newer = preBtn.fire('click');
    await flush();
    checks.at(-1).resolve(beta);
    await newer;
    superseded.resolve(stable);
    await opening;
    // 留下的是后发起的包含预发布检查：状态行是它选中的 beta，日志区是它的待更新分组
    assert.match(updateEl.textContent, /新版本 0\.32\.0-beta\.1（预发布）可用/);
    assert.equal(notesEl.children[0].children.length, 1, '单版本待更新分组没有版本号行，不是更新日志视图');
    assert.equal(notesBtn.disabled, false);
    assert.equal(preBtn.disabled, false);
});

test('后发起的检查先返回时，先发起的迟到响应被丢弃', async () => {
    const old = btn.fire('click');
    await flush();
    const stale = checks.at(-1);
    const recent = preBtn.fire('click');
    await flush();
    checks.at(-1).resolve(beta);
    await recent;
    stale.resolve(stable);
    await old;
    assert.match(updateEl.textContent, /0\.32\.0-beta\.1/);
    assert.doesNotMatch(updateEl.textContent, /0\.31\.12/, '迟到的正式版结果不得覆盖');
    assert.equal(lastCall('check_update').args.includePrerelease, true);
});

test('选中预发布版时一键更新带目标版本，回到正式版后不带', async () => {
    assert.equal(installBtn.hidden, false, '上一个用例留下的 beta 结果可更新');
    await installBtn.fire('click');
    assert.equal(lastCall('install_update').args.targetVersion, '0.32.0-beta.1');
    assert.equal(installBtn.disabled, true, '安装器接管前保持不可点');

    sendProgress({stage: 'failed', error: 'offline', manual_url: RELEASE_URL});
    assert.equal(installBtn.disabled, false);
    assert.equal(updateEl.children[1].dataset.url, RELEASE_URL);
    assert.equal(updateEl.children[1].textContent, '手动下载');
    const checking = btn.fire('click');
    await flush();
    assert.equal(lastCall('check_update').args.includePrerelease, false);
    checks.at(-1).resolve(stable);
    await checking;
    // 版本号进文本节点，「查看」是链接元素——不拼 HTML 字符串
    assert.equal(updateEl.textContent, '新版本 0.31.12 可用');
    assert.equal(updateEl.children.length, 2);
    assert.equal(updateEl.children[0].text, ' · ');
    const link = updateEl.children[1];
    assert.equal(link.textContent, '查看');
    assert.equal(link.dataset.url, RELEASE_URL);
    assert.equal(link.className, 'external-link about-update-link');
    assert.equal(link.href, '#');
    assert.equal(notesEl.children[0].children.length, 1);
    await installBtn.fire('click');
    assert.equal(lastCall('install_update').args, undefined, '正式版沿用 latest 清单');
    sendProgress({stage: 'failed', error: 'offline'});
});

test('tab 激活的自动检查沿用最近一次手动检查的范围', async () => {
    const realNow = Date.now;
    let now = 1_000_000;
    Date.now = () => now;
    try {
        onAboutTabActivated();
        assert.equal(lastCall('check_update').args.includePrerelease, false, '上一个用例点的是「检查更新」');
        const autoStable = checks.at(-1);
        now += 61_000;
        const checking = preBtn.fire('click');
        await flush();
        checks.at(-1).resolve(beta);
        await checking;
        assert.match(updateEl.textContent, /（预发布）/);
        // 手动检查之后才返回的自动检查同样过期
        autoStable.resolve(stable);
        await flush();
        assert.match(updateEl.textContent, /0\.32\.0-beta\.1（预发布）/);

        onAboutTabActivated();
        assert.equal(lastCall('check_update').args.includePrerelease, true, '点过「检查预发布版」后不回落');
        checks.at(-1).resolve({has_update: false, current_version: '0.31.11', latest_version: '0.31.11',
            latest_is_prerelease: false, release_url: '', release_notes: '', degraded: false, updates: [],
            recent_updates: [
                {version: '0.31.11', prerelease: false, notes: '当前版本说明', release_url: RELEASE_URL},
                {version: '0.31.10-beta', prerelease: true, notes: '上一版预发布说明', release_url: RELEASE_URL},
            ]});
        await flush();
        assert.equal(updateEl.textContent, '已是最新版本（0.31.11，含预发布）');
    } finally {
        Date.now = realNow;
    }
});

test('更新日志列出预发布版并打标签，当前版本的标记照常', async () => {
    const before = calls.length;
    await notesBtn.fire('click');
    // 已有结果：零请求直接渲染
    assert.equal(calls.length, before);
    assert.equal(notesEl.hidden, false);
    const sections = notesEl.children;
    const heads = sections.map(section => section.children[0]);
    assert.equal(heads[0].children[0].textContent, 'v0.31.11（当前）');
    assert.equal(heads[0].children.some(child => child.className === 'release-notes-version-tag-prerelease'), false);
    assert.equal(heads[1].children[0].textContent, 'v0.31.10-beta');
    assert.equal(heads[1].children[1].className, 'release-notes-version-tag-prerelease');
    assert.equal(heads[1].children[1].textContent, '预发布');
    assert.equal(sections[0].children[1].innerHTML, '当前版本说明');
    assert.equal(sections[1].children[1].innerHTML, '上一版预发布说明');
});

test('降级检查不把「拿不到说明」说成「此版本无更新日志」', async () => {
    const checking = btn.fire('click');
    await flush();
    // 字段名照 check_update 的真实返回（后端 outcome_to_json）
    checks.at(-1).resolve({has_update: true, current_version: '0.31.11', latest_version: '0.31.12',
        latest_is_prerelease: false, release_url: RELEASE_URL, release_notes: '', degraded: true,
        degraded_cause: 'rate_limited', degraded_via: 'official', updates: [], recent_updates: []});
    await checking;
    assert.equal(updateEl.textContent,
        '新版本 0.31.12 可用（GitHub 接口被限流，读取更新清单；更新说明暂不可用）');
    assert.equal(updateEl.children[1].dataset.url, RELEASE_URL, '打开发布页的入口照常保留');
    assert.equal(notesEl.textContent, '暂时拿不到这一版的更新说明，可点「查看」在浏览器中打开发布页。');
    assert.equal(installBtn.hidden, false, '降级只影响说明，不影响一键更新');
});

test('连接、下载、切源和失败按事件更新，迟到的 started 和后台检查不覆盖进度', async () => {
    const started = deferred();
    installResult = () => started.promise;
    const pending = installBtn.fire('click');
    await flush();
    const first = {source: 'github.com', attempt: 1, attempts: 4};
    sendProgress({...first, stage: 'connecting', downloaded: 0, total: null});
    assert.equal(source.textContent, 'github.com（1/4）');
    assert.equal(bar.style.width, '0%');
    assert.equal(rate.textContent, '');
    sendProgress({...first, stage: 'downloading', downloaded: 1048576, total: 4194304, bytes_per_second: 524288});
    assert.equal(rate.textContent, '1.0 MB / 4.0 MB · 512.0 KB/秒');
    const before = checks.length;
    onAboutTabActivated();
    assert.equal(checks.length, before);
    assert.equal(btn.disabled, true);
    started.resolve({status: 'started'});
    await pending;
    assert.equal(bar.style.width, '25%');
    const next = {source: 'gh-proxy.com', attempt: 2, attempts: 4};
    sendProgress({...next, stage: 'connecting', downloaded: 0, total: null});
    assert.equal(source.textContent, 'gh-proxy.com（2/4）');
    assert.match(updateEl.textContent, /下一个下载源/);
    assert.equal(rate.textContent, '');
    assert.equal(bar.style.width, '0%');
    sendProgress({...next, stage: 'downloading', downloaded: 4096, total: null, bytes_per_second: 1024});
    assert.match(updateEl.textContent, /4\.0 KB/);
    assert.equal(rate.textContent, '1.0 KB/秒');
    assert.ok(bar.classList.contains('about-update-progress-indeterminate'));
    sendProgress({...next, stage: 'verifying'});
    assert.match(updateEl.textContent, /签名/);
    assert.equal(bar.classList.contains('about-update-progress-indeterminate'), false);
    sendProgress({...next, stage: 'installing'});
    assert.match(updateEl.textContent, /正在安装/);
    const actual = 'https://github.com/chenbihao/blink/releases/tag/v0.31.28';
    sendProgress({stage: 'failed', error: '安装失败', manual_url: actual});
    assert.equal(progress.hidden, true);
    assert.equal(btn.disabled, false);
    assert.equal(installBtn.disabled, false);
    assert.equal(updateEl.children[1].dataset.url, actual);
    assert.equal(updateEl.children[1].className, 'external-link about-update-link');
    assert.equal(updateEl.children[1].textContent, '手动下载');
    installResult = null;
});

test('清单拉取失败与早于命令返回的下载失败都保留目标版本手动下载链接', async () => {
    const checking = btn.fire('click');
    const url = 'https://github.com/chenbihao/blink/releases/tag/v0.31.12';
    checks.at(-1).resolve({...stable, manual_url: url, release_url: 'https://github.com/chenbihao/blink/releases/latest'});
    await checking;
    installResult = () => Promise.reject('清单拉取失败');
    await installBtn.fire('click');
    assert.equal(updateEl.children[1].dataset.url, url);
    assert.equal(installBtn.disabled, false);
    installResult = () => {
        sendProgress({stage: 'failed', error: '响应体中断: error decoding response body', manual_url: url});
        return Promise.resolve({status: 'started'});
    };
    await installBtn.fire('click');
    assert.equal(progress.hidden, true);
    assert.match(updateEl.textContent, /下载中断/);
    assert.equal(updateEl.children[1].dataset.url, url);
    assert.equal(installBtn.disabled, false);
    installResult = null;
});

test('预发布入口只在开发者模式下显示，退出时清除在途预发布检查', async () => {
    const html = await readFile(new URL('../../../settings.html', import.meta.url), 'utf8');
    assert.match(html, /<button\b(?=[^>]*data-developer-only)(?=[^>]*id="about-check-prerelease")/);
    const checking = preBtn.fire('click');
    const stale = checks.at(-1);
    await byId('developer-mode-hide').fire('click');
    stale.resolve(beta);
    await checking;
    assert.equal(installBtn.hidden, true);
    const before = checks.length;
    await preBtn.fire('click');
    assert.equal(checks.length, before);
    const opening = notesBtn.fire('click');
    assert.equal(lastCall('check_update').args.includePrerelease, false);
    checks.at(-1).resolve(stable);
    await opening;
});
