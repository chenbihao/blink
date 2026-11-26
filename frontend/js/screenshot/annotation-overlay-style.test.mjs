//! 嵌图图层的配色样式接口与快照像素源（annotation-engine.js，0.29.4）。
//!
//! 覆盖：
//! 1. setOverlay：未传 inkMode 时沿用已有图层的值；首建图层未指定为 'sampled'（历史行为）
//! 2. setOverlayStyle：原地改样式并让行级配色缓存失效、保留 loading；样式未变化不重绘；无图层无操作
//! 3. renderOverlaySnapshotTo：显式传入的像素源优先于模块全局；不传时回退模块全局
//! 4. createPixelSource：尺寸随像素数据；非法输入返回 null

import {describe, test} from 'node:test';
import assert from 'node:assert/strict';
globalThis.window = {};

const noop = () => {};
/** 画布 getImageData 读回的色调（模拟模糊底离屏补丁合成后的底）。 */
let patchTone = [0, 0, 0];
/** 记录型 2D ctx：fillRect / fillText 带当时的 fillStyle 入队。 */
function makeCtx(record) {
    return {
        fillStyle: '', font: '12px serif', textAlign: 'left', textBaseline: 'alphabetic',
        globalAlpha: 1, filter: 'none', globalCompositeOperation: 'source-over',
        save: noop, restore: noop, beginPath: noop, closePath: noop, moveTo: noop, lineTo: noop,
        stroke: noop, fill: noop, clip: noop, arc: noop, ellipse: noop, rect: noop,
        clearRect: noop, strokeRect: noop, drawImage: noop, setLineDash: noop, putImageData: noop,
        getImageData(x, y, w, h) {
            return {width: w, height: h, data: makeImage(w, h, patchTone).data};
        },
        fillRect(x, y, w, h) {
            record?.push({op: 'fillRect', style: this.fillStyle, x, y, w, h});
        },
        fillText(text) {
            record?.push({op: 'fillText', style: this.fillStyle, text});
        },
        measureText(text) {
            const size = parseFloat(this.font);
            const width = Array.from(text).length * size;
            return {width, actualBoundingBoxLeft: 0, actualBoundingBoxRight: width,
                actualBoundingBoxAscent: size * 0.8, actualBoundingBoxDescent: size * 0.2};
        },
    };
}
function makeCanvas(record) {
    const c = {width: 0, height: 0};
    c.getContext = () => makeCtx(record);
    return c;
}
globalThis.document = {createElement: () => makeCanvas()};

const annot = await import('./annotation-engine.js');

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

const RECT = {x: 40, y: 30, w: 100, h: 20};
const freshLine = () => ({rect: RECT, srcText: 'Hello', dstText: 'Hello', charRects: null});
const fills = (record) => record.filter((o) => o.op === 'fillRect');
const texts = (record) => record.filter((o) => o.op === 'fillText');

function newSession(record) {
    const layer = makeCanvas(record);
    annot.init(layer);
    annot.reset(200, 100, makeImage(200, 100, [25, 26, 28]));
    return record;
}

describe('setOverlay：inkMode 的缺省与沿用', () => {
    test('首建图层未指定 inkMode → sampled（历史行为）', () => {
        newSession([]);
        annot.setOverlay({lines: [freshLine()], mode: 'translated'});
        assert.equal(annot.getOverlay().inkMode, 'sampled');
    });

    test('已有图层上重建（如面板切背景策略）未传 inkMode → 沿用原值', () => {
        newSession([]);
        annot.setOverlay({lines: [freshLine()], mode: 'translated', inkMode: 'neutral', bgStrategy: 'blur'});
        annot.setOverlay({
            lines: annot.getOverlay().lines, mode: 'translated', bgStrategy: 'solid',
        });
        const overlay = annot.getOverlay();
        assert.equal(overlay.inkMode, 'neutral', 'inkMode 应沿用');
        assert.equal(overlay.bgStrategy, 'solid');
    });

    test('显式传入 inkMode 覆盖原值', () => {
        newSession([]);
        annot.setOverlay({lines: [freshLine()], mode: 'translated', inkMode: 'neutral'});
        annot.setOverlay({lines: annot.getOverlay().lines, mode: 'translated', inkMode: 'sampled'});
        assert.equal(annot.getOverlay().inkMode, 'sampled');
    });
});

describe('setOverlayStyle：原地改样式', () => {
    test('切换后模糊底读回暗色 → 浅色中性字', () => {
        const record = newSession([]);
        patchTone = [20, 20, 20];
        annot.setOverlay({lines: [freshLine()], mode: 'translated', inkMode: 'sampled', bgStrategy: 'average'});
        record.length = 0;
        annot.setOverlayStyle({inkMode: 'neutral', bgStrategy: 'blur'});
        assert.equal(fills(record).length, 0);
        assert.equal(texts(record)[0].style, '#f5f5f5');
    });

    test('切换字色模式 + 背景策略：行级缓存失效并按新样式重画，loading 不丢', () => {
        const record = newSession([]);
        annot.setOverlay({lines: [freshLine()], mode: 'translated', inkMode: 'sampled', bgStrategy: 'average'});
        assert.equal(fills(record).at(-1).style, 'rgba(25, 26, 28, 0.95)', '平均色底取自会话像素');
        const lineBefore = annot.getOverlay().lines[0];
        assert.ok(lineBefore.bgColor && lineBefore.inkColor, '首绘后背景色与字色已缓存');
        assert.equal(lineBefore.inkSampled, null, '纯色图没有文字像素，采不到原色才是对的');
        assert.equal(lineBefore.neutralTone, null);

        annot.setOverlayLoading(true);
        record.length = 0;
        patchTone = [240, 240, 240];
        annot.setOverlayStyle({inkMode: 'neutral', bgStrategy: 'blur'});

        const overlay = annot.getOverlay();
        assert.equal(overlay.inkMode, 'neutral');
        assert.equal(overlay.bgStrategy, 'blur');
        assert.equal(annot.isOverlayLoading(), true, '原地修改不丢 loading 等瞬态');
        // 模糊底读回的明暗分布（这里注入为亮色）决定字色：亮底 → 深色字；底已由模糊层绘制，不再铺色块
        const lineAfter = overlay.lines[0];
        assert.equal(fills(record).length, 0, '模糊底已绘制且无需 scrim，不应再铺色块');
        assert.equal(texts(record)[0].style, '#111111');
        assert.ok(lineAfter.blurTone, '模糊底的明暗分布已读回');
        assert.equal(lineAfter.bgColor, null, '模糊底不缓存色块');
        assert.equal(lineAfter.neutralTone.ink, '#111111', '中性字色按合成后的底重新计算');
    });

    test('样式未变化：不重绘、缓存保持', () => {
        const record = newSession([]);
        annot.setOverlay({lines: [freshLine()], mode: 'translated', inkMode: 'sampled', bgStrategy: 'average'});
        const toneBefore = annot.getOverlay().lines[0];
        record.length = 0;
        annot.setOverlayStyle({inkMode: 'sampled'});
        annot.setOverlayStyle({bgStrategy: 'average'});
        annot.setOverlayStyle({});
        assert.equal(record.length, 0, '不应有任何绘制');
        const toneAfter = annot.getOverlay().lines[0];
        assert.equal(toneAfter.bgColor, toneBefore.bgColor);
        assert.equal(toneAfter.inkSampled, toneBefore.inkSampled, '缓存对象原样保留');
    });

    test('只改背景策略时字色模式不变，缓存同样失效', () => {
        const record = newSession([]);
        annot.setOverlay({lines: [freshLine()], mode: 'translated', inkMode: 'sampled', bgStrategy: 'average'});
        record.length = 0;
        annot.setOverlayStyle({bgStrategy: 'solid'});
        assert.equal(annot.getOverlay().inkMode, 'sampled');
        assert.equal(fills(record)[0].style, 'rgba(255, 255, 255, 0.92)', '半透明板策略生效（缓存已清）');
    });

    test('无图层：无操作', () => {
        newSession([]);
        annot.setOverlayStyle({inkMode: 'neutral', bgStrategy: 'blur'});
        assert.equal(annot.getOverlay(), null);
    });

    test('非法取值不会写入图层', () => {
        newSession([]);
        annot.setOverlay({lines: [freshLine()], mode: 'translated', inkMode: 'neutral', bgStrategy: 'blur'});
        annot.setOverlayStyle({inkMode: '', bgStrategy: undefined});
        const overlay = annot.getOverlay();
        assert.equal(overlay.inkMode, 'neutral');
        assert.equal(overlay.bgStrategy, 'blur');
    });
});

describe('renderOverlaySnapshotTo：像素源', () => {
    test('显式传入的像素源优先于模块全局', () => {
        newSession([]);
        annot.reset(200, 100, makeImage(200, 100, [255, 255, 255]));   // 模块全局：纯白
        const record = [];
        annot.renderOverlaySnapshotTo(
            {mode: 'translated', bgStrategy: 'average', lines: [freshLine()]},
            makeCtx(record), 200, 100,
            {imageData: makeImage(200, 100, [0, 0, 0]), canvas: null});
        assert.equal(fills(record)[0].style, 'rgba(0, 0, 0, 0.95)', '底色采自显式像素源（黑），而非模块全局（白）');
    });

    test('不传像素源：回退模块全局（与会话同步的调用方）', () => {
        newSession([]);
        annot.reset(200, 100, makeImage(200, 100, [255, 255, 255]));
        const record = [];
        annot.renderOverlaySnapshotTo(
            {mode: 'translated', bgStrategy: 'average', lines: [freshLine()]},
            makeCtx(record), 200, 100);
        assert.equal(fills(record)[0].style, 'rgba(255, 255, 255, 0.95)');
    });

    test('空图层或无 mode：不绘制', () => {
        const record = [];
        annot.renderOverlaySnapshotTo(null, makeCtx(record), 10, 10, {imageData: null, canvas: null});
        annot.renderOverlaySnapshotTo({mode: null, lines: [freshLine()]}, makeCtx(record), 10, 10);
        assert.equal(record.length, 0);
    });
});

describe('createPixelSource', () => {
    test('画布尺寸随像素数据，采样数据原样携带', () => {
        const imageData = makeImage(7, 5, [1, 2, 3]);
        const source = annot.createPixelSource(imageData);
        assert.equal(source.imageData, imageData);
        assert.deepEqual([source.canvas.width, source.canvas.height], [7, 5]);
    });

    test('非法输入返回 null', () => {
        assert.equal(annot.createPixelSource(null), null);
        assert.equal(annot.createPixelSource({width: 0, height: 10}), null);
        assert.equal(annot.createPixelSource({width: 10, height: -1}), null);
    });
});
