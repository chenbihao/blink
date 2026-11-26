//! 截图 overlay OCR 面板 + 翻译 + UI helpers（0.14.6 §4 拆分）。
//!
//! 包含：
//! - UI helpers：showSelLoading / hideSelLoading / showTransientHint / updateOutputButtonsDisabled 等
//! - OCR actions：doIdentifySelection / doOverlayTranslate / doPanelToggle
//! - OCR core：_runOcrFresh / activateOverlay / requestOverlayTranslation / translateOverlayLines
//! - OCR panel：showOcrResult（面板 DOM 创建 + tab 切换 + 翻译 + 拖动）

import {ss} from './ss-state.js';
import {redrawAnnotFull} from './ss-draw.js';
import {applyFloatingUiScale, findDisplayCssAt, positionResultPanel} from './ss-display.js';
import {cssPointToScreen, cssRectToBitmap, uiScaleAtCss} from './ss-selection-geometry.js';
import {enterReadingMode} from './ss-reading.js';
import * as annot from './annotation-engine.js';
import {copyToClipboard, ocrImage, screenshotPinRefresh, translateLines, translateText,} from '../shared/api.js';
import {commandErrorText, normalizeError} from '../shared/tauri.js';
import {cleanupCanvasVisuals, composeTranslatedPinPng} from './ss-output.js';
import {clampPanelToMonitor, computeResizedPanel} from './ss-panel-resize.js';
import {updateOcrButtonBusy} from './ss-ocr-busy.js';

// ════════════════════════════════════════════════════════════
//  OCR Request Cancellation (Task 6)
// ════════════════════════════════════════════════════════════

/**
 * 取消当前 active OCR 请求（如果有）。
 *
 * 在以下节点调用：
 * - ESC
 * - 重选
 * - exitAnnotationMode
 * - reset session
 * - 新截图 session
 * - overlay hide
 * - prewarm 被替换
 *
 * 旧请求的 finally 只能清理自己的 loading/ocrBusy，
 * 不得修改新 session 的 DOM/overlay/translation/pin。
 */
export function cancelActiveOcr() {
    if (ss.activeOcrHandle) {
        const handle = ss.activeOcrHandle;
        ss.activeOcrHandle = null;
        handle.cancel().catch(() => {
        });
    }
    // 同时取消预热（如果有）
    if (ss.ocrPrewarm) {
        ss.ocrPrewarm = null;
    }
    // 预热在途标志一并清除，呼吸动效同步熄灭
    if (ss.ocrPrewarmActive) {
        ss.ocrPrewarmActive = false;
        updateOcrButtonBusy();
    }
}

// ════════════════════════════════════════════════════════════
//  UI Helpers
// ════════════════════════════════════════════════════════════

/** 有效文本判断：空字符串和纯空白都视为未翻译。 */
export function hasText(value) {
    return typeof value === 'string' && value.trim().length > 0;
}

/**
 * 提取后端下发的字号参考高度（`OcrLine.font_height`，JSON 字段 `font_h`）与
 * OCR 结果 → overlay 行数组（`toOverlayLines`）已移入 annotation-engine.js——
 * 识别/翻译嵌图/静默划词（截图窗口）与 pin 右键翻译覆盖（pin 窗口）两窗口共用，
 * 避免 char_boxes→line_index 映射语义双份漂移。
 * 0.29.4：`resolveOverlayStyle`（「翻译图层颜色渲染」配置值 → 图层配色样式）与之同源，
 * 实现在 overlay-ink-color.js，经 annotation-engine 透传。
 */
import {toOverlayLines, resolveOverlayStyle} from './annotation-engine.js';

/**
 * 0.29.4：按「翻译图层颜色渲染」设置得到图层配色样式。
 * 配置值 → 样式的换算只在 resolveOverlayStyle 一处；配置尚未加载或读取失败时
 * ss.screenshotConfig 保持默认值，即安全默认（模糊背景）。
 */
function overlayStyleFromConfig() {
    return resolveOverlayStyle(ss.screenshotConfig?.translateOverlayStyle);
}

/**
 * 0.29.4：设置变更后把新样式套到已存在的图层（无图层或样式未变时无操作）。
 * 由 index.js 在截图配置加载/重载完成后调用。
 *
 * 算法增强档的背景策略是用户在 OCR 面板里的临时选择，配置重载不该冲掉它——所以
 * 目标是算法增强档时只同步字色模式；目标是模糊背景档时底固定为模糊，两个维度一起落。
 */
export function applyOverlayStyleFromConfig() {
    if (!annot.hasOverlay()) return;
    const style = overlayStyleFromConfig();
    annot.setOverlayStyle(style.inkMode === 'neutral' ? style : {inkMode: style.inkMode});
    syncBgStrategyVisibility();
}

/**
 * 0.29.4：「模糊背景」档的底固定为高斯模糊，背景策略下拉无意义 → 整项隐藏；
 * 算法增强档恢复可见。面板不存在时无操作。
 */
function syncBgStrategyVisibility(panel = document.getElementById('ocr-panel')) {
    const item = panel ? panel.querySelector('.ocr-adv-bg') : null;
    if (item) {
        item.classList.toggle('hidden', (annot.getOverlay()?.inkMode ?? 'sampled') === 'neutral');
    }
}

export function showSelLoading(text) {
    const el = document.getElementById('sel-loading');
    if (!el || !ss.selCss) return;
    const label = el.querySelector('.sel-loading-text');
    if (label) label.textContent = text;
    const cx = ss.selCss.x + ss.selCss.w / 2;
    const cy = ss.selCss.y + ss.selCss.h / 2;
    el.style.left = cx + 'px';
    el.style.top = cy + 'px';
    // 0.23.18：按选区中心所在屏做视觉补偿（spec-frontend §5.6，与 showTransientHint /
    // sizeHint / magnifier 同一契约）。translate 的百分比基于未缩放盒宽，元素中心
    // 仍精确落在 (left, top)，无需改定位逻辑。
    const meta = window.__blinkScreenMeta || {vx: 0, vy: 0};
    const uiScale = uiScaleAtCss(cx, cy, meta);
    el.style.transform = `translate(-50%, -50%) scale(${uiScale})`;
    el.hidden = false;
}

export function hideSelLoading() {
    const el = document.getElementById('sel-loading');
    if (el) el.hidden = true;
}

/** 简易临时提示(选区附近,自动消失)。0.19.16：DPI 适配。
 *  0.22.10：视觉走 #error-hint toast 基类，错误态切 .ss-toast-error class，不再 inline 硬色。
 *  duration 可自定义（长文案的降级提示等需要更长停留时间）。
 *  0.29.3：无选区时（选区前取色按 C 复制等）切 .ss-toast-compact 紧凑样式，
 *  并锚定最后指针位置所在屏定位（此前固定弹在 overlay 视口正中且无 DPI 补偿）。 */
export function showTransientHint(msg, {isError = false, duration = 2000} = {}) {
    const {errorHint, selCss} = ss;
    errorHint.textContent = msg;
    errorHint.classList.remove('hidden');
    errorHint.classList.toggle('ss-toast-error', isError);
    errorHint.classList.toggle('ss-toast-compact', !selCss);
    errorHint.style.left = '-9999px';
    errorHint.style.top = '-9999px';
    errorHint.style.transform = 'none';

    requestAnimationFrame(() => {
        const MARGIN = 8;
        if (selCss) {
            // 0.19.16：按选区中心所在屏计算 uiScale，保证提示文字物理尺寸跨屏一致
            const meta = window.__blinkScreenMeta || {vx: 0, vy: 0};
            const cx = selCss.x + selCss.w / 2;
            const cy = selCss.y + selCss.h / 2;
            const uiScale = uiScaleAtCss(cx, cy, meta);
            errorHint.style.transformOrigin = 'top left';
            errorHint.style.transform = `scale(${uiScale})`;
            const ew = errorHint.offsetWidth * uiScale;
            const eh = errorHint.offsetHeight * uiScale;
            const mon = findDisplayCssAt(cx, cy);
            let left = selCss.x + (selCss.w - ew) / 2;
            left = Math.max(mon.x + MARGIN, Math.min(left, mon.x + mon.w - ew - MARGIN));
            let top = selCss.y - eh - MARGIN;
            if (top < mon.y + MARGIN) {
                top = selCss.y + selCss.h + MARGIN;
            }
            errorHint.style.left = left + 'px';
            errorHint.style.top = top + 'px';
        } else {
            // 0.29.3：无选区（选区前取色 / 取色器跟随）——此前固定 50%/50% 是整个
            // overlay 视口（多屏拼接）的中心且无 scale 补偿，混合 DPI 下会弹错屏、
            // 物理尺寸跨屏不一致。改为锚定最后指针位置（_lastMagnifierPos 由
            // mousemove 维护），按所在屏做视觉补偿（spec-frontend §5.6，与 selCss
            // 分支同一契约）；水平居中于指针，垂直放指针上方（放大镜固定在右下，
            // 避免遮挡），空间不足时 clamp 在该屏内。
            const anchor = ss._lastMagnifierPos
                || {x: window.innerWidth / 2, y: window.innerHeight / 2};
            const meta = window.__blinkScreenMeta || {vx: 0, vy: 0};
            const uiScale = uiScaleAtCss(anchor.x, anchor.y, meta);
            errorHint.style.transformOrigin = 'top left';
            errorHint.style.transform = `scale(${uiScale})`;
            const ew = errorHint.offsetWidth * uiScale;
            const eh = errorHint.offsetHeight * uiScale;
            const mon = findDisplayCssAt(anchor.x, anchor.y);
            let left = anchor.x - ew / 2;
            left = Math.max(mon.x + MARGIN, Math.min(left, mon.x + mon.w - ew - MARGIN));
            let top = anchor.y - eh - MARGIN;
            if (top < mon.y + MARGIN) top = mon.y + MARGIN;
            errorHint.style.left = left + 'px';
            errorHint.style.top = top + 'px';
        }
    });

    setTimeout(() => {
        errorHint.classList.add('hidden');
        errorHint.classList.remove('ss-toast-error');
        errorHint.classList.remove('ss-toast-compact');
        errorHint.style.transform = '';
    }, duration);
}

export function updateOutputButtonsDisabled() {
    const overlay = annot.getOverlay();
    const disabled = ss.ocrBusy || (ss.translationBusy && overlay && overlay.mode === 'translated');
    ['btn-save', 'btn-pin', 'btn-copy'].forEach((id) => {
        const btn = document.getElementById(id);
        if (btn) btn.disabled = disabled;
    });
    // OCR 按钮呼吸动效随 ocrBusy/ocrPrewarmActive 翻转（所有忙碌态翻转都经过这里）
    updateOcrButtonBusy();
}

/** 工具栏「识别」/「翻译」按钮高亮态：有面板跟随 tab；无面板跟随 overlay mode
 *  （0.29.2 起翻译按钮只挂译文图层，仅图层模式下也要有激活反馈）。 */
export function updateToolbarButtonActive() {
    const panel = document.getElementById('ocr-panel');
    const btnOcr = document.getElementById('btn-ocr');
    const btnTr = document.getElementById('btn-translate');
    if (!panel) {
        const overlay = annot.getOverlay();
        const translated = !!(overlay && overlay.mode === 'translated');
        if (btnOcr) btnOcr.classList.remove('active');
        if (btnTr) btnTr.classList.toggle('active', translated);
        return;
    }
    const tabTranslated = panel.querySelector('.ocr-tab[data-tab="translated"]');
    const isTranslatedActive = tabTranslated && tabTranslated.classList.contains('active');
    if (btnOcr) btnOcr.classList.toggle('active', !isTranslatedActive);
    if (btnTr) btnTr.classList.toggle('active', isTranslatedActive);
}

/** 把 overlay 里已经翻译好的 line.dstText 回填到面板译文 textarea。 */
export function syncPanelTranslatedFromOverlay() {
    const overlay = annot.getOverlay();
    const translatedReady = !!(overlay && overlay.lines.length > 0 && overlay.lines.every((line) => hasText(line.dstText)));
    const panel = document.getElementById('ocr-panel');
    if (!translatedReady || !panel) return;
    const translatedTa = panel.querySelector('#ocr-textarea-translated');
    if (!translatedTa || translatedTa.getAttribute('data-loading') === 'true') return;
    translatedTa.value = overlay.lines.map((line) => line.dstText).join('\n');
    translatedTa.removeAttribute('data-stale');
    const tab = panel.querySelector('.ocr-tab[data-tab="translated"]');
    if (tab) tab.removeAttribute('data-stale');
    // 翻译就绪后按钮统一变"重新翻译"。覆盖工具栏[翻译]直达路径——该路径走
    // requestOverlayTranslation（不经过面板 doTranslate 的轮询），按钮文案不会自更新
    const btn = panel.querySelector('#ocr-translate');
    if (btn) {
        btn.textContent = '重新翻译';
        btn.disabled = false;
    }
    updatePanelEngineBadge();
}

/**
 * 更新 OCR 面板顶部引擎徽标：原文 tab 显示 OCR 引擎，译文 tab 显示实际翻译供应商
 * （`ss.translateEngine` 由插件 desc 带出，降级时含"已降级"标记——方便用户发现降级）。
 */
function updatePanelEngineBadge() {
    const panel = document.getElementById('ocr-panel');
    const badge = panel?.querySelector('.ocr-engine-badge');
    if (!badge) return;
    const tabTranslated = panel.querySelector('.ocr-tab[data-tab="translated"]');
    const onTranslated = !!(tabTranslated && tabTranslated.classList.contains('active'));

    if (onTranslated) {
        if (ss.translateEngine) {
            badge.textContent = `翻译：${ss.translateEngine}`;
            badge.title = ss.translateEngine;
            badge.hidden = false;
        } else {
            badge.hidden = true;
        }
        return;
    }

    const result = ss.ocrResultCache;
    const used = result && result.backend_used;
    if (used === 'paddleocr') {
        badge.textContent = 'PaddleOCR（本地）';
        badge.hidden = false;
    } else if (used === 'windows') {
        badge.textContent = 'Windows OCR';
        badge.hidden = false;
    } else {
        badge.hidden = true;
    }
    if (!badge.hidden && result?.backend_fallback_reason) {
        badge.title = `已回退：${result.backend_fallback_reason}`;
    } else {
        badge.title = '';
    }
}

/** 兼容包装：同步工具栏按钮 + 面板译文。 */
export function updateOverlayButtonsActive() {
    updateToolbarButtonActive();
    syncPanelTranslatedFromOverlay();
}

function tracing_debug(msg, extra) {
    console.info('[screenshot] ' + msg, extra || '');
}

// ════════════════════════════════════════════════════════════
//  OCR Actions
// ════════════════════════════════════════════════════════════

/**
 * 点[识别]——OCR → 面板（原文 tab），图上不嵌字。
 * 首次点 → OCR → 面板展开；面板已开 + 原文 tab → 关闭面板；
 * 面板已开 + 译文 tab → 切到原文 tab + 清 overlay + 隐藏 adv。
 */
export function doIdentifySelection() {
    if (!ss.selCss) return;
    const existingPanel = document.getElementById('ocr-panel');
    if (existingPanel && ss.ocrResultCache) {
        const tabSource = existingPanel.querySelector('.ocr-tab[data-tab="source"]');
        const isSourceActive = tabSource && tabSource.classList.contains('active');
        if (isSourceActive) {
            existingPanel.remove();
            annot.setOverlayMode(null);
            redrawAnnotFull();
            updateToolbarButtonActive();
        } else {
            annot.setOverlayMode(null);
            redrawAnnotFull();
            const adv = existingPanel.querySelector('.ocr-panel-adv');
            if (adv) adv.classList.add('hidden');
            if (tabSource) tabSource.click();
        }
        return;
    }
    ss.ocrBusy = true;
    updateOutputButtonsDisabled();
    showSelLoading('识别中…');
    const revision = ss.selectionRevision;
    const onResult = (result) => {
        if (revision !== ss.selectionRevision) return;
        activateOverlay(result, {
            showOverlay: false,
            panelTab: 'source',
            openPanel: true,
            autoTranslate: false,
        });
        ss.ocrBusy = false;
        updateOutputButtonsDisabled();
        hideSelLoading();
    };
    if (ss.ocrPrewarm) {
        console.debug('[screenshot] doIdentify 走预热缓存');
        ss.ocrPrewarm.then((result) => {
            if (revision !== ss.selectionRevision) return;
            if (result) {
                onResult(result);
                return;
            }
            _runOcrFresh({kind: 'identify', revision});
        }).catch((err) => {
            if (revision !== ss.selectionRevision) return;
            console.error('[screenshot] OCR 预热 Promise 异常', err);
            ss.ocrBusy = false;
            updateOutputButtonsDisabled();
            hideSelLoading();
            showTransientHint(commandErrorText(err, '识别失败'), {isError: true});
        });
        return;
    }
    _runOcrFresh({kind: 'identify', revision});
}

/**
 * 点[翻译]——OCR + 翻译 → overlay 嵌译文图层。0.29.2 起只管图层：不开/不关面板，
 * 面板归[识别]按钮（doPanelToggle）与面板自身 X。
 * toggle 语义按 overlay mode：译文图层显示中再点 → 关图层（面板不动）；
 * 已有识别结果 → 直接挂图层、缺译文补翻译，不重跑 OCR。
 */
export function doOverlayTranslate() {
    ss.resultPanel = 'ocr';
    ss._closeQrPanel?.();
    if (!ss.selCss) return;
    const overlay = annot.getOverlay();
    if (overlay && overlay.mode === 'translated') {
        annot.setOverlayMode(null);
        redrawAnnotFull();
        updateToolbarButtonActive();
        return;
    }
    if (overlay && overlay.lines.length > 0 && ss.ocrResultCache) {
        annot.setOverlayMode('translated');
        redrawAnnotFull();
        updateToolbarButtonActive();
        if (overlay.lines.some((l) => !hasText(l.dstText))) requestOverlayTranslation();
        return;
    }
    ss.ocrBusy = true;
    updateOutputButtonsDisabled();
    showSelLoading('识别中…');
    const revision = ss.selectionRevision;
    const onResult = (result) => {
        if (revision !== ss.selectionRevision) return;
        activateOverlay(result, {
            showOverlay: true,
            panelTab: 'translated',
            openPanel: false,
            autoTranslate: true,
        });
        ss.ocrBusy = false;
        updateOutputButtonsDisabled();
    };
    if (ss.ocrPrewarm) {
        console.debug('[screenshot] doTranslate 走预热缓存');
        ss.ocrPrewarm.then((result) => {
            if (revision !== ss.selectionRevision) return;
            if (result) {
                onResult(result);
                return;
            }
            _runOcrFresh({kind: 'translate', revision});
        }).catch((err) => {
            if (revision !== ss.selectionRevision) return;
            console.error('[screenshot] OCR 预热 Promise 异常', err);
            ss.ocrBusy = false;
            updateOutputButtonsDisabled();
            hideSelLoading();
            showTransientHint(commandErrorText(err, '识别失败'), {isError: true});
        });
        return;
    }
    _runOcrFresh({kind: 'translate', revision});
}

// 保留旧名字作为别名
export const doOcrSelection = doIdentifySelection;
export const doTranslateSelection = doOverlayTranslate;

/**
 * 点[翻译并 pin]——立即 pin 原图 + 后台翻译 + 翻译完原地替换。
 * 0.19.16：重写为 job-local 合成链路，不再依赖全局 annotCanvas 做第二次合成。
 *
 * 核心改进：
 * - 启动时保存 editor epoch；
 * - 第一次 Pin 前生成 job-local rawPng（底图 + 标注，排除翻译 overlay）；
 * - 第二次合成使用独立 composeTranslatedPinPng，不读取 ss.annotCanvas；
 * - finally 中仅当 epoch 仍匹配时才清理 canvas 和 pending 状态。
 *
 * 时序：
 * 1. 合成原图 PNG（不嵌译文）→ screenshotPin(showTranslating=true) → 关 overlay
 * 2. 后台：OCR（命中预热或 fresh）→ translateLines → composeTranslatedPinPng → screenshotPinRefresh
 * 3. 翻译失败/超时：隐藏指示器，pin 保持原图
 */
export async function doTranslateAndPin() {
    if (!ss.selCss || ss.sent) return;
    if (ss._translateAndPinPending) return;

    ss._translateAndPinPending = true;
    const jobEpoch = ss.editorSession.epoch;
    // 0.29.4：任务自持的像素快照（前端 spec §5.1）——二次合成的采样只用它，不再读截图
    // 会话的全局像素：任何 await 之后会话都可能已重置/重选，全局像素已换成别的图。
    // ImageData 由 getImageData 产生且引擎从不改写，持有引用即持有快照。
    const jobImageData = annot.getCropImageData();
    let rawPng = null;
    let pinned = false;
    let jobWidth = 0;
    let jobHeight = 0;

    try {
        // ── Step 1: 立即 pin 原图 ──
        const meta = window.__blinkScreenMeta || {vx: 0, vy: 0};
        const screenPos = ss.editorSession.canvasBacked
            ? {x: ss.editorSession.screenX || ss.scrollBandX, y: ss.editorSession.screenY || ss.scrollBandY}
            : cssPointToScreen(ss.selCss.x, ss.selCss.y, meta);
        const screenX = screenPos.x;
        const screenY = screenPos.y;

        // 临时关闭 overlay mode 合成原图（不嵌译文层）
        const savedMode = annot.getOverlay()?.mode || null;
        if (savedMode) annot.setOverlayMode(null);

        rawPng = await ss._compositeSelection();

        // 恢复 overlay mode（后台翻译时要用来画译文）
        if (savedMode) annot.setOverlayMode(savedMode);

        if (!rawPng) {
            showTransientHint('合成截图失败', {isError: true});
            return;
        }

        // 记录合成尺寸供第二次 job-local 合成使用
        if (ss.editorSession.canvasBacked) {
            jobWidth = ss.editorSession.baseCanvas.width;
            jobHeight = ss.editorSession.baseCanvas.height;
        } else {
            const bmp = cssRectToBitmap(ss.selCss, meta);
            jobWidth = bmp.w;
            jobHeight = bmp.h;
        }

        // pin 原图 + 显示翻译中指示器（screenshot_pin 内部会关 overlay）
        await ss._outputEditorPng('pin', rawPng, screenX, screenY, true);
        pinned = true;

        // ── Step 2: 后台 OCR + 翻译 + 合成 + 替换 ──

        // 2a. 获取 OCR 结果（优先已有 overlay → 预热 → fresh）
        let ocrResult = null;
        const existingOverlay = annot.getOverlay();
        if (existingOverlay && existingOverlay.lines.length > 0 && ss.ocrResultCache) {
            ocrResult = ss.ocrResultCache;
        }

        if (!ocrResult && ss.ocrPrewarm) {
            try {
                ocrResult = await ss.ocrPrewarm;
            } catch (e) {
                console.warn('[screenshot] translateAndPin: OCR 预热失败', e);
            }
        }

        if (!ocrResult) {
            // Fresh OCR：复用已合成的原图 PNG
            // Task 6: 使用 handle 接口，支持取消
            const handle = ocrImage(rawPng, ss.editorSession.epoch, ss.selectionRevision);
            ss.activeOcrHandle = handle;
            try {
                const {result} = await handle.promise;
                ocrResult = result;
            } finally {
                if (ss.activeOcrHandle === handle) {
                    ss.activeOcrHandle = null;
                }
            }
        }

        if (!ocrResult || !ocrResult.lines || ocrResult.lines.length === 0) {
            // 未识别到文字：隐藏指示器，保持原图
            await screenshotPinRefresh(rawPng, false).catch(() => {
            });
            return;
        }

        const lines = toOverlayLines(ocrResult);
        if (lines.length === 0) {
            await screenshotPinRefresh(rawPng, false).catch(() => {
            });
            return;
        }

        // 2b. 构造任务局部 overlay（最终 Pin 合成以此为准；配色样式跟随设置，0.29.4 起不再写死平均色）
        const jobOverlay = {
            lines: lines.map((l) => ({...l, dstText: null, bgColor: null, inkColor: null})),
            mode: 'translated',
            ...overlayStyleFromConfig(),
            fontScale: 1.0,
            showOriginal: false,
            translationTargetLang: null,
        };

        // 同步更新当前 annot overlay（如果 UI 尚未被重置）
        if (ss.editorSession.epoch === jobEpoch) {
            annot.setOverlay({
                lines: jobOverlay.lines.map((l) => ({...l})),
                mode: 'translated',
            });
            ss.ocrResultCache = ocrResult;
        }

        // 2c. 翻译（0.25 起返回 {lines, engine, failed}；全失败时 reject）
        const srcs = lines.map((ln) => ln.srcText);
        let translations;
        try {
            translations = (await translateLines(srcs, null)).lines;
        } catch (e) {
            console.warn('[screenshot] translateAndPin: translateLines 失败，降级逐行', e);
            translations = [];
            for (let i = 0; i < srcs.length; i++) {
                try {
                    translations.push(await translateText(srcs[i], null));
                } catch (_) {
                    translations.push(srcs[i]);
                }
            }
        }

        // 2d. 回填译文到 job-local overlay
        for (let i = 0; i < Math.min(translations.length, jobOverlay.lines.length); i++) {
            jobOverlay.lines[i].dstText = translations[i];
        }

        // 同步更新 UI（如果当前 epoch 仍匹配）
        if (ss.editorSession.epoch === jobEpoch) {
            annot.setOverlayTranslations(translations, null);
            redrawAnnotFull();
        }

        // 2e. 用 job-local 合成链路生成译文 PNG（不依赖 ss.annotCanvas；像素源用任务自持快照）
        const translatedPng = await composeTranslatedPinPng({
            rawPng,
            overlay: jobOverlay,
            width: jobWidth,
            height: jobHeight,
            imageData: jobImageData,
        });

        if (!translatedPng) {
            // 合成失败：隐藏指示器，保持原图
            await screenshotPinRefresh(rawPng, false).catch(() => {
            });
            return;
        }

        // 2f. 原地替换 pin 图片 + 隐藏指示器
        await screenshotPinRefresh(translatedPng, false);

    } catch (e) {
        console.error('[screenshot] translateAndPin 失败', e);
        // 翻译失败/超时：隐藏指示器，pin 保持原图
        if (pinned && rawPng) {
            await screenshotPinRefresh(rawPng, false).catch(() => {
            });
        }
    } finally {
        // 只有当前 editor epoch 仍等于任务启动 epoch 时才清理
        if (ss.editorSession.epoch === jobEpoch) {
            ss._translateAndPinPending = false;
            cleanupCanvasVisuals();
        } else {
            // 新会话已开始，旧任务不清理新 canvas，也不改 pending 状态
            console.debug('[screenshot] translateAndPin: epoch mismatch, skipping cleanup', {
                jobEpoch, currentEpoch: ss.editorSession.epoch,
            });
        }
    }
}

/** 提取文字入口：打开/关闭 OCR 面板抽屉。 */
export function doPanelToggle() {
    ss.resultPanel = 'ocr';
    ss._closeQrPanel?.();
    const panel = document.getElementById('ocr-panel');
    if (panel) {
        panel.remove();
        updateToolbarButtonActive();
        return;
    }
    if (ss.ocrResultCache) {
        // 0.29.2：译文图层显示中开面板 → 落译文 tab（与屏上内容一致，译文区由
        // showOcrResult 从 overlay 回填）；否则原文 tab。均不重跑 OCR。
        const overlay = annot.getOverlay();
        showOcrResult(ss.ocrResultCache, {tab: overlay && overlay.mode === 'translated' ? 'translated' : 'source'});
        updateToolbarButtonActive();
    } else {
        doIdentifySelection();
    }
}

// ════════════════════════════════════════════════════════════
//  OCR Core
// ════════════════════════════════════════════════════════════

/** 走完整合成 → OCR → 展示的正常路径(预热未开或失败时兜底)。 */
function _runOcrFresh(opts = {}) {
    const kind = opts.kind || 'identify';
    const revision = opts.revision ?? ss.selectionRevision;
    showSelLoading('识别中…');
    if (typeof ss._compositeSelection !== 'function') return;
    ss._compositeSelection((pngBytes) => {
        // Task 6: 同步产生 requestId，立即暴露 cancel()
        const handle = ocrImage(pngBytes, ss.editorSession.epoch, revision);
        ss.activeOcrHandle = handle;

        handle.promise
            .then(({result}) => {
                // 旧请求的 finally 会清理 activeOcrHandle
                if (revision !== ss.selectionRevision) {
                    console.debug('[screenshot] 丢弃旧选区 OCR 结果', {revision, current: ss.selectionRevision});
                    return;
                }
                if (kind === 'translate') {
                    showSelLoading('翻译中…');
                    activateOverlay(result, {
                        showOverlay: true,
                        panelTab: 'translated',
                        openPanel: false,
                        autoTranslate: true,
                    });
                } else {
                    hideSelLoading();
                    activateOverlay(result, {
                        showOverlay: false,
                        panelTab: 'source',
                        openPanel: true,
                        autoTranslate: false,
                    });
                }
            })
            .catch((rawErr) => {
                const err = normalizeError(rawErr);
                if (revision === ss.selectionRevision) {
                    showTransientHint(
                        err.retryable ? commandErrorText(err, '识别失败，可重试') : commandErrorText(err, '识别失败'),
                        {isError: true},
                    );
                }
                hideSelLoading();
                console.error(`[screenshot] ocr 失败 [${err.code}] ${err.message}`);
            })
            .finally(() => {
                // 只有当当前 handle 仍是自己时才清理
                if (ss.activeOcrHandle === handle) {
                    ss.activeOcrHandle = null;
                }
                if (revision === ss.selectionRevision) {
                    ss.ocrBusy = false;
                    updateOutputButtonsDisabled();
                }
            });
    });
}

/**
 * 预热 OCR 成功后的静默激活（0.24.x）：不开面板、不弹 loading/提示，
 * 直接挂 overlay 行数据（mode=null，图上不画任何可见文字）并进入划词模式。
 *
 * 跳过条件：
 * - 无选区 / 无有效文字行 → 完全静默（点[识别]时仍有正常重试路径）
 * - ss.ocrBusy：用户已点[识别]/[翻译]正在等待本预热结果，交给 activateOverlay 走面板链路
 * - ss.reading：划词已激活（同一结果），不重复进入以免清掉用户已划的选区
 * - canvas 编辑器（长图/剪贴板/钉图）：左键拖拽 = 平移图像，划词层会拦截点击
 *   导致平移失效，且平移后 hit-canvas 错位——只保留预热缓存，不静默激活
 */
export function activateSilentOcrReading(result) {
    if (!ss.selCss || !result || ss.ocrBusy || ss.reading) return;
    if (ss.editorSession?.canvasBacked) return;
    const nonEmpty = toOverlayLines(result);
    if (nonEmpty.length === 0) return;
    console.debug('[screenshot] 预热 OCR 静默激活划词', {lines: nonEmpty.length});
    ss.ocrResultCache = result;
    annot.setOverlay({
        lines: nonEmpty,
        mode: null,
        ...overlayStyleFromConfig(),
    });
    enterReadingMode(result);
}

/** 把 OCR 结果落地为 overlayLayer + reading + 面板。 */
function activateOverlay(result, opts = {}) {
    const nonEmpty = toOverlayLines(result);
    if (nonEmpty.length === 0) {
        showTransientHint('未识别到文字');
        return false;
    }
    const mode = opts.showOverlay ? (opts.panelTab === 'translated' ? 'translated' : 'source') : null;
    annot.setOverlay({
        lines: nonEmpty,
        mode,
        ...overlayStyleFromConfig(),
    });
    ss.ocrResultCache = result;
    // 新 OCR 结果 → 旧译文与引擎/错误信息作废（译文徽标、失败提示不残留）
    ss.translateEngine = null;
    ss.lastTranslateError = null;
    // 划词已激活（如预热静默激活过）则不重建，保留用户已划的选区
    if (!ss.reading && result && Array.isArray(result.words) && result.words.length > 0) {
        enterReadingMode(result);
    }
    redrawAnnotFull();
    updateOverlayButtonsActive();
    if (opts.openPanel) {
        showOcrResult(result, {tab: opts.panelTab || 'source', showOverlay: opts.showOverlay});
    }
    if (opts.autoTranslate) {
        requestOverlayTranslation();
    }
    // 显式 PaddleOCR 环境未安装降级 WinRT 的用户提示（后端随成功结果注入）。
    // 非错误态 + 长文案给更长停留时间；auto 模式降级不注入提示、不打扰。
    if (result?.backend_degrade_hint) {
        showTransientHint(result.backend_degrade_hint, {duration: 4500});
    }
    return true;
}

function requestOverlayTranslation(targetLang) {
    const revision = ++ss.translationRevision;
    ss.translationBusy = true;
    ss.lastTranslateError = null;
    updateOutputButtonsDisabled();
    // 互斥：doTranslate 路径已激活 canvas loading (Loading B) 时，
    // 跳过 DOM spinner (Loading A)；仅 0.15 redo 路径（无 canvas loading）才用 DOM spinner。
    const useOverlayLoading = annot.isOverlayLoading();
    if (!useOverlayLoading) showSelLoading('翻译中…');
    translateOverlayLines(targetLang, revision)
        .catch((e) => {
            if (revision !== ss.translationRevision) return;
            ss.lastTranslateError = commandErrorText(e, '翻译失败');
            showTransientHint(ss.lastTranslateError, {isError: true, duration: 3000});
            console.error('[screenshot] overlay translate 失败', e);
            // 自动路径（工具栏[翻译]直达，无 doTranslate 轮询）在译文区直接呈现失败原因；
            // doTranslate 路径（data-loading=true）由其轮询负责展示
            const panel = document.getElementById('ocr-panel');
            const translatedTa = panel?.querySelector('#ocr-textarea-translated');
            if (translatedTa
                && translatedTa.getAttribute('data-loading') !== 'true'
                && !hasText(translatedTa.value)) {
                translatedTa.value = `翻译失败：${ss.lastTranslateError}`;
                translatedTa.setAttribute('data-stale', 'true');
            }
        })
        .finally(() => {
            if (revision !== ss.translationRevision) return;
            ss.translationBusy = false;
            updateOutputButtonsDisabled();
            // 面板可能已被 ESC/会话退出移除；loading 属于翻译任务，
            // 由任务的 finally 收口，不再依赖面板局部轮询存活。
            if (annot.isOverlayLoading()) annot.setOverlayLoading(false);
            if (!useOverlayLoading) hideSelLoading();
        });
}

/** 分批翻译的批大小：每批一次插件请求（命令侧批内去重 + tag 合并）。大选区单次
 *  巨批会撞插件 manifest 超时后回退逐行 N 次请求；分批后每批预算独立、批间可
 *  中断、逐批渐进上屏（0.29.2）。 */
const TRANSLATE_CHUNK_SIZE = 20;

async function translateOverlayLines(targetLang, revision = ++ss.translationRevision) {
    const selectionAtStart = ss.selectionRevision;
    const current = annot.getOverlay();
    if (!current || current.lines.length === 0) return;
    const srcs = current.lines.map((l) => hasText(l.dstText) ? '' : (l.srcText || ''));
    const needIdxs = srcs.map((s, i) => hasText(s) ? i : -1).filter((i) => i >= 0);
    const needCount = needIdxs.length;
    if (needCount === 0) return;

    // 0.29.2：每个 await 之后都校验版本号（ESC/重选/新任务都会递增），过期立即中止。
    // 旧实现的逐行回退只在全部结束后校验，取消后仍逐行占用插件唯一并发槽，
    // 导致后续新翻译被"插件忙"拒绝。
    const stale = () => selectionAtStart !== ss.selectionRevision || revision !== ss.translationRevision;
    const abortIfStale = () => {
        if (!stale()) return false;
        console.debug('[screenshot] 翻译中止：任务已过期', {revision, current: ss.translationRevision});
        return true;
    };

    const started = performance.now();
    const dstByIndex = new Array(srcs.length).fill('');
    let failedCount = 0;
    let firstError = null;
    let done = 0;

    /** 已翻好的行渐进回填 overlay（未翻行保持原状）；overlay 被替换则放弃。 */
    const applyProgressive = () => {
        const latest = annot.getOverlay();
        if (!latest || latest.lines.length !== current.lines.length) return false;
        const merged = latest.lines.map((l, i) =>
            hasText(dstByIndex[i]) ? dstByIndex[i] : (l.dstText || l.srcText));
        annot.setOverlayTranslations(merged, targetLang || null);
        redrawAnnotFull();
        updateOverlayButtonsActive();
        return true;
    };

    for (let c = 0; c < needCount; c += TRANSLATE_CHUNK_SIZE) {
        if (abortIfStale()) return;
        const chunk = needIdxs.slice(c, c + TRANSLATE_CHUNK_SIZE);
        const texts = chunk.map((i) => srcs[i]);
        try {
            const res = await translateLines(texts, targetLang || null);
            if (res.engine) ss.translateEngine = res.engine;
            failedCount += res.failed || 0;
            chunk.forEach((lineIdx, j) => {
                dstByIndex[lineIdx] = res.lines && res.lines[j] !== undefined ? res.lines[j] : texts[j];
            });
        } catch (e) {
            if (!firstError) firstError = e;
            const err = normalizeError(e);
            console.warn(`[screenshot] translateLines 批次失败 [${err.code}],降级到逐行单调`, {lines: texts.length});
            for (let j = 0; j < texts.length; j++) {
                if (abortIfStale()) return;
                try {
                    dstByIndex[chunk[j]] = await translateText(texts[j], targetLang || null);
                } catch (_) {
                    failedCount++;
                    dstByIndex[chunk[j]] = texts[j];
                }
            }
        }
        if (abortIfStale()) return;
        if (!applyProgressive()) return;
        done += chunk.length;
        if (done < needCount && !annot.isOverlayLoading()) showSelLoading(`翻译中 ${done}/${needCount}…`);
    }

    // 全部行失败 → 上抛让调用方展示失败原因，不再拿原文冒充译文
    if (failedCount >= needCount && firstError) throw firstError;
    if (failedCount > 0) {
        showTransientHint(`部分行翻译失败（${failedCount}/${needCount}），已保留原文`, {isError: true, duration: 2500});
    }
    tracing_debug('translateOverlayLines 完成', {lines: needCount, failed: failedCount, ms: Math.round(performance.now() - started)});
}

// ════════════════════════════════════════════════════════════
//  OCR Panel (showOcrResult)
// ════════════════════════════════════════════════════════════

export function showOcrResult(result, options = {}) {
    if (ss.resultPanel === 'qr') return;
    ss._closeQrPanel?.();
    const old = document.getElementById('ocr-panel');
    if (old) old.remove();

    const text = (result && result.text) || '';
    const initialText = text || '（未识别到文字）';
    const initialTab = options.tab === 'translated' ? 'translated' : 'source';
    const overlayForLabel = annot.getOverlay();
    const hasTranslation = overlayForLabel && overlayForLabel.lines.length > 0
        && overlayForLabel.lines.every((l) => hasText(l.dstText));
    const translateLabel = hasTranslation ? '重新翻译' : '翻译';

    const panel = document.createElement('div');
    panel.id = 'ocr-panel';
    panel.className = 'ocr-panel';
    panel.innerHTML = `
    <div class="ocr-panel-header">
      <div class="ocr-tabs">
        <button class="ocr-tab ${initialTab === 'source' ? 'active' : ''}" data-tab="source">原文</button>
        <button class="ocr-tab ${initialTab === 'translated' ? 'active' : ''}" data-tab="translated">译文 <span class="stale-dot" aria-hidden="true"></span></button>
      </div>
      <span class="ocr-engine-badge" hidden></span>
      <div class="ocr-panel-actions">
        <button id="ocr-copy" class="tool-btn tool-btn-primary" ${text ? '' : 'disabled'}>复制</button>
        <button id="ocr-translate" class="tool-btn" ${text ? '' : 'disabled'} title="翻译当前文本">${translateLabel}</button>
      </div>
      <button id="ocr-close" class="tool-btn" title="关闭面板">✕</button>
    </div>
    <textarea id="ocr-textarea-source" class="ocr-panel-textarea" spellcheck="false"></textarea>
    <textarea id="ocr-textarea-translated" class="ocr-panel-textarea" spellcheck="false" hidden placeholder="点击翻译按钮生成译文"></textarea>
    <div class="ocr-panel-adv">
      <label class="ocr-adv-item ocr-adv-bg">
        <span>嵌图背景</span>
        <select id="ocr-bg-strategy">
          <option value="average">平均色</option>
          <option value="blur">高斯模糊</option>
          <option value="solid">半透明板</option>
        </select>
      </label>
      <label class="ocr-adv-item">
        <span>字号</span>
        <input id="ocr-font-scale" type="range" min="60" max="140" step="10" value="100" title="嵌图字号缩放(60%-140%)" />
        <span id="ocr-font-scale-val">100%</span>
      </label>
    </div>
    <div class="ocr-panel-resize-handle" title="拖拽缩放"></div>
  `;
    document.body.appendChild(panel);

    // 0.22.10: 实际引擎标注——按当前 tab 显示 OCR 引擎或翻译供应商（见 updatePanelEngineBadge）
    updatePanelEngineBadge();

    if (initialTab !== 'translated') {
        const advSection = panel.querySelector('.ocr-panel-adv');
        if (advSection) advSection.classList.add('hidden');
    }

    const sourceTa = panel.querySelector('#ocr-textarea-source');
    const translatedTa = panel.querySelector('#ocr-textarea-translated');
    const tabSource = panel.querySelector('.ocr-tab[data-tab="source"]');
    const tabTranslated = panel.querySelector('.ocr-tab[data-tab="translated"]');
    const translateBtn = panel.querySelector('#ocr-translate');
    const copyBtn = panel.querySelector('#ocr-copy');
    const bgStrategySelect = panel.querySelector('#ocr-bg-strategy');
    // 0.29.4：「模糊背景」档隐藏背景策略下拉（见 syncBgStrategyVisibility）
    syncBgStrategyVisibility(panel);
    const fontScaleInput = panel.querySelector('#ocr-font-scale');
    const fontScaleVal = panel.querySelector('#ocr-font-scale-val');

    sourceTa.value = initialText;

    // 面板尺寸自适应
    const PANEL_CHROME = 90;
    const TA_MIN = 200, TA_MAX = 390;
    const lineH = 22.4;
    const CHARS_PER_LINE = 40;
    let textLines = 1;
    for (const line of String(text || '').split('\n')) {
        textLines += Math.max(1, Math.ceil((line.length + 1) / CHARS_PER_LINE) || 1);
        if (textLines > 40) break;
    }
    const taH = Math.max(TA_MIN, Math.min(TA_MAX, textLines * lineH));
    panel.style.height = (taH + PANEL_CHROME) + 'px';

    // 抽屉锚定触发按钮
    const MARGIN = 8;
    let uiScale;
    panel._reposition = () => {
        uiScale = positionResultPanel(panel, initialTab === 'translated' ? 'translate' : 'ocr');
    };
    panel._reposition();

    panel.addEventListener('mousedown', (e) => e.stopPropagation());
    document.getElementById('ocr-close').addEventListener('click', () => {
        panel.remove();
        updateToolbarButtonActive();
    });

    // 面板拖动
    const header = panel.querySelector('.ocr-panel-header');
    if (header) {
        let dragging = false;
        let offsetX = 0, offsetY = 0;
        header.addEventListener('mousedown', (e) => {
            if (e.target.closest('#ocr-close')) return;
            if (e.button !== 0) return;
            e.preventDefault();
            e.stopPropagation();
            dragging = true;
            panel.dataset.userMoved = 'true';
            const rect = panel.getBoundingClientRect();
            offsetX = e.clientX - rect.left;
            offsetY = e.clientY - rect.top;
            document.body.style.cursor = 'grabbing';
        });
        const onMove = (e) => {
            if (!dragging) return;
            if (!document.body.contains(panel)) {
                dragging = false;
                document.removeEventListener('mousemove', onMove);
                document.removeEventListener('mouseup', onUp);
                document.body.style.cursor = '';
                return;
            }
            const pwl = panel.offsetWidth * uiScale;
            const phl = panel.offsetHeight * uiScale;
            const monMove = findDisplayCssAt(e.clientX, e.clientY);
            let nl = e.clientX - offsetX;
            let nt = e.clientY - offsetY;
            nl = Math.max(monMove.x + MARGIN, Math.min(nl, monMove.x + monMove.w - pwl - MARGIN));
            nt = Math.max(monMove.y + MARGIN, Math.min(nt, monMove.y + monMove.h - phl - MARGIN));
            panel.style.left = nl + 'px';
            panel.style.top = nt + 'px';
        };
        const onUp = () => {
            if (!dragging) return;
            dragging = false;
            document.body.style.cursor = '';
        };
        document.addEventListener('mousemove', onMove);
        document.addEventListener('mouseup', onUp);
        document.getElementById('ocr-close').addEventListener('click', () => {
            document.removeEventListener('mousemove', onMove);
            document.removeEventListener('mouseup', onUp);
        });
    }

    // ── 0.22.7：面板缩放（右下角拖拽） ──────────────────────────
    const resizeHandle = panel.querySelector('.ocr-panel-resize-handle');
    if (resizeHandle) {
        let resizing = false;
        let rsStartW = 0, rsStartH = 0;
        let rsStartX = 0, rsStartY = 0;
        let rsUiScale = 1;

        resizeHandle.addEventListener('mousedown', (e) => {
            if (e.button !== 0) return;
            e.preventDefault();
            e.stopPropagation();
            resizing = true;
            panel.dataset.userMoved = 'true';
            rsStartW = panel.offsetWidth;
            rsStartH = panel.offsetHeight;
            rsStartX = e.clientX;
            rsStartY = e.clientY;
            rsUiScale = uiScale;
            document.body.style.cursor = 'nwse-resize';
            // 标记 resize 进行中，让 ocr-hit-canvas 放行鼠标事件
            const hitCanvas = document.getElementById('ocr-hit-canvas');
            if (hitCanvas) hitCanvas.setAttribute('data-resizing', 'true');
        });

        const onResizeMove = (e) => {
            if (!resizing) return;
            if (!document.body.contains(panel)) {
                resizing = false;
                document.removeEventListener('mousemove', onResizeMove);
                document.removeEventListener('mouseup', onResizeUp);
                document.body.style.cursor = '';
                const hc = document.getElementById('ocr-hit-canvas');
                if (hc) hc.removeAttribute('data-resizing');
                return;
            }
            const deltaW = e.clientX - rsStartX;
            const deltaH = e.clientY - rsStartY;
            let {w, h} = computeResizedPanel(rsStartW, rsStartH, deltaW, deltaH, rsUiScale);
            // 钳制到显示器边界（左上角固定，收束尺寸）
            const left = parseFloat(panel.style.left) || 0;
            const top = parseFloat(panel.style.top) || 0;
            const monR = findDisplayCssAt(left + w * rsUiScale / 2, top + h * rsUiScale / 2);
            const clamped = clampPanelToMonitor(left, top, w, h, rsUiScale, monR);
            w = clamped.w;
            h = clamped.h;
            panel.style.width = w + 'px';
            panel.style.height = h + 'px';
            // 覆盖 CSS 的 max-width/max-height 限制，允许面板放大超过默认值
            panel.style.maxWidth = 'none';
            panel.style.maxHeight = 'none';
            // textarea flex 自适应，不需要手动改
        };

        const onResizeUp = () => {
            if (!resizing) return;
            resizing = false;
            document.body.style.cursor = '';
            const hc = document.getElementById('ocr-hit-canvas');
            if (hc) hc.removeAttribute('data-resizing');
        };

        document.addEventListener('mousemove', onResizeMove);
        document.addEventListener('mouseup', onResizeUp);
        // 面板移除时清理
        const resizeCleanup = () => {
            document.removeEventListener('mousemove', onResizeMove);
            document.removeEventListener('mouseup', onResizeUp);
        };
        // close 按钮已经在上面的 header 拖动逻辑里绑了 removeEventListener，
        // 这里用 MutationObserver 兜底
        const obs = new MutationObserver(() => {
            if (!document.body.contains(panel)) {
                resizeCleanup();
                obs.disconnect();
            }
        });
        obs.observe(document.body, {childList: true});
    }

    // Tab 切换
    const showTab = (name) => {
        const isSource = name === 'source';
        tabSource.classList.toggle('active', isSource);
        tabTranslated.classList.toggle('active', !isSource);
        sourceTa.hidden = !isSource;
        translatedTa.hidden = isSource;
        (isSource ? sourceTa : translatedTa).focus();
        if (!isSource) {
            const overlay = annot.getOverlay();
            if (overlay && overlay.mode !== 'translated') {
                annot.setOverlayMode('translated');
                redrawAnnotFull();
            }
            const needsTranslation = overlay && overlay.lines.length > 0
                && overlay.lines.every((l) => !hasText(l.dstText));
            if (needsTranslation) {
                doTranslate();
            }
        } else {
            const overlay = annot.getOverlay();
            if (overlay && overlay.mode !== null) {
                annot.setOverlayMode(null);
                redrawAnnotFull();
            }
        }
        updateToolbarButtonActive();
        // 引擎徽标随 tab 切换：原文显示 OCR 引擎，译文显示翻译供应商
        updatePanelEngineBadge();
    };
    tabSource.addEventListener('click', () => showTab('source'));
    tabTranslated.addEventListener('click', () => showTab('translated'));

    const overlayAtOpen = annot.getOverlay();
    if (overlayAtOpen) {
        const translatedText = overlayAtOpen.lines.map((line) => line.dstText || '').join('\n');
        if (hasText(translatedText)) translatedTa.value = translatedText;
        sourceTa.hidden = initialTab !== 'source';
        translatedTa.hidden = initialTab !== 'translated';
    } else {
        sourceTa.hidden = initialTab !== 'source';
        translatedTa.hidden = initialTab !== 'translated';
    }

    const markTranslatedStale = (stale) => {
        tabTranslated.setAttribute('data-stale', stale ? 'true' : 'false');
        translatedTa.setAttribute('data-stale', stale ? 'true' : 'false');
    };

    sourceTa.addEventListener('input', () => {
        if (translatedTa.value) markTranslatedStale(true);
    });

    // 复制
    copyBtn.addEventListener('click', () => {
        const currentTa = sourceTa.hidden ? translatedTa : sourceTa;
        const selected = currentTa.value.slice(currentTa.selectionStart, currentTa.selectionEnd);
        const value = selected || currentTa.value;
        if (value) {
            copyToClipboard(value)
                .then(() => showTransientHint(selected ? '已复制所选文字' : '已复制全文'))
                .catch((e) => console.error('复制失败', e));
        }
        panel.remove();
        updateToolbarButtonActive();
    });

    // 背景策略切换
    if (bgStrategySelect) {
        const overlayCur = annot.getOverlay();
        if (overlayCur && overlayCur.bgStrategy) {
            bgStrategySelect.value = overlayCur.bgStrategy;
        }
        bgStrategySelect.addEventListener('click', (e) => e.stopPropagation());
        bgStrategySelect.addEventListener('change', () => {
            const cur = annot.getOverlay();
            if (!cur) return;
            // 0.29.4：原地改样式（保留 loading 等瞬态；缓存由引擎按需清空）
            annot.setOverlayStyle({bgStrategy: bgStrategySelect.value});
            redrawAnnotFull();
        });
    }

    // 字号微调
    if (fontScaleInput) {
        const overlayCur = annot.getOverlay();
        if (overlayCur) fontScaleInput.value = String(Math.round((overlayCur.fontScale ?? 1.0) * 100));
        fontScaleVal.textContent = fontScaleInput.value + '%';
        fontScaleInput.addEventListener('input', () => {
            const pct = parseInt(fontScaleInput.value, 10);
            fontScaleVal.textContent = pct + '%';
            annot.setOverlayFontScale(pct / 100);
            redrawAnnotFull();
        });
    }

    // 翻译
    let translating = false;
    let loadingAnimTimer = null;
    let translationPollTimer = null;
    const doTranslate = async () => {
        if (translating) return;
        const src = sourceTa.value.trim();
        if (!src || src === '（未识别到文字）') return;
        translating = true;
        translateBtn.disabled = true;
        translateBtn.textContent = '翻译中…';
        translatedTa.setAttribute('data-loading', 'true');
        translatedTa.value = '翻译中,请稍候…';
        annot.setOverlayLoading(true);
        loadingAnimTimer = setInterval(() => {
            if (!annot.isOverlayLoading()) {
                clearInterval(loadingAnimTimer);
                loadingAnimTimer = null;
                return;
            }
            // H2 优化：用快照+spinner 替代全量重绘
            annot.redrawLoadingSpinner();
        }, 50);
        const overlayLang = annot.getOverlay()?.translationTargetLang;
        requestOverlayTranslation(overlayLang);
        const selectionAtStart = ss.selectionRevision;
        const translationAtStart = ss.translationRevision;
        const startTime = Date.now();
        const waitForTranslation = () => {
            translationPollTimer = null;
            // 旧面板/旧会话只能结束自己的轮询，不得触碰新 overlay。
            if (!panel.isConnected
                || selectionAtStart !== ss.selectionRevision
                || translationAtStart !== ss.translationRevision) {
                if (loadingAnimTimer) {
                    clearInterval(loadingAnimTimer);
                    loadingAnimTimer = null;
                }
                return;
            }
            const latest = annot.getOverlay();
            const allTranslated = latest && latest.lines.length > 0
                && latest.lines.every((line) => hasText(line.dstText));
            if (allTranslated) {
                translating = false;
                translateBtn.disabled = false;
                translateBtn.textContent = '重新翻译';
                translatedTa.removeAttribute('data-loading');
                if (loadingAnimTimer) {
                    clearInterval(loadingAnimTimer);
                    loadingAnimTimer = null;
                }
                annot.setOverlayLoading(false);
                translatedTa.value = latest.lines.map((line) => line.dstText || '').join('\n');
                markTranslatedStale(false);
                return;
            }
            if (ss.translationBusy) {
                const done = latest ? latest.lines.filter((l) => hasText(l.dstText)).length : 0;
                const total = latest ? latest.lines.length : 0;
                if (total > 0 && done > 0) {
                    translatedTa.value = `翻译中 ${done}/${total}…`;
                }
                if (Date.now() - startTime < 30000) {
                    translationPollTimer = setTimeout(waitForTranslation, 100);
                    return;
                }
            }
            if (loadingAnimTimer) {
                clearInterval(loadingAnimTimer);
                loadingAnimTimer = null;
            }
            annot.setOverlayLoading(false);
            translating = false;
            translateBtn.disabled = false;
            translateBtn.textContent = '重新翻译';
            translatedTa.removeAttribute('data-loading');
            if (!ss.translationBusy && !(latest && latest.lines.some((l) => hasText(l.dstText)))) {
                // 0.25：带上后端/插件给出的失败原因（如 "ali: InvalidAccessKeyId.NotFound"）
                translatedTa.value = ss.lastTranslateError
                    ? `翻译失败：${ss.lastTranslateError}`
                    : '翻译失败，请重试';
                markTranslatedStale(true);
            }
        };
        if (translationPollTimer) clearTimeout(translationPollTimer);
        translationPollTimer = setTimeout(waitForTranslation, 100);
    };
    translateBtn.addEventListener('click', () => {
        showTab('translated');
        const advSection = panel.querySelector('.ocr-panel-adv');
        if (advSection) advSection.classList.remove('hidden');
        const overlay = annot.getOverlay();
        if (overlay && overlay.mode !== 'translated') {
            annot.setOverlayMode('translated');
        }
        doTranslate();
    });

    // reading 生命周期与 overlay 绑定
    if (result && Array.isArray(result.words) && result.words.length > 0 && !ss.reading) {
        enterReadingMode(result);
    }
}
