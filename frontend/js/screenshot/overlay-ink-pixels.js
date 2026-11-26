//! 字色估计的像素与颜色底层工具（0.29.5）：RGBA 像素访问、颜色聚类、通道覆盖率。
//!
//! 最底层的纯函数模块：不依赖其它 overlay-* 模块，不触碰 DOM / canvas。
//! overlay-ink-plateau.js（实心平台判别）、overlay-ink-estimate.js（估计器）、
//! overlay-ink-color.js（配色与选色）都建在它之上。
//!
//! 像素以 RGBA8 的像素索引（= 行 × 宽 + 列）访问，颜色一律是 {r, g, b} 对象。

/** 三个通道在颜色对象 {r, g, b} 上的键，下标与 RGBA 像素内的通道偏移一致。 */
export const CHANNELS = ['r', 'g', 'b'];

/** 通道跨度小于此值视为"没有跨度"（字色与背景在该通道几乎相同），该通道不参与覆盖率比较。 */
export const FLAT_SPAN = 8;

// ── 颜色数学 ──────────────────────────────────────────────────────

/**
 * 计算 sRGB 相对亮度(0-255 范围,近似 ITU-R BT.709)。
 * 用于:1) 背景采样时判断"字色暗像素"  2) 决定字色深浅。
 */
export function luminance(r, g, b) {
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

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

/** RGB 欧氏距离平方。 */
export function dist2(a, b) {
    return (a.r - b.r) ** 2 + (a.g - b.g) ** 2 + (a.b - b.b) ** 2;
}

// ── 颜色聚类 ──────────────────────────────────────────────────────

/** 贪心颜色聚类(像素索引版):像素并入与簇均值距离 ≤ tol 的最近簇(增量均值)。
 *  返回原始簇(创建顺序,未按大小排序),簇为 {r, g, b, n}。 */
function greedyClusters(data, px, tol) {
    const tol2 = tol * tol;
    const clusters = [];
    for (let i = 0; i < px.length; i++) {
        const o = px[i] * 4;
        const r = data[o], g = data[o + 1], b = data[o + 2];
        let best = null;
        for (const cl of clusters) {
            const d2 = (r - cl.r) ** 2 + (g - cl.g) ** 2 + (b - cl.b) ** 2;
            if (d2 <= tol2 && (!best || d2 < best.d2)) best = {cl, d2};
        }
        if (best) {
            const cl = best.cl;
            cl.n++;
            cl.r += (r - cl.r) / cl.n;
            cl.g += (g - cl.g) / cl.n;
            cl.b += (b - cl.b) / cl.n;
        } else {
            clusters.push({r, g, b, n: 1});
        }
    }
    return clusters;
}

/** 贪心聚类后按像素数降序取前 maxK 簇(同数保持创建顺序)。 */
export function dominantClusters(data, px, tol, maxK) {
    return greedyClusters(data, px, tol)
        .map((cl) => ({r: cl.r, g: cl.g, b: cl.b, n: cl.n}))
        .sort((a, b) => b.n - a.n)
        .slice(0, maxK);
}

/** 像素与一组颜色中最近者的距离平方。 */
export function distanceToColors(data, k, colors) {
    const o = k * 4;
    const r = data[o], g = data[o + 1], b = data[o + 2];
    let d2 = Infinity;
    for (const c of colors) {
        const d = (r - c.r) ** 2 + (g - c.g) ** 2 + (b - c.b) ** 2;
        if (d < d2) d2 = d;
    }
    return d2;
}

// ── 通道覆盖率模型 ────────────────────────────────────────────────
//
// 字色 ink 叠在背景 bg 上、某通道覆盖率为 a 时，该通道像素值 = bg + a·(ink − bg)。
// 正常抗锯齿 a ∈ [0, 1]；渲染过冲会把边缘像素推到 a > 1（见 overlay-ink-plateau.js）。
// 字色与背景在某通道的跨度 < FLAT_SPAN 时该通道不参与覆盖率判定（除以接近 0 的跨度
// 没有意义）。覆盖率的逐像素计算内联在各用处（估计器的解释度 / 欠覆盖判定、判别模块的
// 一致性检查），不设返回数组的公共函数——逐像素分配临时数组在合并后的像素池上是主要开销。