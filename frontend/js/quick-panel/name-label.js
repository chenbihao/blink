// The name of what the pointer rests on or the keyboard is on, said by the panel itself
// instead of the browser's tooltip: a card's in full where the card shows an ellipsis, a
// button's where it has no text of its own. One element serves the whole panel, in the top
// layer, so nothing clips it — not the grid at its edge, not a dialog or a flyout over it
// (0.31.13).

// How long the pointer rests before the name shows, so a sweep across the board says nothing,
// and how long a name on show may wait for the pointer to come back to what it names.
export const SHOW_DELAY = 350;
export const HIDE_DELAY = 80;
const GAP = 4;
const EDGE = 8;

const label = document.getElementById("label");
const shown = () => label.matches(":popover-open");
// What the pointer is on and has a name: on show, or waiting for its rest.
let rested, showTimer, hideTimer;

/** Where a label `size` large goes for the thing at `anchor`: under it, as a card's name is
 * under its icon, unless `side` is "top" or the foot of the panel leaves no room below. It
 * keeps clear of both edges of the `viewport`, however long the name is. */
export function placeLabel({anchor, size, viewport, side = "bottom"}) {
    const range = start => Math.min(Math.max(start, EDGE), Math.max(EDGE, viewport.width - EDGE - size.width));
    const under = anchor.top + anchor.height + GAP;
    const over = Math.max(EDGE, anchor.top - GAP - size.height);
    const top = side === "top" || under + size.height > viewport.height - EDGE ? over : under;
    return {left: range(anchor.left + anchor.width / 2 - size.width / 2), top};
}

/** Show `text` for `element` while it is rested on or reached by the keyboard. None leaves it without one. */
export function setLabel(element, text) {
    // The browser's own tooltip is not wanted anywhere in the panel.
    element.removeAttribute("title");
    if (text) element.dataset.label = text;
    else delete element.dataset.label;
}

export function hideLabel() {
    clearTimeout(showTimer);
    clearTimeout(hideTimer);
    rested = null;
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

function draw(next) {
    rested = next;
    label.textContent = next.dataset.label;
    if (!shown()) label.showPopover();
    // The Dock is the panel's last row, and under it is the window's edge: its names go over
    // the icon, as a Dock's do.
    const box = label.getBoundingClientRect();
    const {left, top} = placeLabel({
        anchor: next.getBoundingClientRect(),
        size: {width: box.width, height: box.height},
        viewport: {width: innerWidth, height: innerHeight},
        side: next.closest("#dock") ? "top" : "bottom",
    });
    Object.assign(label.style, {left: `${left}px`, top: `${top}px`});
}

/** The pointer is on `next`: its name once it has rested there, unless it has gone elsewhere first. */
function rest(next) {
    clearTimeout(showTimer);
    rested = next;
    if (next) showTimer = setTimeout(() => { if (!held() && next.isConnected) draw(next); }, SHOW_DELAY);
}

/** What is on show goes after a moment, long enough for the pointer to come back to it. What
 * is waiting for its rest goes on waiting. */
function soonGone() {
    clearTimeout(hideTimer);
    hideTimer = setTimeout(() => { if (shown()) label.hidePopover(); }, HIDE_DELAY);
}

document.addEventListener("pointerover", event => {
    const next = named(event.target);
    if (next === rested) return;
    // Off what was on show and onto something else: that name goes, this one waits its rest.
    if (shown()) soonGone();
    rest(next);
});

document.addEventListener("pointerout", event => {
    // Off what the pointer was on altogether — out of the window, or onto something that says
    // nothing: what was on show goes, and what had not had its rest is not said.
    if (rested && named(event.target) === rested && !rested.contains(event.relatedTarget)) {
        rest(null);
        if (shown()) soonGone();
    }
});

// The keyboard has no hover. A name is there at once for what the keyboard is on, when the
// focus is one the keyboard shows; where the page put the focus itself, nothing is said, and
// what the pointer is resting on goes on being named.
document.addEventListener("focusin", event => {
    const next = named(event.target);
    if (next && !held() && next.matches(":focus-visible")) draw(next);
});
document.addEventListener("focusout", event => {
    if (rested && named(event.target) === rested && !rested.contains(event.relatedTarget)) hideLabel();
});

// A press, a scroll or a resize moves what a name was put next to.
for (const type of ["pointerdown", "scroll", "wheel"]) document.addEventListener(type, hideLabel, true);
window.addEventListener("resize", hideLabel);
