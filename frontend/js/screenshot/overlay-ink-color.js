//! OCR/翻译嵌图配色（0.29.4 自 annotation-engine.js 抽出）：背景色的像素采样、字色
//! 采样的对比度兜底、译文选色策略，以及「模糊背景」档的中性字色选择。
//!
//! 全部是纯函数：只吃 `{data, width, height}` 像素与几何矩形，不触碰 DOM / canvas /
//! 模块状态，可在 Node 里裸导入做单测（见 ss-ink-color.test.mjs）。字色的像素统计
//! （背景模型与估计器）在 overlay-ink-estimate.js；绘制在 overlay-render.js。
//!
//! 坐标均为裁剪区物理像素，与 OcrLine.rect 同坐标系。

import {
    estimateLineInk, luminance, relativeLuminance, wcagContrastRatio,
    INK_DIST_THRESHOLD, INK_MIN_CONTRAST, PALETTE_NEAR_TIE_RATIO,
} from './overlay-ink-estimate.js';

// 颜色数学(luminance / relativeLuminance / wcagContrastRatio)随估计器迁出(0.29.5,
// 背景模型与行级字色裁决要用),这里保留同名导出维持本模块的契约。
export {luminance, relativeLuminance, wcagContrastRatio};

// ── 背景采样(0.11.10-h §2.8)─────────────────────────

export function sampleAverageBackgroundColorFromPixels(imageData, rect) {
    if (!imageData || !imageData.data || !rect) return null;
    const {data, width: iw, height: ih} = imageData;
    const margin = 4;
    const x0 = Math.max(0, Math.floor(rect.x - margin));
    const x1 = Math.min(iw - 1, Math.ceil(rect.x + rect.w + margin));
    const y0 = Math.max(0, Math.floor(rect.y - margin));
    const y1 = Math.min(ih - 1, Math.ceil(rect.y + rect.h + margin));
    const rx0 = Math.max(0, Math.floor(rect.x));
    const rx1 = Math.min(iw - 1, Math.ceil(rect.x + rect.w));
    const ry0 = Math.max(0, Math.floor(rect.y));
    const ry1 = Math.min(ih - 1, Math.ceil(rect.y + rect.h));

    const samples = [];
    for (let py = y0; py <= y1; py++) {
        for (let px = x0; px <= x1; px++) {
            // 只要环形带内(排除 rect 内部)
            if (px >= rx0 && px <= rx1 && py >= ry0 && py <= ry1) continue;
            const idx = (py * iw + px) * 4;
            const r = data[idx], g = data[idx + 1], b = data[idx + 2];
            samples.push({r, g, b});
        }
    }
    if (samples.length === 0) return null;

    const median = (values) => {
        const sorted = values.slice().sort((a, b) => a - b);
        const mid = Math.floor(sorted.length / 2);
        return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
    };
    const center = {
        r: median(samples.map((s) => s.r)),
        g: median(samples.map((s) => s.g)),
        b: median(samples.map((s) => s.b)),
    };
    const maxDist2 = 72 * 72;
    let inliers = samples.filter((s) => rgbDist2(s, center) <= maxDist2);
    // 高纹理背景可能没有明显紧簇；此时中位数本身比全量均值更抗离群点。
    if (inliers.length < Math.max(4, samples.length * 0.2)) inliers = [center];
    let sumR = 0, sumG = 0, sumB = 0;
    for (const s of inliers) {
        sumR += s.r;
        sumG += s.g;
        sumB += s.b;
    }
    const count = inliers.length;
    const R = Math.round(sumR / count);
    const G = Math.round(sumG / count);
    const B = Math.round(sumB / count);
    return `rgba(${R}, ${G}, ${B}, 0.95)`;
}

// ── 亮度与背景对比色(0.11.10-h §2.9)────────────────

/** 从 CSS rgb/rgba/#rgb/#rrggbb 颜色字符串抽 rgb；不支持的格式返回 null。 */
export function parseRgb(css) {
    const m = /rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)/i.exec(css);
    if (m) return {r: +m[1], g: +m[2], b: +m[3]};
    const hex = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(String(css || '').trim());
    if (!hex) return null;
    const raw = hex[1].length === 3
        ? hex[1].split('').map((c) => c + c).join('') : hex[1];
    return {
        r: parseInt(raw.slice(0, 2), 16),
        g: parseInt(raw.slice(2, 4), 16),
        b: parseInt(raw.slice(4, 6), 16),
    };
}

/** 根据背景色选深/浅字色(阈值 128)。 */
export function pickInkColorByBg(bgCss) {
    const rgb = parseRgb(bgCss);
    if (!rgb) return '#111';
    return luminance(rgb.r, rgb.g, rgb.b) > 128 ? '#111' : '#f5f5f5';
}

// ── 译文模式代码行分段着色(0.23.x)─────────────────────────────

/** charInks 覆盖率下限：低于此视为非文字密集行(图标/壁纸行的 charInks 大量为 null)。 */
const INK_CODE_COVERAGE_MIN = 0.7;
/** 结构簇占比下限：低于此的簇是采样碎片，不计入结构色。 */
const INK_CODE_CLUSTER_RATIO_MIN = 0.15;
/** 结构簇数下限：少于 2 无分段意义(整行同色走 fillText 快路径)。 */
const INK_CODE_CLUSTERS_MIN = 2;
/** 结构簇数上限：更多簇是图标/照片纹理的杂色，分段会涂成花斑。去彩边估计（0.29.5）之后
 *  逐字符色是干净的调色板色，真代码行常见 4–5 种语法色（关键字/函数/字符串/类型/参数），
 *  不再靠颜色糊在一起才落进上限——上限相应从 3 放宽到 5。 */
const INK_CODE_CLUSTERS_MAX = 5;
/** 结构簇亮度上限：更亮的簇是白色文字主体，不是结构色；
 *  真语法色(蓝 #5ba2f3 / 紫 #b476ae / 橙 #c07349 / 黄绿 #b97c53)亮度均 < 170。 */
const INK_CODE_CLUSTER_LUM_MAX = 205;
/** 碎片段占比上限：低于此的段视为采样噪声段，并入相邻长段。 */
const INK_FRAGMENT_RATIO_MAX = 0.08;
/** 碎片段并入邻段的最大 RGB 色距：超出视为真语法色保留。 */
const INK_FRAGMENT_MERGE_DIST = 120;
/** 逐字符色的归并容差（RGB 欧氏，0.29.5）。去彩边估计的逐字符色来自行调色板——
 *  同一颜色在各字符上是同一个值，不同颜色至少相隔一个聚簇半径（22）；容差只需吃掉
 *  残留的近似色与行内独有字符的自身估计。不再用旧版的 60：旧版要容忍逐字符噪声
 *  变体（间距可达 ≈ 98），而 60 会把同一主题里相邻的语法色并成一色（灰底提示文字与
 *  字符串绿 ≈ 55、蓝与青 ≈ 47）。 */
const INK_CHAR_MERGE_DIST = 36;

// ── 原文字色采样(0.23.x;估计器 0.29.5 迁至 overlay-ink-estimate.js)──────

/**
 * 从行 rect 内原图像素采样真实字色(嵌字时匹配原文字色)。
 *
 * 背景:pickInkColorByBg 只按背景亮度切黑白,彩色原文(蓝链接/红警告/灰提示)
 * 嵌字后会失真。本函数从像素估计真实字色:估计本身(背景模型、去彩边、行调色板)
 * 见 overlay-ink-estimate.js,这里只做对比度兜底与 CSS 化。
 *
 * 字色识别只依赖原图像素(自估背景),不信任 drawnBgCss——solid 策略的白色
 * 会把深色底整片误判成"字"。drawnBgCss 仅用于对比度校验(字实际画在什么上);
 * blur 策略无绘制背景色,传 null,此时用背景基准代替。
 *
 * charRects(逐字符框,PP-OCR char_boxes 聚合)把文字候选池收紧到字形内部:
 * 行内非文字干扰(下划线/图标/底纹)被几何排除,并采出逐字符色。无字符框时用
 * wordRects(WinRT 词框)分组,只有行级字色;两者都没有则维持整行采样。
 * srcText(行原文)与字符框一一对应时传进来:空白字符的框里只可能是相邻字符渗进来的
 * 彩边,不参与估计。
 *
 * @param {{data: Uint8ClampedArray, width: number, height: number}|null} imageData - 裁剪区像素
 * @param {{x: number, y: number, w: number, h: number}} rect - 行包围盒(物理像素)
 * @param {string|null} drawnBgCss - 实际绘制在字下的背景色
 * @param {Array<{x: number, y: number, w: number, h: number}>|null} [charRects] - 逐字符框
 * @param {Array<{x: number, y: number, w: number, h: number}>|null} [wordRects] - 词框
 * @param {string} [srcText] - 行原文
 * @returns {string|null} 'rgb(r, g, b)';null = 采不到/不可信
 */
export function sampleOriginalInkColorFromPixels(imageData, rect, drawnBgCss, charRects, wordRects, srcText) {
    const s = sampleOriginalInkColorsFromPixels(imageData, rect, drawnBgCss, charRects, wordRects, srcText);
    return s ? s.ink : null;
}

/**
 * 行级 + 逐字符字色采样(sampleOriginalInkColorFromPixels 的完整版)。
 *
 * charInks 与 charRects(有效框)/srcText 字符一一对应,null = 该字符没有足够候选,
 * 继承整行字色;供混合色行(如"红色警告:普通文本")分段着色。
 *
 * @returns {{ink: string, charInks: Array<string|null>|null, inkConfidence: number,
 *            palette?: Array<{rgb: string, neutral: boolean, n: number}>}|null}
 *   charInks 为 null 表示没有逐字符信息(词框分组 / 整行采样);
 *   inkConfidence:去彩边路径是行级字色占调色板归属字符数的比例,整行路径是字形核心
 *   最大颜色簇占比(0-1);
 *   palette:去彩边路径的行调色板(n = 归属字符数),译文选色用;整行路径没有。
 */
export function sampleOriginalInkColorsFromPixels(imageData, rect, drawnBgCss, charRects, wordRects, srcText) {
    const est = estimateLineInk(imageData, rect, charRects, wordRects, srcText);
    if (!est) return null;

    // 对比度兜底:对实际绘制背景(无则对背景基准)校验可读性
    const checkBg = parseRgb(drawnBgCss || '') || est.bg;
    if (!checkBg || wcagContrastRatio(est.ink, checkBg) < INK_MIN_CONTRAST) return null;
    const css = (c) => `rgb(${Math.round(c.r)}, ${Math.round(c.g)}, ${Math.round(c.b)})`;
    const readable = (c) => wcagContrastRatio(c, checkBg) >= INK_MIN_CONTRAST;
    const base = {
        ink: css(est.ink),
        // 逐字符色同样要可读;不可读的置 null,继承整行字色
        charInks: est.charLevel
            ? est.charInks.map((c) => (c && readable(c) ? css(c) : null))
            : null,
        inkConfidence: est.inkConfidence,
    };
    if (!est.palette) return base;
    return {
        ...base,
        palette: est.palette.map((k) => ({
            rgb: css(k.rgb), neutral: isNeutralRgb(k.rgb), n: k.n,
        })),
    };
}

/** RGB 欧氏距离平方;任一端解析失败返回 Infinity(视为不同色)。 */
function rgbDist2(a, b) {
    if (!a || !b) return Infinity;
    return (a.r - b.r) ** 2 + (a.g - b.g) ** 2 + (a.b - b.b) ** 2;
}

/**
 * 逐字符颜色归一化:相近色(距离 ≤ tol)贪心聚到同一簇,全部替换为簇均值,
 * 消除逐字采样噪声导致的"同色微差"波动(相邻红字呈现不同红)。
 * null 位(继承整行色)原样保留。
 */
export function quantizeInkColors(charInks, tol = 60) {
    const tol2 = tol * tol;
    const clusters = [];   // {sr, sg, sb, n}
    const assign = charInks.map((c) => {
        const rgb = parseRgb(c || '');
        if (!rgb) return -1;
        for (let i = 0; i < clusters.length; i++) {
            const cl = clusters[i];
            if (rgbDist2(rgb, {r: cl.sr / cl.n, g: cl.sg / cl.n, b: cl.sb / cl.n}) <= tol2) {
                cl.sr += rgb.r;
                cl.sg += rgb.g;
                cl.sb += rgb.b;
                cl.n++;
                return i;
            }
        }
        clusters.push({sr: rgb.r, sg: rgb.g, sb: rgb.b, n: 1});
        return clusters.length - 1;
    });
    const means = clusters.map((cl) => `rgb(${Math.round(cl.sr / cl.n)}, ${Math.round(cl.sg / cl.n)}, ${Math.round(cl.sb / cl.n)})`);
    return charInks.map((c, i) => (assign[i] >= 0 ? means[assign[i]] : null));
}

/**
 * 译文颜色保真门槛。沿用原文字色采样的 2.5 下限，避免误杀白底绿字、
 * 黑底蓝字等明显彩色文字；更低对比度仍回退背景对比色。
 */
const TRANSLATED_INK_MIN_CONTRAST = 2.5;
/** 以下四个常量只用于没有行调色板的采样结果（整行采样路径）的共识判定。 */
const TRANSLATED_COLOR_DOMINANCE = 0.75;
const TRANSLATED_COLOR_COVERAGE = 0.6;
const TRANSLATED_NEUTRAL_DOMINANCE = 0.6;
const TRANSLATED_NEUTRAL_COVERAGE = 0.45;
const TRANSLATED_LINE_COLOR_CONFIDENCE = 0.8;
/** 有行调色板（去彩边路径）：彩色主体色的最低字符占比。输入已是去彩边后的干净色，
 *  不再需要"彩色须 75% 共识"的防噪门槛，但彩色仍须占明显多数。 */
const TRANSLATED_PALETTE_COLOR_SHARE = 0.45;
/** 有行调色板：多色行里的中性色达到这个字符占比即取它作正文色，不取占少数的彩色。 */
const TRANSLATED_PALETTE_NEUTRAL_SHARE = 0.2;

export function isNeutralRgb(rgb) {
    return !!rgb && Math.max(rgb.r, rgb.g, rgb.b) - Math.min(rgb.r, rgb.g, rgb.b) <= 24;
}

/**
 * 从原文字色采样结果中选择译文整行色。
 *
 * 有行调色板（去彩边路径）时按 choosePaletteInk 选；否则沿用逐字符共识判定：
 * - 不把逐字符色段按长度映射到译文；只选一个有足够字符共识的主色。
 * - 黑/白/灰中性色允许较宽松的共识；彩色需覆盖至少 60% 字符且占有效
 *   采样的 75%，避免桌面壁纸、图标和抗锯齿噪声被放大。
 * - 无字符框时，彩色行需通过核心颜色簇可信度校验。
 * - 对可解析的实际绘制背景执行 2.5:1 保真门槛。
 */
export function chooseStableTranslatedInk(sampled, fallbackColor, drawnBgCss = null) {
    const fallback = fallbackColor || '#111';
    if (!sampled || !sampled.ink) return fallback;
    if (Array.isArray(sampled.palette) && sampled.palette.length > 0) {
        return choosePaletteInk(sampled.palette, fallback, drawnBgCss);
    }

    const bgRgb = parseRgb(drawnBgCss || '');
    const readable = (css) => {
        const rgb = parseRgb(css || '');
        return !!rgb && (!bgRgb || wcagContrastRatio(rgb, bgRgb) >= TRANSLATED_INK_MIN_CONTRAST);
    };
    const sampledRgb = parseRgb(sampled.ink);
    const charInks = Array.isArray(sampled.charInks) ? sampled.charInks : null;
    if (!charInks || charInks.length === 0) {
        const stableLineColor = Number.isFinite(sampled.inkConfidence)
            && sampled.inkConfidence >= TRANSLATED_LINE_COLOR_CONFIDENCE;
        return (isNeutralRgb(sampledRgb) || stableLineColor) && readable(sampled.ink)
            ? sampled.ink : fallback;
    }

    const normalized = quantizeInkColors(charInks, INK_DIST_THRESHOLD);
    const counts = new Map();
    let validCount = 0;
    for (const css of normalized) {
        if (!css) continue;
        validCount++;
        counts.set(css, (counts.get(css) || 0) + 1);
    }
    if (validCount === 0) {
        return isNeutralRgb(sampledRgb) && readable(sampled.ink) ? sampled.ink : fallback;
    }

    let dominantColor = null;
    let dominantCount = 0;
    for (const [css, count] of counts) {
        if (count > dominantCount) {
            dominantColor = css;
            dominantCount = count;
        }
    }
    const dominantRgb = parseRgb(dominantColor || '');
    const dominance = dominantCount / validCount;
    const coverage = validCount / charInks.length;
    const neutral = isNeutralRgb(dominantRgb);
    const singleCharStrong = charInks.length === 1 && validCount === 1
        && Number.isFinite(sampled.inkConfidence)
        && sampled.inkConfidence >= TRANSLATED_LINE_COLOR_CONFIDENCE;
    const enoughSupport = neutral
        ? dominance >= TRANSLATED_NEUTRAL_DOMINANCE && coverage >= TRANSLATED_NEUTRAL_COVERAGE
        : singleCharStrong || (validCount >= 2
            && dominance >= TRANSLATED_COLOR_DOMINANCE
            && coverage >= TRANSLATED_COLOR_COVERAGE);
    if (enoughSupport && readable(dominantColor)) return dominantColor;

    // 行级结果若稳定落在中性色，可吸收逐字符框中的少量彩色离群点。
    return isNeutralRgb(sampledRgb) && readable(sampled.ink) ? sampled.ink : fallback;
}

/**
 * 有行调色板时的译文整行色：按归属字符数从调色板里选一个，多色行只选一个。
 *
 * ① 主体色（归属字符最多；数量相近的几个里取对绘制背景最突出的，与估计器裁决行级
 *    字色同一规则）是中性色 → 直接采用，不要求过半——中性灰/白/黑永远是安全的正文色；
 * ② 主体色是彩色且占归属字符的 45% 以上 → 采用；
 * ③ 否则若有占 20% 以上的中性色，取其中最多的那个（正文色），不取占少数的彩色；
 * ④ 否则回退背景对比色。
 * 对绘制背景不可读（对比度 < 2.5）的调色板色不参与。
 *
 * @param {Array<{rgb: string, neutral: boolean, n: number}>} palette 行调色板
 * @param {string} fallback 背景对比色
 * @param {string|null} drawnBgCss 实际绘制在字下的背景色
 * @returns {string}
 */
function choosePaletteInk(palette, fallback, drawnBgCss) {
    const bgRgb = parseRgb(drawnBgCss || '');
    const entries = palette
        .filter((k) => k.n > 0)
        .map((k) => ({...k, parsed: parseRgb(k.rgb)}))
        .filter((k) => k.parsed
            && (!bgRgb || wcagContrastRatio(k.parsed, bgRgb) >= TRANSLATED_INK_MIN_CONTRAST));
    if (entries.length === 0) return fallback;
    const total = entries.reduce((s, k) => s + k.n, 0);
    const top = Math.max(...entries.map((k) => k.n));
    const contrast = (k) => (bgRgb ? wcagContrastRatio(k.parsed, bgRgb) : 0);
    const dominant = entries
        .filter((k) => k.n >= top * PALETTE_NEAR_TIE_RATIO)
        .reduce((best, k) => (contrast(k) > contrast(best) ? k : best));
    const share = (k) => k.n / total;
    if (dominant.neutral || share(dominant) >= TRANSLATED_PALETTE_COLOR_SHARE) return dominant.rgb;
    const neutral = entries
        .filter((k) => k.neutral && share(k) >= TRANSLATED_PALETTE_NEUTRAL_SHARE)
        .sort((a, b) => b.n - a.n)[0];
    return neutral ? neutral.rgb : fallback;
}

// ── 译文模式代码行分段着色(0.23.x)─────────────────────────────

/**
 * 统计逐字符采样的"扎实结构簇"。
 *
 * 对归并后的颜色簇做三道过滤：占比 ≥ INK_CODE_CLUSTER_RATIO_MIN（碎片簇
 * 不计）、对背景 WCAG ≥ INK_MIN_CONTRAST（不可读色不计）、亮度 <
 * INK_CODE_CLUSTER_LUM_MAX（白色文字主体不是结构色——真语法色蓝/紫/橙/黄绿的
 * 亮度均 < 170，而图标行的"扎实簇"全是近白/浅彩：白字主体 #e0e2e3、图标浅彩边 #99e3fe）。
 *
 * @param {Array<string|null>} charInks 逐字符颜色（null 不计入占比分母）
 * @param {{r: number, g: number, b: number}} bgRgb 实际绘制背景
 * @returns {Array<{rgb: {r: number, g: number, b: number}, ratio: number}>}
 */
export function countSolidInkClusters(charInks, bgRgb) {
    if (!Array.isArray(charInks) || charInks.length === 0 || !bgRgb) return [];
    const validTotal = charInks.filter(Boolean).length;
    if (validTotal === 0) return [];
    const normalized = quantizeInkColors(charInks, INK_CHAR_MERGE_DIST);
    const counts = new Map();
    for (const css of normalized) {
        if (!css) continue;
        counts.set(css, (counts.get(css) || 0) + 1);
    }
    const solid = [];
    for (const [css, n] of counts) {
        const rgb = parseRgb(css);
        if (!rgb) continue;
        const ratio = n / validTotal;
        if (ratio < INK_CODE_CLUSTER_RATIO_MIN) continue;
        if (wcagContrastRatio(rgb, bgRgb) < INK_MIN_CONTRAST) continue;
        const lum = 0.2126 * rgb.r + 0.7152 * rgb.g + 0.0722 * rgb.b;
        if (lum >= INK_CODE_CLUSTER_LUM_MAX) continue;
        solid.push({rgb, ratio});
    }
    return solid;
}

/**
 * 判定是否"代码特征行"（译文模式是否启用分段着色）。
 *
 * 主判据：charInks 覆盖率 ≥ INK_CODE_COVERAGE_MIN（文字密集行）且扎实结构
 * 簇数 ∈ [INK_CODE_CLUSTERS_MIN, INK_CODE_CLUSTERS_MAX]——下限排除整行
 * 单色（无分段意义，走整行快路径），上限排除图标彩边/照片纹理的杂色花斑。
 * corpus 验证：coding 正文 0 漏检；discord / x com / 桌面图标的白底彩边
 * 误判全部排除；commit 文件状态色、google 关键词高亮等真结构色保留。
 *
 * @param {{charInks: Array<string|null>|null}} sampled sampleOriginalInkColors 的结果
 * @param {string} drawnBgCss 实际绘制背景（结构簇对比度的校验基准）
 * @returns {boolean}
 */
export function isCodeLikeInkLayout(sampled, drawnBgCss) {
    if (!sampled || !Array.isArray(sampled.charInks) || sampled.charInks.length === 0) return false;
    const bgRgb = parseRgb(drawnBgCss || '');
    if (!bgRgb) return false;
    const valid = sampled.charInks.filter(Boolean).length;
    if (valid / sampled.charInks.length < INK_CODE_COVERAGE_MIN) return false;
    const solid = countSolidInkClusters(sampled.charInks, bgRgb);
    return solid.length >= INK_CODE_CLUSTERS_MIN && solid.length <= INK_CODE_CLUSTERS_MAX;
}

/**
 * 合并分段结果中的碎片段。
 *
 * 颜色距离区分不了"采样噪声变体"和"真语法色"（corpus 实测两者分布重叠：
 * 注释行噪声变体簇间距离 ≈ 98，语法色区分距离 ≈ 110），但 run 持续性可以
 * ——噪声是 1-2 字符的孤立短段，语法色是连续长段。占比 <
 * INK_FRAGMENT_RATIO_MAX 的短段并入色距 ≤ INK_FRAGMENT_MERGE_DIST 的相邻
 * 长段；与两邻段都超过色距的短段保留（可能是真语法色，如行尾独立彩色标点）。
 *
 * @param {Array<{text: string, color: string}>} segments buildInkSegments 的输出
 * @returns {Array<{text: string, color: string}>|null} 合并后的分段
 */
export function mergeTranslatedInkFragments(segments) {
    if (!Array.isArray(segments) || segments.length === 0) return null;
    if (segments.length === 1) return segments;
    const segs = segments.map((s) => ({text: s.text, color: s.color, rgb: parseRgb(s.color)}));
    for (;;) {
        if (segs.length <= 1) break;
        const totalLen = segs.reduce((n, s) => n + s.text.length, 0);
        let minIdx = -1;
        let minLen = Infinity;
        segs.forEach((s, i) => {
            if (s.text.length < minLen) {
                minLen = s.text.length;
                minIdx = i;
            }
        });
        if (segs[minIdx].text.length / totalLen >= INK_FRAGMENT_RATIO_MAX) break;
        const left = segs[minIdx - 1];
        const right = segs[minIdx + 1];
        const dL = left ? rgbDist2(segs[minIdx].rgb, left.rgb) : Infinity;
        const dR = right ? rgbDist2(segs[minIdx].rgb, right.rgb) : Infinity;
        if (Math.min(dL, dR) > INK_FRAGMENT_MERGE_DIST * INK_FRAGMENT_MERGE_DIST) break;
        if (dL <= dR) {
            left.text += segs[minIdx].text;
            segs.splice(minIdx, 1);
        } else {
            right.text = segs[minIdx].text + right.text;
            segs.splice(minIdx, 1);
        }
    }
    return segs.map(({text, color}) => ({text, color}));
}

/**
 * 译文模式分段着色的组合入口：null 填充 → 词对齐 → 色系归并 → 比例映射 → 碎片合并。
 *
 * null 位必须先填充：继承整行色的字符若留到归并之后，"相近但不相等"的颜色过不了
 * run 合并的 30 容差，是分段碎片化的主要来源。
 */
export function buildTranslatedInkSegments(line, displayText, fallbackColor) {
    const sampled = line.inkSampled;
    if (!sampled || !Array.isArray(sampled.charInks) || sampled.charInks.length === 0) return null;
    const filled = sampled.charInks.map((c) => c || sampled.ink);
    const wordAligned = alignInkColorsToWords(line.srcText || '', filled);
    const premerged = quantizeInkColors(wordAligned, INK_CHAR_MERGE_DIST);
    const raw = buildInkSegments((line.srcText || '').length, displayText, premerged, fallbackColor);
    return raw ? mergeTranslatedInkFragments(raw) : null;
}

/**
 * 把逐字符颜色按"词单元"对齐：同一词内的字符统一为词内主色。
 *
 * 词单元切分（正则级，无语义分词）：连续字母/数字/下划线为一个词
 * （camelCase / snake_case 不拆——一个词一个色正是目标观感）；单个非空白
 * 字符（标点/符号）自成单元；CJK 逐字成单元（相邻同色由 run 合并收拢）。
 * 词内主色 = 词内非 null 颜色量化（INK_CHAR_MERGE_DIST）后的最大簇均值。
 *
 * 动机：个别字符的采样偏差让同一词内出现颜色抖动（"chatPrompt" 中段发灰、
 * 译文分段在词中间断开），以词为染色单位后 run 边界天然落在词边界。
 *
 * @param {string} srcText 原文（切词基准）
 * @param {Array<string|null>} charInks 逐字符颜色
 * @returns {Array<string|null>} 词对齐后的逐字符颜色（全 null 词保留 null）
 */
export function alignInkColorsToWords(srcText, charInks) {
    if (!srcText || !Array.isArray(charInks) || charInks.length === 0) return null;
    const out = charInks.slice();
    const n = Math.min(srcText.length, charInks.length);
    const isWordChar = (ch) => /[\w]/.test(ch);
    let i = 0;
    while (i < n) {
        if (/\s/.test(srcText[i])) {
            // 空白不可见，颜色跟随前一个字符，避免把同色词的 run 无谓断开
            out[i] = i > 0 ? out[i - 1] : out[i];
            i++;
            continue;
        }
        let j = i + 1;
        if (isWordChar(srcText[i])) {
            while (j < n && isWordChar(srcText[j])) j++;
        }
        // [i, j) 为一个染色单元（词或单标点）
        const colors = [];
        for (let k = i; k < j; k++) {
            if (out[k]) colors.push(out[k]);
        }
        if (colors.length > 0) {
            const quantized = quantizeInkColors(colors, INK_CHAR_MERGE_DIST);
            const counts = new Map();
            for (const css of quantized) {
                counts.set(css, (counts.get(css) || 0) + 1);
            }
            let best = null;
            let bestN = 0;
            for (const [css, cnt] of counts) {
                if (cnt > bestN) {
                    best = css;
                    bestN = cnt;
                }
            }
            for (let k = i; k < j; k++) out[k] = best;
        }
        i = j;
    }
    return out;
}

/** 相邻字色合并阈值:RGB 欧氏距离低于此值视为同色(采样噪声容差)。 */
const INK_SEGMENT_MERGE_DIST = 30;

/**
 * 把逐字符字色映射为显示文本的颜色分段（当前生产路径仅供原文模式使用）。
 *
 * 当显示文本长度与原文不同，按长度比例映射：原文 run [a, b) →
 * 显示文本 [a/srcLen·dstLen, b/srcLen·dstLen)。译文模式不调用本函数，避免
 * 无语义依据的跨语言颜色映射。相邻字符颜色相近(采样噪声内)
 * 先合并为同色 run;全行同色返回 null(调用方走整行 fillText 快路径)。
 * 分段首尾强制对齐 [0, dstLen],保证覆盖无缺口。
 *
 * @param {number} srcLen - 原文字符数(分段映射的基准长度)
 * @param {string} displayText - 实际要绘制的文本(译文或截断后的显示文本)
 * @param {Array<string|null>|null} charInks - 逐字符颜色(null = 继承整行字色)
 * @param {string} fallbackColor - 整行字色
 * @returns {Array<{text: string, color: string}>|null} null = 无需分段
 */
export function buildInkSegments(srcLen, displayText, charInks, fallbackColor) {
    if (!displayText || !srcLen || !Array.isArray(charInks) || charInks.length === 0
        || !fallbackColor) {
        return null;
    }
    const colorOf = (i) => charInks[i] || fallbackColor;

    // 1. 相邻同色合并为 run(锚点取 run 首字符颜色,防采样噪声漂移)
    const runs = [];
    let runStart = 0;
    let runColor = parseRgb(colorOf(0));
    for (let i = 1; i < charInks.length; i++) {
        const c = parseRgb(colorOf(i));
        if (rgbDist2(c, runColor) > INK_SEGMENT_MERGE_DIST * INK_SEGMENT_MERGE_DIST) {
            runs.push({
                start: runStart,
                end: i,
                color: runColor
                    ? `rgb(${runColor.r}, ${runColor.g}, ${runColor.b})` : fallbackColor,
            });
            runStart = i;
            runColor = c;
        }
    }
    runs.push({
        start: runStart,
        end: charInks.length,
        color: runColor
            ? `rgb(${runColor.r}, ${runColor.g}, ${runColor.b})` : fallbackColor,
    });
    if (runs.length <= 1) return null;

    // 2. 原文 run → 译文区间(比例映射,首尾钳位,顺序推进保证无缺口)
    const dstLen = displayText.length;
    const segments = [];
    let prevEnd = 0;
    for (let i = 0; i < runs.length; i++) {
        const run = runs[i];
        const end = i === runs.length - 1
            ? dstLen
            : Math.min(dstLen, Math.max(prevEnd, Math.round((run.end / srcLen) * dstLen)));
        if (end > prevEnd) {
            segments.push({text: displayText.slice(prevEnd, end), color: run.color});
            prevEnd = end;
        }
    }
    return segments.length > 0 ? segments : null;
}

// ── 「模糊背景」档：中性字色与对比度保证（0.29.4）──────────────────────
//
// 旧逻辑按原始平均色 + 亮度阈值 128 二选一（#111 / #f5f5f5）。模糊底不能这么选：
// 模糊会把高对比原文的能量摊成灰云，中间调的底则浅深两边都不够对比，固定色会掉到
// 4.5 以下。这里改为按**实际画上去的底**的明暗分布选色并校验对比度。

/** 中性字色须达到的最低 WCAG 对比度（AA 正文档）。 */
export const NEUTRAL_INK_MIN_CONTRAST = 4.5;
/** 浅字/深字候选，按视觉柔和度排序：先用柔和色，对比度不足再升到纯白/纯黑。 */
const NEUTRAL_LIGHT_INKS = ['#f5f5f5', '#ffffff'];
const NEUTRAL_DARK_INKS = ['#111111', '#000000'];
/** 底的 WCAG 相对亮度中点高于此值优先深字（#ffffff 与 #000000 在该亮度下对比度相等）。 */
const NEUTRAL_DARK_ABOVE_LUM = 0.179;
/** 底明暗分布取稳健分位（低端 2% / 高端 98%）：单个高光或图标边缘像素不该左右字色。 */
const PATCH_TAIL_RATIO = 0.02;
/** 底提亮/压暗层的步长与上限：只在两组候选都不够对比时使用，取达到可读的最小强度。 */
const SCRIM_ALPHA_STEP = 0.02;
const SCRIM_ALPHA_MAX = 0.6;

/**
 * 量一块已合成的底的明暗分布。
 *
 * 先按 8-bit 亮度建直方图定位低端 / 高端分位所在的 bin，再只在这两个 bin 内逐像素算
 * WCAG 相对亮度：低端 bin 取最暗像素、高端 bin 取最亮像素（供后续按最坏处校验与模拟
 * 提亮/压暗）。比低端分位更暗、比高端分位更亮的像素各不超过 2%，视为离群不计——
 * 否则单个高光或图标边缘像素就能左右字色或触发不必要的压暗。
 *
 * @param {Uint8ClampedArray|number[]} rgba - RGBA8 像素
 * @param {number} [count] - 像素数，缺省按 rgba 长度推算
 * @returns {{minLum: number, maxLum: number, minRgb: {r: number, g: number, b: number}, maxRgb: {r: number, g: number, b: number}}|null}
 *   空输入返回 null
 */
export function measurePatchTone(rgba, count = (rgba ? rgba.length >> 2 : 0)) {
    if (!rgba || !(count > 0)) return null;
    const bins = new Uint8Array(count);
    const hist = new Uint32Array(256);
    for (let i = 0; i < count; i++) {
        const o = i << 2;
        const y = 0.2126 * rgba[o] + 0.7152 * rgba[o + 1] + 0.0722 * rgba[o + 2];
        const bin = y < 255 ? y | 0 : 255;
        bins[i] = bin;
        hist[bin]++;
    }
    // 分位所在 bin：累计像素数首次超过 q·count 的那一格（q=0 即最小非空格）
    const binAt = (q) => {
        const target = q * count;
        let acc = 0;
        for (let b = 0; b < 256; b++) {
            acc += hist[b];
            if (acc > target) return b;
        }
        return 255;
    };
    const loBin = binAt(PATCH_TAIL_RATIO);
    const hiBin = binAt(1 - PATCH_TAIL_RATIO);
    let minLum = Infinity, maxLum = -Infinity, minRgb = null, maxRgb = null;
    for (let i = 0; i < count; i++) {
        const bin = bins[i];
        if (bin !== loBin && bin !== hiBin) continue;
        const o = i << 2;
        const rgb = {r: rgba[o], g: rgba[o + 1], b: rgba[o + 2]};
        const lum = relativeLuminance(rgb);
        if (bin === loBin && lum < minLum) {
            minLum = lum;
            minRgb = rgb;
        }
        if (bin === hiBin && lum > maxLum) {
            maxLum = lum;
            maxRgb = rgb;
        }
    }
    return {minLum, maxLum, minRgb, maxRgb};
}

/** 单一颜色作为底时的明暗分布（色块底、回退白板）。 */
export function patchToneFromColor(rgb) {
    const lum = relativeLuminance(rgb);
    return {minLum: lum, maxLum: lum, minRgb: rgb, maxRgb: rgb};
}

/**
 * 把一个颜色朝纯黑（k=0）或纯白（k=255）按 alpha 混合，返回混合后的颜色。
 * 画布的半透明合成发生在 sRGB 8-bit 空间（out = src·a + dst·(1−a)）， scrim 强度按同一模型模拟。
 */
function blendToward(rgb, k, alpha) {
    return {
        r: rgb.r + (k - rgb.r) * alpha,
        g: rgb.g + (k - rgb.g) * alpha,
        b: rgb.b + (k - rgb.b) * alpha,
    };
}

/**
 * 给底加一层提亮/压暗，使最坏像素对指定字色达到可读对比度的最小强度。
 * @returns {{alpha: number, css: string}|null} 上限内达不到返回 null
 */
function scrimForContrast(inkRgb, worstRgb, lighten) {
    const k = lighten ? 255 : 0;
    for (let step = 1; step * SCRIM_ALPHA_STEP <= SCRIM_ALPHA_MAX + 1e-9; step++) {
        const alpha = step * SCRIM_ALPHA_STEP;
        if (wcagContrastRatio(inkRgb, blendToward(worstRgb, k, alpha)) >= NEUTRAL_INK_MIN_CONTRAST) {
            return {alpha, css: `rgba(${k}, ${k}, ${k}, ${alpha.toFixed(2)})`};
        }
    }
    return null;
}

/**
 * 按底的明暗分布选中性字色（「模糊背景」档的译文用色）。
 *
 * - 极性：底亮度中点偏亮选深字，否则浅字；
 * - 校验：浅字按底最亮处、深字按底最暗处算 WCAG 对比度，优先 `#f5f5f5` / `#111111`，
 *   不足换本侧最强候选（纯白/纯黑），再不足才试另一侧；
 * - 兜底：两侧都不够（底明暗跨度大或落在中间调）时，取提亮/压暗强度更小的一侧并
 *   返回 scrim，由调用方在画字之前盖在底上。
 *
 * @param {{minLum: number, maxLum: number, minRgb: object, maxRgb: object}|null} tone - measurePatchTone 的结果
 * @returns {{ink: string, contrast: number, scrim: string|null}} scrim 为 null 表示底无需处理
 */
export function chooseNeutralInk(tone) {
    const patch = tone || patchToneFromColor({r: 255, g: 255, b: 255});
    const preferDark = (patch.minLum + patch.maxLum) / 2 > NEUTRAL_DARK_ABOVE_LUM;
    const worstOf = (dark) => (dark ? patch.minRgb : patch.maxRgb);
    for (const dark of (preferDark ? [true, false] : [false, true])) {
        for (const ink of (dark ? NEUTRAL_DARK_INKS : NEUTRAL_LIGHT_INKS)) {
            const contrast = wcagContrastRatio(parseRgb(ink), worstOf(dark));
            if (contrast >= NEUTRAL_INK_MIN_CONTRAST) return {ink, contrast, scrim: null};
        }
    }
    const strongestDark = NEUTRAL_DARK_INKS[NEUTRAL_DARK_INKS.length - 1];
    const strongestLight = NEUTRAL_LIGHT_INKS[NEUTRAL_LIGHT_INKS.length - 1];
    const darkScrim = scrimForContrast(parseRgb(strongestDark), patch.minRgb, true);
    const lightScrim = scrimForContrast(parseRgb(strongestLight), patch.maxRgb, false);
    // 取干预更小的一侧；同强度按极性偏好
    const useDark = darkScrim && (!lightScrim || darkScrim.alpha <= lightScrim.alpha);
    const scrim = useDark ? darkScrim : lightScrim;
    const ink = useDark ? strongestDark : strongestLight;
    if (!scrim) {
        // 防御分支：对合法 RGB 输入，上限内的提亮/压暗总能把最坏处拉回可读，正常走不到这里
        return {ink: preferDark ? strongestDark : strongestLight, contrast: 0, scrim: null};
    }
    const lifted = blendToward(useDark ? patch.minRgb : patch.maxRgb, useDark ? 255 : 0, scrim.alpha);
    return {ink, contrast: wcagContrastRatio(parseRgb(ink), lifted), scrim: scrim.css};
}

// ── 配色样式：配置值 → 图层样式（0.29.4）──────────────────────────────

/** 「翻译图层颜色渲染」配置值：`blurNeutral`（默认）| `sampled`。 */
export function normalizeTranslateOverlayStyle(value) {
    return value === 'sampled' ? 'sampled' : 'blurNeutral';
}

/**
 * 配置值 → 图层配色样式，是两者换算的唯一入口。
 * 界面上是一个下拉，内部拆成「背景策略 × 字色模式」两个维度：
 * - 模糊背景：高斯模糊底 + 中性字色（按实际合成后的底自动选浅/深）；
 * - 算法增强识别颜色：平均色底 + 采样原色（背景策略可在 OCR 面板临时切换）。
 * 缺省与未识别值一律落安全默认。
 * @returns {{inkMode: 'neutral'|'sampled', bgStrategy: 'blur'|'average'}}
 */
export function resolveOverlayStyle(value) {
    return normalizeTranslateOverlayStyle(value) === 'sampled'
        ? {inkMode: 'sampled', bgStrategy: 'average'}
        : {inkMode: 'neutral', bgStrategy: 'blur'};
}
