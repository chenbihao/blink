import {
    copyToClipboard, editQuickPanel, getQuickPanel, hideQuickPanel, invoke, openQuickPanelTarget,
    pickQuickPanelTarget, quickPanelFocused, quickPanelReady, quickPanelShortcutTarget, resetQuickPanelSize,
    setQuickPanelActiveWorkspace, setQuickPanelDensity, setQuickPanelSortMode, undoQuickPanel,
    updateQuickPanelViewport, approveQuickPanelTarget, commitQuickPanelDrop, receiveQuickPanelDrop,
    rebindQuickPanelBatch,
} from "../shared/api.js";
import {listen, normalizeError} from "../shared/tauri.js";
import {saveConfig} from "../shared/config-keys.js";
import {applyThemeFromConfigData} from "../shared/theme.js";
import {EVENTS} from "../shared/event-names.js";
import {ensureSpriteLoaded} from "../shared/icon.js";
import {markHeldModifiers} from "../shared/key-hints.js";
import {applyI18n} from "../i18n/index.js";
import {
    createDialogs, confirmPanelAction, editSharedUrl, isOpen, close, error as dialogError,
} from "./dialogs.js";
import {attachDrag} from "./drag.js";
import {attachExternalDrop} from "./external-drop.js";
import {createFolders} from "./folders.js";
import {createGroup, expandGroup, foldGroup} from "./groups.js";
import {cancelEdit, editInline, isEditing} from "./inline-edit.js";
import {placeLabel, undoLabel} from "./labels.js";
import {density} from "./density.js";
import {hideLabel} from "./name-label.js";
import {
    activeWorkspace, CELL, folderPlace, gridPlace, groupOf, isFolder, MAX_WORKSPACES, members,
    wirePlace, workspaceView,
} from "./layout.js";
import {attachMenu} from "./menu.js";
import {matchable, needsMatch} from "./match.js";
import {followAnchor, closePopover, error as popoverError, isPopoverOpen} from "./popover.js";
import {createSidebar} from "./sidebar.js";
import {tr} from "./strings.js";
import {targetItems} from "./target-menu.js";
import {isShortcut, targetLocation} from "./targets.js";
import * as view from "./view.js";

let epoch = 0;
let layout = null;
let recovery = null;
let history = null;
let busy = false;
let inFlight = null;
let onTop = false;
let settingOnTop = false;
let hideOnBlur = true;
let settingOnBlur = false;
let appearanceRevision = 0;
let layoutRead = 0;
// Launch counts as they stood when the panel opened. Launching a tile raises
// its count, and a folder sorted by use must not move its tiles under the
// pointer: the new order waits for the next time the panel opens.
let usage = null;
let counted = false;
let activeWorkspaceId = null;
const scrollMemory = new Map();
const failed = new Set();
const opening = new Set();
const currentWorkspaceId = () => activeWorkspace(layout, activeWorkspaceId).id;
/** The group a menu or a keyboard act is on: the focused one, else the one
 *  the pointer asked about, else none. */
const currentGroupId = () => {
    const focused = Number(document.activeElement?.dataset?.object);
    if (focused && layout.groups.some(group => group.id === focused)) return focused;
    return null;
};
const state = () => ({
    epoch,
    layout: view.visibleLayout(workspaceView(layout, activeWorkspaceId)),
    fullLayout: layout,
    activeWorkspaceId: currentWorkspaceId(),
    recovery,
    usage,
});
const current = value => value !== 0 && value === epoch;
const editable = () => !!layout && !layout.locked && !recovery;
// The dialog, a popover and an inline edit each own input while open.
const layerOpen = () => isOpen() || isPopoverOpen() || isEditing();
const typing = event => !!event.target.closest?.("input, textarea, select, [contenteditable]");
const dialogs = createDialogs({
    state, commit, pick: pickQuickPanelTarget, isCurrent: current, busy: () => busy, failed: () => failed,
    // A review binds its cards in one commit, so one step takes all of it back.
    commitBatch: bindings => commitLayout(
        (epoch, revision) => rebindQuickPanelBatch(epoch, revision, bindings), {kind: "rebind_batch", bindings}),
});
const cancelDrag = attachDrag({
    state, commit, busy: () => busy, feedback: view.feedback,
    switchWorkspace: id => switchWorkspace(id, {persist: true}),
});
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
let panelMenu;
let viewportFrame;
const sidebar = createSidebar({epoch: () => epoch});
const sidebarKeysAvailable = () => !layerOpen() && !panelMenu?.isOpen();
// Alt is the workbench's while it may act on `Alt+1` / `Alt+2` (see `sidebar.shortcut`):
// held, it shows which number chooses a column. A field the user is typing in, an IME
// composition, or a dialog, popover or edit that has the panel keeps the key, and
// nothing is marked. The marks go when the window loses focus or is hidden.
const forgetAlt = markHeldModifiers(window, document.documentElement, {
    alt: true,
    accept: event => !!epoch && sidebarKeysAvailable() && !typing(event) && !event.isComposing && event.keyCode !== 229,
});
const folders = createFolders({state, usage: () => usage, failed: () => failed, opening: () => opening});
const groups = {
    state: (group = null, at = null) => ({
        ...state(),
        group,
        groupId: group?.id ?? currentGroupId(),
        at,
        highlight: ids => view.highlight(ids),
    }),
};

function noteViewport() {
    if (viewportFrame != null) return;
    viewportFrame = requestAnimationFrame(() => {
        viewportFrame = null;
        if (epoch) void updateQuickPanelViewport(epoch, view.viewport()).catch(() => {});
    });
}

function render() {
    if (layout?.workspaces?.length) {
        activeWorkspaceId = activeWorkspace(layout, activeWorkspaceId).id;
    }
    view.render(layout, !editable(), failed, opening, usage, activeWorkspaceId);
    renderOnTop();
    renderHideOnBlur();
    sidebar.render();
    // The grid is new nodes, and so is the anchor a flyout hangs from.
    folders.rendered();
}

function switchWorkspace(id, {persist = true, focusTab = false} = {}) {
    if (!layout?.workspaces?.some(ws => ws.id === id)) return false;
    const prev = currentWorkspaceId();
    if (prev === id) return false;
    scrollMemory.set(prev, {left: view.workspace.scrollLeft, top: view.workspace.scrollTop});
    if (isPopoverOpen()) closePopover();
    cancelEdit();
    activeWorkspaceId = id;
    // The dock belongs to every workspace: switching redraws the grid only,
    // leaving the dock's DOM (and its focus) in place.
    view.render(layout, !editable(), failed, opening, usage, activeWorkspaceId, true);
    const saved = scrollMemory.get(id) ?? {left: 0, top: 0};
    view.workspace.scrollTo(saved.left, saved.top);
    if (persist && epoch) {
        void setQuickPanelActiveWorkspace(epoch, id).catch(() => {});
    }
    if (focusTab) {
        view.workspaceTabs?.querySelector(`[data-workspace-id="${id}"]`)?.focus({preventScroll: true});
    }
    return true;
}

function stepWorkspace(delta, focusTab = false) {
    const list = layout?.workspaces ?? [];
    if (list.length <= 1) return false;
    const index = list.findIndex(ws => ws.id === currentWorkspaceId());
    const next = list[(index + delta + list.length) % list.length];
    return switchWorkspace(next.id, {persist: true, focusTab});
}

function renderOnTop() {
    const button = view.button(tr("keepOnTop"), "pin", true, view.byId("keep-on-top"));
    button.setAttribute("aria-pressed", String(onTop));
    button.disabled = settingOnTop || (!onTop && !editable());
    view.optionsButton.toggleAttribute("data-on-top", onTop);
}

/** The "hide on blur" toggle in the options menu: pressed state follows the
 *  config, and changing it writes the same key the settings page writes.
 *  Same shape as "keep on top": icon + label, pressed state on accent. */
function renderHideOnBlur() {
    const button = view.button(tr("hideOnBlur"), "eye-off", true, view.byId("hide-on-blur"));
    button.setAttribute("aria-pressed", String(hideOnBlur));
    button.disabled = !editable();
}

async function setHideOnBlur(enabled) {
    if (settingOnBlur || !epoch) return;
    const request = epoch;
    settingOnBlur = true;
    renderHideOnBlur();
    try {
        await saveConfig("quick_panel_hide_on_blur", enabled);
        if (current(request)) hideOnBlur = enabled;
    } catch (error) {
        if (current(request)) showError(error);
    } finally {
        if (current(request)) {
            settingOnBlur = false;
            renderHideOnBlur();
        }
    }
}

async function appearance() {
    const revision = ++appearanceRevision;
    try {
        const config = await invoke("get_config");
        if (revision !== appearanceRevision) return;
        applyThemeFromConfigData(config);
        applyI18n(config?.language);
        hideOnBlur = config?.quick_panel_hide_on_blur !== false;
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
    const read = ++layoutRead;
    try {
        const result = await getQuickPanel(restore, showEpoch || null);
        if (showEpoch !== epoch || (!restore && !result.recovery && result.layout?.revision < layout?.revision)) return;
        if (synchronized) {
            if (layout?.revision === result.layout?.revision && recovery === result.recovery) {
                banner(showEpoch);
                return;
            }
            cancelDrag();
            external.cancel();
            panelMenu?.close();
            view.options.hidePopover();
            close();
            closePopover();
            cancelEdit();
            failed.clear();
        }
        ({layout, recovery} = result);
        history = result.undo ?? null;
        // The tier is this device's, and it is in force before anything is
        // drawn. A wider cell can leave the window too narrow for the sidebar.
        if (view.applyDensity(result.usage?.density) !== 1) sidebar.measure();
        if (!counted) {
            usage = result.usage ?? null;
            counted = true;
            if (activeWorkspaceId == null && usage?.active_workspace != null) {
                activeWorkspaceId = usage.active_workspace;
            }
        }
        // Why the layout cannot be worked on, and the way back, stays above the
        // layout for as long as that is so: a notice would go by itself.
        banner(showEpoch);
        render();
        // A sync can bring cards this device has nothing to open. Offer to go
        // through them while the user is looking at what it did.
        if (synchronized) offerMatch();
    } catch (error) {
        if (showEpoch !== epoch) return;
        // A restore that did not take leaves the layout as it was, and its way
        // back with it. A read that failed is said where the layout is, with a
        // way to try again that stays until one does.
        if (restore) view.feedback(tr("saveFailed"), [], true);
        else if (read === layoutRead) view.recovery({message: tr("loadFailed"), action: [tr("retry"), () => refresh(showEpoch)]});
    } finally {
        if (restore && showEpoch === epoch) busy = false;
    }
}

/** The strip above the layout while the layout cannot be worked on, and the way back from that. */
function banner(request) {
    const reason = {backup: "recovery", newer_version: "newer", unreadable: "unreadable"}[recovery];
    view.recovery(reason && {message: tr(reason),
        action: recovery === "backup" ? [tr("restore"), () => refresh(request, true)] : null});
}

/** Offer a review of the cards this device has nothing to open, once there is a list of them. */
function offerMatch() {
    const cards = layout && !recovery ? matchable(layout, failed) : [];
    if (cards.length < 2) return;
    view.feedback(tr("matchOffer", {count: cards.length}), [[tr("smartMatch"), () => dialogs.matchAll(cards)]]);
}

function withWorkspace(edit) {
    const ws = currentWorkspaceId();
    if (edit.place?.kind === "grid" && edit.place.workspace == null) {
        return {...edit, place: {...edit.place, workspace: ws}};
    }
    if ((edit.kind === "create_group" || edit.kind === "create_folder") && edit.workspace == null) {
        return {...edit, workspace: ws};
    }
    return edit;
}

// Rust reads a grid place's workspace as a u32: `null` would be rejected at
// the IPC boundary, so every grid place leaves the panel with its workspace.
function commit(edit, options) {
    const normalized = withWorkspace(edit);
    const wire = normalized.place?.kind === "grid" ? {...normalized, place: wirePlace(normalized.place)} : normalized;
    return commitLayout((epoch, revision) => editQuickPanel(epoch, revision, wire), wire, options);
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
    if (edit.kind === "rebind_batch") return [tr("matched", {count: edit.bindings.length}), actions];
    if (edit.kind === "drop") return [tr("dropAdded", {count: added.length}), actions];
    if (edit.kind === "create_folder") {
        return [edit.title ? tr("folderCreated", {title: edit.title}) : tr("folderCreatedUnnamed"), actions];
    }
    if (edit.kind === "set_group_mode") return [tr("groupModeSet", {mode: tr("mode_" + edit.mode)}), actions];
    if (edit.kind === "fold_group") return [tr("folded"), actions];
    if (edit.kind === "expand_group") return [tr("expanded"), actions];
    if (edit.kind === "create_workspace") return [tr("workspaceCreated", {title: edit.title}), actions];
    if (edit.kind === "remove_workspace") return [tr("workspaceDeleted"), actions];
    if (edit.kind === "move_card_to_workspace" || edit.kind === "move_group_workspace") {
        const ws = layout.workspaces?.find(item => item.id === edit.workspace);
        return [ws ? tr("workspaceMoved", {title: ws.title}) : "", actions];
    }
    const card = added.find(card => card.id === result.focus) ?? added[0];
    // A card that has landed can be seen where it is: it says so only when
    // there is something to do about it.
    return [edit.kind === "add" && card && actions.length ? tr("placed", {place: placeLabel(layout, card.place)}) : "", actions];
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
        if (edit.kind === "create_workspace" && result.focus) {
            activeWorkspaceId = result.focus;
            if (epoch) void setQuickPanelActiveWorkspace(epoch, result.focus).catch(() => {});
        }
        if (["rebind", "remove", "approve_target", "restore_binding"].includes(edit.kind)) failed.delete(edit.id);
        if (edit.kind === "rebind_batch") edit.bindings.forEach(({id}) => failed.delete(id));
        close();
        // A form is done with once it commits. A folder's flyout shows the
        // folder, so it stays and is rebuilt over the new layout.
        if (!folders.isOpen()) closePopover();
        render();
        const object = result.focus ?? focus;
        if (folders.isOpen()) folders.restore(object);
        // Cards reviewed together, or put back together, may be in another
        // workspace or inside a folder.
        else if (object && (edit.kind === "rebind_batch" || result.reverted?.kind === "rebind")) focusCard(object);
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

// `intent` is what to do with the card's target: "open", "reveal" (show the bound
// file in File Explorer) or "reveal_target" (show what a bound shortcut points to).
async function activate(card, intent = "open") {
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
        await openQuickPanelTarget(request, layout.revision, card.id, intent);
        if (!current(request)) return;
        failed.delete(card.id);
    } catch (error) {
        if (!current(request)) return;
        const reason = normalizeError(error).message;
        if (reason === "old_session") return;
        // A shortcut to a web address or a shell object has no target to show. That is
        // not the card failing to open: it is not marked, and opening it goes as before.
        if (reason === "no_target_path") { showError(error, "shortcutNoTarget"); return; }
        if (reason !== "invalid_target" && reason !== "open_failed") { showError(error, "openFailed"); return; }
        failed.add(card.id);
        render();
        if (folders.isOpen()) folders.restore(card.id);
        else view.focusObject(card.id);
        view.feedback(tr(reason === "invalid_target" ? "invalidTarget" : "openFailed"), [
            [tr("retry"), () => activate(card, intent)], [tr("rebind"), () => dialogs.pickTarget({card})],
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

/** Put text on the clipboard and say which it was, while this is still the session that asked. */
async function copyText(text, done) {
    const request = epoch;
    try {
        await copyToClipboard(text);
        if (current(request)) view.feedback(tr(done));
    } catch {
        if (current(request)) view.feedback(tr("copyFailed"), [], true);
    }
}

const copyLocation = target => copyText(targetLocation(target),
    target.kind === "web" ? "urlCopied" : isShortcut(target) ? "shortcutCopied" : "copied");

/** Where a card's shortcut points, as the host reads it from the file. */
async function copyShortcutTarget(card) {
    const request = epoch;
    try {
        const path = await quickPanelShortcutTarget(request, layout.revision, card.id);
        if (!current(request)) return;
        // A shortcut to a web address or a shell object has no path to copy.
        if (path) await copyText(path, "copied");
        else view.feedback(tr("shortcutNoTarget"), [], true);
    } catch (error) {
        if (current(request)) showError(error, "copyFailed");
    }
}

const item = (key, run, danger = false) => ({label: tr(key), run, danger});
const reset = () => resetQuickPanelSize(epoch).catch(error => showError(error));
const lock = () => {
    // Nothing to lock or unlock without a board read: say so instead of clicking
    // away silently (0.31.17).
    if (!layout) { view.feedback(tr("loadFailed"), [], true); return; }
    commit({kind: "lock", locked: !layout.locked});
};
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
    // A stashed image or a note is asked about from its card or from the preview it is shown in.
    if (event.target.closest("#sidebar, .qp-preview-pane")) {
        return sidebar.menuItems(event.target.closest("[data-sidebar-item]")?.dataset.sidebarItem,
            {preview: !!event.target.closest(".qp-preview-pane")});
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
        // A card with nothing to open opens on what it could be bound to.
        const launchItems = targetItems({
            target, pending: !!shared?.pending, failed: failed.has(id),
            locate: needsMatch(layout, failed, card) ? "smartMatch" : "rebind",
        }, {
            open: intent => activate(card, intent),
            locate: () => dialogs.pickTarget({card}),
            rebind: () => dialogs.pickTarget({card, initial: target.url}),
            review: () => reviewSharedTarget(card),
            showSource: () => dialogs.showSource(target),
            copyPath: () => copyLocation(target),
            copyTarget: () => copyShortcutTarget(card),
        });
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
        const multiWorkspace = (layout.workspaces?.length ?? 0) > 1;
        return [
            item(folder ? "addToFolder" : "addToGroup", () => dialogs.pickTarget({group: id, at})),
            item("rename", () => dialogs.rename(group)),
            ...(multiWorkspace ? [item("moveWorkspace", () => dialogs.moveGroupWorkspace(group, at))] : []),
            ...(folder ? [
                item("expandFolder", () => expandGroup(groups.state(group, at))),
                item(group.display_mode === "large" ? "makeCompact" : "makeLarge",
                    () => dialogs.changeMode(group, group.display_mode === "large" ? "compact" : "large", at)),
                item("moveFolder", () => dialogs.groupRect(group, "move", at)),
                item(byHand(group) ? "sortByUse" : "sortManual",
                    () => setSortMode(group, byHand(group) ? "frequent" : "manual")),
            ] : [
                item("moveGroup", () => dialogs.groupRect(group, "move", at)),
                item("resize", () => dialogs.groupRect(group, "resize", at)),
                // An empty area has nothing to put in a folder.
                ...(members(layout, group).length ? [item("foldFolder", () => foldGroup(groups.state(group, at)))] : []),
            ]),
            item("dissolve", () => dialogs.dissolve(group, at)),
        ];
    }
    const wsTab = event.target.closest?.(".qp-workspace-tab");
    if (wsTab && editable()) {
        const ws = layout.workspaces?.find(item => item.id === Number(wsTab.dataset.workspaceId));
        if (ws) {
            return [
                item("renameWorkspace", () => renameWorkspaceInline(ws)),
                ...((layout.workspaces?.length ?? 0) > 1
                    ? [item("deleteWorkspace", () => removeWorkspace(ws), true)] : []),
            ];
        }
    }
    const gridRect = view.grid.getBoundingClientRect();
    const col = Math.floor((event.clientX - gridRect.x) / CELL);
    const row = Math.floor((event.clientY - gridRect.y) / CELL);
    const preferred = event.target.closest("#grid") && Number.isFinite(col) && Number.isFinite(row)
        ? gridPlace(null, col, row) : null;
    return [
        ...(!editable() ? [] : [
            item("add", () => dialogs.pickTarget({preferred, at})),
            // One tap makes a 2×2 there, or where the board has room (0.31.20).
            item("newGroup", () => {
                const clicked = event.target.closest("#grid") && Number.isFinite(col) && Number.isFinite(row);
                void createGroup({...groups.state(), at: clicked ? {x: Math.max(0, col), y: Math.max(0, row)} : null});
            }),
            ...(history ? [{label: tr("undoAction", {action: undoLabel(history)}), run: undo}] : []),
        ]),
        item(layout.locked ? "unlock" : "lock", lock),
        item("reset", reset),
    ];
}

// Ctrl+Z and F2 act on the panel, never on a field the user is typing in.
function shortcut(event) {
    if (typing(event)) return false;
    const key = event.key.toLowerCase();
    if (event.ctrlKey && !event.altKey && !event.shiftKey && !event.metaKey && key === "z") {
        event.preventDefault();
        void undo();
        return true;
    }
    const wsTab = document.activeElement?.closest?.(".qp-workspace-tab");
    if (event.key === "F2" && wsTab && editable() && !busy) {
        const ws = layout.workspaces?.find(item => item.id === Number(wsTab.dataset.workspaceId));
        if (ws) {
            event.preventDefault();
            renameWorkspaceInline(ws);
            return true;
        }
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
    panelMenu?.close();
    view.options.hidePopover();
    close();
    closePopover();
    cancelEdit();
    sidebar.hide();
    // Hidden with Alt still marked, the marks would be there when the window is shown again.
    forgetAlt();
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
    view.recovery(null);
    // Shown when the panel was hidden, a name would be there when it is shown again.
    hideLabel();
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
    if (intent?.kind === "sidebar_note") {
        await sidebarReady;
    } else if (intent?.kind === "focus" && layout?.cards.some(card => card.id === intent.id)) {
        focusCard(intent.id);
    } else if (intent?.kind === "place") {
        if (editable()) dialogs.offerSelection(intent.selection, {duplicate: intent.duplicate});
        else if (layout?.locked) view.feedback(tr("locked"), [], true);
    } else if (intent?.kind === "match") {
        // Asked for from the settings page after a sync.
        const cards = layout && !recovery ? matchable(layout, failed) : [];
        if (cards.length) dialogs.matchAll(cards);
        else if (layout) view.focusObject();
    } else if (!document.activeElement || document.activeElement === document.body) {
        view.focusObject();
    }
};

// A card a folder keeps to itself is reached by opening the folder on it.
function focusCard(id) {
    const card = layout.cards.find(card => card.id === id);
    if (card?.place.kind === "grid" && card.place.workspace && card.place.workspace !== currentWorkspaceId()) {
        switchWorkspace(card.place.workspace, {persist: true});
    }
    const owner = card?.place.kind === "grid" ? groupOf(layout, card.place.group) : null;
    if (isFolder(owner) && !view.grid.querySelector(`[data-folder="${owner.id}"] [data-object="${id}"]`)) {
        folders.show(owner.id);
        folders.restore(id);
    } else view.focusObject(id);
}

function renameWorkspaceInline(ws) {
    if (!editable() || !ws) return;
    const tab = view.workspaceTabs?.querySelector(`[data-workspace-id="${ws.id}"]`);
    if (!tab) return;
    // The input covers the tab, as it covers a card's name.
    editInline({anchor: tab, value: ws.title, save: title => commit({kind: "rename_workspace", id: ws.id, title})});
}

async function createWorkspace() {
    if (!editable() || busy) return;
    const list = layout.workspaces ?? [];
    if (list.length >= MAX_WORKSPACES) {
        view.feedback(tr("workspaceLimit"), [], true);
        return;
    }
    const title = tr("workspaceDefault", {index: list.length + 1});
    const ok = await commit({kind: "create_workspace", title});
    if (ok) {
        const created = layout.workspaces?.find(ws => ws.id === activeWorkspaceId);
        if (created) renameWorkspaceInline(created);
    }
}

function removeWorkspace(ws) {
    if (!editable() || !ws || (layout.workspaces?.length ?? 0) <= 1) return;
    const count = layout.cards.filter(card => card.place.kind === "grid" && card.place.workspace === ws.id).length;
    if (count === 0) {
        void commit({kind: "remove_workspace", id: ws.id, target: null});
        return;
    }
    const fallback = layout.workspaces.find(item => item.id !== ws.id);
    confirmPanelAction(
        tr("deleteWorkspaceTitle", {title: ws.title}),
        tr("deleteWorkspaceHint", {count}),
        tr("deleteWorkspaceMove", {target: fallback.title}),
        () => commit({kind: "remove_workspace", id: ws.id, target: fallback.id}),
        {
            label: tr("deleteWorkspaceDrop"),
            run: () => commit({kind: "remove_workspace", id: ws.id, target: null}),
        },
    );
}

async function toggleOnTop() {
    // No session to act on: say so instead of a click that does nothing (0.31.17).
    if (!epoch) { view.feedback(tr("workbenchNotReady"), [], true); return; }
    if (settingOnTop) return;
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

/**
 * Draw at another density. The host keeps the window about the size it had,
 * so the grid now holds other cells: the view stays on the cell it showed and
 * scrolls to whatever no longer fits.
 */
async function setDensity(name) {
    if (!epoch || busy || name === density()) return;
    const request = epoch;
    const shown = {left: view.workspace.scrollLeft, top: view.workspace.scrollTop};
    busy = true;
    try {
        await setQuickPanelDensity(request, name);
        if (!current(request)) return;
        const ratio = view.applyDensity(name);
        usage = {...usage, density: name};
        for (const saved of scrollMemory.values()) {
            saved.left *= ratio;
            saved.top *= ratio;
        }
        view.workspace.scrollTo(shown.left * ratio, shown.top * ratio);
        sidebar.measure();
        render();
        // Snap the window to whole cells of the new tier so the board keeps
        // the same cell count at every density (0.31.17). The viewport note
        // must follow the resize: measured before it, the old window size is
        // divided by the new cell and reports too many cells.
        await resetQuickPanelSize(request, name).catch(() => {});
        noteViewport();
    } catch (error) {
        if (current(request)) showError(error);
    } finally {
        if (current(request)) busy = false;
    }
}

view.workspaceAdd?.addEventListener("click", () => void createWorkspace());
view.workspaceTabs?.addEventListener("click", event => {
    const tab = event.target.closest(".qp-workspace-tab");
    if (tab) switchWorkspace(Number(tab.dataset.workspaceId), {persist: true});
});
view.workspaceTabs?.addEventListener("dblclick", event => {
    const tab = event.target.closest(".qp-workspace-tab");
    const ws = tab && layout?.workspaces?.find(item => item.id === Number(tab.dataset.workspaceId));
    if (ws) renameWorkspaceInline(ws);
});
view.workspaceTabs?.addEventListener("wheel", event => {
    if (Math.abs(event.deltaY) > Math.abs(event.deltaX)) {
        view.workspaceTabs.scrollLeft += event.deltaY;
        event.preventDefault();
    }
}, {passive: false});
view.options.addEventListener("click", event => {
    const button = event.target.closest("button");
    // A tier takes effect at once. The menu stays open to try the others.
    const tier = button?.dataset.density;
    if (tier) { void setDensity(tier); return; }
    const action = button?.id;
    if (!action) return;
    // "New group" makes one where the board has room, anchored on this
    // button: the menu closes behind it, as the other actions do.
    if (action === "group") {
        view.options.hidePopover();
        view.optionsButton.focus({preventScroll: true});
        createGroup(groups.state());
        return;
    }
    view.options.hidePopover();
    view.optionsButton.focus({preventScroll: true});
    if (action === "options-add") dialogs.pickTarget();
    else if (action === "lock") void lock();
    else if (action === "keep-on-top") void toggleOnTop();
    else if (action === "hide-on-blur") void setHideOnBlur(!hideOnBlur);
    else if (action === "match") dialogs.matchAll(matchable(layout, failed));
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
// Icons come in two files, chosen by how many device pixels they are drawn at.
// That changes when the window moves to a screen of another scale.
let resolution = matchMedia(`(resolution: ${devicePixelRatio}dppx)`);
resolution.addEventListener("change", function rescaled() {
    resolution.removeEventListener("change", rescaled);
    resolution = matchMedia(`(resolution: ${devicePixelRatio}dppx)`);
    resolution.addEventListener("change", rescaled);
    if (epoch && !layerOpen()) render();
});

document.addEventListener("click", event => {
    // A folder's preview, expand button or "+N All" cell opens what it holds.
    // Clicking a folder's name with the pointer only focuses it so a second
    // click can rename it instead of opening the flyout; keyboard Enter/Space
    // (event.detail === 0) on the folder name still opens the flyout.
    const edited = isEditing() && !event.target.closest("#inline-input");
    const opener = event.target.closest("[data-folder-open]");
    const opened = Number(opener?.dataset.folderOpen);
    const onFolderName = !!event.target.closest(".qp-folder-name, .qp-folder-label");
    if (!edited && (!onFolderName || event.detail === 0)
        && layout?.groups.some(group => group.id === opened && isFolder(group))) {
        folders.toggle(opened);
        return;
    }
    const id = Number(event.target.closest(".qp-card")?.dataset.object);
    const card = layout?.cards.find(card => card.id === id);
    if (card && !edited) void activate(card);
});

// Double-clicking a group's or folder's name edits it inline; a single click
// only focuses, and locked boards do not allow renaming.
document.addEventListener("dblclick", event => {
    if (!editable() || busy || event.target.closest("#inline-input") || isEditing()) return;
    const target = event.target.closest(".qp-group-heading, .qp-folder-tile");
    const id = Number(target?.dataset.object);
    const group = id && layout?.groups.find(item => item.id === id);
    if (group) {
        event.preventDefault();
        dialogs.rename(group);
    }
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
        if (cancelDrag() || external.cancel() || panelMenu?.close()) { event.preventDefault(); return; }
        // The dialog and light-dismissed popovers close themselves; an inline
        // edit handles its own Escape before the event reaches the document.
        if (layerOpen()) return;
        event.preventDefault();
        if (sidebar.escape()) return;
        void hideQuickPanel(epoch).catch(error => showError(error));
        return;
    }
    if (event.key === "Tab" && !event.altKey && !event.metaKey) {
        if (cancelDrag()) { event.preventDefault(); return; }
        const multi = (layout?.workspaces?.length ?? 0) > 1;
        if (multi && !layerOpen() && !typing(event)) {
            // The keyboard switches whatever it is resting on: the column's
            // own tabs under the grid, or the sidebar's tabs once the pointer
            // moved there. Ctrl+Tab keeps the grid's columns for itself.
            const inGridOrTabs = !!event.target.closest?.("#workspace, #workspaces, #sidebar, #sidebar-tabs, #sidebar-scroll")
                || event.target === document.body;
            if (event.ctrlKey || inGridOrTabs) {
                event.preventDefault();
                if (event.target.closest?.("#sidebar")) sidebar.stepTab(event.shiftKey ? -1 : 1);
                else stepWorkspace(event.shiftKey ? -1 : 1, !!event.target.closest?.("#workspaces"));
                return;
            }
        }
    }
    // The columns answer Alt+1 and Alt+2 while nothing else has the keyboard. They
    // leave the workspace alone: each is switched from its own entry.
    if (sidebarKeysAvailable() && sidebar.shortcut(event)) return;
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
        state, itemsFor: menuItems, isCurrent: current, onError: error => showError(error, "menuFailed"),
        onClose: sidebar.unlockPreview, idle: settled, allowed: () => !!epoch && !isOpen() && !busy,
    }).then(menu => { panelMenu = menu; }),
]);
await quickPanelReady();
