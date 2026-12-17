import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {COMMIT_TARGET} from './image-editor-session.js';

// 0.31.15 截图 overlay 的「暂存到工作台」：合成 PNG 经截图入口直发宿主；写回原处
// 的编辑会话兜底不放行；宿主拒绝（如工作台已关）按提示交还，会话可以再试。
const sent = [];
let failStage = false;
globalThis.window = {__blinkScreenMeta: {}, __TAURI__: {core: {invoke: async (command, body) => {
    sent.push([command, body]);
    if (command === 'screenshot_stage_to_panel' && failStage) {
        throw {code: 'stash_unavailable', message: '暂存到工作台当前不可用'};
    }
    return null;
}}}};
const bytes = new Uint8Array([137, 80, 78, 71]);
const layer = () => ({width: 2, height: 3, classList: {add() {}, remove() {}, toggle() {}},
    getContext: () => ({drawImage() {}, clearRect() {}})});
const canvas = layer(), annotation = layer();
const editorSession = {epoch: 1, source: 'screenshot', canvasBacked: false, commitTarget: null};
globalThis.stageHarness = {
    ss: {selCss: {x: 0, y: 0, w: 2, h: 3}, sent: false, ocrBusy: false, translationBusy: false,
        screenshot: {width: 10, height: 10},
        canvas, ctx: canvas.getContext('2d'), annotCanvas: annotation, annotCtx: annotation.getContext('2d'),
        toolbar: layer(), sizeHint: layer(), errorHint: layer(),
        editorSession, scrollSession: {active: false}},
    annot: {hasAnnotations: () => false, getOverlay: () => null, clearAll() {}, clearOverlay() {}},
    sent,
};
globalThis.document = {documentElement: {classList: {add() {}}},
    createElement: () => ({...layer(), toBlob: done => done(new Blob([bytes]))})};
const source = (await readFile(new URL('./ss-output.js', import.meta.url), 'utf8'))
    .replace(/^import[\s\S]*?from ['"][^'"]+['"];\r?$/gm, '');
const prefix = `import {screenshotStageToPanel} from ${JSON.stringify(new URL('../shared/api.js', import.meta.url).href)};
import {writesBackInPlace, COMMIT_TARGET, IMAGE_SOURCE} from ${JSON.stringify(new URL('./image-editor-session.js', import.meta.url).href)};
const {ss, annot, sent} = globalThis.stageHarness;
const nothing = () => {};
const nothingAsync = async () => {};
const cssPointToScreen = nothing, cssRectToBitmap = () => ({x: 0, y: 0, w: 2, h: 3});
const hideScreenshotOverlay = nothingAsync, screenshotCancel = nothingAsync;
const screenshotCopy = nothingAsync, screenshotCopyRegion = nothingAsync, screenshotCopyRgba = nothingAsync;
const screenshotPin = nothingAsync, screenshotPinRegion = nothingAsync, screenshotSave = nothingAsync;
const imageEditorCancel = nothingAsync, imageEditorCommit = nothingAsync;
const imageEditorCopy = nothingAsync, imageEditorPin = nothingAsync, imageEditorSave = nothingAsync;
const runBuiltinAction = nothingAsync, signPngBytesAttachment = nothingAsync;
const commitFailureText = () => null, outputFailureText = () => '';
const cancelIsImageEditorSession = () => false;
const hideSsTooltip = nothing, cancelActiveOcr = nothing, hideSelLoading = nothing;
const showTransientHint = (message, options) => sent.push(['hint', message, options]);
const normalizeError = error => ({code: 'unknown_error', message: String(error?.message ?? error)});
const enterGifRecordMode = nothing;`;
const {doStageSelection} = await import('data:text/javascript;base64,' + Buffer.from(prefix + source).toString('base64'));
const settle = async () => { for (let i = 0; i < 3; i++) await new Promise(resolve => setImmediate(resolve)); };
const commands = () => sent.filter(([kind]) => kind !== 'hint').map(([kind]) => kind);

// 成功：PNG 保持 raw body 直发截图入口，会话照常收尾。
await doStageSelection();
await settle();
assert.deepEqual(sent, [['screenshot_stage_to_panel', bytes]], 'PNG 必须保持 raw body，不进入 JSON 数组');
assert.equal(globalThis.stageHarness.ss.sent, true, '成功后会话收尾，同一会话不再二次提交');

// 写回原处的编辑会话（贴图 / 面板图片）再暂存一份是重复去处：入口不放行。
sent.length = 0;
globalThis.stageHarness.ss.sent = false;
editorSession.epoch = 2;
editorSession.source = 'pin';
editorSession.commitTarget = COMMIT_TARGET.PIN;
await doStageSelection();
await settle();
assert.deepEqual(sent, [], '写回原处的会话没有第二个去处');
assert.equal(globalThis.stageHarness.ss.sent, false, '兜底放行不占用会话');

// 宿主拒绝（工作台已关等）：按提示交还，会话可以改走别的输出再试。
sent.length = 0;
editorSession.commitTarget = null;
editorSession.source = 'screenshot';
editorSession.epoch = 3;
globalThis.stageHarness.ss.sent = false;
failStage = true;
await doStageSelection();
await settle();
assert.deepEqual(commands(), ['screenshot_stage_to_panel'], '只有一次宿主调用');
assert.deepEqual(sent.at(-1), ['hint', '暂存失败：暂存到工作台当前不可用', {isError: true, duration: 3000}]);
assert.equal(globalThis.stageHarness.ss.sent, false, '失败交还会话，可以重试或改走复制 / 钉图');
console.log('stage output tests passed');
