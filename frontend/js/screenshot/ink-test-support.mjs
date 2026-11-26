//! 字色估计测试的公共工具（0.29.5）：像素夹具、合成次像素抗锯齿渲染器、色差。
//!
//! 被 overlay-ink-synthetic.test.mjs（合成基准）与 overlay-ink-estimate.test.mjs
//! （估计器定向用例）共用；不含测试本身。

/** 构造 RGBA8 图像。fill(x, y) → [r, g, b]。 */
export function makeImage(w, h, fill) {
    const data = new Uint8ClampedArray(w * h * 4);
    for (let y = 0; y < h; y++) {
        for (let x = 0; x < w; x++) {
            const [r, g, b] = fill(x, y);
            const i = (y * w + x) * 4;
            data[i] = r;
            data[i + 1] = g;
            data[i + 2] = b;
            data[i + 3] = 255;
        }
    }
    return {data, width: w, height: h};
}

/** 在图上画实心矩形（"字块"代理：粗笔画的笔画内部，像素是纯字色）。 */
export function fillRect(img, x0, y0, x1, y1, [r, g, b]) {
    for (let y = y0; y <= y1; y++) {
        for (let x = x0; x <= x1; x++) {
            const i = (y * img.width + x) * 4;
            img.data[i] = r;
            img.data[i + 1] = g;
            img.data[i + 2] = b;
        }
    }
}

/** 确定性伪随机数（LCG），同一 seed 序列可复现。 */
export function makeRng(seed) {
    let state = seed >>> 0;
    return () => {
        state = (state * 1664525 + 1013904223) >>> 0;
        return state / 4294967296;
    };
}

/**
 * 合成次像素抗锯齿渲染器（有真值的基准）。
 *
 * 模型用真实语料反推校准：通道 c 的覆盖率 = 笔画与 [x + o_c, x + o_c + 1] 这个 1px 宽
 * 窗口的交长，o_c ∈ {0, 1/3, 2/3}（经典 LCD 三采样，像素内按 R/G/B 三个子像素列），
 * 再过可选的平滑核。像素颜色 = bg + α_c·(ink − bg)，三通道覆盖率各自独立且 ≤ 1。
 *
 * @param {number} W
 * @param {number} H
 * @param {number[]} bg [r, g, b]
 * @param {number[]} ink [r, g, b]
 * @param {Array<{x0: number, w: number, y0: number, h: number}>} glyphs 轴对齐笔画矩形（像素坐标）
 * @param {{kernel?: 'sub'|'box3'|'fir5', gray?: boolean, hint?: boolean}} [opts]
 *   kernel：sub = 裸子像素盒（彩边最重，无滤波）/ box3 = 1px 宽盒（最接近 Windows 实测）/
 *   fir5 = [1,2,3,2,1]/9（重平滑，压力测试）；gray = 三通道取同值（灰度抗锯齿）；
 *   hint = 竖直方向对齐像素行（横笔画满覆盖）
 * @returns {{data: Uint8ClampedArray, width: number, height: number}}
 */
export function renderSubpixelLine(W, H, bg, ink, glyphs, {kernel = 'box3', gray = false, hint = false} = {}) {
    const K = {sub: [1], box3: [1, 1, 1], fir5: [1, 2, 3, 2, 1]}[kernel];
    const kSum = K.reduce((x, y) => x + y, 0);
    const data = new Uint8ClampedArray(W * H * 4);
    const cover = (a0, a1, b0, b1) => Math.max(0, Math.min(a1, b1) - Math.max(a0, b0));
    for (let y = 0; y < H; y++) {
        // u[s]：第 s 个子像素列被笔画覆盖的长度 × 竖直覆盖率（∈ [0, 1]）
        const u = new Float64Array(3 * W);
        for (const g of glyphs) {
            const gy = hint ? {y0: Math.round(g.y0), h: Math.max(1, Math.round(g.h))} : g;
            const vy = cover(y, y + 1, gy.y0, gy.y0 + gy.h);
            if (vy <= 0) continue;
            for (let s = 0; s < 3 * W; s++) {
                // ×3：把交长从"像素长度"归一化到"子像素长度"
                const v = cover(s / 3, (s + 1) / 3, g.x0, g.x0 + g.w) * 3 * vy;
                if (v > u[s]) u[s] = v;
            }
        }
        for (let x = 0; x < W; x++) {
            const i = (y * W + x) * 4;
            for (let c = 0; c < 3; c++) {
                let a;
                if (gray) {
                    a = (u[3 * x] + u[3 * x + 1] + u[3 * x + 2]) / 3;
                } else {
                    const s0 = 3 * x + c;
                    a = K.reduce((sum, tap, k) => {
                        const s = s0 + k - (K.length >> 1);
                        return sum + (s < 0 || s >= 3 * W ? 0 : tap / kSum * u[s]);
                    }, 0);
                }
                a = Math.min(1, Math.max(0, a));
                data[i + c] = bg[c] + a * (ink[c] - bg[c]);
            }
            data[i + 3] = 255;
        }
    }
    return {data, width: W, height: H};
}

/**
 * 构造一行 nChars 个"字符"：每个 = 2 根竖笔画（约 1px 宽、随机亚像素相位）+ 1 根横笔画。
 * 返回笔画矩形与逐字符框（框含行高留白，同 PP-OCR 字符框的形态）。
 */
export function makeGlyphs(rng, nChars, charW, xStart, yStart, glyphH) {
    const glyphs = [];
    const charRects = [];
    for (let i = 0; i < nChars; i++) {
        const cx = xStart + i * charW;
        const w1 = 0.9 + rng() * 0.6, w2 = 0.9 + rng() * 0.6;
        const x0 = cx + 1.2 + rng() * 1.2;
        const x1 = cx + 4.6 + rng() * 1.2;
        glyphs.push({x0, w: w1, y0: yStart + 1, h: glyphH - 2});
        glyphs.push({x0: x1, w: w2, y0: yStart + 1, h: glyphH - 2});
        glyphs.push({x0, w: (x1 + w2) - x0, y0: yStart + 1 + rng() * 0.8, h: 1.0 + rng() * 0.4});
        charRects.push({x: cx, y: yStart, w: charW, h: glyphH + 3});
    }
    return {glyphs, charRects};
}

/** '#rrggbb' → [r, g, b]。 */
export const hexRgb = (h) => [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16));

/** [r, g, b] → '#rrggbb'。 */
export const rgbHex = (c) => '#' + c.map((v) => Math.round(v).toString(16).padStart(2, '0')).join('');

/** 'rgb(r, g, b)' / '#rgb' / '#rrggbb' → [r, g, b]；解析失败返回 null。 */
export function parseCssColor(css) {
    const m = /rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)/.exec(String(css || ''));
    if (m) return [+m[1], +m[2], +m[3]];
    const h = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(String(css || '').trim());
    if (!h) return null;
    const raw = h[1].length === 3 ? h[1].split('').map((c) => c + c).join('') : h[1];
    return [0, 2, 4].map((i) => parseInt(raw.slice(i, i + 2), 16));
}

/** CIELAB ΔE76（< 2.3 人眼不可辨）。 */
export function deltaE76(a, b) {
    const lab = (rgb) => {
        const f = (v) => {
            v /= 255;
            return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
        };
        const [r, g, bl] = rgb.map(f);
        const x = (0.4124 * r + 0.3576 * g + 0.1805 * bl) / 0.95047;
        const y = (0.2126 * r + 0.7152 * g + 0.0722 * bl);
        const z = (0.0193 * r + 0.1192 * g + 0.9505 * bl) / 1.08883;
        const k = (t) => (t > 0.008856 ? Math.cbrt(t) : 7.787 * t + 16 / 116);
        return [116 * k(y) - 16, 500 * (k(x) - k(y)), 200 * (k(y) - k(z))];
    };
    const la = lab(a);
    return Math.hypot(...lab(b).map((v, i) => v - la[i]));
}

/** WCAG 对比度。 */
export function wcag(a, b) {
    const f = (v) => {
        v /= 255;
        return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
    };
    const lum = (c) => 0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2]);
    const x = lum(a), y = lum(b);
    return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}
