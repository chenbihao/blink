// Groups: creating a 2×2 unnamed area in one tap, folding an area into a small
// folder, and expanding it back while preserving remembered cells and holes.
// Every action commits once (one undo step) and previews off-screen or
// relocated placements before changing the board.

import * as view from "./view.js";
import {
    MAX_COLUMNS, MAX_ROWS, firstFreeRect, firstSpan, members, nearestCreateRect,
    overlaps, planExpand, validGroup,
} from "./layout.js";
import {closePopover, openPopover} from "./popover.js";
import {tr} from "./strings.js";

/** Where a new 2×2 stands: the cell a right-click asked for (when fully in
 *  view), else the nearest whole 2×2 in view by Manhattan distance (row-first),
 *  else the first whole 2×2 in view, else the first one the workspace has. */
export function createRect(layout, at, viewport = view.viewport()) {
    if (at) {
        const exact = {x: at.x, y: at.y, w: 2, h: 2};
        const inView = viewport
            && exact.x >= Math.max(0, viewport.x)
            && exact.y >= Math.max(0, viewport.y)
            && exact.x + 2 <= Math.min(layout.columns, viewport.x + viewport.w)
            && exact.y + 2 <= Math.min(layout.rows, viewport.y + viewport.h);
        if (inView && validGroup(layout, exact)) return exact;
        const near = nearestCreateRect(layout, at, viewport);
        if (near) return near;
    }
    return firstSpan(layout, {w: 2, h: 2}, viewport)
        ?? firstFreeRect(layout, {w: 2, h: 2});
}

function maxOccupiedBottom(layout) {
    let bottom = 0;
    for (const group of layout.groups) bottom = Math.max(bottom, group.rect.y + group.rect.h);
    for (const card of layout.cards) {
        if (card.place.kind === "grid" && card.place.group == null) {
            bottom = Math.max(bottom, card.place.y + card.span.h);
        }
    }
    return bottom;
}

function standsFree(layout, id, rect) {
    if (rect.x < 0 || rect.y < 0 || rect.w <= 0 || rect.h <= 0
        || rect.x + rect.w > MAX_COLUMNS || rect.y + rect.h > MAX_ROWS) {
        return false;
    }
    for (const other of layout.groups) {
        if (other.id !== id && overlaps(rect, other.rect)) return false;
    }
    return layout.cards.every(card => {
        if (card.place.kind === "grid" || card.place.group == null) {
            if (card.place.kind !== "grid") return true;
            const taken = {...card.place, ...card.span};
            return !overlaps(rect, taken);
        }
        return true;
    });
}

async function commitNewGroup({state, commit, highlight}, rect, {expandRows = false} = {}) {
    const before = state();
    const layout = before.layout;
    if (!layout || layout.locked || before.recovery) return false;
    const existing = new Set(layout.groups.map(group => group.id));
    const ok = await commit(
        {kind: "create_group", workspace: before.activeWorkspaceId, title: "", rect},
        {focus: null},
    );
    if (expandRows) view.resetCanvasExpansion();
    if (!ok) return false;
    const created = state().layout?.groups.find(group => !existing.has(group.id));
    if (created) {
        view.revealRect(created.rect);
        highlight([created.id]);
        view.focusObject(created.id);
    }
    return true;
}

/**
 * One tap makes a 2×2 unnamed group:
 * - Right-click (`at` given): tries `at` first, then nearest 2×2 in viewport by
 *   Manhattan distance (row-first on ties).
 * - Toolbar / keyboard (`at == null`): first whole 2×2 in viewport row-by-row.
 * - When the viewport has none: searches the rest of the workspace and offers a
 *   preview ("Create here"); when the workspace has none either, offers
 *   extending rows downward ("Extend down and create"), respecting MAX_ROWS.
 */
export async function createGroup({state, commit, highlight = view.highlight, at = null}) {
    const snapshot = state();
    const {layout, recovery} = snapshot;
    if (!layout || layout.locked || recovery) return false;
    const viewport = view.viewport();
    const inView = at
        ? (() => {
            const exact = {x: at.x, y: at.y, w: 2, h: 2};
            const fitsView = exact.x >= Math.max(0, viewport.x)
                && exact.y >= Math.max(0, viewport.y)
                && exact.x + 2 <= Math.min(layout.columns, viewport.x + viewport.w)
                && exact.y + 2 <= Math.min(layout.rows, viewport.y + viewport.h);
            return fitsView && validGroup(layout, exact) ? exact : nearestCreateRect(layout, at, viewport);
        })()
        : firstSpan(layout, {w: 2, h: 2}, viewport);
    if (inView) {
        return commitNewGroup({state, commit, highlight}, inView);
    }

    const originEpoch = snapshot.epoch;
    const originWorkspace = snapshot.activeWorkspaceId;
    const originRevision = layout.revision;
    const stale = () => {
        const latest = state();
        return latest.epoch !== originEpoch
            || latest.activeWorkspaceId !== originWorkspace
            || latest.layout?.revision !== originRevision;
    };

    // Viewport is full: look across the rest of the workspace first.
    const elsewhere = firstFreeRect(layout, {w: 2, h: 2});
    if (elsewhere) {
        openPopover({
            anchor: view.optionsButton,
            avoid: view.previewNodes(),
            title: tr("newGroup"),
            onClose: () => {
                view.clearPreview();
                view.resetCanvasExpansion();
            },
            build({message, confirm}) {
                message.textContent = tr("noSpaceForGroup");
                view.showRects([elsewhere], true);
                view.revealRect(elsewhere);
                const save = confirm(async () => {
                    if (stale()) {
                        closePopover();
                        return;
                    }
                    closePopover();
                    await commitNewGroup({state, commit, highlight}, elsewhere);
                }, tr("createHere"));
                save.focus();
            },
        });
        return false;
    }

    // Workspace has no free 2×2 either: offer extending rows down by the minimum needed.
    const neededY = maxOccupiedBottom(layout);
    if (neededY + 2 > MAX_ROWS) {
        view.feedback(tr("noSpace"), [], true);
        return false;
    }
    const extended = {x: 0, y: neededY, w: 2, h: 2};
    view.expandCanvas("rows", neededY + 2);
    view.showRects([extended], true);
    view.revealRect(extended);
    openPopover({
        anchor: view.optionsButton,
        avoid: view.previewNodes(),
        title: tr("newGroup"),
        onClose: () => {
            view.clearPreview();
            view.resetCanvasExpansion();
        },
        build({message, confirm}) {
            message.textContent = tr("noSpaceForGroup");
            const save = confirm(async () => {
                if (stale()) {
                    closePopover();
                    return;
                }
                closePopover();
                await commitNewGroup({state, commit, highlight}, extended, {expandRows: true});
            }, tr("createDown"));
            save.focus();
        },
    });
    return false;
}

/** Right-click helper sharing the same creation path as the toolbar button. */
export function createAt(state, commit, highlight, at) {
    return createGroup({state, commit, highlight, at});
}

/** Fold a non-empty expanded area into a 1×1 compact folder at its current top-left. */
export function foldGroup({state, commit, group = null}) {
    const snapshot = state();
    const {layout, recovery} = snapshot;
    if (!layout || layout.locked || recovery) return false;
    const target = group ?? layout.groups.find(item => item.id === snapshot.groupId);
    if (!target || target.display_mode !== "expanded" || !members(layout, target).length) return false;
    return commit({kind: "fold_group", id: target.id});
}

/** The shape a folder comes back at, anchored at its current top-left cell. */
export function expandCandidate(layout, folder) {
    if (!folder || folder.display_mode === "expanded") return null;
    const list = members(layout, folder);
    if (!list.length) return null;
    const planned = planExpand(layout, folder, {maxW: layout.columns, maxH: MAX_ROWS});
    if (!planned) return null;
    return {x: folder.rect.x, y: folder.rect.y, w: planned.w, h: planned.h};
}

/** Nearest free rect of size `want.w × want.h` in view (or anywhere on the board)
 *  by Manhattan distance from `(want.x, want.y)`, row-first on ties. */
function nearbyExpandRect(layout, folder, want, viewport) {
    const xStart = Math.max(0, viewport?.x ?? 0);
    const yStart = Math.max(0, viewport?.y ?? 0);
    const xEnd = Math.min(layout.columns, xStart + (viewport?.w ?? layout.columns));
    const yEnd = Math.min(layout.rows, yStart + (viewport?.h ?? layout.rows));
    const search = (minX, minY, maxX, maxY) => {
        let best = null;
        let bestDist = Infinity;
        for (let y = minY; y + want.h <= maxY; y++) {
            for (let x = minX; x + want.w <= maxX; x++) {
                const cand = {x, y, w: want.w, h: want.h};
                if (!standsFree(layout, folder.id, cand)) continue;
                const dist = Math.abs(x - want.x) + Math.abs(y - want.y);
                if (dist < bestDist) {
                    bestDist = dist;
                    best = cand;
                }
            }
        }
        return best;
    };
    return search(xStart, yStart, xEnd, yEnd) ?? search(0, 0, layout.columns, layout.rows);
}

/** Minimal row-extension placement keeping `want.x`. */
function extendDownExpandRect(layout, folder, want) {
    if (want.h > MAX_ROWS || want.w > layout.columns) return null;
    for (let y = want.y; y + want.h <= MAX_ROWS; y++) {
        const cand = {x: want.x, y, w: want.w, h: want.h};
        if (standsFree(layout, folder.id, cand)) return cand;
    }
    const bottom = maxOccupiedBottom(layout);
    if (bottom + want.h <= MAX_ROWS) {
        const cand = {x: want.x, y: bottom, w: want.w, h: want.h};
        if (standsFree(layout, folder.id, cand)) return cand;
    }
    return null;
}

/**
 * Put a folder back into an expanded area at its current top-left, preserving
 * remembered cells and holes. When blocked, previews nearby or row-extension
 * options in a popover and commits once confirmed.
 */
export async function expandGroup({state, commit, group = null}) {
    const snapshot = state();
    const {layout, recovery} = snapshot;
    if (!layout || layout.locked || recovery) return false;
    const folder = group ?? layout.groups.find(item => item.id === snapshot.groupId);
    if (!folder || folder.display_mode === "expanded") return false;
    const list = members(layout, folder);
    if (!list.length) return false;

    const want = expandCandidate(layout, folder);
    if (!want) {
        view.feedback(tr("noSpace"), [], true);
        return false;
    }
    if (standsFree(layout, folder.id, want)) {
        return commit({kind: "expand_group", id: folder.id, rect: want});
    }

    const nearby = nearbyExpandRect(layout, folder, want, view.viewport());
    const down = extendDownExpandRect(layout, folder, want);
    const choices = [];
    if (nearby) choices.push([tr("expandNearby", {shape: `${nearby.w}×${nearby.h}`}), nearby, false]);
    if (down && (!nearby || down.x !== nearby.x || down.y !== nearby.y)) {
        choices.push([tr("expandDown", {shape: `${down.w}×${down.h}`}), down, true]);
    }
    if (!choices.length) {
        view.feedback(tr("noSpace"), [], true);
        return false;
    }

    const originEpoch = snapshot.epoch;
    const originWorkspace = snapshot.activeWorkspaceId;
    const originRevision = layout.revision;
    const stale = () => {
        const latest = state();
        return latest.epoch !== originEpoch
            || latest.activeWorkspaceId !== originWorkspace
            || latest.layout?.revision !== originRevision;
    };

    const [firstRect, firstGrow] = [choices[0][1], choices[0][2]];
    if (firstGrow && firstRect.y + firstRect.h > layout.rows) {
        view.expandCanvas("rows", firstRect.y + firstRect.h);
    }
    view.showRects([firstRect], true);
    view.revealRect(firstRect);
    openPopover({
        anchor: view.groupNode(folder.id) ?? view.optionsButton,
        avoid: view.previewNodes(),
        title: tr("expandFolder"),
        onClose: () => {
            view.clearPreview();
            view.resetCanvasExpansion();
        },
        build({body, message}) {
            const offer = document.createElement("div");
            offer.className = "qp-group-offer";
            for (const [label, rect, grows] of choices) {
                const choice = document.createElement("button");
                choice.type = "button";
                choice.textContent = label;
                const preview = () => {
                    if (grows && rect.y + rect.h > layout.rows) {
                        view.expandCanvas("rows", rect.y + rect.h);
                    } else {
                        view.resetCanvasExpansion();
                    }
                    view.showRects([rect], true);
                    view.revealRect(rect);
                };
                choice.addEventListener("pointerenter", preview);
                choice.addEventListener("focus", preview);
                choice.addEventListener("click", async () => {
                    if (stale()) {
                        closePopover();
                        return;
                    }
                    closePopover();
                    view.resetCanvasExpansion();
                    await commit({kind: "expand_group", id: folder.id, rect});
                });
                offer.append(choice);
            }
            body.append(offer);
            message.textContent = tr("noShapeForMembers", {count: list.length});
            offer.firstElementChild?.focus();
        },
    });
    return false;
}
