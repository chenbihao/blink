import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {beforeEach, test} from 'node:test';

// 图片编辑会话在输出模块里的落点（0.31.8）：确认提交到会话绑定的目标，显式输出
// 先完成写入再收场，提交或输出失败时编辑内容留在画布上。输出模块、会话与失败
// 文案是真实的；IPC 与 DOM 由测试顶替。

const bytes = new Uint8Array([137, 80, 78, 71]);
// IPC 记录：[command, body, 其余]。`answers` 依次作下一条 IPC 的结果：函数就是
// 这次调用本身，`{reject}` 抛出，其余即返回值。
const sent = [], answers = [], hints = [], logs = [];
let cleaned = 0, imageEditorMode = false;
const respond = () => {
    const next = answers.shift();
    if (typeof next === 'function') return next();
    if (next?.reject) throw next.reject;
    return next;
};
const record = command => async (body, options) => {sent.push([command, body, options]); return respond();};
const edit = command => async (png, session) => {sent.push([command, png, session]); return respond();};
const layer = () => ({width: 2, height: 3, classList: {add() {}, remove() {}},
    getContext: () => ({drawImage() {}, clearRect() {}, getImageData: () => ({})})});

globalThis.window = {__blinkScreenMeta: {}};
const {ImageEditorSession, IMAGE_SOURCE, COMMIT_TARGET} = await import('./image-editor-session.js');
const {cancelIsImageEditorSession} = await import('./ss-editor-policy.js');
const {commitFailureText, outputFailureText} = await import('./ss-editor-commit.js');
const {normalizeError} = await import('../shared/tauri.js');

// 模块里的告警与错误留给测试断言，不刷进测试输出。
const console = {debug() {}, info() {}, warn: (...args) => logs.push(args), error: (...args) => logs.push(args)};
globalThis.editorOutputHarness = {
    ss: {selCss: {x: 0, y: 0, w: 2, h: 3}, sent: false, canvas: layer(), annotCanvas: layer(),
        scrollSession: {active: false}, editorSession: new ImageEditorSession()},
    annot: {hasAnnotations: () => false, getOverlay: () => null, clearAll() {cleaned++;}, clearOverlay() {}},
    setTimeout: run => {run(); return 0;},
    hideScreenshotOverlay: record('hide_screenshot_overlay'),
    imageEditorCancel: async session => {sent.push(['image_editor_cancel', session]); return respond();},
    imageEditorCommit: edit('image_editor_commit'),
    imageEditorCopy: edit('image_editor_copy'),
    imageEditorSave: async (png, path, session) => {sent.push(['image_editor_save', png, {path, session}]); return respond();},
    imageEditorPin: async (png, showTranslating, session) => {
        sent.push(['image_editor_pin', png, {showTranslating, session}]); return respond();
    },
    screenshotCancel: record('screenshot_cancel'),
    screenshotCopy: record('screenshot_copy'),
    screenshotCopyRegion: record('screenshot_copy_region'),
    screenshotCopyRgba: record('screenshot_copy_rgba'),
    screenshotPin: record('screenshot_pin'),
    screenshotSave: record('screenshot_save'),
    cssPointToScreen: () => ({x: 0, y: 0}), cssRectToBitmap: () => ({x: 0, y: 0, w: 2, h: 3}),
    runBuiltinAction() {}, signPngBytesAttachment() {}, enterGifRecordMode() {},
    hideSsTooltip() {}, cancelActiveOcr() {}, hideSelLoading() {},
    showTransientHint: (text, options) => hints.push([text, options]),
    IMAGE_SOURCE, COMMIT_TARGET, commitFailureText, outputFailureText, normalizeError,
    cancelIsImageEditorSession, console,
};
globalThis.document = {documentElement: {classList: {add() {}}},
    body: {classList: {contains: () => imageEditorMode}},
    createElement: () => ({...layer(), toBlob: done => done(new Blob([bytes]))})};

const names = ['ss', 'annot', 'IMAGE_SOURCE', 'COMMIT_TARGET', 'commitFailureText', 'outputFailureText', 'normalizeError',
    'cancelIsImageEditorSession', 'hideSsTooltip', 'cancelActiveOcr', 'hideSelLoading', 'showTransientHint',
    'enterGifRecordMode', 'cssPointToScreen', 'cssRectToBitmap', 'runBuiltinAction', 'signPngBytesAttachment',
    'hideScreenshotOverlay', 'imageEditorCancel', 'imageEditorCommit', 'imageEditorCopy', 'imageEditorPin',
    'imageEditorSave', 'screenshotCancel', 'screenshotCopy', 'screenshotCopyRegion', 'screenshotCopyRgba',
    'screenshotPin', 'screenshotSave', 'setTimeout', 'console'];
const source = (await readFile(new URL('./ss-output.js', import.meta.url), 'utf8'))
    .replace(/^import[\s\S]*?from ['"][^'"]+['"];\r?$/gm, '');
const prefix = `const {${names.join(', ')}} = globalThis.editorOutputHarness;`;
const {doCopySelection, doCopyToClipboard, doPinSelection, doSaveSelection, doCancel, outputEditorPng}
    = await import('data:text/javascript;base64,' + Buffer.from(prefix + source).toString('base64'));

const {ss} = globalThis.editorOutputHarness;

beforeEach(() => {
    sent.length = answers.length = hints.length = logs.length = 0;
    cleaned = 0;
    imageEditorMode = false;
    Object.assign(ss, {sent: false, selCss: {x: 0, y: 0, w: 2, h: 3}});
    ss.editorSession.reset();
});

const BINDING = {sessionRef: 's-1', generation: 3};
/** 一次打开编辑器的会话：宿主下发身份与提交目标。 */
const open = (target, sessionRef = BINDING.sessionRef, source = IMAGE_SOURCE.CLIPBOARD) => {
    imageEditorMode = true;
    // 页面进入编辑器时的样子：上一次输出的收尾标记已经复位。
    ss.sent = false;
    ss.editorSession.beginCanvasSource(source, layer(), {binding: {...BINDING, sessionRef, target}});
};
const commands = () => sent.map(([command]) => command);
/** 等到 `predicate` 成立：合成与 IPC 各自跨若干个 tick。 */
const until = async predicate => {
    for (let i = 0; i < 200 && !predicate(); i++) await new Promise(resolve => setImmediate(resolve));
    assert.ok(predicate(), '等到条件成立');
};
/** 一条挂起的 IPC：由测试决定它何时完成。 */
const pending = () => {
    let release;
    answers.push(() => new Promise(resolve => { release = resolve; }));
    return () => release();
};
const PIN_CHANGED = {reject: {code: 'conflict', message: '内容已变化，未执行', detail: {target: 'pin', reason: 'image_changed'}}};
const PANEL_CHANGED = {reject: {code: 'conflict', message: '内容已变化，未执行',
    detail: {target: 'panel_image', reason: 'entry_changed'}}};

test('确认提交到会话绑定的目标：PNG 与会话身份交给宿主，写入完成后才清画布', async () => {
    open(COMMIT_TARGET.PIN);
    const release = pending();
    const done = doCopySelection();
    await until(() => commands().length === 1);
    assert.deepEqual(sent[0], ['image_editor_commit', bytes, BINDING], '只报身份：写到哪由宿主按会话保存');
    assert.deepEqual([cleaned, ss.sent], [0, true], '写入进行中，编辑内容还在，也不接第二次确认');
    release();
    await done;
    assert.equal(cleaned, 1, '提交完成后收场');
    assert.deepEqual([hints.length, logs.length], [0, 0]);
});

test('提交失败保留编辑内容并说明原因，确认可以再来', async () => {
    open(COMMIT_TARGET.PIN);
    answers.push(PIN_CHANGED);
    await doCopySelection();
    assert.deepEqual([cleaned, ss.sent], [0, false], '画布不清，确认可以再来');
    assert.deepEqual(hints, [['贴图在编辑期间已更换，编辑结果没有应用。可以复制到剪贴板或另存为。', {isError: true, duration: 5000}]]);
    // 原处换回来了：再次确认，带的是同一次会话的身份。
    await doCopySelection();
    assert.deepEqual([commands(), sent[1], cleaned],
        [['image_editor_commit', 'image_editor_commit'], ['image_editor_commit', bytes, BINDING], 1]);
});

test('原处变了之后仍可显式复制或另存为，编辑结果不会丢', async () => {
    open(COMMIT_TARGET.PANEL_IMAGE);
    answers.push(PANEL_CHANGED);
    await doCopySelection();
    assert.equal(cleaned, 0);
    await doCopyToClipboard();
    assert.deepEqual(sent.at(-1), ['image_editor_copy', bytes, BINDING], '显式输出不经过提交');
    assert.equal(cleaned, 1, '复制成功后收场');

    open(COMMIT_TARGET.PANEL_IMAGE);
    answers.push(PANEL_CHANGED);
    await doCopySelection();
    await doSaveSelection();
    assert.deepEqual(sent.at(-1), ['image_editor_save', bytes, {path: null, session: BINDING}]);
    assert.equal(cleaned, 2);
    assert.deepEqual(commands(), ['image_editor_commit', 'image_editor_copy', 'image_editor_commit', 'image_editor_save']);
});

test('会话已被替换：旧会话迟到的提交结果不提示，也不动新会话的画布', async () => {
    for (const [outcome, name] of [[undefined, '成功'], [PIN_CHANGED, '失败']]) {
        sent.length = hints.length = answers.length = 0;
        cleaned = 0;
        open(COMMIT_TARGET.PIN, 's-1');
        const release = pending();
        const done = doCopySelection();
        await until(() => commands().length === 1);
        open(COMMIT_TARGET.CLIPBOARD, 's-2'); // 编辑器窗口被复用给另一次会话
        if (outcome) answers.push(outcome);
        release();
        await done;
        assert.deepEqual([cleaned, hints.length], [0, 0], `迟到的${name}不碰新会话`);
    }
});

test('合成与提交进行中不接第二次确认：重复确认最多提交一次', async () => {
    open(COMMIT_TARGET.CLIPBOARD);
    const release = pending();
    const first = doCopySelection();
    await until(() => commands().length === 1);
    void doCopySelection();
    release();
    await first;
    assert.deepEqual([commands(), cleaned], [['image_editor_commit'], 1]);
});

test('写回原处的会话另有显式的复制到剪贴板；钉图与另存为先完成写入再收场', async () => {
    open(COMMIT_TARGET.PIN);
    await doCopyToClipboard();
    assert.deepEqual(sent.at(-1), ['image_editor_copy', bytes, BINDING]);
    assert.equal(cleaned, 1);

    open(COMMIT_TARGET.PANEL_IMAGE);
    await doPinSelection();
    assert.deepEqual(sent.at(-1), ['image_editor_pin', bytes, {showTranslating: false, session: BINDING}]);
    assert.equal(cleaned, 2);

    open(COMMIT_TARGET.PIN);
    await doSaveSelection();
    assert.deepEqual(sent.at(-1), ['image_editor_save', bytes, {path: null, session: BINDING}]);
    assert.equal(cleaned, 3);
    assert.deepEqual(commands(), ['image_editor_copy', 'image_editor_pin', 'image_editor_save']);
});

test('显式输出失败或取消另存为时编辑内容留在画布上，可以重试', async () => {
    open(COMMIT_TARGET.PANEL_IMAGE);
    answers.push({reject: {code: 'cancelled', message: '用户取消了保存'}});
    await doSaveSelection();
    assert.deepEqual([cleaned, ss.sent, hints.length], [0, false, 0], '取消另存为不是失败');
    answers.push({reject: {code: 'io', message: '保存失败: 磁盘被占用', retryable: true}});
    await doSaveSelection();
    assert.deepEqual([cleaned, ss.sent], [0, false]);
    assert.deepEqual(hints, [['编辑结果未能输出：保存失败: 磁盘被占用。编辑内容已保留，可以重试。', {isError: true, duration: 4000}]]);
    // 钉图失败同理：先写入，失败不收场。
    answers.push({reject: '钉图失败'});
    await doPinSelection();
    assert.deepEqual([cleaned, ss.sent, hints.length], [0, false, 2]);
    // 会话已被替换的请求不提示。
    answers.push({reject: {code: 'stale_session', message: '编辑会话已失效'}});
    await doCopyToClipboard();
    assert.deepEqual([cleaned, hints.length], [0, 2]);
});

test('取消只结束带身份的那次会话，不借用截图取消', async () => {
    open(COMMIT_TARGET.PIN);
    assert.equal(await doCancel(), true);
    assert.deepEqual(sent, [['image_editor_cancel', BINDING]]);
    assert.equal(cleaned, 1);
    // 底图尚未载入时，取消也要带上宿主绑定的身份。
    sent.length = 0;
    ss.editorSession.reset();
    ss.editorSession.bindHostSession({...BINDING, target: COMMIT_TARGET.PIN});
    const generation = ss._loadGen = 7;
    assert.equal(await doCancel(), true);
    assert.deepEqual(sent, [['image_editor_cancel', BINDING]]);
    assert.equal(ss._loadGen, generation + 1);
});

test('截图与长截图仍是截图会话：走截图输出，不带会话身份', async () => {
    // 截图来源没有提交目标：确认仍是复制截图——无标注走区域裁剪快路径，先收场再输出。
    ss.editorSession.beginScreenshotSelection();
    doCopySelection();
    assert.deepEqual([commands(), cleaned], [['screenshot_copy_region'], 1]);
    // 显式输出适配器把这两种来源交给截图后端。
    ss.editorSession.beginCanvasSource(IMAGE_SOURCE.LONG_SCREENSHOT, layer());
    await outputEditorPng('save', bytes);
    assert.deepEqual(sent.at(-1).slice(0, 2), ['screenshot_save', bytes]);
    await outputEditorPng('copy', bytes);
    assert.deepEqual(sent.at(-1).slice(0, 2), ['screenshot_copy', bytes]);
    ss.editorSession.beginScreenshotSelection();
    await outputEditorPng('pin', bytes, -200, 0, true);
    assert.deepEqual(sent.at(-1), ['screenshot_pin', bytes, -200], '截图钉图保留原位坐标');
    assert.equal(sent.filter(([command]) => command.startsWith('image_editor')).length, 0, '截图会话不碰图片编辑命令');
});
