// Placement forms that depend on the grid behind them. They open as anchor
// popovers so the preview stays visible instead of sitting behind a modal,
// and move aside when a preview comes under them.

import * as view from "./view.js";
import {action, control, name as nameField, number, option} from "./controls.js";
import {groupName, placeLabel} from "./labels.js";
import {
    MAX_COLUMNS, MAX_ROWS, bounds, dockCards, dockPlace, firstFree, folderPlace, gridPlace,
    groupOf, inFolder, isFolder, members, previewCard, positionRect, validGroup,
} from "./layout.js";
import {keepClear, openPopover} from "./popover.js";
import {tr} from "./strings.js";

const clearPlacementPreview = () => {
    view.clearPreview();
    view.resetCanvasExpansion();
};

// Where a form first offers to put a card: where it was asked to, else the
// first free cell, or for a folder the end of its list.
function landing(layout, group, span, card, preferred) {
    const owner = groupOf(layout, group);
    return preferred ?? (isFolder(owner) ? folderPlace(layout, owner, card)
        : firstFree(layout, group, span, group == null ? view.viewport() : null, card))
        ?? gridPlace(group, group == null ? view.viewport().x : 0, group == null ? view.viewport().y : 0);
}

export function placeForm({state, busy}, {
    group = null, title, span, card = null, preferred = null, itemName, apply, notice, at,
}) {
    openPopover({
        // Asked for from the options menu: it opens from the button the menu opened from.
        anchor: at ?? view.optionsButton,
        avoid: view.previewNodes(),
        title,
        onClose: clearPlacementPreview,
        build({body, message, confirm}) {
            const item = itemName === undefined ? null : nameField(itemName, body);
            const layout = state().layout;
            const destination = document.createElement("select");
            destination.append(option("grid", tr("grid")),
                ...layout.groups.map(entry => option(entry.id, groupName(layout, entry))), option("dock", tr("dock")));
            control(tr("place"), destination, body);
            const x = number(tr("column"), 1, 1, layout.columns, body);
            const y = number(tr("row"), 1, 1, layout.rows, body);
            const index = number(tr("position"), dockCards(layout).length + 1, 1, dockCards(layout).length + 1, body);
            const toGroup = () => destination.value === "grid" ? null : Number(destination.value);
            const owner = () => groupOf(state().layout, toGroup());
            const getPlace = () => {
                if (destination.value === "dock") return dockPlace(index.valueAsNumber - 1);
                // A folder has no cells to choose from: a card joins the end of its list.
                const target = owner();
                return isFolder(target) ? folderPlace(state().layout, target, card)
                    : gridPlace(target?.id ?? null, x.valueAsNumber - 1, y.valueAsNumber - 1);
            };
            const save = confirm(() => apply(getPlace(), item?.value.trim()));
            const extend = (key, dimension, maximum) => action(tr(key), () => {
                if (busy()) return;
                const before = state().layout;
                const place = dimension === "rows"
                    ? gridPlace(null, 0, before.rows) : gridPlace(null, before.columns, 0);
                view.expandCanvas(dimension, Math.min(maximum, before[dimension] + 6));
                select(place);
                update();
            }, body);
            const extendDown = extend("expand", "rows", MAX_ROWS);
            const extendRight = extend("expandRight", "columns", MAX_COLUMNS);

            function select(place) {
                destination.value = place.kind === "dock" ? "dock" : (place.group ?? "grid");
                if (place.kind === "dock") index.value = place.index + 1;
                else { x.value = place.x + 1; y.value = place.y + 1; }
            }
            function update() {
                const current = state().layout;
                const place = getPlace();
                const isDock = place.kind === "dock";
                // A folder takes a card into its list: there is no cell to pick.
                const filed = !isDock && inFolder(current, place);
                const noCells = isDock || filed;
                x.parentElement.hidden = y.parentElement.hidden = noCells;
                x.disabled = y.disabled = noCells;
                index.parentElement.hidden = !isDock;
                index.disabled = !isDock;
                const limit = bounds(current, place.group);
                x.max = limit.w;
                y.max = limit.h;
                extendDown.hidden = isDock || place.group != null || current.rows >= MAX_ROWS;
                extendRight.hidden = isDock || place.group != null || current.columns >= MAX_COLUMNS;
                const result = isDock
                    ? {valid: Number.isInteger(place.index) && place.index >= 0 && place.index < Number(index.max)}
                    : previewCard(current, place, span, card, !!card);
                save.disabled = !result.valid || (item && !item.value.trim());
                view.showPlace(current, place, span, result, card?.place);
                if (result.valid && !isDock) {
                    view.revealRect(filed ? groupOf(current, place.group).rect
                        : positionRect(current, result.swap?.place ?? place, span));
                }
                message.textContent = result.valid ? (notice ?? placeLabel(current, place)) : tr("noSpace");
                keepClear(view.previewNodes());
            }
            destination.addEventListener("change", () => {
                if (destination.value !== "dock") {
                    // An area offers its first free cell, anywhere now that the user asked for it.
                    const spot = isFolder(owner()) ? folderPlace(state().layout, owner(), card)
                        : firstFree(state().layout, toGroup(), span, toGroup() == null ? view.viewport() : null, card, true);
                    x.value = (spot?.x ?? 0) + 1;
                    y.value = (spot?.y ?? 0) + 1;
                }
                update();
            });
            [x, y, index, item].forEach(field => field?.addEventListener("input", update));
            select(landing(layout, group, span, card, preferred));
            update();
        },
    });
}

/** Move or resize a group. Fit only trims its right and bottom edges. */
export function groupForm({state}, {group, mode, apply, at}) {
    const {rect, display_mode} = group;
    const moving = mode === "move";
    openPopover({
        anchor: at ?? view.groupNode(group.id) ?? view.optionsButton,
        avoid: view.previewNodes(),
        title: tr(moving ? "moveGroup" : "resize"),
        onClose: clearPlacementPreview,
        build({body, message, confirm}) {
            const {layout, epoch, activeWorkspaceId} = state();
            const x = moving ? number(tr("column"), rect.x + 1, 1, layout.columns, body) : null;
            const y = moving ? number(tr("row"), rect.y + 1, 1, layout.rows, body) : null;
            const w = !moving ? number(tr("width"), rect.w, 1, layout.columns, body) : null;
            const h = !moving ? number(tr("height"), rect.h, 1, layout.rows, body) : null;
            const candidate = () => ({
                x: x ? x.valueAsNumber - 1 : rect.x, y: y ? y.valueAsNumber - 1 : rect.y,
                w: w ? w.valueAsNumber : rect.w, h: h ? h.valueAsNumber : rect.h,
            });
            const save = confirm(() => {
                const latest = state();
                if (save.disabled || latest.epoch !== epoch || latest.activeWorkspaceId !== activeWorkspaceId
                    || latest.layout?.revision !== layout.revision || latest.layout?.locked || latest.recovery) return;
                return apply(candidate());
            });
            const list = !moving && !isFolder(group) ? members(layout, group) : [];
            if (list.length) {
                action(tr("fitContent"), () => {
                    w.value = Math.max(...list.map(card => card.place.x + card.span.w));
                    h.value = Math.max(...list.map(card => card.place.y + card.span.h));
                    update();
                }, body);
            }
            function update() {
                const target = candidate();
                const valid = validGroup(state().layout, target, group.id, display_mode);
                if (Object.values(target).every(Number.isFinite)) view.showRects([target], valid);
                else view.clearPreview();
                if (valid) view.revealRect(target);
                message.textContent = valid ? "" : tr("noSpace");
                save.disabled = !valid || (target.x === rect.x && target.y === rect.y
                    && target.w === rect.w && target.h === rect.h);
                keepClear(view.previewNodes());
            }
            for (const input of [x, y, w, h]) input?.addEventListener("input", update);
            update();
        },
    });
}
