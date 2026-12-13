//! 右键上下文菜单（0.5.3+）：独立 Popup 窗口模式。
//!
//! 所有右键菜单都通过独立无边框窗口渲染，真正突破主窗口边界限制，
//! 点击外部/ESC/左键自动关闭，菜单项动作回传主窗口执行。

import {queryEl, resultsEl} from "./dom.js";
import {activateItem} from "./actions.js";
import {
    confirmContentHandoff,
    copyToClipboard,
    manageClipboardEntries,
    createStickyNote,
    hideWindow,
    invoke,
    listChordActions,
    openContainingFolder,
    openContentEditor,
    openLnkTarget,
    openStickyManager,
    recordClipboardHit,
    resetItemHistory,
    runBuiltinAction,
    showQuickPanel,
    pinQuickPanelResult,
    showQuickPanelPin,
    showStickyWindow,
    triggerChord,
    pinClipboardEntries,
    getContentActions,
} from "../shared/api.js";
import {
    CONTENT_ACTION, clipboardContent, contentFailedLabel, contentLoadingLabel, contentMenuRows, oneLine,
    recognizedNotice, runContentActionOn,
} from "../shared/content-menu.js";
import {retrigger} from "./search.js";
import {getSelectedIndex} from "./results.js";
import * as ghost from "./ghost.js";
import {getLang, t} from "../i18n/index.js";
import {showActionError} from "./action-error.js";
import {show as showFeedback} from "./transient-feedback.js";
import {normalizeError} from "../shared/tauri.js";
import {EVENTS} from "../shared/event-names.js";
import {parse as parseColor} from "../shared/color.js";
import * as clipboardMode from "./clipboard-mode.js";
import {refFromLi, refKey, selectionActions} from './clipboard-entry.js';
import {getClipboardPreviewContext, holdClipboardPreview} from './clipboard-preview.js';
import {acceptsWindowRevision, visibleWindowRevision} from "./window-size.js";

let pinFeedbackGeneration = 0;
let contentActionGeneration = 0;
let contentFeedback;

function clearContentFeedback(before = Infinity) {
    if (contentFeedback && contentFeedback.revision < before) {
        contentFeedback.dismiss?.();
        contentFeedback = undefined;
    }
}

async function pinSearchResult(result) {
    const generation = ++pinFeedbackGeneration;
    const open = options => {
        if (generation === pinFeedbackGeneration) {
            void showQuickPanelPin(options).catch(error => showActionError("quick_panel", error));
        }
    };
    try {
        const outcome = await pinQuickPanelResult(result);
        if (generation !== pinFeedbackGeneration) return;
        const actions = outcome.kind === "needs_place"
            ? [{label: t("menu.quickPanelChoosePlace"), run: () => open({result})}]
            : [{label: t("menu.quickPanelViewPin"), run: () => open({id: outcome.id})}];
        if (outcome.kind === "existing") {
            actions.push({label: t("menu.quickPanelAddAgain"), run: () => open({result, duplicate: true})});
        }
        const message = outcome.kind === "added" ? t("menu.quickPanelPinned")
            .replace("{x}", String(outcome.place.x + 1)).replace("{y}", String(outcome.place.y + 1))
            : t(outcome.kind === "existing" ? "menu.quickPanelAlreadyPinned" : "menu.quickPanelFull");
        showFeedback(message, {type: outcome.kind === "added" ? "success" : "info", durationMs: 10000, actions});
    } catch (error) {
        if (generation !== pinFeedbackGeneration) return;
        const reason = normalizeError(error).message;
        const key = reason === "layout_locked" ? "menu.quickPanelLocked"
            : reason === "invalid_target" ? "menu.quickPanelInvalidTarget" : "menu.quickPanelPinFailed";
        showFeedback(t(key), {type: "error"});
    }
}

/** 0.20.3：判断 shortcut 文本是否为颜色格式预览（#xxx / rgb(...) / hsl(...)）。 */
function isColorShortcut(s) {
    return !!s && (s.startsWith("#") || s.startsWith("rgb") || s.startsWith("hsl"));
}

/**
 * 0.25.27：按内容估算菜单宽度（CSS 像素）。
 *
 * 文本宽度近似：中文全角 ≈ 字号（--text-base 13px），半角字母/数字 ≈ 7.5px；
 * 行宽 = label + gap + shortcut（--space-md 16），再加 item 水平 padding
 * （--space-md 16 × 2）与容器 padding（--space-sm 8 × 2）。宁可略宽留白，
 * 不可裁切（label nowrap，宽度不足时被 shortcut 挤出可视区）。
 * @param {object[]} items 菜单项数组
 * @returns {number} 估算宽度（不含 H_BUFFER，调用方另行叠加）
 */
function estimateMenuWidth(items) {
    let maxRow = 0;
    for (const it of items) {
        if (it.separator) continue;
        const labelW = estimateTextWidth(it.label);
        const shortcutW = it.shortcut ? estimateTextWidth(it.shortcut) : 0;
        // icon 行（渲染协议仍支持 icon 字段）额外宽度：图标 15px + gap
        // （--space-md 12px）= 27px，取 31 略宽留白——宁可偏宽不裁字
        const row = labelW + (it.shortcut ? 16 + shortcutW : 0) + (it.icon ? 31 : 0);
        if (row > maxRow) maxRow = row;
    }
    return maxRow + 32 + 16;
}

/** 0.25.27：单段文本宽度近似（全角 13px / 半角 7.5px）。 */
function estimateTextWidth(text) {
    let w = 0;
    for (const ch of String(text ?? "")) {
        w += ch.codePointAt(0) > 0xff ? 13 : 7.5;
    }
    return w;
}

/**
 * 0.20.3：为颜色项构建 HEX/RGB/HSL 复制 + 贴便签菜单项。
 * @param {string} colorHex — canonical HEX
 * @returns {object[]} 菜单项数组（不含前导 separator，由调用方追加）
 */
function colorMenuItems(colorHex) {
    const colorResult = parseColor(colorHex);
    if (!colorResult) return [];
    return [
        {
            label: t("menu.copyHex"), shortcut: colorResult.hex, run: () => {
                copyToClipboard(colorResult.hex).catch((e) => console.error("copy hex failed:", e));
                hideWindow();
            }
        },
        {
            label: t("menu.copyRgb"), shortcut: colorResult.rgb, run: () => {
                copyToClipboard(colorResult.rgb).catch((e) => console.error("copy rgb failed:", e));
                hideWindow();
            }
        },
        {
            label: t("menu.copyHsl"), shortcut: colorResult.hsl, run: () => {
                copyToClipboard(colorResult.hsl).catch((e) => console.error("copy hsl failed:", e));
                hideWindow();
            }
        },
        {separator: true},
        {
            label: t("menu.createStickyFromColor"),
            run: async () => {
                try {
                    const note = await createStickyNote(colorResult.hex);
                    await showStickyWindow(note.id, true);
                    hideWindow();
                } catch (e) {
                    showActionError("create_sticky_from_color", e);
                }
            },
        },
    ];
}

/** 当前菜单数据（用于 Popup 点击时回调执行）。 */
let currentItems = [];
let currentMenuId = '';
/** 0.26.10：当前菜单内容代次（同 menuId 原地更新时递增；null = 初始内容）。 */
let currentGeneration = null;
let releasePreview;
let initialMenuTimer;
const FIRST_PAINT_DELAY = 32;
let menuSerial = 0;
/** 菜单内容代次计数器——跨菜单会话单调递增，更新与点击竞争由此区分。 */
let menuGeneration = 0;
const menuOwner = Date.now().toString(36) + '-' + Math.random().toString(36).slice(2);

/** Chord 动作缓存（shown 时预拉取，右键时同步读）。只含 semantic=tap 的动作。 */
let cachedChordActions = [];

/** 绑定全局右键事件（main.js 装配时调用一次）。 */
export function init() {
    // 左键点击任何地方 → 关闭菜单
    document.addEventListener("mousedown", (e) => {
        if (e.button === 0) close();
    });

    document.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        close(); // 先关闭旧的
        const target = e.target;

        let items = [];
        // 条目菜单的两段（对象本地项 / 管理项）：有目录会话时目录项要插在两段之间。
        let sections = null;
        const preview = getClipboardPreviewContext(target);
        const li = preview?.anchor ?? closestLi(target);
        const previewError = target.closest?.(".clipboard-text-preview")?.dataset.errorText;
        if (!preview) clipboardMode.prepareContextMenu(li);
        // 0.26.10：带条目身份的单项先冻结派生会话，菜单顶部插入不可点击的
        // 加载占位；结果回流按 menuId/条目身份/锚点连接校验后更新同一菜单。
        const session = derivedSessionFor(li, previewError, preview);
        if (previewError) {
            items = errorMenu(previewError);
        } else if (li) {
            // 有派生会话时条目自带的内容动作由目录组提供；没有时（错误项等）保留条目动作。
            sections = itemMenu(li, {selectedText: preview?.selectedText, catalogDriven: !!session});
            items = joinSections(sections.local, sections.manage);
        } else {
            items = unifiedMenu();
        }

        // 0.25.27: 多选时批量组完整接管——右键列表项只显示批量操作（单项操作
        // 与批量指向混杂会产生「复制的是哪条」歧义）；右键空白处保留通用菜单
        // （粘贴/设置等与选择集无指向冲突），批量组置顶插入。
        if (!preview && !previewError && li?.dataset.isError !== "true" && clipboardMode.isActive() && clipboardMode.hasSelection()) {
            const task = clipboardMode.getSelectionSnapshot();
            const selectionItems = li && task.refs.length === 1 && items.length ? items : buildSelectionMenu(task);
            items = li
                ? selectionItems
                : [...selectionItems, {separator: true}, ...items];
        }

        while (items[0]?.separator) items.shift();
        while (items.at(-1)?.separator) items.pop();
        items = items.filter((item, index) => !item.separator || !items[index - 1]?.separator);
        if (!items.length) return;
        currentMenuId = menuOwner + ":" + (++menuSerial);
        currentGeneration = null;

        if (session) {
            session.menuId = currentMenuId;
            currentGeneration = 0;
            // 三段式（spec-frontend §5.11）：目录项（回流前是加载占位）夹在对象本地项
            // 与管理项之间。两段留在会话上，目录回流后按同一顺序重拼（见 updateDerivedActions）。
            session.sections = sections;
            items = joinSections(sections.local, [derivedLoadingItem()], sections.manage);
        }

        items = items.map(item => ({...item, menuId: currentMenuId, generation: currentGeneration,
            run: previewRun(item, preview)}));
        currentItems = items;
        if (preview) releasePreview = holdClipboardPreview(preview);

        if (session) {
            // 快速派生只展示最终内容；慢查询最多等一小帧预算，基础操作随后可用。
            initialMenuTimer = setTimeout(() => {
                initialMenuTimer = undefined;
                if (isDerivedSessionCurrent(session)) showItemsPopup(currentItems);
            }, FIRST_PAINT_DELAY);
            updateDerivedActions(session);
        } else {
            showItemsPopup(items);
        }
    });

    // ESC 关闭
    document.addEventListener("keydown", (e) => {
        if (e.key === "Escape" && currentMenuId) {
            e.preventDefault();
            e.stopPropagation();
            close();
        }
    }, true);
    // 注意：移除了 window.addEventListener("blur", close)
    // 点击 Popup 窗口时，主窗口先失焦会触发 blur，导致菜单提前关闭
    // Popup 窗口自己有关闭逻辑（点击菜单项/外部/ESC），主窗口被看门狗隐藏时也会联动关闭菜单

    // 监听来自 Popup 窗口的菜单项点击事件
    import("../shared/tauri.js").then(({listen}) => {
        const target = {target: "main"};
        listen(EVENTS.CONTEXT_MENU_ACTION, (event) => {
            const {actionId, menuId, generation} = event.payload || {};
            if (!menuId || menuId !== currentMenuId) return;
            // 0.26.10：旧代次点击（内容已更新）不执行——不按新数组位置执行另一操作
            if ((generation ?? null) !== currentGeneration) return;
            const item = currentItems[actionId];
            clearCurrentMenu();
            if (item && item.run && !item.separator && !item.disabled) {
                item.run();
            }
        }, target);
        listen(EVENTS.CONTEXT_MENU_CLOSED, (event) => {
            if (event.payload?.menuId === currentMenuId) clearCurrentMenu();
        }, target);

        // 主窗 shown 时预拉取 chord 动作，右键时同步读缓存（无延迟）
        listen(EVENTS.SHOWN, ({payload} = {}) => {
            if (Number.isSafeInteger(payload?.revision)) clearContentFeedback(payload.revision);
            return refreshChordActions();
        });
        listen(EVENTS.HIDDEN, ({payload} = {}) => {
            clearContentFeedback(payload?.revision);
            if (payload?.revision !== undefined && !acceptsWindowRevision(payload.revision)) return;
            ++pinFeedbackGeneration;
            close();
        });
        listen(EVENTS.QUICK_PANEL_OPEN_FAILED, () => showActionError("quick_panel", t("menu.quickPanelFailed")), target);
    });
}

/** 拉取 chord 动作并缓存（只保留 tap 语义——截图/剪贴板等，排除 hold 语义的语音输入）。 */
async function refreshChordActions() {
    try {
        const cfg = await invoke("get_config");
        if (!cfg || cfg.chord_enabled !== true) {
            cachedChordActions = [];
            return;
        }
        const all = await listChordActions();
        cachedChordActions = all.filter((a) => a.semantic === "tap");
    } catch {
        cachedChordActions = [];
    }
}

function closestLi(target) {
    if (!target || !target.closest || !resultsEl) return null;
    const li = target.closest("li");
    return li && resultsEl.contains(li) ? li : null;
}

/**
 * 调用后端创建独立 Popup 窗口显示菜单。
 * `width/height` 是 CSS 像素尺寸。光标物理坐标 + DPI 缩放 + 多屏边界翻转
 * 均由后端 `clamp_context_menu`（`GetCursorPos`）处理。
 */
function showPopupWindow(width, height, items) {
    const menuId = currentMenuId;
    invoke("show_context_menu", {
        width: width,
        height: height,
        items: JSON.stringify(items),
    }).catch((e) => {
        console.error("Failed to show context menu popup:", e);
        if (currentMenuId === menuId) close();
    });
}

/**
 * 估算尺寸并弹出菜单（初始展示与智能组原地更新共用）。
 * 这只是首次外框尺寸；popup 按实测 CSS 高度与客户区差值校正，不能直接删掉 8px 余量。
 *
 * item: padding 8px * 2 + font 13px * line-height 1.5 ≈ 35.5px；
 * separator 9px；container padding 16px；缓冲量 8px（阴影呼吸位）。
 * 宽度按最宽项内容估算，下限 180（颜色项 260）。
 */
function showItemsPopup(items) {
    const rows = items.reduce((h, it) => h + (it.separator ? 9 : 36), 0);
    const estimatedHeight = rows + 16 + 8;
    const hasColorShortcut = items.some((it) => isColorShortcut(it.shortcut));
    const estimatedWidth = Math.max(hasColorShortcut ? 260 : 180, estimateMenuWidth(items)) + 8;
    showPopupWindow(estimatedWidth, estimatedHeight, items);
}

// ── 内容动作目录（0.31.0 图片；0.31.1 文本与文件；0.31.2 音频）：目录组异步回流，插在对象本地项与管理项之间 ──

/** 打开类目录行目标摘要的截断长度（与 SuggestionBar OPEN_TARGET_PREVIEW_MAX 对齐）。 */
const TARGET_PREVIEW = 40;
/** 识别 / 翻译 / 转写出的文本在轻提示里的单行预览长度。 */
const CONTENT_PREVIEW = 60;
/**
 * 目录协议已支持的条目类型。音频在剪贴板里是文件条目（0.31 不采集剪贴板音频），
 * 已随后端目录接入；未来新增的条目类型等后端目录接入后再放开。
 */
const CATALOG_KINDS = new Set(["text", "file", "image"]);

/**
 * 标注快捷键的目录项——与主窗键盘行为一致（菜单即契约）。
 * `{clipboard}` 只在剪贴板模式标注（普通搜索里 Ctrl+C 留给输入框的原生复制）；
 * `{image}` 只对图片条目标注（文件条目的 Ctrl+C 是“复制文件”）。
 */
const SHORTCUTS = {
    "text.edit": "Alt+E",
    "text.sticky": "Alt+S",
    [CONTENT_ACTION.textCopy]: {clipboard: "Ctrl+C"},
    "file.copy": {clipboard: "Ctrl+C"},
    [CONTENT_ACTION.saveToClipboard]: {image: "Ctrl+C"},
};

/**
 * 执行时间不可忽略的动作：点击后先给持续提示（引擎启动 + 识别要等一会儿），
 * 由结果反馈接替。毫秒级的本地动作不列——闪烁比空白更差。
 */
const PENDING_LABELS = {
    [CONTENT_ACTION.transcribe]: () => t("content.transcribing"),
};

/**
 * 异步派生会话：带条目身份的结果（剪贴板历史的文本 / 文件 / 图片条目）取内容
 * 动作目录——标题、分组与可用性由后端按内容种类下发，主窗不抄一份规则。
 * 多选接管/错误项不注入目录组；目录在剪贴板模式内外都提供。预览右键按所属单项
 * 处理（不改变已有选择集），不受列表多选影响；列表右键在多选时由批量菜单接管。
 */
function derivedSessionFor(li, previewError, preview) {
    if (previewError || li?.dataset.isError === "true") return null;
    const ref = refFromLi(li);
    if (!ref || !CATALOG_KINDS.has(ref.kind)) return null;
    if (!preview && clipboardMode.getSelectionSnapshot().refs.length > 1) return null;
    const snapshot = clipboardMode.getSelectionSnapshot();
    return {li, ref, snapshot, preview, inClipboard: clipboardMode.isActive()};
}

/** 预览浮层上的菜单项：浮层已换到别的条目后（点击后必然关闭），这一项不再执行。 */
function previewRun(item, preview) {
    return preview && item.run ? () => { if (preview.isCurrent()) return item.run(); } : item.run;
}

/**
 * 三段式拼装（spec-frontend §5.11）：[对象本地项] │ [内容动作集] │ [管理项]。
 * 段间一条分隔线；空段不出线，也不留首尾或相邻的空分隔线。
 * @param {...Array} sections 依次为各段的菜单项（段内可自带分隔线）
 */
function joinSections(...sections) {
    const items = [];
    let divide = false;
    for (const section of sections) {
        if (items.length) divide = true;
        for (const item of section) {
            if (item.separator) {
                if (items.length) divide = true;
                continue;
            }
            if (divide) items.push({separator: true});
            divide = false;
            items.push(item);
        }
    }
    return items;
}

function derivedLoadingItem() {
    return {label: contentLoadingLabel(), disabled: true};
}

/**
 * 异步派生回流：校验菜单会话 / 条目身份 / 锚点连接后更新同一 Popup。
 *
 * 目录组插在对象本地项与管理项之间（三段式）；空组移除加载占位，派生失败换成
 * 不可点击失败态；其余两段始终可用，不能把基础操作推迟到派生完成。更新推进内容
 * 代次（menuGeneration），旧内容上的点击由后端代次校验拒绝，前端 currentGeneration
 * 同步比对。关闭/切换条目/过滤重排/删除/退出模式/主窗隐藏都会使 currentMenuId 变化，
 * 迟到结果不重开已关闭菜单。
 */
async function updateDerivedActions(session) {
    const {menuId, ref, sections, preview} = session;
    let group;
    try {
        group = contentMenuItems(await getContentActions(clipboardContent(ref)), session);
    } catch (error) {
        console.warn("content actions:", error);
        group = [{label: contentFailedLabel(), disabled: true}];
    }
    if (!isDerivedSessionCurrent(session)) return;
    clearTimeout(initialMenuTimer);
    initialMenuTimer = undefined;

    menuGeneration += 1;
    currentGeneration = menuGeneration;
    const stamp = item => ({...item, menuId, generation: menuGeneration, run: previewRun(item, preview)});
    const items = joinSections(sections.local, group, sections.manage).map(stamp);
    currentItems = items;
    showItemsPopup(items);
}

/**
 * 内容动作组：目录行 → 主窗菜单项（图片、文本、文件共用，音频以文件条目出现）。
 * 主窗菜单保持纯文本不带图标；标注的快捷键与键盘实际行为一致（菜单即契约）；
 * 打开类动作行附作用对象摘要（将要打开的链接 / 路径）。
 * 执行与结果承接走 shared/content-menu.js，这里只提供主窗的承接方式。
 */
function contentMenuItems(actions, session) {
    const {ref, inClipboard} = session;
    return contentMenuRows(actions).flatMap(row => {
        if (row.separator) return [{separator: true}];
        const {id, title, target} = row.action;
        const hint = SHORTCUTS[id];
        const shortcut = typeof hint === "string" ? hint
            : hint?.clipboard && inClipboard ? hint.clipboard
            : hint?.image && inClipboard && ref.kind === "image" ? hint.image : undefined;
        return [{
            label: target ? t("menu.content_target", {action: title, text: truncateTarget(target)}) : title,
            ...(shortcut ? {shortcut} : {}),
            run: () => {
                // 点击处理已消费 currentMenuId，此处仍核对条目/选择/预览快照。
                if (!isDerivedSessionCurrent(session, false)) return;
                const revision = visibleWindowRevision();
                if (revision === null) return;
                const generation = ++contentActionGeneration;
                const latest = () => generation === contentActionGeneration;
                const current = () => latest() && visibleWindowRevision() === revision;
                const query = queryEl.value;
                const selection = inClipboard ? null : getSelectedIndex();
                const feedback = (message, options) => {
                    const dismiss = showFeedback(message, options);
                    contentFeedback = {revision, dismiss};
                    return dismiss;
                };
                // 转写要等引擎与识别：先给持续提示，由结果反馈接替。
                clearContentFeedback();
                const pending = PENDING_LABELS[id];
                const dismissPending = pending ? feedback(pending(), {durationMs: 0}) : undefined;
                // 复制历史文本成功后回写频率加权（与条目自带的复制一致）；复制失败不计。
                // `text.copy` 的结果策略是 handoff：复制完成即成功，没有 done 提示。
                const copied = () => {
                    if (id === CONTENT_ACTION.textCopy) {
                        recordClipboardHit(ref.id).catch((e) => console.warn("record_clipboard_hit failed:", e));
                    }
                };
                runContentActionOn(clipboardContent(ref), id, {
                    // 取料后再核对条目与选区。右键菜单及其预览已在点击后正常关闭。
                    mainHandoff: {
                        revision,
                        confirm: ticket => {
                            const unchanged = current() && queryEl.value === query
                                && (inClipboard || getSelectedIndex() === selection)
                                && isDerivedContentCurrent(session);
                            return confirmContentHandoff(ticket, unchanged)
                                .catch(error => console.warn("content handoff confirmation:", error));
                        },
                    },
                    textIsCurrent: current,
                    handoff: () => {
                        dismissPending?.();
                        copied();
                    },
                    done: message => {
                        copied();
                        if (!current()) return;
                        if (message) feedback(message, {type: "success"});
                        else dismissPending?.();
                        // 这两个动作会把内容顶到列表最前；其余动作不改列表。
                        if (inClipboard && (id === CONTENT_ACTION.saveToClipboard || id === CONTENT_ACTION.copyPaths)) {
                            clipboardMode.reloadList({force: true});
                        }
                    },
                    // 文本结果与错误提示自己接替持续提示。
                    text: result => recognizedFeedback(result, {inClipboard, current, revision, feedback}),
                    failed: async error => {
                        const restored = error.detail?.restored_main_revision;
                        if (restored === undefined) {
                            if (current()) showActionError(id, error);
                            return;
                        }
                        if (!latest() || !acceptsWindowRevision(restored)) return;
                        // 失败可能先于 SHOWN 到达，用原生快照核对实际恢复的会话。
                        const state = await invoke("get_main_window_layout_state").catch(() => null);
                        if (latest() && state?.visible && state.revision === restored
                            && acceptsWindowRevision(restored)) showActionError(id, error);
                    },
                    cancelled: () => dismissPending?.(),
                });
            },
        }];
    });
}

/** 复制失败也保留单行预览、全文编辑和重试入口。 */
function recognizedFeedback({message, text, hint, editSource, copied, retryCopy}, {inClipboard, current, revision, feedback}) {
    if (!text) return feedback(message, {type: "info"});
    // 产出的文本作为新条目进入历史，刷新列表让它可见。
    if (copied && inClipboard) clipboardMode.reloadList({force: true});
    const actions = [];
    if (editSource) actions.push({label: t("menu.edit"), run: () => editRecognized(text, editSource, current, revision)});
    if (retryCopy) actions.push({label: t("content.retry_copy"), run: retryCopy});
    feedback(recognizedNotice(message, copied ? hint : null, oneLine(text, CONTENT_PREVIEW)), {
        type: copied ? "success" : "error",
        durationMs: copied ? 6000 : 0,
        actions,
    });
}

async function editRecognized(text, editSource, current, revision) {
    if (!current()) return;
    try {
        await openContentEditor({body: text, source: editSource});
        if (current()) await hideWindow(revision);
    } catch (error) {
        if (current()) showActionError("open_content_editor", error);
    }
}

/** 条目与选择集都没变：动作仍作用于用户右键时的那份内容。预览浮层在点击后必然
 *  关闭，它的存活不在这里判定（由 isDerivedSessionCurrent 另行校验）。 */
function isDerivedContentCurrent({li, ref, snapshot, inClipboard}) {
    if (!li.isConnected || clipboardMode.isActive() !== inClipboard) return false;
    const current = refFromLi(li), selection = clipboardMode.getSelectionSnapshot();
    return !!current && refKey(current) === refKey(ref)
        && selection.epoch === snapshot.epoch && selection.revision === snapshot.revision;
}

function isDerivedSessionCurrent(session, checkMenu = true) {
    const {menuId, preview} = session;
    if (checkMenu && menuId !== currentMenuId) return false;
    if (preview && !preview.isCurrent()) return false;
    return isDerivedContentCurrent(session);
}

/** 目录行目标摘要的展示截断（后端已按 120 字符有界下发，这里只管菜单宽度）。 */
function truncateTarget(text) {
    return text.length > TARGET_PREVIEW ? text.slice(0, TARGET_PREVIEW) + "…" : text;
}

/** 关闭菜单（通知后端销毁 Popup 窗口）。 */
function close() {
    const menuId = currentMenuId;
    clearCurrentMenu();
    if (!menuId) return;
    invoke("hide_context_menu", {menuId}).catch(() => {
    });
}

function clearCurrentMenu() {
    clearTimeout(initialMenuTimer);
    initialMenuTimer = undefined;
    currentMenuId = "";
    currentItems = [];
    currentGeneration = null;
    const release = releasePreview;
    releasePreview = undefined;
    release?.();
}

// ── 各区域菜单构建 ──────────────────────────────────────────────────────────

/**
 * 0.25.27：剪贴板多选批量菜单组——非破坏操作（复制/上屏/编辑/便签）一组，
 * 删除独立一组（danger），取消选择收尾（escape hatch）。
 * 标注的快捷键与键盘实际行为一致（菜单即契约）：
 * 只有纯文本选择标注文本快捷键；混选显式操作类型子集，Esc 清空选择。
 */
function buildSelectionMenu(task) {
    const operations = {copy: clipboardMode.batchCopy, copy_paths: clipboardMode.batchCopyPaths,
        paste: clipboardMode.batchPaste,
        edit: clipboardMode.batchEdit, sticky: clipboardMode.batchSticky,
        pin: clipboardMode.batchPin, delete: clipboardMode.batchDelete};
    const items = [];
    let destructive = false;
    for (const action of selectionActions(task.refs)) {
        if (action.danger && !destructive) { items.push({separator: true}); destructive = true; }
        const key = action.id === 'delete' ? 'menu.delete_scope_' + action.scope : 'menu.selection_' + action.id;
        const frozenTask = {...task, refs: action.refs, keys: action.refs.map(refKey)};
        items.push({label: t(key, {count: action.count}), shortcut: action.shortcut,
            danger: !!action.danger, run: () => operations[action.id](frozenTask)});
    }
    items.push({separator: true}, {label: t('menu.deselect'), shortcut: 'Esc',
        run: () => clipboardMode.clearSelection(task)});
    return items;
}

function unifiedMenu() {
    const exec = (cmd) => async () => {
        queryEl?.focus();
        setTimeout(() => {
            try {
                document.execCommand(cmd);
            } catch (e) {
                console.error("execCommand failed:", e);
            }
        }, 10);
    };
    const paste = async () => {
        queryEl?.focus();
        setTimeout(async () => {
            try {
                const text = await navigator.clipboard.readText();
                if (queryEl) {
                    const start = queryEl.selectionStart || 0;
                    const end = queryEl.selectionEnd || 0;
                    queryEl.value = queryEl.value.slice(0, start) + text + queryEl.value.slice(end);
                    queryEl.selectionStart = queryEl.selectionEnd = start + text.length;
                    // 0.25.12: 设值重置 scrollLeft 且程序化选区不触发自动滚动——
                    // 长文本粘贴后显式滚到末尾，光标（插入点）可见
                    ghost.scrollWithMargin();
                    queryEl.dispatchEvent(new Event("input", {bubbles: true}));
                }
            } catch (e) {
                try {
                    document.execCommand("paste");
                } catch (e2) {
                    console.error("paste failed:", e2);
                }
            }
        }, 10);
    };

    // 0.18.0: 除 input 选区外，也检查 div 选区（AI 输出区选中文本）
    const inputSelection = queryEl && queryEl.selectionStart !== queryEl.selectionEnd;
    const divSelection = (() => {
        try {
            const sel = window.getSelection();
            return sel && sel.toString().length > 0 ? sel.toString() : "";
        } catch {
            return "";
        }
    })();
    const hasText = queryEl && queryEl.value && queryEl.value.length > 0;
    const items = [];
    if (inputSelection) {
        items.push({label: t("menu.cut"), run: exec("cut")});
        items.push({label: t("menu.copy"), run: exec("copy")});
    } else if (divSelection) {
        // 0.18.0: AI 输出区 div 选区——复制走 copyToClipboard 而非 execCommand
        items.push({label: t("menu.copy"), run: () => copyToClipboard(divSelection)});
    }
    items.push({label: t("menu.paste"), run: paste});
    // 全选门控（0.16.0）：无文本时不显示全选——select all 空输入无意义
    if (hasText) {
        items.push({separator: true});
        items.push({label: t("menu.selectAll"), run: exec("selectAll")});
    }

    // Chord 快捷入口（tap 语义——截图/剪贴板等，排除 hold 语义的语音输入）
    // 0.18.4：快捷键用括号包裹并淡色显示（shortcut 字段单独渲染）
    if (cachedChordActions.length) {
        items.push({separator: true});
        const isZh = getLang() === "zh";
        for (const a of cachedChordActions) {
            const keyLabel = a.key === " " ? "Space" : a.key.toUpperCase();
            const shortcut = isZh
                ? `（Alt+${keyLabel}）`
                : ` (Alt+${keyLabel})`;
            items.push({
                label: a.label,
                shortcut,
                run: () => triggerChord(a.key),
            });
        }
    }

    // 0.20.0：显式“从查询创建便签”动作——Alt+S 永远创建空白便签后，
    // 用户仍可通过右键菜单从当前 query 文本创建带内容的便签
    if (hasText) {
        items.push({separator: true});
        items.push({
            label: t("menu.createStickyFromQuery"),
            run: async () => {
                try {
                    const text = queryEl.value;
                    const note = await createStickyNote(text);
                    await showStickyWindow(note.id, true);
                    hideWindow();
                } catch (e) {
                    showActionError("create_sticky_from_query", e);
                }
            },
        });
    }

    // 工作台与它的便签栏直达（0.31.9 起便签管理就是工作台的便签栏）在打开设置上方
    items.push({separator: true});
    items.push({label: t("menu.quickPanel"), run: () => {
        showQuickPanel().catch(error => showActionError("quick_panel", error));
    }});
    items.push({label: t("menu.openNotes"),
        run: () => openStickyManager().catch(error => showActionError("sticky_manager", error))});
    items.push({separator: true});
    items.push({label: t("menu.openSettings"), run: () => runBuiltinAction("open_settings")});
    items.push({label: t("menu.exit"), run: () => runBuiltinAction("exit_blink"), danger: true});
    return items;
}

// ── 结果项菜单 ──────────────────────────────────────────────────────────────

/** action.kind → 默认菜单文案的 i18n key 映射。有 hint 时优先用 t(hint)。 */
const KIND_LABELS = {
    copy: () => t("menu.copy"),
    open: () => t("menu.open"),
    // 0.26.17：args.hints 引导项——与状态栏共用同一文案
    route: () => t("hint.route"),
};

/** 0.28.14：保留原平铺菜单，提供 1/3/7 天；执行统一按小时传递。 */
const PIN_TTL_HOURS = [24, 72, 168];

/** Capability 当前支持的置顶类型（ClipboardEntryKind 三变体）。 */
const PINNABLE_KINDS = new Set(["text", "image", "file"]);

/** 置顶/续期/取消置顶统一执行：0 = 取消。完成后强制重查（排序与徽章都要更新），
 *  保持剪贴板模式不退出，焦点还给输入框（菜单 popup 点击后继续打字）。 */
function pinEntry(ref, hours) {
    const operation = hours > 0 ? "pin" : "unpin";
    // 走专用 pin_clipboard_entries（列表管理入口，不隐藏主窗）——
    // run_builtin_action 对所有能力统一收尾 hide，置顶后需停留在列表继续操作。
    pinClipboardEntries(operation, [ref], hours > 0 ? hours : undefined)
        .then(() => {
            if (clipboardMode.isActive()) {
                clipboardMode.reloadList({force: true});
                queryEl?.focus({preventScroll: true});
            }
        })
        .catch((e) => showActionError("pin_clipboard_entry", e));
}

/**
 * 0.16.1: 右键菜单按 actions 数组组装。
 * (a) 先展开 actions 全部动作（label 由 kind 派生，有 hint 用 hint）
 * (b) 若 lnkPath 存在且为真实路径（首个 action 非 run），追加文件管理附加项
 * (c) 0.16.0 止血分支删除，由 actions 派生取代
 *
 * `catalogDriven`：本条目有内容动作目录会话（见 derivedSessionFor）。
 *
 * 返回两段而不是一份平铺菜单（三段式，spec-frontend §5.11）：`local` 是对象本地项
 * （条目自己的动作、暂存到快捷面板、颜色格式），`manage` 是管理项（置顶、删除、
 * 文件管理）。目录项要插在两者之间——有目录会话时由 updateDerivedActions 拼装，
 * 没有时调用方用 joinSections 直接接起来。
 */
function itemMenu(li, {selectedText = "", catalogDriven = false} = {}) {
    const data = readData(li);
    if (data.isError) {
        return {local: errorMenu(li.dataset.errorText || li.querySelector(".item-name")?.textContent || ""), manage: []};
    }
    const inClipboard = clipboardMode.isActive();
    const source = li.dataset.source || "";
    const lnkPath = li.dataset.lnkPath || "";
    const clipboardRef = refFromLi(li);
    const task = {...clipboardMode.getSelectionSnapshot(), refs: clipboardRef ? [clipboardRef] : [],
        keys: clipboardRef ? [refKey(clipboardRef)] : []};
    let actions = [];
    try {
        actions = JSON.parse(li.dataset.actions || "[]");
    } catch (e) {
        console.error("actions parse failed:", e);
    }
    const firstKind = actions[0]?.kind || "";
    // 内置动作（kind=run）不是真实文件路径，隐藏"打开文件夹/复制路径"等文件相关菜单
    const isRealPath = lnkPath && firstKind !== "run";
    const local = [];
    const manage = [];

    // (a) 展开 actions 全部动作（hint 存 i18n key，用 t() 渲染）
    // 0.20.3：颜色项不再跳过 (a) 段——当做文本处理，默认 Copy 动作正常显示。
    // 0.25.27：编辑/钉便签标注快捷键（与剪贴板模式键盘行为一致，菜单即契约）
    // 0.31.1：条目自带的内容动作（复制 / 编辑 / 钉便签 / 复制文件 / 保存到剪贴板）
    // 在目录驱动时由内容动作目录出项（见 contentMenuItems），这里不重复——回车
    // 与点击仍走条目动作。唯一例外是预览选区的“复制选中文本”：它只涉及选中的
    // 片段，不是条目内容动作。
    for (const action of actions) {
        const copySelection = !!selectedText && clipboardRef?.kind === 'text' && action.kind === 'copy';
        if (catalogDriven && clipboardRef && !copySelection) continue;
        const label = copySelection ? t('menu.copySelection')
            : action.hint ? t(action.hint) : (KIND_LABELS[action.kind]?.() ?? null);
        if (!label) continue; // 无标签的动作（如无 hint 的 run）跳过
        const isClipboardCopy = inClipboard && clipboardRef?.kind === 'text' && action.kind === 'copy';
        const shortcut = copySelection || isClipboardCopy ? "Ctrl+C"
            : action.runId === "edit_text_item" ? "Alt+E"
            : action.runId === "pin_text_item" ? "Alt+S" : undefined;
        local.push({
            label,
            shortcut,
            run: copySelection ? () => copyText(selectedText) : () => activateItem({...data, actions: [action]}),
        });
    }

    if (!inClipboard && !clipboardRef && ["start_menu", "file", "file_local", "weblinks", "bookmarks"].includes(source)
        && actions.some(action => (action.kind === "open" && lnkPath)
            || (action.kind === "run" && ["open_path", "open_url"].includes(action.runId)))) {
        const result = {name: li.querySelector(".item-name")?.textContent ?? "", source, lnk_path: lnkPath, actions};
        local.push({label: t("menu.quickPanelPin"), run: () => pinSearchResult(result)});
    }

    // P2-#18: edit/pin 已由后端 actions 声明（edit_text_item / pin_text_item），
    // (a) 段从 actions 数组派生即可，不再在此硬编码追加。

    // 0.20.3：颜色结果项或剪贴板颜色项——追加多格式复制 + 贴便签
    let colorHex = null;
    if (source === "color") {
        colorHex = actions[0]?.payload || "";
    } else if (source === "clipboard") {
        // 剪贴板文本项降级检测：如果文本恰好是颜色字面量
        const clipText = li.querySelector(".item-name")?.textContent || "";
        const clipColor = parseColor(clipText);
        if (clipColor) colorHex = clipColor.hex;
    }
    if (colorHex) {
        const colorItems = colorMenuItems(colorHex);
        if (colorItems.length) {
            local.push({separator: true});
            local.push(...colorItems);
        }
    }

    // 0.31.0 / 0.31.1：条目的内容动作（打开 / 编辑 / 识别 / 钉图 / 问 AI / 翻译 /
    // 复制等）由后端目录下发，经派生会话异步插在上面两段对象本地项与下面的管理项
    // 之间（见 updateDerivedActions）；置顶与删除仍由这里的管理项提供。

    // 0.28.14：置顶——三类历史条目（文本/图片/文件）统一支持。档位文案恒为
    // 「置顶 N 天」：已置顶时再点同档位 = 从现在起重新计时（重置语义，
    // 不用「续期」等换词——徽章剩余时间已表达当前状态，避免叠加/重置歧义）；
    // 已置顶条目额外提供「取消置顶」。执行走 pin_clipboard_entries 专用
    // command（列表管理入口，不隐藏主窗），完成后强制刷新列表排序。
    // 限定已知三类：未来新类型（如 audio）未获 Capability 支持，不提供入口。
    if (clipboardRef && PINNABLE_KINDS.has(clipboardRef.kind)) {
        const pinnedUntil = Number(li.dataset.pinnedUntil || 0);
        const isPinned = pinnedUntil > Math.floor(Date.now() / 1000);
        manage.push({separator: true});
        for (const hours of PIN_TTL_HOURS) {
            manage.push({
                label: t("menu.pin_for_days", {days: hours / 24}),
                run: () => pinEntry(clipboardRef, hours),
            });
        }
        if (isPinned) {
            manage.push({label: t("menu.unpin"), run: () => pinEntry(clipboardRef, 0)});
        }
    }

    if (clipboardRef && selectionActions([clipboardRef]).some(action => action.id === 'delete')) {
        manage.push({separator: true}, {label: t('menu.delete'), shortcut: 'Alt+D',
            danger: true, run: () => {
                if (inClipboard) clipboardMode.batchDelete(task);
                else manageClipboardEntries('delete', [clipboardRef]).then(outcomes => {
                    const failure = outcomes.find(outcome => !outcome.success);
                    if (failure) throw new Error(failure.error);
                    retrigger();
                }).catch(e => showActionError('delete_clipboard_item', e));
            }});
    }

    // (b) 文件管理附加项（不混入 capability actions，仍由前端按 lnkPath 追加）
    if (isRealPath && (source === "file" || source === "start_menu")) {
        const isShellPath = lnkPath.toLowerCase().startsWith("shell:");
        const fileName = lnkPath.split(/[\\/]/).pop() || lnkPath;
        const baseName = fileName.replace(/\.[^.]*$/, "");
        const dirPath = lnkPath.replace(/[\\/][^\\/]*$/, "");
        const isLnk = lnkPath.toLowerCase().endsWith(".lnk");

        manage.push({separator: true});
        if (isShellPath) {
            // UWP/MSIX 应用：无文件路径，隐藏文件相关菜单项
            manage.push({label: t("menu.copyId"), run: () => copyText(lnkPath)});
        } else {
            // 传统桌面应用：完整菜单
            manage.push({
                label: t("menu.openFolder"), run: () => {
                    openContainingFolder(lnkPath).catch((e) => console.error(e));
                }
            });
            if (isLnk) {
                manage.push({
                    label: t("menu.openLnkTarget"), run: () => {
                        openLnkTarget(lnkPath).catch((e) => console.error(e));
                    }
                });
            }
            manage.push({separator: true});
            manage.push({label: t("menu.copyPath"), run: () => copyText(dirPath)});
            manage.push({label: t("menu.copyFullPath"), run: () => copyText(lnkPath)});
            manage.push({label: t("menu.copyName"), run: () => copyText(baseName)});
            manage.push({label: t("menu.copyFullName"), run: () => copyText(fileName)});
        }
        manage.push({separator: true});
        manage.push({
            label: t("menu.resetHistory"), run: () => {
                resetItemHistory(lnkPath).then(() => retrigger()).catch((e) => console.error(e));
            }, danger: true
        });
    }

    return {local, manage};
}

function errorMenu(text) {
    const snapshot = String(text);
    return snapshot ? [{label: t("menu.copyError"), run: () => copyText(snapshot)}] : [];
}

async function copyText(text) {
    try {
        await copyToClipboard(text);
    } catch (e) {
        console.error("clipboard write failed:", e);
    }
}

/** 0.16.1: 从 <li> 读出激活所需数据，返回 actions 数组。 */
function readData(li) {
    let actions = [];
    try {
        actions = JSON.parse(li.dataset.actions || "[]");
    } catch (e) {
        console.error("actions parse failed:", e);
    }
    return {
        lnkPath: li.dataset.lnkPath,
        calcValue: li.dataset.calcValue,
        isError: li.dataset.isError === "true",
        clipboardRef: refFromLi(li),
        actions,
    };
}
