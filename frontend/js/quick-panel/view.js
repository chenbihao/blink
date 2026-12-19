import {getCurrentWindow} from "../shared/tauri.js";
import {renderIcon} from "../shared/icon.js";
import {
    activeWorkspace, canvasSize, CELL, dockCards, inFolder, isFolder, MAX_WORKSPACES,
    positionRect, shownMembers, workspaceView,
} from "./layout.js";
import {density, DOCK_ICON, DOCK_ICON_GAP, GRID_ICON, iconSize, narrowBelow, setDensity} from "./density.js";
import {matchable} from "./match.js";
import {tr} from "./strings.js";
import {iconUrl, targetLocation} from "./targets.js";
import {hideLabel, holdLabels, releaseLabels, setLabel} from "./name-label.js";
import {groupName} from "./labels.js";

export const byId = id => document.getElementById(id);
const root = document.documentElement;
export const workspace = byId("workspace");
export const grid = byId("grid");
export const dock = byId("dock");
export const overflow = byId("overflow");
export const more = byId("more");
export const options = byId("options");
export const optionsButton = byId("options-button");
export const popover = byId("popover");
export const workspacesNav = byId("workspaces");
export const workspaceTabs = byId("workspace-tabs");
export const workspaceAdd = byId("workspace-add");
const addShortcut = byId("options-add");
const toolbarGroup = byId("group");
const lock = byId("lock");
const match = byId("match");
const row = dock.parentElement;
let renderedLayout;
let expansion = {};
let openFolder = null;

export function button(label, icon, withText = true, element = document.createElement("button")) {
    element.type = "button";
    element.setAttribute("aria-label", label);
    // A button with text of its own says its name already; one without has it from the panel's label.
    setLabel(element, withText ? "" : label);
    element.replaceChildren();
    if (icon) element.append(renderIcon(icon));
    if (withText) {
        const text = document.createElement("span");
        text.textContent = label;
        element.append(text);
    }
    return element;
}

function position(element, rect) {
    element.classList.add("qp-position");
    for (const key of ["x", "y", "w", "h"]) element.style.setProperty("--" + key, rect[key]);
    return element;
}

export function viewport() {
    return {
        x: Math.floor(workspace.scrollLeft / CELL),
        y: Math.floor(workspace.scrollTop / CELL),
        w: Math.max(1, Math.floor(workspace.clientWidth / CELL)),
        h: Math.max(1, Math.floor(workspace.clientHeight / CELL)),
    };
}

export function visibleLayout(layout) {
    if (!layout) return null;
    const {columns, rows} = canvasSize(layout, viewport(), expansion);
    if (columns === layout.columns && rows === layout.rows) return layout;
    return {...layout, columns, rows};
}

function updateCanvas() {
    // CSS fills the available space. Only content and the placement preview
    // can require the scrollable area to exceed the viewport.
    const minimum = renderedLayout && canvasSize(renderedLayout, {w: 0, h: 0}, expansion);
    grid.style.setProperty("--min-cols", minimum?.columns ?? 0);
    grid.style.setProperty("--min-rows", minimum?.rows ?? 0);
}

export function expandCanvas(dimension, size) {
    expansion[dimension] = size;
    updateCanvas();
}

export function resetCanvasExpansion() {
    if (expansion.columns == null && expansion.rows == null) return;
    expansion = {};
    updateCanvas();
}

// How long a notice stays, by what it is for (0.31.6): a confirmation goes by
// itself, a failure a little longer, and an offer with something to click long
// enough to be taken. Pointing at it, or tabbing into it, stops the clock.
const NOTICE_MS = {confirmation: 2500, failure: 3500, offer: 6000};
const feedbackElement = byId("feedback");
const feedbackDismiss = byId("dismiss-status");
let feedbackTimer;
let feedbackDuration = 0;
let pauseOnHover = false;
// Which notice is on show. A timer set for an earlier one, or for a panel
// session that has gone, clears nothing of the one on show now.
let feedbackSerial = 0;
// The control the keyboard came from into the notice, for when the notice
// changes under it or goes away.
let feedbackReturn;
// Whether the pointer is over the notice, and whether the keyboard is in it:
// either stops its clock, and a notice that replaces another inherits both.
let overNotice = false, inNotice = false;

function stopNotice() {
    clearTimeout(feedbackTimer);
    feedbackTimer = undefined;
}

/** The clock runs only while the notice has time left and neither the pointer nor the keyboard is on it. */
function keepNotice() {
    stopNotice();
    if (!feedbackDuration || inNotice || (pauseOnHover && overNotice)) return;
    const serial = feedbackSerial;
    feedbackTimer = setTimeout(() => { if (serial === feedbackSerial) feedback(""); }, feedbackDuration);
}

/** The keyboard leaves a notice that no longer has what it was on: back to where it came from. */
function leaveNotice(back) {
    feedbackReturn = null;
    if (back && back !== document.body && back.isConnected && !back.closest("[hidden]")) back.focus({preventScroll: true});
    else focusObject(lastFocus);
}

/**
 * Say something at the foot of the panel, above the dock. It covers the grid
 * there without moving anything, goes by itself after `NOTICE_MS`, and is
 * replaced by the next thing said — without its clock starting under a pointer
 * or a keyboard that is still on it.
 *
 * A confirmation has no close button: it is on its way out anyway. A failure
 * and an offer (`actions`, such as Undo) keep one, and an offer stays longest.
 */
export function feedback(message, actions = [], error = false) {
    const wasFocused = feedbackElement.contains(document.activeElement);
    const returnTo = feedbackReturn;
    stopNotice();
    byId("status").textContent = message;
    feedbackElement.hidden = !message;
    feedbackElement.toggleAttribute("data-error", error);
    feedbackDismiss.hidden = !error && !actions.length;
    byId("status-actions").replaceChildren(...actions.map(([label, run]) => {
        const control = button(label);
        control.addEventListener("click", run);
        return control;
    }));
    // A button the keyboard was on may be gone with what replaced it; nothing
    // is said when the notice goes, so where the pointer is is for it to say again.
    if (!message) overNotice = false;
    inNotice = Boolean(message) && feedbackElement.contains(document.activeElement);
    if (wasFocused && !inNotice) leaveNotice(returnTo);
    // Reckoned after the keyboard has been sent on its way: leaving the notice
    // must not start a clock that is about to be stopped or left stopped.
    pauseOnHover = actions.length > 0;
    feedbackDuration = message ? (pauseOnHover ? NOTICE_MS.offer : error ? NOTICE_MS.failure : NOTICE_MS.confirmation) : 0;
    ++feedbackSerial;
    keepNotice();
}

feedbackElement.addEventListener("pointerenter", () => {
    overNotice = true;
    if (pauseOnHover) stopNotice();
});
feedbackElement.addEventListener("pointerleave", () => {
    overNotice = false;
    if (pauseOnHover) keepNotice();
});
feedbackElement.addEventListener("focusin", event => {
    if (!feedbackElement.contains(event.relatedTarget)) feedbackReturn = event.relatedTarget;
    inNotice = true;
    stopNotice();
});
feedbackElement.addEventListener("focusout", event => {
    if (feedbackElement.contains(event.relatedTarget)) return;
    feedbackReturn = null;
    inNotice = false;
    keepNotice();
});

/**
 * Why the layout cannot be worked on, and the way back from it, kept above the
 * layout for as long as that is so: it is a state to act on, not a notice that
 * goes by itself. `action` is a `[label, run]` pair, or none when there is
 * nothing to do here but restart or upgrade.
 */
export function recovery(state) {
    const banner = byId("recovery");
    const restore = byId("recovery-restore");
    const wasFocused = document.activeElement === restore;
    banner.hidden = !state;
    byId("recovery-message").textContent = state?.message ?? "";
    // The same button is drawn again each time: one handler, not one more.
    restore.hidden = !state?.action;
    restore.onclick = null;
    if (state?.action) {
        button(state.action[0], null, true, restore);
        restore.onclick = () => state.action[1]();
    } else if (wasFocused) focusObject();
}

let lastFocus = null;
let capacity = -1;
let gridFocus = null;
let dockFocus = null;
const visibleObjects = () => [...document.querySelectorAll("[data-object]")];

/**
 * Draw the panel at a density tier: the root's attribute lets the CSS follow,
 * and the layout's cell with it. Returns how much every size scaled by, or 1
 * when it was already this tier.
 */
export function applyDensity(name) {
    const ratio = setDensity(name);
    if (ratio !== 1) root.setAttribute("data-density", density());
    return ratio;
}

/**
 * Whether the window is too narrow for the sidebar beside the grid. The root
 * carries it for the CSS, and the sidebar keeps its own drawer state.
 */
export function narrow() {
    const tight = window.innerWidth < narrowBelow();
    root.toggleAttribute("data-narrow", tight);
    return tight;
}

/** Mark the tier in force in the options menu. */
function renderDensity() {
    for (const control of document.querySelectorAll("#density [data-density]")) {
        const tier = control.dataset.density;
        control.textContent = tr("density_" + tier);
        control.setAttribute("aria-pressed", String(tier === density()));
        // "Small" says which; "Small icons" is what it does.
        setLabel(control, tr("density_" + tier + "Title"));
    }
    const caption = byId("density-label");
    if (caption) caption.textContent = tr("iconSize");
}

function renderWorkspaces(rawLayout, activeId, locked) {
    if (!workspacesNav || !workspaceTabs || !workspaceAdd) return;
    workspacesNav.setAttribute("aria-label", tr("workspaces"));
    const list = rawLayout?.workspaces ?? [];
    const single = list.length <= 1;
    workspacesNav.toggleAttribute("data-single", single);
    workspaceTabs.replaceChildren(...list.map(ws => {
        const tab = document.createElement("button");
        tab.type = "button";
        tab.className = "qp-workspace-tab";
        tab.setAttribute("role", "tab");
        tab.dataset.workspaceId = ws.id;
        tab.setAttribute("aria-selected", String(ws.id === activeId));
        tab.tabIndex = ws.id === activeId ? 0 : -1;
        // A long name is cut in the tab; the label has it whole.
        setLabel(tab, ws.title);
        const label = document.createElement("span");
        label.textContent = ws.title;
        tab.append(label);
        return tab;
    }));
    button(tr("newWorkspace"), "plus", false, workspaceAdd);
    workspaceAdd.disabled = locked || !rawLayout || list.length >= MAX_WORKSPACES;
}

/**
 * Draw the board. `skipDock` leaves the dock row alone: dock cards belong to
 * every workspace, so a workspace switch redraws the grid without touching
 * the dock (0.31.17 — rebuilding it flashed the row for a frame).
 */
export function render(rawLayout, locked, failed, opening, usage, activeWorkspaceId = null, skipDock = false) {
    // The board is about to be new nodes. A name on show was put next to the old ones, and
    // may stand over the text of one of them: it goes, and that text comes back.
    hideLabel();
    const layout = workspaceView(rawLayout, activeWorkspaceId);
    renderedLayout = layout;
    const active = document.activeElement;
    const home = active?.closest("#popover") ?? document;
    const restore = visibleObjects().includes(active) ? Number(active.dataset.object) : null;
    byId("title-text").textContent = tr("title");
    renderDensity();
    renderWorkspaces(rawLayout, layout?.activeWorkspaceId ?? activeWorkspace(rawLayout, activeWorkspaceId).id, locked);
    button(tr("add"), "plus", true, addShortcut);
    button(tr("newGroup"), "folder", true, toolbarGroup);
    button(tr(layout?.locked ? "unlock" : "lock"), layout?.locked ? "shield" : "lock", true, lock);
    button(tr(layout?.locked ? "optionsLocked" : "options"), layout?.locked ? "lock" : "ellipsis", false, optionsButton);
    optionsButton.toggleAttribute("data-locked", !!layout?.locked);
    optionsButton.disabled = !layout;
    workspace.toggleAttribute("data-locked", locked);
    button(tr("close"), "x", false, byId("close"));
    button(tr("more"), "ellipsis", false, more);
    button(tr("close"), "x", false, byId("dismiss-status"));
    // Both are the board's own: nothing can be put on a board that is locked or not read.
    addShortcut.disabled = locked || !layout;
    toolbarGroup.disabled = locked || !layout;
    lock.disabled = !layout;
    byId("close").disabled = false;
    // Binding is this device's own, which a lock does not forbid. A review is
    // offered once there is a list of cards to go through.
    const unbound = rawLayout ? matchable(rawLayout, failed).length : 0;
    button(tr("matchAllTitle", {count: unbound}), "sparkles", true, match).hidden = unbound < 2;
    grid.replaceChildren();
    updateCanvas();
    if (layout) {
        // An area's whole rect is cells: the heading is drawn inside the first
        // row, and every row of the rect is a place for a member.
        const bodies = new Map();
        for (const group of layout.groups) {
            const frame = position(document.createElement("section"), group.rect);
            if (isFolder(group)) {
                grid.append(folder(frame, group, layout, failed, opening, usage));
                continue;
            }
            frame.classList.add("qp-group");
            frame.dataset.group = group.id;
            const accessible = groupName(layout, group);
            // An unnamed group shows no fake title at rest: hovering or focusing
            // reveals a faint hint via [data-unnamed], while assistive tech reads
            // its localized position fallback.
            const header = button(group.title, null);
            header.setAttribute("aria-label", accessible);
            header.dataset.object = group.id;
            header.dataset.group = group.id;
            header.className = "qp-group-heading";
            if (!group.title) {
                header.dataset.unnamed = "";
                header.dataset.hint = tr("doubleClickToName");
            }
            if (!locked) header.prepend(renderIcon("grip-vertical", {extraClass: "qp-group-grip"}));
            const body = document.createElement("div");
            body.className = "qp-group-body";
            frame.append(header, body);
            if (!locked) {
                const grip = document.createElement("span");
                grip.className = "qp-group-resize";
                grip.dataset.resizeGroup = group.id;
                setLabel(grip, tr("resize"));
                frame.append(grip);
            }
            bodies.set(group.id, body);
            grid.append(frame);
        }
        for (const card of layout.cards) {
            // A folder draws its own members.
            if (card.place.kind !== "grid" || isFolder(layout.groups.find(group => group.id === card.place.group))) continue;
            const slot = position(document.createElement("div"), {...card.place, ...card.span});
            slot.append(cardButton(card, layout, failed, opening));
            (bodies.get(card.place.group) ?? grid).append(slot);
        }
        // A board with nothing on it yet says how the first thing gets there. The ways in are
        // the menu of the place the pointer is on, and a drop; this is no control.
        if (!locked && !layout.cards.length && !layout.groups.length) {
            const hint = document.createElement("p");
            hint.className = "qp-empty";
            hint.setAttribute("aria-hidden", "true");
            hint.textContent = tr("emptyBoard");
            grid.append(hint);
        }
    }
    capacity = -1;
    if (!skipDock) renderDock(layout, failed, opening);
    setRoving();
    updateOverflow();
    if (restore) focusObject(restore, home);
}

/** A target's icon: its image once it loads, over a stand-in for its kind. */
function artwork(card, layout, className = "qp-card-art") {
    const target = layout.bindings[card.id];
    const kind = target?.kind ?? layout.sync?.targets?.[card.id]?.shared.kind;
    const art = document.createElement("span");
    art.className = className;
    if (kind) art.dataset.kind = kind;
    const fallback = renderIcon({application: "app-window", shell_application: "app-window",
        directory: "folder", file: "file-text", web: "globe"}[kind] ?? "file-text");
    fallback.classList.add("qp-card-icon");
    const img = new Image();
    img.alt = "";
    img.loading = "lazy";
    img.draggable = false;
    img.onload = () => { art.dataset.loaded = ""; };
    img.onerror = () => img.remove();
    art.append(fallback);
    if (target && target.kind !== "web") {
        // A micro cell is a quarter of the art, under either icon file at any scale.
        const ratio = card.place.kind === "dock" ? DOCK_ICON : GRID_ICON;
        const side = className === "qp-card-art" ? CELL * ratio : 0;
        img.src = iconUrl(targetLocation(target)) + "?size=" + iconSize(side);
        art.append(img);
    }
    return art;
}

export function cardButton(card, layout, failed, opening) {
    const target = layout.bindings[card.id];
    const shared = layout.sync?.targets?.[card.id];
    const statusText = shared?.pending ? tr("sharedPending")
        : !target ? tr("sharedUnbound") : failed.has(card.id) ? tr("targetMissing") : "";
    // The name as it is said whole, to the label and to assistive technology: with what is the
    // matter with it, when something is.
    const said = statusText ? `${card.title} · ${statusText}` : card.title;
    const control = button(said, null, false);
    control.className = "qp-card";
    control.dataset.object = card.id;
    // Where the card shows its name, the panel's name for it stands over that name, when the
    // name is cut off (name-label.js); where it shows none, as in the Dock, it is said beside it.
    control.dataset.labelOver = "";
    control.draggable = false;
    if (opening.has(card.id)) control.setAttribute("aria-busy", "true");
    const name = document.createElement("span");
    name.className = "qp-card-name";
    name.textContent = card.title;
    control.append(artwork(card, layout), name);
    if (statusText) {
        control.dataset.missing = "";
        const status = document.createElement("span");
        status.className = "qp-card-state";
        status.textContent = statusText;
        control.append(status);
    }
    return control;
}

/**
 * A folder: a small one is a single tile with a preview of what is inside, a
 * large one a box of tiles under its name. Three members open in place, and a
 * fourth does too for as long as the folder holds no more than four.
 */
function folder(frame, group, layout, failed, opening, usage) {
    const list = shownMembers(layout, group, usage);
    frame.classList.add("qp-folder");
    frame.dataset.mode = group.display_mode;
    frame.dataset.folder = group.id;
    frame.toggleAttribute("data-open", group.id === openFolder);
    const micro = (cards, openId = null) => {
        const preview = document.createElement("span");
        preview.className = "qp-micro";
        if (openId != null) preview.dataset.folderOpen = openId;
        for (const card of cards.slice(0, 4)) preview.append(artwork(card, layout, "qp-micro-cell"));
        return preview;
    };
    const accessible = groupName(layout, group);
    const label = group.title ? tr("folderOpen", {title: group.title, count: list.length})
        : tr("folderOpenUnnamed", {count: list.length});
    if (group.display_mode === "compact") {
        const tile = button(accessible, null, false);
        tile.className = "qp-card qp-folder-tile";
        tile.dataset.object = group.id;
        tile.dataset.group = group.id;
        tile.dataset.folderOpen = group.id;
        setLabel(tile, label);
        const name = document.createElement("span");
        name.className = "qp-card-name qp-folder-label";
        name.textContent = group.title;
        if (!group.title) {
            name.dataset.unnamed = "";
            name.dataset.hint = tr("doubleClickToName");
        }
        // 2×2 preview above, name below — aligned with loose cards on the grid.
        tile.append(micro(list), name);
        frame.append(tile);
        return frame;
    }
    const box = document.createElement("div");
    box.className = "qp-folder-box";
    const direct = list.length > 4 ? 3 : 4;
    for (let index = 0; index < 4; index++) {
        const cell = document.createElement("div");
        cell.className = "qp-folder-cell";
        const card = list[index];
        if (index < direct && card) {
            const tile = cardButton(card, layout, failed, opening);
            tile.classList.add("qp-tile");
            cell.append(tile);
        } else if (index === direct && list.length > direct) {
            const rest = button(label, null, false);
            rest.className = "qp-folder-more";
            rest.dataset.folderOpen = group.id;
            // The name above the box is where the keyboard gets in.
            rest.tabIndex = -1;
            const count = document.createElement("span");
            count.className = "qp-folder-count";
            count.textContent = tr("folderMore", {count: list.length - direct});
            const all = document.createElement("span");
            all.className = "qp-folder-all";
            all.textContent = tr("folderAll");
            rest.append(micro(list.slice(direct)), count, all);
            cell.append(rest);
        }
        box.append(cell);
    }
    const head = document.createElement("div");
    head.className = "qp-folder-head";
    const name = button(group.title, null);
    name.setAttribute("aria-label", accessible);
    name.className = "qp-group-heading qp-folder-name";
    if (!group.title) {
        name.dataset.unnamed = "";
        name.dataset.hint = tr("doubleClickToName");
    }
    name.dataset.object = group.id;
    name.dataset.group = group.id;
    const openBtn = button(label, "folder-open", false);
    openBtn.className = "qp-folder-open-btn";
    openBtn.dataset.folderOpen = group.id;
    openBtn.tabIndex = -1;
    head.append(name, openBtn);
    // The name heads the frame, and the button beside it (or the "+N All" cell) opens the flyout.
    frame.append(head, box);
    return frame;
}

/** Mark the folder whose flyout is open, so it reads as the flyout's origin. */
export function setFolderOpen(group) {
    openFolder = group;
    for (const node of grid.querySelectorAll("[data-folder]")) {
        node.toggleAttribute("data-open", Number(node.dataset.folder) === group);
    }
}

export const groupNode = id => grid.querySelector(`[data-object="${id}"]`);

export function renderDock(layout, failed, opening) {
    const cards = layout ? dockCards(layout) : [];
    const slotWidth = CELL * DOCK_ICON + DOCK_ICON_GAP;
    const available = Math.max(1, Math.floor((row.clientWidth - 2) / slotWidth));
    const next = cards.length > available ? Math.max(0, available - 1) : available;
    if (next === capacity) return;
    capacity = next;
    const current = document.activeElement?.closest(".qp-dock-slot")?.querySelector("[data-object]");
    // The Dock's cards are new nodes too: a name on show for one of the old ones goes.
    hideLabel();
    dock.replaceChildren();
    overflow.replaceChildren();
    for (const card of cards) {
        const slot = document.createElement("div");
        slot.className = "qp-dock-slot";
        slot.dataset.index = card.place.index;
        const area = card.place.index < capacity ? dock : overflow;
        slot.append(cardButton(card, layout, failed, opening));
        area.append(slot);
    }
    more.hidden = !overflow.childElementCount;
    if (more.hidden && overflow.matches(":popover-open")) overflow.hidePopover();
    setRoving();
    if (current) focusObject(Number(current.dataset.object));
}

export function updateOverflow() {
    workspace.classList.toggle("qp-overflow-x", workspace.scrollLeft + workspace.clientWidth + 2 < workspace.scrollWidth);
    workspace.classList.toggle("qp-overflow-y", workspace.scrollTop + workspace.clientHeight + 2 < workspace.scrollHeight);
}

function setRoving() {
    for (const [area, selected] of [[grid, gridFocus], [dock, dockFocus]]) {
        const nodes = [...area.querySelectorAll("[data-object]")];
        const active = nodes.find(node => Number(node.dataset.object) === selected) ?? nodes[0];
        nodes.forEach(node => { node.tabIndex = node === active ? 0 : -1; });
    }
}

document.addEventListener("focusin", event => {
    const id = Number(event.target.dataset?.object);
    if (!id) return;
    lastFocus = id;
    if (grid.contains(event.target)) gridFocus = id;
    if (dock.contains(event.target)) dockFocus = id;
    setRoving();
});

export function focusObject(id = lastFocus, root = document) {
    const node = id && root.querySelector(`[data-object="${id}"]`);
    if (node) {
        if (overflow.contains(node) && !overflow.matches(":popover-open")) overflow.showPopover();
        node.focus({preventScroll: true});
        node.scrollIntoView({block: "nearest", inline: "nearest"});
    } else {
        // Nothing to land on: the keyboard goes to the first card on the board, which opens with
        // Enter; with no card, to whatever the arrow keys start from; with nothing on the board,
        // to the board itself, where the menu key still reaches the menu that adds to it. With
        // no board read, it goes to what the toolbar still can: the options, or only closing.
        const objects = [...grid.querySelectorAll("[data-object]")];
        const start = () => objects.find(node => node.tabIndex === 0);
        const home = renderedLayout ? workspace : optionsButton.disabled ? byId("close") : optionsButton;
        (objects.find(node => node.tabIndex === 0 && node.classList.contains("qp-card"))
            ?? grid.querySelector(".qp-card[data-object]") ?? start() ?? home).focus({preventScroll: true});
    }
}

export function currentObject() {
    return Number(document.activeElement?.dataset?.object) || null;
}

/** Arrow keys move between objects of a zone, the nearest one in that direction. */
export function navigate(event, scope = document) {
    const direction = {ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1]}[event.key];
    const from = event.target.closest?.("[data-object]");
    if (!from || !direction) return false;
    const zone = from.closest("#grid,#dock,#overflow") ?? (scope.contains(from) ? scope : null);
    if (!zone) return false;
    const origin = from.getBoundingClientRect();
    const [dx, dy] = direction;
    const score = node => {
        if (node === from) return Infinity;
        const rect = node.getBoundingClientRect();
        const x = rect.x + rect.width / 2 - (origin.x + origin.width / 2);
        const y = rect.y + rect.height / 2 - (origin.y + origin.height / 2);
        const forward = x * dx + y * dy;
        return forward > 1 ? forward + 3 * Math.abs(x * dy - y * dx) : Infinity;
    };
    const adjacent = [...zone.querySelectorAll("[data-object]")].sort((a, b) => score(a) - score(b))[0];
    // A card can be on show twice, in a folder and in its flyout: stay in the zone.
    if (adjacent && score(adjacent) < Infinity) focusObject(Number(adjacent.dataset.object), zone);
    else if (zone === dock && dx > 0 && !more.hidden) more.focus();
    event.preventDefault();
    return true;
}

const PREVIEWING = ".qp-preview,.qp-insert,.qp-insert-after,.qp-insert-empty,.qp-target";
/** Nodes currently marking a placement, for a popover to stay clear of. */
export const previewNodes = () => [...document.querySelectorAll(PREVIEWING)];

export function clearPreview() {
    grid.querySelectorAll(".qp-preview").forEach(node => node.remove());
    document.querySelectorAll(".qp-insert,.qp-insert-after,.qp-insert-empty").forEach(node => {
        node.classList.remove("qp-insert", "qp-insert-after", "qp-insert-empty");
    });
    document.querySelectorAll(".qp-target").forEach(node => node.classList.remove("qp-target"));
}

/** Flash freshly landed cards and scroll them into view. */
export function highlight(ids) {
    for (const node of ids.map(id => document.querySelector(`[data-object="${id}"]`))) {
        if (!node) continue;
        node.classList.add("qp-new");
        node.addEventListener("animationend", () => node.classList.remove("qp-new"), {once: true});
        node.scrollIntoView({block: "nearest", inline: "nearest"});
    }
}

function mark(rects, valid, className = "") {
    for (const rect of rects) {
        const marker = position(document.createElement("span"), rect);
        marker.classList.add("qp-preview");
        if (className) marker.classList.add(className);
        marker.classList.toggle("qp-invalid", !valid);
        grid.append(marker);
    }
}

export function showRects(rects, valid, className = "") {
    clearPreview();
    mark(rects, valid, className);
}

// A folder offers its list, which has no cell to outline: the folder itself is marked instead.
const folderTarget = group => grid.querySelector(`[data-folder="${group}"]`)?.classList.add("qp-target");

/** Mark every place a group of cards would land at, as a drop that needs a choice lists them. */
export function showPlaces(layout, places, span) {
    clearPreview();
    const rects = [];
    for (const place of places) {
        if (place.kind === "dock") continue;
        if (inFolder(layout, place)) folderTarget(place.group);
        else rects.push(positionRect(layout, place, span));
    }
    mark(rects, true);
}

export function showPlace(layout, place, span, result, previous, tile = null) {
    clearPreview();
    if (tile) {
        // A reorder inside a folder points at the tile the card moves to.
        tile.classList.add("qp-target");
        return;
    }
    if (place.kind === "dock") {
        const slots = [...document.querySelectorAll(".qp-dock-slot")].filter(slot => slot.offsetWidth > 0);
        const at = slots.find(slot => Number(slot.dataset.index) === place.index);
        if (at) at.classList.add("qp-insert");
        else if (slots.length) slots.at(-1).classList.add("qp-insert-after");
        else dock.classList.add("qp-insert-empty");
        return;
    }
    if (inFolder(layout, place)) { folderTarget(place.group); return; }
    const rects = [positionRect(layout, result.swap?.place ?? place, span)];
    // The card swapped out takes the place the dragged one left.
    if (result.swap && !inFolder(layout, previous)) rects.push(positionRect(layout, previous, span));
    mark(rects, result.valid);
    if (result.swap && inFolder(layout, previous)) folderTarget(previous.group);
}

export function setDragging(dragging) {
    row.classList.toggle("qp-dragging", dragging);
    // A pointer carrying a card is no rest on what it passes: no name is said until it is set down.
    if (dragging) holdLabels();
    else releaseLabels();
}

/** A canvas rect in page pixels, to aim a drag against. */
export function cellRect(layout, rect) {
    const origin = grid.getBoundingClientRect();
    return {left: origin.left + rect.x * CELL, top: origin.top + rect.y * CELL,
        width: rect.w * CELL, height: rect.h * CELL};
}

export function revealRect({x, y, w, h}) {
    const left = x * CELL, right = (x + w) * CELL;
    const top = y * CELL, bottom = (y + h) * CELL;
    if (left < workspace.scrollLeft) workspace.scrollLeft = left;
    else if (right > workspace.scrollLeft + workspace.clientWidth) workspace.scrollLeft = right - workspace.clientWidth;
    if (top < workspace.scrollTop) workspace.scrollTop = top;
    else if (bottom > workspace.scrollTop + workspace.clientHeight) workspace.scrollTop = bottom - workspace.clientHeight;
}
