// The folder flyout: what a folder holds, opened over the panel from its tile
// or name. A click launches, arrow keys move between tiles, Escape or a click
// elsewhere closes it, and a tile dragged out of it lands on the grid.

import * as view from "./view.js";
import {groupOf, isFolder, shownMembers} from "./layout.js";
import {groupName} from "./labels.js";
import {closePopover, isPopoverOpen, openPopover} from "./popover.js";

export function createFolders({state, usage, failed, opening}) {
    const popover = view.popover;
    const body = view.byId("popover-body");
    let open = null;
    let focused = 0;
    // The press whose click closed the flyout by dismissing it, so that the
    // click does not open it again.
    let dismissed = null;
    let pressed = -Infinity;
    document.addEventListener("pointerdown", () => { pressed = performance.now(); }, true);

    body.addEventListener("focusin", event => {
        if (event.target.dataset.index != null) focused = Number(event.target.dataset.index);
    });
    // Like a menu, the flyout goes away once the keyboard leaves it.
    popover.addEventListener("focusout", event => {
        if (open != null && event.relatedTarget != null && !popover.contains(event.relatedTarget)) closePopover();
    });

    const tiles = () => [...body.querySelectorAll("[data-index]")];
    function focusTile(index) {
        const list = tiles();
        list[Math.max(0, Math.min(index, list.length - 1))]?.focus({preventScroll: true});
    }

    /** Show the folder's members. `resume` keeps the tile that had focus, for a rebuild after a render. */
    function show(id, resume = false) {
        const {layout} = state();
        const group = layout && groupOf(layout, id);
        if (!isFolder(group)) return;
        const list = shownMembers(layout, group, usage());
        const current = Math.max(0, Math.min(focused, list.length - 1));
        openPopover({
            anchor: view.grid.querySelector(`[data-folder="${id}"]`),
            // Return to the shared heading even after the board is redrawn.
            focus: view.groupNode(id),
            title: groupName(layout, group), kind: "folder", cancel: false, autofocus: !resume,
            onClose: () => {
                // Dismissed by a press on the folder's own tile, the click that
                // ends that press would open the flyout right back.
                dismissed = Math.abs(performance.now() - pressed) < 80 ? {id: open, pressed} : null;
                open = null;
                view.setFolderOpen(null);
            },
            build({body}) {
                const grid = document.createElement("div");
                grid.className = "qp-folder-view";
                // Up to four tiles a row; fewer members make a narrower flyout.
                grid.style.setProperty("--cols", Math.min(4, list.length));
                list.forEach((card, index) => {
                    const tile = view.cardButton(card, layout, failed(), opening());
                    tile.classList.add("qp-tile");
                    tile.dataset.index = index;
                    tile.tabIndex = index === current ? 0 : -1;
                    grid.append(tile);
                });
                body.append(grid);
            },
        });
        // Set once open. Replacing a flyout that is already open finishes the
        // one before it, and that onClose clears the folder that was open.
        open = id;
        view.setFolderOpen(id);
        // A blur behind the flyout misrenders at fractional scale factors, so there it is solid.
        popover.toggleAttribute("data-solid", !Number.isInteger(devicePixelRatio));
        if (resume) focusTile(current);
    }

    /** Call after every render: the flyout's anchor is a new node and its folder may have changed. */
    function rendered() {
        if (open == null) return;
        const {layout} = state();
        const group = layout && groupOf(layout, open);
        // Dissolved, or an area now: there is nothing left to show.
        if (!isFolder(group)) { closePopover(); return; }
        if (!isPopoverOpen()) {
            open = null;
            view.setFolderOpen(null);
            return;
        }
        show(group.id, popover.contains(document.activeElement));
    }

    /** Put focus back in the flyout after an edit, on `id`'s tile or the one that took its place. */
    function restore(id) {
        const tile = id != null && body.querySelector(`[data-object="${id}"]`);
        focusTile(tile ? Number(tile.dataset.index) : focused);
    }

    return {
        isOpen: () => open != null,
        show,
        toggle(id) {
            if (open === id && isPopoverOpen()) closePopover();
            else if (dismissed?.id !== id || dismissed.pressed !== pressed) {
                // Native Escape restores the element focused when the popover opened.
                view.groupNode(id)?.focus({preventScroll: true});
                show(id);
            }
        },
        rendered,
        restore,
        navigate: event => open != null && view.navigate(event, popover),
    };
}
