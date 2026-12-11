//! Pin 右键菜单交互链测试（源码断言，与 pin-session-lifecycle.test.mjs 同模式）。
//!
//! 背景：多屏实机上"右键展开菜单 / 左键取消菜单"偶发要按两次。定位到
//! 四个吃第一次点击的机制，此文件钉死它们的修复形态不被回归：
//! 1. suppressClick 永久布尔标志 → 限时窗口（suppressClickUntil）
//! 2. contextmenu 拖动后 200ms 静默窗口 → 80ms
//! 3. 右键落在已打开菜单上静默忽略 → 重定位
//! 4. 菜单 dismiss 等 click（松开才关，可能被吞）→ pointerdown 按下即关
//! 5. 小 pin 菜单显示不全 → 菜单打开期间临时扩窗（expandRectForMenu）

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

describe('Pin 右键菜单交互链', () => {
    test('suppressClick 是限时窗口而非永久布尔，过期不吞真实点击', () => {
        assert.doesNotMatch(html, /let suppressClick = false/, '不得存在永久 suppressClick 布尔标志');
        const clickHandler = bodyOf("document.addEventListener('click', (e) => {");
        assert.match(clickHandler, /Date\.now\(\) >= suppressClickUntil/, 'click 处理器按时间判断过期');
        assert.match(clickHandler, /suppressClickUntil = 0/, '吞掉一次后立即清零');
    });

    test('残余 click 吞除窗口在拖动结束两处设置（pointerup + watchdog）', () => {
        assert.equal(
            (html.match(/suppressClickUntil = Date\.now\(\) \+ 250/g) || []).length,
            2,
            'pointerup 与 dragEndWatchdog 各设置一次',
        );
    });

    test('contextmenu 拖动后静默窗口收窄到 80ms，右键落菜单上重定位', () => {
        const ctx = bodyOf("document.addEventListener('contextmenu', (e) => {");
        assert.match(ctx, /dragEndTime < 80/, '守卫收窄到 80ms');
        assert.doesNotMatch(ctx, /e\.target\.closest\('#ctx-menu'\)\) return/, '右键落菜单不得静默忽略');
        assert.match(ctx, /showCtxMenu\(e\.clientX, e\.clientY\)/, '右键统一走 showCtxMenu 重定位');
    });

    test('菜单 dismiss 走 pointerdown 按下即关，不依赖 click', () => {
        const pd = bodyOf("document.addEventListener('pointerdown', (e) => {");
        assert.match(pd, /isCtxOpen && !e\.target\.closest\('#ctx-menu'\)/, '菜单外左键按下即关');
        // 旧的 click-dismiss 监听必须移除（双通道会互相打架）
        assert.doesNotMatch(
            html,
            /document\.addEventListener\('click', \(e\) => \{\s*\n\s*if \(isCtxOpen && !e\.target\.closest\('#ctx-menu'\)\) \{\s*\n\s*hideCtxMenu\(\);/,
            '不得保留旧的 click dismiss 监听',
        );
    });

    test('原生拖动启动时收起菜单', () => {
        const pm = bodyOf("document.addEventListener('pointermove', (e) => {");
        assert.match(pm, /if \(isCtxOpen\) hideCtxMenu\(\)/, 'startDragging 前关菜单');
    });

    test('小 pin 菜单临时扩窗：commitWindowRect 与 reconcile 都应用 expandRectForMenu', () => {
        assert.match(bodyOf('function commitWindowRect'), /expandRectForMenu\(/, '提交矩形先扩窗');
        const rec = bodyOf('async function reconcileFromBackend');
        assert.match(rec, /expandRectForMenu\(result, ctxExpand/, 'reconcile 比较用扩窗后的矩形');
        assert.match(rec, /result\.imageScreenX \+ shiftX/, '扩窗平移期间图片坐标反推要加回 shift');
    });

    test('扩窗激活时菜单关闭还原窗口，会话重置清空扩窗状态', () => {
        const hide = bodyOf('function hideCtxMenu');
        assert.match(hide, /if \(ctxExpand\)/, '只在扩窗激活时还原');
        assert.match(hide, /commitWindowRect\(\)/, '还原要提交常规矩形');
        assert.match(bodyOf('window.__blinkResetPin = function'), /resetCtxExpansion\(\)/, '重置入口清扩窗');
        assert.match(bodyOf('window.__blinkClearPin = function'), /resetCtxExpansion\(\)/, '回收入口清扩窗');
    });

    test('mini 动画与 DPI 切换前先收菜单', () => {
        assert.match(bodyOf('function enterMiniMode'), /if \(isCtxOpen\) hideCtxMenu\(\)/, 'enterMini 先关菜单');
        assert.match(bodyOf('function exitMiniMode'), /if \(isCtxOpen\) hideCtxMenu\(\)/, 'exitMini 先关菜单');
        assert.match(bodyOf('tauriWin.onScaleChanged'), /if \(isCtxOpen\) hideCtxMenu\(\)/, 'DPI 变化先还原扩窗');
    });

    test('扩窗期间图片视觉位置不动（pad + shift CSS 补偿）', () => {
        assert.match(bodyOf('function setImgAnchor'), /PIN_PAD_CSS \+ menuShiftCss\.x/, '图片锚点含平移补偿');
        assert.match(bodyOf('function pinTextLayerGeometry'), /PIN_PAD_CSS \+ menuShiftCss\.x/, '文字图层 pad 同步补偿');
        assert.match(bodyOf('function updatePinIndicatorPosition'), /PIN_PAD_CSS \+ menuShiftCss\.x/, '指示器中心同步补偿');
    });
});

//! 0.31.3：贴图菜单由内容动作目录驱动（phase 0.31 §5.4）——菜单项不再是一份
//! 静态 DOM 加硬编码中文；出不出、文案、先后归目录，本地项与状态文案走 i18n。
describe('贴图菜单由内容动作目录驱动', () => {
    test('静态菜单项与硬编码的菜单文案已移除', () => {
        const menu = readFileSync(new URL('pin-menu.js', import.meta.url), 'utf8');
        const zh = readFileSync(new URL('../i18n/zh.js', import.meta.url), 'utf8');
        const en = readFileSync(new URL('../i18n/en.js', import.meta.url), 'utf8');
        assert.doesNotMatch(html, /<button id="ctx-/, '菜单行在打开时由目录与本地项构建');
        for (const label of ['编辑图片', '识别文字', '翻译图片', '保存到剪贴板', '另存为', '重置缩放', '关闭识别', '还原原图', '翻译中']) {
            assert.doesNotMatch(html, new RegExp(`>${label}<`), `不得硬编码菜单文案「${label}」`);
            assert.doesNotMatch(menu, new RegExp(`["']${label}["']`), `菜单模块不得硬编码「${label}」`);
        }
        // 本地项与状态文案走 i18n（中英两份字典都有）；目录标题由后端按界面语言下发。
        for (const key of ['pin.menu.copy_selection', 'pin.menu.reset_zoom', 'pin.menu.close',
            'pin.menu.close_ocr', 'pin.menu.restore_original', 'pin.menu.translating']) {
            assert.match(menu, new RegExp(`t\\("${key}"\\)`), `菜单文案取 ${key}`);
            assert.match(zh, new RegExp(`"${key}": "`), `中文缺 ${key}`);
            assert.match(en, new RegExp(`"${key}": "`), `英文缺 ${key}`);
        }
        // 贴图窗口自己的提示同样走 i18n。
        for (const key of ['pin.toast.no_text_skip_translate', 'pin.toast.image_not_ready',
            'pin.toast.ocr_failed', 'pin.toast.translate_failed', 'pin.stage.changed',
            'pin.stage.failed', 'pin.stage.hide_failed']) {
            assert.match(html, new RegExp(`"${key}"`), `提示取 ${key}`);
            assert.match(zh, new RegExp(`"${key}": "`), `中文缺 ${key}`);
            assert.match(en, new RegExp(`"${key}": "`), `英文缺 ${key}`);
        }
        assert.doesNotMatch(html, /quick-panel\/strings\.js/, '贴图窗口不再借快捷面板的文案表');
    });

    test('先出本地项与占位行，目录回流前校验菜单仍是同一次打开', () => {
        const show = bodyOf('async function showCtxMenu');
        assert.match(show, /renderCtxMenu\(mini \? \[\] : undefined, false\)[\s\S]*getContentActions\(pinContent\(myLabel, version\)\)/,
            'mini 态不取目录；其余先渲染再取目录');
        assert.match(show, /if \(!isCurrentMenu\(request, session\)\) return;[\s\S]*renderCtxMenu\(actions, failed\)/,
            '目录迟到时菜单已关 / 被取代 / 换图则丢弃回流');
        assert.match(bodyOf('function isCurrentMenu'), /request === ctxMenuRequest && session === pinSessionGeneration && isCtxOpen/);
        // 关闭与会话重置都会作废在途的打开。
        assert.match(bodyOf('function hideCtxMenu'), /ctxMenuRequest\+\+/);
        assert.match(bodyOf('function resetCtxExpansion'), /ctxMenuRequest\+\+/);
        // 本地项不依赖目录：占位行与失败态由菜单行模块给出。
        assert.match(bodyOf('function renderCtxMenu'), /renderPinMenu\(ctxMenu, pinMenuRows\(/);
    });

    test('点击统一分发：需要窗口状态的目录项由窗口自己执行，其余交给内容动作集', () => {
        assert.match(html, /ctxMenu\.addEventListener\('click', \(e\) => \{[\s\S]*?runMenuAction\(button\.dataset\.action\);/,
            '菜单点击按 data-action 分发');
        const dispatch = bodyOf('function runMenuAction');
        for (const local of ['image.ocr', 'image.translate', 'image.stage_quick_panel']) {
            assert.match(dispatch, new RegExp(`id === '${local}'`), `${local} 由贴图窗口自己执行`);
        }
        assert.match(dispatch, /runCatalogAction\(id\)/, '其余目录动作交给内容动作集');
        const catalog = bodyOf('function runCatalogAction');
        assert.match(catalog, /runContentActionOn\(pinContent\(myLabel, version\), id,/, '只传窗口与图片版本，不传图片字节');
        assert.match(catalog, /if \(id === 'pin.edit'\) exitPinTextLayer\(\)/, '进编辑器前清文字图层');
        // 旧的专用命令封装不再被调用。
        assert.doesNotMatch(html, /pinSaveAs\(|pinSaveClipboard\(|openImageEditorFromPin\(/);
    });

    test('以翻译贴图打开：请求等图片解码完成再执行，回收时作废', () => {
        const request = bodyOf('window.__blinkTranslatePin = function');
        assert.match(request, /autoTranslateRequested = true;/);
        assert.match(request, /maybeAutoTranslate\(\)/);
        assert.match(bodyOf('function maybeAutoTranslate'), /!autoTranslateRequested \|\| !pinImageReady/, '图片没就绪不执行');
        assert.match(html.slice(html.indexOf("img.addEventListener('load'"), html.indexOf("img.addEventListener('error'")),
            /maybeAutoTranslate\(\)/, '图片加载完成后承接等待中的请求');
        const clear = bodyOf('window.__blinkClearPin = function');
        assert.match(clear, /autoTranslateRequested = false;/, '回收后不再承接上一张图的请求');
        // 刚贴出就识别 / 翻译：先等图片就绪再取像素。
        assert.match(bodyOf('async function runPinOcr'), /await whenPinImageReady\(\)/);
        assert.match(bodyOf('async function translatePinImageOverlay'), /await whenPinImageReady\(\)/);
    });
});
