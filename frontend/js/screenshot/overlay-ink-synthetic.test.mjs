//! 合成次像素抗锯齿基准（0.29.5）：去彩边字色估计在有真值的渲染模型上的回归门槛。
//!
//! 渲染模型与用例矩阵见 ink-test-support.mjs。对照（整行路径）= 同一模块不传字符框时的
//! 结果——那是 0.23 的"核心簇均值"算法，行为保持不变；两版吃同一批渲染结果。
//!
//! 覆盖：
//! 1. 经典 LCD 模型：译文最终色与行级字色的色差均值 ΔE76 ≤ 3（中性字、彩色字）
//! 2. 竖直对齐 / 裸子像素两种变体不劣于同一门槛
//! 3. 灰度抗锯齿对照不退化：新版均值 ≤ 整行路径
//! 4. 重平滑压力档：新版优于整行路径

import {describe, test} from 'node:test';
import assert from 'node:assert';
import {
    sampleOriginalInkColorsFromPixels, chooseStableTranslatedInk, pickInkColorByBg, isNeutralRgb,
} from './overlay-ink-color.js';
import {
    makeRng, renderSubpixelLine, makeGlyphs, hexRgb, parseCssColor, deltaE76, wcag,
} from './ink-test-support.mjs';

const NEUTRAL_INKS = ['#bcbec4', '#d4d4d4', '#ffffff', '#f5f5f5', '#e7e9ea', '#cccccc', '#b0b0b0',
    '#999999', '#333333', '#111111', '#666666'];
const COLOR_INKS = ['#cf8e6d', '#56a8f5', '#6aab73', '#c77dbb', '#2aacb8', '#b3ae60', '#e60023',
    '#99c3ff', '#f88370', '#1bb99a', '#73aaee', '#d87738'];
const BGS = ['#191a1c', '#000000', '#2b2b2b', '#313131', '#3a3737', '#ffffff', '#f3f3f3', '#fdf3e4', '#22242a'];
/** 每个（底色 × 字色）组合的重复次数：每次随机笔画相位与宽度。 */
const REPS = 4;
const LINE = {W: 60, H: 22, rect: {x: 5, y: 2, w: 47, h: 18}};

/**
 * 跑一档：每个用例返回 {neutral, truth, line, trans, legacyLine, legacyTrans}（后四项为 [r,g,b]）。
 */
function runTier(renderOpts) {
    const rng = makeRng(12345);
    const rows = [];
    for (const bgHex of BGS) {
        for (const inkHex of [...NEUTRAL_INKS, ...COLOR_INKS]) {
            const bg = hexRgb(bgHex), truth = hexRgb(inkHex);
            // 低于产品自身 2.5:1 保真门槛的组合，两条路径都按设计回退，不属目标场景
            if (wcag(bg, truth) < 2.5) continue;
            for (let rep = 0; rep < REPS; rep++) {
                const {glyphs, charRects} = makeGlyphs(rng, 5, 9, 6, 3, 11);
                const img = renderSubpixelLine(LINE.W, LINE.H, bg, truth, glyphs, renderOpts);
                const bgCss = `rgb(${bg.join(', ')})`;
                // 采样返回 null 时生产路径回退背景对比色，色差按回退色计
                const fallback = pickInkColorByBg(bgCss);
                const run = (withRects) => {
                    const s = sampleOriginalInkColorsFromPixels(img, LINE.rect, bgCss, withRects ? charRects : null);
                    return {
                        line: parseCssColor(s ? s.ink : fallback),
                        trans: parseCssColor(s ? chooseStableTranslatedInk(s, fallback, bgCss) : fallback),
                    };
                };
                rows.push({neutral: isNeutralRgb({r: truth[0], g: truth[1], b: truth[2]}), truth, ...run(true),
                    legacyLine: run(false).line, legacyTrans: run(false).trans});
            }
        }
    }
    return rows;
}

/** 某一色差列在指定字色类别上的均值。 */
const meanDelta = (rows, key, neutral) => {
    const es = rows.filter((r) => r.neutral === neutral).map((r) => deltaE76(r[key], r.truth));
    return es.reduce((a, b) => a + b, 0) / es.length;
};

const fmt = (v) => v.toFixed(2);
const TIERS = {
    classic: runTier({kernel: 'box3'}),
    hinted: runTier({kernel: 'box3', hint: true}),
    bare: runTier({kernel: 'sub'}),
    smooth: runTier({kernel: 'fir5'}),
    gray: runTier({kernel: 'box3', gray: true}),
};

describe('用例矩阵', () => {
    test('五档各有完整的用例（9 底色 × 23 字色 × 4 次，剔除对比度不足 2.5 的组合）', () => {
        for (const [name, rows] of Object.entries(TIERS)) {
            assert.equal(rows.length, 588, `${name} 档用例数`);
            assert.equal(rows.filter((r) => r.neutral).length, 252, `${name} 档中性字用例数`);
        }
    });
});

describe('经典 LCD 模型（1px 盒滤波，最接近 Windows 实测）', () => {
    const rows = TIERS.classic;

    test('译文最终色：中性字、彩色字的色差均值均 ≤ 3', () => {
        const neutral = meanDelta(rows, 'trans', true);
        const colored = meanDelta(rows, 'trans', false);
        assert.ok(neutral <= 3, `中性字均值 ΔE76 ${fmt(neutral)}`);
        assert.ok(colored <= 3, `彩色字均值 ΔE76 ${fmt(colored)}`);
    });

    test('行级字色：中性字、彩色字的色差均值均 ≤ 3', () => {
        const neutral = meanDelta(rows, 'line', true);
        const colored = meanDelta(rows, 'line', false);
        assert.ok(neutral <= 3, `中性字均值 ΔE76 ${fmt(neutral)}`);
        assert.ok(colored <= 3, `彩色字均值 ΔE76 ${fmt(colored)}`);
    });

    test('对照：整行路径（0.23 核心簇均值）在同一批用例上明显更差', () => {
        assert.ok(meanDelta(rows, 'legacyTrans', true) > 10,
            `整行路径译文中性字均值 ΔE76 ${fmt(meanDelta(rows, 'legacyTrans', true))}`);
        assert.ok(meanDelta(rows, 'legacyTrans', false) > 10,
            `整行路径译文彩色字均值 ΔE76 ${fmt(meanDelta(rows, 'legacyTrans', false))}`);
    });
});

describe('经典 LCD 的两种变体', () => {
    test('竖直方向像素对齐（横笔画满覆盖）：译文色差均值 ≤ 2', () => {
        const rows = TIERS.hinted;
        assert.ok(meanDelta(rows, 'trans', true) <= 2, `中性字 ${fmt(meanDelta(rows, 'trans', true))}`);
        assert.ok(meanDelta(rows, 'trans', false) <= 2, `彩色字 ${fmt(meanDelta(rows, 'trans', false))}`);
    });

    test('裸子像素（无滤波，彩边最重）：译文色差均值 ≤ 2', () => {
        const rows = TIERS.bare;
        assert.ok(meanDelta(rows, 'trans', true) <= 2, `中性字 ${fmt(meanDelta(rows, 'trans', true))}`);
        assert.ok(meanDelta(rows, 'trans', false) <= 2, `彩色字 ${fmt(meanDelta(rows, 'trans', false))}`);
    });
});

describe('灰度抗锯齿对照（macOS / 高 DPI 大字 / 关闭 ClearType）', () => {
    const rows = TIERS.gray;

    test('不退化：新版的色差均值不高于整行路径（译文色与行级色、中性字与彩色字）', () => {
        for (const key of ['trans', 'line']) {
            for (const neutral of [true, false]) {
                const legacyKey = key === 'trans' ? 'legacyTrans' : 'legacyLine';
                const now = meanDelta(rows, key, neutral);
                const before = meanDelta(rows, legacyKey, neutral);
                assert.ok(now <= before,
                    `${key} ${neutral ? '中性字' : '彩色字'}：新版 ${fmt(now)} 应不高于整行路径 ${fmt(before)}`);
            }
        }
    });
});

describe('重平滑压力档（5-tap FIR，没有满覆盖像素）', () => {
    const rows = TIERS.smooth;

    test('新版优于整行路径：译文色差均值不到整行路径的三分之一', () => {
        for (const neutral of [true, false]) {
            const now = meanDelta(rows, 'trans', neutral);
            const before = meanDelta(rows, 'legacyTrans', neutral);
            assert.ok(now < before / 3, `${neutral ? '中性字' : '彩色字'}：新版 ${fmt(now)} / 整行路径 ${fmt(before)}`);
        }
    });
});
