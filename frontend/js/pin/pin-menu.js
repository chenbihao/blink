//! 贴图右键菜单的行构建与渲染（0.31.3）。
//!
//! 菜单三段式（phase 0.31 §3.9）：[对象本地项] │ [内容动作集] │ [管理项]。内容
//! 动作的行——出不出、文案、先后——由后端目录按内容种类与开关下发，贴图窗口
//! 不抄一份规则；这里只负责：
//! - 把目录行与贴图窗口自己的本地项拼成一份菜单（组间分隔线，空段不出线）；
//! - 对象本地项由贴图窗口自己的状态给出，不依赖目录：原文层挂着时的“关闭识别”、
//!   译文覆盖后的“还原原图”。它们所承接的目录行（`image.ocr` / `image.translate`）
//!   此刻不再出——译文覆盖后即使翻译能力被禁用，原图也还原得回来（0.31.5）；
//! - 把只有窗口知道的状态盖到对应目录行上——翻译 / 识别进行中；
//! - mini 态只留重置缩放与关闭。
//!
//! 菜单保持纯文本不带图标，与主窗菜单一致（面板菜单才带图标）。

import {t} from "../i18n/index.js";
import {contentMenuRows, contentFailedLabel, contentLoadingLabel, CONTENT_ACTION} from "../shared/content-menu.js";

/** 本地项的 id：与目录动作 id 同处一个命名空间，点击分发据此区分。 */
export const PIN_MENU = Object.freeze({
    copySelection: "pin.copy_selection",
    /** 原文识别层正挂着：关掉它。 */
    closeOcr: "pin.close_ocr",
    /** 译文已覆盖原图：换回覆盖前的那一张。 */
    restoreOriginal: "pin.restore_original",
    resetZoom: "pin.reset_zoom",
    close: "pin.close",
});

function item(id, label, disabled = false) {
    return {id, label, disabled};
}

/** 目录行贴上窗口状态：只有进行中的文案会变，其余原样下发。 */
function catalogRow(action, state) {
    const {id, title} = action;
    // 识别与翻译共用一个进行中指示器：任一进行中两项都不可点。
    const busy = state.recognizing || state.translating;
    if (id === CONTENT_ACTION.ocr) {
        return item(id, title, busy);
    }
    if (id === CONTENT_ACTION.translate) {
        return item(id, state.translating ? t("pin.menu.translating") : title, busy);
    }
    if (id === CONTENT_ACTION.stageQuickPanel) {
        return item(id, title, state.staging || !state.versionKnown);
    }
    return item(id, title);
}

/** 去掉首尾与相邻的重复分隔线：空段不产生分隔线。 */
function withoutRedundantSeparators(rows) {
    return rows.filter((row, index) => !row.separator
        || (index > 0 && !rows[index - 1].separator && index < rows.length - 1));
}

/**
 * 贴图菜单的行：[复制选中文字 / 关闭识别 / 还原原图] │ [目录行（按组分隔）] │
 * [重置缩放 / 关闭]。
 *
 * 目录未到时内容段是一行不可点的占位；加载失败换成一行失败态——本地项始终
 * 可用，不因目录迟到或失败而点不了。
 *
 * @param {object} [state]
 * @param {Array|undefined} [state.actions] 目录行；`undefined` 表示还没到
 * @param {boolean} [state.failed] 目录加载失败
 * @param {boolean} [state.mini] 缩小态：只留重置缩放与关闭
 * @param {boolean} [state.hasSelection] 文字图层有划选
 * @param {boolean} [state.sourceLayer] 原文识别层正挂着
 * @param {boolean} [state.translated] 译文已覆盖原图
 * @param {boolean} [state.recognizing] 识别进行中
 * @param {boolean} [state.translating] 翻译覆盖进行中
 * @param {boolean} [state.staging] 暂存进行中
 * @param {boolean} [state.versionKnown] 当前图片的版本可知（图片已就位）
 * @returns {Array<{id: string|null, label: string, disabled: boolean}|{separator: true}>}
 */
export function pinMenuRows({
    actions, failed = false, mini = false, hasSelection = false, sourceLayer = false,
    translated = false, recognizing = false, translating = false, staging = false, versionKnown = true,
} = {}) {
    const manage = [
        item(PIN_MENU.resetZoom, t("pin.menu.reset_zoom")),
        item(PIN_MENU.close, t("pin.menu.close")),
    ];
    // mini 模式只保留重置缩放 + 关闭。
    if (mini) return manage;

    // 对象本地项只看贴图窗口自己的状态，不看目录。
    const local = [];
    if (hasSelection) local.push(item(PIN_MENU.copySelection, t("pin.menu.copy_selection")));
    if (sourceLayer) local.push(item(PIN_MENU.closeOcr, t("pin.menu.close_ocr")));
    if (translated) local.push(item(PIN_MENU.restoreOriginal, t("pin.menu.restore_original"), translating));

    const rows = [...local, {separator: true}];
    if (failed) {
        rows.push(item(null, contentFailedLabel(), true));
    } else if (!Array.isArray(actions)) {
        rows.push(item(null, contentLoadingLabel(), true));
    } else {
        // 已由本地项承接的两个目录行不再出：原文层挂着时不出“识别文字”，译文
        // 覆盖后不出“翻译图片”（再翻译的只会是译过的图）。
        const takenOver = new Set([
            ...(sourceLayer ? [CONTENT_ACTION.ocr] : []),
            ...(translated ? [CONTENT_ACTION.translate] : []),
        ]);
        const state = {sourceLayer, translated, recognizing, translating, staging, versionKnown};
        for (const row of contentMenuRows(actions)) {
            if (!row.separator && takenOver.has(row.action.id)) continue;
            rows.push(row.separator ? row : catalogRow(row.action, state));
        }
    }
    rows.push({separator: true}, ...manage);
    return withoutRedundantSeparators(rows);
}

/**
 * 把行渲染进菜单容器。占位行没有动作 id 且不可点，点击分发不会收到它们。
 * @param {HTMLElement} menu
 * @param {Array} rows `pinMenuRows` 的输出
 */
export function renderPinMenu(menu, rows) {
    menu.replaceChildren(...rows.map(row => {
        if (row.separator) {
            const separator = document.createElement("div");
            separator.className = "ctx-sep";
            return separator;
        }
        const button = document.createElement("button");
        button.type = "button";
        button.textContent = row.label;
        button.disabled = row.disabled;
        if (row.id) button.dataset.action = row.id;
        return button;
    }));
}
