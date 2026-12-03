export const CELL = 64;
export const SINGLE = {w: 1, h: 1};
export const MAX_COLUMNS = 128;
export const MAX_ROWS = 512;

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

export const gridPlace = (group, x, y) => ({kind: "grid", group, x, y});
export const dockPlace = index => ({kind: "dock", index});
export const dockCards = layout => layout.cards.filter(card => card.place.kind === "dock")
    .sort((a, b) => a.place.index - b.place.index);
export const overlaps = (a, b) => a.x < b.x + b.w && b.x < a.x + a.w
    && a.y < b.y + b.h && b.y < a.y + a.h;
const fits = (rect, w, h) => rect.x >= 0 && rect.y >= 0 && rect.w > 0 && rect.h > 0
    && rect.x + rect.w <= w && rect.y + rect.h <= h;

export function bounds(layout, group) {
    if (group == null) return {w: layout.columns, h: layout.rows};
    const rect = layout.groups.find(item => item.id === group)?.rect;
    return rect ? {w: rect.w, h: rect.h - 1} : {w: 0, h: 0};
}

export function positionRect(layout, place, span) {
    const group = layout.groups.find(item => item.id === place.group);
    return {x: place.x + (group?.rect.x ?? 0), y: place.y + (group ? group.rect.y + 1 : 0), ...span};
}

export function previewCard(layout, place, span, card = null, swap = false) {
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

export function validGroup(layout, rect, id = null) {
    return rect.h >= 2 && fits(rect, layout.columns, layout.rows)
        && !layout.groups.some(group => group.id !== id && overlaps(rect, group.rect))
        && layout.cards.every(card => {
            if (card.place.kind !== "grid") return true;
            const cardRect = {...card.place, ...card.span};
            if (card.place.group == null) return !overlaps(rect, cardRect);
            return card.place.group !== id || fits(cardRect, rect.w, rect.h - 1);
        });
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

export function groupCandidate(layout, viewport) {
    for (const span of [{w: 3, h: 3}, {w: 2, h: 2}, {w: 1, h: 2}]) {
        const candidate = scanGrid({w: layout.columns, h: layout.rows}, viewport, (x, y) => {
            const rect = {x, y, ...span};
            return validGroup(layout, rect) && x + span.w <= viewport.x + viewport.w
                && y + span.h <= viewport.y + viewport.h ? rect : null;
        });
        if (candidate) return candidate;
    }
    return {x: viewport.x, y: viewport.y, w: 3, h: 3};
}

export function dissolvePlan(layout, group) {
    const members = layout.cards.filter(card => card.place.group === group.id)
        .sort((a, b) => b.span.w * b.span.h - a.span.w * a.span.h);
    const outside = layout.cards.filter(card => card.place.group !== group.id);
    const rest = {...layout, groups: layout.groups.filter(item => item.id !== group.id), cards: [...outside]};
    const placements = {};
    let valid = true;
    for (const card of members) {
        const original = positionRect(layout, card.place, {});
        const place = gridPlace(null, original.x, original.y);
        const candidate = previewCard(rest, place, card.span).valid
            ? place : firstFree(rest, null, card.span);
        valid = valid && !!candidate;
        placements[card.id] = candidate ?? place;
        if (candidate) rest.cards.push({...card, place: candidate});
    }
    return {rest, outside, members, placements, valid};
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
