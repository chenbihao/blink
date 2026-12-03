import {
    copyToClipboard, editQuickPanel, getQuickPanel, hideQuickPanel, invoke, openQuickPanelTarget,
    pickQuickPanelTarget, quickPanelFocused, quickPanelReady, resetQuickPanelSize, setQuickPanelSortMode,
    undoQuickPanel, updateQuickPanelViewport, approveQuickPanelTarget, commitQuickPanelDrop, receiveQuickPanelDrop,
} from "../shared/api.js";
import {listen, normalizeError} from "../shared/tauri.js";
import {applyThemeFromConfigData} from "../shared/theme.js";
import {EVENTS} from "../shared/event-names.js";
import {ensureSpriteLoaded} from "../shared/icon.js";
import {applyI18n} from "../i18n/index.js";
import {
    createDialogs, confirmPanelAction, editSharedUrl, isOpen, close, error as dialogError,
} from "./dialogs.js";
import {attachDrag} from "./drag.js";
import {attachExternalDrop} from "./external-drop.js";
import {createFolders} from "./folders.js";
import {cancelEdit, isEditing} from "./inline-edit.js";
import {placeLabel, undoLabel} from "./labels.js";
import {CELL, folderPlace, gridPlace, groupOf, isFolder, members} from "./layout.js";
import {attachMenu} from "./menu.js";
import {followAnchor, closePopover, error as popoverError, isPopoverOpen} from "./popover.js";
import {createSidebar} from "./sidebar.js";
import {tr} from "./strings.js";
import {targetLocation} from "./targets.js";
import * as view from "./view.js";

let epoch = 0;
let layout = null;
let recovery = null;
let history = null;
let busy = false;
let inFlight = null;
let onTop = false;
let settingOnTop = false;
let appearanceRevision = 0;
// Launch counts as they stood when the panel opened. Launching a tile raises
// its count, and a folder sorted by use must not move its tiles under the
// pointer: the new order waits for the next time the panel opens.
let usage = null;
let counted = false;
const failed = new Set();
const opening = new Set();
const state = () => ({epoch, layout: view.visibleLayout(layout), recovery, usage});
const current = value => value !== 0 && value === epoch;
const editable = () => !!layout && !layout.locked && !recovery;
// The dialog, a popover and an inline edit each own input while open.
const layerOpen = () => isOpen() || isPopoverOpen() || isEditing();
const dialogs = createDialogs({state, commit, pick: pickQuickPanelTarget, isCurrent: current, busy: () => busy});
const cancelDrag = attachDrag({state, commit, busy: () => busy, feedback: view.feedback});
const external = attachExternalDrop({
    state, allowed: () => !!epoch && !layerOpen() && !busy,
    preview: (plan, point) => dialogs.settleDrop(plan, {point, apply: (selected, duplicates) => commitLayout(
        request => commitQuickPanelDrop(request, plan.id, selected, duplicates), {kind: "drop"})}),
    onError: async error => {
        const request = epoch;
        if (normalizeError(error).message === "layout_conflict") await refresh(request);
        if (current(request)) showError(error);
    },
});
let closeMenu = () => false;
let viewportFrame;
const sidebar = createSidebar({epoch: () => epoch});
const folders = createFolders({state, usage: () => usage, failed: () => failed, opening: () => opening});

function noteViewport() {
    if (viewportFrame != null) return;
    viewportFrame = requestAnimationFrame(() => {
        viewportFrame = null;
        if (epoch) void updateQuickPanelViewport(epoch, view.viewport()).catch(() => {});
    });
}

function render() {
    view.render(layout, !editable(), failed, opening, usage);
    renderOnTop();
    sidebar.render();
    // The grid is new nodes, and so is the anchor a flyout hangs from.
    folders.rendered();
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
    const key = {layout_conflict: "stale", layout_locked: "locked", no_space: "noSpace", target_exists: "duplicate",
        invalid_target: fallback === "syncUrlInvalid" ? fallback : "invalidTarget",
        invalid_layout: "invalidLayout", open_failed: "openFailed", target_pending: "sharedPending"}[message];
    if (message === "old_session" || message === "nothing_to_undo") return;
    const text = tr(key ?? fallback);
    if (isOpen()) dialogError(text);
    else if (isPopoverOpen()) popoverError(text);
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
            closePopover();
            cancelEdit();
            failed.clear();
        }
        ({layout, recovery} = result);
        history = result.undo ?? null;
        if (!counted) {
            usage = result.usage ?? null;
            counted = true;
        }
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

// Resolves once the commit in flight has landed, so what follows starts from
// the resulting layout rather than a revision that is already stale.
const settled = () => inFlight ?? Promise.resolve();

function commitLayout(apply, edit, options) {
    const task = applyCommit(apply, edit, options);
    inFlight = task;
    return task.finally(() => { if (inFlight === task) inFlight = null; });
}

// Toasts are for edits a user is most likely to want back. The menu and
// Ctrl+Z cover the rest without a status line for every drag.
function notice(edit, result, added) {
    if (result.reverted) return [tr("undone", {action: undoLabel(result.reverted)}), []];
    const actions = history && editable() ? [[tr("undo"), undo]] : [];
    if (edit.kind === "remove") return [tr("removed"), actions];
    if (edit.kind === "dissolve") return [tr("dissolved"), actions];
    if (edit.kind === "drop") return [tr("dropAdded", {count: added.length}), actions];
    if (edit.kind === "create_folder") return [tr("folderCreated", {title: edit.title}), actions];
    if (edit.kind === "set_group_mode") return [tr("groupModeSet", {mode: tr("mode_" + edit.mode)}), actions];
    const card = added.find(card => card.id === result.focus) ?? added[0];
    return [edit.kind === "add" && card ? tr("placed", {place: placeLabel(layout, card.place)}) : "", actions];
}

async function applyCommit(apply, edit, {focus = null, onCollision} = {}) {
    if (!layout || !epoch || busy) return false;
    const request = epoch;
    const before = layout;
    busy = true;
    try {
        const result = await apply(request, before.revision);
        if (!current(request)) return false;
        if (result.layout.revision < before.revision) return true;
        layout = result.layout;
        history = result.undo ?? null;
        if (["rebind", "remove", "approve_target", "restore_binding"].includes(edit.kind)) failed.delete(edit.id);
        close();
        // A form is done with once it commits. A folder's flyout shows the
        // folder, so it stays and is rebuilt over the new layout.
        if (!folders.isOpen()) closePopover();
        render();
        const object = result.focus ?? focus;
        if (folders.isOpen()) folders.restore(object);
        else if (object) view.focusObject(object);
        else if (edit.kind === "lock") view.optionsButton.focus({preventScroll: true});
        else if (edit.kind === "remove" || edit.kind === "dissolve") view.focusObject(null);
        // Freshly landed cards flash and scroll into view, including ones that
        // were pushed past the edge by occupied cells.
        const landed = ["add", "drop"].includes(edit.kind)
            ? layout.cards.filter(card => !before.cards.some(prior => prior.id === card.id)) : [];
        if (landed.length) view.highlight(landed.map(card => card.id));
        const [text, actions] = notice(edit, result, landed);
        view.feedback(text, actions);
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
    if (!editable() || !history || busy) return;
    await commitLayout((epoch, revision) => undoQuickPanel(epoch, revision), {kind: "undo"});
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
    // The card may be on show twice: as a folder's tile and in its flyout.
    const shown = () => document.querySelectorAll(`[data-object="${card.id}"]`);
    shown().forEach(node => node.setAttribute("aria-busy", "true"));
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
        if (folders.isOpen()) folders.restore(card.id);
        else view.focusObject(card.id);
        view.feedback(tr(reason === "invalid_target" ? "invalidTarget" : "openFailed"), [
            [tr("retry"), () => activate(card, reveal)], [tr("rebind"), () => dialogs.pickTarget({card})],
        ], true);
    } finally {
        if (current(request)) {
            opening.delete(card.id);
            shown().forEach(node => node.removeAttribute("aria-busy"));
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
// Whether a folder shows its members as they were laid out, which is the only order the user can change.
const byHand = group => usage?.folders?.[group.id] !== "frequent";

/** Choose whether a folder orders its members by hand or by use. The layout is untouched. */
async function setSortMode(group, mode) {
    if (!epoch || busy) return;
    const request = epoch;
    try {
        const next = await setQuickPanelSortMode(request, group.id, mode);
        if (!current(request)) return;
        // Only the ways of sorting change now; the counts stay as they were when the panel opened.
        usage = {...usage, folders: next.folders};
        render();
        view.feedback(tr(mode === "frequent" ? "sortedByUse" : "sortedByHand"));
    } catch (error) { if (current(request)) showError(error); }
}

/** Move a folder member to the front or the back of its list. */
function moveWithin(card, owner, front) {
    return commit({kind: "move", id: card.id, place: front ? gridPlace(owner.id, 0, 0) : folderPlace(layout, owner, card)});
}

function menuItems(id, event) {
    if (event.target.closest("#sidebar, #image-preview")) {
        return sidebar.menuItems(event.target.closest("[data-sidebar-item]")?.dataset.sidebarItem);
    }
    if (!layout || recovery) return [];
    // A popover opens where the menu was, or under the focused object when
    // the menu was requested from the keyboard.
    const at = event.type === "contextmenu" ? {x: event.clientX, y: event.clientY}
        : event.target.closest("[data-object],[data-resize-group]") ?? undefined;
    const card = layout.cards.find(card => card.id === id);
    const group = layout.groups.find(group => group.id === id);
    if (card) {
        const target = layout.bindings[id];
        const shared = layout.sync?.targets?.[id];
        // A folder shows every member the same size, so its cards have no size to change there.
        const owner = card.place.kind === "grid" ? groupOf(layout, card.place.group) : null;
        const filed = isFolder(owner);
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
                ...(filed ? (byHand(owner) ? [
                    item("moveToFront", () => moveWithin(card, owner, true)),
                    item("moveToBack", () => moveWithin(card, owner, false)),
                ] : []) : [item("resize", () => dialogs.resizeCard(card, at))]),
                item("move", () => dialogs.choosePlace({
                    title: tr("move"), span: card.span, card, preferred: card.place, at,
                    apply: place => commit({kind: "move", id, place}),
                })),
                item("remove", () => commit({kind: "remove", id}), true),
            ]),
        ];
    }
    if (group && editable()) {
        const folder = isFolder(group);
        return [
            item(folder ? "addToFolder" : "addToGroup", () => dialogs.pickTarget({group: id, at})),
            item("rename", () => dialogs.rename(group)),
            ...(folder ? [
                item(group.display_mode === "large" ? "makeCompact" : "makeLarge",
                    () => dialogs.changeMode(group, group.display_mode === "large" ? "compact" : "large", at)),
                item("expandFolder", () => dialogs.changeMode(group, "expanded", at)),
                item(byHand(group) ? "sortByUse" : "sortManual",
                    () => setSortMode(group, byHand(group) ? "frequent" : "manual")),
                item("moveFolder", () => dialogs.groupRect(group, "move", at)),
            ] : [
                item("moveGroup", () => dialogs.groupRect(group, "move", at)),
                item("resize", () => dialogs.groupRect(group, "resize", at)),
                // An empty area has nothing to put in a folder.
                ...(members(layout, group).length ? [item("foldFolder", () => dialogs.fold(group, at))] : []),
            ]),
            item("dissolve", () => dialogs.dissolve(group, at), true),
        ];
    }
    const gridRect = view.grid.getBoundingClientRect();
    const col = Math.floor((event.clientX - gridRect.x) / CELL);
    const row = Math.floor((event.clientY - gridRect.y) / CELL);
    const preferred = event.target.closest("#grid") && Number.isFinite(col) && Number.isFinite(row)
        ? gridPlace(null, col, row) : null;
    return [
        ...(!editable() ? [] : [
            item("add", () => dialogs.pickTarget({preferred, at})),
            item("newGroup", () => dialogs.groupRect(null, "create", at)),
            ...(history ? [{label: tr("undoAction", {action: undoLabel(history)}), run: undo}] : []),
        ]),
        item(layout.locked ? "unlock" : "lock", lock),
        item("reset", reset),
    ];
}

// Ctrl+Z and F2 act on the panel, never on a field the user is typing in.
function shortcut(event) {
    if (event.target.closest?.("input, textarea, select, [contenteditable]")) return false;
    const key = event.key.toLowerCase();
    if (event.ctrlKey && !event.altKey && !event.shiftKey && !event.metaKey && key === "z") {
        event.preventDefault();
        void undo();
        return true;
    }
    const object = view.currentObject();
    const target = event.key === "F2" && object && editable() && !busy
        && (layout.cards.find(item => item.id === object) ?? layout.groups.find(item => item.id === object));
    if (!target) return false;
    event.preventDefault();
    dialogs.rename(target);
    return true;
}

function dismiss() {
    cancelDrag();
    external.cancel();
    closeMenu();
    view.options.hidePopover();
    close();
    closePopover();
    cancelEdit();
    sidebar.hide();
    if (view.overflow.matches(":popover-open")) view.overflow.hidePopover();
    epoch = 0;
    busy = false;
    onTop = settingOnTop = false;
    history = null;
    usage = null;
    counted = false;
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
        focusCard(intent.id);
    } else if (intent?.kind === "place") {
        if (editable()) dialogs.offerSelection(intent.selection, {duplicate: intent.duplicate});
        else if (layout?.locked) view.feedback(tr("locked"), [], true);
    } else if (!document.activeElement || document.activeElement === document.body) {
        view.focusObject();
    }
};

// A card a folder keeps to itself is reached by opening the folder on it.
function focusCard(id) {
    const card = layout.cards.find(card => card.id === id);
    const owner = card?.place.kind === "grid" ? groupOf(layout, card.place.group) : null;
    if (isFolder(owner) && !view.grid.querySelector(`[data-folder="${owner.id}"] [data-object="${id}"]`)) {
        folders.show(owner.id);
        folders.restore(id);
    } else view.focusObject(id);
}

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
    followAnchor();
}, {passive: true});
new ResizeObserver(() => {
    view.renderDock(layout, failed, opening);
    view.updateOverflow();
    noteViewport();
}).observe(view.workspace);
window.addEventListener("resize", followAnchor);

document.addEventListener("click", event => {
    // A folder's tile, name or "more" cell opens what it holds.
    const opened = Number(event.target.closest("[data-folder-open]")?.dataset.folderOpen);
    if (layout?.groups.some(group => group.id === opened && isFolder(group))) {
        folders.toggle(opened);
        return;
    }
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
        // The dialog and light-dismissed popovers close themselves; an inline
        // edit handles its own Escape before the event reaches the document.
        if (layerOpen()) return;
        event.preventDefault();
        if (sidebar.escape()) return;
        void hideQuickPanel(epoch).catch(error => showError(error));
        return;
    }
    if (event.key === "Tab" && cancelDrag()) event.preventDefault();
    // A folder's flyout is for looking through it: arrows and Ctrl+Z work inside it.
    if (folders.navigate(event)) return;
    if (folders.isOpen() && shortcut(event)) return;
    if (layerOpen()) return;
    if (shortcut(event)) return;
    view.navigate(event);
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
        state, itemsFor: menuItems, isCurrent: current, onError: showError, idle: settled,
        allowed: () => !!epoch && !isOpen() && !busy,
    }).then(close => { closeMenu = close; }),
]);
await quickPanelReady();
