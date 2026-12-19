import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {test} from "node:test";
import {installPanel} from "./panel-test-support.mjs";

installPanel();
const layout = await import("./layout.js");
const {DENSITIES, DOCK_ICON, DOCK_ICON_GAP, GRID_ICON} = await import("./density.js");
const density = await import("./density.js");
const view = await import("./view.js");
const {tr} = await import("./strings.js");

const stylesheet = path => readFileSync(new URL(`../../css/${path}`, import.meta.url), "utf8");

/** The rule of `text` that begins with `block`, by the tokens it sets. */
function rule(text, block) {
    const start = text.indexOf(block);
    assert.ok(start >= 0, `${block} is in the stylesheet`);
    const body = text.slice(start, text.indexOf("}", start));
    const value = token => {
        const at = body.indexOf(token);
        assert.ok(at >= 0, `${token} is set in ${block}`);
        return body.slice(at + token.length).trimStart();
    };
    return {
        text: body,
        px: token => Number(value(token).match(/^\d+(\.\d+)?(?=px)/)?.[0]),
        number: token => Number(value(token).match(/^\d+(\.\d+)?(?=;)/)?.[0]),
    };
}

test("a tier moves the cell and marks the root the CSS follows", () => {
    assert.equal(layout.CELL, 64);
    assert.equal(view.applyDensity("small"), 1);
    assert.equal(document.documentElement.hasAttribute("data-density"), false);
    assert.equal(view.applyDensity("medium"), 76 / 64);
    assert.equal(layout.CELL, 76);
    assert.equal(document.documentElement.getAttribute("data-density"), "medium");
    assert.equal(density.density(), "medium");
    // Already this tier: nothing moved.
    assert.equal(view.applyDensity("medium"), 1);
    // A name that is not a tier is the smallest one.
    assert.equal(view.applyDensity("enormous"), 64 / 76);
    assert.equal(layout.CELL, 64);
    assert.equal(document.documentElement.getAttribute("data-density"), "small");
});

test("the sidebar gives way once fewer than seven columns fit beside it", () => {
    const root = document.documentElement;
    for (const [name, width] of [["small", 672], ["medium", 772], ["large", 864]]) {
        view.applyDensity(name);
        const {cell, sidebar} = DENSITIES[name];
        assert.equal(density.narrowBelow(), width, name);
        assert.equal(density.narrowBelow(), 2 * 16 + 7 * cell + sidebar, name);
        globalThis.innerWidth = width;
        assert.equal(view.narrow(), false, name);
        assert.equal(root.hasAttribute("data-narrow"), false, name);
        globalThis.innerWidth = width - 1;
        assert.equal(view.narrow(), true, name);
        assert.equal(root.hasAttribute("data-narrow"), true, name);
    }
});

test("an icon comes from the smaller file that is not smaller than its box", () => {
    assert.equal(density.iconSize(36, 1), 64);
    // 63 device pixels still fit the 64 file.
    assert.equal(density.iconSize(36, 1.75), 64);
    assert.equal(density.iconSize(36, 1.8), 128);
    assert.equal(density.iconSize(42.75, 1.5), 64);
    assert.equal(density.iconSize(42.75, 1.6), 128);
    // A large tier on a 200% display is drawn 99 device pixels wide.
    assert.equal(density.iconSize(49.5, 2), 128);
    assert.equal(density.iconSize(0, 3), 64);
});

test("a card asks for the icon file its tier and the display's scale need", () => {
    const icon = (kind = "grid") => {
        const card = {id: 1, title: "a", place: {kind, x: 0, y: 0}, span: {w: 1, h: 1}};
        const bindings = {1: {kind: "file", path: "C:/tools/a.txt"}};
        const art = view.cardButton(card, {bindings}, new Set(), new Set()).children[0];
        const src = art.children[1].src;
        assert.ok(src.startsWith("http://blink-icon.localhost/C%3A%2Ftools%2Fa.txt?size="));
        return Number(src.slice(src.lastIndexOf("=") + 1));
    };
    // The grid's icon is half a cell: 32/38/44 CSS px, so the file it asks
    // for follows the cell and the display's scale.
    for (const [scale, sizes] of [[1, [64, 64, 64]], [1.5, [64, 64, 128]], [2, [64, 128, 128]]]) {
        globalThis.devicePixelRatio = scale;
        ["small", "medium", "large"].forEach((name, index) => {
            view.applyDensity(name);
            assert.equal(icon(), sizes[index], `${name} at ${scale}x`);
            assert.equal(icon("dock"), density.iconSize(density.DENSITIES[name].cell * density.DOCK_ICON, scale));
        });
    }
    // A card with no icon of its own, such as a website, asks for none.
    globalThis.devicePixelRatio = 1;
    const web = {id: 2, title: "w", place: {kind: "grid", x: 0, y: 0}, span: {w: 1, h: 1}};
    assert.equal(view.cardButton(web, {bindings: {2: {kind: "web", url: "https://example.test"}}}, new Set(), new Set())
        .children[0].children.length, 1);
});

test("the options menu marks the tier in force", () => {
    const pressed = () => Object.fromEntries(
        [...document.querySelectorAll("#density [data-density]")].map(node => [node.dataset.density, node.getAttribute("aria-pressed")]));
    const empty = {columns: 10, rows: 7, groups: [], cards: [], bindings: {}};
    view.applyDensity("small");
    view.render(empty, false, new Set(), new Set(), null);
    assert.deepEqual(pressed(), {small: "true", medium: "false", large: "false"});
    view.applyDensity("medium");
    view.render(empty, false, new Set(), new Set(), null);
    assert.deepEqual(pressed(), {small: "false", medium: "true", large: "false"});
    const medium = document.getElementById("density-medium");
    assert.deepEqual([medium.textContent, medium.dataset.label, document.getElementById("density-label").textContent],
        [tr("density_medium"), tr("density_mediumTitle"), tr("iconSize")]);
    assert.deepEqual([tr("density_small"), tr("density_medium"), tr("density_large"), tr("iconSize")],
        ["小", "中", "大", "图标大小"]);
});

test("the CSS draws each tier as the layout and the icon choice measure it", () => {
    const panel = stylesheet("views/quick-panel.css");
    for (const [name, block] of [["small", ":root {"], ["medium", ':root[data-density="medium"] {'], ["large", ':root[data-density="large"] {']]) {
        const tier = rule(panel, block);
        assert.equal(tier.px("--qp-cell:"), DENSITIES[name].cell, name);
        assert.equal(tier.px("--qp-sidebar-width:"), DENSITIES[name].sidebar, name);
        // What a card holds scales by exactly the cell's own growth.
        assert.equal(tier.number("--qp-scale:"), DENSITIES[name].cell / 64, name);
    }
    // The grid's icon is half a cell at every tier, the share the icon choice
    // assumes; the Dock keeps its own share, and no rule references retired --qp-card-art.
    const root = rule(panel, ":root {");
    const gridIcon = root.text.match(/--qp-grid-icon:\s*calc\(var\(--qp-cell\)\s*\*\s*(\d+(?:\.\d+)?)\)/)?.[1];
    assert.equal(Number(gridIcon), GRID_ICON);
    const dockIcon = root.text.match(/--qp-dock-icon:\s*calc\((\d+(?:\.\d+)?)px\s*\*\s*var\(--qp-scale\)\)/)?.[1];
    assert.equal(Number(dockIcon), DOCK_ICON * 64);
    assert.ok(!panel.includes("var(--qp-card-art)"), "quick-panel.css must not reference removed --qp-card-art");
    // The fallback and loaded image must share one cell even outside #grid.
    assert.match(panel, /\n\.qp-card-art\s*\{[^}]*display:\s*grid/);
    assert.match(panel, /\.qp-card-art > \*\s*\{\s*grid-area:\s*1 \/ 1/);
    assert.match(rule(panel, ".qp-window .qp-workspace .qp-card {").text, /padding-top:\s*var\(--qp-group-head\)/);
    assert.match(rule(panel, ".qp-window .qp-group-heading {").text, /height:\s*var\(--qp-group-head\)/);
    // Two pixels on either side, restored as margin to preserve the row's caption baseline.
    const grouped = rule(panel, ".qp-group-body .qp-card:not([data-missing]) .qp-card-art {").text;
    assert.match(grouped, /--qp-group-icon:\s*calc\(var\(--qp-grid-icon\) - 2 \* var\(--space-2xs\)\)/);
    assert.match(grouped, /margin-block:\s*var\(--space-2xs\)/);
    assert.equal(rule(stylesheet("tokens/space.css"), ":root {").px("--space-2xs:"), 2);
    // A card's name is one size at every tier, so a larger cell holds more of it. Were it to
    // grow with the cell, all three would hold the same few characters.
    assert.match(rule(panel, ":root {").text, /--qp-card-name:\s*var\(--text-xs\)/);
    for (const block of [':root[data-density="medium"] {', ':root[data-density="large"] {']) {
        assert.ok(!rule(panel, block).text.includes("--qp-card-name"), `${block} leaves the name's size alone`);
    }
    const largeSpace = rule(stylesheet("tokens/space.css"), ":root {").px("--space-lg:");
    // The window's padding is the gutter on either side, as the narrow threshold counts it.
    assert.equal(largeSpace, 16);
    assert.match(rule(panel, ".qp-dock-row {").text, /--qp-dock-slot-width:\s*calc\(var\(--qp-dock-icon\) \+ var\(--space-lg\)\)/);
    assert.equal(largeSpace, DOCK_ICON_GAP);
});

test("Dock overflow follows the icon pitch when changing density", () => {
    const cards = Array.from({length: 5}, (_, index) => ({
        id: index + 1, title: `Card ${index + 1}`, span: {w: 1, h: 1}, place: {kind: "dock", index},
    }));
    const layout = {columns: 10, rows: 7, groups: [], cards, bindings: {}};
    const row = view.dock.parentElement;
    const originalWidth = row.clientWidth;
    row.clientWidth = 270;
    const draw = () => view.render(layout, false, new Set(), new Set(), null);
    try {
        view.applyDensity("small");
        // 5 slots at Dock pitch (36 + 16 = 52px) need 5*52 + 2 = 262px. At 250px
        // only 4 slots fit (3 cards + overflow toggle); the grid pitch (32 + 16 = 48px)
        // would wrongly fit all 5 cards without overflow.
        row.clientWidth = 250;
        draw();
        assert.deepEqual(view.dock.children.map(slot => slot.dataset.index), ["0", "1", "2"]);
        assert.deepEqual(view.overflow.children.map(slot => slot.dataset.index), ["3", "4"]);
        row.clientWidth = 270;
        draw();
        assert.equal(view.dock.children.length, 5);
        assert.equal(view.overflow.children.length, 0);
        view.applyDensity("large");
        draw();
        assert.deepEqual(view.dock.children.map(slot => slot.dataset.index), ["0", "1", "2"]);
        assert.deepEqual(view.overflow.children.map(slot => slot.dataset.index), ["3", "4"]);
    } finally {
        row.clientWidth = originalWidth;
        view.applyDensity("small");
    }
});

test("the drawer follows the root at the tier's own width, not a fixed one", () => {
    const sidebar = stylesheet("views/quick-panel-sidebar.css");
    // Nothing in the sidebar's layout is chosen by the window's width any more.
    assert.ok(!/@media/.test(sidebar));
    assert.ok(sidebar.includes(":root[data-narrow] .qp-sidebar {"));
    // The sidebar's width is a token of the tiers, not cells.
    assert.ok(!/--qp-sidebar-width:\s*calc\([^)]*--qp-cell/.test(sidebar));
});
