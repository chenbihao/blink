import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';

const source = await readFile(new URL('./image-editor-session.js', import.meta.url), 'utf8');
const {ImageEditorSession, IMAGE_SOURCE, COMMIT_TARGET, writesBackInPlace} = await import(
    `data:text/javascript;base64,${Buffer.from(source).toString('base64')}`
);

const session = new ImageEditorSession();
assert.equal(session.active, false);
assert.equal(session.canUseCaptureCropFastPath, false);

session.beginScreenshotSelection();
assert.equal(session.source, IMAGE_SOURCE.SCREENSHOT);
assert.equal(session.ownsScreenshotSession, true);
assert.equal(session.canUseCaptureCropFastPath, true);

const canvas = {width: 640, height: 480};
// 0.31.8：宿主随会话下发的身份与提交目标，确认、显式输出与取消都带着它回传。
const binding = {sessionRef: 's-1', generation: 3, target: COMMIT_TARGET.CLIPBOARD};
session.beginCanvasSource(IMAGE_SOURCE.CLIPBOARD, canvas, {screenX: 12, screenY: 34, binding});
assert.equal(session.baseCanvas, canvas);
assert.equal(session.canvasBacked, true);
assert.equal(session.ownsScreenshotSession, false);
assert.equal(session.canUseCaptureCropFastPath, false);
assert.deepEqual([session.screenX, session.screenY], [12, 34]);
assert.deepEqual(session.binding, {sessionRef: 's-1', generation: 3}, '会话身份随每次请求回传，目标身份留在宿主');
assert.equal(session.commitTarget, COMMIT_TARGET.CLIPBOARD);

session.beginCanvasSource(IMAGE_SOURCE.LONG_SCREENSHOT, canvas);
assert.equal(session.ownsScreenshotSession, true);
// 长截图仍属于截图会话：走截图输出，没有会话身份，也没有提交目标。
assert.deepEqual([session.binding, session.commitTarget], [null, null]);

// HISTORY 和 PIN 是 0.20.4 新增的受支持来源
session.beginCanvasSource(IMAGE_SOURCE.HISTORY, canvas, {binding: {...binding, target: COMMIT_TARGET.CLIPBOARD}});
assert.equal(session.source, IMAGE_SOURCE.HISTORY);
assert.equal(session.ownsScreenshotSession, false);
assert.equal(session.commitTarget, COMMIT_TARGET.CLIPBOARD);

session.beginCanvasSource(IMAGE_SOURCE.PIN, canvas, {binding: {...binding, target: COMMIT_TARGET.PIN}});
assert.equal(session.source, IMAGE_SOURCE.PIN);
assert.equal(session.ownsScreenshotSession, false);
assert.deepEqual([session.binding, session.commitTarget], [{sessionRef: 's-1', generation: 3}, COMMIT_TARGET.PIN]);

// 仍应拒绝未注册的来源
assert.throws(() => session.beginCanvasSource('unknown', canvas), /不支持/);
assert.throws(() => session.beginCanvasSource(IMAGE_SOURCE.CLIPBOARD, {width: 0, height: 1}), /非空/);
// 宿主没有认领的会话不接受：确认无处可去。被拒绝的请求不改当前会话。
for (const missing of [undefined,
    {sessionRef: 's-1', generation: 3},
    {generation: 3, target: COMMIT_TARGET.CLIPBOARD},
    {sessionRef: '', generation: 3, target: COMMIT_TARGET.CLIPBOARD},
    {sessionRef: 's-1', generation: 1.5, target: COMMIT_TARGET.CLIPBOARD},
    {sessionRef: 's-1', generation: 3, target: 'desktop'}]) {
    assert.throws(() => session.beginCanvasSource(IMAGE_SOURCE.CLIPBOARD, canvas, {binding: missing}), /会话身份或提交目标/);
    assert.equal(session.source, IMAGE_SOURCE.PIN);
}
assert.equal(writesBackInPlace(COMMIT_TARGET.PIN), true);
assert.deepEqual([writesBackInPlace(COMMIT_TARGET.PANEL_IMAGE), writesBackInPlace(COMMIT_TARGET.CLIPBOARD), writesBackInPlace(null)],
    [true, false, false], '确认就是写回原处的目标不再留「钉图」');

session.reset();
assert.equal(session.source, IMAGE_SOURCE.NONE);
assert.equal(session.baseCanvas, null);
assert.deepEqual([session.binding, session.commitTarget], [null, null], '会话结束，身份随之作废');

// ── Epoch 机制测试（0.19.16）──
// reset / beginCanvasSource 必须递增 epoch，使后台异步回调能检测代际失效
const epochBeforeReset = session.epoch;
session.reset();
assert.equal(session.epoch, epochBeforeReset + 1, 'reset() 递增 epoch');

const epochAfterReset = session.epoch;
session.reset();
session.reset();
assert.equal(session.epoch, epochAfterReset + 2, '连续 reset 每次 +1');

// beginCanvasSource 也递增 epoch
const epochBeforeCanvas = session.epoch;
session.beginCanvasSource(IMAGE_SOURCE.LONG_SCREENSHOT, canvas);
assert.equal(session.epoch, epochBeforeCanvas + 1, 'beginCanvasSource 递增 epoch');

// beginScreenshotSelection 内部调 reset → epoch 递增
const epochBeforeScreenshot = session.epoch;
session.beginScreenshotSelection();
assert.equal(session.epoch, epochBeforeScreenshot + 1, 'beginScreenshotSelection 递增 epoch');

// 构造时 epoch 已初始化
const freshSession = new ImageEditorSession();
assert.ok(freshSession.epoch >= 1, '新实例 epoch >= 1');
const freshEpoch = freshSession.epoch;
freshSession.reset();
assert.equal(freshSession.epoch, freshEpoch + 1, '新实例 reset 后 epoch +1');

console.log('image editor session tests passed (incl. epoch)');
