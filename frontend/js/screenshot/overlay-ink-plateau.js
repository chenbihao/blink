//! 实心平台判别（0.29.5）：在一组候选像素里找出"已经被像素印证的字色"。
//!
//! 纯函数，建在 overlay-ink-pixels.js 之上，供 overlay-ink-estimate.js 的去彩边估计调用。
//!
//! 逐通道取极值的前提是"像素落在背景→字色的线段上"。GDI 文字光栅化在浅底深字时不满足：
//! 它的对比度增强把笔画的左右边缘像素推到越过字色(单通道覆盖率可达 1.5 以上)，逐通道取
//! 极值会估得偏暗偏灰(真值 #57606a 的灰字估成 #2d2d2d)。深底浅字方向没有过冲。
//!
//! 过冲下字色其实已经写在像素里：GDI 的横笔画边缘是硬边——整行像素就是精确字色，紧邻的
//! 上下两行直接是背景,没有过渡行;同色文字的所有横笔画共用这个颜色 → 它是候选像素里
//! 最大的紧簇。难点是把它和正常抗锯齿里凑成紧簇的未满混合色(横笔画的整行、灰度抗锯齿
//! 的射线)区分开——那些只能外推。两道判据：
//!
//! 1. 一致(diagonalFraction)：相对真实字色，每个像素要么各通道都未满(正常混合)，要么
//!    各通道都到达或越过(过冲 / 描边 / 投影)。把某个彩边列误当字色时，别的列必然"斜向"
//!    ——有的通道越过它、有的通道明显未满；
//! 2. 硬边横笔画(isInkUnderOvershoot)：紧簇不是逐通道极值(有像素越过它)，且它的成员
//!    构成上下紧邻纯背景的水平连续段。未 hinting 的抗锯齿里横笔画上下总有部分覆盖的
//!    过渡行，竖笔画的列又不构成水平连续段；而"越过"不能作为判据——对很淡的候选色，
//!    相邻更深的未满像素也算越过。
//!
//! 已知边界：字形本身没有横笔画（n、t、l、纯数字），或字符框裁掉了横笔画的那几行时认不出
//! 平台——竖笔画的列不构成水平连续段。这样的单元不保留自身估计，由估计器的行级归簇兜底
//! （见 overlay-ink-estimate.js 的 estimateWithUnits）；整行都认不出时只能外推，字色偏暗。

import {CHANNELS, FLAT_SPAN, dominantClusters} from './overlay-ink-pixels.js';

/** 覆盖率一致带：相对候选字色，各通道覆盖率 ≤ 1 + 带宽视为未满、≥ 1 − 带宽视为到达。 */
const INK_BAND = 0.05;
/** "斜向"像素占比上限：不超过则视候选色与像素一致(容忍压缩噪声之类的零星离群)。 */
const INK_DIAG_FRACTION = 0.15;
/** 候选字色在某通道几乎没有跨度时，像素在该通道的抬升超过此值即与它矛盾。 */
const INK_FLAT_LIFT = 16;
/** 紧簇：候选像素里的颜色簇(聚类半径 / 最少像素数 / 最多考察几个簇，按像素数降序)。 */
const PLATEAU_CLUSTER_TOL = 10;
const PLATEAU_MIN = 3;
const PLATEAU_CANDIDATES = 5;
/** 过冲证据：越过候选色的像素至少这么多(说明候选色不是逐通道极值)。 */
const OVERSHOOT_MIN_PIXELS = 3;
/** "越过"至少要有这个绝对幅度(某通道上像素比候选色又走远这么多级)：字色与背景在某个
 *  通道本来就相近时，几个灰阶的抖动折算成相对覆盖率也是不小的"越过"。 */
const OVERSHOOT_MIN_LIFT = 16;
/** 硬边横笔画：连续段最短长度；这样的成员至少多少个、且至少占候选色成员的这个百分比。 */
const HARD_RUN_MIN = 3;
const HARD_EDGE_MIN = 2;
const HARD_EDGE_PERCENT = 10;
/** 与背景的 RGB 距离不超过此值的像素算"纯背景"。 */
const CLEAR_BG_DIST = 24;

/** 紧簇 rgb 的成员：候选像素里颜色落在它附近(2 × PLATEAU_CLUSTER_TOL)的像素。 */
function nearPixels(data, px, rgb) {
    const radius2 = (2 * PLATEAU_CLUSTER_TOL) ** 2;
    const out = new Set();
    for (let i = 0; i < px.length; i++) {
        const o = px[i] * 4;
        if ((data[o] - rgb.r) ** 2 + (data[o + 1] - rgb.g) ** 2 + (data[o + 2] - rgb.b) ** 2 <= radius2) {
            out.add(px[i]);
        }
    }
    return out;
}

/**
 * 像素相对候选字色 ink 的"斜向"占比：各通道覆盖率中最小值明显未满(< 1 − INK_BAND)且
 * 最大值越过字色(> 1 + INK_BAND)的像素占比。ink 在某通道几乎没有跨度、而像素在该通道
 * 有明显抬升时，同样算斜向。
 */
export function diagonalFraction(data, px, bg, ink) {
    let diagonal = 0;
    for (let i = 0; i < px.length; i++) {
        const o = px[i] * 4;
        let lo = Infinity;
        let hi = -Infinity;
        let skewed = false;
        for (let c = 0; c < 3; c++) {
            const key = CHANNELS[c];
            const span = ink[key] - bg[key];
            const lift = data[o + c] - bg[key];
            if (Math.abs(span) < FLAT_SPAN) {
                if (Math.abs(lift) > INK_FLAT_LIFT) {
                    skewed = true;
                    break;
                }
                continue;       // 没有跨度的通道不参与覆盖率比较
            }
            const a = lift / span;
            if (a < lo) lo = a;
            if (a > hi) hi = a;
        }
        if (skewed || (lo < 1 - INK_BAND && hi > 1 + INK_BAND)) diagonal++;
    }
    return px.length ? diagonal / px.length : 0;
}

/**
 * 候选像素里与全部像素一致的紧簇(实心平台的候选)，按像素数降序。
 * 至少 PLATEAU_MIN 个像素、最多 PLATEAU_CANDIDATES 个；小于下限的簇及其后的都不看。
 * @returns {Array<{rgb: {r: number, g: number, b: number}, n: number}>}
 */
export function consistentClusters(data, px, bg) {
    const out = [];
    for (const cl of dominantClusters(data, px, PLATEAU_CLUSTER_TOL, PLATEAU_CANDIDATES)) {
        if (cl.n < PLATEAU_MIN) break;
        const rgb = {r: cl.r, g: cl.g, b: cl.b};
        if (diagonalFraction(data, px, bg, rgb) <= INK_DIAG_FRACTION) out.push({rgb, n: cl.n});
    }
    return out;
}

/** 像素是否"纯背景"(与背景的 RGB 距离 ≤ CLEAR_BG_DIST)；越界也算(框外不可能是过渡行)。 */
function isClearBackground(data, k, bg, limit) {
    if (k < 0 || k >= limit) return true;
    const o = k * 4;
    return Math.hypot(data[o] - bg.r, data[o + 1] - bg.g, data[o + 2] - bg.b) <= CLEAR_BG_DIST;
}

/**
 * 紧簇 rgb 是不是过冲之下的真实字色。
 *
 * 两个条件：
 * - 有像素越过它(它不是逐通道极值)——说明逐通道极值已经落在过冲的边缘上，必须找平台；
 * - 它的成员构成"硬边横笔画"：水平方向连续 ≥ HARD_RUN_MIN 个成员，且这一段的上下两行
 *   都是纯背景。满足的成员达到一定数量与占比才算数。
 *
 * @param {number} iw 图像宽度(像素行跨距)
 * @param {number} [limit] 像素总数上限(判定上下邻居是否越界)，缺省按 data 推算
 */
function isInkUnderOvershoot(data, iw, px, bg, rgb, limit = data.length >> 2) {
    const member = nearPixels(data, px, rgb);
    let overshoot = 0;
    for (let i = 0; i < px.length; i++) {
        const o = px[i] * 4;
        let lo = Infinity;
        let hi = -Infinity;
        let lifted = false;
        for (let c = 0; c < 3; c++) {
            const key = CHANNELS[c];
            const span = rgb[key] - bg[key];
            if (Math.abs(span) < FLAT_SPAN) continue;
            const a = (data[o + c] - bg[key]) / span;
            if (a < lo) lo = a;
            if (a > hi) hi = a;
            if (Math.sign(span) * (data[o + c] - rgb[key]) >= OVERSHOOT_MIN_LIFT) lifted = true;
        }
        // 各通道都到达或越过候选色、至少一个通道越过(相对幅度与绝对幅度都要够)
        if (lo >= 1 - INK_BAND && hi > 1 + INK_BAND && lifted) overshoot++;
    }
    if (overshoot < OVERSHOOT_MIN_PIXELS || member.size === 0) return false;

    // 水平连续段：按行扫描成员，段长达到 HARD_RUN_MIN 后，统计其中上下两行都是纯背景的成员
    let hardEdge = 0;
    for (const start of member) {
        const y = (start / iw) | 0;
        if (member.has(start - 1)) continue;    // 只从段首起算
        let run = 0;
        let clear = 0;
        for (let k = start; member.has(k); k++) {
            if (((k / iw) | 0) !== y) break;     // 不跨行
            run++;
            if (isClearBackground(data, k - iw, bg, limit) && isClearBackground(data, k + iw, bg, limit)) clear++;
        }
        if (run >= HARD_RUN_MIN) hardEdge += clear;
    }
    return hardEdge >= HARD_EDGE_MIN && hardEdge * 100 >= member.size * HARD_EDGE_PERCENT;
}

/** 颜色 a 是否落在颜色 b 的外侧：各通道都到达或越过 b(没有跨度的通道不参与)。 */
function isAtOrBeyond(a, b, bg) {
    let lo = Infinity;
    for (let c = 0; c < 3; c++) {
        const key = CHANNELS[c];
        const span = b[key] - bg[key];
        if (Math.abs(span) < FLAT_SPAN) continue;
        const alpha = (a[key] - bg[key]) / span;
        if (alpha < lo) lo = alpha;
    }
    return lo < Infinity && lo >= 1 - INK_BAND;
}

/**
 * 一致紧簇里的过冲平台(按像素数降序考察 solids)，没有返回 null。
 *
 * 跳过"更大的一致簇落在它外侧"的候选：那是同一个字的欠覆盖版本——GDI 把横笔画最左一列
 * 的某个通道画得略欠，聚类会把真字色拆成两簇，真字色像素相对欠覆盖的那簇就成了"越过"。
 * 真实的过冲里，越过平台的只是零散的彩边，不成簇；更大的那簇既然没有过冲，外推它即可。
 *
 * @param {{rgb: {r: number, g: number, b: number}, n: number}[]} solids consistentClusters() 的结果
 * @returns {{rgb: {r: number, g: number, b: number}, n: number}|null}
 */
export function findOvershootPlateau(data, iw, px, bg, solids) {
    return solids.find((s, i) => !solids.slice(0, i).some((bigger) => isAtOrBeyond(bigger.rgb, s.rgb, bg))
        && isInkUnderOvershoot(data, iw, px, bg, s.rgb)) || null;
}
