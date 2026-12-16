import assert from "node:assert/strict";
import {test} from "node:test";
import {installPanel} from "./panel-test-support.mjs";

// What is said at the foot of the Quick Panel, and for how long (0.31.6): a
// confirmation, a failure and an offer each keep their own time, the clock
// stops while the pointer or the keyboard is in the notice, and the keyboard
// finds its way back when the notice changes under it.

installPanel();
const {feedback, recovery} = await import("./view.js");

const byId = id => document.getElementById(id);
const notice = () => ({text: byId("status").textContent, shown: !byId("feedback").hidden, error: byId("feedback").hasAttribute("data-error"),
    buttons: byId("status-actions").children.map(node => node.getAttribute("aria-label")), closable: !byId("dismiss-status").hidden});
const element = byId("feedback");
// On the page both start out hidden.
element.hidden = true;
byId("recovery").hidden = true;
/** A card of the grid for the keyboard to come from and go back to. */
function card(id) {
    const node = document.createElement("button");
    node.dataset.object = String(id);
    byId("grid").append(node);
    return node;
}

test("a confirmation goes by itself in 2.5 s, a failure in 3.5 s, and an offer with something to click in 6 s", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    feedback("已复制图片");
    assert.deepEqual(notice(), {text: "已复制图片", shown: true, error: false, buttons: [], closable: false},
        "a confirmation has no close button: it is on its way out anyway");
    t.mock.timers.tick(2499);
    assert.equal(notice().shown, true);
    element.emit("pointerenter");
    t.mock.timers.tick(1);
    assert.equal(notice().shown, false, "a confirmation expires after 2.5 s even under the pointer");

    feedback("复制失败，请重试。", [], true);
    assert.deepEqual([notice().shown, notice().closable], [true, true], "a failure keeps a close button");
    t.mock.timers.tick(3499);
    assert.equal(notice().shown, true);
    t.mock.timers.tick(1);
    assert.equal(notice().shown, false, "a failure: 3.5 s");

    let undones = 0;
    feedback("已移除快捷方式", [["撤销", () => undones++]]);
    assert.deepEqual(notice().buttons, ["撤销"]);
    t.mock.timers.tick(5999);
    assert.equal(notice().shown, true);
    t.mock.timers.tick(1);
    assert.equal(notice().shown, false, "an offer: 6 s");
});

test("pointing at a notice or tabbing into it stops its clock, and what it offers can still be taken; leaving starts the clock over", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    let undones = 0;
    feedback("已移除快捷方式", [["撤销", () => undones++]]);
    t.mock.timers.tick(5000);
    element.emit("pointerenter");
    // However long it is read, it stays.
    t.mock.timers.tick(60_000);
    assert.equal(notice().shown, true, "the pointer in the notice stops its clock");
    byId("status-actions").firstElementChild.emit("click");
    assert.equal(undones, 1, "and its offer can still be taken");
    element.emit("pointerleave");
    t.mock.timers.tick(5999);
    assert.equal(notice().shown, true, "once the pointer leaves, the clock starts over");
    t.mock.timers.tick(1);
    assert.equal(notice().shown, false);

    // The keyboard: into the notice's close button, and out of it.
    const elsewhere = card(7);
    feedback("读取失败", [], true);
    t.mock.timers.tick(3000);
    byId("dismiss-status").focus();
    assert.equal(element.contains(document.activeElement), true);
    t.mock.timers.tick(60_000);
    assert.equal(notice().shown, true, "the keyboard in the notice stops its clock");
    elsewhere.focus();
    t.mock.timers.tick(3499);
    assert.equal(notice().shown, true);
    t.mock.timers.tick(1);
    assert.equal(notice().shown, false);
});

test("a notice that replaces another inherits a stopped clock: the pointer or the keyboard still on it keeps it from counting", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    feedback("已移除快捷方式", [["撤销", () => {}]]);
    element.emit("pointerenter");
    feedback("已放到 Dock", [["撤销", () => {}]]);
    t.mock.timers.tick(60_000);
    assert.equal(notice().text, "已放到 Dock");
    assert.equal(notice().shown, true, "the pointer is still on the notice: its clock has not started");
    element.emit("pointerleave");
    t.mock.timers.tick(5999);
    assert.equal(notice().shown, true);
    t.mock.timers.tick(1);
    assert.equal(notice().shown, false, "and starts when the pointer leaves");

    // The keyboard, on the close button a failure keeps: the same.
    card(7).focus();
    feedback("读取失败", [], true);
    byId("dismiss-status").focus();
    feedback("保存失败", [], true);
    t.mock.timers.tick(60_000);
    assert.deepEqual([notice().text, notice().shown], ["保存失败", true]);
    feedback("");
    assert.equal(document.activeElement.dataset.object, "7", "cleared under it, the keyboard goes back");
    t.mock.timers.tick(60_000);
    // Gone from under the pointer too: the next notice keeps its whole time.
    feedback("已复制图片");
    t.mock.timers.tick(2499);
    assert.equal(notice().shown, true);
    t.mock.timers.tick(1);
    assert.equal(notice().shown, false);
});

test("a notice replaces the one before it and starts its own time; one cleared clears its clock too", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    feedback("第一条");
    t.mock.timers.tick(2000);
    feedback("第二条");
    // The first one's time would be up now: the one on show is not touched.
    t.mock.timers.tick(500);
    assert.deepEqual([notice().text, notice().shown], ["第二条", true]);
    t.mock.timers.tick(1999);
    assert.equal(notice().shown, true, "the second notice keeps its whole 2.5 s");
    t.mock.timers.tick(1);
    assert.equal(notice().shown, false);

    // Cleared, as when the panel hides: nothing is left to fire later.
    feedback("第三条");
    feedback("");
    t.mock.timers.tick(60_000);
    assert.deepEqual([notice().shown, notice().text], [false, ""]);
});

test("when the notice changes, is cleared or is acted on under the keyboard, the keyboard goes back to where it came from", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    const origin = card(8);
    origin.focus();
    feedback("已移除快捷方式", [["撤销", () => {}]]);
    byId("status-actions").firstElementChild.focus();
    // Replaced under the button the keyboard was on.
    feedback("已放到 Dock");
    assert.equal(document.activeElement, origin, "the keyboard goes back to the card it came from");

    // Acted on: the button is gone with what it did.
    feedback("已移除快捷方式", [["撤销", () => feedback("已撤销：移除快捷方式")]]);
    byId("status-actions").firstElementChild.focus();
    byId("status-actions").firstElementChild.emit("click");
    assert.deepEqual([document.activeElement, notice().text], [origin, "已撤销：移除快捷方式"]);

    // Cleared from its own close button.
    feedback("保存布局失败", [], true);
    byId("dismiss-status").focus();
    feedback("");
    assert.equal(document.activeElement, origin);

    // Where it came from is gone: the layout's own way in takes it — what comes first on the board.
    const first = card(9);
    first.tabIndex = 0;
    origin.remove();
    feedback("已移除快捷方式", [["撤销", () => {}]]);
    byId("status-actions").firstElementChild.focus();
    feedback("");
    assert.equal(document.activeElement, first);
});

test("why the layout cannot be worked on stays above it with the way back, and does not go by itself", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    const banner = byId("recovery"), restore = byId("recovery-restore");
    assert.equal(banner.hidden, true);
    let restorations = 0;
    // Drawn twice, as it is each time the panel is read: one handler, not one more.
    recovery({message: "布局读取失败。", action: ["恢复备份", () => restorations++]});
    recovery({message: "布局读取失败。", action: ["恢复备份", () => restorations += 10]});
    assert.deepEqual([banner.hidden, byId("recovery-message").textContent, restore.hidden, restore.getAttribute("aria-label")],
        [false, "布局读取失败。", false, "恢复备份"]);
    t.mock.timers.tick(60_000);
    assert.equal(banner.hidden, false, "it is a state to act on, not a notice that goes by itself");
    restore.emit("click");
    assert.equal(restorations, 10, "only the handler drawn last is on it");

    // Nothing to do here but restart or upgrade. No board is on show and none can be read: with
    // nothing to land on, the keyboard goes to what the toolbar still can.
    byId("grid").replaceChildren();
    restore.focus();
    recovery({message: "此布局需要更新版本的 Blink。", action: null});
    assert.deepEqual([banner.hidden, byId("recovery-message").textContent, restore.hidden], [false, "此布局需要更新版本的 Blink。", true]);
    assert.equal(document.activeElement, byId("options-button"));
    recovery(null);
    assert.equal(banner.hidden, true, "read again and well: the strip goes");
});
