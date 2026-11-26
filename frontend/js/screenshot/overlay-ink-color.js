//! OCR/翻译嵌图配色（0.29.4 自 annotation-engine.js 抽出）：背景色与字色的像素采样、
//! 译文选色策略，以及「模糊背景」档的中性字色选择。
//!
//! 全部是纯函数：只吃 `{data, width, height}` 像素与几何矩形，不触碰 DOM / canvas /
//! 模块状态，可在 Node 里裸导入做单测（见 ss-ink-color.test.mjs）。绘制留在
//! annotation-engine.js（drawOverlay / drawBlurredBackground）。
//!
//! 坐标均为裁剪区物理像素，与 OcrLine.rect 同坐标系。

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

/**
 * 计算 sRGB 相对亮度(0-255 范围,近似 ITU-R BT.709)。
 * 用于:1) 背景采样时判断"字色暗像素"  2) 决定字色深浅。
 */
export function luminance(r, g, b) {
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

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

// ── 原文字色采样(0.23.x)─────────────────────────────

/** 与背景基准的 RGB 距离(欧氏,0-441)超过此值视为文字像素。 */
const INK_DIST_THRESHOLD = 60;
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
const INK_MIN_CONTRAST = 2.5;
/** 框外背景像素低于此数时退回整行中位数簇单基准(字符框几乎铺满整行的极端密度)。 */
const INK_BG_PIXEL_MIN = 30;
/** 背景色簇上限:行内同时存在的背景色(徽章内底+外围底等)通常 ≤ 2-3 种。 */
const INK_BG_CLUSTER_MAX = 4;

// ── 译文模式代码行分段着色(0.23.x)─────────────────────────────

/** charInks 覆盖率下限：低于此视为非文字密集行(图标/壁纸行的 charInks 大量为 null)。 */
const INK_CODE_COVERAGE_MIN = 0.7;
/** 结构簇占比下限：低于此的簇是采样碎片，不计入结构色。 */
const INK_CODE_CLUSTER_RATIO_MIN = 0.15;
/** 结构簇数下限：少于 2 无分段意义(整行同色走 fillText 快路径)。 */
const INK_CODE_CLUSTERS_MIN = 2;
/** 结构簇数上限：更多簇是图标彩边/照片纹理的杂色，分段会涂成花斑。 */
const INK_CODE_CLUSTERS_MAX = 3;
/** 结构簇亮度上限：更亮的簇是白色文字主体/浅彩抗锯齿边，不是结构色；
 *  真语法色(蓝 #5ba2f3 / 紫 #b476ae / 橙 #c07349 / 黄绿 #b97c53)亮度均 < 170。 */
const INK_CODE_CLUSTER_LUM_MAX = 205;
/** 碎片段占比上限：低于此的段视为采样噪声段，并入相邻长段。 */
const INK_FRAGMENT_RATIO_MAX = 0.08;
/** 碎片段并入邻段的最大 RGB 色距：超出视为真语法色保留。 */
const INK_FRAGMENT_MERGE_DIST = 120;

/**
 * WCAG 相对亮度(0.0-1.0)。与 luminance() 的区别:luminance() 是 0-255 线性
 * BT.709 近似(用于阈值判断),此处按 WCAG 公式做 gamma 展开,用于字色可读性校验。
 */
export function relativeLuminance(c) {
    const f = (v) => {
        v /= 255;
        return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4);
    };
    return 0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b);
}

/**
 * WCAG 相对亮度对比度(1.0-21.0)。
 */
export function wcagContrastRatio(rgbA, rgbB) {
    const l1 = relativeLuminance(rgbA);
    const l2 = relativeLuminance(rgbB);
    const [hi, lo] = l1 > l2 ? [l1, l2] : [l2, l1];
    return (hi + 0.05) / (lo + 0.05);
}

/**
 * 从行 rect 内原图像素采样真实字色(嵌字时匹配原文字色)。
 *
 * 背景:pickInkColorByBg 只按背景亮度切黑白,彩色原文(蓝链接/红警告/灰提示)
 * 嵌字后会失真。本函数从像素估计真实字色:
 *
 * 1. 背景基准 = rect 内亮度中位数簇(±INK_BG_CLUSTER_LUM)均值——文字像素
 *    占行框比例低,中位数天然落在背景上;
 * 2. 文字候选 = 与基准 RGB 距离 > INK_DIST_THRESHOLD 的像素;
 * 3. 候选字色 = 候选中距离最远的前 INK_CORE_RATIO(字形核心)均值,
 *    避免抗锯齿半混色边缘把颜色洗淡;
 * 4. 兜底:候选过少/过多,或与实际绘制背景对比度 < INK_MIN_CONTRAST → null,
 *    调用方回退黑白字色。
 *
 * 字色识别只依赖原图像素(自估背景),不信任 drawnBgCss——solid 策略的白色
 * 会把深色底整片误判成"字"。drawnBgCss 仅用于对比度校验(字实际画在什么上);
 * blur 策略无绘制背景色,传 null,此时用背景基准代替。
 *
 * charRects(逐字符框,PP-OCR char_boxes 聚合)把文字候选池收紧到字形内部:
 * 背景基准仍取整行 rect(行框内背景占多数,中位数稳),但候选像素只从字符框
 * 里找——行内非文字干扰(下划线/图标/底纹)被几何排除。字符框全部越界时
 * 回退整行采样。WinRT 等无 char_boxes 的路径不传,维持整行行为。
 *
 * @param {{data: Uint8ClampedArray, width: number, height: number}|null} imageData - 裁剪区像素
 * @param {{x: number, y: number, w: number, h: number}} rect - 行包围盒(物理像素)
 * @param {string|null} drawnBgCss - 实际绘制在字下的背景色
 * @param {Array<{x: number, y: number, w: number, h: number}>|null} [charRects] - 逐字符框并集
 * @returns {string|null} 'rgb(r, g, b)';null = 采不到/不可信
 */
export function sampleOriginalInkColorFromPixels(imageData, rect, drawnBgCss, charRects) {
    const s = sampleOriginalInkColorsFromPixels(imageData, rect, drawnBgCss, charRects);
    return s ? s.ink : null;
}

/**
 * 逐字符颜色采样下限:字符框内文字候选像素少于此数(细窄字符/标点)不单独立色,
 * 继承整行字色。
 */
const INK_CHAR_MIN_CANDIDATES = 3;

/** 单背景基准:亮度中位数簇(±INK_BG_CLUSTER_LUM)均值(无字符框几何时的原有逻辑)。 */
function medianClusterBg(pixels) {
    const lums = pixels.map((p) => p.l);
    lums.sort((a, b) => a - b);
    const medLum = lums[Math.floor(lums.length / 2)];
    let r = 0, g = 0, b = 0, n = 0;
    for (const p of pixels) {
        if (Math.abs(p.l - medLum) <= INK_BG_CLUSTER_LUM) {
            r += p.r;
            g += p.g;
            b += p.b;
            n++;
        }
    }
    return n === 0 ? null : {r: r / n, g: g / n, b: b / n};
}

/** 贪心颜色聚类:像素并入距离 ≤ tol 的最近簇(增量均值),返回原始簇(未按大小排序)。 */
function greedyColorClusters(pixels, tol) {
    const tol2 = tol * tol;
    const clusters = [];
    for (const p of pixels) {
        let best = null;
        for (const cl of clusters) {
            const d2 = (p.r - cl.sr / cl.n) ** 2 + (p.g - cl.sg / cl.n) ** 2 + (p.b - cl.sb / cl.n) ** 2;
            if (d2 <= tol2 && (!best || d2 < best.d2)) best = {cl, d2};
        }
        if (best) {
            best.cl.sr += p.r;
            best.cl.sg += p.g;
            best.cl.sb += p.b;
            best.cl.n++;
        } else {
            clusters.push({sr: p.r, sg: p.g, sb: p.b, n: 1});
        }
    }
    return clusters;
}

/** 背景多色聚类:贪心聚类后按像素数取前 maxK 簇(带 n 供"框内外占比"判别)。 */
function clusterBgColors(pixels, tol, maxK) {
    return greedyColorClusters(pixels, tol)
        .sort((a, b) => b.n - a.n)
        .slice(0, maxK)
        .map((cl) => ({r: cl.sr / cl.n, g: cl.sg / cl.n, b: cl.sb / cl.n, n: cl.n}));
}

/**
 * 行级 + 逐字符字色采样(sampleOriginalInkColorFromPixels 的完整版)。
 *
 * 算法同上,额外地:charRects 收紧路径下,文字候选按所属字符框分桶,
 * 每桶独立求均值与对比度校验 → charInks[i](null = 该字符无足够候选,
 * 继承整行字色)。charInks 与 charRects/srcText 字符一一对应,
 * 供混合色行(如"红色警告:普通文本")分段着色。
 *
 * @returns {{ink: string|null, charInks: Array<string|null>|null, inkConfidence: number}|null}
 *   charInks 为 null 表示非字符框收紧路径(整行采样,无逐字符信息)；
 *   inkConfidence 是字形核心最大颜色簇占比(0-1)。
 */
export function sampleOriginalInkColorsFromPixels(imageData, rect, drawnBgCss, charRects) {
    if (!imageData || !imageData.data) return null;
    const {data, width: iw, height: ih} = imageData;

    const clampRect = (r) => ({
        x0: Math.max(0, Math.floor(r.x)),
        y0: Math.max(0, Math.floor(r.y)),
        x1: Math.min(iw - 1, Math.ceil(r.x + r.w) - 1),
        y1: Math.min(ih - 1, Math.ceil(r.y + r.h) - 1),
    });
    const collect = (b) => {
        const pxs = [];
        for (let py = b.y0; py <= b.y1; py++) {
            const rowBase = py * iw;
            for (let px = b.x0; px <= b.x1; px++) {
                const idx = (rowBase + px) * 4;
                const p = {r: data[idx], g: data[idx + 1], b: data[idx + 2]};
                p.l = luminance(p.r, p.g, p.b);
                p.key = rowBase + px;
                pxs.push(p);
            }
        }
        return pxs;
    };

    // Pass 1:行内全部像素(背景基准) + 字符框内像素(文字候选池,带所属字符索引)
    const lineBox = clampRect(rect);
    if (lineBox.x1 < lineBox.x0 || lineBox.y1 < lineBox.y0) return null;
    const linePixels = collect(lineBox);
    if (linePixels.length === 0) return null;

    const clampedChars = [];
    if (Array.isArray(charRects)) {
        for (const cr of charRects) {
            if (!cr || !(cr.w > 0) || !(cr.h > 0)) continue;
            const b = clampRect(cr);
            if (b.x1 < b.x0 || b.y1 < b.y0) continue;
            clampedChars.push(b);
        }
    }
    let inkPixels = linePixels;
    if (clampedChars.length > 0) {
        inkPixels = [];
        clampedChars.forEach((b, ci) => {
            for (const p of collect(b)) {
                p.ci = ci;
                inkPixels.push(p);
            }
        });
        // 字符框全部越界/无效 → 回退整行采样
        if (inkPixels.length === 0) inkPixels = linePixels;
    }
    const charConstrained = inkPixels !== linePixels;

    // Pass 2 背景基准:字符框收紧时,用"框外像素"(字间隙/行内空白,保证是背景)
    // 聚出最多 INK_BG_CLUSTER_MAX 个背景色——行内可能同时有两种背景(如徽章内
    // 绿底 + 外围黄底,亮度接近),单一中位数基准会偏向占比大的一方,把少数背景
    // 误判成文字(绿底黑字嵌在黄底上 → 字色采成绿黑混合)。文字候选须与所有
    // 背景簇都足够远。框外像素过少(字符框铺满整行)退回整行中位数簇单基准。
    const thr2 = INK_DIST_THRESHOLD * INK_DIST_THRESHOLD;
    let refBgs = null;
    let refBg = null;
    if (charConstrained) {
        const boxKeys = new Set(inkPixels.map((p) => p.key));
        const bgPixels = linePixels.filter((p) => !boxKeys.has(p.key));
        if (bgPixels.length >= INK_BG_PIXEL_MIN) {
            const clusters = clusterBgColors(bgPixels, INK_DIST_THRESHOLD, INK_BG_CLUSTER_MAX);
            // 最大簇无条件保留为主背景:字符框铺满行时,主背景在框内(字间隙)
            // 天然多于框外,不能用内外占比否决——否则主背景被踢出背景模型,
            // 整行字色会采成背景色(画在原底上=隐形)。
            // 次要簇:框内出现多于框外 → 是文字色(同色装饰/火花) → 不作背景。
            refBgs = clusters.filter((c, i) => {
                if (i === 0) return true;
                let inCount = 0;
                for (const p of inkPixels) {
                    if ((p.r - c.r) ** 2 + (p.g - c.g) ** 2 + (p.b - c.b) ** 2 <= thr2) inCount++;
                }
                return inCount < c.n;
            });
            if (refBgs.length === 0) refBgs = null;
        }
    }
    if (!refBgs) {
        refBg = medianClusterBg(linePixels);
    }
    if (!refBg && !refBgs) return null;

    // Pass 2 文字候选:只从候选池里找,与(所有)背景基准距离超阈值
    const candidates = [];
    for (const p of inkPixels) {
        let d2;
        if (refBgs) {
            d2 = Infinity;
            for (const c of refBgs) {
                const d = (p.r - c.r) ** 2 + (p.g - c.g) ** 2 + (p.b - c.b) ** 2;
                if (d < d2) d2 = d;
            }
        } else {
            d2 = (p.r - refBg.r) ** 2 + (p.g - refBg.g) ** 2 + (p.b - refBg.b) ** 2;
        }
        if (d2 > thr2) candidates.push({r: p.r, g: p.g, b: p.b, d2, ci: p.ci});
    }
    if (candidates.length < Math.max(INK_MIN_CANDIDATES, inkPixels.length * INK_MIN_CANDIDATE_RATIO)) {
        return null;
    }
    // 占比上限只约束"候选池=整行"的路径——字符框内墨水占比天然偏高,不适用
    if (!charConstrained && candidates.length > linePixels.length * INK_MAX_CANDIDATE_RATIO) {
        return null;
    }

    // 字形核心:距离最远的前 N%。核心内部再按颜色聚类，使用最大簇均值作为
    // 行级字色，并记录最大簇占比作为可信度。真实字形通常在核心区高度同色；
    // 壁纸/图标噪声往往会分散到多个颜色簇。
    candidates.sort((a, b) => b.d2 - a.d2);
    const coreN = Math.max(1, Math.ceil(candidates.length * INK_CORE_RATIO));
    const coreClusters = greedyColorClusters(candidates.slice(0, coreN), INK_DIST_THRESHOLD)
        .sort((a, b) => b.n - a.n);
    const dominantCore = coreClusters[0];
    const inkConfidence = dominantCore.n / coreN;
    const ink = {
        r: Math.round(dominantCore.sr / dominantCore.n),
        g: Math.round(dominantCore.sg / dominantCore.n),
        b: Math.round(dominantCore.sb / dominantCore.n),
    };

    // 对比度兜底:对实际绘制背景(无则对背景基准)校验可读性
    const checkBg = parseRgb(drawnBgCss || '') || refBg || (refBgs && refBgs[0]) || null;
    if (!checkBg || wcagContrastRatio(ink, checkBg) < INK_MIN_CONTRAST) {
        return null;
    }
    const inkCss = `rgb(${ink.r}, ${ink.g}, ${ink.b})`;

    // 逐字符分桶:字符框内候选独立求均值,可读则单独立色
    let charInks = null;
    if (charConstrained) {
        charInks = clampedChars.map(() => null);
        const buckets = clampedChars.map(() => []);
        for (const c of candidates) {
            if (c.ci !== undefined && c.ci < buckets.length) buckets[c.ci].push(c);
        }
        buckets.forEach((bucket, i) => {
            if (bucket.length < INK_CHAR_MIN_CANDIDATES) return;
            // 桶内可能混入穿过字形的装饰线像素,取最大颜色簇的均值而非全桶均值,
            // 避免两色混合出中间色(橙字+绿线 → 橄榄绿)
            const top = greedyColorClusters(bucket, INK_DIST_THRESHOLD)
                .sort((a, b) => b.n - a.n)[0];
            const col = {
                r: Math.round(top.sr / top.n),
                g: Math.round(top.sg / top.n),
                b: Math.round(top.sb / top.n),
            };
            if (wcagContrastRatio(col, checkBg) < INK_MIN_CONTRAST) return;
            charInks[i] = `rgb(${col.r}, ${col.g}, ${col.b})`;
        });
        // 归一化:相近色聚到同一簇均值,消除逐字采样噪声的同色微差波动
        charInks = quantizeInkColors(charInks, INK_DIST_THRESHOLD);
    }

    return {ink: inkCss, charInks, inkConfidence};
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
/** 彩色主色比中性色更容易来自壁纸噪声，因此要求更高的一致性与覆盖率。 */
const TRANSLATED_COLOR_DOMINANCE = 0.75;
const TRANSLATED_COLOR_COVERAGE = 0.6;
const TRANSLATED_NEUTRAL_DOMINANCE = 0.6;
const TRANSLATED_NEUTRAL_COVERAGE = 0.45;
/** 无逐字符框时，整行核心颜色簇至少达到此占比才接受彩色。 */
const TRANSLATED_LINE_COLOR_CONFIDENCE = 0.8;

export function isNeutralRgb(rgb) {
    return !!rgb && Math.max(rgb.r, rgb.g, rgb.b) - Math.min(rgb.r, rgb.g, rgb.b) <= 24;
}

/**
 * 从原文字色采样结果中选择译文整行色。
 *
 * 规则：
 * - 不把逐字符色段按长度映射到译文；只选一个有足够字符共识的主色。
 * - 黑/白/灰中性色允许较宽松的共识；彩色需覆盖至少 60% 字符且占有效
 *   采样的 75%，避免桌面壁纸、图标和抗锯齿噪声被放大。
 * - 无字符框时，彩色行需通过核心颜色簇可信度校验。
 * - 对可解析的实际绘制背景执行 2.5:1 保真门槛。
 */
export function chooseStableTranslatedInk(sampled, fallbackColor, drawnBgCss = null) {
    const fallback = fallbackColor || '#111';
    if (!sampled || !sampled.ink) return fallback;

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

// ── 译文模式代码行分段着色(0.23.x)─────────────────────────────

/**
 * 统计逐字符采样的"扎实结构簇"。
 *
 * 对归并后的颜色簇做三道过滤：占比 ≥ INK_CODE_CLUSTER_RATIO_MIN（碎片簇
 * 不计）、对背景 WCAG ≥ INK_MIN_CONTRAST（不可读色不计）、亮度 <
 * INK_CODE_CLUSTER_LUM_MAX（白色文字主体/浅彩抗锯齿边不是结构色——
 * corpus 实测真语法色蓝/紫/橙/黄绿的亮度均 < 170，而误判行的扎实簇全是
 * 近白/浅彩：白字主体 #e0e2e3、图标浅彩边 #99e3fe）。
 *
 * @param {Array<string|null>} charInks 逐字符颜色（null 不计入占比分母）
 * @param {{r: number, g: number, b: number}} bgRgb 实际绘制背景
 * @returns {Array<{rgb: {r: number, g: number, b: number}, ratio: number}>}
 */
export function countSolidInkClusters(charInks, bgRgb) {
    if (!Array.isArray(charInks) || charInks.length === 0 || !bgRgb) return [];
    const validTotal = charInks.filter(Boolean).length;
    if (validTotal === 0) return [];
    const normalized = quantizeInkColors(charInks, INK_DIST_THRESHOLD);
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
 * 译文模式分段着色的组合入口：null 填充 → 色系归并 → 比例映射 → 碎片合并。
 *
 * null 位必须先填充：采样失败字符回退的行级色与相邻实采色"相近但不相等"，
 * run 合并的 30 容差合不掉，是分段碎片化的主要来源。归并容差沿用
 * INK_DIST_THRESHOLD 不放大——90 会把黄绿关键字和灰青标识符错误合并
 * （两者距离 ≈ 110，与噪声变体距离 ≈ 98 重叠）。
 */
export function buildTranslatedInkSegments(line, displayText, fallbackColor) {
    const sampled = line.inkSampled;
    if (!sampled || !Array.isArray(sampled.charInks) || sampled.charInks.length === 0) return null;
    const filled = sampled.charInks.map((c) => c || sampled.ink);
    const wordAligned = alignInkColorsToWords(line.srcText || '', filled);
    const premerged = quantizeInkColors(wordAligned, INK_DIST_THRESHOLD);
    const raw = buildInkSegments((line.srcText || '').length, displayText, premerged, fallbackColor);
    return raw ? mergeTranslatedInkFragments(raw) : null;
}

/**
 * 把逐字符颜色按"词单元"对齐：同一词内的字符统一为词内主色。
 *
 * 词单元切分（正则级，无语义分词）：连续字母/数字/下划线为一个词
 * （camelCase / snake_case 不拆——一个词一个色正是目标观感）；单个非空白
 * 字符（标点/符号）自成单元；CJK 逐字成单元（相邻同色由 run 合并收拢）。
 * 词内主色 = 词内非 null 颜色量化（INK_DIST_THRESHOLD）后的最大簇均值。
 *
 * 动机：逐字符采样噪声让同一词内出现颜色抖动（"chatPrompt" 中段发灰、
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
            const quantized = quantizeInkColors(colors, INK_DIST_THRESHOLD);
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
