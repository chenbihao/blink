//! 截图 overlay 输出动作（0.14.6 §4 拆分）。
//!
//! 包含：复制选区/全屏、钉图、保存、合成 PNG、取消截图。0.31.8 起图片编辑会话
//! 的确认提交到会话绑定的目标，显式输出（复制到剪贴板 / 钉图 / 另存为）先完成
//! 写入再收场——失败时编辑内容留在画布上。

import {ss} from './ss-state.js';
import * as annot from './annotation-engine.js';
import {cssPointToScreen, cssRectToBitmap} from './ss-selection-geometry.js';
import {
    hideScreenshotOverlay,
    imageEditorCancel,
    imageEditorCommit,
    imageEditorCopy,
    imageEditorPin,
    imageEditorSave,
    screenshotCancel,
    screenshotCopy,
    screenshotCopyRegion,
    screenshotCopyRgba,
    screenshotPin,
    screenshotPinRegion,
    screenshotSave,
    screenshotStageToPanel,
    runBuiltinAction,
    signPngBytesAttachment,
} from '../shared/api.js';
import {COMMIT_TARGET, IMAGE_SOURCE, writesBackInPlace} from './image-editor-session.js';
import {commitFailureText, outputFailureText} from './ss-editor-commit.js';
// 0.23.19-fix：取消路由纯函数 + 整体取消时收起 tooltip
import {cancelIsImageEditorSession} from './ss-editor-policy.js';
import {hideSsTooltip} from './ss-tooltip.js';
import {cancelActiveOcr, hideSelLoading, showTransientHint} from './ss-ocr.js';
import {normalizeError} from '../shared/tauri.js';
import {enterGifRecordMode} from './ss-gif-prep.js';

/**
 * 清理画布视觉状态——在输出完成（copy/pin/save/cancel）、失焦、单击隐藏等
 * 任何窗口即将 hide 的路径上调用。
 *
 * 动机：窗口复用时 eval resetState 与 win.show() 有竞态，旧画面会一闪而过。
 * 在完成时主动清空 canvas + 标注层，使窗口隐藏时画面已干净，下次唤起无残留。
 *
 * 0.23.12：除本函数直接清理的画布/工具栏外，再经 `ss._cleanupSessionVisuals`
 * 回调（index.js 注册，避免循环依赖）清掉划词 hit-canvas、预选虚线框、
 * interaction 层、OCR 面板、放大镜、各类提示等全部可见残留——
 * 预热静默划词上线后，上一轮会话更常带着划词高亮/词框退出，残留闪现明显。
 */
export function cleanupCanvasVisuals() {
    // 迟到的截图输出回调不得清空仍在录制的画布；实际窗口丢失由后端收尾。
    if (ss._recordingPreventsCleanup?.()) return;
    ss._resetRecordingUi?.();
    // 先关闭整个 session 的可见性，再逐层清理。即使后端立即 cloak/hide，
    // 下次 show 也会保持隐藏，直到新 session reset 完成。
    ss._resetQrPanel?.();
    ss._closeActionMenu?.();
    ss._closeLayoutEditor?.();
    document.documentElement.classList.add('screenshot-session-inactive');
    const {canvas, ctx, annotCanvas, annotCtx, toolbar, sizeHint, errorHint} = ss;
    // 清主 canvas
    if (canvas && ctx && canvas.width > 0) {
        ctx.clearRect(0, 0, canvas.width, canvas.height);
    }
    // 清标注 canvas
    if (annotCanvas && annotCtx) {
        annotCtx.clearRect(0, 0, annotCanvas.width, annotCanvas.height);
        annotCanvas.width = 0;
        annotCanvas.height = 0;
        annotCanvas.classList.add('hidden');
    }
    // 清标注引擎状态
    annot.clearAll();
    annot.clearOverlay();
    // 隐藏 UI 元素
    if (toolbar) toolbar.classList.add('hidden');
    if (sizeHint) sizeHint.classList.add('hidden');
    if (typeof ss._cleanupSessionVisuals === 'function') {
        try {
            ss._cleanupSessionVisuals();
        } catch (e) {
            console.warn('[screenshot] cleanupSessionVisuals 失败', e);
        }
    }
}

export function ensureOutputReady() {
    const overlay = annot.getOverlay();
    const activeTranslation = ss.translationBusy && overlay && overlay.mode === 'translated';
    if (!ss.ocrBusy && !activeTranslation) return true;
    showTransientHint(activeTranslation ? '翻译尚未完成' : '识别尚未完成');
    return false;
}

/** 图片编辑会话的确认：合成 PNG → 提交到会话绑定的目标。
 *
 * 0.31.8：提交失败保留编辑内容（画布不清、会话不结束），给出提示后可以重试，
 * 也可以改用显式的复制到剪贴板或另存为。结果只属于发起它的那一次会话：编辑器
 * 窗口被复用给新会话后，旧会话的迟到回调不再动画布。 */
function commitEditorSession() {
    const session = ss.editorSession;
    const epoch = session.epoch;
    return compositeSelectionBytes().then((pngBytes) => {
        if (session.epoch !== epoch) return undefined;
        if (!pngBytes) {
            ss.sent = false;
            return undefined;
        }
        return imageEditorCommit(pngBytes, session.binding).then(
            () => {
                if (session.epoch === epoch) cleanupCanvasVisuals();
            },
            (err) => {
                if (session.epoch !== epoch) return undefined;
                ss.sent = false;
                const hint = commitFailureText(err);
                if (hint) showTransientHint(hint, {isError: true, duration: 5000});
            });
    });
}

/** 图片编辑会话的显式输出（钉图 / 另存为）：先完成写入再收场。写入失败或用户
 *  取消另存为时编辑内容留在画布上，会话不结束。 */
function outputEditorSession(action) {
    const session = ss.editorSession;
    const epoch = session.epoch;
    return compositeSelectionBytes().then((pngBytes) => {
        if (session.epoch !== epoch) return undefined;
        if (!pngBytes) {
            ss.sent = false;
            return undefined;
        }
        return outputEditorPng(action, pngBytes).then(
            (value) => {
                if (session.epoch === epoch) cleanupCanvasVisuals();
                return value;
            },
            (err) => {
                if (session.epoch !== epoch) return undefined;
                ss.sent = false;
                const hint = outputFailureText(err);
                if (hint) showTransientHint(hint, {isError: true, duration: 4000});
            });
    });
}

export function doCopySelection() {
    if (!ss.selCss || ss.sent || !ensureOutputReady()) return;
    ss.sent = true;
    // 0.31.8：图片编辑会话的确认按钮提交到会话绑定的目标（复制到剪贴板 /
    // 应用到贴图 / 更新面板图片）。长截图仍是截图会话，走下面的截图输出。
    if (ss.editorSession.commitTarget) return commitEditorSession();
    const hasAnnot = annot.hasAnnotations();

    // 快路径：无标注 → 后端直接从 SESSION 裁剪 BGRA 写剪贴板
    if (!hasAnnot && ss.editorSession.canUseCaptureCropFastPath) {
        const meta = window.__blinkScreenMeta || {vx: 0, vy: 0};
        // 统一用 cssRectToBitmap 生成 bitmap rect，避免 X/Y scale 分歧
        const bmp = cssRectToBitmap(ss.selCss, meta);
        cleanupCanvasVisuals();
        screenshotCopyRegion(bmp.x, bmp.y, bmp.w, bmp.h)
            .catch((err) => {
                console.error('[screenshot] copy 失败（快路径）', err);
                ss.errorHint.textContent = '截图保存失败：' + err;
                ss.errorHint.classList.remove('hidden');
                ss.sent = false;
            });
        return;
    }

    // P7: 有标注 copy → getImageData RGBA 直传，跳过 toBlob + PNG decode
    if (hasAnnot && ss.editorSession.canUseCaptureCropFastPath) {
        compositeSelectionRgba().then(({rgba, w, h}) => {
            cleanupCanvasVisuals();
            screenshotCopyRgba(rgba, w, h)
                .then(() => {
                    cleanupLongCapture();
                })
                .catch((err) => {
                    console.error('[screenshot] copy 失败（RGBA 直传）', err);
                    ss.errorHint.textContent = '截图保存失败：' + err;
                    ss.errorHint.classList.remove('hidden');
                    ss.sent = false;
                });
        }).catch((err) => {
            console.error('[screenshot] compositeSelectionRgba failed, fallback to PNG path', err);
            // RGBA 快路径失败（如选区尺寸非法）→ 回退 PNG 合成路径，而不是把错误暴露给用户。
            // 此时 cleanupCanvasVisuals 尚未执行，ss.screenshot / annotCanvas 仍可用。
            compositeSelection((pngBytes) => {
                cleanupCanvasVisuals();
                outputEditorPng('copy', pngBytes)
                    .then(() => cleanupLongCapture())
                    .catch((e) => {
                        console.error('[screenshot] copy 失败（PNG 回退路径）', e);
                        ss.errorHint.textContent = '截图保存失败：' + e;
                        ss.errorHint.classList.remove('hidden');
                        ss.sent = false;
                    });
            });
        });
        return;
    }

    compositeSelection((pngBytes) => {
        cleanupCanvasVisuals();
        outputEditorPng('copy', pngBytes)
            .then(() => {
                cleanupLongCapture();
            })
            .catch((err) => {
                console.error('[screenshot] copy 失败', err);
                ss.errorHint.textContent = '截图保存失败：' + err;
                ss.errorHint.classList.remove('hidden');
                ss.sent = false;
            });
    });
}

export function doCopyFullScreen() {
    if (ss.sent) return;
    ss.sent = true;

    cleanupCanvasVisuals();
    screenshotCopyRegion(0, 0, ss.canvas.width, ss.canvas.height)
        .catch((err) => {
            console.error('[screenshot] fullscreen copy 失败', err);
            ss.errorHint.textContent = '截图保存失败：' + err;
            ss.errorHint.classList.remove('hidden');
            ss.sent = false;
        });
}

/**
 * 0.28.7：进入 GIF 录制准备模式（两段式第一段）。
 *
 * 工具栏原地切换成录制准备栏（帧率/光标配置），选区可拖动移动；
 * 点「开始录制」（ss-gif-prep.js）才真正启动后端流水线。
 */
export function doGifRecord() {
    if (!ss.selCss || ss.sent || !ensureOutputReady()) return;
    enterGifRecordMode();
}

/** 图片编辑会话的显式「复制到剪贴板」（0.31.8）：确认写回原处（贴图 / 面板图片）
 *  时仍可把编辑结果单独复制出来，提交失败后也用它留住结果。 */
export function doCopyToClipboard() {
    if (!ss.selCss || ss.sent || !ensureOutputReady()) return;
    ss.sent = true;
    return outputEditorSession('copy');
}

export function doPinSelection() {
    if (!ss.selCss || ss.sent || !ensureOutputReady()) return;
    ss.sent = true;
    // 0.31.8：图片编辑会话的钉图先贴出再收场，失败时编辑内容留在画布上。
    if (ss.editorSession.commitTarget) return outputEditorSession('pin');
    const hasAnnot = annot.hasAnnotations();
    const meta = window.__blinkScreenMeta || {vx: 0, vy: 0};
    // 统一用 cssPointToScreen 计算屏幕物理坐标
    const screenPos = ss.editorSession.canvasBacked
        ? {x: ss.editorSession.screenX || ss.scrollBandX, y: ss.editorSession.screenY || ss.scrollBandY}
        : cssPointToScreen(ss.selCss.x, ss.selCss.y, meta);
    const screenX = screenPos.x;
    const screenY = screenPos.y;

    // 0.19.14 快路径：无标注 → 后端直接 crop BGRA + encode PNG + show_pin，
    // 跳过前端 toBlob + IPC PNG 往返（省 ~1200ms 全屏）
    if (!hasAnnot && ss.editorSession.canUseCaptureCropFastPath) {
        const bmp = cssRectToBitmap(ss.selCss, meta);
        cleanupCanvasVisuals();
        screenshotPinRegion(bmp.x, bmp.y, bmp.w, bmp.h, screenX, screenY)
            .catch((err) => {
                console.error('[screenshot] pin 失败（快路径）', err);
                showTransientHint(`钉图失败：${normalizeError(err).message}`, {isError: true, duration: 3000});
                ss.sent = false;
            });
        return;
    }

    const pinEpoch = ss.editorSession.epoch;
    return compositeSelection((pngBytes) => {
        if (ss.editorSession.epoch !== pinEpoch) return;
        cleanupCanvasVisuals();
        outputEditorPng('pin', pngBytes, screenX, screenY)
            .then(() => {
                if (ss.editorSession.epoch !== pinEpoch) return;
                cleanupLongCapture();
            })
            .catch((err) => {
                if (ss.editorSession.epoch !== pinEpoch) return;
                console.error('[screenshot] pin 失败', err);
                showTransientHint(`钉图失败：${normalizeError(err).message}`, {isError: true, duration: 3000});
                ss.sent = false;
            });
    });
}

/**
 * 0.27.10「问 AI」（§8.5）：选区合成 PNG → 签发本会话新 VisionImage 引用 →
 * open_chat 草稿事务预填（不自动发送）。overlay 侧在 Session 收尾完成签发
 * 即结束——不延长截图 SESSION，引用不依赖 overlay 存活。
 */
export function doAskAiSelection() {
    if (!ss.selCss || ss.sent || !ensureOutputReady()) return;
    ss.sent = true;
    const askEpoch = ss.editorSession.epoch;
    compositeSelection((pngBytes) => {
        if (ss.editorSession.epoch !== askEpoch) return;
        cleanupCanvasVisuals();
        signPngBytesAttachment(pngBytes, '截图-问AI.png')
            .then((signed) => {
                if (ss.editorSession.epoch !== askEpoch) return;
                if (!signed?.ref) return;
                return runBuiltinAction("open_chat", {
                    prefill: "",
                    attachments: [{kind: "image", ref: signed.ref, display: signed.display}],
                });
            })
            .then(() => {
                cleanupLongCapture();
            })
            .catch((err) => {
                if (ss.editorSession.epoch !== askEpoch) return;
                console.error('[screenshot] 问 AI 失败', err);
                showTransientHint(`问 AI 失败：${normalizeError(err).message}`, {isError: true, duration: 3000});
                ss.sent = false;
            });
    });
}

export function doSaveSelection() {
    if (!ss.selCss || ss.sent || !ensureOutputReady()) return;
    ss.sent = true;
    // 0.31.8：图片编辑会话的另存为在写盘完成后才收场——取消对话框或写盘失败都
    // 保留编辑内容。
    if (ss.editorSession.commitTarget) return outputEditorSession('save');
    compositeSelection((pngBytes) => {
        cleanupCanvasVisuals();
        outputEditorPng('save', pngBytes)
            .then(() => cleanupLongCapture())
            .catch((err) => {
                if (err !== '用户取消了保存') {
                    console.error('[screenshot] save 失败', err);
                }
                ss.sent = false;
            });
    });
}

/**
 * 0.31.15「暂存到工作台」：选区合成 PNG → 目录条目 `image.stage_quick_panel` 的
 * 截图入口直接进工作台右栏，不必先钉到桌面再从贴图右键暂存。成功即结束截图
 * 会话（宿主在命令里收尾）。入口显隐在会话开始时随工作台门禁问过宿主；开关在
 * 此期间变了的话，宿主执行时再核一次并如实报错，会话不动。
 */
export function doStageSelection() {
    if (!ss.selCss || ss.sent || !ensureOutputReady()) return;
    // 写回原处的编辑会话（贴图 / 面板图片）再暂存一份是重复去处：入口已随会话
    // 隐藏，这里兜底。
    if (writesBackInPlace(ss.editorSession.commitTarget)) return;
    ss.sent = true;
    const stageEpoch = ss.editorSession.epoch;
    compositeSelection((pngBytes) => {
        if (ss.editorSession.epoch !== stageEpoch) return;
        cleanupCanvasVisuals();
        screenshotStageToPanel(pngBytes)
            .then(() => {
                if (ss.editorSession.epoch === stageEpoch) cleanupLongCapture();
            })
            .catch((err) => {
                if (ss.editorSession.epoch !== stageEpoch) return;
                console.error('[screenshot] 暂存到工作台失败', err);
                showTransientHint(`暂存失败：${normalizeError(err).message}`, {isError: true, duration: 3000});
                ss.sent = false;
            });
    });
}

/**
 * 合成选区（裁剪区 + 标注）为 PNG bytes。
 * 同时兼容旧 callback 调用和 Promise 调用；canvas-backed 来源直接使用会话底图。
 */
export function compositeSelection(callback) {
    const promise = compositeSelectionBytes();
    if (typeof callback === 'function') {
        promise.then((bytes) => {
            if (bytes) callback(bytes);
        });
    }
    return promise;
}

/** 0.18.3：导出合成函数，供「翻译并 pin」后台合成译文 PNG 用。 */
export {compositeSelectionBytes};

// 普通选区合成复用画布；长图直接编码使用任务自有画布，完成后释放大尺寸像素。
let _compositeCanvas = null;

/** M10 优化：获取复用的 canvas（尺寸不匹配时自动 resize + 清空） */
function getCompositeCanvas(w, h) {
    if (!_compositeCanvas) {
        _compositeCanvas = document.createElement('canvas');
    }
    if (_compositeCanvas.width !== w || _compositeCanvas.height !== h) {
        _compositeCanvas.width = w;
        _compositeCanvas.height = h;
    }
    const ctx = _compositeCanvas.getContext('2d');
    ctx.clearRect(0, 0, w, h);
    return _compositeCanvas;
}

/** 将 ImageData 编码为后端输出接口统一接收的 PNG 字节。 */
export async function encodeImageDataPng(imageData) {
    if (!imageData) return null;

    const canvas = document.createElement('canvas');
    let blob;
    try {
        canvas.width = imageData.width;
        canvas.height = imageData.height;
        canvas.getContext('2d').putImageData(imageData, 0, 0);
        blob = await new Promise((resolve) => canvas.toBlob(resolve, 'image/png'));
    } finally {
        // toBlob 完成后 Blob 已持有编码结果，无须等输出 IPC 才释放画布。
        canvas.width = 0;
        canvas.height = 0;
    }
    if (!blob) return null;

    return new Uint8Array(await blob.arrayBuffer());
}

/** 统一分发已经编码好的截图输出，供普通截图和长截图复用。
 *  0.18.3：pin 动作支持 showTranslating 参数（控制 pin 窗口「翻译中」指示器）。 */
export async function outputScreenshotPng(action, pngBytes, screenX = 0, screenY = 0, showTranslating = false) {
    switch (action) {
        case 'pin':
            return screenshotPin(pngBytes, screenX, screenY, showTranslating);
        case 'save':
            return screenshotSave(pngBytes, null);
        case 'copy':
            return screenshotCopy(pngBytes);
        default:
            return undefined;
    }
}

/** 按编辑来源分派输出：截图保留原位 pin/来源标记，图片编辑会话走带会话身份的
 *  显式输出适配器。
 *
 *  0.19.14 raw IPC / 0.31.8 会话身份：CLIPBOARD / HISTORY / PIN 来源的请求都带上
 *  会话身份，宿主只承接当前会话的请求；完成由宿主收尾（hide_image_editor_window，
 *  不 cloak 窗口）。只有 SCREENSHOT / LONG_SCREENSHOT 走截图后端路径。 */
export async function outputEditorPng(action, pngBytes, screenX = 0, screenY = 0, showTranslating = false) {
    if (ss.editorSession.source === IMAGE_SOURCE.SCREENSHOT
        || ss.editorSession.source === IMAGE_SOURCE.LONG_SCREENSHOT) {
        return outputScreenshotPng(action, pngBytes, screenX, screenY, showTranslating);
    }
    const session = ss.editorSession.binding;
    switch (action) {
        case 'pin':
            return imageEditorPin(pngBytes, showTranslating, session);
        case 'save':
            return imageEditorSave(pngBytes, null, session);
        case 'copy':
            return imageEditorCopy(pngBytes, session);
        default:
            return undefined;
    }
}

async function compositeSelectionBytes() {
    if (!ss.selCss || (!ss.screenshot && !ss.editorSession.baseCanvas)) {
        console.error('[screenshot] compositeSelection: no selection or screenshot');
        ss.sent = false;
        return null;
    }

    // 长图合成使用任务自有画布；编码结束即释放，避免缓存整张超长合成图。
    const transient = ss.editorSession.source === IMAGE_SOURCE.LONG_SCREENSHOT;
    let off;
    try {
        const sessionBase = ss.editorSession.baseCanvas;
        const meta = window.__blinkScreenMeta || {vx: 0, vy: 0};
// 统一用 cssRectToBitmap 生成 bitmap rect，快路径与合成路径输出一致
        const bmp = sessionBase ? {
            x: 0,
            y: 0,
            w: sessionBase.width,
            h: sessionBase.height
        } : cssRectToBitmap(ss.selCss, meta);
        const px = bmp.x;
        const py = bmp.y;
        const pw = bmp.w;
        const ph = bmp.h;

// 防御校验：输出尺寸必须 > 0
        if (pw <= 0 || ph <= 0) {
            throw new Error(`compositeSelectionBytes: invalid output dimensions { pw: ${pw}, ph: ${ph} }`);
        }

        off = transient ? document.createElement('canvas') : getCompositeCanvas(pw, ph);
        if (transient) { off.width = pw; off.height = ph; }
        const offCtx = off.getContext('2d');
        if (sessionBase) {
            if (sessionBase.width <= 0 || sessionBase.height <= 0) {
                throw new Error(`compositeSelectionBytes: sessionBase has zero dimensions { w: ${sessionBase.width}, h: ${sessionBase.height} }`);
            }
            offCtx.drawImage(sessionBase, 0, 0);
        } else {
            if (!ss.screenshot || ss.screenshot.width <= 0 || ss.screenshot.height <= 0) {
                throw new Error(`compositeSelectionBytes: screenshot source has zero dimensions`);
            }
            offCtx.drawImage(ss.screenshot, px, py, pw, ph, 0, 0, pw, ph);
        }
        if (annot.hasAnnotations()) {
            if (!ss.annotCanvas || ss.annotCanvas.width <= 0 || ss.annotCanvas.height <= 0) {
                throw new Error(`compositeSelectionBytes: annotCanvas has zero dimensions { w: ${ss.annotCanvas?.width}, h: ${ss.annotCanvas?.height} }`);
            }
            offCtx.drawImage(ss.annotCanvas, 0, 0);
        }

        const blob = await new Promise((resolve) => off.toBlob(resolve, 'image/png'));

        if (!blob) {
            console.error('[screenshot] PNG 合成失败（blob=null）');
            ss.sent = false;
            return null;
        }
        return new Uint8Array(await blob.arrayBuffer());
    } catch (e) {
        console.error('[screenshot] compositeSelection threw', e);
        ss.sent = false;
        return null;
    } finally {
        if (transient && off) { off.width = 0; off.height = 0; }
    }
}

/** P7：合成选区为 raw RGBA bytes（用 getImageData 替代 toBlob，消除 PNG 编解码）。 */
async function compositeSelectionRgba() {
    if (!ss.selCss || (!ss.screenshot && !ss.editorSession.baseCanvas)) {
        throw new Error('compositeSelectionRgba: no selection or screenshot');
    }
    const sessionBase = ss.editorSession.baseCanvas;
    const meta = window.__blinkScreenMeta || {vx: 0, vy: 0};
    const bmp = sessionBase ? {
        x: 0,
        y: 0,
        w: sessionBase.width,
        h: sessionBase.height
    } : cssRectToBitmap(ss.selCss, meta);
    const pw = bmp.w;
    const ph = bmp.h;

    // 防御校验：输出尺寸必须为有限正数。`pw <= 0` 防不住 NaN/Infinity
    // （NaN <= 0 为 false），非法值经 header 传到后端会报「header w 非法」。
    if (!Number.isFinite(pw) || !Number.isFinite(ph) || pw <= 0 || ph <= 0) {
        throw new Error(`compositeSelectionRgba: invalid output dimensions { pw: ${pw}, ph: ${ph} }`);
    }

    const off = getCompositeCanvas(pw, ph);
    const offCtx = off.getContext('2d');
    if (sessionBase) {
        if (sessionBase.width <= 0 || sessionBase.height <= 0) {
            throw new Error(`compositeSelectionRgba: sessionBase has zero dimensions { w: ${sessionBase.width}, h: ${sessionBase.height} }`);
        }
        offCtx.drawImage(sessionBase, 0, 0);
    } else {
        if (!ss.screenshot || ss.screenshot.width <= 0 || ss.screenshot.height <= 0) {
            throw new Error(`compositeSelectionRgba: screenshot source has zero dimensions`);
        }
        offCtx.drawImage(ss.screenshot, bmp.x, bmp.y, pw, ph, 0, 0, pw, ph);
    }
    if (annot.hasAnnotations()) {
        if (!ss.annotCanvas || ss.annotCanvas.width <= 0 || ss.annotCanvas.height <= 0) {
            throw new Error(`compositeSelectionRgba: annotCanvas has zero dimensions { w: ${ss.annotCanvas?.width}, h: ${ss.annotCanvas?.height} }`);
        }
        offCtx.drawImage(ss.annotCanvas, 0, 0);
    }
    // getImageData 产生 RGBA，无需 toBlob PNG 编码
    const imageData = offCtx.getImageData(0, 0, pw, ph);
    const rgba = new Uint8Array(imageData.data.buffer);
    return {rgba, w: pw, h: ph};
}

function cleanupLongCapture() {
    if (ss.editorSession.source !== IMAGE_SOURCE.LONG_SCREENSHOT) return;
    if (!ss.scrollSession.active && !ss._imagePan) return;
    Promise.resolve(ss.scrollSession.exit(false))
        .catch((e) => console.warn('[screenshot] long capture cleanup failed', e));
}

/**
 * 独立合成译文 PNG：将 rawPng 解码到任务自己的离屏 canvas，
 * 在其上绘制显式传入的 translated overlay，编码 PNG。
 *
 * 不读取 ss.screenshot、ss.annotCanvas、ss.editorSession.baseCanvas。
 * 专供「翻译并 Pin」后台第二次合成使用，避免依赖已可能被清理的全局 canvas。
 *
 * 0.29.4：嵌图渲染的像素源由本函数显式给出（前端 spec §5.1 跨窗口任务自持快照）——
 * 模糊取样用本任务解码出的 ImageBitmap（不含已画的译文）；采样用调用方在任务启动时
 * 取得的 `imageData`（与原图同坐标系）。此前这里读的是标注引擎的会话全局像素，
 * 会话重置/重选后已换成别的图，模糊无源还会静默退成白板。
 *
 * @param {{ rawPng: Uint8Array, overlay: object|null, width: number, height: number, imageData?: ImageData|null }} opts
 *   `imageData` 缺省时才从本画布读一份（大图代价高，仅兜底）
 * @returns {Promise<Uint8Array|null>} PNG bytes
 */
export async function composeTranslatedPinPng({rawPng, overlay, width, height, imageData = null}) {
    if (!rawPng) {
        throw new Error('composeTranslatedPinPng: rawPng is null');
    }
    if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
        throw new Error(`composeTranslatedPinPng: invalid dimensions { width: ${width}, height: ${height} }`);
    }

    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d');

    // 解码 rawPng 到离屏 canvas
    const blob = new Blob([rawPng], {type: 'image/png'});
    const bitmap = await createImageBitmap(blob);
    try {
        if (bitmap.width <= 0 || bitmap.height <= 0) {
            throw new Error(`composeTranslatedPinPng: decoded bitmap has zero dimensions { w: ${bitmap.width}, h: ${bitmap.height} }`);
        }
        ctx.drawImage(bitmap, 0, 0, width, height);

        // 在其上绘制显式传入的 translated overlay
        if (overlay) {
            // 兜底快照必须在画译文之前取，否则会把译文一起采进去
            const pixels = imageData || ctx.getImageData(0, 0, width, height);
            annot.renderOverlaySnapshotTo(overlay, ctx, width, height, {imageData: pixels, canvas: bitmap});
        }
    } finally {
        bitmap.close?.();
    }

    // 编码 PNG
    const outBlob = await new Promise((resolve) => canvas.toBlob(resolve, 'image/png'));
    if (!outBlob) {
        throw new Error('composeTranslatedPinPng: toBlob returned null');
    }
    return new Uint8Array(await outBlob.arrayBuffer());
}

/** 返回原生取消的完成结果，跨窗口交接必须等待 true；普通 ESC 可忽略返回值。 */
export function doCancel() {
    if (ss.cancelInProgress) {
        console.warn('[screenshot] doCancel: cancelInProgress still true, ignoring');
        return Promise.resolve(false);
    }
    // 先失效会话内的 OCR/翻译回调，避免 hide 后旧结果再写回图层。
    ss.selectionRevision++;
    ss.translationRevision++;
    // Task 6: 取消在途 OCR 请求
    cancelActiveOcr();
    ss.cancelInProgress = true;
    setTimeout(() => {
        ss.cancelInProgress = false;
    }, 2000);
    console.info('[screenshot] cancel');
    const source = ss.editorSession.source;
    try {
        hideSelLoading();
    } catch (e) {
        console.warn('[screenshot] hideSelLoading failed', e);
    }
    // 0.23.19-fix：整体取消路径收起自定义 tooltip——ESC 整体退出的
    // stopPropagation 会跳过 tooltip 自己的 ESC 收起监听，气泡不应残留。
    try {
        hideSsTooltip();
    } catch (e) {
        console.warn('[screenshot] hideSsTooltip on cancel failed', e);
    }
    // 0.15.7：长截图状态清理
    if (source === IMAGE_SOURCE.LONG_SCREENSHOT && (ss.scrollSession.active || ss._imagePan)) {
        // 异步清理，不阻塞 cancel；入口由长截图 session 唯一提供。
        Promise.resolve(ss.scrollSession.exit(false)).catch(() => {
        });
    }
    // 0.23.19-fix：路由判定抽至 ss-editor-policy.cancelIsImageEditorSession（行为测试）。
    // body 的编辑器标记兜底——编辑器会话中的拖选中断（abortSelectionInteraction）
    // 曾把 source 翻写成 screenshot，导致取消走截图分支、绕过 restore_demoted_pin。
    if (cancelIsImageEditorSession(source, document.body.classList.contains('image-editor-mode'))) {
        const binding = ss.editorSession.binding;
        // 取消可能发生在图片解码或 DPI 稳定前，迟到的回调不能重新打开画布。
        ss._loadGen++;
        cleanupCanvasVisuals();
        return imageEditorCancel(binding).then(() => true, e => {console.error('[image-editor] cancel 失败', e); return false;});
    } else if (ss.isAnnotating) {
        cleanupCanvasVisuals();
        return screenshotCancel().then(() => true, e => {console.error('[screenshot] screenshotCancel 失败', e); return false;});
    } else {
        cleanupCanvasVisuals();
        return hideScreenshotOverlay().then(() => true, e => {console.error('[screenshot] hideScreenshotOverlay 失败', e); return false;});
    }
}

/** 判断是否有主动召唤出的交互面板/输入态。 */
export function hasActivePanel() {
    if (document.getElementById('qr-panel') || document.getElementById('screenshot-layout-editor') || ss._actionMenuVisible?.()) return true;
    if (document.getElementById('ocr-panel')) return true;
    if (document.querySelector('.text-annot-input')) return true;
    // 0.15.11：水印/文字配置移至 sub-panel，检查 sub-panel 是否可见
    const subPanel = document.getElementById('sub-panel');
    if (subPanel && !subPanel.classList.contains('hidden')) return true;
    const overlay = annot.getOverlay();
    if (overlay && overlay.mode !== null) return true;
    return false;
}
