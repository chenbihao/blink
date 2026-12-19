import assert from "node:assert/strict";
import {test} from "node:test";
import {CELL, gridPlace} from "./layout.js";
import {installPanel} from "./panel-test-support.mjs";

// The drag reads the real view, so it needs the DOM the view loads with.
const panel = installPanel();
const view = await import("./view.js");
const {attachDrag, dropPlaceAt} = await import("./drag.js");
const {tr} = await import("./strings.js");

// Each attachDrag adds its own document listeners, so the file shares one.
const shown = {layout: null, usage: null};
const edits = [];
const feedbacks = [];
// What the panel does when a drag asks it to switch workspace. A test sets it.
const hooks = {switchWorkspace: () => false};
const cancelDrag = attachDrag({
    state: () => ({layout: shown.layout, epoch: 1, recovery: null, usage: shown.usage}),
    commit: edit => edits.push(edit),
    busy: () => false,
    feedback: message => feedbacks.push(message),
    switchWorkspace: id => hooks.switchWorkspace(id),
});
const {grid, workspace} = panel;

const middle = cell => cell * CELL + CELL / 2;
const tileOf = id => {
    const tile = document.createElement("button");
    tile.dataset.object = String(id);
    grid.append(tile);
    return tile;
};
const pointer = (type, target, x, y) =>
    document.fire(type, {button: 0, target, pointerId: 1, clientX: x, clientY: y});
/** The rect drawn where a folder would be made. */
const promised = () => view.previewNodes().find(node => node.classList.contains("qp-folder-preview"));

function show(layout) {
    cancelDrag();
    grid.replaceChildren();
    document.under = null;
    edits.length = 0;
    feedbacks.length = 0;
    shown.layout = layout;
}

test("a drop into an area lands on the row of cells under the pointer, wherever the area stands", () => {
    const origin = {left: 100, top: 200};
    grid.box = {...origin, right: origin.left + 30 * CELL, bottom: origin.top + 20 * CELL};
    try {
        // A grid place carries the workspace it lands in, as Rust reads it.
        const area = {id: 7, title: "Work", display_mode: "expanded", workspace: 1, rect: {x: 2, y: 0, w: 4, h: 3}};
        const layout = {columns: 30, rows: 20, activeWorkspaceId: 1, workspaces: [{id: 1, title: "默认"}],
            groups: [area], cards: []};
        const into = down => dropPlaceAt(layout, origin.left + 2 * CELL + 10, origin.top + down);
        // The heading is drawn inside the first row, so a point on it lands on
        // the first row of cells — and the row below it is that row's own.
        assert.deepEqual(into(5), gridPlace(7, 0, 0, 1));
        assert.deepEqual(into(14 + 10), gridPlace(7, 0, 0, 1));
        assert.deepEqual(into(14 + CELL + 10), gridPlace(7, 0, 1, 1));
        // A loose cell beside it counts its rows from the top of the canvas.
        assert.deepEqual(dropPlaceAt(layout, origin.left + 7 * CELL + 10, origin.top + 2 * CELL + 10),
            gridPlace(null, 7, 2, 1));
    } finally {
        grid.box = workspace.box;
    }
});

test("a heading finds a whole free span, never swaps, and starts external batches at the origin", () => {
    const group = {id: 7, display_mode: "expanded", rect: {x: 0, y: 0, w: 2, h: 2}};
    const card = {id: 8, span: {w: 2, h: 1}, place: gridPlace(null, 3, 0, 2)};
    const occupied = {id: 9, span: card.span, place: gridPlace(7, 0, 0, 2)};
    const layout = {columns: 8, rows: 5, activeWorkspaceId: 2, groups: [group], cards: [card, occupied]};
    const heading = document.createElement("button");
    heading.className = "qp-group-heading";
    document.under = heading;
    try {
        const x = grid.box.left + middle(1), y = grid.box.top + 5;
        assert.deepEqual(dropPlaceAt(layout, x, y, undefined, card), gridPlace(7, 0, 1, 2));
        assert.deepEqual(dropPlaceAt(layout, x, y), gridPlace(7, 0, 0, 2));
        group.rect.h = 1;
        assert.equal(dropPlaceAt(layout, x, y, undefined, card), null);
    } finally {
        document.under = null;
    }
});

test("resting on a card promises a folder with that card only while the pointer is on it", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    const single = (id, x) => ({id, title: `Card ${id}`, span: {w: 1, h: 1}, place: gridPlace(null, x, 0)});
    show({columns: 12, rows: 6, activeWorkspaceId: 1, workspaces: [{id: 1, title: "默认"}],
        groups: [], bindings: {}, sync: {}, cards: [single(1, 0), single(2, 1), single(3, 2)]});
    const dragged = tileOf(3);
    // Carry the third card from its own cell...
    const pickUp = () => {
        pointer("pointerdown", dragged, middle(2), middle(0));
        pointer("pointermove", dragged, middle(2) + 8, middle(0));
    };
    // ...and hold it over a cell for `wait` milliseconds.
    const hold = (cell, wait) => {
        pointer("pointermove", dragged, middle(cell), middle(0));
        t.mock.timers.tick(wait);
    };

    pickUp();
    // On the first card: a small folder, since the second card is in the way of a large one.
    hold(0, 300);
    assert.deepEqual([promised()?.style["--x"], promised()?.style["--w"]], [0, 1]);
    // On to the second card: that promise is off, and a release at once swaps the two.
    hold(1, 0);
    assert.equal(promised(), undefined);
    pointer("pointerup", dragged, middle(1), middle(0));
    assert.deepEqual(edits, [{kind: "move", id: 3, place: gridPlace(null, 1, 0, 1)}]);

    // Resting on the second card as long promises a folder with it instead.
    edits.length = 0;
    pickUp();
    hold(0, 300);
    hold(1, 300);
    assert.deepEqual([promised()?.style["--x"], promised()?.style["--w"]], [1, 2]);
    pointer("pointerup", dragged, middle(1), middle(0));
    assert.deepEqual(edits, [{kind: "create_folder", title: "", mode: "large",
        rect: {x: 1, y: 0, w: 2, h: 2}, members: [2, 3]}]);
    cancelDrag();
});

test("a member dragged out of the flyout and dropped back on its folder goes to the end of its list", () => {
    const folder = {id: 7, title: "Tools", display_mode: "compact", rect: {x: 0, y: 0, w: 1, h: 1}};
    const member = id => ({id, title: `Card ${id}`, span: {w: 1, h: 1}, place: gridPlace(7, id - 1, 0)});
    show({columns: 12, rows: 6, groups: [folder], bindings: {}, sync: {}, cards: [1, 2, 3].map(member)});
    // The folder's own tile on the grid, and a tile of its flyout.
    const frame = document.createElement("section");
    frame.className = "qp-folder";
    frame.dataset.folder = "7";
    frame.append(tileOf(7));
    grid.append(frame);
    const flyTile = document.createElement("button");
    flyTile.dataset.object = "2";
    document.getElementById("popover-body").append(flyTile);
    panel.popover.setAttribute("data-kind", "folder");
    panel.popover.box = {left: 100, top: 100, right: 400, bottom: 400, width: 300, height: 300};

    pointer("pointerdown", flyTile, 150, 150);
    pointer("pointermove", flyTile, 160, 150);
    // Carried out of the flyout, and released on the folder's own tile.
    document.under = frame.firstElementChild;
    pointer("pointermove", flyTile, middle(0), middle(0));
    pointer("pointerup", flyTile, middle(0), middle(0));
    assert.deepEqual(edits, [{kind: "move", id: 2, place: gridPlace(7, 2, 0)}]);
    cancelDrag();
});

test("the fourth preview member reorders by ID, but sorted drops never change manual order", () => {
    const group = {id: 7, title: "Tools", display_mode: "large", workspace: 2, rect: {x: 0, y: 0, w: 2, h: 2}};
    const cards = [1, 2, 3, 4, 5].map(id => ({id, title: String(id), span: {w: 1, h: 1},
        place: gridPlace(7, id - 1, 0, 2)}));
    show({columns: 12, rows: 6, groups: [group], bindings: {}, sync: {}, cards, activeWorkspaceId: 2});
    view.render(shown.layout, false, new Set(), new Set(), null, 2);
    const fourth = view.groupNode(4);
    const drop = (source, dest) => {
        pointer("pointerdown", source, middle(1), middle(1));
        document.under = dest;
        pointer("pointermove", source, middle(0), middle(0));
        pointer("pointerup", source, middle(0), middle(0));
    };
    drop(fourth, view.groupNode(1));
    assert.deepEqual(edits, [{kind: "move", id: 4, place: gridPlace(7, 0, 0, 2)}]);
    shown.usage = {folders: {7: "frequent"}};
    try {
        drop(fourth, view.groupNode(1));
        drop(fourth, grid.querySelector(".qp-group-all"));
        drop(grid.querySelector(".qp-group-all"), view.groupNode(1));
        assert.equal(edits.length, 1);
    } finally {
        shown.usage = null;
    }
});

test("a drag resting on another workspace's tab switches there, and a release on the tab still moves it", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    const workspace = id => ({id, title: `Workspace ${id}`});
    const tab = id => {
        const tab = document.createElement("button");
        tab.className = "qp-workspace-tab";
        tab.dataset.workspaceId = String(id);
        panel.body.append(tab);
        return tab;
    };
    const other = tab(2), own = tab(1);
    hooks.switchWorkspace = id => {
        shown.layout = {...shown.layout, activeWorkspaceId: id};
        return true;
    };
    // A card of the first workspace, shown there.
    const layout = () => ({columns: 12, rows: 6, groups: [], bindings: {}, sync: {}, activeWorkspaceId: 1,
        workspaces: [workspace(1), workspace(2)],
        cards: [{id: 1, title: "Card", span: {w: 1, h: 1}, place: {...gridPlace(null, 0, 0), workspace: 1}}]});
    // The tab bar is above the grid, so a point on a tab is over no cell.
    const onto = over => {
        document.under = over;
        pointer("pointermove", over, middle(3), -20);
    };
    try {
        show(layout());
        let dragged = tileOf(1);
        // Released on the other workspace's tab at once, the card moves there.
        pointer("pointerdown", dragged, middle(0), middle(0));
        onto(other);
        pointer("pointerup", other, middle(3), -20);
        assert.deepEqual(edits, [{kind: "move_card_to_workspace", id: 1, workspace: 2}]);
        assert.deepEqual(feedbacks, []);

        // Held there instead, the panel switches to that workspace. The tab
        // stays where the card is going, and a release on it still moves it.
        dragged = tileOf(1);
        pointer("pointerdown", dragged, middle(0), middle(0));
        onto(other);
        t.mock.timers.tick(400);
        assert.equal(shown.layout.activeWorkspaceId, 2);
        assert.equal(other.hasAttribute("data-drop-target"), true);
        pointer("pointerup", other, middle(3), -20);
        assert.deepEqual(edits, [
            {kind: "move_card_to_workspace", id: 1, workspace: 2},
            {kind: "move_card_to_workspace", id: 1, workspace: 2},
        ]);
        assert.deepEqual(feedbacks, []);

        // Released on the tab of the workspace it came from: it is there
        // already, so nothing changes and nothing is said.
        show(layout());
        dragged = tileOf(1);
        pointer("pointerdown", dragged, middle(0), middle(0));
        onto(own);
        pointer("pointerup", own, middle(3), -20);
        assert.deepEqual([edits, feedbacks], [[], []]);
    } finally {
        hooks.switchWorkspace = () => false;
        other.remove();
        own.remove();
        cancelDrag();
    }
});

test("a drop carried across workspaces lands in the workspace on show, not the first", t => {
    t.mock.timers.enable({apis: ["setTimeout"]});
    const workspace = id => ({id, title: `Workspace ${id}`});
    const tab = id => {
        const tab = document.createElement("button");
        tab.className = "qp-workspace-tab";
        tab.dataset.workspaceId = String(id);
        panel.body.append(tab);
        return tab;
    };
    const other = tab(2), own = tab(1);
    hooks.switchWorkspace = id => {
        shown.layout = {...shown.layout, activeWorkspaceId: id};
        return true;
    };
    // The panel is showing the second workspace; a drag over the first tab
    // switches there after the wait, and a release on the grid lands in it.
    const layout = () => ({columns: 12, rows: 6, groups: [], bindings: {}, sync: {}, activeWorkspaceId: 2,
        workspaces: [workspace(1), workspace(2)],
        cards: [{id: 1, title: "Card", span: {w: 1, h: 1}, place: {...gridPlace(null, 0, 0), workspace: 2}}]});
    const onto = over => {
        document.under = over;
        pointer("pointermove", over, middle(3), -20);
    };
    try {
        show(layout());
        const dragged = tileOf(1);
        pointer("pointerdown", dragged, middle(0), middle(0));
        // Dwelling on the first workspace's tab brings that workspace on show.
        onto(own);
        t.mock.timers.tick(400);
        assert.equal(shown.layout.activeWorkspaceId, 1);
        // A release on the grid of the workspace now shown carries that one.
        document.under = null;
        pointer("pointermove", dragged, middle(1), middle(0));
        pointer("pointerup", dragged, middle(1), middle(0));
        assert.deepEqual(edits, [{kind: "move", id: 1, place: gridPlace(null, 1, 0, 1)}]);
        assert.deepEqual(feedbacks, []);
    } finally {
        hooks.switchWorkspace = () => false;
        other.remove();
        cancelDrag();
    }
});
