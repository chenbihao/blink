import {getCurrentWindow} from "../shared/tauri.js";
import {renderIcon} from "../shared/icon.js";
import {canvasSize, CELL, dockCards, positionRect} from "./layout.js";
import {tr} from "./strings.js";
import {iconUrl, targetLocation} from "./targets.js";

export const byId = id => document.getElementById(id);
export const workspace = byId("workspace");
export const grid = byId("grid");
export const dock = byId("dock");
export const overflow = byId("overflow");
export const more = byId("more");
export const options = byId("options");
export const optionsButton = byId("options-button");
const add = byId("add");
const toolbarGroup = byId("group");
const lock = byId("lock");
const row = dock.parentElement;
let renderedLayout;
let expansion = {};

export function button(label, icon, withText = true, element = document.createElement("button")) {
    element.type = "button";
    element.title = label;
    element.setAttribute("aria-label", label);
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

export function feedback(message, actions = [], error = false) {
    const element = byId("feedback");
    const wasFocused = element.contains(document.activeElement);
    byId("status").textContent = message;
    element.hidden = !message;
    element.toggleAttribute("data-error", error);
    byId("status-actions").replaceChildren(...actions.map(([label, run]) => {
        const control = button(label);
        control.addEventListener("click", run);
        return control;
    }));
    if (!message && wasFocused) focusObject(lastFocus);
}

let lastFocus = null;
let capacity = -1;
let gridFocus = null;
let dockFocus = null;
const visibleObjects = () => [...document.querySelectorAll("[data-object]")];

export function render(layout, locked, failed, opening) {
    renderedLayout = layout;
    const restore = visibleObjects().includes(document.activeElement)
        ? Number(document.activeElement.dataset.object) : null;
    byId("title-text").textContent = tr("title");
    byId("title").title = tr("title");
    button(tr("add"), "plus", true, add).classList.add("qp-primary");
    button(tr("newGroup"), "folder", true, toolbarGroup);
    button(tr(layout?.locked ? "unlock" : "lock"), layout?.locked ? "shield" : "lock", true, lock);
    button(tr(layout?.locked ? "optionsLocked" : "options"), layout?.locked ? "lock" : "ellipsis", false, optionsButton);
    optionsButton.toggleAttribute("data-locked", !!layout?.locked);
    optionsButton.disabled = !layout;
    workspace.toggleAttribute("data-locked", locked);
    button(tr("close"), "x", false, byId("close"));
    button(tr("more"), "ellipsis", false, more);
    button(tr("close"), "x", false, byId("dismiss-status"));
    add.disabled = locked || !layout;
    toolbarGroup.disabled = locked || !layout;
    lock.disabled = !layout;
    byId("close").disabled = false;
    grid.replaceChildren();
    updateCanvas();
    if (layout) {
        const groups = new Map();
        for (const group of layout.groups) {
            const frame = position(document.createElement("section"), group.rect);
            frame.classList.add("qp-group");
            const header = button(group.title, null);
            header.dataset.object = group.id;
            header.dataset.group = group.id;
            header.className = "qp-group-heading";
            const body = document.createElement("div");
            body.className = "qp-group-body";
            frame.append(header, body);
            if (!locked) {
                const grip = document.createElement("span");
                grip.className = "qp-group-resize";
                grip.dataset.resizeGroup = group.id;
                grip.title = tr("resize");
                frame.append(grip);
            }
            groups.set(group.id, body);
            grid.append(frame);
        }
        for (const card of layout.cards) {
            if (card.place.kind !== "grid") continue;
            const slot = position(document.createElement("div"), {...card.place, ...card.span});
            slot.append(cardButton(card, layout, failed, opening));
            (groups.get(card.place.group) ?? grid).append(slot);
        }
    }
    capacity = -1;
    renderDock(layout, failed, opening);
    setRoving();
    updateOverflow();
    if (restore) focusObject(restore);
}

function cardButton(card, layout, failed, opening) {
    const target = layout.bindings[card.id];
    const shared = layout.sync?.targets?.[card.id];
    const statusText = shared?.pending ? tr("sharedPending")
        : !target ? tr("sharedUnbound") : failed.has(card.id) ? tr("targetMissing") : "";
    const control = button(card.title, null, false);
    control.className = "qp-card";
    control.dataset.object = card.id;
    control.draggable = false;
    control.title = statusText ? card.title + " · " + statusText : card.title;
    if (opening.has(card.id)) control.setAttribute("aria-busy", "true");
    const kind = target?.kind ?? shared?.shared.kind;
    const fallback = renderIcon({application: "app-window", shell_application: "app-window",
        directory: "folder", file: "file-text", web: "globe"}[kind] ?? "file-text");
    fallback.classList.add("qp-card-icon");
    const img = new Image();
    img.alt = "";
    img.loading = "lazy";
    img.draggable = false;
    const artwork = document.createElement("span");
    artwork.className = "qp-card-art";
    if (kind) artwork.dataset.kind = kind;
    img.onload = () => { artwork.dataset.loaded = ""; };
    img.onerror = () => img.remove();
    artwork.append(fallback);
    if (target && target.kind !== "web") {
        img.src = iconUrl(targetLocation(target)) + "?size=64";
        artwork.append(img);
    }
    const name = document.createElement("span");
    name.className = "qp-card-name";
    name.textContent = card.title;
    control.append(artwork, name);
    if (statusText) {
        control.dataset.missing = "";
        control.setAttribute("aria-label", control.title);
        const status = document.createElement("span");
        status.className = "qp-card-state";
        status.textContent = statusText;
        control.append(status);
    }
    return control;
}

export function renderDock(layout, failed, opening) {
    const cards = layout ? dockCards(layout) : [];
    const available = Math.max(1, Math.floor((row.clientWidth - 2) / CELL));
    const next = cards.length > available ? Math.max(0, available - 1) : available;
    if (next === capacity) return;
    capacity = next;
    const current = document.activeElement?.closest(".qp-dock-slot")?.querySelector("[data-object]");
    dock.replaceChildren();
    overflow.replaceChildren();
    for (const card of cards) {
        const slot = document.createElement("div");
        slot.className = "qp-dock-slot";
        slot.dataset.index = card.place.index;
        const area = card.place.index < capacity ? dock : overflow;
        const control = cardButton(card, layout, failed, opening);
        if (area === dock) {
            control.dataset.dockLabel = control.title;
            control.removeAttribute("title");
        }
        slot.append(control);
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

export function focusObject(id = lastFocus) {
    const node = id && document.querySelector(`[data-object="${id}"]`);
    if (node) {
        if (overflow.contains(node) && !overflow.matches(":popover-open")) overflow.showPopover();
        node.focus({preventScroll: true});
        node.scrollIntoView({block: "nearest", inline: "nearest"});
    } else {
        (add.disabled ? (optionsButton.disabled ? byId("close") : optionsButton) : add).focus({preventScroll: true});
    }
}

export function currentObject() {
    return Number(document.activeElement?.dataset?.object) || null;
}

export function navigate(event) {
    const direction = {ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1]}[event.key];
    const from = event.target.closest("[data-object]");
    if (!from || !direction) return;
    const origin = from.getBoundingClientRect();
    const [dx, dy] = direction;
    const zone = from.closest("#grid,#dock,#overflow");
    const score = node => {
        if (node === from) return Infinity;
        const rect = node.getBoundingClientRect();
        const x = rect.x + rect.width / 2 - (origin.x + origin.width / 2);
        const y = rect.y + rect.height / 2 - (origin.y + origin.height / 2);
        const forward = x * dx + y * dy;
        return forward > 1 ? forward + 3 * Math.abs(x * dy - y * dx) : Infinity;
    };
    const adjacent = [...zone.querySelectorAll("[data-object]")].sort((a, b) => score(a) - score(b))[0];
    if (adjacent && score(adjacent) < Infinity) focusObject(Number(adjacent.dataset.object));
    else if (zone === dock && dx > 0 && !more.hidden) more.focus();
    event.preventDefault();
}

const PREVIEWING = ".qp-preview,.qp-insert,.qp-insert-after,.qp-insert-empty";
/** Nodes currently marking a placement, for a popover to stay clear of. */
export const previewNodes = () => [...document.querySelectorAll(PREVIEWING)];

export function clearPreview() {
    grid.querySelectorAll(".qp-preview").forEach(node => node.remove());
    document.querySelectorAll(".qp-insert,.qp-insert-after,.qp-insert-empty").forEach(node => {
        node.classList.remove("qp-insert", "qp-insert-after", "qp-insert-empty");
    });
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

export function showRects(rects, valid) {
    clearPreview();
    for (const rect of rects) {
        const marker = position(document.createElement("span"), rect);
        marker.classList.add("qp-preview");
        marker.classList.toggle("qp-invalid", !valid);
        grid.append(marker);
    }
}

export function showPlace(layout, place, span, result, previous) {
    if (place.kind === "dock") {
        clearPreview();
        const slots = [...document.querySelectorAll(".qp-dock-slot")].filter(slot => slot.offsetWidth > 0);
        const at = slots.find(slot => Number(slot.dataset.index) === place.index);
        if (at) at.classList.add("qp-insert");
        else if (slots.length) slots.at(-1).classList.add("qp-insert-after");
        else dock.classList.add("qp-insert-empty");
        return;
    }
    const rects = [positionRect(layout, result.swap?.place ?? place, span)];
    if (result.swap) rects.push(positionRect(layout, previous, span));
    showRects(rects, result.valid);
}

export function setDragging(dragging) {
    row.classList.toggle("qp-dragging", dragging);
}


export function revealRect({x, y, w, h}) {
    const left = x * CELL, right = (x + w) * CELL;
    const top = y * CELL, bottom = (y + h) * CELL;
    if (left < workspace.scrollLeft) workspace.scrollLeft = left;
    else if (right > workspace.scrollLeft + workspace.clientWidth) workspace.scrollLeft = right - workspace.clientWidth;
    if (top < workspace.scrollTop) workspace.scrollTop = top;
    else if (bottom > workspace.scrollTop + workspace.clientHeight) workspace.scrollTop = bottom - workspace.clientHeight;
}
