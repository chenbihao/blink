// Cards this device has nothing to open, and how a review of them chooses
// what each could be bound to.

import {dockCards} from "./layout.js";

/**
 * Whether this device has nothing to open the card with: nothing was ever
 * bound here, or what it is bound to failed to open. A card whose shared
 * target waits for a review is not one of them: the review comes first, and
 * may give it a binding.
 */
export function needsMatch(layout, failed, card) {
    if (failed.has(card.id)) return true;
    return !layout.bindings[card.id] && !layout.sync?.targets?.[card.id]?.pending;
}

/**
 * Every card on the panel this device has nothing to open, across the
 * workspaces and the Dock, in the order they are laid out.
 */
export function matchable(layout, failed) {
    if (!layout) return [];
    const first = layout.workspaces?.[0]?.id ?? 1;
    const of = workspace => layout.cards
        .filter(card => card.place.kind === "grid" && (card.place.workspace ?? first) === workspace.id)
        .sort((a, b) => a.place.y - b.place.y || a.place.x - b.place.x);
    return [...(layout.workspaces ?? [{id: first}]).flatMap(of), ...dockCards(layout)]
        .filter(card => needsMatch(layout, failed, card));
}

/**
 * The candidate a review lists as chosen already: the only one with the card's
 * own name. Where there are several as sure as each other, or none, the user
 * chooses.
 */
export function suggestedChoice(suggestions) {
    const exact = suggestions.flatMap((suggestion, index) => suggestion.confidence === "exact" ? [index] : []);
    return exact.length === 1 ? exact[0] : -1;
}

/**
 * Run `task` for each item with at most `atOnce` of them in flight, and
 * resolve once every one has settled. A task that throws ends the run.
 */
export async function eachLimit(items, atOnce, task) {
    let next = 0;
    await Promise.all(Array.from({length: Math.min(atOnce, items.length)}, async () => {
        while (next < items.length) {
            const index = next++;
            await task(items[index], index);
        }
    }));
}
