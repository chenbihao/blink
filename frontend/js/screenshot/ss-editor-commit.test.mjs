import assert from 'node:assert/strict';
import {beforeEach, test} from 'node:test';

// 0.31.8 图片编辑会话在前端的提交落点：api 封装随带会话身份、确认区的文案随
// 宿主下发的提交目标、提交与显式输出失败的提示。模块是真实的，宿主与 DOM 由
// 测试顶替。

const sent = [];
globalThis.window = {__TAURI__: {core: {invoke: async (...args) => {sent.push(args);}}}};
const api = await import('../shared/api.js');
const {COMMIT_TARGET} = await import('./image-editor-session.js');
const {applyCommitTarget, commitFailureText, outputFailureText} = await import('./ss-editor-commit.js');
const {setLang} = await import('../i18n/index.js');

/** 一个按钮，认得它的 title、data-tip 与 aria-label，并数它被写了几次 title。 */
function button(title) {
    const attrs = new Map([['title', title]]);
    return {
        hidden: false, writes: 0,
        get dataset() {return {get tip() {return attrs.get('data-tip');}, set tip(value) {attrs.set('data-tip', String(value));}};},
        get title() {return attrs.get('title') ?? '';},
        set title(value) {attrs.set('title', String(value)); this.writes++;},
        setAttribute: (name, value) => attrs.set(name, String(value)),
        getAttribute: name => attrs.get(name) ?? null,
        removeAttribute: name => attrs.delete(name),
    };
}
const confirm = button('复制截图 (双击选区)');
const copyClipboard = button('复制到剪贴板');
/** 提示模块做的事：title 一出现就迁进 data-tip。 */
const migrate = control => {
    if (!control.title) return;
    control.dataset.tip = control.title;
    control.removeAttribute('title');
};
const tipOf = control => control.dataset.tip || control.title;

beforeEach(() => {
    sent.length = 0;
    setLang('zh');
    globalThis.document = {getElementById: id => ({'btn-copy': confirm, 'btn-copy-clipboard': copyClipboard})[id] ?? null};
    applyCommitTarget(confirm, copyClipboard, null);
    migrate(confirm);
    migrate(copyClipboard);
});

test('编辑器请求随带会话身份：PNG 走 raw body，身份在 header 里，目标不随请求走', async () => {
    const bytes = new Uint8Array([137, 80, 78, 71]);
    const session = {sessionRef: 's-1', generation: 3};
    await api.imageEditorCommit(bytes, session);
    await api.imageEditorCopy(bytes, session);
    await api.imageEditorPin(bytes, true, session);
    await api.imageEditorSave(bytes, 'D:/out.png', session);
    assert.deepEqual(sent.map(([command, body]) => [command, body]), [
        ['image_editor_commit', bytes], ['image_editor_copy', bytes],
        ['image_editor_pin', bytes], ['image_editor_save', bytes]], 'PNG 不进 JSON 数组');
    const identity = {'session-ref': 's-1', 'generation': '3'};
    assert.deepEqual(sent.map(([, , options]) => options.headers), [
        identity, identity, {...identity, 'show-translating': 'true'}, {...identity, path: 'D:/out.png'}]);
    // 图片没能载入时没有身份可带：请求照发，由宿主按窗口兜底。
    await api.imageEditorCopy(bytes, null);
    await api.imageEditorPin(bytes, false, null);
    assert.deepEqual(sent.slice(4).map(([, , options]) => options.headers), [{}, {'show-translating': 'false'}]);
});

test('取消只结束它带的那一次会话；没有身份时只报窗口', async () => {
    await api.imageEditorCancel({sessionRef: 's-2', generation: 7});
    await api.imageEditorCancel(null);
    assert.deepEqual(sent.map(([command, args]) => [command, args]), [
        ['image_editor_cancel', {sessionRef: 's-2', generation: 7}], ['image_editor_cancel', undefined]]);
});

test('确认按钮随提交目标改文案；写回原处时留出显式的「复制到剪贴板」', () => {
    assert.deepEqual([tipOf(confirm), confirm.getAttribute('aria-label'), copyClipboard.hidden],
        ['复制截图 (双击选区)', null, true], '截图会话：确认本身就是复制');
    applyCommitTarget(confirm, copyClipboard, COMMIT_TARGET.CLIPBOARD);
    migrate(confirm);
    assert.deepEqual([tipOf(confirm), confirm.getAttribute('aria-label'), copyClipboard.hidden],
        ['复制到剪贴板', '复制到剪贴板', true], '剪贴板来源：确认就是复制，不多留一个入口');
    applyCommitTarget(confirm, copyClipboard, COMMIT_TARGET.PIN);
    migrate(confirm);
    assert.deepEqual([tipOf(confirm), copyClipboard.hidden], ['应用到贴图', false]);
    applyCommitTarget(confirm, copyClipboard, COMMIT_TARGET.PANEL_IMAGE);
    migrate(confirm);
    assert.deepEqual([tipOf(confirm), copyClipboard.hidden], ['更新工作台图片', false]);
    assert.deepEqual([tipOf(copyClipboard), copyClipboard.getAttribute('aria-label')], ['复制到剪贴板', '复制到剪贴板']);
    // 回到截图会话：还原截图的确认文案，收起显式复制入口。
    applyCommitTarget(confirm, copyClipboard, null);
    migrate(confirm);
    assert.deepEqual([tipOf(confirm), confirm.getAttribute('aria-label'), copyClipboard.hidden],
        ['复制截图 (双击选区)', null, true]);
});

test('文案没变时不重写 title，不无故惊动提示模块；切换语言后文案跟着走', () => {
    setLang('en');
    applyCommitTarget(confirm, copyClipboard, COMMIT_TARGET.PIN);
    migrate(confirm);
    migrate(copyClipboard);
    assert.deepEqual([tipOf(confirm), tipOf(copyClipboard)], ['Apply to pin', 'Copy to clipboard']);
    const writes = [confirm.writes, copyClipboard.writes];
    applyCommitTarget(confirm, copyClipboard, COMMIT_TARGET.PIN);
    assert.deepEqual([confirm.writes, copyClipboard.writes], writes, '同一目标、同一语言：不写 title');
    applyCommitTarget(confirm, copyClipboard, COMMIT_TARGET.PANEL_IMAGE);
    migrate(confirm);
    assert.equal(tipOf(confirm), 'Update Workbench image');
    applyCommitTarget(confirm, copyClipboard, null);
    migrate(confirm);
    assert.equal(tipOf(confirm), '复制截图 (双击选区)', '截图会话的确认文案是页面上写定的那一句');
});

test('提交失败的提示：会话已换不提示，原处变了按目标说明，其余带上原因', () => {
    assert.equal(commitFailureText({code: 'stale_session', message: '编辑会话已失效'}), null);
    const changed = {code: 'conflict', message: '内容已变化，未执行'};
    assert.equal(commitFailureText({...changed, detail: {target: 'pin', reason: 'image_changed'}}),
        '贴图在编辑期间已更换，编辑结果没有应用。可以复制到剪贴板或另存为。');
    assert.equal(commitFailureText({...changed, detail: {target: 'panel_image', reason: 'entry_changed'}}),
        '工作台图片在编辑期间已删除或更改，编辑结果没有更新。可以复制到剪贴板或另存为。');
    assert.equal(commitFailureText({...changed, detail: {target: 'sticky', reason: 'moved'}}),
        '编辑结果未能应用：内容已变化，未执行。可以重试，或复制到剪贴板、另存为。', '不认识的目标退回带原因的提示');
    assert.equal(commitFailureText({code: 'io', message: '保存失败: 磁盘被占用', retryable: true}),
        '编辑结果未能应用：保存失败: 磁盘被占用。可以重试，或复制到剪贴板、另存为。');
    assert.equal(commitFailureText('内部错误'), '编辑结果未能应用：内部错误。可以重试，或复制到剪贴板、另存为。', '旧字符串错误也带上原因');
});

test('显式输出失败的提示：取消另存为、会话已换都不是失败', () => {
    for (const notFailure of [{code: 'cancelled', message: '用户取消了保存'},
        {code: 'stale_session', message: '编辑会话已失效'}, '用户取消了保存']) {
        assert.equal(outputFailureText(notFailure), null);
    }
    assert.equal(outputFailureText({code: 'io', message: '保存失败: 磁盘被占用'}),
        '编辑结果未能输出：保存失败: 磁盘被占用。编辑内容已保留，可以重试。');
    assert.equal(outputFailureText('写入失败'), '编辑结果未能输出：写入失败。编辑内容已保留，可以重试。');
});
