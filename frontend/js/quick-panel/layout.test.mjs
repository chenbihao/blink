import assert from "node:assert/strict";
import {test} from "node:test";
import {
    activeWorkspace, areaPlace, canvasSize, CELL, dissolvePlan, dockPlace, dropOutcome, expandPlan, folderPlace,
    folderSlot, gridPlace, groupHead, members, modeCandidate, shownMembers, SINGLE, stackCandidate, stream,
    validGroup, workspaceView,
} from "./layout.js";

const layout = {columns: 24, rows: 16, groups: [], cards: []};
const narrow = {w: 9, h: 4};

test("an empty canvas shrinks with the viewport even after saved expansions", () => {
    const withDock = {...layout, cards: [{place: dockPlace(0), span: {w: 2, h: 2}}]};
    assert.deepEqual(canvasSize(withDock, narrow, {}), {columns: 9, rows: 4});
    assert.deepEqual(canvasSize(withDock, {w: 14, h: 8}, {}), {columns: 14, rows: 8});
});

test("offscreen cards and groups remain reachable at their occupied extents", () => {
    const occupied = {
        ...layout,
        groups: [{id: 1, rect: {x: 4, y: 6, w: 2, h: 3}}],
        cards: [{place: gridPlace(null, 11, 1), span: {w: 2, h: 1}}],
    };
    assert.deepEqual(canvasSize(occupied, narrow, {}), {columns: 13, rows: 9});
    assert.deepEqual(canvasSize(layout, narrow, {}), {columns: 9, rows: 4});
});

test("manual expansion affects only the placement preview", () => {
    assert.deepEqual(canvasSize(layout, narrow, {rows: 10}), {columns: 9, rows: 10});
    assert.deepEqual(canvasSize(layout, narrow, {}), {columns: 9, rows: 4});
});

test("dissolving only asks for positions when a member has nowhere to go", () => {
    const grouped = {
        ...layout,
        groups: [{id: 1, title: "Work", rect: {x: 0, y: 0, w: 3, h: 3}}],
        cards: [
            {id: 1, title: "A", span: {w: 1, h: 1}, place: gridPlace(1, 0, 0)},
            {id: 2, title: "B", span: {w: 1, h: 1}, place: gridPlace(1, 1, 0)},
            {id: 3, title: "C", span: {w: 1, h: 1}, place: gridPlace(null, 5, 5)},
        ],
    };
    const free = dissolvePlan(grouped, grouped.groups[0]);
    assert.equal(free.valid, true);
    assert.deepEqual(free.outside.map(card => card.id), [3]);
    // Members keep the cells they occupied inside the group.
    assert.deepEqual(free.placements, {1: gridPlace(null, 0, 1), 2: gridPlace(null, 1, 1)});

    // In a consistent layout every member's cell is free once the frame is
    // gone. The fallback only matters for a layout that is already overlapped.
    const jammed = {
        columns: 2, rows: 2,
        groups: [{id: 1, title: "Work", rect: {x: 0, y: 0, w: 2, h: 2}}],
        cards: [
            {id: 1, title: "A", span: {w: 2, h: 1}, place: gridPlace(1, 0, 0)},
            {id: 2, title: "B", span: {w: 1, h: 1}, place: gridPlace(1, 0, 0)},
            {id: 3, title: "C", span: {w: 1, h: 1}, place: gridPlace(null, 0, 0)},
            {id: 4, title: "D", span: {w: 1, h: 1}, place: gridPlace(null, 1, 0)},
        ],
    };
    const stuck = dissolvePlan(jammed, jammed.groups[0]);
    assert.equal(stuck.valid, false);
    // The larger member claims the only row; the other falls back to its own cell.
    assert.deepEqual(stuck.placements, {1: gridPlace(null, 0, 1), 2: gridPlace(null, 0, 1)});
});

test("only a drop that needs a decision comes back as anything but direct", () => {
    const row = (status, place = null) => ({status, place});
    assert.deepEqual(dropOutcome({rows: [row("ready", gridPlace(null, 0, 0))]}), {kind: "direct"});
    assert.deepEqual(dropOutcome({rows: [row("ready", {}), row("ready", {})]}), {kind: "direct"});
    for (const plan of [
        {rows: [row("ready", {}), row("duplicate", {})]},
        {rows: [row("ready", {})], omitted: 3},
        {rows: [row("ready", {})], suggestPaste: true},
        {rows: [row("duplicate", {}), row("invalid_target")]},
        {rows: [row("duplicate", {}), row("duplicate", null)]},
    ]) {
        assert.deepEqual(dropOutcome(plan).kind, "choose", JSON.stringify(plan));
    }
    assert.deepEqual(dropOutcome({rows: [row("duplicate", {})]}), {kind: "existing"});
    assert.deepEqual(dropOutcome({rows: [row("duplicate", {}), row("duplicate", {})]}), {kind: "existing"});
    assert.deepEqual(dropOutcome({rows: [row("invalid_target")]}), {kind: "rejected", status: "invalid_target"});
    assert.deepEqual(dropOutcome({rows: [row("no_space")]}), {kind: "rejected", status: "no_space"});
    assert.deepEqual(dropOutcome({rows: [row("duplicate")]}), {kind: "rejected", status: "duplicate"});
    assert.deepEqual(dropOutcome({rows: []}), {kind: "rejected", status: "invalid_target"});
});

const at = (id, group, x, y, span = {w: 1, h: 1}) => ({id, title: `Card ${id}`, span, place: gridPlace(group, x, y)});

test("a folder shows its members by position, by use, or as they were laid out", () => {
    const area = {title: "Area", id: 1, rect: {x: 0, y: 0, w: 3, h: 3}, display_mode: "expanded"};
    // An area reads row by row.
    assert.deepEqual(members({groups: [area], cards: [at(1, 1, 2, 0), at(2, 1, 0, 1), at(3, 1, 0, 0)]}, area).map(card => card.id),
        [3, 1, 2]);

    const folder = {title: "Tools", id: 1, rect: {x: 0, y: 0, w: 2, h: 2}, display_mode: "large"};
    const cards = [at(1, 1, 2, 0), at(2, 1, 0, 0), at(3, 1, 1, 0)];
    const layout = {columns: 12, rows: 8, groups: [folder], cards};
    assert.deepEqual(members(layout, folder).map(card => card.id), [2, 3, 1]);
    // By hand, the counts change nothing.
    const counts = {cards: {1: {hit_count: 5}, 2: {hit_count: 5}, 3: {hit_count: 9}}, folders: {1: "manual"}};
    assert.deepEqual(shownMembers(layout, folder, counts).map(card => card.id), [2, 3, 1]);
    // By use: the most used first, and equal counts keep the manual order.
    const byUse = shownMembers(layout, folder, {...counts, folders: {1: "frequent"}});
    assert.deepEqual(byUse.map(card => card.id), [3, 2, 1]);
    // Sorting is a way of showing them. What is stored stays as it was.
    assert.deepEqual(layout.cards, cards);
    assert.deepEqual(shownMembers(layout, folder, null).map(card => card.id), [2, 3, 1]);

    // A card joins a folder at the end of its list, and a member dropped back on
    // its own folder moves to the end.
    assert.deepEqual(folderPlace(layout, folder), gridPlace(1, 3, 0));
    assert.deepEqual(folderPlace(layout, folder, cards[2]), gridPlace(1, 2, 0));
});

test("a member released on its own folder goes to the end of its list, and on a tile to that tile", () => {
    const folder = {title: "Tools", id: 7, rect: {x: 0, y: 0, w: 1, h: 1}, display_mode: "compact"};
    const cards = [at(1, 7, 0, 0), at(2, 7, 1, 0), at(3, 7, 2, 0)];
    const layout = {columns: 12, rows: 8, groups: [folder], cards};
    // A tile of the flyout, by the position it shows.
    assert.deepEqual(folderSlot(layout, folder, cards[0], {index: "2"}), gridPlace(7, 2, 0));
    // A tile on the grid, by the card it shows.
    assert.deepEqual(folderSlot(layout, folder, cards[0], {object: "3"}), gridPlace(7, 2, 0));
    // The folder's own tile or name shows no member: the end of the list.
    assert.deepEqual(folderSlot(layout, folder, cards[0], {object: "7"}), gridPlace(7, 2, 0));
    assert.deepEqual(folderSlot(layout, folder, cards[0], {}), gridPlace(7, 2, 0));
    // Sorted by use, the list is not the user's to arrange.
    const byUse = {cards: {}, folders: {7: "frequent"}};
    assert.deepEqual(folderSlot(layout, folder, cards[0], {index: "2"}, byUse), gridPlace(7, 0, 0));
    assert.deepEqual(folderSlot(layout, folder, cards[0], {}, byUse), gridPlace(7, 0, 0));
});

test("a point over an area lands on the row of cells under it, wherever the area stands", () => {
    // `y` is the point's distance from the top of the grid.
    const under = (rect, row) => rect.y * CELL + groupHead + row * CELL + 10;
    for (const top of [0, 1, 2, 5]) {
        const area = {title: "Work", id: 7, rect: {x: 2, y: top, w: 4, h: 3}, display_mode: "expanded"};
        for (const row of [0, 1]) {
            assert.deepEqual(areaPlace(area, 3, top + 1 + row, under(area.rect, row)), gridPlace(7, 1, row));
        }
        // On the heading strip, above its cells: the first row.
        assert.deepEqual(areaPlace(area, 3, top, top * CELL + 5), gridPlace(7, 1, 0));
    }
    // The grab point keeps its place in the card: here the second row of a 1×2 card.
    const area = {title: "Work", id: 7, rect: {x: 2, y: 3, w: 4, h: 3}, display_mode: "expanded"};
    assert.deepEqual(areaPlace(area, 3, 5, under(area.rect, 1), {x: 0, y: 1}), gridPlace(7, 1, 0));
    // Loose cells count rows from the top of the canvas.
    assert.deepEqual(areaPlace(null, 4, 6, 6 * CELL + 20, {x: 1, y: 2}), gridPlace(null, 3, 4));
});

test("stacking keeps the target where it is and takes whatever size fits", () => {
    const free = {columns: 8, rows: 6, groups: [], cards: [at(1, null, 2, 2), at(2, null, 4, 2)]};
    // The target keeps its cell and leads; the dragged card takes the next tile.
    assert.deepEqual(stackCandidate(free, free.cards[0], free.cards[1]),
        {mode: "large", rect: {x: 4, y: 2, w: 2, h: 2}, members: [2, 1]});
    // Nothing to stack onto, or onto itself.
    assert.equal(stackCandidate(free, free.cards[0], null), null);
    assert.equal(stackCandidate(free, free.cards[0], free.cards[0]), null);

    // The target sits at the right edge: the folder grows to its left and the
    // target keeps its cell as the second tile.
    const edge = {columns: 4, rows: 4, groups: [], cards: [at(1, null, 0, 0), at(2, null, 3, 0)]};
    assert.deepEqual(stackCandidate(edge, edge.cards[0], edge.cards[1]),
        {mode: "large", rect: {x: 2, y: 0, w: 2, h: 2}, members: [1, 2]});

    // Blocked on every side: a small folder on the target's own cell.
    const boxed = {columns: 8, rows: 6, groups: [], cards: [
        at(1, null, 0, 0), at(2, null, 4, 2), at(3, null, 5, 2), at(4, null, 3, 2), at(5, null, 4, 3),
    ]};
    assert.deepEqual(stackCandidate(boxed, boxed.cards[0], boxed.cards[1]),
        {mode: "compact", rect: {x: 4, y: 2, w: 1, h: 1}, members: [2, 1]});
});

test("laying members out fills row by row and skips only what does not fit", () => {
    const place = (x, y) => ({x, y});
    assert.deepEqual(stream([SINGLE, SINGLE, SINGLE, SINGLE, SINGLE], 2), [place(0, 0), place(1, 0), place(0, 1), place(1, 1), place(0, 2)]);
    // The wide one skips the column that has only one cell free.
    assert.deepEqual(stream([SINGLE, {w: 2, h: 1}, SINGLE], 3), [place(0, 0), place(1, 0), place(0, 1)]);
    assert.deepEqual(stream([{w: 2, h: 2}], 2, 1), [null]);
    assert.deepEqual(stream([{w: 2, h: 1}], 1), [null]);

    const folder = {title: "Tools", id: 1, rect: {x: 0, y: 0, w: 2, h: 2}, display_mode: "large"};
    const layout = {columns: 12, rows: 8, groups: [folder], cards: [at(1, 1, 0, 0), at(2, 1, 1, 0), at(3, 1, 2, 0)]};
    assert.deepEqual(expandPlan(layout, folder, {x: 0, y: 0, w: 2, h: 2}), {valid: false, placements: {1: {x: 0, y: 0}, 2: {x: 1, y: 0}, 3: null}});
    assert.deepEqual(expandPlan(layout, folder, {x: 0, y: 0, w: 2, h: 3}),
        {valid: true, placements: {1: {x: 0, y: 0}, 2: {x: 1, y: 0}, 3: {x: 0, y: 1}}});
});

test("switching a group's mode finds a rect where it stands, or further away, or gives up", () => {
    const compact = {title: "Tools", id: 1, rect: {x: 0, y: 0, w: 1, h: 1}, display_mode: "compact"};
    const viewport = {x: 0, y: 0, w: 12, h: 8};
    const open = {columns: 12, rows: 8, groups: [compact], cards: [at(1, 1, 0, 0)]};
    assert.deepEqual(modeCandidate(open, compact, "large", viewport), {x: 0, y: 0, w: 2, h: 2});
    // A neighbour blocks the 2×2 where the folder stands: the first free spot, reading row by row.
    const boxed = {...open, cards: [...open.cards, at(2, null, 1, 0), at(3, null, 0, 1)]};
    assert.deepEqual(modeCandidate(boxed, compact, "large", viewport), {x: 2, y: 0, w: 2, h: 2});
    // Nothing fits anywhere.
    assert.equal(modeCandidate({columns: 1, rows: 1, groups: [compact], cards: open.cards}, compact, "large", {x: 0, y: 0, w: 1, h: 1}), null);

    // An area starts near square and takes the rows its members need.
    const five = {...open, cards: [1, 2, 3, 4, 5].map(id => at(id, 1, id - 1, 0))};
    assert.deepEqual(modeCandidate(five, {...compact, display_mode: "large"}, "expanded", viewport), {x: 0, y: 0, w: 3, h: 3});
    assert.deepEqual(modeCandidate(open, compact, "expanded", viewport), {x: 0, y: 0, w: 1, h: 2});
});

test("workspaceView filters grid cards and groups by workspace while keeping global Dock", () => {
    const full = {
        columns: 12, rows: 6,
        workspaces: [
            {id: 1, title: "默认", columns: 12, rows: 6},
            {id: 2, title: "工作", columns: 14, rows: 8},
        ],
        groups: [
            {id: 10, workspace: 1, title: "G1", rect: {x: 0, y: 0, w: 2, h: 2}},
            {id: 11, workspace: 2, title: "G2", rect: {x: 0, y: 0, w: 2, h: 2}},
        ],
        cards: [
            {id: 1, span: {w: 1, h: 1}, place: gridPlace(null, 0, 0, 1)},
            {id: 2, span: {w: 1, h: 1}, place: gridPlace(null, 0, 0, 2)},
            {id: 3, span: {w: 1, h: 1}, place: dockPlace(0)},
        ],
    };
    const ws2 = workspaceView(full, 2);
    assert.equal(ws2.activeWorkspaceId, 2);
    assert.equal(ws2.columns, 14);
    assert.deepEqual(ws2.groups.map(g => g.id), [11]);
    assert.deepEqual(ws2.cards.map(c => c.id), [2, 3]);
    assert.equal(activeWorkspace(full, 999).id, 1);
});

test("a folder is exactly as large as its mode and its members move with it", () => {
    const layout = {columns: 12, rows: 8, groups: [], cards: []};
    assert.equal(validGroup(layout, {x: 0, y: 0, w: 1, h: 1}, null, "compact"), true);
    assert.equal(validGroup(layout, {x: 0, y: 0, w: 2, h: 2}, null, "compact"), false);
    assert.equal(validGroup(layout, {x: 0, y: 0, w: 2, h: 2}, null, "large"), true);
    assert.equal(validGroup(layout, {x: 0, y: 0, w: 3, h: 2}, null, "large"), false);
    // An area needs a heading row and a body row.
    assert.equal(validGroup(layout, {x: 0, y: 0, w: 1, h: 1}, null), false);
    assert.equal(validGroup(layout, {x: 0, y: 0, w: 1, h: 2}, null), true);
    const area = {title: "Area", id: 1, rect: {x: 0, y: 0, w: 2, h: 3}, display_mode: "expanded"};
    const wide = {columns: 12, rows: 8, groups: [area], cards: [at(1, 1, 0, 0, {w: 2, h: 2})]};
    // Narrowing the area would cut its wide member. Folding it takes the member along.
    assert.equal(validGroup(wide, {x: 0, y: 0, w: 1, h: 3}, 1), false);
    assert.equal(validGroup(wide, {x: 0, y: 0, w: 1, h: 1}, 1, "compact"), true);

    // A folder's members are a list: however many there are, they never keep it from moving.
    const folder = {title: "Tools", id: 2, rect: {x: 4, y: 0, w: 2, h: 2}, display_mode: "large"};
    const full = {columns: 12, rows: 8, groups: [folder], cards: [
        ...Array.from({length: 6}, (_, index) => at(index + 1, 2, index, 0)),
        at(9, null, 6, 0), {id: 10, title: "Dock", span: SINGLE, place: dockPlace(0)},
    ]};
    assert.equal(validGroup(full, {x: 6, y: 2, w: 2, h: 2}, 2, "large"), true);
    assert.equal(validGroup(full, {x: 6, y: 0, w: 2, h: 2}, 2, "large"), false);
    assert.equal(validGroup(full, {x: 4, y: 0, w: 1, h: 1}, 2, "compact"), true);
});

test("dissolving a folder streams its members out from where it stood", () => {
    const folder = {title: "Tools", id: 1, rect: {x: 2, y: 1, w: 2, h: 2}, display_mode: "large"};
    const layout = {columns: 6, rows: 8, groups: [folder], cards: [
        at(1, 1, 0, 0), at(2, 1, 1, 0), at(3, 1, 2, 0, {w: 2, h: 1}),
        at(4, null, 4, 1), at(5, null, 0, 1), at(6, null, 1, 1),
    ]};
    const plan = dissolvePlan(layout, folder);
    assert.equal(plan.valid, true);
    assert.deepEqual(plan.members.map(card => card.id), [1, 2, 3]);
    // No room left to the right of the wide one on that row, so it drops to the
    // row below at the folder's column rather than jumping to the free cells at the far left.
    assert.deepEqual(plan.placements, {1: gridPlace(null, 2, 1), 2: gridPlace(null, 3, 1), 3: gridPlace(null, 2, 2)});
    assert.deepEqual(plan.outside.map(card => card.id), [4, 5, 6]);
});
