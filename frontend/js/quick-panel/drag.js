import * as view from "./view.js";
import {CELL, dockCards, dockPlace, gridPlace, previewCard, validGroup} from "./layout.js";
import {tr} from "./strings.js";

function gridAt(x, y) {
    const area = view.workspace.getBoundingClientRect();
    if (x < area.left || y < area.top || x >= area.right || y >= area.bottom) return null;
    const grid = view.grid.getBoundingClientRect();
    return {col: Math.floor((x - grid.left) / CELL), row: Math.floor((y - grid.top) / CELL)};
}

export function dropPlaceAt(layout, x, y, offset = {x: 0, y: 0}) {
    const rect = view.dock.parentElement.getBoundingClientRect();
    const over = document.elementFromPoint(x, y);
    const overflowSlot = over?.closest("#overflow .qp-dock-slot");
    if (overflowSlot) {
        const slot = overflowSlot.getBoundingClientRect();
        return dockPlace(Number(overflowSlot.dataset.index) + Number(y > slot.top + slot.height / 2));
    }
    if (x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom) {
        const slots = [...view.dock.children];
        const next = slots.find(slot => {
            const bounds = slot.getBoundingClientRect();
            return x < bounds.left + bounds.width / 2;
        });
        if (over?.closest("#more") && !view.more.hidden && !view.overflow.matches(":popover-open")) {
            view.overflow.showPopover();
        }
        return dockPlace(next ? Number(next.dataset.index) : Math.min(dockCards(layout).length, slots.length));
    }
    const cell = gridAt(x, y);
    if (!cell) return null;
    const {col, row} = cell;
    const group = layout.groups.find(({rect}) => col >= rect.x && col < rect.x + rect.w
        && row >= rect.y + 1 && row < rect.y + rect.h);
    return gridPlace(group?.id ?? null, col - (group?.rect.x ?? 0) - offset.x,
        row - (group ? group.rect.y + 1 : 0) - offset.y);
}

export function attachDrag({state, commit, busy, feedback}) {
    let drag;
    let suppressClick = false;
    let frame = 0;
    const workspace = view.workspace;
    // Dock overflow can rebuild its slots while the pointer is down.
    const capture = document.body;

    function start(event) {
        if (event.button !== 0) return;
        suppressClick = false;
        const {layout, epoch, recovery} = state();
        if (!layout || layout.locked || recovery || busy()) return;
        const grip = event.target.closest("[data-resize-group]");
        const object = event.target.closest("[data-object]");
        const id = Number(grip?.dataset.resizeGroup ?? object?.dataset.object);
        const group = layout.groups.find(item => item.id === id);
        const card = layout.cards.find(item => item.id === id);
        if (!group && !card) return;
        const node = grip ?? object;
        const area = node.getBoundingClientRect();
        const offset = (card && card.place.kind === "grid") || group ? {
            x: Math.floor((event.clientX - area.left + 3) / CELL),
            y: Math.floor((event.clientY - area.top + 3) / CELL),
        } : {x: 0, y: 0};
        drag = {epoch, layout, group, card, resize: !!grip, pointer: event.pointerId,
            startX: event.clientX, startY: event.clientY, offset, active: false};
    }

    function destination(x, y) {
        if (drag.card) {
            const place = dropPlaceAt(drag.layout, x, y, drag.offset);
            return place ? {place} : null;
        }
        const cell = gridAt(x, y);
        if (!cell) return null;
        const {col, row} = cell;
        const original = drag.group.rect;
        const target = drag.resize ? {...original, w: col - original.x + 1, h: row - original.y + 1}
            : {...original, x: col - drag.offset.x, y: row};
        return {rect: target};
    }

    function preview() {
        if (!drag?.active) return;
        drag.edit = null;
        const target = destination(drag.x, drag.y);
        if (!target) { view.clearPreview(); return; }
        const {layout, group, card} = drag;
        if (target.rect) {
            const valid = validGroup(layout, target.rect, group.id);
            const drawable = {...target.rect, w: Math.max(1, target.rect.w), h: Math.max(1, target.rect.h)};
            view.showRects([drawable], valid);
            if (valid) drag.edit = {kind: "set_group_rect", id: group.id, rect: target.rect};
            return;
        }
        const {place} = target;
        const result = place.kind === "dock" ? {valid: true} : previewCard(layout, place, card.span, card, true);
        view.showPlace(layout, place, card.span, result, card.place);
        if (result.valid) drag.edit = {kind: "move", id: card.id, place};
    }

    function edgeScroll() {
        if (!drag?.active) return;
        const {left, right, top, bottom} = workspace.getBoundingClientRect();
        const {x, y} = drag;
        if (x >= left && x <= right && y >= top && y <= bottom) {
            const step = (value, low, high) => value - low < 22 ? -8 : high - value < 22 ? 8 : 0;
            const beforeX = workspace.scrollLeft, beforeY = workspace.scrollTop;
            workspace.scrollBy(step(x, left, right), step(y, top, bottom));
            if (beforeX !== workspace.scrollLeft || beforeY !== workspace.scrollTop) preview();
        }
        frame = requestAnimationFrame(edgeScroll);
    }

    function update(event) {
        if (!drag || drag.pointer !== event.pointerId) return;
        if (!drag.active) {
            if (Math.hypot(event.clientX - drag.startX, event.clientY - drag.startY) < 6) return;
            drag.active = suppressClick = true;
            capture.setPointerCapture(event.pointerId);
            view.setDragging(true);
            frame = requestAnimationFrame(edgeScroll);
        }
        drag.x = event.clientX;
        drag.y = event.clientY;
        preview();
        event.preventDefault();
    }

    function cancel() {
        const item = drag;
        drag = null;
        cancelAnimationFrame(frame);
        if (!item?.active) return false;
        if (capture.hasPointerCapture(item.pointer)) capture.releasePointerCapture(item.pointer);
        view.setDragging(false);
        view.clearPreview();
        return true;
    }

    function finish(event) {
        if (!drag || drag.pointer !== event.pointerId) return;
        if (!drag.active) { drag = null; return; }
        drag.x = event.clientX;
        drag.y = event.clientY;
        preview();
        const item = drag;
        cancel();
        const {layout, epoch} = state();
        if (item.epoch !== epoch || item.layout.revision !== layout?.revision) return;
        if (item.edit) void commit(item.edit);
        else feedback(tr("noSpace"), [], true);
    }

    document.addEventListener("pointerdown", start);
    document.addEventListener("pointermove", update);
    document.addEventListener("pointerup", finish);
    document.addEventListener("pointercancel", cancel);
    document.addEventListener("lostpointercapture", cancel);
    document.addEventListener("click", event => {
        if (!suppressClick || !event.detail) return;
        suppressClick = false;
        event.preventDefault();
        event.stopImmediatePropagation();
    }, true);
    return cancel;
}
