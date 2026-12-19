// Anchor popover: a non-modal flyout next to the element or point that opened
// it. The browser light-dismisses it (`popover="auto"`), which also keeps it
// exclusive with #options, #overflow and the native context menu.

import {intersect, placePopover} from "./placement.js";
import {button, byId} from "./view.js";
import {action} from "./controls.js";
import {tr} from "./strings.js";

const popover = byId("popover");
const heading = byId("popover-title");
const body = byId("popover-body");
const actions = byId("popover-actions");
const message = byId("popover-message");
let submit;
let pending = false;
let current;

export const isPopoverOpen = () => popover.matches(":popover-open");

const rectOf = target => {
    if (target instanceof Element) return target.getBoundingClientRect();
    if (target.width == null || target.height == null) {
        return {left: target.x, top: target.y, width: 0, height: 0};
    }
    return target;
};

function finish() {
    const closing = current;
    current = null;
    submit = null;
    body.replaceChildren();
    actions.replaceChildren();
    message.textContent = "";
    heading.textContent = "";
    delete popover.dataset.kind;
    closing?.onClose?.();
    return closing;
}

function closed() {
    // A close this module started has already been finished.
    const closing = current && finish();
    if (!closing) return;
    const active = document.activeElement;
    // Leave focus alone when the dismissing click landed on another control.
    if ((!active?.isConnected || active === document.body || popover.contains(active)) && closing.focus?.isConnected) {
        closing.focus.focus({preventScroll: true});
    }
}

export function closePopover() {
    if (!isPopoverOpen()) return;
    finish();
    popover.hidePopover();
}

function position() {
    if (!current) return;
    const box = popover.getBoundingClientRect();
    current.size = {width: box.width, height: box.height};
    const {left, top} = placePopover({
        anchor: rectOf(current.anchor),
        size: {width: box.width, height: box.height},
        viewport: {width: innerWidth, height: innerHeight},
        avoid: current.avoid.map(rectOf),
        order: current.order,
    });
    popover.style.left = left + "px";
    popover.style.top = top + "px";
}

/** Follow the anchor after the window or the grid has moved under it. */
export const followAnchor = () => { if (current) position(); };

/**
 * Keep the popover off rects that moved, such as the cell a form previews,
 * and off its own anchor when a message line changes the popover's height.
 * It stays put while nothing is in the way, so typing does not make the form
 * jump around.
 */
export function keepClear(rects) {
    if (!current) return;
    current.avoid = rects;
    const box = popover.getBoundingClientRect();
    const size = current.size;
    const grew = !size || box.width !== size.width || box.height !== size.height;
    if (grew || rects.map(rectOf).some(rect => intersect(rect, box))) position();
}

function confirm(run, label = tr("confirm")) {
    submit = run;
    const element = button(label);
    element.type = "submit";
    element.classList.add("qp-primary");
    actions.append(element);
    return element;
}

/** Show a problem inside the popover instead of the panel's status line. */
export function error(value) {
    message.textContent = value;
    message.classList.toggle("qp-error", !!value);
}

byId("popover-form").addEventListener("submit", async event => {
    event.preventDefault();
    if (!submit || pending) return;
    pending = true;
    try { await submit(); } finally { pending = false; }
});
popover.addEventListener("toggle", event => {
    if (event.newState === "closed") closed();
});

/**
 * Replace any open popover with a new one. `build` receives the body, the
 * message line and the same `action` helper the dialog uses. `focus` is where
 * a dismissal returns focus (by default whatever had it), `kind` is exposed
 * as `data-kind` for styling, and `autofocus` off leaves focus where it is.
 */
export function openPopover({
    anchor, avoid = [], order, cancel = true, title = "", kind = "", focus: returnTo, autofocus = true, onClose, build,
}) {
    // Reuse the open element instead of closing and reopening it in one task:
    // the browser reports a close asynchronously and would finish the new one.
    const focus = returnTo ?? current?.focus ?? document.activeElement;
    finish();
    current = {anchor, avoid, order, onClose, focus};
    if (kind) popover.dataset.kind = kind;
    heading.textContent = title;
    if (cancel) action(tr("cancel"), closePopover, actions);
    build({body, actions, message, confirm});
    if (!isPopoverOpen()) popover.showPopover();
    position();
    if (!autofocus) return;
    const first = body.querySelector("input, select") ?? actions.querySelector(".qp-primary")
        ?? body.querySelector("button, [tabindex]") ?? actions.firstElementChild;
    first?.focus({preventScroll: true});
}
