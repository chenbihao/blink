import * as view from "./view.js";
import {
    bounds, dissolvePlan, dockCards, dockPlace, firstFree, gridPlace, groupCandidate, MAX_COLUMNS, MAX_ROWS,
    positionRect, previewCard, SINGLE, validGroup,
} from "./layout.js";
import {tr} from "./strings.js";

const dialog = view.byId("dialog");
const form = view.byId("form");
const body = view.byId("dialog-body");
const actions = view.byId("dialog-actions");
const message = view.byId("dialog-message");
let submit;
let pending = false;

form.addEventListener("submit", async event => {
    event.preventDefault();
    if (!submit || pending) return;
    pending = true;
    try { await submit(); } finally { pending = false; }
});
dialog.addEventListener("close", () => {
    if (!dialog.open) clearPlacementPreview();
});
dialog.addEventListener("cancel", event => {
    event.preventDefault();
    close();
});

export const isOpen = () => dialog.open;
export function close() {
    if (dialog.open) dialog.close();
    clearPlacementPreview();
}
function clearPlacementPreview() {
    view.clearPreview();
    view.resetCanvasExpansion();
}
export function error(text) {
    message.textContent = text;
}

function control(label, node, parent = body) {
    const wrapper = document.createElement("label");
    wrapper.textContent = label;
    wrapper.append(node);
    parent.append(wrapper);
    return node;
}
function option(value, text) { return new Option(text, String(value)); }

function number(label, value, minimum, maximum, parent) {
    const input = document.createElement("input");
    Object.assign(input, {type: "number", step: 1, min: minimum, max: maximum, value, required: true});
    return control(label, input, parent);
}

function name(value) {
    const input = document.createElement("input");
    Object.assign(input, {required: true, maxLength: 128, value});
    return control(tr("name"), input);
}

function action(label, run, parent = actions) {
    const element = view.button(label);
    element.addEventListener("click", run);
    parent.append(element);
    return element;
}

function setup(label) {
    clearPlacementPreview();
    if (view.overflow.matches(":popover-open")) view.overflow.hidePopover();
    view.byId("dialog-title").textContent = label;
    body.replaceChildren();
    actions.replaceChildren();
    message.textContent = "";
    submit = null;
    action(tr("cancel"), close);
    if (!dialog.open) dialog.showModal();
}

function confirm(run, label = tr("confirm")) {
    submit = run;
    const button = view.button(label);
    button.type = "submit";
    button.classList.add("qp-primary");
    actions.append(button);
    return button;
}

function text(value) {
    const paragraph = document.createElement("p");
    paragraph.textContent = value;
    body.append(paragraph);
}

export function placeLabel(layout, place) {
    if (place.kind === "dock") return tr("dockPlace", {index: place.index + 1});
    const area = layout.groups.find(group => group.id === place.group)?.title ?? tr("grid");
    return tr("gridPlace", {area, x: place.x + 1, y: place.y + 1});
}

const sameTarget = (a, b) => a.kind === b.kind && a.path === b.path;

export function createDialogs({state, commit, pick, isCurrent, busy}) {
    function pickTarget({group = null, card = null, preferred = null} = {}) {
        setup(tr(card ? "rebind" : "add"));
        if (card) text(card.title);
        text(tr("choose"));
        const row = document.createElement("div");
        row.className = "qp-picker-options";
        body.append(row);
        let selecting = false;
        for (const kind of ["application", "file", "directory"]) {
            action(tr(kind), async () => {
                if (selecting || busy()) return;
                const epoch = state().epoch;
                selecting = true;
                try {
                    const selection = await pick(epoch, kind);
                    if (!selection || !isCurrent(epoch) || !dialog.open || !row.isConnected) return;
                    const layout = state().layout;
                    if (card) {
                        await commit({kind: "rebind", id: card.id, selection: selection.id});
                        return;
                    }
                    const existing = layout.cards.find(item => sameTarget(layout.bindings[item.id], selection.target));
                    const proceed = duplicate => choosePlace({
                        group, preferred, title: tr("add"), span: SINGLE, itemName: selection.title,
                        apply: (place, title) => commit({kind: "add", selection: selection.id, title, place, duplicate}),
                    });
                    if (!existing) { proceed(false); return; }
                    setup(tr("add"));
                    text(selection.title);
                    text(tr("duplicate"));
                    action(tr("addAgain"), () => proceed(true));
                    const choice = action(tr("showExisting"), () => { close(); view.focusObject(existing.id); });
                    choice.classList.add("qp-primary");
                    choice.focus();
                } catch {
                    if (isCurrent(epoch) && row.isConnected) error(tr("invalidTarget"));
                } finally { selecting = false; }
            }, row);
        }
        row.querySelector("button").focus();
    }

    function choosePlace({group = null, title, span, card = null, preferred = null, itemName, apply, notice}) {
        setup(title);
        const item = itemName === undefined ? null : name(itemName);
        const layout = state().layout;
        const destination = document.createElement("select");
        destination.append(option("grid", tr("grid")),
            ...layout.groups.map(entry => option(entry.id, entry.title)), option("dock", tr("dock")));
        control(tr("place"), destination);
        const x = number(tr("column"), 1, 1, layout.columns);
        const y = number(tr("row"), 1, 1, layout.rows);
        const index = number(tr("position"), dockCards(layout).length + 1, 1, dockCards(layout).length + 1);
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
            x.max = limit.w; y.max = limit.h;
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
            error(result.valid ? (notice ?? placeLabel(current, place)) : tr("noSpace"));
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
        [x, y, index, item].forEach(control => control?.addEventListener("input", update));
        select(first);
        update();
        (item ?? destination).focus();
    }

    function rename(item) {
        setup(tr("rename"));
        const input = name(item.title);
        confirm(() => commit({kind: "rename", id: item.id, title: input.value.trim()}));
        input.select();
    }

    function resizeCard(card) {
        setup(tr("resize"));
        const select = document.createElement("select");
        select.append(option("1x1", "1 × 1"), option("2x1", "2 × 1"), option("2x2", "2 × 2"));
        select.value = card.span.w + "x" + card.span.h;
        control(tr("span"), select);
        const span = () => {
            const [w, h] = select.value.split("x").map(Number);
            return {w, h};
        };
        const save = confirm(() => commit({kind: "resize", id: card.id, span: span()}));
        function update() {
            if (card.place.kind === "dock") return;
            const layout = state().layout;
            const result = previewCard(layout, card.place, span(), card);
            view.showPlace(layout, card.place, span(), result);
            save.disabled = !result.valid;
            error(result.valid ? "" : tr("noSpace"));
        }
        select.addEventListener("change", update);
        update();
        select.focus();
    }

    function groupRect(group, mode) {
        const creating = mode === "create";
        setup(tr(creating ? "newGroup" : mode === "move" ? "moveGroup" : "resize"));
        const layout = state().layout;
        const rect = group?.rect ?? groupCandidate(layout, view.viewport());
        const title = creating ? name(tr("newGroup")) : null;
        const moving = creating || mode === "move";
        const sizing = creating || mode === "resize";
        const x = moving ? number(tr("column"), rect.x + 1, 1, layout.columns) : null;
        const y = moving ? number(tr("row"), rect.y + 1, 1, layout.rows) : null;
        const w = sizing ? number(tr("width"), rect.w, 1, layout.columns) : null;
        const h = sizing ? number(tr("height"), rect.h, 2, layout.rows) : null;
        const candidate = () => ({
            x: x ? x.valueAsNumber - 1 : rect.x, y: y ? y.valueAsNumber - 1 : rect.y,
            w: w ? w.valueAsNumber : rect.w, h: h ? h.valueAsNumber : rect.h,
        });
        const save = confirm(() => creating
            ? commit({kind: "create_group", title: title.value.trim(), rect: candidate()})
            : commit({kind: "set_group_rect", id: group.id, rect: candidate()}));
        function update() {
            const target = candidate();
            const valid = validGroup(state().layout, target, group?.id);
            if (Object.values(target).every(Number.isFinite)) view.showRects([target], valid);
            else view.clearPreview();
            if (valid) view.revealRect(target);
            error(valid ? "" : tr("noSpace"));
            save.disabled = !valid;
        }
        [x, y, w, h].forEach(node => node?.addEventListener("input", update));
        update();
        (title ?? x ?? w)?.focus();
    }

    function dissolve(group) {
        const {rest, members, placements} = dissolvePlan(state().layout, group);
        const outside = rest.cards.filter(card => !placements[card.id]);
        setup(tr("dissolve"));
        text(tr("dissolveCount", {count: members.length}));
        const fields = members.map(card => {
            const field = document.createElement("fieldset");
            const legend = document.createElement("legend");
            legend.textContent = card.title;
            field.append(legend);
            body.append(field);
            return {card, x: number(tr("column"), placements[card.id].x + 1, 1, rest.columns, field),
                y: number(tr("row"), placements[card.id].y + 1, 1, rest.rows, field)};
        });
        const save = confirm(() => commit({kind: "dissolve", id: group.id, placements},
            {focus: members[0]?.id}));
        function update() {
            const checked = {...rest, cards: [...outside]};
            let valid = true;
            for (const {card, x, y} of fields) {
                const place = gridPlace(null, x.valueAsNumber - 1, y.valueAsNumber - 1);
                placements[card.id] = place;
                valid = Number.isInteger(place.x) && Number.isInteger(place.y)
                    && previewCard(checked, place, card.span).valid && valid;
                checked.cards.push({...card, place});
            }
            view.showRects(fields.map(({card}) => ({...placements[card.id], ...card.span}))
                .filter(rect => Number.isFinite(rect.x) && Number.isFinite(rect.y)), valid);
            save.disabled = !valid;
            error(valid ? "" : tr("dissolveSpace"));
        }
        fields.forEach(({x, y}) => [x, y].forEach(field => field.addEventListener("input", update)));
        update();
        actions.firstElementChild.focus();
    }

    function showSource(target) {
        setup(tr("source"));
        text(target.path);
        actions.firstElementChild.focus();
    }

    return {pickTarget, choosePlace, rename, resizeCard, groupRect, dissolve, showSource};
}
