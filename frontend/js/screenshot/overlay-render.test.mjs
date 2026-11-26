//! 嵌图绘制（overlay-render.js，0.29.4 自 annotation-engine.js 抽出）测试。
//!
//! 覆盖：
//! 1. 「模糊背景」档（inkMode='neutral'）：译文用单一中性字色、不分段；深底浅字 / 浅底深字
//! 2. 0–255 全部平整底色对比度 ≥ 4.5；中间调升级到纯黑/纯白；明暗跨度大的底先盖 scrim 再画字
//! 3. 模糊底的字色按**合成后的底**（离屏读回）选，而不是原始平均色；读回结果按行缓存
//! 4. 算法增强档（无 inkMode）与原文嵌图不受中性档影响（行为不变）
//! 5. 无像素源画布时模糊底回退色块，字色按回退底选

import {describe, test} from 'node:test';
import assert from 'node:assert/strict';
import {wcagContrastRatio, parseRgb, chooseNeutralInk, measurePatchTone, NEUTRAL_INK_MIN_CONTRAST}
    from './overlay-ink-color.js';

// 模糊底离屏画布 mock：像素源画布本身只提供尺寸，读回内容由各用例注入。
let patchReads = [];
let patchPixelsFor = null;
globalThis.document = {
    createElement: () => ({
        width: 0,
        height: 0,
        getContext: () => ({
            fillStyle: '', globalAlpha: 1, filter: 'none',
            clearRect() {},
            fillRect() {},
            drawImage() {},
            getImageData(x, y, w, h) {
                patchReads.push({x, y, w, h});
                return {data: patchPixelsFor(w, h), width: w, height: h};
            },
        }),
    }),
};

const {drawOverlay} = await import('./overlay-render.js');

const RECT = {x: 50, y: 40, w: 80, h: 20};

function makeImage(w, h, [r, g, b]) {
    const data = new Uint8ClampedArray(w * h * 4);
    for (let i = 0; i < w * h; i++) {
        data[i * 4] = r;
        data[i * 4 + 1] = g;
        data[i * 4 + 2] = b;
        data[i * 4 + 3] = 255;
    }
    return {data, width: w, height: h};
}

const SRC = {imageData: makeImage(200, 100, [25, 26, 28]), canvas: {width: 200, height: 100}};

function line(extra = {}) {
    return {
        rect: RECT, fontH: null, srcText: 'Hello', dstText: '你好', charRects: null,
        bgColor: null, inkColor: null, inkSampled: null, blurBase: null, blurTone: null, neutralTone: null,
        ...extra,
    };
}

/** 记录调用的目标 ctx；返回操作序列（fillRect 带 fillStyle，fillText 带 fillStyle 与文本）。 */
function makeTarget() {
    const ops = [];
    const stack = [];
    return {
        ops,
        ctx: {
            font: '12px serif', textAlign: 'right', textBaseline: 'top', fillStyle: '#000000',
            save() {
                stack.push([this.font, this.textAlign, this.textBaseline, this.fillStyle]);
            },
            restore() {
                [this.font, this.textAlign, this.textBaseline, this.fillStyle] = stack.pop();
            },
            measureText(text) {
                const size = parseFloat(this.font);
                return {
                    width: Array.from(text).length * size,
                    actualBoundingBoxLeft: 0,
                    actualBoundingBoxRight: Array.from(text).length * size,
                    actualBoundingBoxAscent: size * 0.8,
                    actualBoundingBoxDescent: size * 0.2,
                };
            },
            fillRect(x, y, w, h) {
                ops.push({op: 'fillRect', style: this.fillStyle, x, y, w, h});
            },
            fillText(text, x, y) {
                ops.push({op: 'fillText', style: this.fillStyle, text, x, y});
            },
            drawImage() {
                ops.push({op: 'drawImage'});
            },
        },
    };
}

const fillsOf = (ops) => ops.filter((o) => o.op === 'fillRect');
const textsOf = (ops) => ops.filter((o) => o.op === 'fillText');

describe('「模糊背景」档：译文中性字色', () => {
    test('深色色块底 → 单一浅色字，不分段、不加 scrim', () => {
        const {ctx, ops} = makeTarget();
        drawOverlay(ctx, {
            mode: 'translated', inkMode: 'neutral', bgStrategy: 'average',
            lines: [line({bgColor: 'rgb(25, 26, 28)'})],
        }, SRC);
        assert.deepEqual(fillsOf(ops).map((f) => [f.style, f.x, f.y, f.w, f.h]), [['rgb(25, 26, 28)', 50, 40, 80, 20]]);
        assert.deepEqual(textsOf(ops).map((t) => [t.style, t.text]), [['#f5f5f5', '你好']]);
    });

    test('浅色色块底 → 深色字', () => {
        const {ctx, ops} = makeTarget();
        drawOverlay(ctx, {
            mode: 'translated', inkMode: 'neutral', bgStrategy: 'average',
            lines: [line({bgColor: 'rgb(250, 250, 250)'})],
        }, SRC);
        assert.equal(textsOf(ops)[0].style, '#111111');
        assert.equal(fillsOf(ops).length, 1, '平整底不应加 scrim');
    });

    test('0–255 全部平整底色：对比度 ≥ 4.5、极性正确、不加 scrim', () => {
        // 不锁死调参值：只断言远离翻转带的灰阶用柔和色、纯白/纯黑只出现在翻转带附近
        const SOFT_LIGHT = '#f5f5f5', SOFT_DARK = '#111111';
        let strong = 0;
        for (let g = 0; g <= 255; g++) {
            const {ctx, ops} = makeTarget();
            const bgCss = `rgb(${g}, ${g}, ${g})`;
            drawOverlay(ctx, {
                mode: 'translated', inkMode: 'neutral', bgStrategy: 'average',
                lines: [line({bgColor: bgCss})],
            }, SRC);
            const fills = fillsOf(ops);
            assert.deepEqual(fills.map((f) => f.style), [bgCss], `灰阶 ${g}`);
            const ink = parseRgb(textsOf(ops)[0].style);
            assert.ok(wcagContrastRatio(ink, parseRgb(bgCss)) >= NEUTRAL_INK_MIN_CONTRAST, `灰阶 ${g} 对比度不足`);
            if (g <= 110) assert.equal(textsOf(ops)[0].style, SOFT_LIGHT, `灰阶 ${g} 应用柔和浅字`);
            if (g >= 126) assert.equal(textsOf(ops)[0].style, SOFT_DARK, `灰阶 ${g} 应用柔和深字`);
            if (ink.r === 255 || ink.r === 0) strong++;
        }
        assert.ok(strong >= 1 && strong <= 16, `纯白/纯黑应只出现在浅深翻转带，实际 ${strong} 个灰阶`);
    });
});

describe('「模糊背景」档：字色按合成后的底选', () => {
    test('模糊底读回为亮色 → 深色字（即使原始平均色是深色）', () => {
        patchReads = [];
        patchPixelsFor = (w, h) => makeImage(w, h, [240, 240, 240]).data;
        const {ctx, ops} = makeTarget();
        const ln = line();
        drawOverlay(ctx, {mode: 'translated', inkMode: 'neutral', bgStrategy: 'blur', lines: [ln]}, SRC);
        assert.deepEqual(patchReads, [{x: 24, y: 24, w: 80, h: 20}], '读回范围 = rect 在离屏补丁内的区域');
        assert.match(ln.blurBase, /^rgba\(25, 26, 28/, '垫底色仍采自原始像素（深色）');
        assert.deepEqual(ops.map((o) => o.op), ['drawImage', 'fillText']);
        assert.equal(textsOf(ops)[0].style, '#111111', '字色由合成后的底决定');
    });

    test('明暗跨度大的底：先盖 scrim 再画字，scrim 后最坏处可达 4.5', () => {
        patchReads = [];
        // 左半纯黑、右半纯白：浅深两组候选都不够对比
        patchPixelsFor = (w, h) => {
            const img = makeImage(w, h, [0, 0, 0]);
            for (let y = 0; y < h; y++) {
                for (let x = w >> 1; x < w; x++) {
                    img.data.fill(255, (y * w + x) * 4, (y * w + x) * 4 + 3);
                }
            }
            return img.data;
        };
        const {ctx, ops} = makeTarget();
        drawOverlay(ctx, {mode: 'translated', inkMode: 'neutral', bgStrategy: 'blur', lines: [line()]}, SRC);
        const order = ops.map((o) => o.op);
        assert.deepEqual(order, ['drawImage', 'fillRect', 'fillText']);
        const scrim = fillsOf(ops)[0];
        assert.match(scrim.style, /^rgba\((0|255), \1, \1, 0\.\d\d\)$/);
        assert.deepEqual([scrim.x, scrim.y, scrim.w, scrim.h], [50, 40, 80, 20], 'scrim 只盖本行矩形');
        // 与纯函数在相同明暗分布上的决策一致
        const expected = chooseNeutralInk(measurePatchTone(patchPixelsFor(80, 20)));
        assert.equal(expected.scrim, scrim.style);
        assert.equal(textsOf(ops)[0].style, expected.ink);
        assert.ok(expected.contrast >= NEUTRAL_INK_MIN_CONTRAST);
    });

    test('明暗分布读回按行缓存：重绘不重复读像素', () => {
        patchReads = [];
        patchPixelsFor = (w, h) => makeImage(w, h, [30, 30, 30]).data;
        const {ctx, ops} = makeTarget();
        const ln = line();
        const layer = {mode: 'translated', inkMode: 'neutral', bgStrategy: 'blur', lines: [ln]};
        drawOverlay(ctx, layer, SRC);
        drawOverlay(ctx, layer, SRC);
        drawOverlay(ctx, layer, SRC);
        assert.equal(patchReads.length, 1);
        assert.equal(ops.filter((o) => o.op === 'drawImage').length, 3, '模糊底每次重绘都重新贴（不缓存位图）');
        assert.equal(textsOf(ops).length, 3);
    });

    test('无像素源画布：模糊底回退白色板，字色随之选深色', () => {
        patchReads = [];
        const {ctx, ops} = makeTarget();
        drawOverlay(ctx, {mode: 'translated', inkMode: 'neutral', bgStrategy: 'blur', lines: [line()]},
            {imageData: SRC.imageData, canvas: null});
        assert.equal(patchReads.length, 0);
        assert.equal(fillsOf(ops)[0].style, 'rgba(255, 255, 255, 0.92)');
        assert.equal(textsOf(ops)[0].style, '#111111');
    });
});

describe('算法增强档与原文嵌图不受中性档影响', () => {
    const sampled = {ink: 'rgb(200, 0, 0)', charInks: null, inkConfidence: 1};
    const cached = {bgColor: 'rgb(255, 255, 255)', inkColor: 'rgb(200, 0, 0)', inkSampled: sampled};

    test('未指定 inkMode 的译文图层沿用采样色', () => {
        const {ctx, ops} = makeTarget();
        drawOverlay(ctx, {mode: 'translated', lines: [line(cached)]}, SRC);
        assert.deepEqual(textsOf(ops).map((t) => [t.style, t.text]), [['rgb(200, 0, 0)', '你好']]);
    });

    test('inkMode=sampled 的译文图层沿用采样色', () => {
        const {ctx, ops} = makeTarget();
        drawOverlay(ctx, {mode: 'translated', inkMode: 'sampled', lines: [line(cached)]}, SRC);
        assert.equal(textsOf(ops)[0].style, 'rgb(200, 0, 0)');
    });

    test('原文嵌图（mode=source）即使 inkMode=neutral 也用采样色', () => {
        const {ctx, ops} = makeTarget();
        drawOverlay(ctx, {
            mode: 'source', inkMode: 'neutral',
            lines: [line({...cached, inkColor: 'rgb(0, 0, 255)', inkSampled: {ink: 'rgb(0, 0, 255)', charInks: null, inkConfidence: 1}})],
        }, SRC);
        assert.deepEqual(textsOf(ops).map((t) => [t.style, t.text]), [['rgb(0, 0, 255)', 'Hello']]);
    });
});

describe('词框分组传入字色采样（0.29.5）', () => {
    // 三个蓝词 + 一个红词的细笔画行，没有字符框（WinRT 等 OCR 路径）
    const src = (() => {
        const img = makeImage(200, 100, [255, 255, 255]);
        const words = [[54, 66], [72, 84], [90, 102], [110, 122]].map(([x0, x1]) => ({x: x0 - 2, y: 42, w: x1 - x0 + 5, h: 17}));
        words.forEach((w, i) => {
            for (let x = w.x + 3; x <= w.x + w.w - 4; x += 6) {
                for (let y = 46; y <= 56; y++) {
                    const k = (y * 200 + x) * 4;
                    img.data.set(i < 3 ? [30, 90, 200] : [200, 40, 40], k);
                }
            }
        });
        return {img, words};
    })();
    const SRC_WORDS = {imageData: src.img, canvas: {width: 200, height: 100}};
    const text = {srcText: 'aaa bbb ccc ddd', dstText: '甲 乙 丙 丁'};

    test('行带 wordRects → 按词估计，译文取归属字符最多的颜色', () => {
        const {ctx, ops} = makeTarget();
        drawOverlay(ctx, {mode: 'translated', lines: [line({...text, wordRects: src.words})]}, SRC_WORDS);
        assert.deepEqual(textsOf(ops).map((t) => [t.style, t.text]), [['rgb(30, 90, 200)', '甲 乙 丙 丁']]);
    });

    test('同一行不带 wordRects → 整行路径：取离背景最远的核心色（红）', () => {
        const {ctx, ops} = makeTarget();
        drawOverlay(ctx, {mode: 'translated', lines: [line(text)]}, SRC_WORDS);
        assert.deepEqual(textsOf(ops).map((t) => [t.style, t.text]), [['rgb(200, 40, 40)', '甲 乙 丙 丁']]);
    });
});
