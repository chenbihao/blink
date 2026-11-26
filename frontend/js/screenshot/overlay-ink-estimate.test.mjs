//! 去彩边字色估计（overlay-ink-estimate.js，0.29.5）定向用例。
//!
//! 经采样入口 sampleOriginalInkColorsFromPixels 断言（它是生产路径的唯一调用方）。
//! 合成基准的整体色差门槛见 overlay-ink-synthetic.test.mjs；这里钉住的是各项机制：
//! 1. 有支撑的极值：孤立离群像素不参与
//! 2. 实心内部优先：粗笔画取内部真值，描边不抢字色
//! 3. 局部背景：字符框内的高亮底不会被采成字色；框沿压在两块纯色的分界上时由框内像素裁决
//! 4. 行调色板：多色行各色独立、归属字符数、数量相近时的裁决、行内独有的小字符
//! 5. 归簇认同字符自身估计：彩边巧合不改变归属
//! 6. 词框分组与单单元守卫
//! 7. 渲染过冲（GDI 浅底深字）：横笔画印证的字色、行级策略、深底浅字与照片底不受影响

import {describe, test} from 'node:test';
import assert from 'node:assert';
import {sampleOriginalInkColorsFromPixels} from './overlay-ink-color.js';
import {
    makeImage, fillRect, makeRng, renderSubpixelLine, makeGlyphs, hexRgb, parseCssColor, deltaE76,
} from './ink-test-support.mjs';

const WHITE = [255, 255, 255];
const sample = (img, rect, charRects, wordRects, srcText = null, drawnBgCss = null) =>
    sampleOriginalInkColorsFromPixels(img, rect, drawnBgCss, charRects, wordRects, srcText);
const rgbOf = (css) => parseCssColor(css);
const chromaOf = (c) => Math.max(...c) - Math.min(...c);
/** 调色板 → { '#rrggbb': n }。 */
const paletteCounts = (s) => Object.fromEntries((s.palette || []).map((k) => {
    const [r, g, b] = rgbOf(k.rgb);
    return [['#', [r, g, b].map((v) => v.toString(16).padStart(2, '0')).join('')].join(''), k.n];
}));

/** 把若干同尺寸图层里偏离底色的像素叠到底图上（图层之间不重叠）。 */
function composite(base, layers, bg) {
    for (const layer of layers) {
        for (let i = 0; i < base.data.length; i += 4) {
            if (layer.data[i] !== bg[0] || layer.data[i + 1] !== bg[1] || layer.data[i + 2] !== bg[2]) {
                base.data.set(layer.data.subarray(i, i + 4), i);
            }
        }
    }
    return base;
}

/** 按字符画把若干字形（等宽字符串数组）从左到右铺成一行，间隔 1px、上留 2 行。'.' 恒为底色，
 *  其余字符查 colors。返回各字形的字符框。 */
function paintGlyphs(img, glyphs, colors) {
    const h = glyphs[0].length;
    const w = glyphs[0][0].length;
    return glyphs.map((rows, i) => {
        const x0 = 1 + i * (w + 1);
        rows.forEach((row, y) => [...row].forEach((ch, x) => {
            if (ch !== '.') fillRect(img, x0 + x, 2 + y, x0 + x, 2 + y, colors[ch]);
        }));
        return {x: x0, y: 2, w, h};
    });
}

describe('有支撑的极值', () => {
    test('次像素彩边的细笔画：多行平均还原真值，中性字吸附为纯灰', () => {
        const bg = hexRgb('#191a1c');
        // #bcbec4 自身带 8 的色度，吸附成纯灰 (190,190,190) 后固有 ΔE ≈ 3.3
        const runs = [
            {truth: hexRgb('#bcbec4'), limit: 3.5, neutral: true},
            {truth: hexRgb('#c77dbb'), limit: 2, neutral: false},
        ];
        for (const {truth, limit, neutral} of runs) {
            const rng = makeRng(2026);
            let sum = 0;
            const n = 12;
            for (let i = 0; i < n; i++) {
                const {glyphs, charRects} = makeGlyphs(rng, 6, 9, 4, 3, 11);
                const img = renderSubpixelLine(64, 22, bg, truth, glyphs, {kernel: 'box3'});
                const s = sample(img, {x: 3, y: 2, w: 56, h: 18}, charRects);
                assert.ok(s, `第 ${i + 1} 行应采到字色`);
                const out = rgbOf(s.ink);
                if (neutral) assert.equal(chromaOf(out), 0, `中性字应吸附为纯灰，实际 ${s.ink}`);
                sum += deltaE76(out, truth);
            }
            assert.ok(sum / n <= limit, `${neutral ? '中性字' : '彩色字'} 12 行平均 ΔE76 ${(sum / n).toFixed(2)}`);
        }
    });

    test('孤立的单个离群像素不参与：极值至少要有两个像素支撑', () => {
        const img = makeImage(80, 40, () => WHITE);
        // 三根 1px 宽的竖笔画（中灰）：每列颜色恒定，成组出现
        for (const x of [14, 20, 26]) fillRect(img, x, 13, x, 27, [120, 120, 120]);
        // 一个孤立的暗点：没有"邻居"支撑，不该被当成字色
        fillRect(img, 30, 15, 30, 15, [40, 40, 40]);
        const s = sample(img, {x: 0, y: 0, w: 80, h: 40}, [{x: 10, y: 10, w: 30, h: 20}]);
        assert.deepEqual(rgbOf(s.ink), [120, 120, 120]);
    });
});

describe('实心内部优先', () => {
    const CREAM = [253, 243, 229];
    const OUTLINE = [40, 25, 10];
    const ORANGE = [216, 119, 59];

    /** 一个"描边字"：深色描边包着橙色填充，落在 box 内。 */
    function drawOutlinedChar(img, box) {
        fillRect(img, box.x + 3, box.y + 3, box.x + box.w - 4, box.y + box.h - 4, OUTLINE);
        fillRect(img, box.x + 4, box.y + 4, box.x + box.w - 5, box.y + box.h - 5, ORANGE);
    }

    test('粗笔画直接取内部真值：描边不抢字色', () => {
        const img = makeImage(60, 40, () => CREAM);
        drawOutlinedChar(img, {x: 10, y: 5, w: 20, h: 20});
        const s = sample(img, {x: 0, y: 0, w: 60, h: 40}, [{x: 10, y: 5, w: 20, h: 20}]);
        const out = rgbOf(s.ink);
        assert.ok(deltaE76(out, ORANGE) < 2, `应取橙色填充，实际 ${s.ink}`);
        assert.ok(chromaOf(out) > 60, '不应是深色描边');
    });

    test('描边标题行：行级字色取填充色，深色描边不从浅色字符那里攒票', () => {
        const img = makeImage(180, 40, () => CREAM);
        const boxes = Array.from({length: 6}, (_, i) => ({x: 8 + i * 28, y: 5, w: 20, h: 20}));
        boxes.slice(0, 5).forEach((b) => drawOutlinedChar(img, b));
        fillRect(img, 8 + 5 * 28 + 3, 8, 8 + 5 * 28 + 16, 22, OUTLINE);   // 第 6 个字符是纯深色
        const s = sample(img, {x: 0, y: 0, w: 180, h: 40}, boxes);
        assert.ok(deltaE76(rgbOf(s.ink), ORANGE) < 2, `行级字色应为橙色填充，实际 ${s.ink}`);
        assert.deepEqual(paletteCounts(s), {'#d8773b': 5, '#28190a': 1});
        assert.ok(Math.abs(s.inkConfidence - 5 / 6) < 1e-9);
    });
});

describe('局部背景', () => {
    test('字符框内的高亮底不会被采成字色', () => {
        // 白底页面上一段紧贴字的高亮（上下只比字符框多 2px），黑色细笔画落在高亮里。
        // 高亮在字符框内远多于框外，进行级背景模型（0.23 的框内外占比规则）会被当成文字色；
        // 单元的局部背景取字符框上下的边带 → 高亮色，字色候选只剩黑笔画。
        const img = makeImage(100, 50, () => WHITE);
        fillRect(img, 8, 10, 73, 33, [255, 235, 120]);
        const boxes = Array.from({length: 4}, (_, i) => ({x: 10 + i * 16, y: 12, w: 14, h: 18}));
        for (const b of boxes) {
            fillRect(img, b.x + 3, b.y + 3, b.x + 3, b.y + 14, [10, 10, 10]);
            fillRect(img, b.x + 9, b.y + 3, b.x + 9, b.y + 14, [10, 10, 10]);
        }
        const s = sample(img, {x: 0, y: 0, w: 100, h: 50}, boxes);
        const out = rgbOf(s.ink);
        assert.ok(out[0] <= 30 && out[1] <= 30 && out[2] <= 30, `字色应为黑笔画，实际 ${s.ink}`);
        assert.equal(s.charInks.length, 4);
        for (const c of s.charInks) {
            assert.ok(rgbOf(c)[0] <= 30, `逐字符色应为黑，实际 ${c}`);
        }
    });

    // 上下边带各是一块纯色而互不相近 = 框沿压在两块纯色填充的分界上。合并取主色时两者各占
    // 一半，按扫描顺序由上边带胜出；应当改由框内像素裁决——底色铺满框内字形以外的部分，
    // 界外的颜色在框里没有像素。
    const HIGHLIGHT = [255, 235, 120];
    const SEPARATOR = [0, 111, 196];
    /** 一行黑色细笔画字（竖直对齐，横笔画整行满覆盖）：5 个字符，字符框 y = 12..27。 */
    const softLine = () => {
        const {glyphs, charRects} = makeGlyphs(makeRng(2026), 5, 10, 4, 12, 13);
        const img = renderSubpixelLine(58, 36, WHITE, [0, 0, 0], glyphs, {kernel: 'box3', hint: true});
        return {img, glyphs, rect: {x: 2, y: 11, w: 54, h: 18}, charRects};
    };
    /** 最后两个字符落进高亮：从 top 行铺到字符框下沿之下 2px（连上下边带一起），再叠回它们的笔画。 */
    const highlightTail = ({img, glyphs, charRects}, top) => {
        const x0 = charRects[3].x - 1;
        fillRect(img, x0, top, charRects[4].x + charRects[4].w, 29, HIGHLIGHT);
        composite(img, [renderSubpixelLine(58, 36, HIGHLIGHT, [0, 0, 0], glyphs.slice(9), {kernel: 'box3', hint: true})], HIGHLIGHT);
        return x0;
    };

    test('框沿压在分隔线上：上下边带各是一色时由框内像素裁决局部底', () => {
        // 字符框上沿紧贴一条 2px 的饱和蓝分隔线（地址栏上沿的标签栏下边框），其余是白底。
        // 以蓝线为底去彩边，整行黑字估成对白底不可读的颜色，被对比度兜底丢弃。
        const {img, rect, charRects} = softLine();
        fillRect(img, 0, 10, 57, 11, SEPARATOR);
        const s = sample(img, rect, charRects);
        assert.ok(s, '应有采样结果');
        assert.deepEqual(rgbOf(s.ink), [0, 0, 0]);
        assert.deepEqual(paletteCounts(s), {'#000000': 5});
        assert.deepEqual(s.charInks.map(rgbOf), Array(5).fill([0, 0, 0]));
    });

    test('高亮顶边与字符框上沿重合：框内的高亮才是底，不是上边带的页面底色', () => {
        // 上边带是页面底色、下边带是高亮，合并取主色又是各占一半的平局。
        // 按上边带认底，框内的高亮像素就成了字色候选。
        const line = softLine();
        highlightTail(line, 12);
        const s = sample(line.img, line.rect, line.charRects);
        assert.ok(s, '应有采样结果');
        assert.deepEqual(paletteCounts(s), {'#000000': 5}, '高亮色不得成为字色');
        assert.deepEqual(s.charInks.map(rgbOf), Array(5).fill([0, 0, 0]));
    });

    test('边带里混着别的颜色（占优不到八成）时不裁决：高亮仍按合并主色认出', () => {
        // 高亮连同上下边带铺开，两条边带再各混进一半杂色（上蓝下红）。两侧都不是纯色，不走
        // 裁决，合并取主色仍是高亮（占一半）。若按裁决，蓝、红在框内都没有像素，局部底会
        // 退回行级背景（页面底色），高亮像素就成了字色候选。
        const line = softLine();
        const x0 = highlightTail(line, 10);
        const x1 = line.charRects[4].x + line.charRects[4].w;
        for (let x = x0; x <= x1; x++) {
            const stray = x % 4 < 2;
            for (const y of [10, 11]) fillRect(line.img, x, y, x, y, stray ? SEPARATOR : HIGHLIGHT);
            for (const y of [28, 29]) fillRect(line.img, x, y, x, y, stray ? [200, 40, 40] : HIGHLIGHT);
        }
        const s = sample(line.img, line.rect, line.charRects);
        assert.ok(s, '应有采样结果');
        assert.deepEqual(paletteCounts(s), {'#000000': 5}, '高亮色不得成为字色');
        assert.deepEqual(s.charInks.map(rgbOf), Array(5).fill([0, 0, 0]));
    });
});

describe('行调色板', () => {
    const BLUE = [30, 90, 200];
    const RED = [200, 40, 40];

    test('多色行：各色独立入调色板，归属字符数正确，行级字色取字符最多的', () => {
        const img = makeImage(120, 40, () => WHITE);
        const boxes = Array.from({length: 5}, (_, i) => ({x: 6 + i * 22, y: 6, w: 18, h: 18}));
        boxes.forEach((b, i) => fillRect(img, b.x + 4, b.y + 4, b.x + 13, b.y + 13, i < 3 ? BLUE : RED));
        const s = sample(img, {x: 0, y: 0, w: 120, h: 40}, boxes);
        assert.deepEqual(paletteCounts(s), {'#1e5ac8': 3, '#c82828': 2});
        assert.deepEqual(rgbOf(s.ink), BLUE);
        assert.deepEqual(s.charInks.map(rgbOf), [BLUE, BLUE, BLUE, RED, RED]);
    });

    test('数量相近的几个颜色里取对背景最突出的：暗底上的暗色块不凭字符数取胜', () => {
        // 照片底上的标题：6 个字符框里是大片暗色（16,6,8），5 个浅灰、4 个更亮的浅色。
        const BG = [74, 43, 45];
        const DARK = [16, 6, 8];
        const LIGHT = [205, 197, 199];
        const LIGHTER = [237, 228, 225];
        const img = makeImage(360, 40, () => BG);
        const boxes = Array.from({length: 15}, (_, i) => ({x: 4 + i * 24, y: 6, w: 20, h: 18}));
        boxes.forEach((b, i) => {
            const color = i < 6 ? DARK : (i < 11 ? LIGHT : LIGHTER);
            fillRect(img, b.x + 3, b.y + 3, b.x + 16, b.y + 14, color);
        });
        const s = sample(img, {x: 0, y: 0, w: 360, h: 40}, boxes, null, null, 'rgb(52, 30, 34)');
        assert.deepEqual(rgbOf(s.ink), LIGHTER, '三个颜色数量相近，取对背景最突出的');
        assert.deepEqual(paletteCounts(s), {'#100608': 6, '#cdc5c7': 5, '#ede4e1': 4});
    });

    test('行内独有的小字符：保留自身颜色并进入调色板', () => {
        const img = makeImage(120, 40, () => WHITE);
        const boxes = Array.from({length: 5}, (_, i) => ({x: 6 + i * 22, y: 6, w: 18, h: 18}));
        boxes.slice(0, 4).forEach((b) => fillRect(img, b.x + 4, b.y + 4, b.x + 13, b.y + 13, BLUE));
        fillRect(img, boxes[4].x + 4, boxes[4].y + 4, boxes[4].x + 6, boxes[4].y + 7, [60, 180, 90]);
        const s = sample(img, {x: 0, y: 0, w: 120, h: 40}, boxes);
        assert.deepEqual(paletteCounts(s), {'#1e5ac8': 4, '#3cb45a': 1});
        assert.deepEqual(rgbOf(s.charInks[4]), [60, 180, 90]);
    });
});

describe('归簇认同字符自身估计', () => {
    test('彩边巧合不改变归属：橙色关键字行里的浅灰字符仍是浅灰', () => {
        // 浅灰字符的彩边里有偏橙的像素，按"被解释程度"归簇会被橙色抢走，再污染橙色的提纯。
        const bg = hexRgb('#191a1c');
        const W = 100, H = 40;
        const rngA = makeRng(7), rngB = makeRng(11);
        const orange = makeGlyphs(rngA, 6, 9, 8, 12, 11);
        const gray = makeGlyphs(rngB, 1, 9, 66, 12, 11);
        const img = composite(makeImage(W, H, () => bg), [
            renderSubpixelLine(W, H, bg, hexRgb('#cf8e6d'), orange.glyphs, {kernel: 'box3'}),
            renderSubpixelLine(W, H, bg, hexRgb('#bcbec4'), gray.glyphs, {kernel: 'box3'}),
        ], bg);
        const boxes = [...orange.charRects, ...gray.charRects];
        const s = sample(img, {x: 4, y: 10, w: 80, h: 18}, boxes);
        const orangeTruth = hexRgb('#cf8e6d');
        const grayTruth = hexRgb('#bcbec4');
        const palette = s.palette.map((k) => ({color: rgbOf(k.rgb), n: k.n}));
        const orangeEntry = palette.find((k) => deltaE76(k.color, orangeTruth) < 3);
        assert.ok(orangeEntry, `调色板应含橙色，实际 ${JSON.stringify(palette)}`);
        assert.equal(orangeEntry.n, 6, '六个橙色关键字字符都归橙色（个别字符的欠覆盖估计并入同色）');
        assert.equal(palette.length, 2, `调色板只应有橙、灰两色，实际 ${JSON.stringify(palette)}`);
        const grayInk = rgbOf(s.charInks[6]);
        assert.ok(chromaOf(grayInk) <= 24, `浅灰字符应保持中性，实际 ${s.charInks[6]}`);
        assert.ok(deltaE76(grayInk, grayTruth) < deltaE76(grayInk, orangeTruth) / 3,
            `浅灰字符应靠近灰色真值，实际 ${s.charInks[6]}`);
    });

    test('三个通道都偏低的深浅色不并入：主文字色与调暗的次要文字色仍是两种颜色', () => {
        // 次要文字色在三个通道上都是主文字色的 ~82% 覆盖——是刻意调的深浅，不是欠覆盖残差
        const img = makeImage(120, 40, () => WHITE);
        const boxes = Array.from({length: 5}, (_, i) => ({x: 6 + i * 22, y: 6, w: 18, h: 18}));
        for (const x of [14, 20, 26]) fillRect(img, x, 9, x, 21, [90, 90, 90]);
        for (const x of [58, 64, 70, 76]) fillRect(img, x, 9, x, 21, [120, 120, 120]);
        for (const x of [102, 108]) fillRect(img, x, 9, x, 21, [120, 120, 120]);
        const s = sample(img, {x: 0, y: 0, w: 120, h: 40}, boxes);
        assert.deepEqual(paletteCounts(s), {'#787878': 3, '#5a5a5a': 1}, '两种深浅应各占一色');
    });
});

describe('渲染过冲（GDI 浅底深字）', () => {
    // GDI 的对比度增强把笔画的左右边缘像素推到越过字色：竖笔画的每一列都是彩边（左列绿通道
    // 越过字色、右列红通道越过字色），只有横笔画整行是精确字色。逐通道取极值会拼出 rgb(11, 11, 60)
    const GDI = {'#': hexRgb('#57606a'), c: hexRgb('#57606a'), L: [80, 11, 98], R: [11, 96, 60]};
    const WITH_BARS = ['.......', '.L####R', '.L#cR..', '.L####R', '.L#cR..', '.L####R', '.......'];
    const STEMS_ONLY = ['.......', '.L#cR..', '.L#cR..', '.L#cR..', '.L#cR..', '.L#cR..', '.......'];

    test('取横笔画印证的字色，而不是越过它的彩边拼出来的深色', () => {
        const img = makeImage(48, 14, () => WHITE);
        const boxes = paintGlyphs(img, [WITH_BARS, WITH_BARS, WITH_BARS], GDI);
        const s = sample(img, {x: 0, y: 0, w: 48, h: 14}, boxes);
        assert.equal(s.ink, 'rgb(87, 96, 106)');
        assert.deepEqual(paletteCounts(s), {'#57606a': 3});
    });

    test('同行没有横笔画的字形：不保留彩边拼出的自身估计，归入已印证的字色', () => {
        const img = makeImage(48, 14, () => WHITE);
        const boxes = paintGlyphs(img, [STEMS_ONLY, WITH_BARS, STEMS_ONLY, STEMS_ONLY, WITH_BARS], GDI);
        const s = sample(img, {x: 0, y: 0, w: 48, h: 14}, boxes);
        assert.equal(s.ink, 'rgb(87, 96, 106)');
        assert.deepEqual(paletteCounts(s), {'#57606a': 5}, '纯彩边的字形不另成一种颜色');
        assert.deepEqual(s.charInks.map((c) => rgbOf(c)), Array.from({length: 5}, () => hexRgb('#57606a')));
    });

    test('深底浅字没有过冲：横笔画左端略欠的那一列不会被当成另一种字色', () => {
        // GDI 把横笔画最左一列的红色通道画得略欠，聚类会把真字色拆成两簇，真字色像素相对
        // 欠覆盖的那簇成了"越过"
        const bg = hexRgb('#1e1f22');
        const img = makeImage(48, 14, () => bg);
        const glyph = ['.......', '.a###..', '.......', '.a###..', '.......', '.a###..', '.......'];
        const boxes = paintGlyphs(img, [glyph, glyph, glyph], {'#': hexRgb('#56a8f5'), a: hexRgb('#44a8f5')});
        const s = sample(img, {x: 0, y: 0, w: 48, h: 14}, boxes);
        assert.equal(s.ink, 'rgb(86, 168, 245)');
        assert.deepEqual(paletteCounts(s), {'#56a8f5': 3});
    });

    test('字色与背景在某个通道上相近：几个灰阶的差别不会让同行其余颜色失去自身估计', () => {
        // 选中行上的次要文字：蓝通道上背景→字色只有 10 级跨度，聚类均值偏 5 级就是很大的
        // "相对越过"。一旦被当成过冲，同行的浅色标题就不保留自身估计，整行因对比度不足被丢弃
        const bg = hexRgb('#2b4372');
        const img = makeImage(96, 14, () => bg);
        const title = ['.......', '.WW....', '.WW....', '.WW....', '.WW....', '.WW....', '.......'];
        const minor = ['.......', '.aaa#..', '.......', '.aaa#..', '.......', '.aaa#..', '.......'];
        const boxes = paintGlyphs(img,
            [...Array.from({length: 6}, () => title), ...Array.from({length: 4}, () => minor)],
            {W: hexRgb('#d3d3d3'), '#': hexRgb('#73767c'), a: [100, 117, 119]});
        const s = sample(img, {x: 0, y: 0, w: 96, h: 14}, boxes);
        assert.equal(s.ink, 'rgb(211, 211, 211)', '两种颜色数量相近，取对背景更突出的浅色');
        assert.deepEqual(paletteCounts(s), {'#d3d3d3': 6, '#73767c': 4});
    });

    test('空格字符的框里渗进邻居的彩边：空格不自成一色', () => {
        // OCR 给空格也出字符框，框里可能有相邻字母的彩边（这里是一列 40% 覆盖的像素）
        const bg = hexRgb('#2b4372');
        const img = makeImage(48, 14, () => bg);
        const letter = ['.......', '.WW....', '.WW....', '.WW....', '.WW....', '.WW....', '.......'];
        const space = ['f......', 'f......', 'f......', 'f......', 'f......', '.......', '.......'];
        const boxes = paintGlyphs(img, [letter, letter, space, letter, letter],
            {W: hexRgb('#d3d3d3'), f: [110, 110, 110]});
        const s = sample(img, {x: 0, y: 0, w: 48, h: 14}, boxes, null, 'ab cd');
        assert.deepEqual(paletteCounts(s), {'#d3d3d3': 4}, '空格不该在调色板里占一色');
        assert.equal(s.ink, 'rgb(211, 211, 211)');
        assert.ok(s.charInks[2] === null || rgbOf(s.charInks[2]).every((v, i) => v === hexRgb('#d3d3d3')[i]),
            '空格继承整行字色或归入它，不保留彩边的颜色');
    });

    test('照片底上的白字带半透明投影：字色是白，投影不进调色板', () => {
        // 桌面图标标签：白色竖笔画下方一行 60% 不透明度的深色投影，再往外是晕开的 30%
        const bg = [70, 134, 130];
        const img = makeImage(48, 14, () => bg);
        const boxes = paintGlyphs(img, Array.from({length: 4}, () => [
            '.......', '.##....', '.##....', '.##....', '.SS....', '.ss....', '.......',
        ]), {'#': WHITE, S: [35, 63, 64], s: [52, 98, 97]});
        const s = sample(img, {x: 0, y: 0, w: 48, h: 14}, boxes);
        assert.equal(s.ink, 'rgb(255, 255, 255)');
        assert.deepEqual(paletteCounts(s), {'#ffffff': 4});
    });
});

describe('词框分组（无字符框的 OCR 路径）', () => {
    test('按词估计：有行级色与调色板，没有逐字符色', () => {
        const img = makeImage(120, 40, () => WHITE);
        const words = [
            {x: 6, y: 12, w: 18, h: 14}, {x: 30, y: 12, w: 18, h: 14}, {x: 54, y: 12, w: 18, h: 14},
            {x: 80, y: 12, w: 18, h: 14},
        ];
        words.forEach((w, i) => {
            for (const x of [w.x + 3, w.x + 9, w.x + 14]) fillRect(img, x, w.y + 2, x, w.y + 11, i < 3 ? [30, 90, 200] : [200, 40, 40]);
        });
        const s = sample(img, {x: 0, y: 0, w: 120, h: 40}, null, words);
        assert.deepEqual(rgbOf(s.ink), [30, 90, 200]);
        assert.deepEqual(paletteCounts(s), {'#1e5ac8': 3, '#c82828': 1});
        assert.equal(s.charInks, null, '词框分组没有逐字符色');
    });

    test('整行只有一个词框、左右两半颜色不同（细笔画）→ 退回整行核心簇均值，不拼假色', () => {
        const img = makeImage(80, 40, () => WHITE);
        for (const x of [14, 20, 26]) fillRect(img, x, 13, x, 27, [30, 90, 200]);
        for (const x of [46, 52, 58]) fillRect(img, x, 13, x, 27, [200, 40, 40]);
        const s = sample(img, {x: 0, y: 0, w: 80, h: 40}, null, [{x: 10, y: 10, w: 52, h: 20}]);
        assert.ok(s, '应退回整行估计而不是返回空');
        assert.equal(s.palette, undefined, '整行路径没有行调色板');
        assert.equal(s.charInks, null);
        // 整行核心簇均值取"离背景最远的核心"：红（距白底 341）远于蓝（距白底 284）
        const out = rgbOf(s.ink);
        assert.ok(out[0] - out[2] > 80, `应为红系，实际 ${s.ink}`);
    });

    test('整行只有一个词框、自身单色（细笔画）→ 正常去彩边', () => {
        const img = makeImage(80, 40, () => WHITE);
        for (const x of [14, 20, 26, 46, 52, 58]) fillRect(img, x, 13, x, 27, [30, 90, 200]);
        const s = sample(img, {x: 0, y: 0, w: 80, h: 40}, null, [{x: 10, y: 10, w: 52, h: 20}]);
        assert.deepEqual(rgbOf(s.ink), [30, 90, 200]);
        assert.deepEqual(paletteCounts(s), {'#1e5ac8': 1});
    });
});

describe('边界', () => {
    test('空输入 / 无文字像素 → null', () => {
        assert.equal(sampleOriginalInkColorsFromPixels(null, {x: 0, y: 0, w: 10, h: 10}, null, [{x: 0, y: 0, w: 5, h: 5}]), null);
        const blank = makeImage(40, 20, () => WHITE);
        assert.equal(sample(blank, {x: 0, y: 0, w: 40, h: 20}, [{x: 5, y: 5, w: 10, h: 10}]), null);
    });
});
