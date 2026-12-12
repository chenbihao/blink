//! Pin 右键菜单交互链测试。
//!
//! 前半（源码断言，与 pin-session-lifecycle.test.mjs 同模式）钉住 pin.html 里与菜单
//! 交织的拖动 / 点击抑制形态，以及窗口侧的接线；后半是菜单生命周期模块
//! （pin-ctx-menu.js）的行为测试：一次打开冻结的票据如何约束目录回流、扩窗避让与
//! 点击分发，用测试控制的 deferred 驱动真实异步，不靠读源码。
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
import vm from 'node:vm';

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
        assert.match(ctx, /ctxMenu\.show\(e\.clientX, e\.clientY\)/, '右键统一走菜单控制器重定位');
    });

    test('菜单 dismiss 走 pointerdown 按下即关，不依赖 click', () => {
        const pd = bodyOf("document.addEventListener('pointerdown', (e) => {");
        assert.match(pd, /ctxMenu\.isOpen\(\) && !e\.target\.closest\('#ctx-menu'\)/, '菜单外左键按下即关');
        // 旧的 click-dismiss 监听必须移除（双通道会互相打架）
        assert.doesNotMatch(
            html,
            /document\.addEventListener\('click', \(e\) => \{\s*\n\s*if \(ctxMenu\.isOpen\(\) && !e\.target\.closest\('#ctx-menu'\)\) \{\s*\n\s*ctxMenu\.hide\(\);/,
            '不得保留旧的 click dismiss 监听',
        );
    });

    test('原生拖动启动时收起菜单', () => {
        const pm = bodyOf("document.addEventListener('pointermove', (e) => {");
        assert.match(pm, /nativeDragActive = true;\s*\n\s*ctxMenu\.hide\(\);/, 'startDragging 前关菜单');
    });

    test('小 pin 菜单临时扩窗：commitWindowRect 与 reconcile 都应用 expandRectForMenu', () => {
        assert.match(bodyOf('function commitWindowRect'), /expandRectForMenu\(/, '提交矩形先扩窗');
        const rec = bodyOf('async function reconcileFromBackend');
        assert.match(rec, /expandRectForMenu\(result, ctxMenu\.expansion\(\), newDpr\)/, 'reconcile 比较用扩窗后的矩形');
        assert.match(rec, /result\.imageScreenX \+ shiftX/, '扩窗平移期间图片坐标反推要加回 shift');
    });

    test('会话重置（复位 / 回收）清掉菜单与扩窗状态', () => {
        assert.match(bodyOf('window.__blinkResetPin = function'), /ctxMenu\.reset\(\);/, '重置入口清菜单');
        assert.match(bodyOf('window.__blinkClearPin = function'), /ctxMenu\.reset\(\);/, '回收入口清菜单');
    });

    test('mini 动画与 DPI 切换前先收菜单', () => {
        assert.match(bodyOf('function enterMiniMode'), /ctxMenu\.hide\(\);/, 'enterMini 先关菜单');
        assert.match(bodyOf('function exitMiniMode'), /ctxMenu\.hide\(\);/, 'exitMini 先关菜单');
        assert.match(bodyOf('tauriWin.onScaleChanged'), /ctxMenu\.hide\(\);/, 'DPI 变化先还原扩窗');
    });

    test('扩窗期间图片视觉位置不动（pad + shift CSS 补偿）', () => {
        assert.match(bodyOf('function setImgAnchor'), /PIN_PAD_CSS \+ shift\.x/, '图片锚点含平移补偿');
        assert.match(bodyOf('function pinTextLayerGeometry'), /PIN_PAD_CSS \+ shift\.x/, '文字图层 pad 同步补偿');
        assert.match(bodyOf('function updatePinIndicatorPosition'), /PIN_PAD_CSS \+ shift\.x/, '指示器中心同步补偿');
    });
});

// ── 窗口侧接线（源码断言）──────────────────────────────────────────────────

describe('贴图窗口与菜单模块的接线', () => {
    test('菜单的开关与票据不在 pin.html 里：旧的内联菜单状态已移除', () => {
        assert.match(html, /import \{createPinCtxMenu\} from "\.\/js\/pin\/pin-ctx-menu\.js";/);
        assert.doesNotMatch(html, /isCtxOpen|hideCtxMenu|showCtxMenu|resetCtxExpansion|ctxExpand|menuShiftCss/,
            '菜单生命周期（开关 / 票据 / 扩窗状态）归 pin-ctx-menu.js');
    });

    test('票据取自会话代次与图片版本；扩窗、目录与点击都经窗口侧的能力', () => {
        const host = bodyOf('const ctxMenu = createPinCtxMenu(ctxMenuEl, {');
        assert.match(host, /content: \(\) => \(\{session: pinSessionGeneration, version: currentPinImageSeq\(\)\}\)/);
        assert.match(host, /load: async \(version\) =>\s*\n\s*version === null \? \[\] : getContentActions\(pinContent\(myLabel, version\)\)/,
            '目录按票据上的图片版本取');
        assert.match(host, /run: runMenuAction,/, '点击分发给窗口');
        assert.match(host, /applyExpansion: \(\) => \{[\s\S]*?commitWindowRect\(\);/, '扩窗生效后提交窗口矩形');
        assert.match(host, /collapse: \(\) => \{[\s\S]*?commitWindowRect\(\);/, '关闭菜单还原窗口');
        // 行状态里不含目录与失败位——那两个由菜单模块按回流进度给
        const state = host.slice(host.indexOf('state: () => ({'), host.indexOf('viewport: () =>'));
        assert.doesNotMatch(state, /actions|failed/);
    });

    test('原地换图即关菜单：旧行是对着上一张图出的', () => {
        const refresh = bodyOf('window.__blinkRefreshPinImage = function');
        assert.match(refresh, /currentPinImageSeq\(\) !== expectedSeq/, '过期刷新先丢弃');
        const hideAt = refresh.indexOf('ctxMenu.hide();');
        assert.ok(hideAt >= 0 && hideAt < refresh.indexOf('img.src = dataUrl'), '换图前先关菜单');
    });

    test('点击分发：本地项直接执行；识别 / 翻译 / 暂存先复核门禁；其余交给内容动作集', () => {
        const localIds = bodyOf('const PIN_LOCAL_ACTIONS = new Set([');
        assert.match(localIds.slice(0, localIds.indexOf(']);')),
            /CONTENT_ACTION\.ocr, CONTENT_ACTION\.translate, CONTENT_ACTION\.stageQuickPanel/,
            '由贴图窗口自己执行的目录动作');
        const dispatch = bodyOf('function runMenuAction');
        assert.match(dispatch, /id === PIN_MENU\.closeOcr\) \{\s*\n\s*exitPinTextLayer\(\);/, '关闭识别是本地项');
        assert.match(dispatch, /id === PIN_MENU\.restoreOriginal\) \{\s*\n\s*restorePinOriginal\(ticket\);/,
            '还原原图是本地项，带票据');
        assert.match(dispatch, /PIN_LOCAL_ACTIONS\.has\(id\)\) \{\s*\n\s*runPinLocalAction\(id, ticket\);/);
        assert.match(dispatch, /else \{\s*\n\s*runCatalogAction\(id, ticket\);/, '其余目录动作交给内容动作集');
        // 旧的专用命令封装不再被调用。
        assert.doesNotMatch(html, /pinSaveAs\(|pinSaveClipboard\(|openImageEditorFromPin\(/);
    });

    test('贴图窗口自己执行的目录动作：开始前对着同一张图再取一次目录，行已不在就不执行', () => {
        const local = bodyOf('async function runPinLocalAction');
        assert.match(local, /getContentActions\(pinContent\(myLabel, ticket\.version\)\)/, '复核用的是票据上的图片版本');
        assert.match(local, /if \(!isTicketCurrent\(ticket\)\) return;\s*\n\s*\/\/ 读不出目录时同样不执行，但按加载失败如实提示，不说成「已不可用」。\s*\n\s*if \(listed !== true\) \{\s*\n\s*showPinToast\(t\(listed === false \? "content\.action_unavailable" : "content\.failed"\)\);\s*\n\s*return;/,
            '复核期间换图 / 复位不再开始；行已不在与目录读不出都不执行，提示分开');
        const check = local.indexOf('getContentActions(');
        assert.ok(check >= 0 && check < local.indexOf('translatePinImageOverlay('), '复核在分派之前');
        assert.match(local, /translatePinImageOverlay\(ticket\.version\)/);
        assert.match(local, /stageImageToPanel\(ticket\.version\)/);
    });

    test('交给内容动作集的动作：句柄、结果承接与让位都用发起时冻结的身份', () => {
        const catalog = bodyOf('function runCatalogAction');
        assert.match(catalog, /runContentActionOn\(pinContent\(myLabel, ticket\.version\), id, \{/,
            '只传窗口与打开时冻结的图片版本，不传图片字节');
        assert.match(catalog, /handoff: \(\) => \{[\s\S]*?if \(id === CONTENT_ACTION\.pinEdit && isTicketCurrent\(ticket\)\) exitPinTextLayer\(\);/,
            '编辑器确实打开后、且贴图还是发起时那一张图，才清文字图层（结果迟到时替换图上的层属于新图）');
        assert.doesNotMatch(catalog, /exitPinTextLayer\(\);\s*\n\s*runContentActionOn/,
            '不得在目录调用前就清文字图层（编辑器打开失败会白丢图层）');
        assert.match(catalog, /const live = \(\) => ticket\.session === pinSessionGeneration;/);
        assert.match(catalog, /if \(message && live\(\)\) showPinToast\(message\);/, '提示不落到别的贴图会话上');
        assert.match(catalog, /if \(live\(\)\) showPinToast\(commandErrorText\(error, t\("action\.failed"\)\)\);/);
        assert.match(bodyOf('function isTicketCurrent'), /ticket\.session === pinSessionGeneration && ticket\.version === currentPinImageSeq\(\)/);
    });

    test('原地替换、还原与暂存都只认发起时那一张图', () => {
        assert.match(bodyOf('async function translatePinImageOverlay'),
            /async function translatePinImageOverlay\(version = currentPinImageSeq\(\)\)[\s\S]*?const expectedSeq = version;/,
            '翻译覆盖：菜单发起用票据版本，自动翻译用当前图');
        assert.match(bodyOf('async function restorePinOriginal'),
            /async function restorePinOriginal\(ticket\)[\s\S]*?const expectedSeq = ticket\.version;\s*\n\s*if \(currentPinImageSeq\(\) !== expectedSeq\) return;/);
        assert.match(bodyOf('async function stageImageToPanel'), /async function stageImageToPanel\(version\)/);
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
        for (const key of ['content.action_unavailable', 'pin.toast.no_text_skip_translate', 'pin.toast.image_not_ready',
            'pin.toast.ocr_failed', 'pin.toast.translate_failed', 'pin.stage.changed',
            'pin.stage.failed', 'pin.stage.hide_failed']) {
            assert.match(html, new RegExp(`"${key}"`), `提示取 ${key}`);
            assert.match(zh, new RegExp(`"${key}": "`), `中文缺 ${key}`);
            assert.match(en, new RegExp(`"${key}": "`), `英文缺 ${key}`);
        }
        assert.doesNotMatch(html, /quick-panel\/strings\.js/, '贴图窗口不再借快捷面板的文案表');
    });
});

//! 以翻译贴图打开（内容动作 `image.translate` 在非贴图面上的落点）：翻译由贴图窗口
//! 在自己的会话里做，意图必须随图片版本交给同一次初始化。
describe('以翻译贴图打开', () => {
    test('意图随 __blinkResetPin 的同一次初始化进来，落在会话重置之后，不再事后投递', () => {
        const reset = bodyOf('window.__blinkResetPin = function');
        assert.match(reset, /restoredZoom = 1, autoTranslate = false\) \{/, '复位入口的末位参数是自动翻译意图');
        assert.match(reset, /if \(autoTranslate\) requestAutoTranslate\(\);/, '换好新图后承接意图');
        assert.ok(reset.indexOf('invalidatePinSession()') < reset.indexOf('if (autoTranslate) requestAutoTranslate();'),
            '意图在同一次初始化的会话重置之后登记，不会被清掉');
        // 冷建窗时宿主的投递可能先于窗口自己的初始化到达、随后被会话重置清掉，
        // 窗口停在「翻译中」——事后投递的入口在前后端都已移除。
        assert.doesNotMatch(html, /__blinkTranslatePin/);
        const media = readFileSync(new URL('../../../src/app/commands/search/media.rs', import.meta.url), 'utf8');
        assert.doesNotMatch(media, /__blinkTranslatePin|eval_when_window_ready/);
    });

    test('请求等图片解码完成再执行，回收时作废', () => {
        const request = bodyOf('function requestAutoTranslate');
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

    test('图片迟迟不就绪 / 加载失败：按「图片未就绪」提示收尾，不让「翻译中」挂死', () => {
        // 请求在图片就绪前挂超时：到点丢弃请求、收起指示器、提示未就绪
        const request = bodyOf('function requestAutoTranslate');
        assert.match(request, /cancelAutoTranslateTimer\(\);[\s\S]*?autoTranslateTimer = setTimeout\(/, '重复请求先作废旧定时器');
        assert.match(request, /IMAGE_READY_TIMEOUT_MS/, '未就绪等待有上限');
        assert.match(request, /autoTranslateRequested = false;[\s\S]*?hideTranslatingIndicator\(\);[\s\S]*?showPinToast\(t\("pin\.toast\.image_not_ready"\)\)/,
            '超时收尾：清请求 → 收指示器 → 提示未就绪');
        // 承接执行（maybeAutoTranslate）与作废路径都要收掉定时器
        assert.match(bodyOf('function maybeAutoTranslate'), /cancelAutoTranslateTimer\(\);\s*\n\s*autoTranslateRequested = false;/);
        assert.match(bodyOf('function invalidatePinSession'), /autoTranslateRequested = false;\s*\n\s*cancelAutoTranslateTimer\(\);/,
            '会话作废（重置 / 回收 / 关闭）一并丢请求与定时器');
        // 图片加载失败：请求在则提示未就绪，同样收定时器
        const errorSlice = html.slice(html.indexOf("img.addEventListener('error'"), html.indexOf('function whenPinImageReady'));
        assert.match(errorSlice, /if \(autoTranslateRequested\) \{\s*\n\s*showPinToast\(t\("pin\.toast\.image_not_ready"\)\)/);
        assert.match(errorSlice, /cancelAutoTranslateTimer\(\);/);
        // 等待解码的 Promise 超时 / 出错改为拒绝并带 imageNotReady 标记，调用方据此换提示
        const ready = bodyOf('function whenPinImageReady');
        assert.match(ready, /error\.imageNotReady = true;/);
        assert.match(ready, /reject\(error\);/, '等不到解码按未就绪拒绝，不放行去取空白像素');
        const toPng = bodyOf('function pinImageToPng');
        assert.match(toPng, /!img\.src \|\| !pinImageReady/, '未解码的图不进 drawImage');
        assert.match(toPng, /error\.imageNotReady = true;/);
        // 两个调用方按标记换文案，finally 收指示器 / 忙碌位的语义不变
        assert.match(bodyOf('async function runPinOcr'), /e\?\.imageNotReady\s*\?\s*t\("pin\.toast\.image_not_ready"\)/);
        assert.match(bodyOf('async function translatePinImageOverlay'), /e\?\.imageNotReady\s*\?\s*t\("pin\.toast\.image_not_ready"\)/);
    });
});

// ── 菜单生命周期模块的行为（pin-ctx-menu.js）────────────────────────────────

const strip = source => source
    .replace(/^import[\s\S]*?from\s+["'][^"']+["'];\s*/gm, '')
    .replace(/^export /gm, '');

/** 菜单相关的四个模块放进同一个 vm 上下文求值（与 pin-menu.test.mjs 同法）。 */
function loadMenuModules() {
    const context = vm.createContext({
        // 只回 key：断言的是“哪一行”，不是译文
        t: key => key,
        document: {createElement: tag => ({tag, dataset: {}})},
    });
    for (const file of ['../shared/content-menu.js', './pin-menu.js', './ctx-menu-catalog.js', './pin-ctx-menu.js']) {
        vm.runInContext(strip(readFileSync(new URL(file, import.meta.url), 'utf8')), context);
    }
    return vm.runInContext('({createPinCtxMenu, PIN_MENU})', context);
}

const {createPinCtxMenu, PIN_MENU} = loadMenuModules();

/** 手动 resolve 的 deferred：测试控制目录与扩窗避让何时回来。 */
function deferred() {
    let resolve;
    const promise = new Promise((res) => {
        resolve = res;
    });
    return {promise, resolve};
}

/** 让已经排队的微任务跑完。 */
const flush = () => new Promise((resolve) => setImmediate(resolve));

/** 菜单容器替身：记录每次渲染出的行，`hidden` 跟随 classList。 */
function fakeMenu() {
    const menu = {
        hidden: true,
        renders: [],
        listeners: {},
        style: {},
        rect: {width: 120, height: 60},
        classList: {
            add: (name) => {
                if (name === 'hidden') menu.hidden = true;
            },
            remove: (name) => {
                if (name === 'hidden') menu.hidden = false;
            },
        },
        getBoundingClientRect: () => menu.rect,
        replaceChildren(...nodes) {
            menu.renders.push(nodes);
        },
        addEventListener(type, listener) {
            menu.listeners[type] = listener;
        },
    };
    /** 每次渲染出的动作行 id（占位 / 失败行是 null），分隔线不计。 */
    menu.renderedIds = () => menu.renders.map((nodes) =>
        nodes.filter((node) => node.tag === 'button').map((node) => node.dataset.action ?? null));
    return menu;
}

/** 在菜单上点一行：`actionId` 为 null 表示点在菜单空白处。 */
function click(menu, actionId, disabled = false) {
    menu.listeners.click({
        target: {
            closest: () => (actionId === null ? null : {dataset: {action: actionId}, disabled}),
        },
    });
}

/** 窗口侧能力替身：贴图 {session: 1, version: 5}，视口 300×200 放得下菜单，目录有两行。 */
function fakeHost() {
    const host = {
        calls: [],
        pin: {session: 1, version: 5},
        windowState: {mini: false},
        size: {width: 300, height: 200},
        catalog: [{id: 'image.ask_ai'}, {id: 'image.save_as'}],
        content: () => ({...host.pin}),
        state: () => host.windowState,
        viewport: () => host.size,
        load: async (version) => {
            host.calls.push(['load', version]);
            return host.catalog;
        },
        avoidEdges: async () => ({x: 0, y: 0, cssX: 0, cssY: 0}),
        applyExpansion: () => {
            host.calls.push(['applyExpansion']);
        },
        collapse: () => {
            host.calls.push(['collapse']);
        },
        run: (id, ticket) => {
            host.calls.push(['run', id, {...ticket}]);
        },
        onCatalogError: (error) => {
            host.calls.push(['error', error]);
        },
    };
    const only = (name) => host.calls.filter((call) => call[0] === name);
    return Object.assign(host, {only});
}

const LOCAL_AND_MANAGE = ['pin.reset_zoom', 'pin.close'];

describe('贴图菜单生命周期（pin-ctx-menu.js）', () => {
    test('打开：本地项与占位行立即出现，目录按打开时冻结的图片版本取，到达后原地更新', async () => {
        const menu = fakeMenu();
        const host = fakeHost();
        const ctl = createPinCtxMenu(menu, host);
        await ctl.show(10, 20);
        assert.equal(ctl.isOpen(), true);
        assert.equal(menu.hidden, false);
        assert.deepEqual(host.only('load'), [['load', 5]], '目录按票据上的图片版本取');
        assert.deepEqual(menu.renderedIds(), [
            [null, ...LOCAL_AND_MANAGE],
            ['image.ask_ai', 'image.save_as', ...LOCAL_AND_MANAGE],
        ], '先出占位行，目录到了原地把内容段换掉；管理项两次都在');
        assert.equal(menu.style.left, '10px');
        assert.equal(menu.style.top, '20px');
    });

    test('菜单贴边时钳制进窗口可视区域', async () => {
        const menu = fakeMenu();
        const ctl = createPinCtxMenu(menu, fakeHost());
        await ctl.show(250, 180);
        assert.equal(menu.style.left, '176px', '右越界 → 左移到视口右沿留 4px');
        assert.equal(menu.style.top, '136px', '下越界 → 上移到视口下沿留 4px');
    });

    test('mini 态只出管理项，不取目录', async () => {
        const menu = fakeMenu();
        const host = fakeHost();
        host.windowState = {mini: true};
        await createPinCtxMenu(menu, host).show(0, 0);
        assert.deepEqual(menu.renderedIds(), [LOCAL_AND_MANAGE]);
        assert.deepEqual(host.calls, []);
    });

    test('目录读取失败：上报错误、换失败态行，菜单仍开着、本地项仍在', async () => {
        const menu = fakeMenu();
        const host = fakeHost();
        const failure = new Error('catalog unreachable');
        host.load = async () => {
            throw failure;
        };
        const ctl = createPinCtxMenu(menu, host);
        await ctl.show(10, 20);
        assert.deepEqual(host.only('error'), [['error', failure]]);
        assert.deepEqual(menu.renderedIds().at(-1), [null, ...LOCAL_AND_MANAGE]);
        assert.equal(menu.renders.at(-1)[0].textContent, 'content.failed');
        assert.equal(menu.renders.at(-1)[0].disabled, true);
        assert.equal(ctl.isOpen(), true);
    });

    test('目录在途：菜单被关闭、被下一次右键取代、贴图复位或原地换图，迟到的目录都不渲染', async () => {
        const cases = [
            ['关闭', (ctl, host) => ctl.hide(), ctl => assert.equal(ctl.isOpen(), false)],
            ['复位（会话代次变了）', (ctl, host) => {
                host.pin.session += 1;
            }, ctl => assert.equal(ctl.isOpen(), true, '复位由宿主另行调 reset')],
            ['原地换图（图片版本变了）', (ctl, host) => {
                host.pin.version += 1;
            }, ctl => assert.equal(ctl.isOpen(), true, '换图由宿主另行调 hide')],
        ];
        for (const [name, interrupt, after] of cases) {
            const menu = fakeMenu();
            const host = fakeHost();
            const gate = deferred();
            host.load = () => gate.promise;
            const ctl = createPinCtxMenu(menu, host);
            const opening = ctl.show(10, 20);
            await flush();
            const rendersBefore = menu.renders.length;
            interrupt(ctl, host);
            gate.resolve([{id: 'image.ask_ai'}]);
            await opening;
            assert.equal(menu.renders.length, rendersBefore, `${name}：迟到的目录不渲染`);
            after(ctl);
        }

        // 被下一次右键取代：旧打开的目录迟到不渲染，新打开的照常更新
        const menu = fakeMenu();
        const host = fakeHost();
        const gates = [];
        host.load = () => {
            const gate = deferred();
            gates.push(gate);
            return gate.promise;
        };
        const ctl = createPinCtxMenu(menu, host);
        const first = ctl.show(1, 1);
        const second = ctl.show(2, 2);
        await flush();
        await first;
        assert.equal(gates.length, 1, '旧打开在首屏排版后已被取代：连目录都不再取');
        assert.deepEqual(menu.renderedIds(), [[null, ...LOCAL_AND_MANAGE], [null, ...LOCAL_AND_MANAGE]],
            '旧打开不渲染目录');
        gates[0].resolve([{id: 'image.save_as'}]);
        await second;
        assert.deepEqual(menu.renderedIds().at(-1), ['image.save_as', ...LOCAL_AND_MANAGE],
            '新打开的目录照常更新');
    });

    test('放不下时先避让再扩窗；避让期间菜单被关闭则不扩', async () => {
        const menu = fakeMenu();
        const host = fakeHost();
        menu.rect = {width: 280, height: 190};
        host.size = {width: 100, height: 50};
        host.avoidEdges = async (cssW, cssH) => {
            host.calls.push(['avoidEdges', cssW, cssH]);
            return {x: 40, y: 8, cssX: 20, cssY: 4};
        };
        host.applyExpansion = () => {
            host.calls.push(['applyExpansion']);
            // 窗口已扩大：视口随之变大
            host.size = {width: 288, height: 198};
        };
        const ctl = createPinCtxMenu(menu, host);
        await ctl.show(10, 20);
        assert.deepEqual(host.calls, [['avoidEdges', 288, 198], ['applyExpansion'], ['load', 5]],
            '目标尺寸 = 菜单 + 两侧留白，避让结果回来才生效，然后才取目录');
        assert.deepEqual({...ctl.expansion()}, {cssW: 288, cssH: 198, shiftX: 40, shiftY: 8});
        assert.deepEqual({...ctl.shift()}, {x: 20, y: 4});
        assert.equal(menu.style.left, '4px', '扩窗后仍钳制在视口内');
        assert.equal(menu.style.top, '4px');

        const staleMenu = fakeMenu();
        staleMenu.rect = {width: 280, height: 190};
        const staleHost = fakeHost();
        staleHost.size = {width: 100, height: 50};
        const gate = deferred();
        staleHost.avoidEdges = () => gate.promise;
        const staleCtl = createPinCtxMenu(staleMenu, staleHost);
        const opening = staleCtl.show(10, 20);
        await flush();
        staleCtl.hide();
        gate.resolve({x: 40, y: 8, cssX: 20, cssY: 4});
        await opening;
        assert.deepEqual(staleHost.calls, [], '菜单已关：不扩窗也不取目录');
        assert.equal(staleCtl.expansion(), null);
    });

    test('关闭：扩窗激活时才还原窗口；会话重置只清状态、不做还原提交', async () => {
        const menu = fakeMenu();
        const host = fakeHost();
        menu.rect = {width: 280, height: 190};
        host.size = {width: 100, height: 50};
        const ctl = createPinCtxMenu(menu, host);
        await ctl.show(10, 20);
        assert.deepEqual(host.only('collapse'), [], '打开过程不还原');
        assert.notEqual(ctl.expansion(), null);

        ctl.hide();
        assert.deepEqual(host.only('collapse'), [['collapse']], '关闭时还原窗口');
        assert.equal(ctl.expansion(), null);
        assert.deepEqual({...ctl.shift()}, {x: 0, y: 0});
        assert.equal(menu.hidden, true);
        assert.equal(ctl.isOpen(), false);
        ctl.hide();
        assert.equal(host.only('collapse').length, 1, '没开着再关一次：不再还原');

        host.size = {width: 100, height: 50};
        await ctl.show(10, 20);
        assert.notEqual(ctl.expansion(), null, '扩窗再次生效');
        const callsBefore = host.calls.length;
        ctl.reset();
        assert.equal(host.calls.length, callsBefore, '会话重置不调宿主——调用方随后按新状态提交窗口矩形');
        assert.equal(ctl.expansion(), null);
        assert.equal(ctl.isOpen(), false);
        assert.equal(menu.hidden, true);
    });

    test('点击：交给宿主的是打开时冻结的会话与图片版本；点击即关', async () => {
        const menu = fakeMenu();
        const host = fakeHost();
        const ctl = createPinCtxMenu(menu, host);
        await ctl.show(10, 20);
        click(menu, 'image.save_as');
        assert.deepEqual(host.only('run'), [['run', 'image.save_as', {session: 1, version: 5}]]);
        assert.equal(ctl.isOpen(), false);
        assert.equal(menu.hidden, true);
    });

    test('菜单打开后贴图换了图：旧菜单上落下的目录行不拿新图去执行，窗口自己的行照常', async () => {
        const menu = fakeMenu();
        const host = fakeHost();
        const ctl = createPinCtxMenu(menu, host);
        await ctl.show(10, 20);
        // 实际由 __blinkRefreshPinImage 调 hide 关掉菜单；这里故意不通知，模拟点击抢在前面
        host.pin.version += 1;
        click(menu, 'image.save_as');
        assert.deepEqual(host.only('run'), [], '目录行是对着上一张图出的');
        assert.equal(ctl.isOpen(), false, '点击仍然收起菜单');

        await ctl.show(10, 20);
        click(menu, PIN_MENU.close);
        click(menu, PIN_MENU.resetZoom);
        assert.deepEqual(host.only('run'), [
            ['run', PIN_MENU.close, {session: 1, version: 6}],
        ], '关闭是管理项，图换了也照常执行；菜单已关，后续点击不分发');
    });

    test('占位行、禁用行与点到菜单空白处都不分发，菜单也不收起', async () => {
        const menu = fakeMenu();
        const host = fakeHost();
        host.load = () => new Promise(() => {
        }); // 目录一直不到：菜单停在占位行
        const ctl = createPinCtxMenu(menu, host);
        void ctl.show(10, 20);
        await flush();
        click(menu, null);
        click(menu, 'image.ocr', true);
        assert.deepEqual(host.only('run'), []);
        assert.equal(ctl.isOpen(), true);
    });
});
