//! 截图 overlay 绘制模块（0.14.6 §4 拆分，0.20.5 分层优化，0.23.15 拖动期职责切换）。
//!
//! 分层架构：
//! - #canvas（静态层）：只在 session 初始化/来源切换时 drawImage 绘制截图原图
//! - #interaction-canvas（动态层）：**一次提交**成品——遮罩、边框、手柄
//! - #live-selection（实时层，0.23.15）：拖动期间的选区预览，由 ss-live-selection.js 独家驱动
//! - #annot-canvas（标注层）：保持独立生命周期，不合并回动态层
//!
//! 0.23.15 的关键变化：拖动期间 `#interaction-canvas` **零绘制**。
//! 逐帧的几何变化交给 DOM 实时层（成本与截图总面积无关），canvas 只承担
//! 「拖动开始时清空一次」与「松手时画回成品」两个动作。因此本模块不再提供
//! 按帧调用的选区绘制入口（旧的 drawSelection / scheduleDrawSelection /
//! scheduleDrawFinalSelection 已删除，避免重新形成两个独立实时队列）。
//!
//! 绘制函数：
//! - drawStaticBase：静态原图（初始化/来源切换/drawDimmed 时调）
//! - drawDimmed：无选区时的整屏暗罩
//! - drawFinalSelection：选区确定后的单次提交（遮罩 + 边框 + 手柄）
//! - redrawAnnotPreview / redrawAnnotFull：标注实时预览与全量重绘

import {ss} from './ss-state.js';
import * as annot from './annotation-engine.js';
import {brushDiameter} from './brush-size.js';
import {cssPointToScreen, cssRectToBitmap, formatSelectionInfo, monitorDprAtCss} from './ss-selection-geometry.js';
import {applyFloatingUiScaleAt} from './ss-display.js';
import {hideLiveSelection} from './ss-live-selection.js';
import {hideCutoutMask} from './ss-preselection-hint.js';

/** 取截图底图来源：优先用 screenshotOffscreen（canvas→canvas 无解码开销） */
function getScreenshotSource() {
    return ss.screenshotOffscreen || ss.screenshot;
}

/**
 * 普通截图同步遮罩尺寸；canvas-backed 编辑不使用选区遮罩，释放其 backing store。
 * 在主 canvas 尺寸变化后调用（loadScreenshot / resetState / enterCanvasImageEditor）。
 */
export function syncInteractionCanvasSize() {
    const {canvas, interactionCanvas} = ss;
    if (!canvas || !interactionCanvas) return;
    const width = ss.editorSession.canvasBacked ? 0 : canvas.width;
    const height = ss.editorSession.canvasBacked ? 0 : canvas.height;
    if (interactionCanvas.width !== width || interactionCanvas.height !== height) {
        interactionCanvas.width = width;
        interactionCanvas.height = height;
    }
}

/**
 * 0.20.5：绘制静态底图层。
 * 只在 session 初始化/来源切换时调用，不在拖拽/缩放循环中调用。
 * 主 canvas 永远只保存截图原图；所有遮罩统一画到 interaction canvas，确保选区可真正透出原色。
 */
export function drawStaticBase() {
    try {
        const {ctx, canvas, screenshot, interactionCtx} = ss;
        if (!screenshot || !ctx || !canvas) {
            console.warn('[screenshot] drawStaticBase: missing prerequisites', {
                hasScreenshot: !!screenshot, hasCtx: !!ctx, canvasW: canvas?.width,
            });
            return;
        }
        syncInteractionCanvasSize();
        ctx.clearRect(0, 0, canvas.width, canvas.height);
        ctx.drawImage(getScreenshotSource(), 0, 0);
        // 清空动态交互层
        if (interactionCtx) {
            interactionCtx.clearRect(0, 0, canvas.width, canvas.height);
        }
    } catch (e) {
        console.error('[screenshot] drawStaticBase threw', e);
    }
}

/** 暗色蒙版（初始态 + 无选区时）：原图在静态层，整屏遮罩只画到交互层。 */
export function drawDimmed() {
    // 0.23.15：canvas 提交与实时层隐藏必须同一帧，避免闪白 / 双蒙版
    hideLiveSelection();
    // 0.25.14：DOM 挖洞遮罩同帧让位给 canvas 整屏暗罩，避免双暗
    hideCutoutMask();
    drawStaticBase();
    const {interactionCtx, interactionCanvas} = ss;
    if (!interactionCtx || !interactionCanvas) return;
    interactionCtx.fillStyle = 'rgba(0, 0, 0, 0.45)';
    interactionCtx.fillRect(0, 0, interactionCanvas.width, interactionCanvas.height);
    // 0.25.14 A2：标记整屏暗罩已提交——懒加载屏的局部重绘以此为前提
    ss._dimmedReady = true;
}

/**
 * 确定选区后的**单次提交**（选区不再随鼠标变化，但仍需要蒙版效果）。
 *
 * 0.23.15：这是 canvas 侧唯一的选区提交入口。函数开头先隐藏实时 DOM 层，
 * 于是「DOM 隐藏 + canvas 提交」必然落在同一个 JS task、同一帧内——
 * 松手时不会出现闪白、双边框或短暂无蒙版，且自动覆盖全部退出路径
 * （正常提交 / 选区过小 / ESC / reset / blur / 会话清场）。
 *
 * 0.20.5：只绘制动态交互层，不重绘底图。拖动/缩放期间 drawImage(底图) 次数为 0。
 * 0.23.15：本函数只在拖动结束/选区确定时调用一次，不在拖动热路径中。
 */
export function drawFinalSelection() {
    hideLiveSelection();
    // 0.25.14：吸附确认路径预选挖洞遮罩可能仍在显示——与 canvas 挖洞（同 rect
    // 同色）叠加会双暗，必须在 canvas 提交前同帧隐藏
    hideCutoutMask();
    const {interactionCtx, interactionCanvas, selCss} = ss;
    if (!selCss || !interactionCtx || !interactionCanvas) return;
    // 选区位置和宽高来自 cssRectToBitmap（使用实测 renderScale）
    const meta = window.__blinkScreenMeta || {vx: 0, vy: 0};
    const bmp = cssRectToBitmap(selCss, meta);
    const px = bmp.x;
    const py = bmp.y;
    const pw = bmp.w;
    const ph = bmp.h;
    // 边框粗细按选区所在屏的 monitorDpr 做视觉补偿
    const targetDpr = monitorDprAtCss(selCss.x, selCss.y, meta);

    // 0.20.5：只清理动态交互层
    interactionCtx.clearRect(0, 0, interactionCanvas.width, interactionCanvas.height);

    // 蒙版
    interactionCtx.fillStyle = 'rgba(0, 0, 0, 0.45)';
    interactionCtx.fillRect(0, 0, interactionCanvas.width, py);
    interactionCtx.fillRect(0, py + ph, interactionCanvas.width, interactionCanvas.height - py - ph);
    interactionCtx.fillRect(0, py, px, ph);
    interactionCtx.fillRect(px + pw, py, interactionCanvas.width - px - pw, ph);

    // 选区边框（标注模式：实线，与拖拽虚线区分）
    interactionCtx.strokeStyle = '#4a9eff';
    interactionCtx.lineWidth = 2 * targetDpr;
    interactionCtx.strokeRect(px, py, pw, ph);

    // size-hint：选区确定后也需显示尺寸+坐标（与拖动阶段一致）。
    // 修复智能选区（snap）后 sizeHint 不显示的问题——snap 路径不经过拖动预览，
    // 需要在此统一补显。
    // 但 canvas-backed 来源（长截图/剪贴板）不显示截图坐标提示。
    if (ss.sizeHint && !ss.editorSession.canvasBacked) {
        const screenPos = cssPointToScreen(selCss.x, selCss.y, meta);
        ss.sizeHint.textContent = formatSelectionInfo(screenPos.x, screenPos.y, pw, ph);
        ss.sizeHint.classList.remove('hidden');
        applyFloatingUiScaleAt(ss.sizeHint, selCss.x, selCss.y);
        ss.sizeHint.style.left = (selCss.x + 4) + 'px';
        ss.sizeHint.style.top = (selCss.y > 24 ? selCss.y - 22 : selCss.y + 4) + 'px';
    }

    // 选取工具显示八个调整手柄，明确提示选区可移动/缩放。
    if (annot.getTool() === 'select') {
        // 手柄物理大小按目标屏 monitorDpr 决定
        const hs = 6 * targetDpr;
        const points = [
            [px, py], [px + pw / 2, py], [px + pw, py],
            [px + pw, py + ph / 2], [px + pw, py + ph],
            [px + pw / 2, py + ph], [px, py + ph], [px, py + ph / 2],
        ];
        interactionCtx.fillStyle = '#ffffff';
        interactionCtx.strokeStyle = '#4a9eff';
        interactionCtx.lineWidth = Math.max(1, targetDpr);
        for (const [hx, hy] of points) {
            interactionCtx.fillRect(hx - hs / 2, hy - hs / 2, hs, hs);
            interactionCtx.strokeRect(hx - hs / 2, hy - hs / 2, hs, hs);
        }
    }
}

/**
 * 局部重绘主 canvas 底图区域（0.25.14 A2：多屏懒加载专用）。
 *
 * 某块屏的 BGRA 就绪并 putImageData 进 offscreen 后，只把该屏矩形从 offscreen
 * 刷到主 canvas，替代全屏 drawDimmed（drawImage+fillRect 全屏 ×(N-1) 次）。
 * 只动底图层——interaction-canvas 的暗罩与挖洞遮罩 DOM 不变，半透明遮罩下
 * 新底图自然透出。坐标是 canvas 位图像素（物理），与 offscreen 内偏移同系。
 */
export function redrawBaseRegion(x, y, w, h) {
    const {ctx} = ss;
    const src = getScreenshotSource();
    if (!ctx || !src || w <= 0 || h <= 0) return;
    ctx.drawImage(src, x, y, w, h, x, y, w, h);
}

/**
 * 绘制流式画笔的连续圆角预览。
 *
 * 整条轨迹只提交一次 stroke，避免半透明笔刷逐点画圆、逐段描边时在采样点
 * 重复叠色，形成一串可见的圆圈。单点点击仍显示一个圆形笔触。
 */
function drawContinuousBrushPreview(c, points, width, color) {
    if (points.length === 0) return;
    c.fillStyle = color;
    c.strokeStyle = color;
    c.lineWidth = width;
    c.lineCap = 'round';
    c.lineJoin = 'round';

    if (points.length === 1) {
        c.beginPath();
        c.arc(points[0].x, points[0].y, width / 2, 0, Math.PI * 2);
        c.fill();
        return;
    }

    c.beginPath();
    c.moveTo(points[0].x, points[0].y);
    for (let i = 1; i < points.length; i++) {
        c.lineTo(points[i].x, points[i].y);
    }
    c.stroke();
}

// ── 0.28.26 补充：荧光笔正片叠底实时预览的同层合并 ─────────────────────────
//
// 已提交渲染（引擎 renderCommandsTo）把 highlight-multiply 按颜色合成"满 alpha
// 单层 → 一次性 0.55 贴回"，同色多笔重叠不加深；而拖画预览此前直接在画布上以
// 0.55 stroke，与快照里已提交的同色高亮叠出双重加深，落笔 redrawAll 后才"跳变"
// 回合并效果。本组函数在笔画开始时把已提交内容拆成「去高亮底图 + 按色满 alpha
// 层」，实时笔迹满 alpha 并入同色层后统一按色 0.55 合成——预览与成品同一合成
// 语义。仅 brush 模式接管；box 模式与 translucent 的"多笔加深"语义不变。

/** 满 alpha 画一条 polyline（分层内共用；重叠累积同色不加深）。 */
function strokeHighlightLayer(c, pts, color, lineW) {
    c.strokeStyle = color;
    c.lineWidth = lineW;
    c.lineCap = 'round';
    c.lineJoin = 'round';
    c.beginPath();
    c.moveTo(pts[0].x, pts[0].y);
    for (let i = 1; i < pts.length; i++) {
        c.lineTo(pts[i].x, pts[i].y);
    }
    c.stroke();
}

/**
 * 笔画开始时构建荧光笔正片叠底预览分层（index.js pointerdown 快照后调用）。
 * 产出：base=去 brush 模式高亮的已提交内容渲染；layers/order=已提交高亮按色
 * 满 alpha 层及出现顺序；live=实时笔迹层；merged=同色合并层（预置已提交同色）。
 * 失败（无画布/构建异常）返回 false，预览回退旧路径。
 */
export function beginHighlightLivePreview() {
    const {annotCanvas} = ss;
    if (!annotCanvas || annotCanvas.width === 0) return false;
    try {
        const cmds = annot.getCommands();
        const liveColor = annot.getColor();
        const w = annotCanvas.width;
        const h = annotCanvas.height;
        // 底图排除 brush 模式正片叠底（box 模式高亮照常渲染，语义不变）
        const base = document.createElement('canvas');
        base.width = w;
        base.height = h;
        annot.renderCommandsTo(
            cmds.filter((c) => !(c.type === 'highlight-multiply' && c.mode !== 'box')),
            base.getContext('2d'), w, h,
        );
        // 已提交高亮按色拆满 alpha 层（与引擎 renderHighlightMultiplyLayer 同分组）
        const layers = new Map();
        const order = [];
        for (const cmd of cmds) {
            if (cmd.type !== 'highlight-multiply' || cmd.mode === 'box'
                || !cmd.points || cmd.points.length < 2) continue;
            const color = cmd.color || liveColor;
            let layer = layers.get(color);
            if (!layer) {
                layer = document.createElement('canvas');
                layer.width = w;
                layer.height = h;
                layers.set(color, layer);
                order.push(color);
            }
            strokeHighlightLayer(
                layer.getContext('2d'), cmd.points, color,
                brushDiameter(cmd.type, cmd.width || annot.getWidthForTool('highlight-multiply')),
            );
        }
        const live = document.createElement('canvas');
        live.width = w;
        live.height = h;
        const merged = document.createElement('canvas');
        merged.width = w;
        merged.height = h;
        const committedLive = layers.get(liveColor);
        if (committedLive) merged.getContext('2d').drawImage(committedLive, 0, 0);
        if (!order.includes(liveColor)) order.push(liveColor);
        ss._hlLivePreview = {base, layers, order, live, merged, liveColor};
        return true;
    } catch (e) {
        console.warn('[screenshot] highlight live preview layers unavailable, fallback', e);
        ss._hlLivePreview = null;
        return false;
    }
}

/**
 * 每帧荧光笔正片叠底预览合成：实时笔迹满 alpha 并入同色层，
 * 底图 + 各色层按出现顺序以 0.55 贴回 annotCtx。返回 false 表示未接管。
 */
export function compositeHighlightLivePreview() {
    const hl = ss._hlLivePreview;
    const {annotCtx, annotCanvas} = ss;
    if (!hl || !annotCtx || !annotCanvas || annotCanvas.width === 0) return false;
    const pts = annot.getCurrentPoints();
    if (pts.length >= 2) {
        const liveCtx = hl.live.getContext('2d');
        liveCtx.clearRect(0, 0, hl.live.width, hl.live.height);
        strokeHighlightLayer(
            liveCtx, pts, hl.liveColor,
            brushDiameter('highlight-multiply', annot.getWidthForTool('highlight-multiply')),
        );
        // 并入同色合并层（满 alpha 叠加同色不加深）
        hl.merged.getContext('2d').drawImage(hl.live, 0, 0);
    }
    annotCtx.clearRect(0, 0, annotCanvas.width, annotCanvas.height);
    annotCtx.drawImage(hl.base, 0, 0);
    for (const color of hl.order) {
        const layer = color === hl.liveColor ? hl.merged : hl.layers.get(color);
        annotCtx.save();
        annotCtx.globalAlpha = 0.55;
        annotCtx.drawImage(layer, 0, 0);
        annotCtx.restore();
    }
    return true;
}

/** 笔画结束/中断时释放预览分层（与 _committedSnapshot 同生命周期）。 */
export function endHighlightLivePreview() {
    ss._hlLivePreview = null;
}

/** 标注实时预览：重绘已提交的 + 当前绘制中的预览
 *  0.15.10：用 _committedSnapshot 快速恢复已提交内容，避免每帧全量重放。 */
export function redrawAnnotPreview() {
    const {isAnnotDragging, selCss, annotCtx, annotStartX, annotStartY, annotCurrentX, annotCurrentY, annotCanvas} = ss;
    if (!isAnnotDragging || !selCss) return;

    const tool = annot.getTool();
    // 0.15.11：聚光灯支持多次框选——预览新聚光灯时保留已提交的旧聚光灯
    if (ss._committedSnapshot) {
        // 0.15.10：快照恢复——O(1) drawImage 替代 O(n) 全量重放
        annotCtx.clearRect(0, 0, annotCanvas.width, annotCanvas.height);
        annotCtx.drawImage(ss._committedSnapshot, 0, 0);
    } else {
        redrawAnnotFull();
    }
    annotCtx.save();
    switch (tool) {
        case 'rect': {
            const x = Math.min(annotStartX, annotCurrentX);
            const y = Math.min(annotStartY, annotCurrentY);
            const w = Math.abs(annotCurrentX - annotStartX);
            const h = Math.abs(annotCurrentY - annotStartY);
            annotCtx.strokeStyle = annot.getColor();
            annotCtx.lineWidth = annot.getWidthForTool('rect');
            // 0.31.15：虚线段长随线宽自适应（annot.dashPattern），与成品 executeCommand 一致
            if (annot.getStrokeStyle() === 'dashed') annotCtx.setLineDash(annot.dashPattern(annot.getWidthForTool('rect')));
            annotCtx.strokeRect(x, y, w, h);
            annotCtx.setLineDash([]);
            break;
        }
        case 'ellipse': {
            const cx = (annotStartX + annotCurrentX) / 2;
            const cy = (annotStartY + annotCurrentY) / 2;
            const rx = Math.abs(annotCurrentX - annotStartX) / 2;
            const ry = Math.abs(annotCurrentY - annotStartY) / 2;
            annotCtx.strokeStyle = annot.getColor();
            annotCtx.lineWidth = annot.getWidthForTool('ellipse');
            // 0.31.15：虚线段长随线宽自适应（annot.dashPattern），与成品 executeCommand 一致
            if (annot.getStrokeStyle() === 'dashed') annotCtx.setLineDash(annot.dashPattern(annot.getWidthForTool('ellipse')));
            annotCtx.beginPath();
            annotCtx.ellipse(cx, cy, rx, ry, 0, 0, Math.PI * 2);
            annotCtx.stroke();
            annotCtx.setLineDash([]);
            break;
        }
        case 'arrow': {
            // 0.28.26：预览与最终命令共用 drawArrowShape（实心三角头部），
            // 保证拖动预览、松手成品、导出与录制涂画形状一致。
            annot.drawArrowShape(annotCtx, {x: annotStartX, y: annotStartY}, {x: annotCurrentX, y: annotCurrentY}, {
                color: annot.getColor(),
                width: annot.getWidthForTool('arrow'),
                dashed: annot.getStrokeStyle() === 'dashed',
            });
            break;
        }
        case 'pencil': {
            const pts = annot.getCurrentPoints();
            if (pts.length >= 2) {
                annotCtx.strokeStyle = annot.getColor();
                annotCtx.lineWidth = annot.getWidthForTool('pencil');
                annotCtx.lineCap = 'round';
                annotCtx.lineJoin = 'round';
                // 0.31.15：虚线段长随线宽自适应（annot.dashPattern），与成品 executeCommand 一致
                if (annot.getStrokeStyle() === 'dashed') annotCtx.setLineDash(annot.dashPattern(annot.getWidthForTool('pencil')));
                annotCtx.beginPath();
                annotCtx.moveTo(pts[0].x, pts[0].y);
                for (let i = 1; i < pts.length; i++) {
                    annotCtx.lineTo(pts[i].x, pts[i].y);
                }
                annotCtx.stroke();
                annotCtx.setLineDash([]);
            }
            break;
        }
        case 'highlight-multiply':
        case 'highlight-translucent': {
            // 0.15.8-fix：根据模式切换预览风格
            const hlMode = annot.getToolMode(tool);
            if (hlMode === 'box') {
                const bx = Math.min(annotStartX, annotCurrentX);
                const by = Math.min(annotStartY, annotCurrentY);
                const bw = Math.abs(annotCurrentX - annotStartX);
                const bh = Math.abs(annotCurrentY - annotStartY);
                const alpha = tool === 'highlight-multiply' ? 0.55 : 0.30;
                annotCtx.fillStyle = annot.withAlpha(annot.getColor(), alpha);
                annotCtx.fillRect(bx, by, bw, bh);
                annotCtx.strokeStyle = 'rgba(255, 255, 255, 0.5)';
                annotCtx.lineWidth = 1;
                annotCtx.setLineDash([4, 3]);
                annotCtx.strokeRect(bx, by, bw, bh);
                annotCtx.setLineDash([]);
                break;
            }
            const pts = annot.getCurrentPoints();
            if (pts.length >= 2) {
                // 0.28.26 补充：正片叠底走同层合并合成（重叠不加深，与成品一致）；
                // 分层未构建/构建失败时回退旧的直接 0.55 预览。
                if (tool === 'highlight-multiply' && compositeHighlightLivePreview()) break;
                const w = annot.getWidthForTool(tool);
                const alpha = tool === 'highlight-multiply' ? 0.55 : 0.30;
                annotCtx.strokeStyle = annot.withAlpha(annot.getColor(), alpha);
                annotCtx.lineWidth = brushDiameter(tool, w);
                annotCtx.lineCap = 'round';
                annotCtx.lineJoin = 'round';
                annotCtx.beginPath();
                annotCtx.moveTo(pts[0].x, pts[0].y);
                for (let i = 1; i < pts.length; i++) {
                    annotCtx.lineTo(pts[i].x, pts[i].y);
                }
                annotCtx.stroke();
            }
            break;
        }
        case 'eraser': {
            // 0.15.8-fix：根据模式切换预览风格
            const erMode = annot.getToolMode('eraser');
            if (erMode === 'box') {
                const bx = Math.min(annotStartX, annotCurrentX);
                const by = Math.min(annotStartY, annotCurrentY);
                const bw = Math.abs(annotCurrentX - annotStartX);
                const bh = Math.abs(annotCurrentY - annotStartY);
                annotCtx.fillStyle = 'rgba(255, 255, 255, 0.15)';
                annotCtx.fillRect(bx, by, bw, bh);
                annotCtx.strokeStyle = 'rgba(255, 255, 255, 0.6)';
                annotCtx.lineWidth = 1;
                annotCtx.setLineDash([4, 3]);
                annotCtx.strokeRect(bx, by, bw, bh);
                annotCtx.setLineDash([]);
                break;
            }
            const pts = annot.getCurrentPoints();
            if (pts.length >= 1) {
                const w = annot.getWidthForTool('eraser');
                const r = brushDiameter('eraser', w) / 2;
                annotCtx.globalCompositeOperation = 'destination-out';
                drawContinuousBrushPreview(annotCtx, pts, r * 2, '#000');
            }
            break;
        }
        case 'mosaic': {
            // 预览使用半透明连续笔画；最终渲染以同一轨迹裁剪经典像素块马赛克。
            const mosMode = annot.getToolMode('mosaic');
            if (mosMode === 'box') {
                const bx = Math.min(annotStartX, annotCurrentX);
                const by = Math.min(annotStartY, annotCurrentY);
                const bw = Math.abs(annotCurrentX - annotStartX);
                const bh = Math.abs(annotCurrentY - annotStartY);
                annotCtx.fillStyle = 'rgba(150, 150, 150, 0.4)';
                annotCtx.fillRect(bx, by, bw, bh);
                annotCtx.strokeStyle = 'rgba(255, 255, 255, 0.6)';
                annotCtx.lineWidth = 1;
                annotCtx.setLineDash([4, 3]);
                annotCtx.strokeRect(bx, by, bw, bh);
                annotCtx.setLineDash([]);
                break;
            }
            // brush 模式预览：半透明灰色笔画
            const pts = annot.getCurrentPoints();
            if (pts.length >= 1) {
                const r = brushDiameter(tool, annot.getBrushSize()) / 2;
                drawContinuousBrushPreview(annotCtx, pts, r * 2, 'rgba(150, 150, 150, 0.3)');
            }
            break;
        }
        case 'pixelate': {
            // 0.15.8-fix→fix：根据模式切换预览风格
            const pixMode = annot.getToolMode('pixelate');
            if (pixMode === 'brush') {
                // 画笔模式预览：半透明连续笔画，宽度与最终马赛克遮罩一致。
                const pts = annot.getCurrentPoints();
                if (pts.length >= 1) {
                    const r = brushDiameter(tool, annot.getBrushSize()) / 2;
                    drawContinuousBrushPreview(annotCtx, pts, r * 2, 'rgba(150, 150, 150, 0.3)');
                }
                break;
            }
            // box 模式（默认）
            const x = Math.min(annotStartX, annotCurrentX);
            const y = Math.min(annotStartY, annotCurrentY);
            const w = Math.abs(annotCurrentX - annotStartX);
            const h = Math.abs(annotCurrentY - annotStartY);
            annotCtx.fillStyle = 'rgba(150, 150, 150, 0.4)';
            annotCtx.fillRect(x, y, w, h);
            annotCtx.strokeStyle = 'rgba(255, 255, 255, 0.6)';
            annotCtx.lineWidth = 1;
            annotCtx.setLineDash([4, 3]);
            annotCtx.strokeRect(x, y, w, h);
            annotCtx.setLineDash([]);
            break;
        }
        case 'blur': {
            // 0.15.3：高斯模糊预览。brush 模式 = 连续圆角笔画；box 模式 = 半透明灰框。
            const blurMode = annot.getToolMode('blur');
            if (blurMode === 'brush') {
                const pts = annot.getCurrentPoints();
                if (pts.length >= 1) {
                    const r = brushDiameter(tool, annot.getBrushSize()) / 2;
                    drawContinuousBrushPreview(annotCtx, pts, r * 2, 'rgba(150, 150, 150, 0.3)');
                }
            } else {
                const bx = Math.min(annotStartX, annotCurrentX);
                const by = Math.min(annotStartY, annotCurrentY);
                const bw = Math.abs(annotCurrentX - annotStartX);
                const bh = Math.abs(annotCurrentY - annotStartY);
                annotCtx.fillStyle = 'rgba(150, 150, 150, 0.4)';
                annotCtx.fillRect(bx, by, bw, bh);
                annotCtx.strokeStyle = 'rgba(255, 255, 255, 0.6)';
                annotCtx.lineWidth = 1;
                annotCtx.setLineDash([4, 3]);
                annotCtx.strokeRect(bx, by, bw, bh);
                annotCtx.setLineDash([]);
            }
            break;
        }
        case 'spotlight':
        case 'spotlight-multi': {
            // 0.15.12：聚光灯预览——四条遮罩条（与最终渲染一致）
            const sx = Math.min(annotStartX, annotCurrentX);
            const sy = Math.min(annotStartY, annotCurrentY);
            const sw = Math.abs(annotCurrentX - annotStartX);
            const sh = Math.abs(annotCurrentY - annotStartY);
            annotCtx.save();
            annotCtx.fillStyle = 'rgba(0,0,0,0.6)';
            annotCtx.fillRect(0, 0, ss.annotCanvas.width, sy);
            annotCtx.fillRect(0, sy + sh, ss.annotCanvas.width, ss.annotCanvas.height - sy - sh);
            annotCtx.fillRect(0, sy, sx, sh);
            annotCtx.fillRect(sx + sw, sy, ss.annotCanvas.width - sx - sw, sh);
            annotCtx.restore();
            break;
        }
        case 'magnifier': {
            // 0.15.9：放大镜预览——半透明矩形 + 虚线框 + 倍率提示。
            const mx = Math.min(annotStartX, annotCurrentX);
            const my = Math.min(annotStartY, annotCurrentY);
            const mw = Math.abs(annotCurrentX - annotStartX);
            const mh = Math.abs(annotCurrentY - annotStartY);
            if (mw > 4 && mh > 4) {
                const zoom = annot.getMagnifierZoom();
                annotCtx.fillStyle = 'rgba(74, 158, 255, 0.15)';
                annotCtx.fillRect(mx, my, mw, mh);
                annotCtx.strokeStyle = 'rgba(255, 255, 255, 0.7)';
                annotCtx.lineWidth = 2;
                annotCtx.setLineDash([4, 3]);
                annotCtx.strokeRect(mx, my, mw, mh);
                annotCtx.setLineDash([]);
                annotCtx.fillStyle = 'rgba(255, 255, 255, 0.8)';
                annotCtx.font = '12px sans-serif';
                annotCtx.textAlign = 'center';
                annotCtx.textBaseline = 'middle';
                annotCtx.fillText(`${zoom}×`, mx + mw / 2, my + mh / 2);
            }
            break;
        }
    }
    annotCtx.restore();
    ss.gifRecHooks?.onDraw?.();
}

/** 全量重绘标注层（已提交的命令）
 *  0.11.8-e：走引擎的 renderCommandsTo 保证 highlight-multiply 同色不加深。 */
export function redrawAnnotFull() {
    const {selCss, annotCanvas, annotCtx} = ss;
    if (!selCss || annotCanvas.width === 0) return;
    annotCtx.clearRect(0, 0, annotCanvas.width, annotCanvas.height);
    annot.renderCommandsTo(annot.getCommands(), annotCtx, annotCanvas.width, annotCanvas.height);
    ss.gifRecHooks?.onDraw?.();
}

// ── 0.28.26：Shift 连续直线预览（铅笔工具）─────────────────────────────
//
// 预览不进入 commands 撤销栈；已提交内容用快照 O(1) 恢复（快照与引擎
// commitVersion 比对，undo/redo/提交段后自动重拍），避免每帧全量重放。

/** 拍摄已提交内容快照（调用时 annotCanvas 必须只含已提交内容）。 */
function captureLineSnapshot() {
    const {annotCanvas} = ss;
    if (!annotCanvas || annotCanvas.width === 0) {
        ss._lineSnapshot = null;
        ss._lineSnapshotVer = annot.getCommitVersion();
        return;
    }
    if (!ss._lineSnapshot) ss._lineSnapshot = document.createElement('canvas');
    if (ss._lineSnapshot.width !== annotCanvas.width || ss._lineSnapshot.height !== annotCanvas.height) {
        ss._lineSnapshot.width = annotCanvas.width;
        ss._lineSnapshot.height = annotCanvas.height;
    }
    const snapCtx = ss._lineSnapshot.getContext('2d');
    snapCtx.clearRect(0, 0, annotCanvas.width, annotCanvas.height);
    snapCtx.drawImage(annotCanvas, 0, 0);
    ss._lineSnapshotVer = annot.getCommitVersion();
}

/**
 * 重绘 Shift 连线预览：恢复已提交内容后，从锚点到最新鼠标位置画一条
 * 任意角度直线（复用当前笔画颜色/宽度/虚线样式，与成品 pencil 一致）。
 * 由 index.js 的 rAF 节流循环调用；无锚点时等价于恢复已提交内容。
 */
export function redrawAnnotLinePreview() {
    const {selCss, annotCanvas, annotCtx} = ss;
    if (!selCss || !annotCanvas || annotCanvas.width === 0) return;
    // 快照缺失或版本落后（undo/redo/清空/提交段）时重拍——此刻画布只含已提交内容
    if (!ss._lineSnapshot || ss._lineSnapshotVer !== annot.getCommitVersion()) {
        captureLineSnapshot();
    } else {
        annotCtx.clearRect(0, 0, annotCanvas.width, annotCanvas.height);
        annotCtx.drawImage(ss._lineSnapshot, 0, 0);
    }
    const anchor = annot.getLineAnchor();
    const end = annot.getLinePreviewEnd();
    if (anchor && end) {
        annotCtx.save();
        annotCtx.strokeStyle = annot.getColor();
        annotCtx.lineWidth = annot.getStrokeWidth();
        annotCtx.lineCap = 'round';
        annotCtx.lineJoin = 'round';
        // 0.31.15：虚线段长随线宽自适应（annot.dashPattern），与成品 pencil 一致
        if (annot.getStrokeStyle() === 'dashed') annotCtx.setLineDash(annot.dashPattern(annot.getStrokeWidth()));
        annotCtx.beginPath();
        annotCtx.moveTo(anchor.x, anchor.y);
        annotCtx.lineTo(end.x, end.y);
        annotCtx.stroke();
        annotCtx.restore();
    }
    ss.gifRecHooks?.onDraw?.();
}

/** 清除连线预览，恢复为已提交内容（Shift 松开 / Esc / 指针取消等）。 */
export function clearLinePreview() {
    const {selCss, annotCanvas, annotCtx} = ss;
    if (!selCss || !annotCanvas || annotCanvas.width === 0) return;
    if (ss._lineSnapshot && ss._lineSnapshotVer === annot.getCommitVersion()) {
        annotCtx.clearRect(0, 0, annotCanvas.width, annotCanvas.height);
        annotCtx.drawImage(ss._lineSnapshot, 0, 0);
    } else {
        redrawAnnotFull();
    }
    ss.gifRecHooks?.onDraw?.();
}
