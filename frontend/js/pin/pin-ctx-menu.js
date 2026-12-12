//! 贴图右键菜单的生命周期（0.31.5）——从 pin.html 拆出：票据、开关、扩窗避让、
//! 点击分发都在这里。行怎么出见 pin-menu.js，目录回流的续体见 ctx-menu-catalog.js。
//!
//! 一次打开 = 一张票据 `{session, version}`，冻结「菜单是对着哪张图出的」。之后的
//! 每一步都凭它判断：
//! - 目录回流、扩窗避让的 await 之后——菜单已被关闭或被下一次右键取代，贴图已
//!   复位 / 回收，或图已被原地替换，迟到的结果直接丢弃，不重开已关闭的菜单；
//! - 点击——票据随动作交给宿主，动作与结果承接对着打开时那一张图，不在点击时
//!   重新读当前图片；
//! - 打开期间贴图换图——复位 / 回收调 `reset()`，原地替换调 `hide()`，菜单随之关闭。
//!
//! 宿主（pin.html）只提供窗口侧的能力：读当前身份与行状态、量视口、扩窗避让与
//! 还原、取目录、分发点击。模块不认识贴图几何，也不认识具体动作。

import {fillFromCatalog} from "./ctx-menu-catalog.js";
import {PIN_MENU, pinMenuRows, renderPinMenu} from "./pin-menu.js";

/** 菜单与窗口边缘的最小留白（CSS 像素）。 */
const EDGE = 4;

/** 贴图窗口自己的管理项与状态项：不动内容，不受「贴图换了图」影响。 */
const WINDOW_ROWS = new Set(Object.values(PIN_MENU));

/**
 * @param {HTMLElement} menu 菜单容器：显隐、定位与行的渲染都在它上面
 * @param {object} host
 * @param {() => {session: number, version: number|null}} host.content
 *   当前贴图的会话代次与图片版本
 * @param {() => object} host.state
 *   贴图窗口的行状态——`pinMenuRows` 除 `actions` / `failed` 以外的入参
 * @param {() => {width: number, height: number}} host.viewport 窗口当前的 CSS 尺寸
 * @param {(cssW: number, cssH: number) => Promise<{x: number, y: number, cssX: number, cssY: number}>} host.avoidEdges
 *   窗口要扩大到至少这个 CSS 尺寸时，为避让屏幕边缘把窗口左 / 上移的位移：
 *   `x` / `y` 是物理像素（进窗口矩形），`cssX` / `cssY` 是 CSS 像素（补偿图片）
 * @param {() => void} host.applyExpansion 扩窗状态已生效：宿主重设图片锚点、重排版并提交窗口矩形
 * @param {() => void} host.collapse 还原扩窗（菜单关闭时）
 * @param {(version: number|null) => Promise<object[]>} host.load 取这个图片版本上的目录行
 * @param {(actionId: string, ticket: {session: number, version: number|null}) => void} host.run
 *   分发一次点击，`ticket` 是菜单打开时冻结的那一张
 * @param {(error: unknown) => void} [host.onCatalogError] 目录读取失败的报告
 */
export function createPinCtxMenu(menu, host) {
    let ticket = null;
    let point = {x: 0, y: 0};
    // 菜单打开期间窗口临时扩大到菜单完整可见，关闭即还原。不引入常驻的隐形挡点击
    // 区域，也不参与 mini 动画（动画开始前先关菜单）。shift 是避让屏幕边缘时窗口
    // 左/上移后、图片用的 CSS 补偿（视觉位置不动）。
    let expansion = null;
    let shift = {x: 0, y: 0};

    const sameContent = (mine) => {
        const now = host.content();
        return now.session === mine.session && now.version === mine.version;
    };
    /** 这次打开是否仍然有效：没被关闭或被下一次右键取代，且贴图还是打开时那一张。 */
    const isCurrent = (mine) => mine === ticket && sameContent(mine);

    const render = (actions, failed) =>
        renderPinMenu(menu, pinMenuRows({...host.state(), actions, failed}));

    /** 量菜单尺寸 → 放不下就临时扩窗 → 钳制进窗口可视区域。目录回流后菜单变高时
     *  会再排一次，小贴图可能再扩一次窗。 */
    async function layout(mine) {
        // 先显示才能测量尺寸（菜单 CSS 尺寸不随窗口 resize 变化，此处测量即最终值）
        menu.classList.remove('hidden');
        const rect = menu.getBoundingClientRect();
        let view = host.viewport();
        const needW = Math.ceil(rect.width) + EDGE * 2;
        const needH = Math.ceil(rect.height) + EDGE * 2;
        if (needW > view.width || needH > view.height) {
            const target = {width: Math.max(needW, view.width), height: Math.max(needH, view.height)};
            // await 期间菜单可能已被关闭（按下即关 / Esc）或被下一次右键取代，
            // 过期的排版直接放弃
            const moved = await host.avoidEdges(target.width, target.height);
            if (!isCurrent(mine)) return;
            expansion = {cssW: target.width, cssH: target.height, shiftX: moved.x, shiftY: moved.y};
            shift = {x: moved.cssX, y: moved.cssY};
            host.applyExpansion();
            view = target;
        }
        let mx = point.x + shift.x;
        let my = point.y + shift.y;
        // 右越界 → 左移
        if (mx + rect.width > view.width - EDGE) {
            mx = Math.max(EDGE, view.width - rect.width - EDGE);
        }
        // 下越界 → 上移
        if (my + rect.height > view.height - EDGE) {
            my = Math.max(EDGE, view.height - rect.height - EDGE);
        }
        menu.style.left = mx + 'px';
        menu.style.top = my + 'px';
    }

    /** 在 `(x, y)` 打开（已开着就是重定位）：本地行立即出现，内容段先出占位行，
     *  目录到达后原地更新。 */
    async function show(x, y) {
        point = {x, y};
        const mine = {...host.content()};
        ticket = mine;
        // mini 模式只保留重置缩放 + 关闭：不取目录。
        const mini = !!host.state().mini;
        render(mini ? [] : undefined, false);
        if (mini) {
            await layout(mine);
            return;
        }
        await fillFromCatalog({
            layout: () => layout(mine),
            current: () => isCurrent(mine),
            load: () => host.load(mine.version),
            render,
            onError: host.onCatalogError,
        });
    }

    /** 隐藏菜单并作废在途的打开。 */
    function dismiss() {
        ticket = null;
        menu.classList.add('hidden');
        const expanded = expansion !== null;
        expansion = null;
        shift = {x: 0, y: 0};
        return expanded;
    }

    /** 关闭（菜单外按下、Esc、拖动、点击了某一行），或贴图在菜单打开期间原地换图：
     *  旧行是对着上一张图出的，不再可点。扩窗激活时还原窗口。 */
    function hide() {
        if (dismiss()) host.collapse();
    }

    /** 贴图会话重置（复位 / 回收）：菜单与扩窗状态一并清掉。不做还原提交——
     *  调用方随后会按新状态提交窗口矩形。 */
    function reset() {
        dismiss();
    }

    menu.addEventListener('click', (event) => {
        const button = event.target.closest('button[data-action]');
        if (!button || button.disabled) return;
        const mine = ticket;
        if (!mine) return;
        hide();
        const id = button.dataset.action;
        // 目录行是对着打开时那张图出的：贴图若已换图，不拿新图去执行。
        if (!WINDOW_ROWS.has(id) && !sameContent(mine)) return;
        host.run(id, mine);
    });

    return {
        show,
        hide,
        reset,
        isOpen: () => ticket !== null,
        /** 当前扩窗状态（窗口矩形按它放大）；null = 没扩。只读。 */
        expansion: () => expansion,
        /** 图片为补偿扩窗平移用的 CSS 偏移。只读。 */
        shift: () => shift,
    };
}
