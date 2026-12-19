// The name of what the pointer rests on or the keyboard is on, said by the panel itself
// instead of the browser's tooltip: a button's where it has no text of its own, a card's
// where the card shows an ellipsis. One element serves the whole panel, in the top layer, so
// nothing clips it — not the grid at its edge, not a dialog or a flyout over it (0.31.13).
//
// A card that shows a name of its own says nothing more while that name is whole: the card
// says it. Cut off, the name comes in full over the name, in its place, and the text it
// stands over is out of sight until the name goes (0.31.21).

import {intersect} from "./placement.js";

// Show on entry. A brief grace period on exit avoids flicker at the edge.
export const HIDE_DELAY = 80;
const GAP = 4;
const EDGE = 8;

const label = document.getElementById("label");
const shown = () => label.matches(":popover-open");
let hideTimer;
// What the name on show is for, and the card whose own text it stands over — which is out of
// sight while it does.
let saidFor, covered;

/** Where a label `size` large goes for the thing at `anchor`: under it, as a card's name is
 * under its icon, unless `side` is "top" or the foot of the panel leaves no room below; with
 * `mode` "over", over the text it stands for: centred on that text, and so in its place and
 * nothing more. A name with more lines than that leaves room for keeps above the foot of
 * `within`, the card's, and grows up over the card's own icon instead of down over the row under
 * it. It keeps clear of both edges of the `viewport`, however long the name is. */
export function placeLabel({anchor, size, viewport, side = "bottom", mode = "below", within, grip}) {
    const range = start => Math.min(Math.max(start, EDGE), Math.max(EDGE, viewport.width - EDGE - size.width));
    const left = range(anchor.left + anchor.width / 2 - size.width / 2);
    if (mode === "over") {
        const centred = anchor.top + anchor.height / 2 - size.height / 2;
        // Never under the card's foot.
        const top = Math.max(EDGE, Math.min(centred, within.top + within.height - size.height,
            viewport.height - EDGE - size.height));
        // A neighbouring card's long name can also reach the resize handle.
        if (grip && intersect({left, top, ...size}, grip)) {
            const before = grip.left - GAP - size.width;
            if (before >= EDGE) return {left: before, top};
            return {left, top: Math.max(EDGE, grip.top - GAP - size.height)};
        }
        return {left, top};
    }
    const under = anchor.top + anchor.height + GAP;
    const over = Math.max(EDGE, anchor.top - GAP - size.height);
    const top = side === "top" || under + size.height > viewport.height - EDGE ? over : under;
    return {left, top};
}

/** Show `text` for `element` while it is rested on or reached by the keyboard. None leaves it without one. */
export function setLabel(element, text) {
    // The browser's own tooltip is not wanted anywhere in the panel.
    element.removeAttribute("title");
    if (text) element.dataset.label = text;
    else delete element.dataset.label;
}

export function hideLabel() {
    clearTimeout(hideTimer);
    giveBack();
    saidFor = null;
    if (shown()) label.hidePopover();
}

/** Names stay off for as long as they are held: a drag is under way, and a pointer on the move is no rest. */
export function holdLabels() {
    document.documentElement.setAttribute("data-labels-held", "");
    hideLabel();
}

export function releaseLabels() {
    document.documentElement.removeAttribute("data-labels-held");
}

const named = node => node?.closest?.("[data-label]") ?? null;
const held = () => document.documentElement.hasAttribute("data-labels-held");
// Whether `text` is cut off where it is drawn, as a name too long for its card is.
const cut = text => !!text && text.scrollWidth > text.clientWidth;
/** One box around all of `elements`. */
const span = elements => {
    const boxes = elements.map(element => element.getBoundingClientRect());
    const left = Math.min(...boxes.map(box => box.left)), top = Math.min(...boxes.map(box => box.top));
    return {
        left, top,
        width: Math.max(...boxes.map(box => box.left + box.width)) - left,
        height: Math.max(...boxes.map(box => box.top + box.height)) - top,
    };
};

/** What the name for `next` stands over, null where it goes beside `next` as names always did,
 * false where there is nothing to say. That is a card marked `labelOver` that shows a name of
 * its own, with the name cut off — or the line under it saying what is the matter with the card.
 * A whole name is not said again. The Dock has no visible name. Check only the
 * hovered or focused element, so rendering the board needs no layout reads. */
function standsOver(next) {
    if (next.dataset.labelOver === undefined) return null;
    const name = next.querySelector(".qp-card-name, .qp-group-title");
    if (!name || name.checkVisibility?.() === false) return null;
    const state = next.querySelector(".qp-card-state");
    if (!cut(name) && !cut(state)) return false;
    const grip = next.closest(".qp-group")?.querySelector("[data-resize-group]");
    return {text: span([name, state].filter(Boolean)), card: next.getBoundingClientRect(),
        grip: grip?.getBoundingClientRect()};
}

/** Give a card back its own text, which the name on show stood over. */
function giveBack() {
    covered?.classList.remove("qp-name-shown");
    covered = null;
}

function draw(next, pointer = false) {
    if (next === saidFor) {
        clearTimeout(hideTimer);
        return;
    }
    const over = standsOver(next);
    // A whole name needs no label. Keyboard focus there can coexist with a
    // pointer label elsewhere, but moving the pointer here replaces it.
    if (over === false) {
        if (pointer && saidFor) hideLabel();
        return;
    }
    // Another's name was on show: this one takes its place, with nothing closed and opened
    // between the two.
    clearTimeout(hideTimer);
    giveBack();
    saidFor = next;
    if (over) {
        covered = next;
        next.classList.add("qp-name-shown");
    }
    label.textContent = next.dataset.label;
    if (!shown()) label.showPopover();
    const box = label.getBoundingClientRect();
    const size = {width: box.width, height: box.height};
    const viewport = {width: innerWidth, height: innerHeight};
    // The Dock is the panel's last row, and under it is the window's edge: its names go over
    // the icon, as a Dock's do.
    const {left, top} = over
        ? placeLabel({anchor: over.text, size, viewport, mode: "over", within: over.card, grip: over.grip})
        : placeLabel({anchor: next.getBoundingClientRect(), size, viewport, side: next.closest("#dock") ? "top" : "bottom"});
    Object.assign(label.style, {left: `${left}px`, top: `${top}px`});
}

document.addEventListener("pointerover", event => {
    const next = named(event.target);
    if (!next?.isConnected || held() || next.contains(event.relatedTarget)) return;
    draw(next, true);
});

document.addEventListener("pointerout", event => {
    const from = saidFor;
    if (!from || named(event.target) !== from || from.contains(event.relatedTarget)) return;
    // A name the keyboard asked for stays with the keyboard.
    if (from.matches(":focus-visible")) return;
    clearTimeout(hideTimer);
    hideTimer = setTimeout(hideLabel, HIDE_DELAY);
});

// The keyboard has no hover. A name is there at once for what the keyboard is on, when the
// focus is one the keyboard shows; where the page put the focus itself, nothing is said, and
// what the pointer is resting on goes on being named.
document.addEventListener("focusin", event => {
    const next = named(event.target);
    if (next && !held() && next.matches(":focus-visible")) draw(next);
});
document.addEventListener("focusout", event => {
    const from = saidFor;
    if (from && named(event.target) === from && !from.contains(event.relatedTarget)) hideLabel();
});

// A press, a scroll or a resize moves what a name was put next to.
for (const type of ["pointerdown", "scroll", "wheel"]) document.addEventListener(type, hideLabel, true);
window.addEventListener("resize", hideLabel);
