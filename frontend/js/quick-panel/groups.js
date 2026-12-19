// Create a 2×2 unnamed area or fold an area into a small folder.
// Mode changes that may need a new position live in dialogs.js.
// Every action commits once (one undo step) and previews off-screen or
// relocated placements before changing the board.

import * as view from "./view.js";
import {
    MAX_ROWS, firstFreeRect, firstSpan, members, nearestCreateRect, validGroup,
} from "./layout.js";
import {closePopover, openPopover} from "./popover.js";
import {tr} from "./strings.js";

/** Where a new 2×2 stands: the cell a right-click asked for (when fully in
 *  view), else the nearest whole 2×2 in view by Manhattan distance (row-first),
 *  else the first whole 2×2 in view. Offscreen placement needs confirmation. */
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
    return firstSpan(layout, {w: 2, h: 2}, viewport);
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
    const inView = createRect(layout, at);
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
    const extended = firstSpan({...layout, rows: MAX_ROWS}, {w: 2, h: 2},
        {x: 0, y: layout.rows - 1, w: layout.columns, h: 3});
    if (!extended) {
        view.feedback(tr("noSpace"), [], true);
        return false;
    }
    view.expandCanvas("rows", extended.y + extended.h);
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

/** Fold a non-empty expanded area into a 1×1 compact folder at its current top-left. */
export function foldGroup({state, commit, group = null}) {
    const snapshot = state();
    const {layout, recovery} = snapshot;
    if (!layout || layout.locked || recovery) return false;
    const target = group ?? layout.groups.find(item => item.id === snapshot.groupId);
    if (!target || target.display_mode !== "expanded" || !members(layout, target).length) return false;
    return commit({kind: "fold_group", id: target.id});
}
