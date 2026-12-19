// A cell's side in CSS px. It follows the density tier (density.js sets it), and
// the modules that place things by it read it as each of them runs.
export let CELL = 64;
export const setCell = pixels => { CELL = pixels; };
export const SINGLE = {w: 1, h: 1};
export const MAX_COLUMNS = 128;
export const MAX_ROWS = 512;
/** The size each folder mode takes up, as `[columns, rows]`. */
export const FOLDER_SIZES = {large: [2, 2], compact: [1, 1]};

/** Whether a group is a folder, whose members form a list rather than cells. */
export const isFolder = group => !!group?.display_mode && group.display_mode !== "expanded";
export const groupOf = (layout, id) => layout.groups.find(group => group.id === id) ?? null;
export const inFolder = (layout, place) => place.kind === "grid" && isFolder(groupOf(layout, place.group));


export function canvasSize(layout, viewport, expansion) {
    let columns = Math.max(viewport.w, expansion.columns ?? 0);
    let rows = Math.max(viewport.h, expansion.rows ?? 0);
    for (const {rect} of layout.groups) {
        columns = Math.max(columns, rect.x + rect.w);
        rows = Math.max(rows, rect.y + rect.h);
    }
    for (const {place, span} of layout.cards) {
        if (place.kind !== "grid" || place.group != null) continue;
        columns = Math.max(columns, place.x + span.w);
        rows = Math.max(rows, place.y + span.h);
    }
    return {columns: Math.min(columns, MAX_COLUMNS), rows: Math.min(rows, MAX_ROWS)};
}

export const MAX_WORKSPACES = 16;

/** Return the active workspace object, falling back to the first or a synthetic default. */
export function activeWorkspace(layout, workspaceId = null) {
    const list = layout?.workspaces;
    if (Array.isArray(list) && list.length) {
        return list.find(ws => ws.id === workspaceId) ?? list[0];
    }
    return {id: 1, title: "", columns: layout?.columns ?? 12, rows: layout?.rows ?? 6};
}

/**
 * Project a full multi-workspace layout into a single-workspace view for the
 * active grid canvas while keeping global Dock cards intact.
 */
export function workspaceView(layout, workspaceId = null) {
    if (!layout) return null;
    const ws = activeWorkspace(layout, workspaceId);
    const hasWorkspaces = Array.isArray(layout.workspaces) && layout.workspaces.length > 0;
    if (!hasWorkspaces) return {...layout, activeWorkspaceId: ws.id};
    const inWs = value => value == null || value === 0 || value === ws.id;
    return {
        ...layout,
        activeWorkspaceId: ws.id,
        columns: ws.columns,
        rows: ws.rows,
        groups: layout.groups.filter(group => inWs(group.workspace)),
        cards: layout.cards.filter(card => card.place.kind === "dock" || inWs(card.place.workspace)),
    };
}

export const gridPlace = (group, x, y, workspace) => (
    workspace == null ? {kind: "grid", group, x, y} : {kind: "grid", workspace, group, x, y}
);
export const dockPlace = index => ({kind: "dock", index});

/** The first whole `span` inside `viewport`, reading row by row; `null` when none fits. */
export function firstSpan(layout, span, viewport) {
    const xStart = Math.max(0, viewport?.x ?? 0);
    const yStart = Math.max(0, viewport?.y ?? 0);
    const xEnd = Math.min(layout.columns, xStart + (viewport?.w ?? layout.columns));
    const yEnd = Math.min(layout.rows, yStart + (viewport?.h ?? layout.rows));
    for (let y = yStart; y + span.h <= yEnd; y++) {
        for (let x = xStart; x + span.w <= xEnd; x++) {
            const rect = {x, y, ...span};
            if (validGroup(layout, rect)) return rect;
        }
    }
    return null;
}

/** Nearest whole 2×2 inside `viewport` to `target` by Manhattan distance (row-first on ties). */
export function nearestCreateRect(layout, target, viewport) {
    return nearestGroupRect(layout, {...target, w: 2, h: 2}, viewport);
}

function nearestGroupRect(layout, target, viewport, id = null, mode = "expanded") {
    const {w, h} = target;
    const xStart = Math.max(0, viewport?.x ?? 0);
    const yStart = Math.max(0, viewport?.y ?? 0);
    const xEnd = Math.min(layout.columns, xStart + (viewport?.w ?? layout.columns));
    const yEnd = Math.min(layout.rows, yStart + (viewport?.h ?? layout.rows));
    let best = null;
    let bestDist = Infinity;
    for (let y = yStart; y + h <= yEnd; y++) {
        for (let x = xStart; x + w <= xEnd; x++) {
            const dist = Math.abs(x - target.x) + Math.abs(y - target.y);
            // A moving group stays in its column just below the original on ties.
            const below = id != null && x === target.x && y > target.y;
            if (dist > bestDist || (dist === bestDist && !below)) continue;
            const rect = {x, y, w, h};
            if (validGroup(layout, rect, id, mode)) {
                bestDist = dist;
                best = rect;
            }
        }
    }
    return best;
}

/** A card's place as Rust reads it: a grid place always carries its workspace. */
export const wirePlace = place => place.kind === "grid" && place.workspace == null
    ? {...place, workspace: 1} : place;
export const dockCards = layout => layout.cards.filter(card => card.place.kind === "dock")
    .sort((a, b) => a.place.index - b.place.index);
export const overlaps = (a, b) => a.x < b.x + b.w && b.x < a.x + a.w
    && a.y < b.y + b.h && b.y < a.y + a.h;
const fits = (rect, w, h) => rect.x >= 0 && rect.y >= 0 && rect.w > 0 && rect.h > 0
    && rect.x + rect.w <= w && rect.y + rect.h <= h;

export function bounds(layout, group) {
    if (group == null) return {w: layout.columns, h: layout.rows};
    const rect = layout.groups.find(item => item.id === group)?.rect;
    // An area's whole rect is cells; a folder's is its mode's own box.
    return rect ? {w: rect.w, h: rect.h} : {w: 0, h: 0};
}

/** A member cell's position on the canvas, in whole cells. */
export function canvasPlace(layout, place) {
    const group = groupOf(layout, place.group);
    return gridPlace(null, place.x + (group?.rect.x ?? 0), place.y + (group ? group.rect.y : 0));
}

/** A cell's position on the canvas for drawing. In an area the heading is
 * drawn inside the first row, so a member's row is its own. */
export function positionRect(layout, place, span) {
    const {x, y} = canvasPlace(layout, place);
    return {x, y, ...span};
}

/** A group's members in the order it shows them: a folder by list position,
 *  an area row by row. `group` is the group object or its id. */
export function members(layout, group) {
    const id = typeof group === "number" ? group : group?.id;
    const target = typeof group === "number" ? groupOf(layout, id) : group;
    const folder = isFolder(target);
    return layout.cards.filter(card => card.place.kind === "grid" && card.place.group === id)
        .sort((a, b) => folder ? a.place.x - b.place.x : a.place.y - b.place.y || a.place.x - b.place.x);
}

/**
 * What a folder shows. Sorting by use only changes the presentation: the
 * stored order stays as it was laid out by hand.
 */
export function shownMembers(layout, group, usage) {
    const list = members(layout, group);
    if (usage?.folders?.[group.id] !== "frequent") return list;
    const hits = id => usage.cards?.[id]?.hit_count ?? 0;
    // The sort is stable, so equal counts keep the manual order.
    return list.sort((a, b) => hits(b.id) - hits(a.id));
}

/**
 * Where a card joins a folder: the end of its list. A member dropped back on
 * its own folder moves to the end. The position is the one the card ends at.
 */
export function folderPlace(layout, group, card = null) {
    const list = members(layout, group);
    const again = card && list.some(item => item.id === card.id);
    return gridPlace(group.id, list.length - Number(again), 0, layout.activeWorkspaceId);
}

/**
 * Where a member of a folder lands when released on a tile under the pointer:
 * a member's tile takes that member's position in the list, the folder itself
 * the end of it. Sorted by use, the list is not the user's to arrange and the
 * member stays where it is.
 */
export function folderSlot(layout, folder, card, {index, object} = {}, usage = null) {
    if (usage?.folders?.[folder.id] === "frequent") return gridPlace(folder.id, card.place.x, 0, layout.activeWorkspaceId);
    const at = index != null ? Number(index)
        : members(layout, folder).findIndex(member => member.id === Number(object));
    return at < 0 ? folderPlace(layout, folder, card) : gridPlace(folder.id, at, 0, layout.activeWorkspaceId);
}

/**
 * Where a point over an area, or over loose cells, lands. `y` is its distance
 * from the top of the grid in pixels. An area's whole rect is cells, and its
 * heading is drawn inside the first row, so a point on that row lands on the
 * first row of cells.
 */
export function areaPlace(group, col, row, y, offset = {x: 0, y: 0}) {
    const inner = group ? Math.max(0, Math.floor((y - group.rect.y * CELL) / CELL)) : row;
    return gridPlace(group?.id ?? null, col - (group?.rect.x ?? 0) - offset.x, inner - offset.y);
}

export function previewCard(layout, place, span, card = null, swap = false) {
    if (place.kind === "grid" && isFolder(groupOf(layout, place.group))) {
        // A folder takes a card into its list, at `x` or at the end.
        const list = members(layout, groupOf(layout, place.group));
        const own = list.some(item => item.id === card?.id) ? 1 : 0;
        return {valid: place.y === 0 && place.x >= 0 && place.x <= list.length - own};
    }
    const rect = {...place, ...span};
    const limit = bounds(layout, place.group);
    if (!fits(rect, limit.w, limit.h)) return {valid: false};
    if (place.group == null && layout.groups.some(group => overlaps(rect, group.rect))) {
        return {valid: false};
    }
    const collisions = layout.cards.filter(item => item.id !== card?.id
        && item.place.kind === "grid" && item.place.group === place.group
        && overlaps(rect, {...item.place, ...item.span}));
    if (!collisions.length) return {valid: true};
    const [other] = collisions;
    if (swap && collisions.length === 1 && card?.place.kind === "grid"
        && span.w === other.span.w && span.h === other.span.h) {
        return {valid: true, swap: other};
    }
    return {valid: false};
}

/**
 * Whether a group can have a rect. In `mode` a folder is exactly as large as
 * its mode and an area can use every row for members. Members of a group
 * that changes mode move with it, so they do not have to fit the new rect;
 * a folder's members are a list and never do.
 */
export function validGroup(layout, rect, id = null, mode = "expanded") {
    const size = FOLDER_SIZES[mode];
    // A folder is exactly as large as its mode; an area's whole rect is cells,
    // so even a 1×1 area holds one card.
    const shaped = size ? rect.w === size[0] && rect.h === size[1] : rect.h >= 1;
    if (!shaped || !fits(rect, layout.columns, layout.rows)
        || layout.groups.some(group => group.id !== id && overlaps(rect, group.rect))) return false;
    const reshaping = layout.groups.find(group => group.id === id)?.display_mode !== mode;
    return layout.cards.every(card => {
        if (card.place.kind !== "grid") return true;
        const cardRect = {...card.place, ...card.span};
        if (card.place.group == null) return !overlaps(rect, cardRect);
        if (card.place.group === id) return !!size || reshaping || fits(cardRect, rect.w, rect.h);
        return true;
    });
}

/**
 * Row-major first-fit placement, the order an area lays members out in. With
 * no height limit every size finds a place, or `null` when it is wider than
 * the area.
 */
export function stream(spans, width, height = MAX_ROWS) {
    const taken = new Set();
    return spans.map(span => {
        if (span.w > width || span.h > height) return null;
        for (let y = 0; y + span.h <= height; y++) {
            for (let x = 0; x + span.w <= width; x++) {
                let free = true;
                for (let dy = 0; free && dy < span.h; dy++) {
                    for (let dx = 0; dx < span.w; dx++) if (taken.has(`${x + dx},${y + dy}`)) { free = false; break; }
                }
                if (!free) continue;
                for (let dy = 0; dy < span.h; dy++) for (let dx = 0; dx < span.w; dx++) taken.add(`${x + dx},${y + dy}`);
                return {x, y};
            }
        }
        return null;
    });
}

/**
 * Plan an expanded layout for a folder using the exact same rules as Rust's
 * `folder::plan_expand`. When `memory` (`folder.last_expanded`) is present,
 * remembered members keep their exact relative `(x, y)` and every hole stays
 * open; remaining members fill open cells in hand order, growing downward
 * first and widening only when required. Without memory, picks a near-square
 * width >= widest member and streams in hand order.
 */
export function planExpand(layout, group, {maxW = MAX_COLUMNS, maxH = MAX_ROWS} = {}) {
    const target = typeof group === "number" ? groupOf(layout, group) : group;
    const list = members(layout, target ?? group);
    if (!list.length || maxW <= 0 || maxH <= 0) return null;
    const widest = Math.max(1, ...list.map(card => card.span.w));
    const tallest = Math.max(1, ...list.map(card => card.span.h));
    if (widest > maxW || tallest > maxH) return null;

    const mem = target?.last_expanded;
    if (mem && mem.w > 0 && mem.h > 0) {
        let w = Math.min(maxW, Math.max(mem.w, widest));
        let h = Math.min(maxH, Math.max(mem.h, tallest));
        const taken = new Set();
        const placements = {};
        const deferred = [];
        const fitsAt = (x, y, span) => {
            for (let dy = y; dy < y + span.h; dy++) {
                for (let dx = x; dx < x + span.w; dx++) if (taken.has(`${dx},${dy}`)) return false;
            }
            return true;
        };
        const occupy = (x, y, span) => {
            for (let dy = y; dy < y + span.h; dy++) {
                for (let dx = x; dx < x + span.w; dx++) taken.add(`${dx},${dy}`);
            }
        };
        const cellOf = id => {
            const raw = mem.cells?.[id] ?? mem.cells?.[String(id)];
            return Array.isArray(raw) && raw.length === 2 ? raw : null;
        };

        for (const card of list) {
            const cell = cellOf(card.id);
            if (cell) {
                const [mx, my] = cell;
                if (mx + card.span.w <= w && my + card.span.h <= h && fitsAt(mx, my, card.span)) {
                    occupy(mx, my, card.span);
                    placements[card.id] = {x: mx, y: my};
                    continue;
                }
            }
            deferred.push(card);
        }

        for (const card of deferred) {
            const span = card.span;
            let found = null;
            for (let y = 0; !found && y + span.h <= h; y++) {
                for (let x = 0; x + span.w <= w; x++) {
                    if (fitsAt(x, y, span)) { found = {x, y}; break; }
                }
            }
            if (!found && span.w <= w) {
                for (let y = 0; !found && y + span.h <= maxH; y++) {
                    for (let x = 0; x + span.w <= w; x++) {
                        if (fitsAt(x, y, span)) { found = {x, y}; break; }
                    }
                }
            }
            if (!found) {
                const targetW = Math.min(maxW, Math.max(w, span.w));
                for (let y = 0; !found && y + span.h <= maxH; y++) {
                    for (let x = 0; x + span.w <= targetW; x++) {
                        if (fitsAt(x, y, span)) { found = {x, y}; targetW !== w && (w = targetW); break; }
                    }
                }
            }
            if (!found) return null;
            w = Math.max(w, found.x + span.w);
            h = Math.max(h, found.y + span.h);
            occupy(found.x, found.y, span);
            placements[card.id] = found;
        }
        return {w, h, placements};
    }

    const nearSquare = Math.min(6, maxW, Math.max(widest, Math.ceil(Math.sqrt(list.length))));
    const widths = [];
    for (const candidate of [nearSquare, widest, 1, 2, 3, 4, 6, 8, maxW]) {
        const cw = Math.min(candidate, maxW);
        if (cw >= widest && !widths.includes(cw)) widths.push(cw);
    }
    const spans = list.map(card => card.span);
    for (const cw of widths) {
        const placed = stream(spans, cw, maxH);
        if (placed.every(Boolean)) {
            const rows = Math.max(1, ...placed.map((p, i) => p.y + spans[i].h));
            if (rows <= maxH) {
                return {w: cw, h: rows, placements: Object.fromEntries(list.map((card, i) => [card.id, placed[i]]))};
            }
        }
    }
    return null;
}

/** Whether a group's members fit an area's cells, and where each goes.
 *  Preserves remembered cells and holes when `group` carries `last_expanded`. */
export function expandPlan(layout, group, rect) {
    const target = typeof group === "number" ? groupOf(layout, group) : group;
    const list = members(layout, target ?? group);
    if (rect.w < 1 || rect.h < 1) {
        return {valid: false, placements: Object.fromEntries(list.map(card => [card.id, null]))};
    }
    if (target?.last_expanded) {
        const planned = planExpand(layout, target, {maxW: rect.w, maxH: rect.h});
        if (planned && planned.w <= rect.w && planned.h <= rect.h) {
            return {valid: true, placements: planned.placements};
        }
        return {valid: false, placements: Object.fromEntries(list.map(card => [card.id, null]))};
    }
    const places = stream(list.map(card => card.span), rect.w, rect.h);
    const placements = Object.fromEntries(list.map((card, index) => [card.id, places[index]]));
    return {valid: places.every(Boolean), placements};
}

/** The first `span` of free cells on the whole canvas, reading row by row. */
export function firstFreeRect(layout, span) {
    return scanGrid({w: layout.columns, h: layout.rows}, null, (x, y) => {
        const rect = {x, y, ...span};
        return validGroup(layout, rect) ? rect : null;
    });
}

/**
 * The folder stacking a dragged card onto `target` makes. The target keeps its
 * cell where it can: a 2×2 folder is tried in the four positions that keep
 * the target inside, then a 1×1 one on the target's own cell.
 */
export function stackCandidate(layout, dragged, target) {
    if (!target || target.id === dragged.id) return null;
    const {x, y} = target.place;
    const rest = {...layout, cards: layout.cards.filter(card => card.id !== dragged.id && card.id !== target.id)};
    // `[dx, dy]` puts the target in tile `index` of the folder.
    for (const [dx, dy] of [[0, 0], [-1, 0], [0, -1], [-1, -1]]) {
        const rect = {x: x + dx, y: y + dy, w: 2, h: 2};
        if (validGroup(rest, rect, null, "large")) {
            // The target leads unless it would have to move out of the first tile.
            return {mode: "large", rect, members: dx || dy ? [dragged.id, target.id] : [target.id, dragged.id]};
        }
    }
    const rect = {x, y, w: 1, h: 1};
    return validGroup(rest, rect, null, "compact") ? {mode: "compact", rect, members: [target.id, dragged.id]} : null;
}

/** The shape a folder comes back at, anchored at its current top-left cell. */
export function expandCandidate(layout, folder) {
    if (!folder || folder.display_mode === "expanded") return null;
    const planned = planExpand(layout, folder, {maxW: layout.columns, maxH: MAX_ROWS});
    if (!planned) return null;
    return {x: folder.rect.x, y: folder.rect.y, w: planned.w, h: planned.h};
}

/** Reuse the bottom rows, preferring the nearest column at each height. */
function extendGroupDown(layout, group, want, mode) {
    const growing = {...layout, rows: MAX_ROWS};
    const columns = Array.from({length: layout.columns - want.w + 1}, (_, x) => x)
        .sort((a, b) => Math.abs(a - want.x) - Math.abs(b - want.x));
    for (let y = Math.max(0, layout.rows - want.h + 1); y <= layout.rows && y + want.h <= MAX_ROWS; y++) {
        for (const x of columns) {
            const cand = {...want, x, y};
            if (validGroup(growing, cand, group.id, mode)) return cand;
        }
    }
    return null;
}

/** Use one shape throughout. Grow only if no existing space can hold it. */
export function modeCandidate(layout, group, mode, viewport) {
    const size = FOLDER_SIZES[mode];
    const want = size ? {...group.rect, w: size[0], h: size[1]} : expandCandidate(layout, group);
    if (!want || validGroup(layout, want, group.id, mode)) return want;
    return nearestGroupRect(layout, want, viewport, group.id, mode)
        ?? nearestGroupRect(layout, want, null, group.id, mode)
        ?? extendGroupDown(layout, group, want, mode);
}

export function scanGrid(limit, viewport, visit) {
    const xStart = Math.max(0, viewport?.x ?? 0);
    const yStart = Math.max(0, viewport?.y ?? 0);
    const xEnd = Math.min(limit.w, xStart + (viewport?.w ?? limit.w));
    const yEnd = Math.min(limit.h, yStart + (viewport?.h ?? limit.h));
    for (let y = yStart; y < yEnd; y++) {
        for (let x = xStart; x < xEnd; x++) {
            const result = visit(x, y);
            if (result) return result;
        }
    }
    return null;
}

/** A cell's place in the viewport, or anywhere once `anywhere` allows it. */
export function firstFree(layout, group, span, viewport, card, anywhere = false) {
    const limit = bounds(layout, group);
    const search = (x, y) => {
        const place = gridPlace(group, x, y);
        if (viewport && !anywhere && group == null
            && (x + span.w > viewport.x + viewport.w || y + span.h > viewport.y + viewport.h)) return null;
        return previewCard(layout, place, span, card).valid ? place : null;
    };
    return scanGrid(limit, viewport, search) ?? (anywhere && viewport ? scanGrid(limit, null, search) : null);
}

/**
 * How a planned drop proceeds. Only a drop that needs a choice comes back as
 * anything but `direct`; `existing` is an all-duplicates drop the user may
 * still add, and `rejected` is a single row with nothing to decide.
 */
export function dropOutcome(plan) {
    const {rows} = plan;
    if (!rows.length) return {kind: "rejected", status: "invalid_target"};
    if (!plan.omitted && !plan.suggestPaste && rows.every(row => row.status === "ready")) {
        return {kind: "direct"};
    }
    if (rows.length && rows.every(row => row.status === "duplicate" && row.place)) return {kind: "existing"};
    if (rows.length === 1 && rows[0].status !== "ready") {
        return {kind: "rejected", status: rows[0].status};
    }
    return {kind: "choose"};
}
