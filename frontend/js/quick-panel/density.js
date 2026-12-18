// The density tiers: how large a cell is and what beside the grid does not
// follow it exactly. The panel's CSS has the same numbers on its root, and the
// Rust that sizes the window has them too; tests compare the three.

import {CELL, setCell} from "./layout.js";

/** A cell's side and the sidebar's width, in CSS px, for each tier. */
export const DENSITIES = {
    small: {cell: 64, sidebar: 192},
    medium: {cell: 76, sidebar: 208},
    large: {cell: 88, sidebar: 216},
};
// The window's padding around the grid and sidebar, and the fewest columns
// that stay in view beside the sidebar before it becomes a drawer.
const GUTTER = 32;
const SIDEBAR_MIN_COLUMNS = 7;

let current = "small";

export const density = () => current;

/** The gap between icon boxes in the Dock, set by --space-lg in the panel's CSS. */
export const DOCK_ICON_GAP = 16;

/**
 * The grid's icon is half a cell (32/40/48px) so an expanded group's first row
 * keeps room for its heading above the icon; the Dock keeps its own share
 * (36/42.75/49.5px). Kept in step with --qp-grid-icon / --qp-dock-icon.
 */
export const GRID_ICON = 0.5;
export const DOCK_ICON = 0.5625;

/**
 * Draw the layout at another tier. Returns how much every size scales by, or 1
 * when it is already this tier and nothing moved.
 */
export function setDensity(name) {
    const tier = DENSITIES[name] ? name : "small";
    if (tier === current) return 1;
    const from = DENSITIES[current].cell;
    current = tier;
    setCell(DENSITIES[tier].cell);
    return CELL / from;
}

/** The window width from which the sidebar fits beside the grid. */
export const narrowBelow = () => {
    const {cell, sidebar} = DENSITIES[current];
    return GUTTER + SIDEBAR_MIN_COLUMNS * cell + sidebar;
};

/**
 * The icon file to draw in a box `cssPx` wide: 64 or 128 pixels, whichever is
 * the smaller one that is not smaller than the box on this display.
 */
export const iconSize = (cssPx, scale = globalThis.devicePixelRatio ?? 1) =>
    (Math.round(cssPx * scale) > 64 ? 128 : 64);
