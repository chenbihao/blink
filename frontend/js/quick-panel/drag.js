import * as view from "./view.js";
import {
    CELL, areaPlace, dockCards, dockPlace, firstFree, folderPlace, folderSlot, gridPlace, groupOf, isFolder, members, overlaps,
    previewCard, stackCandidate, validGroup,
} from "./layout.js";
import {closePopover} from "./popover.js";
import {tr} from "./strings.js";

// Stacking is the slower of two gestures between loose cards: a release
// anywhere on another card of the same size swaps them, while resting on its
// middle for a moment makes a folder. The middle is what keeps a quick swap
// from becoming one.
const DWELL = 300;
const WORKSPACE_DWELL = 400;
const ZONE = 0.5;

const samePlace = (a, b) => ["kind", "workspace", "group", "x", "y", "index"].every(key => a[key] === b[key]);

function gridAt(x, y) {
    const area = view.workspace.getBoundingClientRect();
    if (x < area.left || y < area.top || x >= area.right || y >= area.bottom) return null;
    const grid = view.grid.getBoundingClientRect();
    return {col: Math.floor((x - grid.left) / CELL), row: Math.floor((y - grid.top) / CELL)};
}

/** A folder's tile under a point, on the grid or in its flyout. */
const tileUnder = (x, y) => document.elementFromPoint(x, y)
    ?.closest('.qp-folder [data-object], #popover[data-kind="folder"] [data-object]') ?? null;

/**
 * Where a release at a point lands. Over a folder it is the place the tile
 * under the point holds in the folder's list, or the end of that list.
 */
export function dropPlaceAt(layout, x, y, offset = {x: 0, y: 0}, card = null) {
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
        && row >= rect.y && row < rect.y + rect.h);
    if (group && isFolder(group)) {
        const tile = Number(over?.closest(`.qp-folder [data-object]`)?.dataset.object);
        const index = members(layout, group).findIndex(member => member.id === tile);
        // A folder's place carries the workspace it stands in, so a drop on it
        // lands in the workspace on show rather than the first one (0.31.17).
        return index < 0
            ? folderPlace(layout, group, card)
            : gridPlace(group.id, index, 0, layout.activeWorkspaceId ?? null);
    }
    // A heading addresses the group as a whole. External batches are planned
    // by the domain starting at (0, 0), even when that cell is already taken.
    let place;
    if (group && over?.closest(".qp-group-heading")) {
        place = card ? firstFree(layout, group.id, card.span, null, card) : gridPlace(group.id, 0, 0);
    } else {
        place = areaPlace(group, col, row, y - view.grid.getBoundingClientRect().top, offset);
    }
    // A grid place without a workspace would land in the first workspace on
    // commit; carry the one on show instead (0.31.17).
    if (place && place.kind === "grid" && place.workspace == null) {
        place.workspace = layout.activeWorkspaceId ?? null;
    }
    return place;
}

export function attachDrag({state, commit, busy, feedback, switchWorkspace = () => false}) {
    let drag;
    let suppressClick = false;
    let frame = 0;
    const workspace = view.workspace;
    // Dock overflow can rebuild its slots while the pointer is down.
    const capture = document.body;

    function clearWorkspaceDrop() {
        clearTimeout(drag?.wsDwell?.timer);
        if (drag) drag.wsDwell = null;
        for (const tab of document.querySelectorAll(".qp-workspace-tab[data-drop-target]")) {
            tab.removeAttribute("data-drop-target");
        }
    }

    function start(event) {
        if (event.button !== 0) return;
        suppressClick = false;
        const {layout, epoch, recovery, usage} = state();
        if (!layout || layout.locked || recovery || busy()) return;
        const wsTab = event.target.closest(".qp-workspace-tab");
        if (wsTab && (layout.workspaces?.length ?? 0) > 1) {
            drag = {
                wsTab: Number(wsTab.dataset.workspaceId),
                epoch, layout, pointer: event.pointerId,
                startX: event.clientX, startY: event.clientY, active: false,
            };
            return;
        }
        const grip = event.target.closest("[data-resize-group]");
        const object = event.target.closest("[data-object]");
        // The heading moves the group. The separate flyout opener never starts a drag.
        const id = Number(grip?.dataset.resizeGroup ?? object?.dataset.object);
        const group = layout.groups.find(item => item.id === id);
        const card = layout.cards.find(item => item.id === id);
        if (!group && !card) return;
        const area = event.target.closest(".qp-position")?.getBoundingClientRect();
        const offset = area ? {
            x: Math.floor((event.clientX - area.left) / CELL),
            y: Math.floor((event.clientY - area.top) / CELL),
        } : {x: 0, y: 0};
        // The workspace it is in now. Its own tab offers it nowhere new to go.
        const origin = card?.place.kind === "grid" ? card.place.workspace ?? null : group?.workspace ?? null;
        drag = {epoch, layout, usage, group, card, resize: !!grip, pointer: event.pointerId,
            startX: event.clientX, startY: event.clientY, offset, active: false, origin, arrived: null,
            // A tile picked up in the flyout starts there. The flyout steps
            // aside once the pointer carries the tile out of it.
            home: card && event.target.closest('#popover[data-kind="folder"]')
                ? view.popover.getBoundingClientRect() : null};
    }

    function destination(x, y) {
        const {layout, card, offset} = drag;
        if (!card) {
            const cell = gridAt(x, y);
            if (!cell) return null;
            const {col, row} = cell;
            const original = drag.group.rect;
            // The grab point keeps its place in the group, be it the heading or a lower cell.
            const target = drag.resize ? {...original, w: col - original.x + 1, h: row - original.y + 1}
                : {...original, x: col - drag.offset.x, y: row - drag.offset.y};
            return {rect: target};
        }
        // Dropped on a tile of the folder it is in, a card takes that tile's
        // place in the list. Sorted by use, the list is not the user's to arrange.
        const owner = card.place.kind === "grid" ? groupOf(layout, card.place.group) : null;
        const tile = isFolder(owner) ? tileUnder(x, y) : null;
        if (tile && (drag.home || Number(tile.closest("[data-folder]")?.dataset.folder) === owner.id)) {
            return {place: folderSlot(layout, owner, card, tile.dataset, drag.usage), tile};
        }
        // The rest of the flyout offers nothing.
        if (drag.home) return null;
        const place = dropPlaceAt(layout, x, y, offset, card);
        // Blank cells and the "All" button are also part of a sorted list.
        // Dropping back there must leave the manual order untouched.
        if (isFolder(owner) && place?.group === owner.id) {
            return {place: folderSlot(layout, owner, card, {}, drag.usage)};
        }
        return place ? {place} : null;
    }

    /** The loose card under a point, other than the one being dragged. */
    function cardUnder(x, y) {
        const cell = gridAt(x, y);
        if (!cell) return null;
        const point = {x: cell.col, y: cell.row, w: 1, h: 1};
        return drag.layout.cards.find(item => item.id !== drag.card.id && item.place.kind === "grid"
            && item.place.group == null && overlaps(point, {...item.place, ...item.span})) ?? null;
    }

    /** Start the count that turns a swap into a folder, for as long as the pointer rests on the middle. */
    function armDwell(target) {
        const candidate = stackCandidate(drag.layout, drag.card, target);
        if (!candidate) { clearDwell(); return; }
        if (drag.dwell?.target !== target.id) {
            // Another card: whatever resting on the previous one promised is off.
            clearTimeout(drag.dwell?.timer);
            drag.dwell = {target: target.id, candidate, timer: 0};
            drag.stack = null;
        }
        const rect = view.cellRect(drag.layout, {...target.place, ...target.span});
        const margin = (1 - ZONE) / 2;
        const inside = drag.x > rect.left + rect.width * margin && drag.x < rect.left + rect.width * (1 - margin)
            && drag.y > rect.top + rect.height * margin && drag.y < rect.top + rect.height * (1 - margin);
        const dwell = drag.dwell;
        if (!inside) { clearTimeout(dwell.timer); dwell.timer = 0; return; }
        dwell.timer ||= setTimeout(() => {
            if (drag?.dwell === dwell) { drag.stack = dwell.candidate; preview(); }
        }, DWELL);
    }

    function clearDwell() {
        clearTimeout(drag?.dwell?.timer);
        if (drag) drag.dwell = drag.stack = null;
    }

    function preview() {
        if (!drag?.active) return;
        drag.edit = null;
        drag.still = false;
        if (drag.wsTab != null) {
            clearWorkspaceDrop();
            const over = document.elementFromPoint(drag.x, drag.y)?.closest(".qp-workspace-tab");
            const overId = over ? Number(over.dataset.workspaceId) : null;
            if (!over || overId === drag.wsTab) {
                drag.still = true;
                return;
            }
            over.setAttribute("data-drop-target", "");
            const ids = (drag.layout.workspaces ?? []).map(ws => ws.id);
            const from = ids.indexOf(drag.wsTab);
            const to = ids.indexOf(overId);
            if (from >= 0 && to >= 0 && from !== to) {
                const next = ids.filter(id => id !== drag.wsTab);
                const rect = over.getBoundingClientRect();
                const insertAt = next.indexOf(overId) + (drag.x > rect.left + rect.width / 2 ? 1 : 0);
                next.splice(insertAt, 0, drag.wsTab);
                if (next.some((id, index) => id !== ids[index])) {
                    drag.edit = {kind: "reorder_workspaces", order: next};
                } else {
                    drag.still = true;
                }
            }
            return;
        }
        // Dropping or dwelling on another workspace tab moves across workspaces.
        const wsTab = !drag.resize && !drag.home
            ? document.elementFromPoint(drag.x, drag.y)?.closest(".qp-workspace-tab") : null;
        const wsTargetId = wsTab ? Number(wsTab.dataset.workspaceId) : null;
        if (wsTab && wsTargetId && wsTargetId === drag.origin) {
            clearWorkspaceDrop();
            clearDwell();
            view.clearPreview();
            drag.still = true;
            return;
        }
        if (wsTab && wsTargetId && wsTargetId === drag.arrived
            && wsTargetId === drag.layout.activeWorkspaceId) {
            // Dwelling switched the panel to that workspace. A release on the
            // tab still lands there, as it does without the wait.
            clearDwell();
            view.clearPreview();
            clearWorkspaceDrop();
            wsTab.setAttribute("data-drop-target", "");
            drag.edit = drag.card
                ? {kind: "move_card_to_workspace", id: drag.card.id, workspace: wsTargetId}
                : {kind: "move_group_workspace", id: drag.group.id, workspace: wsTargetId, rect: null};
            return;
        }
        if (wsTab && wsTargetId && wsTargetId !== drag.layout.activeWorkspaceId) {
            clearDwell();
            view.clearPreview();
            for (const tab of document.querySelectorAll(".qp-workspace-tab[data-drop-target]")) {
                if (tab !== wsTab) tab.removeAttribute("data-drop-target");
            }
            wsTab.setAttribute("data-drop-target", "");
            if (drag.card) {
                drag.edit = {kind: "move_card_to_workspace", id: drag.card.id, workspace: wsTargetId};
            } else if (drag.group) {
                drag.edit = {kind: "move_group_workspace", id: drag.group.id, workspace: wsTargetId, rect: null};
            }
            if (drag.wsDwell?.target !== wsTargetId) {
                clearTimeout(drag.wsDwell?.timer);
                const wsDwell = {target: wsTargetId, timer: 0};
                wsDwell.timer = setTimeout(() => {
                    if (drag?.wsDwell !== wsDwell) return;
                    if (switchWorkspace(wsTargetId)) {
                        drag.layout = state().layout;
                        drag.arrived = wsTargetId;
                        clearWorkspaceDrop();
                        preview();
                    }
                }, WORKSPACE_DWELL);
                drag.wsDwell = wsDwell;
            }
            return;
        }
        clearWorkspaceDrop();
        const target = destination(drag.x, drag.y);
        if (!target) {
            clearDwell();
            view.clearPreview();
            const heading = document.elementFromPoint(drag.x, drag.y)?.closest(".qp-group-heading");
            const full = heading && groupOf(drag.layout, Number(heading.dataset.group));
            if (drag.card && !drag.home && full && !isFolder(full)) view.showRects([full.rect], false);
            // Released where it was picked up, in the flyout: nothing to do and nothing to say.
            drag.still = !!drag.home;
            return;
        }
        const {layout, group, card} = drag;
        if (target.rect) {
            const valid = validGroup(layout, target.rect, group.id, group.display_mode);
            // An area's frame is its whole rect; a folder's is the rect.
            const shown = target.rect;
            const drawable = {...shown, w: Math.max(1, shown.w), h: Math.max(1, shown.h)};
            view.showRects([drawable], valid);
            if (valid) {
                const crossWs = layout.activeWorkspaceId && group.workspace && group.workspace !== layout.activeWorkspaceId;
                drag.still = !crossWs && ["x", "y", "w", "h"].every(key => target.rect[key] === group.rect[key]);
                if (drag.still) return;
                drag.edit = crossWs
                    ? {kind: "move_group_workspace", id: group.id, workspace: layout.activeWorkspaceId, rect: target.rect}
                    : {kind: "set_group_rect", id: group.id, rect: target.rect};
            }
            return;
        }
        if (target.tile) {
            view.clearPreview();
            target.tile.classList.add("qp-target");
            drag.still = samePlace(card.place, target.place);
            if (!drag.still) drag.edit = {kind: "move", id: card.id, place: target.place};
            return;
        }
        const {place} = target;
        const result = place.kind === "dock" ? {valid: true} : previewCard(layout, place, card.span, card, true);
        // Resting on another loose card makes a folder of the two, whatever their sizes.
        const under = place.kind === "grid" && card.place.group == null ? cardUnder(drag.x, drag.y) : null;
        if (under) armDwell(under); else clearDwell();
        if (drag.stack) {
            view.showRects([drag.stack.rect], true, "qp-folder-preview");
            // Stacking loose cards creates an unnamed folder (0.31.20).
            drag.edit = {kind: "create_folder", title: "", mode: drag.stack.mode,
                rect: drag.stack.rect, members: drag.stack.members};
            return;
        }
        view.showPlace(layout, place, card.span, result, card.place);
        // Back on its own place, a release changes nothing and says nothing.
        drag.still = samePlace(card.place, place);
        if (result.valid && !drag.still) drag.edit = {kind: "move", id: card.id, place};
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
        const home = drag.home;
        if (home && (drag.x < home.left || drag.x > home.right || drag.y < home.top || drag.y > home.bottom)) {
            drag.home = null;
            closePopover();
        }
        preview();
        event.preventDefault();
    }

    function cancel() {
        const item = drag;
        clearWorkspaceDrop();
        drag = null;
        cancelAnimationFrame(frame);
        if (!item?.active) return false;
        clearTimeout(item.dwell?.timer);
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
        else if (!item.still) feedback(tr("noSpace"), [], true);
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
