//! 「翻译图层颜色渲染」的消费方接线契约（0.29.4）。
//!
//! index.js / ss-ocr.js / pin.html 是编排层，依赖 DOM 与 Tauri，Node 不可导入（与既有实践
//! 一致），这里用静态核对钉住以下约定：
//! 1. 三处消费方（实时叠加 / 「翻译并 pin」二次合成 / pin 右键「翻译图片」）都经
//!    resolveOverlayStyle 取样式，不再写死背景策略；
//! 2. 跨窗口合成链路显式传像素源，并在任何 await 之前取得任务快照（前端 spec §5.1）；
//! 3. 未引入未注册的 Tauri command（前端 spec §6.2.1：invoke 字面量须命中 generate_handler!）；
//! 4. 模块边界：配色/排版模块不碰 DOM，绘制模块不回读标注引擎状态；文件行数守在阈值内。

import {describe, test} from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

const here = new URL('./', import.meta.url);
const read = (rel) => fs.readFileSync(new URL(rel, here), 'utf8');
const lineCount = (src) => src.split(/\r?\n/).length - (src.endsWith('\n') ? 1 : 0);
const count = (src, needle) => src.split(needle).length - 1;
/** 去掉注释只留代码——避免注释里的文字（如“await 之后”）被源码核对误命中。 */
const codeOnly = (src) => src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/^[ \t]*\/\/.*$/gm, '');

const ssOcr = read('./ss-ocr.js');
const ssOutput = read('./ss-output.js');
const indexJs = read('./index.js');
const ssState = read('./ss-state.js');
const pinHtml = read('../../pin.html');
const engine = read('./annotation-engine.js');
const inkColor = read('./overlay-ink-color.js');
const inkEstimate = read('./overlay-ink-estimate.js');
const inkPlateau = read('./overlay-ink-plateau.js');
const inkPixels = read('./overlay-ink-pixels.js');
const textLayout = read('./overlay-text-layout.js');
const render = read('./overlay-render.js');

describe('三处消费方经 resolveOverlayStyle 取样式', () => {
    test('图层创建 ×2 与「翻译并 pin」的 jobOverlay 都带上配置样式，不再写死平均色', () => {
        assert.equal(count(ssOcr, '...overlayStyleFromConfig()'), 3, 'activateSilentOcrReading / activateOverlay / jobOverlay');
        assert.match(ssOcr, /return resolveOverlayStyle\(ss\.screenshotConfig\?\.translateOverlayStyle\)/,
            '配置值 → 样式只在 resolveOverlayStyle 换算');
        assert.doesNotMatch(ssOcr, /bgStrategy:\s*'average'/, '不应再写死平均色');
    });

    test('pin 窗口「翻译图片」读截图配置并换算样式', () => {
        assert.match(pinHtml, /invoke\('get_config_section', \{key: 'screenshot:config'\}\)/);
        assert.match(pinHtml, /annotEngine\.resolveOverlayStyle\(/);
        assert.match(pinHtml, /\.\.\.overlayStyle,/);
        assert.doesNotMatch(pinHtml, /bgStrategy:\s*'average'/, '不应再写死平均色');
    });

    test('截图窗口：默认值、加载归一与变更后套用到已有图层', () => {
        assert.match(ssState, /translateOverlayStyle:\s*'blurNeutral'/, '未加载到配置时默认安全档');
        assert.match(indexJs, /ss\.screenshotConfig\.translateOverlayStyle = val\.translateOverlayStyle === 'sampled'\s*\?\s*'sampled' : 'blurNeutral';/,
            '只有 sampled 是算法增强档，其余落安全默认');
        assert.equal(count(indexJs, 'applyOverlayStyleFromConfig();'), 1, '配置加载/重载后套用到已存在图层');
    });
});

describe('跨窗口合成链路显式传像素源', () => {
    test('composeTranslatedPinPng 把任务快照与解码位图交给嵌图渲染', () => {
        assert.ok(ssOutput.includes(
            'annot.renderOverlaySnapshotTo(overlay, ctx, width, height, {imageData: pixels, canvas: bitmap})'),
        '像素源须显式传入');
        assert.match(ssOutput, /const pixels = imageData \|\| ctx\.getImageData\(0, 0, width, height\);/,
            '兜底快照只在不传时从本画布读');
    });

    test('「翻译并 pin」在任何 await 之前取得像素快照并交给二次合成', () => {
        const code = codeOnly(ssOcr);
        const body = code.slice(code.indexOf('export async function doTranslateAndPin()'));
        const snapshotAt = body.indexOf('const jobImageData = annot.getCropImageData();');
        assert.ok(snapshotAt > 0, '应在任务启动处取得快照');
        assert.ok(snapshotAt < body.indexOf('await '), '快照必须早于第一个 await（之后会话可能已换图）');
        assert.match(body, /composeTranslatedPinPng\(\{[^}]*imageData: jobImageData,/);
    });

    test('pin 窗口给嵌图渲染的是独立像素源，而不是即将被绘制的目标画布', () => {
        assert.match(pinHtml, /annotEngine\.renderOverlaySnapshotTo\(jobOverlay, baseCtx,\s*baseCanvas\.width, baseCanvas\.height, annotEngine\.createPixelSource\(baseImageData\)\)/);
        assert.doesNotMatch(pinHtml, /annotEngine\.reset\(/, '不再靠 reset 往引擎塞会话全局像素');
    });
});

describe('Tauri command 契约（前端 spec §6.2.1）', () => {
    test('改动涉及的前端文件里 invoke 字面量全部已在 generate_handler! 注册', () => {
        const mainRs = read('../../../src/main.rs');
        const block = mainRs.slice(mainRs.indexOf('tauri::generate_handler!['));
        const registered = new Set([...block.matchAll(/app::commands::([a-z0-9_]+)/g)].map((m) => m[1]));
        assert.ok(registered.size > 400, `注册表解析异常：仅 ${registered.size} 项`);
        assert.ok(registered.has('get_config_section'), '新接的读取只用既有 command');
        for (const [name, src] of [['ss-ocr.js', ssOcr], ['pin.html', pinHtml], ['index.js', indexJs]]) {
            for (const m of src.matchAll(/invoke\(\s*['"]([a-z0-9_]+)['"]/g)) {
                assert.ok(registered.has(m[1]), `${name} 调用了未注册的 command: ${m[1]}`);
            }
        }
    });
});

describe('模块边界与行数', () => {
    test('配色与排版模块不碰 DOM / 画布状态', () => {
        for (const [name, src] of [['overlay-ink-color.js', inkColor], ['overlay-ink-estimate.js', inkEstimate],
            ['overlay-ink-plateau.js', inkPlateau], ['overlay-ink-pixels.js', inkPixels],
            ['overlay-text-layout.js', textLayout]]) {
            assert.doesNotMatch(src, /\bdocument\.|\bwindow\./, `${name} 不应依赖 DOM`);
        }
    });

    test('字色估计的分层单向依赖：像素底层 → 实心平台判别 → 估计器 → 配色', () => {
        const importsOf = (src) => [...codeOnly(src).matchAll(/from '\.\/(overlay-[\w-]+\.js)'/g)].map((m) => m[1]);
        assert.deepEqual(importsOf(inkPixels), [], '像素底层不依赖其它 overlay-* 模块');
        assert.deepEqual(importsOf(inkPlateau), ['overlay-ink-pixels.js']);
        assert.deepEqual(importsOf(inkEstimate).sort(), ['overlay-ink-pixels.js', 'overlay-ink-plateau.js']);
        assert.ok(importsOf(inkColor).includes('overlay-ink-estimate.js'));
    });

    test('绘制模块只吃显式像素源，不回读标注引擎', () => {
        const code = codeOnly(render);
        assert.doesNotMatch(code, /annotation-engine/, 'overlay-render.js 不应 import 标注引擎');
        assert.doesNotMatch(code, /cropImageData|cropSourceCanvas|overlayLayer\b/, '不应出现引擎的会话状态名');
    });

    test('文件行数守在阈值内', () => {
        assert.ok(lineCount(engine) <= 2000, `annotation-engine.js ${lineCount(engine)} 行`);
        assert.ok(lineCount(inkColor) <= 1000, `overlay-ink-color.js ${lineCount(inkColor)} 行`);
        assert.ok(lineCount(inkEstimate) <= 1000, `overlay-ink-estimate.js ${lineCount(inkEstimate)} 行`);
        assert.ok(lineCount(inkPlateau) <= 250, `overlay-ink-plateau.js ${lineCount(inkPlateau)} 行`);
        assert.ok(lineCount(inkPixels) <= 200, `overlay-ink-pixels.js ${lineCount(inkPixels)} 行`);
        assert.ok(lineCount(render) <= 600, `overlay-render.js ${lineCount(render)} 行`);
    });
});

describe('词框分组接线（0.29.5：无字符框的 OCR 路径按词估计字色）', () => {
    test('toOverlayLines → setOverlay → drawOverlay 一路把词框传到字色采样', () => {
        assert.match(engine, /if \(line\.charRects\) continue;\s*if \(!line\.wordRects\) line\.wordRects = \[\];/,
            '有字符框的行不用词框');
        assert.match(engine, /wordRects: Array\.isArray\(l\.wordRects\) \? l\.wordRects : null,/,
            'setOverlay 须把词框带进图层');
        assert.match(render, /sampleOriginalInkColorsFromPixels\(\s*src\.imageData, r, bg, line\.charRects, line\.wordRects, line\.srcText\)/,
            '绘制时须把词框与行原文交给字色采样');
    });

    test('把行交给嵌图的窗口保留 toOverlayLines 给出的全部字段', () => {
        assert.match(ssOcr, /lines: lines\.map\(\(l\) => \(\{\.\.\.l, dstText: null, bgColor: null, inkColor: null\}\)\)/,
            '「翻译并 pin」的 jobOverlay 以展开携带 charRects / wordRects');
        assert.match(pinHtml, /lines\.map\(\(ln, i\) => \(\{\s*\.\.\.ln,\s*dstText: translations\[i\] \|\| null,/);
        assert.match(ssOcr, /annot\.setOverlay\(\{\s*lines: jobOverlay\.lines\.map\(\(l\) => \(\{\.\.\.l\}\)\),/);
    });
});
