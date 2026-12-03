// Placement forms that depend on the grid behind them. They open as anchor
// popovers so the preview stays visible instead of sitting behind a modal,
// and move aside when a preview comes under them.

import * as view from "./view.js";
import {action, control, name, number, option} from "./controls.js";
import {placeLabel} from "./labels.js";
import {
    MAX_COLUMNS, MAX_ROWS, bounds, dockCards, dockPlace, firstFree, gridPlace, groupCandidate,
    previewCard, positionRect, validGroup,
} from "./layout.js";
import {keepClear, openPopover} from "./popover.js";
import {tr} from "./strings.js";

const clearPlacementPreview = () => {
    view.clearPreview();
    view.resetCanvasExpansion();
};

export function placeForm({state, busy}, {
    group = null, title, span, card = null, preferred = null, itemName, apply, notice, at,
}) {
    openPopover({
        anchor: at ?? view.byId("add"),
        avoid: view.previewNodes(),
        title,
        onClose: clearPlacementPreview,
        build({body, message, confirm}) {
            const item = itemName === undefined ? null : name(itemName, body);
            const layout = state().layout;
            const destination = document.createElement("select");
            destination.append(option("grid", tr("grid")),
                ...layout.groups.map(entry => option(entry.id, entry.title)), option("dock", tr("dock")));
            control(tr("place"), destination, body);
            const x = number(tr("column"), 1, 1, layout.columns, body);
            const y = number(tr("row"), 1, 1, layout.rows, body);
            const index = number(tr("position"), dockCards(layout).length + 1, 1, dockCards(layout).length + 1, body);
            const first = preferred ?? firstFree(layout, group, span, group == null ? view.viewport() : null, card)
                ?? gridPlace(group, group == null ? view.viewport().x : 0, group == null ? view.viewport().y : 0);
            const toGroup = () => destination.value === "grid" ? null : Number(destination.value);
            const getPlace = () => destination.value === "dock" ? dockPlace(index.valueAsNumber - 1)
                : gridPlace(toGroup(), x.valueAsNumber - 1, y.valueAsNumber - 1);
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
                x.parentElement.hidden = y.parentElement.hidden = isDock;
                x.disabled = y.disabled = isDock;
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
                if ([place.x, place.y].every(n => n === undefined || Number.isFinite(n))) {
                    view.showPlace(current, place, span, result, card?.place);
                } else view.clearPreview();
                if (!isDock && result.valid) view.revealRect(positionRect(current, result.swap?.place ?? place, span));
                message.textContent = result.valid ? (notice ?? placeLabel(current, place)) : tr("noSpace");
                keepClear(view.previewNodes());
            }
            destination.addEventListener("change", () => {
                if (destination.value !== "dock") {
                    const g = toGroup();
                    const candidate = firstFree(state().layout, g, span, g == null ? view.viewport() : null, card, true);
                    x.value = (candidate?.x ?? 0) + 1;
                    y.value = (candidate?.y ?? 0) + 1;
                }
                update();
            });
            [x, y, index, item].forEach(field => field?.addEventListener("input", update));
            select(first);
            update();
        },
    });
}

export function groupForm({state}, {group, mode, apply, at}) {
    const creating = mode === "create";
    openPopover({
        // "New group" lives in the options flyout, which closes as this opens,
        // so the persistent toolbar button is the stable anchor.
        anchor: at ?? ((group && document.querySelector(`[data-object="${group.id}"]`)) || view.optionsButton),
        avoid: view.previewNodes(),
        title: tr(creating ? "newGroup" : mode === "move" ? "moveGroup" : "resize"),
        onClose: clearPlacementPreview,
        build({body, message, confirm}) {
            const layout = state().layout;
            const rect = group?.rect ?? groupCandidate(layout, view.viewport());
            const title = creating ? name(tr("newGroup"), body) : null;
            const moving = creating || mode === "move";
            const sizing = creating || mode === "resize";
            const x = moving ? number(tr("column"), rect.x + 1, 1, layout.columns, body) : null;
            const y = moving ? number(tr("row"), rect.y + 1, 1, layout.rows, body) : null;
            const w = sizing ? number(tr("width"), rect.w, 1, layout.columns, body) : null;
            const h = sizing ? number(tr("height"), rect.h, 2, layout.rows, body) : null;
            const candidate = () => ({
                x: x ? x.valueAsNumber - 1 : rect.x, y: y ? y.valueAsNumber - 1 : rect.y,
                w: w ? w.valueAsNumber : rect.w, h: h ? h.valueAsNumber : rect.h,
            });
            const save = confirm(() => apply(candidate(), title?.value.trim()));
            function update() {
                const target = candidate();
                const valid = validGroup(state().layout, target, group?.id);
                if (Object.values(target).every(Number.isFinite)) view.showRects([target], valid);
                else view.clearPreview();
                if (valid) view.revealRect(target);
                message.textContent = valid ? "" : tr("noSpace");
                save.disabled = !valid;
                keepClear(view.previewNodes());
            }
            [x, y, w, h].forEach(field => field?.addEventListener("input", update));
            update();
        },
    });
}
