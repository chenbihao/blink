import assert from "node:assert/strict";
import {test} from "node:test";
import {installPanel} from "./panel-test-support.mjs";

const panel = installPanel();
const view = await import("./view.js");
const {createGroup, createRect, expandCandidate, expandGroup, foldGroup} = await import("./groups.js");
const {createDialogs} = await import("./dialogs.js");
const {cancelEdit, isEditing} = await import("./inline-edit.js");
const {closePopover, isPopoverOpen} = await import("./popover.js");
const {groupName, placeLabel} = await import("./labels.js");
const {expandPlan, planExpand} = await import("./layout.js");
const {tr} = await import("./strings.js");

const shown = {layout: null, locked: false};
const edits = [];
let groupId = null;
const highlighted = [];
const state = () => ({
    layout: shown.layout,
    epoch: 1,
    recovery: null,
    usage: null,
    activeWorkspaceId: 1,
    groupId,
    highlight: ids => highlighted.push(ids),
});
const commit = async edit => {
    edits.push(edit);
    return true;
};

const group = (id, title, rect, mode = "expanded", extra = {}) => ({
    id, workspace: 1, title, rect, display_mode: mode, ...extra,
});
const card = (id, x, y, span = {w: 1, h: 1}, owner = null) => ({
    id, title: `Card ${id}`, span, place: {kind: "grid", workspace: 1, group: owner, x, y},
});

function show(layout, locked = false) {
    edits.length = 0;
    highlighted.length = 0;
    shown.layout = layout;
    shown.locked = locked;
    const full = {...layout, bindings: {}, sync: {}};
    view.render(full, locked, new Set(), new Set(), null, 1, true);
}

test("a new group is a 2×2 in view, falls back by Manhattan distance, and previews offscreen", async () => {
    const layout = {columns: 12, rows: 6, workspaces: [{id: 1, title: "默认", columns: 12, rows: 6}], groups: [], cards: []};
    show(layout);
    const vp = {x: 0, y: 0, w: 8, h: 6};
    // Toolbar / keyboard: first whole 2×2 in view, row by row.
    assert.deepEqual(createRect(layout, null, vp), {x: 0, y: 0, w: 2, h: 2});
    // Right-click: exact cell as top-left when fully in view.
    assert.deepEqual(createRect(layout, {x: 5, y: 3}, vp), {x: 5, y: 3, w: 2, h: 2});
    // Occupied 2×2 at (2,2)..(3,3): (1,2) overlaps col 2; both (2,0) and (0,2) are
    // Manhattan distance 2 from (2,2), so row-first tie-breaking picks (2,0).
    const blocked = {...layout, cards: [card(1, 2, 2), card(2, 3, 2), card(3, 2, 3), card(4, 3, 3)]};
    assert.deepEqual(createRect(blocked, {x: 2, y: 2}, vp), {x: 2, y: 0, w: 2, h: 2});
    // Right-click at (1,2) picks (0,2) (distance 1, overlapping nothing).
    assert.deepEqual(createRect(blocked, {x: 1, y: 2}, vp), {x: 0, y: 2, w: 2, h: 2});
    // Right-click near bottom-right of viewport: (5,4) overlaps (6,4); both (6,2) and
    // (4,4) are Manhattan distance 4 from (7,5), so row-first picks (6,2).
    const edgeBlocked = {...layout, cards: [card(1, 6, 4), card(2, 7, 4), card(3, 6, 5), card(4, 7, 5)]};
    assert.deepEqual(createRect(edgeBlocked, {x: 7, y: 5}, vp), {x: 6, y: 2, w: 2, h: 2});
    // Right-click at bottom-right corner of an empty viewport clamps inside the viewport (6,4) instead of spilling out.
    assert.deepEqual(createRect(layout, {x: 7, y: 5}, vp), {x: 6, y: 4, w: 2, h: 2});

    // Locked board refuses creation.
    show({...layout, locked: true}, true);
    assert.equal(await createGroup({state, commit, at: {x: 0, y: 0}}), false);
    assert.equal(edits.length, 0);

    // Viewport full, but workspace has space outside viewport: previews and offers "Create here".
    const fullVp = {
        columns: 12, rows: 8, workspaces: [{id: 1, title: "默认", columns: 12, rows: 8}],
        groups: [group(1, "Full", {x: 0, y: 0, w: 8, h: 6})],
        cards: [],
    };
    view.workspace.scrollLeft = 0;
    view.workspace.scrollTop = 0;
    view.workspace.clientWidth = 8 * 64;
    view.workspace.clientHeight = 6 * 64;
    show(fullVp);
    assert.equal(await createGroup({state, commit}), false);
    assert.equal(isPopoverOpen(), true);
    assert.equal(edits.length, 0);
    // Confirming "Create here" commits the off-viewport spot.
    document.getElementById("popover-actions").querySelector(".qp-primary").emit("click");
    document.getElementById("popover-form").emit("submit");
    await Promise.resolve();
    await Promise.resolve();
    assert.deepEqual(edits, [{kind: "create_group", workspace: 1, title: "", rect: {x: 8, y: 0, w: 2, h: 2}}]);
    closePopover();

    // Entire 12-column workspace filled up to row 6: offers extending down by 2 rows.
    const fullBoard = {
        columns: 12, rows: 6, workspaces: [{id: 1, title: "默认", columns: 12, rows: 6}],
        groups: [group(1, "All", {x: 0, y: 0, w: 12, h: 6})],
        cards: [],
    };
    show(fullBoard);
    assert.equal(await createGroup({state, commit}), false);
    assert.equal(isPopoverOpen(), true);
    document.getElementById("popover-actions").querySelector(".qp-primary").emit("click");
    document.getElementById("popover-form").emit("submit");
    await Promise.resolve();
    await Promise.resolve();
    assert.deepEqual(edits, [{kind: "create_group", workspace: 1, title: "", rect: {x: 0, y: 6, w: 2, h: 2}}]);
    // A partial last row needs only one new row, even with a loose card in column 0.
    show({...fullBoard, groups: [group(1, "Full", {x: 0, y: 0, w: 12, h: 5})], cards: [card(2, 0, 5)]});
    assert.equal(await createGroup({state, commit}), false);
    document.getElementById("popover-actions").querySelector(".qp-primary").emit("click");
    document.getElementById("popover-form").emit("submit");
    await Promise.resolve();
    await Promise.resolve();
    assert.deepEqual(edits, [{kind: "create_group", workspace: 1, title: "", rect: {x: 1, y: 5, w: 2, h: 2}}]);
    view.workspace.clientWidth = 0;
    view.workspace.clientHeight = 0;
    closePopover();
});

test("expanding at the origin ignores relative member coordinates but respects loose cards and edges", async () => {
    const folder = group(1, "", {x: 0, y: 0, w: 1, h: 1}, "compact",
        {last_expanded: {w: 2, h: 2, cells: {3: [0, 0]}}});
    const layout = {columns: 8, rows: 6, groups: [folder, group(2, "", {x: 3, y: 0, w: 2, h: 2})],
        cards: [card(3, 0, 0, undefined, 1), card(4, 1, 0, undefined, 2)]};
    show(layout);
    assert.equal(await expandGroup({state, commit, group: folder}), true);
    assert.deepEqual(edits, [{kind: "expand_group", id: 1, rect: {x: 0, y: 0, w: 2, h: 2}}]);
    for (const blocked of [
        {...layout, cards: [...layout.cards, card(5, 1, 0)]},
        {...layout, groups: [{...folder, rect: {...folder.rect, x: 7}}, layout.groups[1]]},
    ]) {
        show(blocked);
        assert.equal(await expandGroup({state, commit, group: blocked.groups[0]}), false);
        assert.equal(isPopoverOpen(), true);
        assert.equal(edits.length, 0);
        closePopover();
    }
});

test("folding remembers size and relative cells, expanding preserves holes and follows moved origin", async () => {
    // 3×3 area with holes and wide cards: (0,0) 2×1, (2,0) 1×1, (1,1) 2×2.
    const expandedArea = group(1, "Work", {x: 2, y: 1, w: 3, h: 3}, "expanded");
    const members = [
        card(1, 0, 0, {w: 2, h: 1}, 1),
        card(2, 2, 0, {w: 1, h: 1}, 1),
        card(3, 1, 1, {w: 2, h: 2}, 1),
    ];
    const layout = {columns: 12, rows: 8, groups: [expandedArea], cards: members};
    show(layout);
    assert.equal(await foldGroup({state, commit, group: expandedArea}), true);
    assert.deepEqual(edits, [{kind: "fold_group", id: 1}]);

    const memory = {w: 3, h: 3, cells: {1: [0, 0], 2: [2, 0], 3: [1, 1]}};
    const compact = group(1, "Work", {x: 2, y: 1, w: 1, h: 1}, "compact", {last_expanded: memory});
    const foldedMembers = [
        card(1, 0, 0, {w: 2, h: 1}, 1),
        card(2, 1, 0, {w: 1, h: 1}, 1),
        card(3, 2, 0, {w: 2, h: 2}, 1),
    ];
    const folded = {columns: 12, rows: 8, groups: [compact], cards: foldedMembers};
    // Expanding in place restores 3×3 with every hole intact.
    assert.deepEqual(expandCandidate(folded, compact), {x: 2, y: 1, w: 3, h: 3});
    const planned = planExpand(folded, compact);
    assert.deepEqual(planned.placements, {1: {x: 0, y: 0}, 2: {x: 2, y: 0}, 3: {x: 1, y: 1}});
    assert.equal(expandPlan(folded, compact, {x: 2, y: 1, w: 3, h: 3}).valid, true);

    // Moving the folder expands from its NEW top-left, not the old origin (2, 1).
    const moved = group(1, "Work", {x: 7, y: 3, w: 1, h: 1}, "compact", {last_expanded: memory});
    assert.deepEqual(expandCandidate({...folded, groups: [moved]}, moved), {x: 7, y: 3, w: 3, h: 3});

    // Adding a member fills the first open hole (0, 1) without compacting existing members.
    const grown = {...folded, cards: [...foldedMembers, card(4, 3, 0, {w: 1, h: 1}, 1)]};
    const plannedGrown = planExpand(grown, compact);
    assert.deepEqual(plannedGrown.placements, {
        1: {x: 0, y: 0}, 2: {x: 2, y: 0}, 3: {x: 1, y: 1}, 4: {x: 0, y: 1},
    });

    // Blocked in place: expandGroup opens a preview popover instead of throwing, and commits on choice.
    const blocker = group(2, "Blocker", {x: 3, y: 1, w: 1, h: 1}, "expanded");
    const blocked = {columns: 12, rows: 8, workspaces: [{id: 1, title: "默认", columns: 12, rows: 8}], groups: [compact, blocker], cards: foldedMembers};
    show(blocked);
    assert.equal(await expandGroup({state, commit, group: compact}), false);
    assert.equal(isPopoverOpen(), true);
    const choiceBtn = document.querySelector(".qp-group-offer button");
    assert.ok(choiceBtn, "popover renders relocation choice");
    choiceBtn.emit("click");
    await Promise.resolve();
    assert.equal(isPopoverOpen(), false);
    assert.equal(edits.length, 1);
    assert.equal(edits[0].kind, "expand_group");
    assert.equal(edits[0].id, 1);
    closePopover();
});

test("a folder with no memory lays its members out near-square matching Rust", () => {
    const layout = {
        columns: 12, rows: 6,
        groups: [group(1, "Tools", {x: 4, y: 2, w: 1, h: 1}, "compact")],
        cards: [1, 2, 3, 4, 5].map(i => card(i, i - 1, 0, {w: 1, h: 1}, 1)),
    };
    assert.deepEqual(expandCandidate(layout, layout.groups[0]), {x: 4, y: 2, w: 3, h: 2});
});

test("unnamed groups show no fake title at rest, expose data-unnamed, and use position fallbacks in UI", () => {
    const layout = {
        columns: 12, rows: 6,
        groups: [
            group(1, "", {x: 2, y: 1, w: 2, h: 2}, "expanded"),
            group(2, "Work", {x: 6, y: 3, w: 2, h: 2}, "expanded"),
            group(3, "", {x: 0, y: 0, w: 1, h: 1}, "compact"),
            group(4, "", {x: 4, y: 0, w: 2, h: 2}, "large"),
        ],
        cards: [card(1, 0, 0, {w: 1, h: 1}, 3), card(2, 0, 0, {w: 1, h: 1}, 4)],
    };
    show(layout);

    // groupName fallback with position + sibling count.
    assert.equal(groupName(layout, layout.groups[0]), "未命名分组（第 2 行，第 3 列），另有 2 个同名");
    assert.equal(groupName(layout, layout.groups[2]), "未命名分组（第 1 行，第 1 列），另有 2 个同名");
    assert.equal(groupName(layout, layout.groups[3]), "未命名分组（第 1 行，第 5 列），另有 2 个同名");
    assert.equal(groupName(layout, layout.groups[1]), "Work");
    const sameName = {...layout, groups: [...layout.groups, group(5, "Work", {x: 8, y: 0, w: 2, h: 2})]};
    assert.equal(groupName(sameName, layout.groups[1]), "Work（第 4 行，第 7 列）");
    assert.equal(groupName(sameName, sameName.groups.at(-1)), "Work（第 1 行，第 9 列）");
    // placeLabel uses groupName fallback, never leaving an empty prefix.
    assert.equal(placeLabel(layout, {kind: "grid", group: 1, x: 0, y: 0}),
        "未命名分组（第 2 行，第 3 列），另有 2 个同名 · 第 1 列，第 1 行");
    assert.equal(placeLabel(layout, {kind: "grid", group: 3, x: 0, y: 0}),
        "未命名分组（第 1 行，第 1 列），另有 2 个同名 · 第 1 项");

    // Expanded group: blank visible text at rest, data-unnamed set only when empty, section has data-group.
    const namedHeading = view.grid.querySelector('[data-object="2"]');
    const unnamedHeading = view.grid.querySelector('[data-object="1"]');
    assert.equal(namedHeading.querySelector("span").textContent, "Work");
    assert.equal(namedHeading.hasAttribute("data-unnamed"), false);
    assert.equal(unnamedHeading.querySelector("span").textContent, "");
    assert.equal(unnamedHeading.hasAttribute("data-unnamed"), true);
    assert.equal(unnamedHeading.dataset.hint, tr("doubleClickToName"));
    assert.ok(unnamedHeading.querySelector(".qp-group-grip"));
    assert.equal(unnamedHeading.closest(".qp-group").dataset.group, "1");

    // Compact folder: preview first, name below, no fake title text.
    const compactTile = view.grid.querySelector('.qp-folder-tile[data-object="3"]');
    assert.equal(compactTile.children[0].className, "qp-micro");
    assert.equal(compactTile.children[1].className, "qp-card-name qp-folder-label");
    assert.equal(compactTile.children[1].textContent, "");
    assert.equal(compactTile.children[1].dataset.unnamed, "");

    // Large folder: name has NO data-folder-open; separate expand button beside it does.
    const largeName = view.grid.querySelector('.qp-folder-name[data-object="4"]');
    assert.equal(largeName.dataset.folderOpen, undefined);
    assert.equal(largeName.querySelector("span").textContent, "");
    assert.equal(largeName.hasAttribute("data-unnamed"), true);
    assert.ok(largeName.parentElement.querySelector('.qp-folder-open-btn[data-folder-open="4"]'));

    // Large folder with 5 members: 3 direct tiles + 4th "+2 全部" cell, plus separate open button beside name.
    const fiveMembers = [1, 2, 3, 4, 5].map(i => card(i, i - 1, 0, {w: 1, h: 1}, 4));
    show({...layout, cards: fiveMembers});
    const largeFrame = view.grid.querySelector('.qp-folder[data-folder="4"]');
    assert.equal(largeFrame.querySelectorAll(".qp-tile").length, 3);
    assert.equal(largeFrame.querySelector(".qp-folder-count").textContent, "+2");
    assert.equal(largeFrame.querySelector(".qp-folder-all").textContent, tr("folderAll"));
    assert.ok(largeFrame.querySelector('.qp-folder-open-btn[data-folder-open="4"]'));

    // Locked board hides unnamed hints via CSS attribute and omits grip icon.
    show(layout, true);
    assert.equal(view.grid.querySelector('[data-object="1"] .qp-group-grip'), null);
});

test("switching compact to large previews relocation before committing when blocked in place", async () => {
    const small = group(1, "Pack", {x: 5, y: 5, w: 1, h: 1}, "compact");
    const corner = group(2, "Corner", {x: 4, y: 4, w: 1, h: 1}, "expanded");
    const layout = {
        columns: 6, rows: 6, workspaces: [{id: 1, title: "默认", columns: 6, rows: 6}],
        groups: [small, corner],
        cards: [card(1, 0, 0, {w: 1, h: 1}, 1)],
    };
    show(layout);
    const dialogs = createDialogs({
        state, commit, commitBatch: async () => true, pick: async () => null,
        isCurrent: () => true, busy: () => false, failed: () => new Set(),
        forms: {close: () => {}},
    });
    // (5,5) cannot grow to 2×2 inside a 6×6 board, so it must relocate -> preview popover first.
    assert.equal(await dialogs.changeMode(small, "large"), false);
    assert.equal(edits.length, 0);
    assert.equal(isPopoverOpen(), true);
    document.getElementById("popover-actions").querySelector(".qp-primary").emit("click");
    document.getElementById("popover-form").emit("submit");
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(isPopoverOpen(), false);
    assert.equal(edits.length, 1);
    assert.equal(edits[0].kind, "set_group_mode");
    assert.equal(edits[0].id, 1);
    assert.equal(edits[0].mode, "large");
    assert.deepEqual([edits[0].rect.w, edits[0].rect.h], [2, 2]);
    closePopover();
});

test("inline rename allows clearing a group to empty while still refusing an empty card name", async () => {
    const layout = {
        columns: 12, rows: 6,
        groups: [group(1, "Work", {x: 0, y: 0, w: 2, h: 2}, "expanded"), group(2, "", {x: 4, y: 0, w: 1, h: 1}, "compact")],
        cards: [card(10, 0, 0, {w: 1, h: 1}, 1)],
    };
    show(layout);
    const dialogs = createDialogs({
        state, commit, commitBatch: async () => true, pick: async () => null,
        isCurrent: () => true, busy: () => false, failed: () => new Set(),
    });
    const input = document.getElementById("inline-input");
    const flush = () => input.emit("keydown", {key: "Enter"});

    // Group can be cleared to empty string, and labels are held while editing.
    const heading = view.grid.querySelector('[data-object="1"]');
    heading.focus();
    dialogs.rename(layout.groups[0]);
    assert.equal(isEditing(), true);
    assert.equal(document.documentElement.hasAttribute("data-labels-held"), true);
    assert.equal(input.value, "Work");
    input.value = "   ";
    flush();
    await Promise.resolve();
    assert.equal(isEditing(), false);
    assert.equal(document.documentElement.hasAttribute("data-labels-held"), false);
    assert.deepEqual(edits, [{kind: "rename", id: 1, title: ""}]);

    // Compact folder can be renamed from empty to a name.
    edits.length = 0;
    const compactTile = view.grid.querySelector('.qp-folder-tile[data-object="2"]');
    compactTile.focus();
    dialogs.rename(layout.groups[1]);
    assert.equal(input.value, "");
    input.value = "Reading";
    flush();
    await Promise.resolve();
    assert.deepEqual(edits, [{kind: "rename", id: 2, title: "Reading"}]);

    // A regular card still refuses an empty name.
    edits.length = 0;
    const cardNode = view.grid.querySelector('[data-object="10"]');
    cardNode.focus();
    dialogs.rename(layout.cards[0]);
    input.value = "   ";
    flush();
    await Promise.resolve();
    assert.deepEqual(edits, []);
    cancelEdit();
});
