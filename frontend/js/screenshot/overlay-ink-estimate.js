//! 原文字色估计（0.29.5 自 overlay-ink-color.js 拆出）：从行框内像素估计原文字色。
//!
//! 只做像素统计、输出数值颜色；CSS 解析、对比度兜底与译文选色策略留在
//! overlay-ink-color.js。纯函数，不触碰 DOM / canvas，可在 Node 里裸导入做单测
//! （见 overlay-ink-estimate.test.mjs）。建在 overlay-ink-pixels.js（像素与颜色底层）
//! 和 overlay-ink-plateau.js（实心平台判别）之上。
//!
//! 按有没有分组框分派两条路径：
//! - 有分组框（PP-OCR 字符框 / WinRT 词框）→ 去彩边估计 estimateWithUnits；
//! - 无分组框 → 整行核心簇均值 estimateWholeLine（0.23 原算法，行为不变）。
//!
//! 去彩边估计针对的根因：ClearType 次像素抗锯齿下单像素颜色 =
//! bg + diag(αR, αG, αB)·(ink − bg)，三通道覆盖率各异且都 ≤ 1；细笔画字形的竖笔画
//! 仅约 1px 宽，没有任何像素是纯字色。所以"任意像素子集的均值"必然偏暗且带色
//! （深色界面的灰白字被采成偏青绿）。但同一字形的多个像素里，每个通道总会在某些
//! 像素接近满覆盖——逐字符逐通道取"有支撑的极值"即可还原真值（见 defringe）。
//! 例外是 GDI 在浅底深字方向的渲染过冲：笔画边缘被推到越过字色，极值落在彩边上；
//! 这时改取横笔画印证的字色（判别见 overlay-ink-plateau.js）。
//!
//! 坐标均为裁剪区物理像素，与 OcrLine.rect 同坐标系。

import {
    CHANNELS, FLAT_SPAN, luminance, relativeLuminance, wcagContrastRatio, dist2, dominantClusters,
    distanceToColors,
} from './overlay-ink-pixels.js';
import {consistentClusters, findOvershootPlateau} from './overlay-ink-plateau.js';

// 颜色数学的定义在底层模块；这里保留同名导出维持本模块（及其下游）的契约。
export {luminance, relativeLuminance, wcagContrastRatio};

// ── 共享常量 ──────────────────────────────────────────────────────

/** 与背景基准的 RGB 距离(欧氏,0-441)超过此值视为文字像素。 */
export const INK_DIST_THRESHOLD = 60;
/** 文字候选中 RGB 距离最远的前 30% 视为字形核心(滤掉抗锯齿半混色边缘)。 */
const INK_CORE_RATIO = 0.3;
/** 亮度中位数簇半径:与中位数亮度差 ≤ 20 的像素视为背景。 */
const INK_BG_CLUSTER_LUM = 20;
/** 候选占比下限对应的最小绝对像素数(避免大 rect 下阈值过严)。 */
const INK_MIN_CANDIDATES = 4;
/** 候选占比下限:低于视为"没采到文字"(纯色块/噪声)。 */
const INK_MIN_CANDIDATE_RATIO = 0.02;
/** 候选占比上限:过高说明背景基准翻转或区域杂乱,采样不可信。 */
const INK_MAX_CANDIDATE_RATIO = 0.7;
/** 接受采样字色的最低 WCAG 对比度(对实际绘制背景)。
 *  取 2.5 而非 3.0:浅灰次要文字(#999 对白底 ≈ 2.85)是合法原色,应保留。 */
export const INK_MIN_CONTRAST = 2.5;
/** 框外背景像素低于此数时退回整行中位数簇单基准(字符框几乎铺满整行的极端密度)。 */
const INK_BG_PIXEL_MIN = 30;
/** 背景色簇上限:行内同时存在的背景色(徽章内底+外围底等)通常 ≤ 2-3 种。 */
const INK_BG_CLUSTER_MAX = 4;

// ── 去彩边估计常量 ─────────────────────────────────────────────────

/** 有支撑的极值：极值端起、与它相差 ≤ 此值的像素（含自身）至少这么多个，才算数。
 *  真实的近满覆盖像素总是成组出现——竖笔画的每一列、横笔画的每一行颜色恒定；
 *  单个孤立的离群像素（框内杂点）则没有"邻居"支撑，被跳过。 */
const DEFRINGE_MIN_SUPPORT = 2;
const DEFRINGE_SUPPORT_TOL = 8;
/** 通道平均抬升不低于此值时,该通道的明暗方向才算确定(低于则字色在该通道 ≈ 背景)。 */
const DEFRINGE_DIR_MIN_MEAN = 8;
/** 估计色通道极差 ≤ 此值 → 吸附为中性灰(消除"某通道没有满覆盖像素"的残差色偏)。 */
const DEFRINGE_CHROMA_SNAP = 8;

/** 单元内缘收缩 1px:避开相邻字符的彩边渗入与字符框定位误差。 */
const UNIT_INSET = 1;
const UNIT_INSET_MIN_WIDTH = 8;
const UNIT_INSET_MIN_HEIGHT = 4;
/** 单元候选像素下限:低于此数不做自身估计(只可能被行调色板归簇)。 */
const UNIT_MIN_CANDIDATES = INK_MIN_CANDIDATES;
/** 逐字符颜色采样下限:字符框内文字候选像素少于此数(细窄字符/标点)不单独立色,
 *  继承整行字色——两三个像素不足以说明它属于哪种颜色。 */
const UNIT_ASSIGN_MIN_CANDIDATES = 3;
/** 去彩边估计的候选像素达到此数,才可独立进入行调色板(样本太少时极值不稳)。 */
const UNIT_RELIABLE_CANDIDATES = 24;

/** 局部背景取分组框上下各 2 行的边带:字符框含行高留白、词框紧贴字形,紧邻框上下沿
 *  的两行几乎总是底色。高亮、徽章这类"主要出现在字符框内"的底进不了行级背景模型
 *  (见 buildBackgroundModel 的框内外占比规则),靠边带在单元内识别。
 *  不取左右两侧:相邻字符框/词之间的像素混着邻居的字色,字密时会反超底色。 */
const UNIT_FRAME_ROWS = 2;
const UNIT_FRAME_MIN_PIXELS = 12;
const UNIT_FRAME_DOMINANT_MIN = 0.4;
/** 上下边带各是一种纯色(主色占比 ≥ 此值)而互不相近:框沿落在两块纯色填充的分界上
 *  (分隔线/分区边框/选中条下沿),改由框内像素裁决底是哪一块(见 localBackground)。
 *  照片这类纹理底两侧本来就不同、也凑不成纯色,不走裁决。 */
const UNIT_FRAME_FLAT_MIN = 0.8;

/** 实心内部像素:四邻域(上下左右)与本像素各通道差均 ≤ 此值。次像素彩边只出现在
 *  笔画边缘,四邻同色的像素只可能落在 ≥ 3px 粗的笔画内部——覆盖率必为满,颜色即
 *  字色真值,不需要去彩边估计;描边、下划线这类细结构天然没有内部像素,不会抢走字色。 */
const UNIT_INTERIOR_TOL = 10;
const UNIT_INTERIOR_MIN = 3;
const UNIT_INTERIOR_CLUSTER_TOL = 24;

/** 行调色板:同色单元的估计聚簇半径(RGB 欧氏)。输入已是去彩边后的干净色,远小于
 *  旧版归并容差 60——旧版的逐字符噪声变体间距就有 ≈ 98。 */
const PALETTE_CLUSTER_RADIUS = 22;
const PALETTE_MAX = 8;
/** 字符被某调色板色"解释"的接受度下限(见 fitScore)。 */
const FIT_MIN = 0.45;
/** 归属字符数达到最多者的这个比例即视为"数量相近",行级字色在其中取对背景最突出的。
 *  译文选色(overlay-ink-color.js 的调色板策略)用同一规则。 */
export const PALETTE_NEAR_TIE_RATIO = 0.6;
/** 像素允许超出调色板色的比例(量化噪声容差)。 */
const FIT_OVERSHOOT = 0.08;
/** 细笔画残差并入:簇 a 是"簇 b 的欠覆盖版本"时视为同色——一到两个通道偏低(细笔画
 *  字符没有这些通道的满覆盖像素),其余近满。三个通道都偏低是刻意调的深浅(主/次文字色),
 *  任一通道过低或越界则是另一种设计色。阈值:欠覆盖上限 / 欠覆盖通道数上限 / 欠覆盖下限。 */
const RESIDUAL_UNDER_COVER = 0.92;
const RESIDUAL_UNDER_CHANNELS_MAX = 2;
const RESIDUAL_MIN_COVER = 0.7;

/** 单单元行(整行只有一个分组框)没有分组信息,多色行会被逐通道拼成假色:
 *  左右两半各自估计,色距超过此值说明行内不止一种颜色,退回整行核心簇均值。 */
const SINGLE_UNIT_CONSISTENCY = 48;
const SINGLE_UNIT_HALF_MIN_CANDIDATES = 8;

// ── 矩形 ──────────────────────────────────────────────────────────

/** 矩形钳制到图像范围,返回闭区间像素坐标 {x0, y0, x1, y1}。 */
function clampBox(r, iw, ih) {
    return {
        x0: Math.max(0, Math.floor(r.x)),
        y0: Math.max(0, Math.floor(r.y)),
        x1: Math.min(iw - 1, Math.ceil(r.x + r.w) - 1),
        y1: Math.min(ih - 1, Math.ceil(r.y + r.h) - 1),
    };
}

function isValidBox(b) {
    return b.x1 >= b.x0 && b.y1 >= b.y0;
}

function insetBox(b, dx, dy) {
    return {x0: b.x0 + dx, y0: b.y0 + dy, x1: b.x1 - dx, y1: b.y1 - dy};
}

/** 收集矩形内全部像素索引(行优先)。 */
function collectBox(b, iw) {
    const out = [];
    for (let y = b.y0; y <= b.y1; y++) {
        const end = y * iw + b.x1;
        for (let k = y * iw + b.x0; k <= end; k++) out.push(k);
    }
    return out;
}

/** 钳制并过滤无效分组框;返回空数组表示没有可用分组框。 */
function clampBoxes(rects, iw, ih) {
    const out = [];
    if (!Array.isArray(rects)) return out;
    for (const r of rects) {
        if (!r || !(r.w > 0) || !(r.h > 0)) continue;
        const b = clampBox(r, iw, ih);
        if (isValidBox(b)) out.push(b);
    }
    return out;
}

// ── 入口 ──────────────────────────────────────────────────────────

/**
 * 估计一行原文字色。
 *
 * 背景模型两条路径共用,见 buildBackgroundModel。
 *
 * @param {{data: Uint8ClampedArray, width: number, height: number}|null} imageData - 裁剪区像素
 * @param {{x: number, y: number, w: number, h: number}} rect - 行包围盒(物理像素)
 * @param {Array<{x: number, y: number, w: number, h: number}>|null} [charRects] - 逐字符框
 * @param {Array<{x: number, y: number, w: number, h: number}>|null} [wordRects] - 词框(无字符框时的分组单元)
 * @param {string} [srcText] - 行原文;与字符框一一对应时,空白字符的框不做自身估计
 * @returns {object|null} null = 采不到/不可信;否则
 *   {
 *     ink: {r, g, b},                       // 行级字色(归属字符最多者;数量相近时取对背景最突出的)
 *     charInks: Array<{r,g,b}|null>|null,   // 逐字符色,与有效 charRects 一一对应;词框/整行路径为 null
 *     charLevel: boolean,
 *     inkConfidence: number,                // 行级字色的归属字符数占全部归属字符的比例
 *     palette: Array<{rgb: {r,g,b}, n: number}>|null,  // 仅去彩边路径;n = 归属单元数
 *     bg: {r, g, b},                        // 主背景(对比度校验的回退基准)
 *   }
 */
export function estimateLineInk(imageData, rect, charRects, wordRects, srcText) {
    if (!imageData || !imageData.data || !rect) return null;
    const {data, width: iw, height: ih} = imageData;
    const lineBox = clampBox(rect, iw, ih);
    if (!isValidBox(lineBox)) return null;
    const linePx = collectBox(lineBox, iw);
    if (linePx.length === 0) return null;

    const charBoxes = clampBoxes(charRects, iw, ih);
    const wordBoxes = charBoxes.length > 0 ? [] : clampBoxes(wordRects, iw, ih);
    const unitBoxes = charBoxes.length > 0 ? charBoxes : wordBoxes;
    const bgModel = buildBackgroundModel(data, iw, linePx, unitBoxes);
    if (!bgModel) return null;
    if (unitBoxes.length === 0) return estimateWholeLine(data, linePx, bgModel);
    const charLevel = charBoxes.length > 0;
    return estimateWithUnits(data, iw, ih, unitBoxes, charLevel, bgModel,
        charLevel && typeof srcText === 'string' && srcText.length === unitBoxes.length ? srcText : null);
}

// ── 背景模型 ──────────────────────────────────────────────────────

/** 单基准:行内亮度中位数簇(±INK_BG_CLUSTER_LUM)均值。
 *  亮度取整到整数后用直方图取中位数——簇半径 20 下取整误差可忽略,省掉全行像素的排序。 */
function medianClusterBg(data, px) {
    const hist = new Uint32Array(256);
    const lums = new Uint8Array(px.length);
    for (let i = 0; i < px.length; i++) {
        const o = px[i] * 4;
        const l = Math.round(luminance(data[o], data[o + 1], data[o + 2]));
        lums[i] = l;
        hist[l]++;
    }
    const mid = px.length >> 1;
    let seen = 0;
    let medLum = 0;
    for (let l = 0; l < 256 && seen <= mid; l++) {
        medLum = l;
        seen += hist[l];
    }
    let r = 0, g = 0, b = 0, n = 0;
    for (let i = 0; i < px.length; i++) {
        if (Math.abs(lums[i] - medLum) > INK_BG_CLUSTER_LUM) continue;
        const o = px[i] * 4;
        r += data[o];
        g += data[o + 1];
        b += data[o + 2];
        n++;
    }
    return n === 0 ? null : {r: r / n, g: g / n, b: b / n};
}

/**
 * 行级背景模型。无分组框时取整行中位数簇单基准;有分组框时用"框外像素"(字间隙/
 * 行内空白,保证是背景)聚类,并沿用 0.23 的框内外占比规则:
 * - 最大簇无条件保留为主背景——字符框铺满行时主背景在框内(字间隙)天然多于框外,
 *   不能用内外占比否决,否则主背景被踢出背景模型,整行字色会采成背景色(隐形);
 * - 次要簇:框内出现多于框外 → 是文字色(同色装饰/火花) → 不作背景。
 * 框外像素过少(字符框铺满整行)退回单基准。
 *
 * @returns {{bgs: Array<{r,g,b}>, main: {r,g,b}}|null} bgs[0] 恒为主背景
 */
function buildBackgroundModel(data, iw, linePx, unitBoxes) {
    const single = () => {
        const c = medianClusterBg(data, linePx);
        return c ? {bgs: [c], main: c} : null;
    };
    if (unitBoxes.length === 0) return single();

    const inside = new Set();
    for (const b of unitBoxes) {
        for (const k of collectBox(b, iw)) inside.add(k);
    }
    const bgPx = linePx.filter((k) => !inside.has(k));
    if (bgPx.length < INK_BG_PIXEL_MIN) return single();

    const thr2 = INK_DIST_THRESHOLD * INK_DIST_THRESHOLD;
    const bgs = dominantClusters(data, bgPx, INK_DIST_THRESHOLD, INK_BG_CLUSTER_MAX)
        .filter((c, i) => {
            if (i === 0) return true;
            let inCount = 0;
            for (const k of inside) {
                if (distanceToColors(data, k, [c]) <= thr2) inCount++;
            }
            return inCount < c.n;
        });
    return bgs.length > 0 ? {bgs: bgs.map(({r, g, b}) => ({r, g, b})), main: bgs[0]} : single();
}

// ── 整行核心簇均值(无分组框;0.23 原算法)────────────────────────────

/**
 * 行内与背景距离超阈值的像素为文字候选;候选中距离最远的前 INK_CORE_RATIO 是字形核心,
 * 核心内最大颜色簇的均值为行级字色,其占比为可信度。
 */
function estimateWholeLine(data, linePx, bgModel) {
    const thr2 = INK_DIST_THRESHOLD * INK_DIST_THRESHOLD;
    const px = [];
    const d2s = [];
    for (const k of linePx) {
        const d2 = distanceToColors(data, k, bgModel.bgs);
        if (d2 > thr2) {
            px.push(k);
            d2s.push(d2);
        }
    }
    if (px.length < Math.max(INK_MIN_CANDIDATES, linePx.length * INK_MIN_CANDIDATE_RATIO)) return null;
    // 占比上限只约束"候选池 = 整行"的路径——字符框内墨水占比天然偏高,不适用
    if (px.length > linePx.length * INK_MAX_CANDIDATE_RATIO) return null;

    const order = px.map((_, i) => i).sort((a, b) => d2s[b] - d2s[a]);
    const coreN = Math.max(1, Math.ceil(px.length * INK_CORE_RATIO));
    const core = [];
    for (let i = 0; i < coreN; i++) core.push(px[order[i]]);
    const dominant = dominantClusters(data, core, INK_DIST_THRESHOLD, 1)[0];
    return {
        ink: {r: dominant.r, g: dominant.g, b: dominant.b},
        charInks: null,
        charLevel: false,
        inkConfidence: dominant.n / coreN,
        palette: null,
        bg: bgModel.main,
    };
}

// ── 去彩边:有支撑的极值 ───────────────────────────────────────────

/** 近中性吸附:通道极差 ≤ DEFRINGE_CHROMA_SNAP 的估计色按亮度取整为中性灰。 */
function snapNearNeutral(rgb) {
    const vals = CHANNELS.map((c) => rgb[c]);
    if (Math.max(...vals) - Math.min(...vals) <= DEFRINGE_CHROMA_SNAP) {
        const g = Math.round(luminance(rgb.r, rgb.g, rgb.b));
        return {r: g, g, b: g};
    }
    return rgb;
}

/**
 * 对一组像素做逐通道"有支撑的极值"估计(去彩边)。
 *
 * 每个通道各自决定方向(相对背景的平均抬升为正取亮端、为负取暗端;抬升微弱到
 * 分不出方向时跟随整体极性),从该方向的极端值往回取第一个有支撑的值(见
 * DEFRINGE_MIN_SUPPORT)——同一字形的多个像素里,每个通道总有接近满覆盖的像素,
 * 且它们成组出现。不用分位:次像素模型下每个通道只有约三分之一的竖笔画能达到
 * 满覆盖,短行里近满覆盖像素不足 3%,高分位会踩不到而把该通道低估一到两成。
 * 结果不越过背景。
 *
 * @param {Uint8ClampedArray} data
 * @param {number[]} px 像素索引(非空)
 * @param {{r: number, g: number, b: number}} bg 该组像素实际坐落的背景
 * @returns {{rgb: {r: number, g: number, b: number}, mixed: boolean}}
 *   mixed = true 表示各通道的明暗方向不一致(像素里并存着背景两侧的颜色)
 */
function defringe(data, px, bg) {
    const n = px.length;
    // 三个通道各一份 256 桶的取值直方图(复用的草稿区):像素值只有 0–255,不必排序
    for (let c = 0; c < 3; c++) VALUE_HIST[c].fill(0);
    for (let i = 0; i < n; i++) {
        const o = px[i] * 4;
        VALUE_HIST[0][data[o]]++;
        VALUE_HIST[1][data[o + 1]]++;
        VALUE_HIST[2][data[o + 2]]++;
    }
    const meanLift = [0, 0, 0];
    for (let c = 0; c < 3; c++) {
        let sum = 0;
        const hist = VALUE_HIST[c];
        for (let v = 0; v < 256; v++) sum += v * hist[v];
        meanLift[c] = sum / n - bg[CHANNELS[c]];
    }
    const overall = Math.sign(luminance(meanLift[0], meanLift[1], meanLift[2])) || 1;
    let upSeen = false;
    let downSeen = false;
    const rgb = {};
    for (let c = 0; c < 3; c++) {
        const mean = meanLift[c];
        const definite = Math.abs(mean) >= DEFRINGE_DIR_MIN_MEAN;
        const up = (definite ? Math.sign(mean) : overall) > 0;
        if (definite) {
            if (up) upSeen = true;
            else downSeen = true;
        }
        const v = supportedExtreme(VALUE_HIST[c], up);
        // 不越过背景(防噪声把"与背景同值"的通道推过头)
        const bgV = bg[CHANNELS[c]];
        rgb[CHANNELS[c]] = up ? Math.max(v, bgV) : Math.min(v, bgV);
    }
    return {rgb: snapNearNeutral(rgb), mixed: upSeen && downSeen};
}

/** defringe 的草稿区:三个通道的取值直方图(函数不重入,用完即弃)。 */
const VALUE_HIST = [new Uint32Array(256), new Uint32Array(256), new Uint32Array(256)];

/**
 * 取值直方图里,up 方向(亮端)/反向(暗端)第一个有支撑的值;都没有则取该方向的极端值。
 * "有支撑"(见 DEFRINGE_MIN_SUPPORT):与它相差 ≤ DEFRINGE_SUPPORT_TOL 的像素(含自身)够数。
 */
function supportedExtreme(hist, up) {
    let extreme = -1;
    for (let steps = 0; steps < 256; steps++) {
        const v = up ? 255 - steps : steps;
        if (hist[v] === 0) continue;
        if (extreme < 0) extreme = v;
        let count = 0;
        for (let j = Math.max(0, v - DEFRINGE_SUPPORT_TOL); j <= Math.min(255, v + DEFRINGE_SUPPORT_TOL); j++) {
            count += hist[j];
        }
        if (count >= DEFRINGE_MIN_SUPPORT) return v;
    }
    return extreme;
}

// ── 去彩边:一组像素的字色估计 ─────────────────────────────────────

/**
 * 一组像素的去彩边估计(单元自身估计、单单元守卫用)。
 *
 * 默认逐通道外推(有支撑的极值)。两种情形改用候选像素里"与全部像素一致的紧簇"
 * (实心平台,判别见 overlay-ink-plateau.js):
 * - 紧簇是过冲之下的真实字色(它不是逐通道极值,且成员构成上下紧邻背景的硬边横笔画)
 *   → 渲染过冲:极值落在过冲的边缘上,不能再外推;
 * - 各通道明暗方向不一致 → 单元里并存着背景两侧的颜色(白字 + 深色投影 / 浅字 + 深色
 *   图标),"单一字色的混合"模型不成立,逐通道拼出的颜色没有意义;取其中对背景最突出的
 *   紧簇——字色总比它的衬底更醒目。
 *
 * @param {Uint8ClampedArray} data
 * @param {number} iw 图像宽度(像素行跨距,判定上下邻居用)
 * @param {number[]} px 像素索引(非空)
 * @param {{r: number, g: number, b: number}} bg 该组像素实际坐落的背景
 * @returns {{rgb: {r: number, g: number, b: number}, solid: boolean, overshoot: boolean}}
 *   solid = true 表示颜色来自实心像素;overshoot = true 表示该组像素存在渲染过冲
 */
function estimateInk(data, iw, px, bg) {
    const extreme = defringe(data, px, bg);
    const solids = consistentClusters(data, px, bg);
    const plateau = findOvershootPlateau(data, iw, px, bg, solids);
    if (plateau) return {rgb: plateau.rgb, solid: true, overshoot: true};
    if (extreme.mixed && solids.length > 0) {
        return {rgb: mostContrasting(solids, bg).rgb, solid: true, overshoot: false};
    }
    return {rgb: extreme.rgb, solid: false, overshoot: false};
}

/** 合并后的像素池的去彩边(调色板提纯用):成员各自的欠覆盖在合并后互补,找回真正的满覆盖值。
 *  不在池上找过冲平台——有横笔画的单元在单元级已经印证过,提纯时由调用方直接取用;
 *  池越大越容易被噪声凑出"平台"。明暗方向不一致时同样退回其中对背景最突出的紧簇。 */
function defringePool(data, px, bg) {
    const extreme = defringe(data, px, bg);
    if (!extreme.mixed) return extreme.rgb;
    const solids = consistentClusters(data, px, bg);
    return solids.length > 0 ? mostContrasting(solids, bg).rgb : extreme.rgb;
}

/** 一组紧簇里对背景最突出的那个(非空)。 */
function mostContrasting(clusters, bg) {
    return clusters.reduce(
        (best, s) => (wcagContrastRatio(s.rgb, bg) > wcagContrastRatio(best.rgb, bg) ? s : best), clusters[0]);
}

// ── 去彩边:单元估计 ───────────────────────────────────────────────

/**
 * 单元的局部背景:分组框上下各 UNIT_FRAME_ROWS 行边带的主色(见 UNIT_FRAME_ROWS 注释)。
 * 边带主色与行级背景簇、或与此前某单元认定的局部底相近时,沿用那个颜色对象——
 * 同一片底在各单元间是同一个对象,调色板阶段据此判断"簇内单元是否同底"。
 *
 * 上下边带各是一块纯色而互不相近时,框沿正落在两块纯色填充的分界上(标签栏/工具栏的
 * 分隔线、分区边框、选中条的下沿):合并取主色会让界外那一侧按扫描顺序赢下各占一半的
 * 平局(地址栏上方 2px 的饱和蓝分隔线 → 整行黑字以蓝为底去彩边,估成暗红)。
 * 这时改由框内像素裁决:底色必然铺满框内字形以外的部分,界外的颜色在框里没有像素。
 *
 * @param {object[]} localBgs 本行已认定的局部底(行级模型之外的),调用间累积
 * @returns {object} 颜色对象 {r, g, b}
 */
function localBackground(data, iw, ih, box, bgs, localBgs, thr2) {
    const x0 = Math.max(0, box.x0 - 1);
    const x1 = Math.min(iw - 1, box.x1 + 1);
    const bands = [
        [box.y0 - UNIT_FRAME_ROWS, box.y0 - 1],
        [box.y1 + 1, box.y1 + UNIT_FRAME_ROWS],
    ];
    const bandPx = [];
    // 每侧边带的主色及其占比(像素够数才算)
    const perBand = bands.map(([ya, yb]) => {
        const px = [];
        for (let y = Math.max(0, ya); y <= Math.min(ih - 1, yb); y++) {
            const end = y * iw + x1;
            for (let k = y * iw + x0; k <= end; k++) px.push(k);
        }
        for (const k of px) bandPx.push(k);
        const c = dominantClusters(data, px, INK_DIST_THRESHOLD, 1)[0];
        return c && c.n >= UNIT_FRAME_MIN_PIXELS ? {c, flat: c.n / px.length >= UNIT_FRAME_FLAT_MIN} : null;
    });
    if (bandPx.length < UNIT_FRAME_MIN_PIXELS) return bgs[0];
    let top = dominantClusters(data, bandPx, INK_DIST_THRESHOLD, 1)[0];
    if (top.n < UNIT_FRAME_MIN_PIXELS || top.n / bandPx.length < UNIT_FRAME_DOMINANT_MIN) return bgs[0];
    const [above, below] = perBand;
    if (above && below && above.flat && below.flat && dist2(above.c, below.c) > thr2) {
        top = boxBackedColor(data, iw, box, above.c, below.c, thr2);
        if (!top) return bgs[0];
    }
    for (const c of bgs.concat(localBgs)) {
        if (dist2(top, c) <= thr2) return c;
    }
    const color = {r: top.r, g: top.g, b: top.b};
    localBgs.push(color);
    return color;
}

/**
 * 两个候选底色里,分组框内像素较多的那个。两个候选离某像素都足够近时记给 a(上方边带
 * 的那一侧),与合并取主色的扫描顺序一致;两个候选在框内都不足 UNIT_FRAME_MIN_PIXELS
 * 个像素时无法裁决,返回 null。
 */
function boxBackedColor(data, iw, box, a, b, thr2) {
    let na = 0;
    let nb = 0;
    for (let y = box.y0; y <= box.y1; y++) {
        for (let k = y * iw + box.x0, end = y * iw + box.x1; k <= end; k++) {
            const o = k * 4;
            if ((data[o] - a.r) ** 2 + (data[o + 1] - a.g) ** 2 + (data[o + 2] - a.b) ** 2 <= thr2) na++;
            else if ((data[o] - b.r) ** 2 + (data[o + 1] - b.g) ** 2 + (data[o + 2] - b.b) ** 2 <= thr2) nb++;
        }
    }
    if (na < UNIT_FRAME_MIN_PIXELS && nb < UNIT_FRAME_MIN_PIXELS) return null;
    return na >= nb ? a : b;
}

/** 实心内部像素:四邻域各通道与本体差均 ≤ UNIT_INTERIOR_TOL(见常量注释)。 */
function isInterior(data, iw, ih, k) {
    const x = k % iw;
    const y = (k / iw) | 0;
    if (x <= 0 || x >= iw - 1 || y <= 0 || y >= ih - 1) return false;
    const o = k * 4;
    for (let c = 0; c < 3; c++) {
        const v = data[o + c];
        if (Math.abs(data[o - 4 + c] - v) > UNIT_INTERIOR_TOL
            || Math.abs(data[o + 4 + c] - v) > UNIT_INTERIOR_TOL
            || Math.abs(data[o - 4 * iw + c] - v) > UNIT_INTERIOR_TOL
            || Math.abs(data[o + 4 * iw + c] - v) > UNIT_INTERIOR_TOL) {
            return false;
        }
    }
    return true;
}

/**
 * 单元(一个字符框/词框)的字色估计。
 *
 * 候选 = 内缘框内、与局部背景及全部行级背景簇都足够远的像素。估计两级:
 * 1. 实心内部像素 ≥ UNIT_INTERIOR_MIN → 取其最大簇均值(≥ 3px 粗的笔画,颜色即真值);
 * 2. 否则逐通道去彩边(estimateInk:有支撑的极值,遇到渲染过冲或方向翻转时改取实心平台)。
 * exact = true 表示颜色来自实心像素(两条路径任一),后续归簇直接认它;
 * overshoot = true 表示该单元解析出过冲之下的字色(行级据此处理同行的其余单元,见
 * estimateWithUnits)。
 *
 * @returns {{px: number[], interior: number[], localBg: object, inner: object,
 *            innerCount: number, raw: object|null, exact: boolean, overshoot: boolean}}
 *   raw 为 null 表示候选不足,该单元继承整行字色。
 */
function estimateUnit(data, iw, ih, box, bgs, localBgs, thr2) {
    const w = box.x1 - box.x0 + 1;
    const h = box.y1 - box.y0 + 1;
    const inner = insetBox(box,
        w >= UNIT_INSET_MIN_WIDTH ? UNIT_INSET : 0,
        h >= UNIT_INSET_MIN_HEIGHT ? UNIT_INSET : 0);
    const unit = {
        px: [], interior: [], localBg: bgs[0], inner, innerCount: 0, raw: null, exact: false, overshoot: false,
    };
    if (!isValidBox(inner)) return unit;

    const innerPx = collectBox(inner, iw);
    unit.innerCount = innerPx.length;
    unit.localBg = localBackground(data, iw, ih, box, bgs, localBgs, thr2);
    const refs = bgs.includes(unit.localBg) ? bgs : [unit.localBg].concat(bgs);
    for (const k of innerPx) {
        if (distanceToColors(data, k, refs) <= thr2) continue;
        unit.px.push(k);
        if (isInterior(data, iw, ih, k)) unit.interior.push(k);
    }
    if (unit.px.length < UNIT_MIN_CANDIDATES) return unit;

    if (unit.interior.length >= UNIT_INTERIOR_MIN) {
        const solid = dominantClusters(data, unit.interior, UNIT_INTERIOR_CLUSTER_TOL, 1)[0];
        if (solid.n >= UNIT_INTERIOR_MIN) {
            unit.raw = {r: solid.r, g: solid.g, b: solid.b};
            unit.exact = true;
        }
    }
    if (!unit.raw) {
        const est = estimateInk(data, iw, unit.px, unit.localBg);
        unit.raw = est.rgb;
        unit.exact = est.solid;
        unit.overshoot = est.overshoot;
    }
    return unit;
}

/**
 * 单单元行的一致性守卫:左右两半各自估计,色距大说明行内不止一种颜色。
 * 已由内部像素给出精确色的单元无需检查。任一半候选不足时视为一致(信息不够,不否决)。
 */
function isConsistentSingleUnit(data, iw, unit) {
    if (unit.exact) return true;
    const midX = (unit.inner.x0 + unit.inner.x1) / 2;
    const left = [];
    const right = [];
    for (const k of unit.px) ((k % iw) <= midX ? left : right).push(k);
    if (left.length < SINGLE_UNIT_HALF_MIN_CANDIDATES || right.length < SINGLE_UNIT_HALF_MIN_CANDIDATES) {
        return true;
    }
    const a = estimateInk(data, iw, left, unit.localBg).rgb;
    const b = estimateInk(data, iw, right, unit.localBg).rgb;
    return dist2(a, b) <= SINGLE_UNIT_CONSISTENCY * SINGLE_UNIT_CONSISTENCY;
}

// ── 去彩边:行调色板 ───────────────────────────────────────────────

/** 逐通道中位数。 */
function medianColor(colors) {
    const out = {};
    for (const c of CHANNELS) {
        const vals = colors.map((k) => k[c]).sort((a, b) => a - b);
        out[c] = vals[vals.length >> 1];
    }
    return out;
}

/** 众数聚簇:每次取"半径内邻居最多"的未用单元为核心,半径内全部未用单元成一簇。 */
function modeClusters(units, seedIdx) {
    const radius2 = PALETTE_CLUSTER_RADIUS * PALETTE_CLUSTER_RADIUS;
    const used = new Uint8Array(seedIdx.length);
    const clusters = [];
    while (clusters.length < PALETTE_MAX) {
        let best = null;
        for (let i = 0; i < seedIdx.length; i++) {
            if (used[i]) continue;
            const seed = units[seedIdx[i]].raw;
            const members = [];
            for (let j = 0; j < seedIdx.length; j++) {
                if (!used[j] && dist2(seed, units[seedIdx[j]].raw) <= radius2) members.push(j);
            }
            if (!best || members.length > best.length) best = members;
        }
        if (!best) break;
        for (const j of best) used[j] = 1;
        clusters.push({
            members: best.map((j) => seedIdx[j]),
            median: medianColor(best.map((j) => units[seedIdx[j]].raw)),
            merged: false,
        });
    }
    return clusters;
}

/** 簇 a 是否是簇 b 的"欠覆盖版本"(细笔画字符没有某些通道的满覆盖像素时的残差)。 */
function isUnderCoveredVariant(a, b, bg) {
    if (!bg) return false;
    const alpha = CHANNELS.map((c) => {
        const span = b[c] - bg[c];
        return Math.abs(span) < FLAT_SPAN ? 1 : (a[c] - bg[c]) / span;
    });
    const low = alpha.filter((v) => v < RESIDUAL_UNDER_COVER).length;
    const over = alpha.some((v) => v > 1 + FIT_OVERSHOOT);
    return !over && low >= 1 && low <= RESIDUAL_UNDER_CHANNELS_MAX
        && Math.min(...alpha) >= RESIDUAL_MIN_COVER;
}

/**
 * 字符像素被调色板色 ink "解释"的程度 ∈ [-1, 1]。
 * 模型 P = bg + diag(α)(ink − bg),α ∈ [0,1]:取"三通道同时最接近满覆盖"的那个像素的
 * min α;任一通道明显越界(像素比字色走得更远)则该像素不可能属于这个字色。细笔画字符
 * 自身信息不足时,靠这个分数归入行内已有的颜色。
 */
function fitScore(data, px, bg, ink) {
    let best = -1;
    for (let i = 0; i < px.length; i++) {
        const o = px[i] * 4;
        let aMin = Infinity;
        let ok = true;
        for (let c = 0; c < 3; c++) {
            const key = CHANNELS[c];
            const span = ink[key] - bg[key];
            const lift = data[o + c] - bg[key];
            const a = Math.abs(span) < FLAT_SPAN ? (Math.abs(lift) <= 12 ? 1 : 3) : lift / span;
            if (a > 1 + FIT_OVERSHOOT) {
                ok = false;
                break;
            }
            if (a < aMin) aMin = a;
        }
        if (ok && aMin > best) best = aMin;
    }
    return best;
}

/**
 * 有分组框时的去彩边估计:
 * 1. 逐单元估计(estimateUnit);
 * 2. 可靠单元的估计众数聚簇成行调色板,细笔画残差簇并入;
 * 3. 每个单元归入最匹配的调色板色(未被解释的自成一色),再用全部归属单元的像素
 *    提纯(成员各自的欠覆盖在合并后互补,找回真正的满覆盖值),相近色合并;
 * 4. 归属字符数决定行级字色。
 * @param {string|null} srcText 行原文;与 unitBoxes 一一对应时空白字符的框不做自身估计,否则为 null
 */
function estimateWithUnits(data, iw, ih, unitBoxes, charLevel, bgModel, srcText) {
    const {bgs, main} = bgModel;
    const thr2 = INK_DIST_THRESHOLD * INK_DIST_THRESHOLD;
    const units = [];
    const localBgs = [];
    let innerCount = 0;
    let candidateCount = 0;
    for (let i = 0; i < unitBoxes.length; i++) {
        // 空白字符没有字形:框里只可能是相邻字符渗进来的彩边,不能自成一种颜色,也不参与估计
        if (srcText && /\s/.test(srcText[i])) {
            units.push({
                px: [], interior: [], localBg: bgs[0], inner: {x0: 0, y0: 0, x1: -1, y1: -1},
                innerCount: 0, raw: null, exact: false, overshoot: false,
            });
            continue;
        }
        const unit = estimateUnit(data, iw, ih, unitBoxes[i], bgs, localBgs, thr2);
        units.push(unit);
        innerCount += unit.innerCount;
        candidateCount += unit.px.length;
    }
    if (candidateCount < Math.max(INK_MIN_CANDIDATES, innerCount * INK_MIN_CANDIDATE_RATIO)) return null;

    const usable = [];
    units.forEach((u, i) => {
        if (u.raw) usable.push(i);
    });
    // 两种情况退回整行核心簇均值(候选池 = 各单元内缘框像素,与 0.23 的收紧路径一致):
    // ① 各单元都凑不够候选(极小字号);② 整行只有一个分组框——没有分组信息,
    //    多色行会被逐通道拼成假色
    if (usable.length === 0) {
        return estimateWholeLine(data, unitPixels(iw, units), bgModel);
    }
    if (unitBoxes.length === 1 && !isConsistentSingleUnit(data, iw, units[0])) {
        return estimateWholeLine(data, unitPixels(iw, units), bgModel);
    }

    // 本行只要有单元解析出渲染过冲(GDI 浅底深字),同行其余单元的逐通道极值也都落在过冲的
    // 彩边上——没有横笔画可供印证的单元(n、t、l)外推出来的是偏暗的假色,让它自成调色板色
    // 只会分走票数。这些单元不保留自身估计,改按解释度归入行内已印证的颜色。实心像素给出
    // 精确色的单元不受影响;一个都没有时无从印证,维持原样
    if (units.some((u) => u.overshoot)) {
        const exact = usable.filter((i) => units[i].exact);
        if (exact.length > 0) {
            for (const i of usable) {
                if (!units[i].exact) units[i].raw = null;
            }
            usable.length = 0;
            usable.push(...exact);
        }
    }

    // Pass 2:行调色板。可靠单元的估计众数聚簇(没有可靠单元时退而用全部有估计的单元),
    // 细笔画残差簇并入;此时各簇的颜色只是暂定值(成员估计的中位数)
    const reliable = usable.filter((i) => units[i].exact || units[i].px.length >= UNIT_RELIABLE_CANDIDATES);
    const clusters = modeClusters(units, reliable.length > 0 ? reliable : usable);
    // 细笔画残差并入:簇 a 是更大的簇 b 的欠覆盖版本 → 同色
    for (const small of clusters) {
        if (small.merged) continue;
        for (const big of clusters) {
            if (small === big || big.merged || big.members.length < small.members.length) continue;
            const bg = sharedBackground(units, small.members.concat(big.members));
            if (bg && isUnderCoveredVariant(small.median, big.median, bg)) {
                small.merged = true;
                big.members = big.members.concat(small.members);
                break;
            }
        }
    }
    const palette = clusters.filter((cl) => !cl.merged)
        .map((cl) => ({rgb: cl.median, units: cl.members.slice(), n: 0}));

    const radius2 = PALETTE_CLUSTER_RADIUS * PALETTE_CLUSTER_RADIUS;

    /** 单元自身估计 raw 是调色板色 ink 的"欠覆盖版本":细笔画字符没有某些通道的满覆盖
     *  像素时,估计落在背景→字色的连线上——各通道覆盖率都不越界、也不过低。 */
    const isCoverageVariant = (u, ink) => CHANNELS.every((c) => {
        const span = ink[c] - u.localBg[c];
        if (Math.abs(span) < FLAT_SPAN) return true;
        const a = (u.raw[c] - u.localBg[c]) / span;
        return a <= 1 + FIT_OVERSHOOT && a >= FIT_MIN;
    });

    /** 与单元自身估计最接近的调色板色的下标(须在聚簇半径内),没有返回 -1。调用方保证
     *  单元有自身估计。 */
    const nearestEntry = (u) => {
        let nearK = -1;
        palette.forEach((k, ki) => {
            if (nearK < 0 || dist2(k.rgb, u.raw) < dist2(palette[nearK].rgb, u.raw)) nearK = ki;
        });
        return (nearK >= 0 && dist2(palette[nearK].rgb, u.raw) <= radius2) ? nearK : -1;
    };

    /**
     * 每个单元归入最匹配的调色板色并统计各色的归属单元数。返回归簇结果:
     * ≥ 0 调色板下标;-2 与任何调色板色都不是一回事、保留自身估计(行内独有的颜色);
     * -1 继承整行字色。
     *
     * 归簇先认同单元自己的估计:落在某调色板色的聚簇半径内 → 归它;否则若是某调色板色
     * 的欠覆盖版本 → 归解释度最高的那个;都不是则自成一色。没有自身估计的单元(候选不足,
     * 或过冲行里未被印证的)才纯靠解释度。不直接用解释度:ClearType 彩边会制造巧合——
     * 浅灰括号的右列像素偏橙,被橙色"解释"得比被浅灰解释还像。
     */
    const assignUnits = () => {
        // 解释度按需计算:自身估计落在某调色板色的聚簇半径内的单元(多数)走不到这一步
        const scoreCache = units.map(() => null);
        const scoresOf = (i) => scoreCache[i]
            || (scoreCache[i] = palette.map((k) => fitScore(data, units[i].px, units[i].localBg, k.rgb)));
        const assign = units.map((u, i) => {
            if (u.px.length < UNIT_ASSIGN_MIN_CANDIDATES) return -1;
            if (u.raw) {
                const nearK = nearestEntry(u);
                if (nearK >= 0) return nearK;
                let bestK = -1;
                let bestS = -Infinity;
                scoresOf(i).forEach((s, ki) => {
                    if (s > bestS && isCoverageVariant(u, palette[ki].rgb)) {
                        bestS = s;
                        bestK = ki;
                    }
                });
                return bestK >= 0 ? bestK : -2;
            }
            let bestK = -1;
            let bestS = -Infinity;
            scoresOf(i).forEach((s, ki) => {
                if (s > bestS) {
                    bestS = s;
                    bestK = ki;
                }
            });
            return (bestK >= 0 && bestS >= FIT_MIN) ? bestK : -1;
        });
        palette.forEach((k) => {
            k.n = 0;
        });
        // 支持度 = 归属单元数:一个字符一票,只投给它归属的颜色。不按"被解释程度"记给
        // 多个颜色——更深的、欠饱和的颜色都能把别的颜色的彩边解释成"部分覆盖",
        // 会从每一个字符那里分到票
        assign.forEach((a) => {
            if (a >= 0) palette[a].n++;
        });
        return assign;
    };

    /** 提纯一个调色板色:池内有实心内部像素 → 取其颜色(精确);池里有印证过过冲字色的
     *  成员 → 取它们各自的值(这时外推出来的只可能是彩边);否则用池内全部像素去彩边。 */
    const refine = (unitIdx) => {
        const px = [];
        const interior = [];
        for (const ui of unitIdx) {
            for (const k of units[ui].px) px.push(k);
            for (const k of units[ui].interior) interior.push(k);
        }
        if (interior.length >= UNIT_INTERIOR_MIN) {
            const solid = dominantClusters(data, interior, UNIT_INTERIOR_CLUSTER_TOL, 1)[0];
            if (solid.n >= UNIT_INTERIOR_MIN) return {r: solid.r, g: solid.g, b: solid.b};
        }
        const proven = unitIdx.filter((ui) => units[ui].overshoot && units[ui].raw);
        if (proven.length > 0) return medianColor(proven.map((ui) => units[ui].raw));
        return defringePool(data, px, sharedBackground(units, unitIdx) || main);
    };

    // Pass 3:归簇 → 补入独有颜色 → 提纯 → 合并相近色 → 再归簇定稿
    let assign = assignUnits();
    // 与任何调色板色都不是一回事、但自身有估计的单元是行内独有的颜色:聚成新的调色板色,
    // 否则它们只留在逐字符色里,行级字色与译文选色都看不到
    const orphans = [];
    assign.forEach((a, i) => {
        if (a === -2) orphans.push(i);
    });
    if (orphans.length > 0) {
        for (const cl of modeClusters(units, orphans)) {
            palette.push({rgb: cl.median, units: cl.members.slice(), n: 0});
        }
        assign = assignUnits();
    }
    // 提纯池:除种子成员外,只收"自身估计与该色一致"的归属单元(聚簇半径内,或它的欠覆盖
    // 版本)。逐通道取极值对池里的异色像素毫无抵抗力——一个被误归的字符就能把颜色带走
    assign.forEach((a, i) => {
        if (a < 0 || palette[a].units.includes(i)) return;
        const u = units[i];
        if (u.raw && (nearestEntry(u) === a || isCoverageVariant(u, palette[a].rgb))) {
            palette[a].units.push(i);
        }
    });
    for (const k of palette) k.rgb = refine(k.units);
    // 同一字色被欠覆盖散成几簇时,提纯会让它们收敛:相近的合并;没收敛但一个是另一个的
    // 欠覆盖版本的也合并(提纯池取并集,完整的一方的像素把值找回来)
    for (let i = 0; i < palette.length; i++) {
        for (let j = i + 1; j < palette.length;) {
            const a = palette[i];
            const b = palette[j];
            const bg = sharedBackground(units, a.units.concat(b.units));
            const sameInk = dist2(a.rgb, b.rgb) <= radius2
                || (!!bg && (isUnderCoveredVariant(a.rgb, b.rgb, bg) || isUnderCoveredVariant(b.rgb, a.rgb, bg)));
            if (!sameInk) {
                j++;
                continue;
            }
            const keep = a.n >= b.n ? a : b;
            const drop = keep === a ? b : a;
            for (const ui of drop.units) {
                if (!keep.units.includes(ui)) keep.units.push(ui);
            }
            keep.rgb = refine(keep.units);
            palette.splice(palette.indexOf(drop), 1);
            // 被删的可能是 i 自己(此刻 i 位换成了别的元素)——从头重扫 i 之后的全部
            j = i + 1;
        }
    }
    assign = assignUnits();

    // 行级字色 = 归属字符最多的调色板色;数量相近的几个颜色里取对主背景最突出的——
    // 字色是相对背景最显眼的颜色(0.23 整行算法"离背景最远的核心"的同一原则)。照片底上
    // 的大片平色、描边字的深色描边都可能凑出可观的字符数,不该仅凭数量取胜。
    const top = Math.max(...palette.map((k) => k.n));
    const rivals = palette.filter((k) => k.n >= top * PALETTE_NEAR_TIE_RATIO);
    const dominant = rivals.reduce(
        (best, k) => (wcagContrastRatio(k.rgb, main) > wcagContrastRatio(best.rgb, main) ? k : best),
        rivals[0]);
    const total = palette.reduce((s, k) => s + k.n, 0);
    return {
        ink: dominant.rgb,
        charInks: charLevel
            ? units.map((u, i) => (assign[i] >= 0 ? palette[assign[i]].rgb : u.raw))
            : null,
        charLevel,
        inkConfidence: total > 0 ? dominant.n / total : 1,
        palette: palette.map((k) => ({rgb: k.rgb, n: k.n})),
        bg: main,
    };
}

/** 一组单元共用的局部背景;各单元落在不同底上时返回 null。 */
function sharedBackground(units, memberIdx) {
    const bg = units[memberIdx[0]].localBg;
    return memberIdx.every((ui) => units[ui].localBg === bg) ? bg : null;
}

/** 各单元内缘框内的全部像素(退回整行估计时的候选池)。 */
function unitPixels(iw, units) {
    const out = [];
    for (const u of units) {
        if (isValidBox(u.inner)) {
            for (const k of collectBox(u.inner, iw)) out.push(k);
        }
    }
    return out;
}
