import {
    copyToClipboard, editQuickPanel, getQuickPanel, hideQuickPanel, invoke, openQuickPanelTarget,
    pickQuickPanelTarget, quickPanelFocused, quickPanelReady, resetQuickPanelSize, updateQuickPanelViewport,
    approveQuickPanelTarget, commitQuickPanelDrop, receiveQuickPanelDrop,
} from "../shared/api.js";
import {listen, normalizeError} from "../shared/tauri.js";
import {applyThemeFromConfigData} from "../shared/theme.js";
import {EVENTS} from "../shared/event-names.js";
import {ensureSpriteLoaded} from "../shared/icon.js";
import {applyI18n} from "../i18n/index.js";
import {createDialogs, placeLabel, isOpen, close, error as dialogError, confirmPanelAction, editSharedUrl} from "./dialogs.js";
import {attachDrag} from "./drag.js";
import {attachExternalDrop} from "./external-drop.js";
import {CELL, gridPlace} from "./layout.js";
import {attachMenu} from "./menu.js";
import {createSidebar} from "./sidebar.js";
import {tr} from "./strings.js";
import {targetLocation} from "./targets.js";
import * as view from "./view.js";

let epoch = 0;
let layout = null;
let recovery = null;
let busy = false;
let onTop = false;
let settingOnTop = false;
let appearanceRevision = 0;
const failed = new Set();
const opening = new Set();
const state = () => ({epoch, layout: view.visibleLayout(layout), recovery});
const current = value => value !== 0 && value === epoch;
const editable = () => !!layout && !layout.locked && !recovery;
const dialogs = createDialogs({state, commit, pick: pickQuickPanelTarget, isCurrent: current, busy: () => busy});
const cancelDrag = attachDrag({state, commit, busy: () => busy, feedback: view.feedback});
const external = attachExternalDrop({
    state, allowed: () => !!epoch && !isOpen() && !busy,
    preview: plan => dialogs.previewDrop(plan, selected => commitLayout(
        request => commitQuickPanelDrop(request, plan.id, selected), {kind: "drop", count: selected.length})),
    onError: async error => {
        const request = epoch;
        if (normalizeError(error).message === "layout_conflict") await refresh(request);
        if (current(request)) showError(error);
    },
});
let closeMenu = () => false;
let viewportFrame;
const sidebar = createSidebar({epoch: () => epoch});

function noteViewport() {
    if (viewportFrame != null) return;
    viewportFrame = requestAnimationFrame(() => {
        viewportFrame = null;
        if (epoch) void updateQuickPanelViewport(epoch, view.viewport()).catch(() => {});
    });
}

function render() {
    view.render(layout, !editable(), failed, opening);
    renderOnTop();
    sidebar.render();
}

function renderOnTop() {
    const button = view.button(tr("keepOnTop"), "pin", true, view.byId("keep-on-top"));
    button.setAttribute("aria-pressed", String(onTop));
    button.disabled = settingOnTop || (!onTop && !editable());
    view.optionsButton.toggleAttribute("data-on-top", onTop);
}

async function appearance() {
    const revision = ++appearanceRevision;
    try {
        const config = await invoke("get_config");
        if (revision !== appearanceRevision) return;
        applyThemeFromConfigData(config);
        applyI18n(config?.language);
        document.title = tr("title");
        if (!isOpen()) render();
    } catch (error) { console.warn("quick panel appearance:", error); }
}

function showError(error, fallback = "saveFailed") {
    const message = normalizeError(error).message;
    const key = {layout_conflict: "stale", layout_locked: "locked", no_space: "noSpace",
        invalid_target: fallback === "syncUrlInvalid" ? fallback : "invalidTarget",
        invalid_layout: "invalidLayout", open_failed: "openFailed", target_pending: "sharedPending"}[message];
    if (message === "old_session") return;
    const text = tr(key ?? fallback);
    if (isOpen()) dialogError(text);
    else view.feedback(text, [], true);
}

async function refresh(showEpoch, restore = false, synchronized = false) {
    if (restore && busy) return;
    if (restore) busy = true;
    try {
        const result = await getQuickPanel(restore, showEpoch || null);
        if (showEpoch !== epoch || (!restore && !result.recovery && result.layout?.revision < layout?.revision)) return;
        if (synchronized) {
            if (layout?.revision === result.layout?.revision && recovery === result.recovery) return;
            cancelDrag();
            external.cancel();
            closeMenu();
            view.options.hidePopover();
            close();
            failed.clear();
        }
        ({layout, recovery} = result);
        if (recovery) {
            const message = {backup: "recovery", newer_version: "newer", unreadable: "unreadable"}[recovery];
            const actions = recovery === "backup" ? [[tr("restore"), () => refresh(epoch, true)]] : [];
            view.feedback(tr(message), actions, true);
        } else if (restore) view.feedback("");
        render();
    } catch (error) {
        if (showEpoch !== epoch) return;
        view.feedback(tr(restore ? "saveFailed" : "loadFailed"),
            [[tr("retry"), () => refresh(epoch, restore)]], true);
    } finally {
        if (restore && showEpoch === epoch) busy = false;
    }
}

function commit(edit, options) {
    return commitLayout((epoch, revision) => editQuickPanel(epoch, revision, edit), edit, options);
}

async function commitLayout(apply, edit, {focus = null, onCollision} = {}) {
    if (!layout || !epoch || busy) return false;
    const request = epoch;
    busy = true;
    try {
        const result = await apply(request, layout.revision);
        if (!current(request)) return false;
        if (result.layout.revision < layout.revision) return true;
        layout = result.layout;
        if (["rebind", "remove", "approve_target", "restore_binding"].includes(edit.kind)) failed.delete(edit.id);
        close();
        render();
        const object = result.focus ?? focus;
        if (object) view.focusObject(object);
        else if (edit.kind === "lock") view.optionsButton.focus({preventScroll: true});
        else if (edit.kind === "remove" || edit.kind === "dissolve") view.focusObject(null);
        if (edit.kind === "remove") {
            view.feedback(tr("removed"), [[tr("undo"), undo]]);
        } else if (edit.kind === "add") {
            const card = layout.cards.find(card => card.id === result.focus);
            view.feedback(tr("placed", {place: placeLabel(layout, card.place)}));
        } else if (edit.kind === "drop") {
            view.feedback(tr("dropAdded", {count: edit.count}));
        } else view.feedback("");
        return true;
    } catch (error) {
        if (!current(request)) return false;
        if (normalizeError(error).message === "layout_conflict") {
            close();
            await refresh(request);
        }
        if (onCollision && normalizeError(error).message === "no_space") onCollision();
        else showError(error, edit.kind === "share_url" ? "syncUrlInvalid" : "saveFailed");
        return false;
    } finally {
        if (current(request)) busy = false;
    }
}

async function undo() {
    if (!editable() || !layout.removed || busy) return;
    const {card} = layout.removed;
    await commit({kind: "undo", place: null}, {onCollision: () => {
        dialogs.choosePlace({title: tr("undo"), span: card.span, notice: tr("restorePosition"),
            apply: place => commit({kind: "undo", place})});
    }});
}

async function activate(card, reveal = false) {
    if (!epoch || recovery || opening.has(card.id)) return;
    if (layout.sync?.targets?.[card.id]?.pending) {
        reviewSharedTarget(card);
        return;
    }
    if (!layout.bindings[card.id]) {
        dialogs.pickTarget({card});
        return;
    }
    const request = epoch;
    opening.add(card.id);
    document.querySelector(`[data-object="${card.id}"]`)?.setAttribute("aria-busy", "true");
    try {
        await openQuickPanelTarget(request, layout.revision, card.id, reveal);
        if (!current(request)) return;
        failed.delete(card.id);
    } catch (error) {
        if (!current(request)) return;
        const reason = normalizeError(error).message;
        if (reason === "old_session") return;
        if (reason !== "invalid_target" && reason !== "open_failed") { showError(error, "openFailed"); return; }
        failed.add(card.id);
        render();
        view.focusObject(card.id);
        view.feedback(tr(reason === "invalid_target" ? "invalidTarget" : "openFailed"), [
            [tr("retry"), () => activate(card, reveal)], [tr("rebind"), () => dialogs.pickTarget({card})],
        ], true);
    } finally {
        if (current(request)) {
            opening.delete(card.id);
            document.querySelector(`[data-object="${card.id}"]`)?.removeAttribute("aria-busy");
        }
    }
}

function reviewSharedTarget(card) {
    const {shared} = layout.sync.targets[card.id];
    const kind = {file: "sharedFile", directory: "sharedFolder", application: "sharedApplication", web: "sharedWebsite"}[shared.kind];
    const description = [card.title, tr(kind), shared.url ?? shared.app_id].filter(Boolean).join("\n");
    confirmPanelAction(tr("reviewShared"), description, tr("approveShared"), () =>
        commitLayout((epoch, revision) => approveQuickPanelTarget(epoch, revision, card.id),
            {kind: "approve_target", id: card.id}));
}

const item = (key, run, danger = false) => ({label: tr(key), run, danger});
const reset = () => resetQuickPanelSize(epoch).catch(error => showError(error));
const lock = () => layout && commit({kind: "lock", locked: !layout.locked});
function menuItems(id, event) {
    if (event.target.closest("#sidebar, #image-preview")) {
        return sidebar.menuItems(event.target.closest("[data-sidebar-item]")?.dataset.sidebarItem);
    }
    if (!layout || recovery) return [];
    const card = layout.cards.find(card => card.id === id);
    const group = layout.groups.find(group => group.id === id);
    if (card) {
        const target = layout.bindings[id];
        const shared = layout.sync?.targets?.[id];
        const launchItems = !target ? [
            ...(shared?.pending ? [item("reviewShared", () => reviewSharedTarget(card))] : []),
            item("rebind", () => dialogs.pickTarget({card})),
        ] : [
            item(failed.has(id) ? "retry" : "open", () => activate(card)),
            ...(failed.has(id) ? [item("rebind", () => dialogs.pickTarget({card})),
                item("viewSource", () => dialogs.showSource(target))]
                : [...(target.path ? [item("reveal", () => activate(card, true))] : []),
                    item(target.kind === "web" ? "editUrl" : "rebind",
                        () => dialogs.pickTarget({card, initial: target.url}))]),
            item(target.kind === "web" ? "copyUrl" : "copy", async () => {
                const request = epoch;
                try {
                    await copyToClipboard(targetLocation(target));
                    if (current(request)) view.feedback(tr(target.kind === "web" ? "urlCopied" : "copied"));
                } catch {
                    if (current(request)) view.feedback(tr("copyFailed"), [], true);
                }
            }),
        ];
        return [
            ...launchItems,
            ...(!shared?.pending && (target?.kind === "web" || shared?.shared.kind === "web")
                ? [item("syncUrl", () => editSharedUrl(target?.url, shared?.shared.url,
                    url => commit({kind: "share_url", id, url})))] : []),
            ...(layout.sync?.previous?.[id] ? [item("restoreBinding", () => commit({kind: "restore_binding", id}))] : []),
            ...(!editable() ? [] : [
                item("rename", () => dialogs.rename(card)),
                item("resize", () => dialogs.resizeCard(card)),
                item("move", () => dialogs.choosePlace({
                    title: tr("move"), span: card.span, card, preferred: card.place,
                    apply: place => commit({kind: "move", id, place}),
                })),
                item("remove", () => commit({kind: "remove", id}), true),
            ]),
        ];
    }
    if (group && editable()) {
        return [
            item("addToGroup", () => dialogs.pickTarget({group: id})),
            item("rename", () => dialogs.rename(group)),
            item("moveGroup", () => dialogs.groupRect(group, "move")),
            item("resize", () => dialogs.groupRect(group, "resize")),
            item("dissolve", () => dialogs.dissolve(group), true),
        ];
    }
    const gridRect = view.grid.getBoundingClientRect();
    const col = Math.floor((event.clientX - gridRect.x) / CELL);
    const row = Math.floor((event.clientY - gridRect.y) / CELL);
    const preferred = event.target.closest("#grid") && Number.isFinite(col) && Number.isFinite(row)
        ? gridPlace(null, col, row) : null;
    return [
        ...(!editable() ? [] : [
            item("add", () => dialogs.pickTarget({preferred})),
            item("newGroup", () => dialogs.groupRect(null, "create")),
            ...(layout.removed ? [item("undo", undo)] : []),
        ]),
        item(layout.locked ? "unlock" : "lock", lock),
        item("reset", reset),
    ];
}

function dismiss() {
    cancelDrag();
    external.cancel();
    closeMenu();
    view.options.hidePopover();
    close();
    sidebar.hide();
    if (view.overflow.matches(":popover-open")) view.overflow.hidePopover();
    epoch = 0;
    busy = false;
    onTop = settingOnTop = false;
    renderOnTop();
    opening.clear();
    view.feedback("");
}

window.hideQuickPanel = dismiss;
window.prepareQuickPanelFocus = session => {
    if (!document.hasFocus()) return;
    view.focusObject();
    if (document.activeElement !== document.body) {
        void quickPanelFocused(session).catch(error => console.warn("quick panel focus:", error));
    }
};
window.showQuickPanel = async (session, intent) => {
    dismiss();
    epoch = session;
    view.focusObject();
    const sidebarReady = sidebar.start(session, intent);
    await refresh(session);
    if (!current(session)) return;
    noteViewport();
    if (intent?.kind === "sidebar_image" || intent?.kind === "sidebar_note") {
        await sidebarReady;
    } else if (intent?.kind === "focus" && layout?.cards.some(card => card.id === intent.id)) {
        view.focusObject(intent.id);
    } else if (intent?.kind === "place") {
        if (editable()) dialogs.offerSelection(intent.selection, {duplicate: intent.duplicate});
        else if (layout?.locked) view.feedback(tr("locked"), [], true);
    } else if (!document.activeElement || document.activeElement === document.body) {
        view.focusObject();
    }
};

async function toggleOnTop() {
    if (!epoch || settingOnTop) return;
    const request = epoch;
    const next = !onTop;
    settingOnTop = true;
    renderOnTop();
    try {
        await receiveQuickPanelDrop(request, next);
        if (current(request)) onTop = next;
    } catch (error) {
        if (current(request)) showError(error, "keepOnTopFailed");
    } finally {
        if (current(request)) {
            settingOnTop = false;
            renderOnTop();
        }
    }
}

view.byId("add").addEventListener("click", () => dialogs.pickTarget());
view.options.addEventListener("click", event => {
    const action = event.target.closest("button")?.id;
    if (!action) return;
    view.options.hidePopover();
    view.optionsButton.focus({preventScroll: true});
    if (action === "group") dialogs.groupRect(null, "create");
    else if (action === "lock") void lock();
    else if (action === "keep-on-top") void toggleOnTop();
});
view.byId("close").addEventListener("click", () => hideQuickPanel(epoch).catch(error => showError(error)));
view.byId("dismiss-status").addEventListener("click", () => view.feedback(""));
view.workspace.addEventListener("scroll", () => {
    view.updateOverflow();
    noteViewport();
}, {passive: true});
new ResizeObserver(() => {
    view.renderDock(layout, failed, opening);
    view.updateOverflow();
    noteViewport();
}).observe(view.workspace);

document.addEventListener("click", event => {
    const id = Number(event.target.closest(".qp-card")?.dataset.object);
    const card = layout?.cards.find(card => card.id === id);
    if (card) void activate(card);
});

// A WebView drop reaching the DOM must never navigate the panel away.
document.addEventListener("dragover", event => event.preventDefault());
document.addEventListener("drop", event => {
    event.preventDefault();
    if (epoch && !isOpen()) view.feedback(tr("dropPaste"), [], true);
});

document.addEventListener("keydown", event => {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Escape") {
        if (cancelDrag() || external.cancel() || closeMenu()) { event.preventDefault(); return; }
        if (isOpen() || view.options.matches(":popover-open") || view.overflow.matches(":popover-open")) return;
        event.preventDefault();
        if (sidebar.escape()) return;
        void hideQuickPanel(epoch).catch(error => showError(error));
        return;
    }
    if (event.key === "Tab" && cancelDrag()) event.preventDefault();
    if (!isOpen()) view.navigate(event);
});

await Promise.all([
    ensureSpriteLoaded().catch(() => {}),
    appearance(),
    refresh(0),
    sidebar.listen(),
    listen(EVENTS.QUICK_PANEL_DROP, ({payload}) => {
        if (payload) void external.onPointer(payload);
    }, {target: "quick-panel"}),
    listen(EVENTS.QUICK_PANEL_LAYOUT_CHANGED, () => {
        if (epoch) void refresh(epoch, false, true);
    }, {target: "quick-panel"}),
    listen(EVENTS.CONFIG_CHANGED, ({payload}) => {
        if (["language", "theme", "app.appearance", "window_opacity", "window_acrylic", "config_sync"].includes(payload?.key)) void appearance();
    }),
    attachMenu({
        state, itemsFor: menuItems, isCurrent: current, onError: showError,
        allowed: () => !!epoch && !isOpen() && !busy,
    }).then(close => { closeMenu = close; }),
]);
await quickPanelReady();
