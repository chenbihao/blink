// In-place rename. The input is a manual popover so it stacks above the Dock
// overflow and keeps its own Escape: the panel must not close while naming.
// Whatever moves focus away commits the name, including the native context
// menu when a right-click elsewhere takes the window's focus.

import {byId, focusObject} from "./view.js";
import {holdLabels, releaseLabels} from "./name-label.js";
import {tr} from "./strings.js";

const input = byId("inline-input");
const EDGE = 8;
const MIN_WIDTH = 168;
let active;
let swallowClick;
let compositionEnded = -Infinity;

export const isEditing = () => !!active;

const objectId = anchor => Number(anchor.closest("[data-object]")?.dataset.object) || undefined;

function finish(save = true) {
    if (!active) return Promise.resolve();
    const editing = active;
    active = null;
    const value = input.value.trim();
    input.hidePopover();
    editing.anchor.classList.remove("qp-editing");
    releaseLabels();
    input.value = "";
    const settle = () => focusObject(objectId(editing.anchor));
    if (!save || (!value && !editing.allowEmpty) || value === editing.value) {
        settle();
        return Promise.resolve();
    }
    return editing.save(value).then(settle, settle);
}

/** Resolve once an edit in progress has been committed or dropped. */
export const settleEdit = () => finish(true);
export const cancelEdit = () => void finish(false);

/**
 * `anchor` owns the edit (focus returns to it); `label` is the element the
 * input covers. Dock cards have no visible text, so their input opens above
 * the icon instead. `allowEmpty` is for a group's name: a group may stand
 * unnamed, while a card or a workspace may not.
 */
export function editInline({anchor, label = anchor, align = "center", value, save, allowEmpty = false}) {
    void finish();
    const frame = anchor.closest(".qp-window").getBoundingClientRect();
    const rect = label.getBoundingClientRect();
    input.setAttribute("aria-label", tr("name"));
    input.value = value;
    if (!input.matches(":popover-open")) input.showPopover();
    const width = Math.max(MIN_WIDTH, align === "above" ? 0 : rect.width);
    const left = Math.min(Math.max(rect.left + rect.width / 2 - width / 2, frame.left + EDGE),
        Math.max(frame.left + EDGE, frame.right - EDGE - width));
    const top = align === "above" ? Math.max(frame.top + EDGE, rect.top - input.offsetHeight - 6)
        : align === "bottom" ? rect.bottom + 3 - input.offsetHeight
        : rect.top + (rect.height - input.offsetHeight) / 2;
    Object.assign(input.style, {left: `${left}px`, top: `${top}px`, width: `${width}px`});
    anchor.classList.add("qp-editing");
    holdLabels();
    active = {anchor, value, save, allowEmpty};
    input.focus();
    if (value) input.select();
}

input.addEventListener("keydown", event => {
    if (event.key !== "Enter" && event.key !== "Escape") return;
    // An IME confirms a candidate with the same Enter that would otherwise
    // save. Chromium reports it as composing; the time guard covers engines
    // that end the composition before dispatching that keydown.
    if (event.key === "Enter" && (event.isComposing || event.keyCode === 229
        || performance.now() - compositionEnded < 80)) return;
    event.preventDefault();
    event.stopPropagation();
    void finish(event.key === "Enter");
});
input.addEventListener("compositionend", () => { compositionEnded = performance.now(); });
input.addEventListener("blur", () => { if (active) void finish(); });
input.addEventListener("toggle", event => {
    if (event.newState === "closed" && active) void finish();
});

// The click that ends an edit only ends the edit. It must not also launch the
// card or press the button it landed on.
document.addEventListener("pointerdown", event => {
    swallowClick = active && event.button === 0 && !input.contains(event.target);
}, true);
document.addEventListener("click", event => {
    if (!swallowClick) return;
    swallowClick = false;
    if (!event.detail) return;
    event.preventDefault();
    event.stopImmediatePropagation();
}, true);
