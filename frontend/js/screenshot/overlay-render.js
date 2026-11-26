//! OCR/翻译嵌图图层绘制（0.29.4 自 annotation-engine.js 抽出）：背景遮罩（色块 / 高斯
//! 模糊）+ 字号自适应文字 + 翻译中 loading 动画。
//!
//! 只依赖显式传入的像素源 `src`（`{imageData, canvas}`）与图层对象，不读标注引擎的
//! 模块状态；配色与选色全部委托 overlay-ink-color.js，排版委托 overlay-text-layout.js。
//! 标注引擎自己持有图层状态（overlayLayer）与会话像素，经 renderOverlaySnapshotTo
//! 也能为任务自持的快照渲染。

import {layoutOverlayText, OVERLAY_FONT_FAMILY} from './overlay-text-layout.js';
import {
    sampleAverageBackgroundColorFromPixels, pickInkColorByBg, parseRgb,
    sampleOriginalInkColorsFromPixels, chooseStableTranslatedInk, isCodeLikeInkLayout,
    buildInkSegments, alignInkColorsToWords, buildTranslatedInkSegments,
    chooseNeutralInk, measurePatchTone, patchToneFromColor,
} from './overlay-ink-color.js';

// ── OCR/翻译嵌图渲染（0.11.10-h：图层引擎真本事）─────────────────
//
// 输入:layer.lines + 像素源 src（标注引擎按当前编辑会话或任务自有快照显式传入）。
// 输出:每行画背景遮罩 + 字号自适应文字。
//
// 策略:
// - 背景色:采样 rect 周围环形环带,以通道中位数为中心做稳健平均,
//          对深底浅字/浅底深字对称;若采样为空退化到白色。
// - 字色（inkMode='neutral',0.29.4「模糊背景」档,仅译文）:不采样原色,按**实际合成后
//        的底**自动选浅/深中性字并保证 4.5:1 对比度(见 overlay-ink-color.js
//        chooseNeutralInk);不足时先给底加一层最小强度的提亮/压暗。
// - 字色（inkMode='sampled',算法增强档与原文嵌图）:优先采样 rect 内原图像素的真实字色
//        (蓝链接/红警告/灰提示等,见 sampleOriginalInkColors),有 charRects 时收紧到字形
//        内部并采出逐字符色(无字符框的行按 wordRects 词框分组,只有行级色);原文可按
//        buildInkSegments 分段着色,译文只采用高置信整行主色;
//        采不到或对比度不足时回退背景对比色(深底→浅字/浅底→深字)。
// - 字号:OCR 参考高度 × OVERLAY_FONT_HEIGHT_FACTOR × fontScale 为起始上限；参考高度分组后
//        逐行测实际宽高、独立缩小，最低字号仍放不下才按字素省略。
//        字形边界按 alphabetic 基线居中；背景覆盖/划词仍用原 OCR rect。
//
// 采样/选色/字号算法都是纯函数(见 overlay-ink-color.js 与 overlay-text-layout.js),
// 本文件只负责绘制,便于在 Node 环境 mock ctx 做单测。

/** H2 优化：绘制 loading 动画（旋转弧线）。从 drawOverlay 提取为独立函数，
 *  供 redrawLoadingSpinner() 快速重绘 spinner 而无需全量重放标注命令。 */
export function drawLoadingSpinner(targetCtx, layer) {
    if (!layer.lines || layer.lines.length === 0) return;
    // 计算所有 lines 的包围盒
    let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    for (const line of layer.lines) {
        const r = line.rect;
        if (!r || r.w <= 0 || r.h <= 0) continue;
        minX = Math.min(minX, r.x);
        minY = Math.min(minY, r.y);
        maxX = Math.max(maxX, r.x + r.w);
        maxY = Math.max(maxY, r.y + r.h);
    }
    if (minX < maxX && minY < maxY) {
        const cx = (minX + maxX) / 2;
        const cy = (minY + maxY) / 2;
        const radius = 18;
        // 半透明背景圆
        targetCtx.beginPath();
        targetCtx.arc(cx, cy, radius + 8, 0, Math.PI * 2);
        targetCtx.fillStyle = 'rgba(0, 0, 0, 0.55)';
        targetCtx.fill();
        // 旋转弧线（用时间驱动角度）
        const t = (Date.now() % 1200) / 1200;
        const startAngle = t * Math.PI * 2;
        const endAngle = startAngle + Math.PI * 1.2;
        targetCtx.beginPath();
        targetCtx.arc(cx, cy, radius, startAngle, endAngle);
        targetCtx.strokeStyle = '#4a9eff';
        targetCtx.lineWidth = 3;
        targetCtx.lineCap = 'round';
        targetCtx.stroke();
    }
}

/**
 * 渲染嵌图图层。行级配色结果缓存在 layer.lines[i] 上（bgColor / inkColor / blurBase /
 * blurTone / neutralTone），样式变化时由标注引擎清空。
 * @param {CanvasRenderingContext2D} targetCtx
 * @param {object} layer
 * @param {{imageData: object|null, canvas: CanvasImageSource|null}} src 像素源：采样读 imageData，模糊取样读 canvas
 * @param {{skipSpinner?: boolean}} [options] skipSpinner=true 时不画 loading 动画（构建快照用）
 */
export function drawOverlay(targetCtx, layer, src, {skipSpinner = false} = {}) {
    if (!layer.lines || layer.lines.length === 0) return;
    const mode = layer.mode;
    const bgStrategy = layer.bgStrategy || 'average';
    // 0.29.4：「模糊背景」档——译文用中性字色（按实际合成的底自动选浅/深），不采样原色。
    // 只作用于译文；原文嵌图（mode='source'）始终保留采样色。
    const neutral = mode === 'translated' && layer.inkMode === 'neutral';
    const fontScale = layer.fontScale ?? 1.0;
    const showOriginal = !!layer.showOriginal;
    const isLoading = !!layer.loading;

    targetCtx.save();

    // 0.11.10-k：翻译中 loading 动画——在嵌图区域中心绘制
    // H2 优化：loading 动画提取为独立函数，redrawAll 跳过它以构建快照
    if (isLoading && mode === 'translated' && !skipSpinner) {
        drawLoadingSpinner(targetCtx, layer);
        // loading 态仍继续画文字（显示原文作为占位）
    }

    // 0.25.7：按 OCR 参考高度分组，再逐行宽高适配，避免长句被统一字号重新撑大。
    const lineEntries = [];  // { line, r, text }
    for (const line of layer.lines) {
        const r = line.rect;
        if (!r || r.w <= 0 || r.h <= 0) continue;
        const text = mode === 'translated' ? line.dstText : line.srcText;
        if (!text) continue;
        lineEntries.push({line, r, text});
    }
    if (lineEntries.length === 0) {
        targetCtx.restore();
        return;
    }

    const layouts = layoutOverlayText(targetCtx, lineEntries, fontScale);

    for (let i = 0; i < lineEntries.length; i++) {
        const {line, r, text} = lineEntries[i];
        // ── 背景 ──
        // blur = 垫底平均色抹掉原文字 + 叠半透明模糊原图保留背景质感；
        // 其它策略用色块覆盖。
        // H3 优化：bgColor/inkColor 首次计算后缓存到 line 对象，后续重绘直接读取
        let backgroundDrawn = false;
        let bg = line.bgColor;
        if (!bg) {
            if (bgStrategy === 'solid') {
                bg = 'rgba(255, 255, 255, 0.92)';
            } else if (bgStrategy === 'blur') {
                // 中性字色档需要读回合成后的底的明暗分布（measure）
                backgroundDrawn = drawBlurredBackground(targetCtx, r, line, src, neutral);
                if (!backgroundDrawn) bg = 'rgba(255, 255, 255, 0.92)';
            } else {
                // 平均色策略(默认):采样 rect 周围环形区
                bg = sampleAverageBackgroundColorFromPixels(src.imageData, r) || 'rgba(255, 255, 255, 0.95)';
            }
            // 缓存到 line 对象（blur 的模糊层是绘制操作不缓存，
            // 但其垫底色在 drawBlurredBackground 内经 line.blurBase 缓存）
            if (bg && bgStrategy !== 'blur') {
                line.bgColor = bg;
            }
        }
        if (!backgroundDrawn) {
            targetCtx.fillStyle = bg;
            targetCtx.fillRect(r.x, r.y, r.w, r.h);
        }

        // ── 文字 ──
        const {size: fontPx, display, x: textX, y: textY} = layouts[i];

        let ink;
        let segments = null;
        if (neutral) {
            // 字色按实际画上去的底选：模糊底用 drawBlurredBackground 读回的明暗分布；
            // 色块底 / 回退白板按其颜色（视为平整）。底需提亮/压暗时先盖一层再画字。
            if (!line.neutralTone) {
                const fallbackTone = patchToneFromColor(parseRgb(bg || line.blurBase) || {r: 255, g: 255, b: 255});
                line.neutralTone = chooseNeutralInk(backgroundDrawn ? (line.blurTone || fallbackTone) : fallbackTone);
            }
            if (line.neutralTone.scrim) {
                targetCtx.fillStyle = line.neutralTone.scrim;
                targetCtx.fillRect(r.x, r.y, r.w, r.h);
            }
            ink = line.neutralTone.ink;
        } else {
            // 字色：原文模式保留真实原文字色；译文模式只接受高置信度的整行主色。
            // 翻译会改变语序与长度，逐字符颜色按长度比例映射既无语义依据，也会把
            // 壁纸/图标/抗锯齿噪声放大成“五颜六色”的译文。
            let sampled = line.inkSampled;
            let sourceInk = line.inkColor;
            const fallbackBg = bg || line.blurBase || null;
            const fallbackInk = pickInkColorByBg(fallbackBg
                || sampleAverageBackgroundColorFromPixels(src.imageData, r)
                || 'rgba(255, 255, 255, 0.95)');
            if (!sampled && !sourceInk) {
                sampled = sampleOriginalInkColorsFromPixels(
                    src.imageData, r, bg, line.charRects, line.wordRects, line.srcText);
                if (sampled) line.inkSampled = sampled;
            }
            if (!sourceInk) {
                sourceInk = (sampled && sampled.ink) || fallbackInk;
                line.inkColor = sourceInk;
            }
            ink = mode === 'translated'
                ? chooseStableTranslatedInk(sampled, fallbackInk, fallbackBg)
                : sourceInk;
            // 逐字符分色对原文总是启用（按词对齐消采样抖动）；译文模式仅对
            // "代码特征行"启用——代码翻译语序近似保留，比例映射的色系区间误差
            // 可接受，换来语法色保留（否则 chooseStableTranslatedInk 的共识门槛
            // 会把多色代码行全部打回黑白灰）。非代码行译文仍用稳定的整行主色。
            segments = mode === 'source'
                ? buildInkSegments(
                    (line.srcText || '').length, display,
                    line.inkSampled
                        ? alignInkColorsToWords(line.srcText || '', line.inkSampled.charInks)
                        : null, ink)
                : (mode === 'translated' && line.inkSampled
                    && isCodeLikeInkLayout(line.inkSampled, bg)
                    ? buildTranslatedInkSegments(line, display, ink)
                    : null);
        }
        if (fontPx <= 0) continue;

        targetCtx.font = `${fontPx}px ${OVERLAY_FONT_FAMILY}`;
        targetCtx.textBaseline = 'alphabetic';
        targetCtx.textAlign = 'left';
        if (segments) {
            let cursorX = textX;
            for (const seg of segments) {
                targetCtx.fillStyle = seg.color;
                targetCtx.fillText(seg.text, cursorX, textY);
                cursorX += targetCtx.measureText(seg.text).width;
            }
        } else {
            targetCtx.fillStyle = ink;
            targetCtx.fillText(display, textX, textY);
        }

        // ── 保留原文对照(0.11.10-j)──
        // 仅在译文模式 + showOriginal 打开 + 有 srcText 时叠加,画在 rect 顶部小字
        if (mode === 'translated' && showOriginal && line.srcText && line.srcText !== text) {
            const smallPx = Math.max(8, Math.floor(fontPx * 0.55));
            targetCtx.save();
            targetCtx.globalAlpha = 0.55;
            targetCtx.fillStyle = ink;
            targetCtx.font = `${smallPx}px ${OVERLAY_FONT_FAMILY}`;
            targetCtx.textBaseline = 'top';
            // 简单截断:测长后 slice
            let orig = line.srcText;
            const maxW = r.w - 4;
            if (targetCtx.measureText(orig).width > maxW) {
                while (orig.length > 2 && targetCtx.measureText(orig + '…').width > maxW) {
                    orig = orig.slice(0, -1);
                }
                orig = orig + '…';
            }
            targetCtx.fillText(orig, r.x + 2, r.y + 1);
            targetCtx.restore();
        }
    }
    targetCtx.restore();
}

// ── 模糊底（背景策略 blur；「模糊背景」档固定使用）──────────────────────

/** 模糊半径（物理像素）：压掉 1-3px 文字笔画，保留几十像素尺度的背景色块/渐变。 */
const BLUR_PX = 12;
/** 模糊底离屏画布池上限。 */
const MAX_BLUR_PATCH_POOL = 2;
const _blurPatchPool = [];

/**
 * 取一块模糊底离屏画布。独立于标注用的画布池：首次 getContext 带 willReadFrequently，
 * 之后 getImageData 走 CPU 读回，不触发 GPU 回读。
 */
function acquireBlurPatch(w, h) {
    const c = _blurPatchPool.pop() || document.createElement('canvas');
    if (c.width !== w || c.height !== h) {
        c.width = w;
        c.height = h;
    }
    const pctx = c.getContext('2d', {willReadFrequently: true});
    pctx.globalCompositeOperation = 'source-over';
    pctx.globalAlpha = 1;
    pctx.filter = 'none';
    return c;
}

function releaseBlurPatch(c) {
    if (_blurPatchPool.length < MAX_BLUR_PATCH_POOL) _blurPatchPool.push(c);
}

/**
 * 高斯模糊策略：大半径模糊原图铺底，区域性还原背景，细笔画文字被高频滤除。
 *
 * 高斯模糊保低频(背景色块/渐变,几十到几百 px 尺度)压高频(1-3px 文字笔画)，
 * 半径越大这个分离越彻底：12px 下原文残影只剩低对比云雾，而同行内不同底色的
 * 区域差异几乎完整保留——这就是"区域性"的来源。垫底平均色仅 15% 权重，
 * 轻微统一色调并进一步压残影，不破坏区域感（此前垫底 100% 导致整行一个色）。
 * 扩大 2×半径取样可避免 blur 边缘透明。
 *
 * 0.29.4 起先在离屏画布合成整块底（底色 + 85% 模糊原图 + 8% 提亮），再把 rect 区域
 * 贴到目标：`measure` 时从这同一块结果读回 rect 内的明暗分布，供中性字色按**实际
 * 合成后的底**选色——所见即所量，且不会把已画上去的文字一并读进去。
 *
 * @param {CanvasRenderingContext2D} targetCtx
 * @param {{x: number, y: number, w: number, h: number}} rect 行矩形（整数物理像素）
 * @param {object} line 行缓存（blurBase / blurTone）
 * @param {{imageData: object|null, canvas: CanvasImageSource|null}} src 像素源（模糊取样用 canvas）
 * @param {boolean} [measure=false] 是否读回底的明暗分布（仅中性字色档需要）
 * @returns {boolean} 是否已绘制；无像素源画布时返回 false，调用方回退色块
 */
function drawBlurredBackground(targetCtx, rect, line, src, measure = false) {
    const source = src.canvas;
    if (!source) return false;
    const pad = BLUR_PX * 2;
    const sx = Math.max(0, Math.floor(rect.x - pad));
    const sy = Math.max(0, Math.floor(rect.y - pad));
    const sx2 = Math.min(source.width, Math.ceil(rect.x + rect.w + pad));
    const sy2 = Math.min(source.height, Math.ceil(rect.y + rect.h + pad));
    const sw = sx2 - sx;
    const sh = sy2 - sy;
    if (sw <= 0 || sh <= 0) return false;

    // 垫底色按行缓存（blurBase 独立于 bgColor——调用方读 bgColor 判定是否已处理，
    // 复用会让 blur 分支被跳过退化成纯色填充）
    let base = line.blurBase;
    if (!base) {
        base = sampleAverageBackgroundColorFromPixels(src.imageData, rect) || 'rgba(255, 255, 255, 0.95)';
        line.blurBase = base;
    }

    const patch = acquireBlurPatch(sw, sh);
    const pctx = patch.getContext('2d');
    pctx.clearRect(0, 0, sw, sh);
    pctx.fillStyle = base;
    pctx.fillRect(0, 0, sw, sh);
    pctx.globalAlpha = 0.85;
    pctx.filter = `blur(${BLUR_PX}px)`;
    pctx.drawImage(source, sx, sy, sw, sh, 0, 0, sw, sh);
    pctx.filter = 'none';
    pctx.globalAlpha = 1;
    pctx.fillStyle = 'rgba(255, 255, 255, 0.08)';
    pctx.fillRect(0, 0, sw, sh);

    // rect 落在 patch 内的区域（逐边钳制）
    const px = Math.min(sw, Math.max(0, rect.x - sx));
    const py = Math.min(sh, Math.max(0, rect.y - sy));
    const pw = Math.max(0, Math.min(sw - px, rect.x + rect.w - sx - px));
    const ph = Math.max(0, Math.min(sh - py, rect.y + rect.h - sy - py));
    if (pw > 0 && ph > 0) {
        // 明暗分布读回有成本（getImageData），只在首次需要时读，结果缓存在行上
        if (measure && !line.blurTone) {
            line.blurTone = measurePatchTone(pctx.getImageData(px, py, pw, ph).data);
        }
        targetCtx.drawImage(patch, px, py, pw, ph, sx + px, sy + py, pw, ph);
    }
    releaseBlurPatch(patch);
    return true;
}
