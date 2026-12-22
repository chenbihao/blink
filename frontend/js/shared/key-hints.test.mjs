import assert from "node:assert/strict";
import {test} from "node:test";
import {markHeldModifiers, reportHeldModifiers} from "./key-hints.js";

// The mark that shows key hints while a modifier is held. A target whose listeners
// a test fires by hand stands in for the window, and an object for the root element.

/** A surface that marks modifiers, with the key events it would be given. */
function surface(options) {
    const events = {}, root = {dataset: {}};
    const clear = markHeldModifiers({addEventListener(name, handler) { events[name] = handler; }}, root, options);
    const sent = (type, key, fields = {}) => {
        const event = {key, prevented: false, preventDefault() { this.prevented = true; }, ...fields};
        events[type](event);
        return event;
    };
    return {
        root, clear,
        down: (key, fields) => sent("keydown", key, fields),
        up: key => sent("keyup", key),
        blur: () => events.blur(),
    };
}

test("Alt is marked from its keydown to its keyup; the mark goes when the surface loses focus, or is cleared by hand", () => {
    const {root, blur, clear, down, up} = surface({alt: true});
    assert.deepEqual([down("Alt").prevented, root.dataset], [true, {altDown: "true"}],
        "the keydown is kept from the WebView, which would take it as a menu call and swallow the keyup");
    // Held: the key repeats, and the mark stays as it was.
    down("Alt", {repeat: true});
    assert.deepEqual(root.dataset, {altDown: "true"});
    assert.deepEqual([up("Alt").prevented, root.dataset], [true, {}], "the keyup gives Alt back the same way");

    down("Alt");
    blur();
    assert.deepEqual(root.dataset, {}, "a surface that lost the focus may never see the keyup");

    down("Alt");
    clear();
    assert.deepEqual(root.dataset, {}, "hidden with Alt still marked, the marks would be there when it is shown again");
});

test("only the modifiers a surface asks for are marked", () => {
    const alt = surface({alt: true});
    alt.down("Control");
    assert.deepEqual([alt.root.dataset], [{}], "the workbench has no use for Ctrl: it is left to the page");
    const ctrl = surface({ctrl: true});
    const control = ctrl.down("Control");
    assert.deepEqual([control.prevented, ctrl.root.dataset], [false, {ctrlDown: "true"}], "Ctrl is not kept from the input it is part of");
    const both = surface({alt: true, ctrl: true});
    both.down("Alt");
    both.down("Control");
    assert.deepEqual(both.root.dataset, {altDown: "true", ctrlDown: "true"}, "each on its own, as on the screenshot toolbar");
    both.up("Control");
    assert.deepEqual(both.root.dataset, {altDown: "true"});
    // Another key that comes with Alt still held is nobody's business here.
    both.down("a", {altKey: true});
    assert.deepEqual(both.root.dataset, {altDown: "true"});
});

test("a modifier the host reports as held is marked as if its keydown had been seen; its keyup, a blur, or a key that comes without it clears it", () => {
    // Alt went down in another window (held through Alt+W, which opens the Workbench): the
    // host, which follows the physical key, says it is down as the keyboard changes hands.
    const {root, down, up, blur} = surface({alt: true});
    reportHeldModifiers(root, {alt: true});
    assert.deepEqual(root.dataset, {altDown: "true"});
    down("Alt", {repeat: true});
    assert.deepEqual(root.dataset, {altDown: "true"}, "held on, the key repeats, and the mark stays");
    assert.deepEqual([up("Alt").prevented, root.dataset], [true, {}], "the release is the page's now, and gives Alt back the same way");

    reportHeldModifiers(root, {alt: true});
    blur();
    assert.deepEqual(root.dataset, {}, "a surface that lost the focus may never see the keyup");

    // Released between the host's reading and the page's hearing of it: no keyup comes for
    // it, and the next key event says Alt is not down.
    reportHeldModifiers(root, {alt: true});
    down("a");
    assert.deepEqual(root.dataset, {}, "a key pressed without Alt clears it");
    reportHeldModifiers(root, {alt: true});
    up("a");
    assert.deepEqual(root.dataset, {}, "and so does a key released without it");

    // A key that comes with Alt keeps the mark, and a report of nothing held marks nothing.
    reportHeldModifiers(root, {alt: true});
    down("3", {altKey: true});
    assert.deepEqual(root.dataset, {altDown: "true"});
    up("Alt");
    reportHeldModifiers(root, {alt: false});
    assert.deepEqual(root.dataset, {});

    // Ctrl is reported and kept to the same rule, for the surfaces that mark it.
    const both = surface({alt: true, ctrl: true});
    reportHeldModifiers(both.root, {alt: true, ctrl: true});
    assert.deepEqual(both.root.dataset, {altDown: "true", ctrlDown: "true"});
    both.down("z", {ctrlKey: true});
    assert.deepEqual(both.root.dataset, {ctrlDown: "true"}, "the key says Ctrl is down and Alt is not");
});

test("a key the surface does not act on now is left to whatever has the keyboard: nothing is marked and its default is kept", () => {
    // The workbench steps aside for a field the user is typing in.
    const typing = event => !!event.field;
    const {root, down, up} = surface({alt: true, accept: event => !typing(event)});
    const refused = down("Alt", {field: true});
    assert.deepEqual([refused.prevented, root.dataset], [false, {}],
        "AltGr and the input method's own Alt combinations still work in a field");
    assert.equal(up("Alt").prevented, false, "an unhandled keydown also leaves the release alone");
    // Once nothing has the keyboard, Alt is the surface's again.
    assert.deepEqual([down("Alt").prevented, root.dataset], [true, {altDown: "true"}]);
    // A keyup always clears: a mark is never left on by a key that went another way.
    assert.deepEqual([up("Alt").prevented, root.dataset], [true, {}]);
    down("Alt");
    up("Alt");
    assert.deepEqual(root.dataset, {});
});

test("an IME composition keeps its keys", () => {
    const {root, down} = surface({alt: true, accept: event => !event.isComposing && event.keyCode !== 229});
    down("Alt", {isComposing: true});
    assert.deepEqual(root.dataset, {});
    down("Alt", {keyCode: 229});
    assert.deepEqual(root.dataset, {});
    down("Alt");
    assert.deepEqual(root.dataset, {altDown: "true"});
});
