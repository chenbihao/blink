import {describe, test} from 'node:test';
import assert from 'node:assert';
import {readFileSync} from 'node:fs';

const html = readFileSync(new URL('../../pin.html', import.meta.url), 'utf8');

function bodyOf(name) {
    const start = html.indexOf(name);
    assert.ok(start >= 0, `找不到 ${name}`);
    const nextSection = html.indexOf('\n    // ──', start + name.length);
    return html.slice(start, nextSection >= 0 ? nextSection : html.length);
}

describe('Pin 复用会话隔离', () => {
    test('__blinkResetPin 与 __blinkClearPin 都先失效旧异步任务', () => {
        assert.match(bodyOf('window.__blinkResetPin = function'), /invalidatePinSession\(\)/);
        assert.match(bodyOf('window.__blinkClearPin = function'), /invalidatePinSession\(\)/);
    });

    test('OCR 与翻译在异步提交前校验会话代际', () => {
        assert.match(bodyOf('async function runPinOcr'), /generation !== pinSessionGeneration/);
        assert.match(bodyOf('async function translatePinImageOverlay'), /generation !== pinSessionGeneration/);
    });

    test('按 label 刷新携带当前图片 seq，前端入口也拒绝过期 seq', () => {
        assert.match(html, /screenshotPinRefreshByLabel\(translatedPng, myLabel, false, expectedSeq\)/);
        assert.match(bodyOf('window.__blinkRefreshPinImage = function'), /currentPinImageSeq\(\) !== expectedSeq/);
    });

    test('复位入口的实参与后端初始化脚本逐位对齐（借用预热窗口与冷建窗共用同一段脚本）', () => {
        const rust = readFileSync(
            new URL('../../../crates/blink-infra/src/platform/window/windows.rs', import.meta.url), 'utf8');
        const script = rust.match(/"window\.__blinkResetPin\(([^"]*)\);"/);
        assert.ok(script, '后端应经 __blinkResetPin 注入初始化状态');
        const args = script[1].split(',').map((part) => part.trim());
        const params = html.match(/window\.__blinkResetPin = function \(([^)]*)\)/)[1]
            .split(',').map((part) => part.trim());
        assert.equal(args.length, params.length, '实参个数与形参个数不一致：位置参数会错位');
        assert.deepEqual(args.slice(5, 7), ['{st}', '{sdpr}']);
        assert.deepEqual(params.slice(5, 7), ['showTranslating', 'sourceDpr']);
        // 「以翻译贴图打开」的意图随图片版本交给同一次初始化，事后投递会被会话重置清掉
        assert.equal(args.at(-1), '{auto}');
        assert.equal(params.at(-1), 'autoTranslate = false');
    });
});
