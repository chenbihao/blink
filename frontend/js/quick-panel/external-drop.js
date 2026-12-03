import {planQuickPanelDrop} from "../shared/api.js";
import {dropPlaceAt} from "./drag.js";
import {previewCard, SINGLE} from "./layout.js";
import {tr} from "./strings.js";
import * as view from "./view.js";

export function attachExternalDrop({state, allowed, preview, onError}) {
    let pointer = null;
    let frame = null;
    let generation = 0;
    let planning = false;
    let painted = null;

    function cancel() {
        ++generation;
        if (frame != null) cancelAnimationFrame(frame);
        frame = null;
        const active = pointer != null || planning;
        planning = false;
        if (!pointer) return active;
        pointer = null;
        painted = null;
        view.setDragging(false);
        view.clearPreview();
        return true;
    }

    function draw() {
        frame = null;
        const {layout, epoch} = state();
        if (!pointer || !allowed() || pointer.epoch !== epoch) { cancel(); return; }
        const {x, y} = pointer;
        const {left, right, top, bottom} = view.workspace.getBoundingClientRect();
        const beforeX = view.workspace.scrollLeft;
        const beforeY = view.workspace.scrollTop;
        if (x >= left && x < right && y >= top && y < bottom) {
            const step = (value, low, high) => value - low < 22 ? -8 : high - value < 22 ? 8 : 0;
            view.workspace.scrollBy(step(x, left, right), step(y, top, bottom));
        }
        const {scrollLeft, scrollTop} = view.workspace;
        if (!painted || painted.x !== x || painted.y !== y || scrollLeft !== beforeX || scrollTop !== beforeY) {
            const place = dropPlaceAt(layout, x, y);
            if (place) view.showPlace(layout, place, SINGLE,
                place.kind === "dock" ? {valid: true} : previewCard(layout, place, SINGLE));
            else view.clearPreview();
            painted = pointer;
        }
        frame = requestAnimationFrame(draw);
    }

    async function onPointer(payload) {
        const {layout, epoch, recovery} = state();
        if (payload.epoch !== epoch) return;
        if (payload.kind === "leave") { cancel(); return; }
        if (!layout || recovery || !allowed()) { cancel(); return; }
        if (layout.locked) {
            cancel();
            if (payload.kind === "drop") view.feedback(tr("locked"), [], true);
            return;
        }
        if (payload.kind === "over") {
            pointer = payload;
            view.setDragging(true);
            if (frame == null) frame = requestAnimationFrame(draw);
            return;
        }
        const place = dropPlaceAt(layout, payload.x, payload.y);
        // A popover that needs a choice opens where the item was released.
        const point = {x: payload.x, y: payload.y};
        cancel();
        if (!place) {
            view.feedback(tr("dropInPanel"), [], true);
            return;
        }
        const request = generation;
        planning = true;
        try {
            const plan = await planQuickPanelDrop(epoch, payload.id, layout.revision, view.viewport(), place);
            if (request !== generation || !allowed() || state().epoch !== epoch) return;
            if (!plan.rows.length && plan.suggestPaste) {
                view.feedback(tr("dropPaste"), [], true);
                return;
            }
            preview(plan, point);
        } catch (error) {
            if (request === generation && state().epoch === epoch) onError(error);
        } finally {
            if (request === generation) planning = false;
        }
    }

    return {cancel, onPointer};
}
