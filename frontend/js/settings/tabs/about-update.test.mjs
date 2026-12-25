import test from 'node:test';
import assert from 'node:assert/strict';

globalThis.window = {addEventListener() {}};
const {setLang} = await import('../../i18n/index.js');
const {checkArgs, degradedHint, installArgs, statusLine} = await import('./about-update.js');

const RELEASE_URL = 'https://github.com/chenbihao/blink/releases/tag/v0.32.0-beta.1';
const beta = {has_update: true, current_version: '0.31.11', latest_version: '0.32.0-beta.1',
    latest_is_prerelease: true, release_url: RELEASE_URL, degraded: false};
const stable = {...beta, latest_version: '0.31.12', latest_is_prerelease: false};
const upToDate = {has_update: false, current_version: '0.31.12', latest_version: '0.31.12',
    latest_is_prerelease: false, release_url: '', degraded: false};
const DEGRADED = '（GitHub 主站不可达，经镜像检查；更新说明暂不可用）';

test('检查入参只差是否把预发布版纳入候选', () => {
    assert.deepEqual(checkArgs(false), {includePrerelease: false});
    assert.deepEqual(checkArgs(true), {includePrerelease: true});
});

test('只有选中的是预发布版时，安装才带目标版本', () => {
    assert.deepEqual(installArgs(beta), {targetVersion: '0.32.0-beta.1'});
    assert.equal(installArgs(stable), undefined, '正式版沿用 latest 清单');
    assert.equal(installArgs(upToDate), undefined);
    assert.equal(installArgs(null), undefined, '本会话还没查过');
});

test('选中预发布版时状态行标注预发布，并保留查看链接', () => {
    assert.deepEqual(statusLine(beta, {includePrerelease: true}),
        {text: '新版本 0.32.0-beta.1（预发布）可用', url: RELEASE_URL});
    // 包含预发布的检查选中的是正式版时，与普通检查的文案一致
    assert.deepEqual(statusLine(stable, {includePrerelease: true}),
        {text: '新版本 0.31.12 可用', url: RELEASE_URL});
    setLang('en');
    try {
        assert.equal(statusLine(beta, {includePrerelease: true}).text,
            '新版本 0.32.0-beta.1 (pre-release) 可用');
    } finally {
        setLang('zh');
    }
});

test('无更新时只有包含预发布的检查标注范围', () => {
    assert.equal(statusLine(upToDate, {includePrerelease: false}).text, '已是最新版本（0.31.12）');
    assert.equal(statusLine(upToDate, {includePrerelease: true}).text, '已是最新版本（0.31.12，含预发布）');
    assert.equal(statusLine(upToDate).text, '已是最新版本（0.31.12）', '缺省按正式版范围');
});

test('主站不可达时如实说明预发布部分未检查', () => {
    const degraded = {...upToDate, degraded: true};
    // 镜像清单只代表正式版：普通检查只报降级，包含预发布的检查还要说明没查到预发布
    assert.equal(statusLine(degraded, {includePrerelease: false}).text,
        `已是最新版本（0.31.12）${DEGRADED}`);
    assert.equal(statusLine(degraded, {includePrerelease: true}).text,
        `已是最新版本（0.31.12，含预发布）${DEGRADED}（预发布版本未能检查）`);
    assert.equal(statusLine(upToDate, {includePrerelease: true}).text.includes('未能检查'), false,
        '主链成功时不追加');
});

// 字段名照 check_update 的真实返回（后端 outcome_to_json）
const rateLimited = {...upToDate, degraded: true, degraded_cause: 'rate_limited', degraded_via: 'official'};

test('降级提示按后端报出的原因与来源组合', () => {
    assert.equal(degradedHint(rateLimited), '（GitHub 接口被限流，读取更新清单；更新说明暂不可用）');
    assert.equal(
        degradedHint({...upToDate, degraded: true, degraded_cause: 'unreachable', degraded_via: 'proxy'}),
        DEGRADED);
    assert.equal(
        degradedHint({...upToDate, degraded: true, degraded_cause: 'http', degraded_via: 'proxy'}),
        '（GitHub 接口异常，经镜像检查；更新说明暂不可用）');
    assert.equal(
        degradedHint({...upToDate, degraded: true, degraded_cause: 'parse', degraded_via: 'proxy'}),
        '（GitHub 接口异常，经镜像检查；更新说明暂不可用）', '解析失败与接口错误同一档');
    // 缺字段的旧结果按最初语义兜底，不把占位符漏到界面上
    assert.equal(degradedHint({degraded: true}), DEGRADED);
});

test('限流降级时状态行说限流，不说主站不可达', () => {
    const line = statusLine(rateLimited, {includePrerelease: true}).text;
    assert.equal(line, '已是最新版本（0.31.12，含预发布）（GitHub 接口被限流，读取更新清单；更新说明暂不可用）（预发布版本未能检查）');
    setLang('en');
    try {
        assert.equal(degradedHint(rateLimited),
            ' (GitHub API rate-limited, checked from the update manifest; release notes unavailable)');
        assert.equal(degradedHint({...rateLimited, degraded_cause: 'unreachable', degraded_via: 'proxy'}),
            ' (GitHub unreachable, checked via mirror; release notes unavailable)');
    } finally {
        setLang('zh');
    }
});
