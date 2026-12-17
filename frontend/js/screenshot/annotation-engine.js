//! 标注引擎（0.11.7-b，0.11.8 加 pixelate，0.11.8-b 加 watermark，0.11.9-a 水印独立图层，0.15.1 配置 store 重构 + TOOL_CAPS + 模式切换）：多种标注 + 撤销 + 颜色/粗细。
//!
//! 标注数据模型：
//! ```typescript
//! interface AnnotationCommand {
//!   type: 'rect' | 'ellipse' | 'arrow' | 'pencil' | 'text' | 'number'
//!       | 'mosaic' | 'pixelate' | 'eraser' | 'blur'
//!       | 'highlight-multiply' | 'highlight-translucent'
//!       | 'spotlight' | 'magnifier';
//!   points: {x: number, y: number}[];  // 物理像素坐标，相对裁剪区左上角
//!   color?: string;
//!   width?: number;
//!   fill?: boolean;
//!   text?: string;
//!   style?: 'solid' | 'dashed';         // 0.15.0：笔画样式
//!   mode?: 'box' | 'brush';            // 0.15.1：框选/画笔模式（supportMode 工具）
//!   textConfig?: {                     // 0.15.2：文字配置（text/number 工具）
//!     fontSize: number, fontFamily: string,
//!     bold: boolean, italic: boolean, shadow: boolean
//!   };
//! }
//! ```
//!
//! - `mosaic` / `pixelate`：框选与连续画笔共用经典像素块马赛克算法
//! - `pixelate`（经典像素化马赛克）：矩形框选 [起点, 终点]，整个区域分块平均色填充
//!
//! **水印**（0.11.9-a 起独立于 commands 栈）：
//!   `watermarkConfig: { text, layout, color, opacity } | null`。
//!   覆盖式配置——同一次 overlay 会话内只保留最后一次 `commitWatermark`，不进撤销栈。
//!   `renderCommandsTo` 每次重绘时把 watermarkConfig 画在最上层。
//!   动机：0.11.8 把水印当 command push 进撤销栈，同一水印文字点两次就叠两层；
//!   多次应用/换保存格式都会视觉上"多层水印"。改为单例配置后天然只有一层。
//!
//! 标注坐标使用**物理像素**（canvas 内部像素）坐标系，与裁剪区像素对齐。
//! 前端鼠标事件 `offsetX/Y` 为 CSS 像素，需乘 `renderScale` 转物理像素。

import {TOOL_CAPS} from './ss-state.js';
import {brushDiameter, clampSize} from './brush-size.js';
// 0.29.4：嵌图的排版/配色/绘制分别下沉到三个同级模块——overlay-text-layout.js
// （排版，纯）、overlay-ink-color.js（配色与选色，纯）、overlay-render.js（画布绘制，
// 只吃显式像素源）。本文件只管图层状态与标注绘制。
import {drawOverlay, drawLoadingSpinner} from './overlay-render.js';

/** 当前工具类型 */
let currentTool = 'rect';

/** 当前颜色 */
let currentColor = '#ff0000';
/** 0.15.1：分类配置 store（替代单一 currentWidth）
 *  按工具语义分类——笔画（stroke）/ 画笔（brush）/ 文字（text）/ 效果（effect）
 *  颜色全局共享。 */
const config = {
    color: '#ff0000',
    stroke: {width: 4, style: 'solid'},           // 笔画类：形状/箭头/铅笔
    brush: {size: 16},                             // 画笔类：马赛克/模糊/橡皮/高亮
    text: {fontSize: 24, fontFamily: 'sans-serif', bold: false, italic: false, shadow: false},
    effect: {pixelateBlock: 10, blurIntensity: 8},  // 效果类
};
/** 0.15.1→fix：per-group 模式记忆（'box' | 'brush'），写入 command。
 *  同组工具（如 mosaic/pixelate/blur 共享 'blur' 组）切换时模式保持一致，
 *  不会「同组切换就变回去」。组名来自 TOOL_CAPS[tool].modeGroup。 */
const groupMode = {
    blur: 'brush',
    eraser: 'brush',
    highlight: 'brush',
};
/** 是否填充（矩形/椭圆） */
let currentFill = false;
/** 标注历史栈 */
let commands = [];
/** 当前撤销位置（-1 = 无撤销，0 = 已撤销到开头） */
let undoIndex = -1;
/** 当前绘制中的点序列（铅笔/橡皮擦用） */
let currentPoints = [];
/** 绘制起点（矩形/椭圆/箭头/马赛克用） */
let drawStartX = 0, drawStartY = 0;
/** 等待输入文字的临时命令（文本工具用） */
let pendingTextCmd = null;
/** 标注 canvas 上下文 */
let ctx = null;
/** 标注 canvas 元素 */
let canvas = null;
/** 原始裁剪区图像（用于马赛克/橡皮擦恢复） */
let cropImageData = null;
/** 原始裁剪区缓存 canvas（高斯模糊嵌图背景复用） */
let cropSourceCanvas = null;
let ownsCropSourceCanvas = false;
/** 水印配置（0.11.9-a 起独立于 commands 栈；null = 无水印）
 *  形状: { text, layout, color, opacity } | null */
let watermarkConfig = null;
/** 0.15.9：放大镜倍率（默认 1.3，可由工具栏子菜单切换） */
let magnifierZoom = 1.3;
/**
 * OCR/翻译嵌图图层（0.11.10-h：与水印同为"配置型独立图层"）。
 *
 * 一次会话只保留一份 —— OCR 结果 + 可选的译文,覆盖式配置,不进 commands 撤销栈。
 * mode 决定当前是否画嵌图 + 画的是原文还是译文;两次点[识别]切换 mode/开关同一层。
 *
 * 阶段二 c/d 先用简单占位实现:平均色矩形 + 纯文字（字号自适应留 h 阶段）。
 *
 * 形状:
 *   overlayLayer = {
 *     mode: 'source' | 'translated' | null,   // null = 关闭嵌图（layer 仍存,便于再打开）
 *     lines: [
 *       {
 *         rect: { x, y, w, h },   // 物理像素相对裁剪区（与 word.bounding_rect 同坐标系）
 *         srcText: string,        // 原文
 *         dstText: string | null, // 译文（首次翻译前为 null）
 *         // 行级配色缓存（样式变化时由 setOverlay / setOverlayStyle 清空）：
 *         bgColor: string | null,      // 采样得到的行背景平均色
 *         inkColor / inkSampled:      // 采样字色 / 逐字符采样结果
 *         blurBase: string | null,     // 模糊底的垫底色
 *         blurTone: object | null,     // 模糊底合成后的明暗分布（0.29.4，中性字色档用）
 *         neutralTone: object | null,  // 中性字色档的字色与 scrim（0.29.4）
 *         charRects: object[] | null,  // 逐字符框（OCR char_boxes，字色采样按字符分组）
 *         wordRects: object[] | null,  // 词框（无字符框的行按词分组，0.29.5）
 *       },
 *     ],
 *     bgStrategy: 'average' | 'blur' | 'solid',  // (§2.8) 背景策略
 *     inkMode: 'neutral' | 'sampled',  // (0.29.4) 译文字色：中性自适应 / 采样原色；原文嵌图恒用采样
 *     fontScale: number,           // (§2.9 j 微调) 字号缩放系数,默认 1.0
 *     showOriginal: boolean,       // (§2.4 j) 译文模式下叠加半透明原文小字
 *     translationTargetLang: string | null,   // 首次翻译时记录目标语言,重复调用可复用
 *     loading: boolean,            // 0.11.10-k:翻译中状态,在嵌图中心显示 loading 动画
 *   }
 */
let overlayLayer = null;

// H2 优化：loading 动画快照——loading 期间用快照恢复 + 仅重绘 spinner，
// 避免每 50ms 全量重放标注命令 + 逐像素采样。
let _skipLoadingSpinner = false;
let _loadingSnapshot = null;

// M2 优化：Canvas 对象池——避免标注重绘时反复 createElement('canvas') + GC
const _canvasPool = [];
const MAX_POOL_SIZE = 4;

/** M2 优化：从池中获取 canvas，尺寸不匹配时自动 resize。
 *  复用时重置所有关键 canvas 状态——上次调用者可能遗留了 globalCompositeOperation='source-in'
 *  或 filter='blur(...)'，不重置会导致新笔画完全不可见。 */
function acquireCanvas(w, h) {
    const c = _canvasPool.length > 0 ? _canvasPool.pop() : document.createElement('canvas');
    if (c.width !== w || c.height !== h) {
        c.width = w;
        c.height = h;
    }
    const ctx = c.getContext('2d');
    if (ctx) {
        ctx.globalCompositeOperation = 'source-over';
        ctx.globalAlpha = 1.0;
        ctx.filter = 'none';
        ctx.imageSmoothingEnabled = true;
        ctx.clearRect(0, 0, w, h);
    }
    return c;
}

/** M2 优化：归还 canvas 到池中供下次复用 */
function releaseCanvas(c) {
    if (_canvasPool.length < MAX_POOL_SIZE) {
        const ctx = c.getContext('2d');
        if (ctx) {
            // 重置状态，确保下次 acquireCanvas 取出时是干净的
            ctx.globalCompositeOperation = 'source-over';
            ctx.globalAlpha = 1.0;
            ctx.filter = 'none';
            ctx.clearRect(0, 0, c.width, c.height);
        }
        _canvasPool.push(c);
    }
}

// ── 0.28.26：Shift 连续直线状态（铅笔工具，图片坐标系物理像素）──────────
// 锚点/预览终点都保存在图片（物理像素）坐标，CSS↔位图换算沿用调用方现有
// annotationPoint 链路；图片平移/缩放和混合 DPI 下预览与点击落点一致。
/** 当前连线锚点（{x,y} | null）。来自普通点击、上一笔结束位置或已提交段终点。 */
let lineAnchor = null;
/** Shift 是否按住（连线模式激活中）。松开即结束当前连续连线及预览。 */
let lineShiftHeld = false;
/** 最新预览终点（{x,y} | null）——Shift 按住期间跟随鼠标。 */
let linePreviewEnd = null;
/** 已提交内容版本号——redrawAll/reset 每次递增，供预览快照失效判断。 */
let commitVersion = 0;

/** 设置连线锚点（null 清除）。坐标为图片物理像素。 */
export function setLineAnchor(p) {
    lineAnchor = p ? {x: p.x, y: p.y} : null;
}

/** 读取当前连线锚点（只读副本）。 */
export function getLineAnchor() {
    return lineAnchor ? {...lineAnchor} : null;
}

/** 标记 Shift 按住/松开。松开 = 结束当前连续连线及预览（锚点一并清理，
 *  再按 Shift 时由普通点击/上一笔终点/首击重新设起点）。
 *  0.28.26 补充：仅在状态真正变化时清理——之前未按住 Shift 时不得误清锚点
 *  （线段工具普通待定锚点不依赖 Shift，无关的 Shift 起落不能吃掉它）。 */
export function setLineShiftHeld(held) {
    const changed = lineShiftHeld !== !!held;
    if (!changed) return false;
    lineShiftHeld = !!held;
    if (!lineShiftHeld) {
        linePreviewEnd = null;
        lineAnchor = null;
    }
    return changed;
}

/** 0.28.26 补充：连线是否有待定段（锚点存在且当前上下文连线激活）。
 *  画笔仅在 Shift 按住时算待定；线段工具锚点常驻待定（点两下成段，无需修饰键）。
 *  Esc/切工具/撤销重做/清空/指针取消等「先结束连线再走原行为」的清理路径
 *  用它判断，替代仅覆盖 Shift 场景的 isLinePreviewActive。 */
export function isLinePending() {
    return !!lineAnchor && (lineShiftHeld || currentTool === 'line');
}

/** 更新预览终点（Shift 按住期间鼠标最新位置）。 */
export function setLinePreviewEnd(p) {
    linePreviewEnd = p ? {x: p.x, y: p.y} : null;
}

/** 读取最新预览终点（只读副本）。 */
export function getLinePreviewEnd() {
    return linePreviewEnd ? {...linePreviewEnd} : null;
}

/** 连线预览是否处于激活态（Shift 按住且有锚点，可能正在显示预览线）。 */
export function isLinePreviewActive() {
    return lineShiftHeld && !!lineAnchor;
}

/** 清理连线状态（工具切换/撤销/重做/清空/会话切换/指针取消时调）。
 *  已提交段保留；锚点不跨会话或跨操作连接。 */
export function clearLineState() {
    lineAnchor = null;
    lineShiftHeld = false;
    linePreviewEnd = null;
}

/** 0.28.26：丢弃进行中的笔画点列（铅笔点击设锚点路径，不提交命令）。 */
export function discardActiveStroke() {
    currentPoints = [];
}

/** 读取已提交内容版本号（预览快照失效判断用）。 */
export function getCommitVersion() {
    return commitVersion;
}

/**
 * 提交一段连线（锚点→终点）为独立可撤销的 pencil 命令，锚点更新为终点。
 * 0.28.26：画笔 Shift 连线与线段工具（点两下/拖拽，见 index.js line 分支）共用；
 * 两点 pencil 命令按直线段渲染，虚线样式同画笔。
 * 零长点不产生空历史（仅锚点更新）。
 * 返回提交的命令，未提交（无锚点/零长）返回 null。
 */
export function commitLineSegment(p) {
    if (!lineAnchor) return null;
    const end = {x: p.x, y: p.y};
    const dx = end.x - lineAnchor.x;
    const dy = end.y - lineAnchor.y;
    const prevAnchor = {...lineAnchor};
    lineAnchor = end;
    if (Math.hypot(dx, dy) < 0.5) return null;  // 零长点不写入不可见的空命令
    const cmd = {
        type: 'pencil',
        points: [prevAnchor, end],
        color: currentColor,
        width: config.stroke.width,
        fill: false,
        style: config.stroke.style,
    };
    commands = commands.slice(0, undoIndex + 1);
    commands.push(cmd);
    undoIndex = commands.length - 1;
    redrawAll();
    return cmd;
}

/**
 * 0.31.15：虚线段长随线宽自适应——dash≈2×宽、gap≈1×宽（默认宽 4 时维持旧固定 [8,4] 观感）；
 * 窄线给最小段长，避免 1-2px 时 dash/gap 小到糊成实线。
 * 箭头/矩形/椭圆/铅笔（两点连线）的成品绘制与 ss-draw 拖拽预览共用，export 供后者引用。
 * @param {number} width 线宽（bitmap px）
 * @returns {number[]} canvas setLineDash 段长模式
 */
export function dashPattern(width) {
    const w = width > 0 ? width : 4;
    return [Math.max(w * 2, 6), Math.max(w, 3)];
}

/**
 * 0.28.26：箭头几何与绘制（预览与最终命令共用的唯一实现）。
 *
 * 实心三角头部替代旧"两翼独立粗线拼接"——独立子路径的端帽无法连续成尖角，
 * 仅设置 lineJoin 不能跨子路径连接，粗线箭头尖端会出现凹口。
 * - 头部长度随线宽变化，并按箭头总长度限幅（不越过起点反向）
 * - 箭杆止于头部底边附近并少量重叠（同色满 alpha 无接缝）；虚线只作用于箭杆，头部实心
 * - 零长退化：实心圆点；极短箭头整体退化为头部
 *
 * @param {CanvasRenderingContext2D} c 目标上下文
 * @param {{x:number,y:number}} p1 起点（尾）
 * @param {{x:number,y:number}} p2 终点（尖）
 * @param {{color:string, width:number, dashed?:boolean}} opts 颜色/线宽/虚线
 */
export function drawArrowShape(c, p1, p2, opts) {
    const width = (opts && opts.width > 0) ? opts.width : 4;
    const color = (opts && opts.color) || currentColor;
    const dx = p2.x - p1.x;
    const dy = p2.y - p1.y;
    const len = Math.hypot(dx, dy);
    c.save();
    c.strokeStyle = color;
    c.fillStyle = color;
    c.lineWidth = width;
    c.lineCap = 'round';
    c.lineJoin = 'round';
    if (len < 0.75) {
        // 零长退化：实心圆点（半径跟随线宽），有明确可见结果
        c.beginPath();
        c.arc(p1.x, p1.y, Math.max(width / 2, 1), 0, Math.PI * 2);
        c.fill();
        c.restore();
        return;
    }
    const angle = Math.atan2(dy, dx);
    // 头部长度：随线宽变化（与旧版 6×width 比例一致），按总长限幅
    const headLen = Math.min(width * 6, len);
    const halfAngle = 0.4;
    // 箭杆止于头部底边附近并少量重叠（重叠 1/4 头长）；极短箭头无箭杆
    const shaftLen = len - headLen * 0.75;
    if (shaftLen > 0) {
        if (opts && opts.dashed) c.setLineDash(dashPattern(width));
        c.beginPath();
        c.moveTo(p1.x, p1.y);
        c.lineTo(p1.x + Math.cos(angle) * shaftLen, p1.y + Math.sin(angle) * shaftLen);
        c.stroke();
        c.setLineDash([]);
    }
    // 实心三角头部（单个闭合子路径，无端帽接缝）
    c.beginPath();
    c.moveTo(p2.x, p2.y);
    c.lineTo(p2.x - headLen * Math.cos(angle - halfAngle), p2.y - headLen * Math.sin(angle - halfAngle));
    c.lineTo(p2.x - headLen * Math.cos(angle + halfAngle), p2.y - headLen * Math.sin(angle + halfAngle));
    c.closePath();
    c.fill();
    c.restore();
}

// ── 初始化和重置 ──────────────────────────────────────

/** 绑定标注 canvas */
let renderListener = null;
/** 录制上传只订阅画布变化，不在静止桌面上持续编码。 */
export function setRenderListener(listener) { renderListener = listener; }

export function init(annotCanvas) {
    canvas = annotCanvas;
    ctx = annotCanvas.getContext('2d');
}

/** 重置标注状态（新选区时调） */
export function reset(cropW, cropH, cropImageDataRef, sourceCanvas = null) {
    commands = [];
    undoIndex = -1;
    currentPoints = [];
    clearLineState();  // 0.28.26：锚点不跨会话连接
    commitVersion++;
    cropImageData = cropImageDataRef;
    if (ownsCropSourceCanvas && cropSourceCanvas) {
        cropSourceCanvas.width = 0;
        cropSourceCanvas.height = 0;
    }
    cropSourceCanvas = null;
    ownsCropSourceCanvas = false;
    if (sourceCanvas && sourceCanvas !== canvas && sourceCanvas.width === cropW && sourceCanvas.height === cropH) {
        // 编辑会话底图只读共享，不再为马赛克/模糊/橡皮擦复制一整张长图。
        cropSourceCanvas = sourceCanvas;
    } else if (cropImageDataRef) {
        cropSourceCanvas = document.createElement('canvas');
        ownsCropSourceCanvas = true;
        cropSourceCanvas.width = cropW;
        cropSourceCanvas.height = cropH;
        cropSourceCanvas.getContext('2d').putImageData(cropImageDataRef, 0, 0);
    }
    watermarkConfig = null;  // 0.11.9-a：新选区清水印,防止上一轮残留
    overlayLayer = null;     // 0.11.10-h：新选区清嵌图图层
    if (canvas) {
        canvas.width = cropW;
        canvas.height = cropH;
        ctx.clearRect(0, 0, canvas.width, canvas.height);
    }
}

/**
 * 0.20.6：仅更新裁剪区域数据（选区移动后调），不重置 commands。
 * 选区移动 1px 后裁剪区域改变，马赛克/模糊等依赖 cropImageData 的工具
 * 需要新的底图数据。标注命令保持不变（坐标为相对裁剪区的物理像素）。
 */
export function updateCropData(cropImageDataRef, cropW, cropH) {
    cropImageData = cropImageDataRef;
    if (cropImageDataRef) {
        if (!cropSourceCanvas || !ownsCropSourceCanvas) {
            cropSourceCanvas = document.createElement('canvas');
            ownsCropSourceCanvas = true;
        }
        cropSourceCanvas.width = cropW;
        cropSourceCanvas.height = cropH;
        cropSourceCanvas.getContext('2d').putImageData(cropImageDataRef, 0, 0);
    }
}

/**
 * 0.29.2：平移全部标注命令坐标（选区移动/缩放后由 index.js 调用）。
 * 所有命令类型统一以 `points` 数组承载坐标（两点工具取首尾、笔刷工具取完整
 * 轨迹），平移即遍历加法；撤销/重做栈随 commands 原地平移，undoIndex 不变。
 * 幂等：dx=dy=0 直接返回。commitVersion 递增使 0.15.10 预览快照失效。
 */
export function translateCommands(dx, dy) {
    if (!dx && !dy) return;
    for (const cmd of commands) {
        if (!Array.isArray(cmd.points)) continue;
        for (const p of cmd.points) {
            p.x += dx;
            p.y += dy;
        }
    }
    clearLineState();  // 0.28.26 连线锚点坐标已过期，防止跨选区画连线
    commitVersion++;
}

/**
 * 0.29.2：选区移动/缩放后重设画布几何与裁剪数据，保留标注命令并重放。
 * 与 reset 的区别：commands/undoIndex/水印配置全部保留（命令坐标已由调用方
 * translateCommands 平移到新裁剪区坐标系，即"钉住屏幕内容"语义）；出界部分
 * 由画布边界自然裁掉。OCR 嵌图图层不在此处理（invalidateSelectionContent 已清）。
 */
export function rebase(cropW, cropH, cropImageDataRef) {
    currentPoints = [];
    commitVersion++;
    updateCropData(cropImageDataRef, cropW, cropH);
    if (canvas) {
        canvas.width = cropW;
        canvas.height = cropH;
    }
    redrawAll();
}

// ── 工具切换 ──────────────────────────────────────────

export function setTool(tool) {
    currentTool = tool;
}

export function getTool() {
    return currentTool;
}

export function setColor(color) {
    currentColor = color;
}

export function getColor() {
    return currentColor;
}

// 0.15.1：分类配置 getter/setter

/** 按工具的 widthCat 返回对应配置层的数值 */
export function getWidthForTool(tool) {
    const caps = TOOL_CAPS[tool];
    if (!caps || !caps.widthCat) return 0;
    switch (caps.widthCat) {
        case 'stroke':
            return config.stroke.width;
        case 'brush':
            return config.brush.size;
        case 'text':
            return config.text.fontSize;
        case 'effect':
            return config.effect.blurIntensity;  // 0.15.11：统一用 blurIntensity
        default:
            return 0;
    }
}

export function setStrokeWidth(w) {
    if (currentPoints.length) return;
    const value = clampSize('stroke', w);
    if (value !== null) config.stroke.width = value;
}

export function getStrokeWidth() {
    return config.stroke.width;
}

export function setBrushSize(s) {
    if (currentPoints.length) return;
    const value = clampSize('brush', s);
    if (value !== null) config.brush.size = value;
}

export function getBrushSize() {
    return config.brush.size;
}

export function setTextConfig(partial) {
    Object.assign(config.text, partial);
}

export function getTextConfig() {
    return {...config.text};
}

export function setEffectConfig(partial) {
    Object.assign(config.effect, partial);
}

export function getEffectConfig() {
    return {...config.effect};
}

/** 0.15.1→fix：per-group 模式。同组工具共享模式记忆。 */
export function getToolMode(tool) {
    const mg = TOOL_CAPS[tool]?.modeGroup;
    return mg ? (groupMode[mg] || 'brush') : 'brush';
}

export function setToolMode(tool, mode) {
    const mg = TOOL_CAPS[tool]?.modeGroup;
    if (mg) groupMode[mg] = mode;
}

// 0.15.1 兼容包装：旧 setWidth/getWidth
export function setWidth(w) {
    setStrokeWidth(w);
}

export function getWidth() {
    return getWidthForTool(currentTool);
}

export function setFill(fill) {
    currentFill = fill;
}

// 0.15.0/0.15.1：笔画样式（实线/虚线），存入 config.stroke.style
export function setStrokeStyle(style) {
    config.stroke.style = style === 'dashed' ? 'dashed' : 'solid';
}

export function getStrokeStyle() {
    return config.stroke.style;
}

export function getFill() {
    return currentFill;
}

// ── 绘制操作 ──────────────────────────────────────────

/** 开始绘制（工具按下时调） */
export function startDraw(x, y) {
    // 0.15.13：单次聚光灯——开始新框选时立即清理上一轮聚光灯
    // 这样预览时不会同时显示新旧两个聚光灯的遮罩
    if (currentTool === 'spotlight') {
        commands = commands.filter(c => c.type !== 'spotlight');
        undoIndex = Math.min(undoIndex, commands.length - 1);
        redrawAll();
    }
    drawStartX = x;
    drawStartY = y;
    currentPoints = [{x, y}];
    return currentTool;
}

/** 拖拽绘制中 */
export function moveDraw(x, y) {
    // 0.15.1→fix：用 TOOL_CAPS + getToolMode 决定点序列 vs 起点终点
    const caps = TOOL_CAPS[currentTool];
    if (!caps) return;
    const useStream = caps.supportMode
        ? (getToolMode(currentTool) === 'brush')
        : (caps.points === 'stream');
    if (useStream) {
        currentPoints.push({x, y});
    }
}

/** 获取当前绘制中的点序列（供主脚本实时预览用）。 */
export function getCurrentPoints() {
    return currentPoints;
}

/** 结束绘制，生成 AnnotationCommand */
export function endDraw(x, y) {
    const points = [...currentPoints];
    const lastPoint = {x, y};
    // 0.15.1→fix：用 TOOL_CAPS + getToolMode 决定点序列 vs 起点终点
    const caps = TOOL_CAPS[currentTool] || TOOL_CAPS.select;
    const useStream = caps.supportMode
        ? (getToolMode(currentTool) === 'brush')
        : (caps.points === 'stream');
    const cmdPoints = useStream ? points : [{x: drawStartX, y: drawStartY}, lastPoint];

    const cmd = {
        type: currentTool,
        points: cmdPoints,
        color: currentColor,
        width: getWidthForTool(currentTool),
        fill: currentFill,
        style: config.stroke.style,  // 0.15.0：笔画样式写入 command
        mode: caps.supportMode ? getToolMode(currentTool) : undefined,  // 0.15.1→fix：模式写入 command
    };

    // 如果是文本工具，需要用户输入文字；通过回调交给主脚本处理
    if (currentTool === 'text') {
        // 保存临时命令，等待文本输入完成
        pendingTextCmd = cmd;
        pendingTextCmd.textConfig = {...config.text};
        currentPoints = [];
        return {needsText: true, x: drawStartX, y: drawStartY};
    }

    // 0.15.2：数字标号——counter 从 undo 栈实时推算，不单独维护
    if (currentTool === 'number') {
        const counter = commands.slice(0, undoIndex + 1).filter((c) => c.type === 'number').length + 1;
        cmd.text = String(counter);
        cmd.textConfig = {...config.text};
        commands = commands.slice(0, undoIndex + 1);
        commands.push(cmd);
        undoIndex = commands.length - 1;
        redrawAll();
        currentPoints = [];
        return {needsText: false};
    }

    // 裁剪掉 undoIndex 之后的命令（新命令覆盖重做历史）
    commands = commands.slice(0, undoIndex + 1);
    // 0.15.12：聚光灯（单次）替换旧的；多次聚光灯允许叠加
    if (currentTool === 'spotlight') {
        commands = commands.filter(c => c.type !== 'spotlight');
    }
    commands.push(cmd);
    undoIndex = commands.length - 1;

    // 重绘
    redrawAll();

    // 清理
    currentPoints = [];
    return {needsText: false};
}

/** 提交文本标注（由主脚本在用户确认文本后调用） */
export function commitText(text) {
    if (!pendingTextCmd) return;
    pendingTextCmd.text = text;
    commands = commands.slice(0, undoIndex + 1);
    commands.push(pendingTextCmd);
    undoIndex = commands.length - 1;
    pendingTextCmd = null;
    redrawAll();
}

/** 取消文本标注 */
export function cancelText() {
    pendingTextCmd = null;
    currentPoints = [];
}

/** 执行一个标注命令（撤销/重做时重绘用，外部合成时也调） */
export function executeCommand(cmd, targetCtx) {
    const c = targetCtx || ctx;
    if (!c) return;
    c.save();
    // 根据 cmd.type 绘制
    switch (cmd.type) {
        case 'rect':
            if (cmd.points.length >= 2) {
                const [p1, p2] = cmd.points;
                const x = Math.min(p1.x, p2.x);
                const y = Math.min(p1.y, p2.y);
                const w = Math.abs(p2.x - p1.x);
                const h = Math.abs(p2.y - p1.y);
                c.strokeStyle = cmd.color || currentColor;
                c.lineWidth = cmd.width || getWidthForTool(cmd.type);
                if (cmd.style === 'dashed' || (cmd.style === undefined && config.stroke.style === 'dashed')) c.setLineDash(dashPattern(cmd.width || getWidthForTool(cmd.type)));
                c.strokeRect(x, y, w, h);
                c.setLineDash([]);
                if (cmd.fill) {
                    c.fillStyle = cmd.color || currentColor;
                    c.globalAlpha = 0.2;
                    c.fillRect(x, y, w, h);
                }
            }
            break;
        case 'ellipse':
            if (cmd.points.length >= 2) {
                const [p1, p2] = cmd.points;
                const cx = (p1.x + p2.x) / 2;
                const cy = (p1.y + p2.y) / 2;
                const rx = Math.abs(p2.x - p1.x) / 2;
                const ry = Math.abs(p2.y - p1.y) / 2;
                c.strokeStyle = cmd.color || currentColor;
                c.lineWidth = cmd.width || getWidthForTool(cmd.type);
                if (cmd.style === 'dashed' || (cmd.style === undefined && config.stroke.style === 'dashed')) c.setLineDash(dashPattern(cmd.width || getWidthForTool(cmd.type)));
                c.beginPath();
                c.ellipse(cx, cy, rx, ry, 0, 0, Math.PI * 2);
                c.stroke();
                c.setLineDash([]);
                if (cmd.fill) {
                    c.fillStyle = cmd.color || currentColor;
                    c.globalAlpha = 0.2;
                    c.fill();
                }
            }
            break;
        case 'arrow':
            // 0.28.26：几何与绘制统一走 drawArrowShape（实心三角头部），
            // 与 ss-draw 预览、图片编辑/导出、录制涂画共用同一形状。
            if (cmd.points.length >= 2) {
                drawArrowShape(c, cmd.points[0], cmd.points[1], {
                    color: cmd.color || currentColor,
                    width: cmd.width || getWidthForTool(cmd.type),
                    dashed: cmd.style === 'dashed' || (cmd.style === undefined && config.stroke.style === 'dashed'),
                });
            }
            break;
        case 'pencil':
            if (cmd.points.length >= 2) {
                c.strokeStyle = cmd.color || currentColor;
                c.lineWidth = cmd.width || getWidthForTool(cmd.type);
                c.lineCap = 'round';
                c.lineJoin = 'round';
                if (cmd.style === 'dashed' || (cmd.style === undefined && config.stroke.style === 'dashed')) c.setLineDash(dashPattern(cmd.width || getWidthForTool(cmd.type)));
                c.beginPath();
                c.moveTo(cmd.points[0].x, cmd.points[0].y);
                for (let i = 1; i < cmd.points.length; i++) {
                    c.lineTo(cmd.points[i].x, cmd.points[i].y);
                }
                c.stroke();
                c.setLineDash([]);
            }
            break;
        case 'highlight-multiply':
        case 'highlight-translucent':
            // 0.15.1：box 模式 = 半透明矩形填充；brush 模式 = 现有离屏 stroke 逻辑
            if (cmd.mode === 'box' && cmd.points.length >= 2) {
                const [p1, p2] = cmd.points;
                const x = Math.min(p1.x, p2.x);
                const y = Math.min(p1.y, p2.y);
                const w = Math.abs(p2.x - p1.x);
                const h = Math.abs(p2.y - p1.y);
                const alpha = cmd.type === 'highlight-multiply' ? 0.55 : 0.30;
                c.save();
                c.globalAlpha = alpha;
                c.fillStyle = cmd.color || currentColor;
                c.fillRect(x, y, w, h);
                c.restore();
                break;
            }
            // 荧光笔（0.11.8-c；0.11.8-d 实现"重叠不加深"）：粗线 + 半透明色沿轨迹。
            //
            // 关键难点：单条命令内轨迹自交（例如画 O 或 8）时不能加深。
            // 直接在 c 上 stroke 半透明色，`lineJoin:round` 让**同一次 stroke() 调用内**
            // 的自交处不叠加（Canvas 规范：一次 stroke 是一次原子渲染），但如果轨迹够长
            // 或断点多次，浏览器实际会分批（视具体实现）——为了确定性，两种模式都改成：
            //   1) 先在离屏 canvas 上用**满 alpha 颜色**画整条 polyline
            //   2) 再以目标 alpha `drawImage` 到目标 canvas
            // 这样"这一整笔"作为一层贴上，无论怎么自交都只有一层颜色（multiply 的语义）。
            //
            // 两种模式的差别只是 alpha：multiply 更浓，translucent 更淡。
            // 粗细 = width × 4。
            if (cmd.points.length >= 2 && canvas) {
                const alpha = cmd.type === 'highlight-multiply' ? 0.55 : 0.30;
                const lineW = brushDiameter(cmd.type, cmd.width || config.brush.size);
                const off = acquireCanvas(canvas.width, canvas.height);
                const offCtx = off.getContext('2d');
                offCtx.strokeStyle = cmd.color || currentColor;
                offCtx.lineWidth = lineW;
                offCtx.lineCap = 'round';
                offCtx.lineJoin = 'round';
                offCtx.beginPath();
                offCtx.moveTo(cmd.points[0].x, cmd.points[0].y);
                for (let i = 1; i < cmd.points.length; i++) {
                    offCtx.lineTo(cmd.points[i].x, cmd.points[i].y);
                }
                offCtx.stroke();
                c.save();
                c.globalAlpha = alpha;
                c.drawImage(off, 0, 0);
                c.restore();
                releaseCanvas(off);
            }
            break;
        case 'text':
            // 0.15.2：文字渲染改读 config.text（字号/字体/粗斜阴影）
            if (cmd.text && cmd.points.length >= 1) {
                const p = cmd.points[0];
                const tc = cmd.textConfig || config.text;
                const fontStyle = tc.italic ? 'italic ' : '';
                const fontWeight = tc.bold ? 'bold ' : '';
                c.font = `${fontStyle}${fontWeight}${tc.fontSize}px ${tc.fontFamily}`;
                c.fillStyle = cmd.color || currentColor;
                c.textBaseline = 'top';
                if (tc.shadow) {
                    c.shadowColor = 'rgba(0,0,0,0.5)';
                    c.shadowBlur = 4;
                }
                c.fillText(cmd.text, p.x, p.y);
                if (tc.shadow) {
                    c.shadowColor = 'transparent';
                    c.shadowBlur = 0;
                }
            }
            break;
        case 'number':
            // 0.15.12：数字标号——圆形实心底 + 镂空数字，居中对齐鼠标点击位置。
            // 圆形大小跟随 brushSize，数字以反色（白色）居中绘制。
            if (cmd.text && cmd.points.length >= 1 && canvas) {
                const p = cmd.points[0];
                const tc = cmd.textConfig || config.text;
                // 圆形半径基于 brush.size（物理像素）
                const radius = brushDiameter(cmd.type, cmd.width || config.brush.size) / 2;
                // 0.15.12：圆心 = 点击位置（之前是 p.y + radius 偏下）
                const cx = p.x;
                const cy = p.y;
                // 画实心圆
                c.save();
                c.fillStyle = cmd.color || currentColor;
                c.beginPath();
                c.arc(cx, cy, radius, 0, Math.PI * 2);
                c.fill();
                // 镂空数字：白色文字居中
                const fontSize = Math.max(10, Math.round(radius * 1.1));
                const fontStyle = tc.italic ? 'italic ' : '';
                const fontWeight = tc.bold ? 'bold ' : 'bold ';
                c.font = `${fontStyle}${fontWeight}${fontSize}px ${tc.fontFamily}`;
                c.fillStyle = '#ffffff';
                c.textAlign = 'center';
                c.textBaseline = 'middle';
                c.fillText(cmd.text, cx, cy);
                c.restore();
            }
            break;
        // 注：'watermark' 分支已于 0.11.9-a 移除。水印现走独立 `watermarkConfig`
        // 单例配置,在 renderCommandsTo 末尾统一绘制,不进 commands 栈。
        case 'mosaic':
            // 0.15.11：强度滑块统一控制三种效果——mosaic box 模式用 intensity 作为马赛克块大小
            if (cmd.mode === 'box' && cmd.points.length >= 2 && cropImageData) {
                const [p1, p2] = cmd.points;
                const x = Math.min(p1.x, p2.x);
                const y = Math.min(p1.y, p2.y);
                const w = Math.abs(p2.x - p1.x);
                const h = Math.abs(p2.y - p1.y);
                if (w > 2 && h > 2) {
                    const block = Math.max(2, config.effect.blurIntensity);
                    drawPixelate(c, cropImageData, x, y, w, h, block);
                }
                break;
            }
            // brush 模式（默认）：复用框选模式的经典像素块算法，再以连续笔迹裁剪。
            if (cmd.points.length >= 1 && cropImageData) {
                const block = Math.max(2, config.effect.blurIntensity);
                const brushW = brushDiameter(cmd.type, cmd.width || config.brush.size);
                drawPixelateBrush(c, cropImageData, cmd.points, brushW, block);
            } else if (!cropImageData) {
                console.warn('[annot] mosaic: cropImageData 为空，马赛克不可用');
            }
            break;
        case 'pixelate':
            // 0.15.12：马赛克工具合并——画笔与框选共用经典像素块算法，区别仅在覆盖区域。
            if (cmd.mode === 'brush' && cmd.points.length >= 1 && cropImageData) {
                const block = Math.max(2, config.effect.blurIntensity);
                const brushW = brushDiameter(cmd.type, cmd.width || config.brush.size);
                drawPixelateBrush(c, cropImageData, cmd.points, brushW, block);
                break;
            }
            // box 模式：经典像素化马赛克（矩形框选）
            if (cmd.points.length >= 2 && cropImageData) {
                const [p1, p2] = cmd.points;
                const x = Math.min(p1.x, p2.x);
                const y = Math.min(p1.y, p2.y);
                const w = Math.abs(p2.x - p1.x);
                const h = Math.abs(p2.y - p1.y);
                if (w > 2 && h > 2) {
                    const block = Math.max(2, config.effect.blurIntensity);
                    drawPixelate(c, cropImageData, x, y, w, h, block);
                }
            }
            break;
        case 'blur':
            // 0.15.3：高斯模糊。box 模式 = 框选区域模糊；brush 模式 = 沿笔画路径模糊。
            // 数据源用 cropSourceCanvas（reset() 缓存的原始裁剪图）。
            if (cmd.mode === 'box' && cmd.points.length >= 2 && cropSourceCanvas) {
                const [p1, p2] = cmd.points;
                const x = Math.min(p1.x, p2.x);
                const y = Math.min(p1.y, p2.y);
                const w = Math.abs(p2.x - p1.x);
                const h = Math.abs(p2.y - p1.y);
                if (w > 2 && h > 2) {
                    const intensity = config.effect.blurIntensity;
                    c.save();
                    c.beginPath();
                    c.rect(x, y, w, h);
                    c.clip();
                    c.filter = `blur(${intensity}px)`;
                    c.drawImage(cropSourceCanvas, 0, 0);
                    c.filter = 'none';
                    c.restore();
                }
                break;
            }
            // brush 模式：离屏 stroke mask + source-in 模糊图。
            if (cmd.points.length >= 1 && cropSourceCanvas && canvas) {
                const intensity = config.effect.blurIntensity;
                const brushW = brushDiameter(cmd.type, cmd.width || config.brush.size);
                const off = acquireCanvas(canvas.width, canvas.height);
                const offCtx = off.getContext('2d');
                // 1) 画 stroke mask
                offCtx.strokeStyle = '#fff';
                offCtx.lineWidth = brushW;
                offCtx.lineCap = 'round';
                offCtx.lineJoin = 'round';
                offCtx.beginPath();
                offCtx.moveTo(cmd.points[0].x, cmd.points[0].y);
                for (let i = 1; i < cmd.points.length; i++) {
                    offCtx.lineTo(cmd.points[i].x, cmd.points[i].y);
                }
                offCtx.stroke();
                // 2) source-in 保留 mask 区域，贴模糊原图
                offCtx.globalCompositeOperation = 'source-in';
                offCtx.filter = `blur(${intensity}px)`;
                offCtx.drawImage(cropSourceCanvas, 0, 0);
                offCtx.filter = 'none';
                c.drawImage(off, 0, 0);
                releaseCanvas(off);
                break;
            }
            break;
        case 'spotlight':
            // 0.15.3：聚光灯——半透明遮罩 + 镂空选中区。
            // 0.15.11：支持多次聚光灯——改为填充选区外的四条矩形（非 even-odd 全屏），
            // 避免第二个聚光灯的遮罩覆盖第一个聚光灯的镂空区。
            if (cmd.points.length >= 2 && canvas) {
                const [p1, p2] = cmd.points;
                const x = Math.min(p1.x, p2.x);
                const y = Math.min(p1.y, p2.y);
                const w = Math.abs(p2.x - p1.x);
                const h = Math.abs(p2.y - p1.y);
                c.save();
                c.fillStyle = 'rgba(0,0,0,0.6)';
                // 四条遮罩条（选区外的上下左右），不覆盖选区本身
                c.fillRect(0, 0, canvas.width, y);                    // 上
                c.fillRect(0, y + h, canvas.width, canvas.height - y - h); // 下
                c.fillRect(0, y, x, h);                                 // 左
                c.fillRect(x + w, y, canvas.width - x - w, h);        // 右
                c.restore();
            }
            break;
        case 'magnifier':
            // 0.15.12：局部放大——框选区域整体膨胀到 zoom 倍。
            // 选取的 100x100 区域 → 放大为 130x130（zoom=1.3），从框选中心向外膨胀，不裁剪。
            // 数据源用 cropSourceCanvas。
            if (cmd.points.length >= 2 && cropSourceCanvas) {
                const [p1, p2] = cmd.points;
                const x = Math.min(p1.x, p2.x);
                const y = Math.min(p1.y, p2.y);
                const w = Math.abs(p2.x - p1.x);
                const h = Math.abs(p2.y - p1.y);
                if (w > 4 && h > 4) {
                    const zoom = magnifierZoom;
                    const dw = w * zoom;
                    const dh = h * zoom;
                    // 从框选中心向外膨胀
                    const dx = x + (w - dw) / 2;
                    const dy = y + (h - dh) / 2;
                    // 绘制放大后的图像（不裁剪，允许溢出框选区域）
                    c.save();
                    c.drawImage(cropSourceCanvas, x, y, w, h, dx, dy, dw, dh);
                    // 边框画在膨胀后的区域
                    c.strokeStyle = cmd.color || currentColor;
                    c.lineWidth = 2;
                    c.strokeRect(dx, dy, dw, dh);
                    c.restore();
                }
            }
            break;
        case 'eraser':
            // 0.15.1：box 模式 = 整片 clearRect；brush = 现有沿路径擦除
            if (cmd.mode === 'box' && cmd.points.length >= 2 && c) {
                const [p1, p2] = cmd.points;
                const x = Math.min(p1.x, p2.x);
                const y = Math.min(p1.y, p2.y);
                const w = Math.abs(p2.x - p1.x);
                const h = Math.abs(p2.y - p1.y);
                c.save();
                c.globalCompositeOperation = 'destination-out';
                c.fillRect(x, y, w, h);
                c.restore();
                break;
            }
            // brush 模式（默认）：沿路径圆形擦除
            if (cmd.points.length >= 1 && c) {
                const r = brushDiameter(cmd.type, cmd.width || config.brush.size) / 2;
                c.save();
                c.globalCompositeOperation = 'destination-out';
                for (let i = 0; i < cmd.points.length; i++) {
                    const p = cmd.points[i];
                    c.beginPath();
                    c.arc(p.x, p.y, r, 0, Math.PI * 2);
                    c.fill();
                    if (i > 0) {
                        const prev = cmd.points[i - 1];
                        c.strokeStyle = '#000'; // 颜色无所谓，destination-out 只看 alpha
                        c.lineWidth = r * 2;
                        c.lineCap = 'round';
                        c.beginPath();
                        c.moveTo(prev.x, prev.y);
                        c.lineTo(p.x, p.y);
                        c.stroke();
                    }
                }
                c.restore();
            }
            break;
    }
    c.restore();
}

// ── 水印绘制（0.11.8-b）──────────────────────────────────

/**
 * 绘制水印：按 layout 在裁剪区上铺文字。
 *
 * 布局：
 * - `diagonal`：整片对角平铺，-30° 倾斜，网格间距 = 文字宽度 * 2
 * - `top-left/top-right/bottom-left/bottom-right`：四角，距边缘 8% 短边
 * - `top-center/bottom-center`：上下居中
 *
 * 字号：短边 * 0.06（大小随图缩放，保证 300px 缩略图与 4K 全屏视觉重量一致）
 * 颜色：cmd.color + cmd.opacity（0-1，默认 0.35）
 */
function drawWatermark(c, cmd, cw, ch) {
    const short = Math.min(cw, ch);
    const fontSize = Math.max(12, Math.round(short * 0.06));
    const layout = cmd.layout || 'diagonal';
    const opacity = typeof cmd.opacity === 'number' ? cmd.opacity : 0.35;
    // 0.15.12：密度（50-300%，100% = 默认间距，越大越稀疏）
    const density = typeof cmd.density === 'number' ? cmd.density : 1.0;
    const color = withAlpha(cmd.color || '#000000', opacity);
    const text = cmd.text;

    c.save();
    c.font = `${fontSize}px sans-serif`;
    c.fillStyle = color;
    c.textBaseline = 'middle';
    c.textAlign = 'center';

    if (layout === 'diagonal') {
        // 对角平铺：先旋转坐标系，再在旋转后的大 bbox 内网格铺
        const angle = -Math.PI / 6; // -30°
        const metrics = c.measureText(text);
        const tw = metrics.width;
        // 0.15.12：密度影响步长——density 越大间距越大（越稀疏）
        const step = Math.max(tw + fontSize * 3, fontSize * 6) * density;
        // 旋转后需要覆盖的 bbox（对角线长度即可保证不留空）
        const diag = Math.sqrt(cw * cw + ch * ch);
        c.translate(cw / 2, ch / 2);
        c.rotate(angle);
        for (let y = -diag / 2; y < diag / 2; y += step * 0.7) {
            for (let x = -diag / 2; x < diag / 2; x += step) {
                c.fillText(text, x, y);
            }
        }
    } else {
        // 单点布局：四角 + 上下居中
        const pad = Math.max(fontSize * 0.6, short * 0.03);
        let x = cw / 2, y = ch / 2, align = 'center';
        switch (layout) {
            case 'top-left':
                x = pad;
                y = pad + fontSize / 2;
                align = 'left';
                break;
            case 'top-right':
                x = cw - pad;
                y = pad + fontSize / 2;
                align = 'right';
                break;
            case 'bottom-left':
                x = pad;
                y = ch - pad - fontSize / 2;
                align = 'left';
                break;
            case 'bottom-right':
                x = cw - pad;
                y = ch - pad - fontSize / 2;
                align = 'right';
                break;
            case 'top-center':
                x = cw / 2;
                y = pad + fontSize / 2;
                align = 'center';
                break;
            case 'bottom-center':
                x = cw / 2;
                y = ch - pad - fontSize / 2;
                align = 'center';
                break;
        }
        c.textAlign = align;
        c.fillText(text, x, y);
    }
    c.restore();
}

/** 把 #rrggbb 或 rgb() 转为带 alpha 的 rgba() 字符串。非法输入 fallback 到黑色。
 *  export 供主脚本预览时复用（保持与引擎最终渲染的 alpha 逻辑一致）。 */
export function withAlpha(color, alpha) {
    if (typeof color !== 'string') return `rgba(0,0,0,${alpha})`;
    const s = color.trim();
    // #rgb / #rrggbb
    if (s[0] === '#') {
        let hex = s.slice(1);
        if (hex.length === 3) hex = hex.split('').map((c) => c + c).join('');
        if (hex.length === 6) {
            const r = parseInt(hex.slice(0, 2), 16);
            const g = parseInt(hex.slice(2, 4), 16);
            const b = parseInt(hex.slice(4, 6), 16);
            return `rgba(${r},${g},${b},${alpha})`;
        }
    }
    // rgb(a) — 用正则拆分，追加 alpha
    // 0.15.8-fix：如果输入已有 alpha，则与目标 alpha 相乘
    const m = s.match(/rgba?\(([^)]+)\)/i);
    if (m) {
        const parts = m[1].split(',').map((p) => p.trim());
        if (parts.length >= 3) {
            const originalAlpha = parts[3] !== undefined ? parseFloat(parts[3]) : 1;
            return `rgba(${parts[0]},${parts[1]},${parts[2]},${(alpha * originalAlpha).toFixed(4)})`;
        }
    }
    return `rgba(0,0,0,${alpha})`;
}

/**
 * 提交/更新水印配置（0.11.9-a：覆盖式,不进 commands 栈）。
 *
 * 语义变更（相对 0.11.8）：
 * - 旧：push 到 commands,能被撤销;同一水印文字点两次叠两层
 * - 新：覆盖式配置,一次会话只有一份水印;不参与撤销/重做
 *
 * 想清除水印走 `clearWatermark()`（对应前端"清除水印"按钮）。
 *
 * 参数缺 text 时视为清除（表单里清空文字再应用 = 清除）。
 */
export function commitWatermark({text, layout, color, width: _width, opacity, density} = {}) {
    const trimmed = typeof text === 'string' ? text.trim() : '';
    if (!trimmed) {
        watermarkConfig = null;
        redrawAll();
        return;
    }
    watermarkConfig = {
        text: trimmed,
        layout: layout || 'diagonal',
        color: color || currentColor,
        opacity: typeof opacity === 'number' ? opacity : 0.35,
        // 0.15.12：密度 50-300% → 0.5-3.0
        density: typeof density === 'number' ? density : 1.0,
    };
    redrawAll();
}

/** 清除当前水印（供 UI"清除水印"按钮调）。 */
export function clearWatermark() {
    watermarkConfig = null;
    redrawAll();
}

/** 0.15.9：重置所有标注——清空命令栈 + 水印 + 嵌图，不重置 canvas 尺寸/cropData。 */
export function clearAll() {
    commands = [];
    undoIndex = -1;
    watermarkConfig = null;
    overlayLayer = null;
    currentPoints = [];
    pendingTextCmd = null;
    clearLineState();  // 0.28.26：清空标注同时结束连线
    _loadingSnapshot = null;
    _skipLoadingSpinner = false;
    redrawAll();
}

/** 0.15.14：清除所有聚光灯命令（单次↔多次切换时调用） */
export function clearSpotlights() {
    const before = commands.length;
    commands = commands.filter(c => c.type !== 'spotlight' && c.type !== 'spotlight-multi');
    if (commands.length !== before) {
        undoIndex = Math.min(undoIndex, commands.length - 1);
        redrawAll();
    }
}

/** 读取当前水印配置（供 UI 打开表单时回填）。 */
export function getWatermark() {
    return watermarkConfig ? {...watermarkConfig} : null;
}

/** 是否已配置水印。 */
export function hasWatermark() {
    return watermarkConfig !== null;
}

// ── OCR/翻译嵌图图层 API（0.11.10-h）─────────────────────
//
// 配置型独立图层,不进 commands 栈,与水印并列。
// 两种视图切换（source/translated）复用同一份 lines,只切 mode 属性。

/**
 * 建立/更新嵌图图层数据。
 *
 * 首次点[识别]:传 `{ lines: [{rect, srcText}], mode: 'source' }`
 * 首次点[翻译]:传 `{ lines: [{rect, srcText, dstText}], mode: 'translated', targetLang }`
 * 或先建立 source 再补译文:第二次调用只带 dstText 更新已有 lines。
 *
 * @param {{ lines: Array, mode?: 'source'|'translated'|null, bgStrategy?: string, inkMode?: 'neutral'|'sampled', targetLang?: string|null }} config
 *   `inkMode` 缺省沿用已有图层的值（首次建层且未指定时为 'sampled'，保持历史行为；
 *   产品侧一律经 overlay-ink-color.js 的 resolveOverlayStyle 显式传入）。
 */
export function setOverlay(config = {}) {
    const lines = Array.isArray(config.lines) ? config.lines : [];
    const mode = config.mode === undefined ? 'source' : config.mode;
    // 保留原有 fontScale/showOriginal(若已存在),便于阶段 i/j 局部更新时不丢失。
    const prev = overlayLayer || {};
    const newBgStrategy = config.bgStrategy || 'average';
    const newInkMode = config.inkMode || prev.inkMode || 'sampled';
    // H3 优化：配色样式（背景策略 / 字色模式）变化时清除行级缓存，强制重新采样
    const styleChanged = prev.bgStrategy !== newBgStrategy || (overlayLayer && prev.inkMode !== newInkMode);
    overlayLayer = {
        mode,
        lines: lines.map((l) => ({
            rect: l.rect,
            fontH: l.fontH ?? null,
            srcText: l.srcText || '',
            dstText: l.dstText || null,
            bgColor: styleChanged ? null : (l.bgColor || null),
            inkColor: styleChanged ? null : (l.inkColor || null),
            inkSampled: styleChanged ? null : (l.inkSampled || null),
            blurBase: styleChanged ? null : (l.blurBase || null),
            blurTone: styleChanged ? null : (l.blurTone || null),
            neutralTone: styleChanged ? null : (l.neutralTone || null),
            charRects: Array.isArray(l.charRects) ? l.charRects : null,
            wordRects: Array.isArray(l.wordRects) ? l.wordRects : null,
        })),
        bgStrategy: newBgStrategy,
        inkMode: newInkMode,
        fontScale: typeof config.fontScale === 'number' ? config.fontScale : (prev.fontScale ?? 1.0),
        showOriginal: typeof config.showOriginal === 'boolean' ? config.showOriginal : (prev.showOriginal ?? false),
        translationTargetLang: config.targetLang || null,
    };
    redrawAll();
}

/**
 * 只切换 mode(不换数据源);用户点[识别]↔[翻译] 切换视图时用。
 * 传 null 关闭嵌图但保留 lines(便于再次开启)。
 */
export function setOverlayMode(mode) {
    if (!overlayLayer) return;
    overlayLayer.mode = mode;
    redrawAll();
}

/**
 * 0.29.4：更新已有图层的配色样式（背景策略 × 字色模式），任一未传的维度保持不变。
 * 原地修改（不重建图层，loading 等瞬态不丢）；样式无变化时不重绘。
 * 变化时清空全部行级配色缓存——底变了，字色与模糊底的明暗统计都必须重算。
 * @param {{inkMode?: 'neutral'|'sampled', bgStrategy?: 'average'|'blur'|'solid'}} style
 */
export function setOverlayStyle({inkMode, bgStrategy} = {}) {
    if (!overlayLayer) return;
    const nextInk = inkMode || overlayLayer.inkMode;
    const nextBg = bgStrategy || overlayLayer.bgStrategy;
    if (nextInk === overlayLayer.inkMode && nextBg === overlayLayer.bgStrategy) return;
    overlayLayer.inkMode = nextInk;
    overlayLayer.bgStrategy = nextBg;
    for (const line of overlayLayer.lines) {
        line.bgColor = null;
        line.inkColor = null;
        line.inkSampled = null;
        line.blurBase = null;
        line.blurTone = null;
        line.neutralTone = null;
    }
    redrawAll();
}

/** 更新已有 overlayLayer 的 dstText(翻译异步完成后回填)。 */
export function setOverlayTranslations(dstTexts, targetLang) {
    if (!overlayLayer || !Array.isArray(dstTexts)) return;
    const n = Math.min(dstTexts.length, overlayLayer.lines.length);
    for (let i = 0; i < n; i++) {
        overlayLayer.lines[i].dstText = dstTexts[i];
    }
    overlayLayer.translationTargetLang = targetLang || overlayLayer.translationTargetLang;
    redrawAll();
}

/** 更新原文但保留 overlay 的其它显示配置；面板校对后同步时使用。 */
export function setOverlaySourceTexts(srcTexts) {
    if (!overlayLayer || !Array.isArray(srcTexts)) return;
    const n = Math.min(srcTexts.length, overlayLayer.lines.length);
    for (let i = 0; i < n; i++) {
        overlayLayer.lines[i].srcText = srcTexts[i];
        // 原文变化后旧译文不再可信，要求下次切译文时重新翻译。
        overlayLayer.lines[i].dstText = null;
    }
    overlayLayer.translationTargetLang = null;
    redrawAll();
}

/** 0.11.10-j:调整嵌图字号缩放系数(0.6-1.4)。 */
export function setOverlayFontScale(scale) {
    if (!overlayLayer) return;
    const clamped = Math.max(0.4, Math.min(2.0, Number(scale) || 1.0));
    overlayLayer.fontScale = clamped;
    redrawAll();
}

/** 0.11.10-j:切换"译文模式下同时显示原文小字"的对照 toggle。 */
export function setOverlayShowOriginal(flag) {
    if (!overlayLayer) return;
    overlayLayer.showOriginal = !!flag;
    redrawAll();
}

/** 0.11.10-k:设置翻译中 loading 状态。翻译中在嵌图中心显示 loading 动画。 */
export function setOverlayLoading(loading) {
    if (!overlayLayer) return;
    overlayLayer.loading = !!loading;
    // H2 优化：loading 结束时清除快照
    if (!loading) {
        _loadingSnapshot = null;
    }
    redrawAll();
}

/** H2 优化：仅重绘 loading 动画——恢复快照 + 画 spinner，替代全量 redrawAnnotFull */
export function redrawLoadingSpinner() {
    if (!ctx || !canvas || !_loadingSnapshot || !overlayLayer || !overlayLayer.loading) return;
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    ctx.drawImage(_loadingSnapshot, 0, 0);
    drawLoadingSpinner(ctx, overlayLayer);
}

/** 清空嵌图图层(整片下线)。 */
export function clearOverlay() {
    overlayLayer = null;
    _loadingSnapshot = null;
    _skipLoadingSpinner = false;
    redrawAll();
}

// ── OCR 结果 → overlay 行映射（0.23.12 自 ss-ocr.js 移入，跨窗口共用）──────

/**
 * 提取后端下发的字号参考高度（`OcrLine.font_height`，JSON 字段 `font_h`）。
 *
 * PP-OCR det 框经 unclip 外扩后 rect.h 大于实际字形高度，后端按经验系数
 * 折减后随行下发；仅用于嵌图字号推导，rect 本身不动。WinRT 路径不下发
 * 该字段（词框 union 已紧贴字形）→ 返回 null，渲染回退 rect.h。
 */
export function toFontH(ln) {
    return (ln && Number.isFinite(ln.font_h) && ln.font_h > 0) ? ln.font_h : null;
}

/**
 * OCR 结果 → overlay 行数组（识别/翻译嵌图/静默划词/pin 翻译覆盖共用）。
 *
 * 行过滤 + 字段映射之外，把 `char_boxes`（逐字符框，X 向紧贴字形）按
 * `line_index` 聚合为每行的 `charRects`，供字色采样把候选像素收紧到字形
 * 内部、几何排除行内非文字干扰（下划线/图标/底纹）。
 * 注意 char_boxes.line_index 对应 result.lines 的**原始下标**；行过滤后
 * 下标会前移，需按原始下标建映射后再归位。
 *
 * 没有字符框的行（WinRT 等不产生 char_boxes 的路径）退而把该行的 `words` 框
 * 聚合为 `wordRects`：字色估计按词分组。整行一个框时逐通道估计会把多色行拼成
 * 假色，按词分组后各词独立估计。有字符框的行不用词框。
 */
export function toOverlayLines(result) {
    const rawLines = (result && Array.isArray(result.lines)) ? result.lines : [];
    const charBoxes = (result && Array.isArray(result.char_boxes)) ? result.char_boxes : [];
    const words = (result && Array.isArray(result.words)) ? result.words : [];
    const out = [];
    const origToOverlay = new Map();
    rawLines.forEach((ln, origIdx) => {
        if (!(ln && ln.text && ln.rect && ln.rect.w > 0 && ln.rect.h > 0)) return;
        origToOverlay.set(origIdx, out.length);
        out.push({
            rect: {x: ln.rect.x, y: ln.rect.y, w: ln.rect.w, h: ln.rect.h},
            fontH: toFontH(ln),
            srcText: ln.text,
        });
    });
    for (const cb of charBoxes) {
        const overlayIdx = (cb && Number.isInteger(cb.line_index))
            ? origToOverlay.get(cb.line_index) : undefined;
        if (overlayIdx === undefined) continue;
        if (!(cb.rect && cb.rect.w > 0 && cb.rect.h > 0)) continue;
        const line = out[overlayIdx];
        if (!line.charRects) line.charRects = [];
        line.charRects.push({x: cb.rect.x, y: cb.rect.y, w: cb.rect.w, h: cb.rect.h});
    }
    for (const w of words) {
        const overlayIdx = (w && Number.isInteger(w.line_index))
            ? origToOverlay.get(w.line_index) : undefined;
        if (overlayIdx === undefined) continue;
        if (!(w.rect && w.rect.w > 0 && w.rect.h > 0)) continue;
        const line = out[overlayIdx];
        if (line.charRects) continue;
        if (!line.wordRects) line.wordRects = [];
        line.wordRects.push({x: w.rect.x, y: w.rect.y, w: w.rect.w, h: w.rect.h});
    }
    return out;
}

/**
 * 将显式传入的 overlay 快照渲染到目标 ctx。
 *
 * 用于「翻译并 Pin」后台合成链路——任务自己持有 overlay 副本，
 * 不依赖即将被清理的全局 overlayLayer 或 annotCanvas。
 *
 * 要求：
 * - 使用传入的 overlaySnapshot；
 * - 不读取模块全局 overlayLayer；
 * - 不修改当前编辑会话；
 * - 可复用现有内部 drawOverlay 实现。
 *
 * 像素源（0.29.4）：背景/字色采样与模糊取样读 `source`（`{imageData, canvas}`）。
 * 跨窗口生命周期任务必须传入任务自有的快照（前端 spec §5.1）：会话 reset 或 rebase
 * 后模块全局像素已换成了别的图，继续读会采到错图。只有确定与当前会话同步的调用方
 * 才可省略 `source`（回退模块全局 cropImageData / cropSourceCanvas）。
 *
 * @param {{imageData: object|null, canvas: CanvasImageSource|null}} [source]
 */
export function renderOverlaySnapshotTo(overlaySnapshot, targetCtx, width, height, source = null) {
    if (!overlaySnapshot || !overlaySnapshot.mode) return;
    drawOverlay(targetCtx, overlaySnapshot,
        source || {imageData: cropImageData, canvas: cropSourceCanvas});
}

/**
 * 0.29.4：由像素数据构造任务自持的像素源（供 renderOverlaySnapshotTo）。
 * 采样直接用传入的 ImageData；模糊取样用按它铺出的独立画布——不能用即将被绘制的
 * 目标画布，否则相邻行的译文会渗进本行的模糊底。
 * @param {ImageData|null} imageData
 * @returns {{imageData: ImageData, canvas: HTMLCanvasElement}|null}
 */
export function createPixelSource(imageData) {
    if (!imageData || !(imageData.width > 0) || !(imageData.height > 0)) return null;
    const canvas = document.createElement('canvas');
    canvas.width = imageData.width;
    canvas.height = imageData.height;
    canvas.getContext('2d').putImageData(imageData, 0, 0);
    return {imageData, canvas};
}

/** 只读快照(供 UI 判断 / 面板召唤时读文本)。 */
export function getOverlay() {
    return overlayLayer ? {
        mode: overlayLayer.mode,
        lines: overlayLayer.lines.map((l) => ({...l, rect: {...l.rect}})),
        bgStrategy: overlayLayer.bgStrategy,
        inkMode: overlayLayer.inkMode,
        fontScale: overlayLayer.fontScale ?? 1.0,
        showOriginal: !!overlayLayer.showOriginal,
        translationTargetLang: overlayLayer.translationTargetLang,
    } : null;
}

/** overlayLayer 存在且当前 mode 非 null（有真实内容显示中）。 */
export function isOverlayActive() {
    return overlayLayer !== null && overlayLayer.mode !== null;
}

/** 是否配置了 overlay(哪怕 mode=null)——用于面板召唤条件判断。 */
export function hasOverlay() {
    return overlayLayer !== null;
}

/** 0.11.10-k:overlay 是否处于翻译中 loading 状态。 */
export function isOverlayLoading() {
    return overlayLayer !== null && !!overlayLayer.loading;
}

/** 0.15.6：获取裁剪区原始 canvas（供配色提取等模块复用） */
export function getCropSourceCanvas() {
    return cropSourceCanvas;
}

/** 供颜色分析只读扫描原始选区像素；调用方不得修改 data。 */
export function getCropImageData() {
    return cropImageData;
}

/** 0.15.9：放大镜倍率 getter/setter */
export function getMagnifierZoom() {
    return magnifierZoom;
}

export function setMagnifierZoom(z) {
    magnifierZoom = Math.max(1.1, Math.min(4.0, z));
}

// H7 优化：复用的临时小 canvas（drawPixelate 用缩小再放大替代逐像素循环）
let _pixelateTempCanvas = null;

/**
 * 经典像素化马赛克绘制：把 (x,y,w,h) 矩形区域分成 blockSize×blockSize 的网格，
 * 每个网格用该区域内所有像素的 RGB 平均色填充。
 *
 * H7 优化：用 drawImage 缩小再放大替代逐像素 JS 循环——
 * 缩小时 GPU 双线性插值 ≈ 算术平均，放大时关闭平滑产生方块效果。
 * 性能：O(w*h) 像素读取 → 2 次 drawImage（GPU 加速）。
 */
function drawPixelate(c, imageData, x, y, w, h, blockSize) {
    // H7 优化：优先用 cropSourceCanvas 做 drawImage 缩放（GPU 加速）
    if (cropSourceCanvas) {
        const bw = Math.max(1, Math.ceil(w / blockSize));
        const bh = Math.max(1, Math.ceil(h / blockSize));
        if (!_pixelateTempCanvas) {
            _pixelateTempCanvas = document.createElement('canvas');
        }
        _pixelateTempCanvas.width = bw;
        _pixelateTempCanvas.height = bh;
        const tempCtx = _pixelateTempCanvas.getContext('2d');
        if (tempCtx) {
            // 缩小：双线性插值做块内平均
            tempCtx.imageSmoothingEnabled = true;
            tempCtx.drawImage(cropSourceCanvas, x, y, w, h, 0, 0, bw, bh);
            // 放大：关闭平滑产生方块效果
            c.imageSmoothingEnabled = false;
            c.drawImage(_pixelateTempCanvas, 0, 0, bw, bh, x, y, w, h);
            c.imageSmoothingEnabled = true;
            return;
        }
    }
    // fallback：无 cropSourceCanvas 时退回原始逐像素循环
    drawPixelateSlow(c, imageData, x, y, w, h, blockSize);
}

/** 原始逐像素马赛克算法（fallback，无 cropSourceCanvas 时用）。 */
function drawPixelateSlow(c, imageData, x, y, w, h, blockSize) {
    const {data, width: iw, height: ih} = imageData;
    c.imageSmoothingEnabled = false;
    for (let by = y; by < y + h; by += blockSize) {
        for (let bx = x; bx < x + w; bx += blockSize) {
            const bxEnd = Math.min(bx + blockSize, x + w);
            const byEnd = Math.min(by + blockSize, y + h);
            const sx0 = Math.max(0, Math.floor(bx));
            const sx1 = Math.min(iw - 1, Math.floor(bxEnd - 1));
            const sy0 = Math.max(0, Math.floor(by));
            const sy1 = Math.min(ih - 1, Math.floor(byEnd - 1));
            let sumR = 0, sumG = 0, sumB = 0, count = 0;
            for (let py = sy0; py <= sy1; py++) {
                for (let px = sx0; px <= sx1; px++) {
                    const idx = (py * iw + px) * 4;
                    sumR += data[idx];
                    sumG += data[idx + 1];
                    sumB += data[idx + 2];
                    count++;
                }
            }
            if (count === 0) continue;
            const avgR = Math.round(sumR / count);
            const avgG = Math.round(sumG / count);
            const avgB = Math.round(sumB / count);
            c.fillStyle = `rgb(${avgR},${avgG},${avgB})`;
            c.fillRect(bx, by, bxEnd - bx, byEnd - by);
        }
    }
    c.imageSmoothingEnabled = true;
}

/** 在当前上下文绘制一条不透明、连续、圆角的画笔遮罩。 */
function drawBrushMask(c, points, width) {
    c.fillStyle = '#fff';
    c.strokeStyle = '#fff';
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

/**
 * 用连续笔迹裁剪经典像素块马赛克。
 * 画笔宽度只决定覆盖范围；blockSize 只决定方块大小，二者互不耦合。
 */
function drawPixelateBrush(c, imageData, points, brushWidth, blockSize) {
    if (points.length === 0 || !c.canvas) return;
    const block = Math.max(2, Math.round(blockSize));
    const radius = brushWidth / 2;
    let minX = points[0].x;
    let maxX = points[0].x;
    let minY = points[0].y;
    let maxY = points[0].y;
    for (let i = 1; i < points.length; i++) {
        minX = Math.min(minX, points[i].x);
        maxX = Math.max(maxX, points[i].x);
        minY = Math.min(minY, points[i].y);
        maxY = Math.max(maxY, points[i].y);
    }
    // 边界对齐到全图网格，保证同一笔和相邻多笔的马赛克块不会随采样点漂移。
    const x0 = Math.max(0, Math.floor((minX - radius - 1) / block) * block);
    const y0 = Math.max(0, Math.floor((minY - radius - 1) / block) * block);
    const x1 = Math.min(imageData.width, Math.ceil((maxX + radius + 1) / block) * block);
    const y1 = Math.min(imageData.height, Math.ceil((maxY + radius + 1) / block) * block);
    if (x1 <= x0 || y1 <= y0) return;

    const off = acquireCanvas(c.canvas.width, c.canvas.height);
    const offCtx = off.getContext('2d');
    const pixelated = acquireCanvas(c.canvas.width, c.canvas.height);
    const pixelatedCtx = pixelated.getContext('2d');
    if (!offCtx || !pixelatedCtx) {
        releaseCanvas(off);
        releaseCanvas(pixelated);
        return;
    }

    drawBrushMask(offCtx, points, brushWidth);
    drawPixelate(pixelatedCtx, imageData, x0, y0, x1 - x0, y1 - y0, block);
    offCtx.globalCompositeOperation = 'source-in';
    offCtx.drawImage(pixelated, 0, 0);
    c.drawImage(off, 0, 0);
    releaseCanvas(off);
    releaseCanvas(pixelated);
}

// ── 撤销/重做 ──────────────────────────────────────────

export function undo() {
    if (undoIndex < 0) return false;
    undoIndex--;
    redrawAll();
    return true;
}

export function redo() {
    if (undoIndex >= commands.length - 1) return false;
    undoIndex++;
    redrawAll();
    return true;
}

export function canUndo() {
    return undoIndex >= 0;
}

export function canRedo() {
    return undoIndex < commands.length - 1;
}

/** 全量重绘标注层（0.11.8-e 加正片叠底单独图层聚合）
 *
 * highlight-multiply 特殊处理："同颜色多笔画不加深" —— 按颜色分组，每颜色一个
 * 离屏 canvas，同色多笔画都 source-over 到同一个 offscreen（无 alpha 累积因为
 * 满 alpha 颜色），最后一次性 alpha drawImage 到主 canvas。
 * 跨颜色仍会叠加（合理，红黄叠出橙感）。
 * highlight-translucent 保持原逐笔 alpha drawImage（"半透明"语义就是"多笔会加深"）。
 */
function redrawAll() {
    if (!ctx || !canvas) return;
    commitVersion++;  // 0.28.26：已提交内容变化，预览快照失效
    // H2 优化：loading 期间跳过 spinner 绘制，先渲染快照（含文字/标注），再画 spinner
    const isLoading = overlayLayer && overlayLayer.loading && overlayLayer.mode === 'translated';
    if (isLoading) _skipLoadingSpinner = true;
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    renderCommandsTo(commands.slice(0, undoIndex + 1), ctx, canvas.width, canvas.height);
    if (isLoading) {
        _skipLoadingSpinner = false;
        updateLoadingSnapshot();
        drawLoadingSpinner(ctx, overlayLayer);
    }
    renderListener?.();
}

/**
 * 将命令序列渲染到目标 ctx，尊重 highlight-multiply "同色不加深"语义。
 *
 * export 供主脚本 redrawAnnotFull 和合成阶段复用——**必须走这个**而非手动 loop
 * executeCommand，否则 highlight-multiply 会退化成"逐笔 alpha 累积"。
 *
 * 0.11.9-a：末尾统一绘制 `watermarkConfig`（若有）。水印是"最后一层",
 * 永远在最上;保存/合成时也走 renderCommandsTo,水印天然只有一层。
 */
export function renderCommandsTo(cmds, targetCtx, w, h) {
    const highlightMultiplyCmds = [];
    const spotlightMultiCmds = [];
    for (const cmd of cmds) {
        if (cmd.type === 'highlight-multiply') {
            highlightMultiplyCmds.push(cmd);
        } else if (cmd.type === 'spotlight-multi') {
            // 0.15.12：多次聚光灯收集到组，统一渲染为单层遮罩（叠底只应用一次）
            spotlightMultiCmds.push(cmd);
        } else {
            executeCommand(cmd, targetCtx);
        }
    }
    if (highlightMultiplyCmds.length > 0) {
        renderHighlightMultiplyLayer(highlightMultiplyCmds, targetCtx, w, h);
    }
    // 0.15.12：多次聚光灯——单层遮罩，重叠区域暗度不叠加
    if (spotlightMultiCmds.length > 0 && w > 0 && h > 0) {
        renderSpotlightMultiLayer(spotlightMultiCmds, targetCtx, w, h);
    }
    // 0.11.10-h：OCR/翻译嵌图在水印之前（水印永远最上层）
    // 像素源取当前编辑会话的裁剪区底图（不含标注层）
    if (overlayLayer && overlayLayer.mode) {
        drawOverlay(targetCtx, overlayLayer,
            {imageData: cropImageData, canvas: cropSourceCanvas},
            {skipSpinner: _skipLoadingSpinner});
    }
    // 0.11.9-a：水印永远画在最上层（不进 commands 栈,一次会话只一层）
    if (watermarkConfig) {
        drawWatermark(targetCtx, watermarkConfig, w, h);
    }
}

/** 把所有 highlight-multiply 命令按颜色分组渲染，每组一个 offscreen 满 alpha stroke，
 *  然后按颜色出现的先后顺序 alpha drawImage 到目标 ctx。 */
function renderHighlightMultiplyLayer(cmds, targetCtx, w, h) {
    const alpha = 0.55;
    // 按颜色分组，保留每组第一次出现的顺序
    const colorOrder = [];
    const layers = new Map(); // color -> offscreen canvas
    for (const cmd of cmds) {
        if (!cmd.points || cmd.points.length < 2) continue;
        const color = cmd.color || currentColor;
        let layer = layers.get(color);
        if (!layer) {
            layer = document.createElement('canvas');
            layer.width = w;
            layer.height = h;
            layers.set(color, layer);
            colorOrder.push(color);
        }
        const lc = layer.getContext('2d');
        lc.strokeStyle = color;
        lc.lineWidth = brushDiameter(cmd.type, cmd.width || config.brush.size);
        lc.lineCap = 'round';
        lc.lineJoin = 'round';
        lc.beginPath();
        lc.moveTo(cmd.points[0].x, cmd.points[0].y);
        for (let i = 1; i < cmd.points.length; i++) {
            lc.lineTo(cmd.points[i].x, cmd.points[i].y);
        }
        lc.stroke();
    }
    // 按插入顺序贴回目标 ctx
    for (const color of colorOrder) {
        targetCtx.save();
        targetCtx.globalAlpha = alpha;
        targetCtx.drawImage(layers.get(color), 0, 0);
        targetCtx.restore();
    }
}

/** 0.15.12：多次聚光灯——单层遮罩渲染。
 *  离屏 canvas：先填满 rgba(0,0,0,0.6)，然后 clearRect 所有聚光灯区域，
 *  最后一次性 drawImage 到目标 ctx。重叠聚光灯的暗度不叠加（叠底只应用一次）。
 *  0.15.13：clearRect 替代 destination-out+fillRect，更可靠地镂空区域。 */
function renderSpotlightMultiLayer(cmds, targetCtx, w, h) {
    const off = acquireCanvas(w, h);
    const offCtx = off.getContext('2d');
    // 填满遮罩
    offCtx.fillStyle = 'rgba(0,0,0,0.6)';
    offCtx.fillRect(0, 0, w, h);
    // 镂空所有聚光灯区域（clearRect 更可靠——destination-out 对半透明像素可能残留）
    for (const cmd of cmds) {
        if (cmd.points.length >= 2) {
            const [p1, p2] = cmd.points;
            const x = Math.min(p1.x, p2.x);
            const y = Math.min(p1.y, p2.y);
            const rw = Math.abs(p2.x - p1.x);
            const rh = Math.abs(p2.y - p1.y);
            offCtx.clearRect(x, y, rw, rh);
        }
    }
    // 绘制到目标
    targetCtx.drawImage(off, 0, 0);
    releaseCanvas(off);
}

// ── 输出 ──────────────────────────────────────────────

/** 获取当前标注命令列表（序列化用） */
export function getCommands() {
    return commands.slice(0, undoIndex + 1);
}

/** 是否有标注（含水印/嵌图,供合成阶段判断是否需要贴 annot layer） */
export function hasAnnotations() {
    return commands.length > 0
        || watermarkConfig !== null
        || (overlayLayer !== null && overlayLayer.mode !== null);
}

/** H2 优化：将当前 annotCanvas（不含 spinner）复制到快照 canvas */
function updateLoadingSnapshot() {
    if (!_loadingSnapshot) {
        _loadingSnapshot = document.createElement('canvas');
    }
    if (_loadingSnapshot.width !== canvas.width || _loadingSnapshot.height !== canvas.height) {
        _loadingSnapshot.width = canvas.width;
        _loadingSnapshot.height = canvas.height;
    }
    const snapCtx = _loadingSnapshot.getContext('2d');
    snapCtx.clearRect(0, 0, canvas.width, canvas.height);
    snapCtx.drawImage(canvas, 0, 0);
}

// 0.29.4：配色函数与嵌图绘制已迁至 overlay-ink-color.js / overlay-render.js。
// 保留以下同名 re-export 维持本模块的导出契约（离线语料评测脚本按原名引用）；
// 同时透传配色样式换算，pin 窗口等只 import 标注引擎的调用方不必再引一个模块。
export {
    sampleAverageBackgroundColorFromPixels, sampleOriginalInkColorFromPixels,
    sampleOriginalInkColorsFromPixels, wcagContrastRatio, quantizeInkColors,
    chooseStableTranslatedInk, countSolidInkClusters, isCodeLikeInkLayout,
    mergeTranslatedInkFragments, alignInkColorsToWords, buildInkSegments,
    resolveOverlayStyle, normalizeTranslateOverlayStyle, chooseNeutralInk,
} from './overlay-ink-color.js';
