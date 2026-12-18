import {hideQuickPanelMenu, showQuickPanelMenu} from "../shared/api.js";
import {EVENTS} from "../shared/event-names.js";
import {listen} from "../shared/tauri.js";
import * as view from "./view.js";

/**
 * A row is `{label, run, danger, disabled, key}` or `{separator: true}`. A row
 * that carries `pending` — a promise of the rows that take its place — is shown
 * at once with its own label and swapped in when they arrive, so the rest of the
 * menu never waits on it (the content-action catalog is read from the backend).
 * A row's `key` names what it does; the menu window keeps the keyboard on the
 * row with the same key when it is drawn again, wherever that row has moved to.
 * `onClose` runs each time the current menu ends (item chosen, dismissed, or
 * replaced by the next one).
 */
export async function attachMenu({state, itemsFor, isCurrent, allowed, onError, onClose, idle}) {
    let menu;
    let serial = 0;
    const target = {target: "quick-panel"};

    function close() {
        if (!menu) return false;
        const {id} = menu;
        menu = null;
        onClose?.();
        void hideQuickPanelMenu(id).catch(() => {});
        return true;
    }

    /** The rows to draw: no separator at either end, and never two in a row. */
    function tidy(items) {
        const kept = [];
        for (const item of items) {
            if (item.separator && (!kept.length || kept.at(-1).separator)) continue;
            kept.push(item);
        }
        if (kept.at(-1)?.separator) kept.pop();
        return kept;
    }

    function show(token, anchor) {
        const stamp = {menuId: token.id, generation: token.generation, keyboard: token.keyboard};
        const payload = token.items.map(item => item.separator
            ? {separator: true, ...stamp}
            : {label: item.label, danger: item.danger, disabled: item.disabled, key: item.key, ...stamp});
        const rows = token.items.filter(item => !item.separator);
        // The window is sized for the words alone: a little past the longest line.
        const width = Math.min(330, Math.max(174, ...rows.map(({label}) => label.length * 13 + 48)));
        const height = rows.length * 31 + (token.items.length - rows.length) * 9 + 14;
        void showQuickPanelMenu(width, height, payload, token.epoch,
            anchor ? [anchor.left, anchor.bottom] : null).catch(error => {
            // A later showing of the same menu owns its errors.
            if (menu !== token || token.generation !== stamp.generation) return;
            close();
            onError(error);
        });
    }

    /** Put the rows a pending item was waiting for in its place and show the menu again. */
    async function fill(token, at, anchor) {
        let rows = [];
        try {
            rows = await token.items[at].pending;
            if (!Array.isArray(rows)) rows = [];
        } catch {
            rows = [];
        }
        if (menu !== token) return;
        token.items = tidy([...token.items.slice(0, at), ...rows, ...token.items.slice(at + 1)]);
        token.generation = ++serial;
        show(token, anchor);
    }

    async function open(event, keyboard) {
        const request = state().epoch;
        // An inline rename commits when this menu takes the window's focus.
        // Wait for that commit so the items come from the resulting layout.
        await idle?.();
        if (!isCurrent(request) || !event.target.isConnected || !allowed()) return;
        // A folder's more tile and its empty cells open the folder's own menu.
        // A group's heading is asked about like its members are, so a folder's
        // name and an area's name both open the group's own menu.
        const object = event.target.closest("[data-object],[data-resize-group],[data-sidebar-item],[data-group],[data-folder]");
        const id = Number(object?.dataset.object ?? object?.dataset.resizeGroup
            ?? object?.dataset.group ?? object?.dataset.folder) || null;
        const shelf = object?.dataset.sidebarItem;
        // A card can be on show twice, in a folder and in its flyout: act on the one asked.
        const scope = object?.closest("#popover") ?? document;
        const current = state();
        // The menu this right-click replaces ends before the items are built:
        // what the new menu locks must survive the old menu's parting unlock.
        close();
        const items = tidy(itemsFor(id, event));
        if (!items.length) return;
        event.preventDefault();
        if (id && !keyboard) view.focusObject(id, scope);
        if (shelf && !keyboard) object.focus({preventScroll: true});
        const token = {
            id: `quick-panel:${current.epoch}:${++serial}`,
            epoch: current.epoch, revision: current.layout?.revision,
            generation: serial, object: id, scope, shelf, shelfRevision: object?.dataset.sidebarRevision,
            // A stashed image or a note a menu is about is either a card in the list or the preview showing it.
            shelfRoot: shelf ? object.closest("#sidebar-scroll, .qp-preview-pane") : null,
            keyboard, items,
        };
        menu = token;
        const anchor = keyboard && object ? object.getBoundingClientRect() : null;
        show(token, anchor);
        const loading = items.findIndex(item => item.pending);
        if (loading !== -1) void fill(token, loading, anchor);
    }

    await Promise.all([
        listen(EVENTS.CONTEXT_MENU_ACTION, ({payload}) => {
            const token = menu;
            if (!token || payload?.menuId !== token.id || payload.generation !== token.generation) return;
            menu = null;
            onClose?.();
            if (!isCurrent(token.epoch)) return;
            if (token.shelf) {
                // The item is a card in the list, or the preview showing a stashed image or a note.
                const selector = `[data-sidebar-item="${CSS.escape(token.shelf)}"]`;
                const {shelfRoot} = token;
                const current = shelfRoot?.matches(selector) ? shelfRoot : shelfRoot?.querySelector(selector);
                // Gone, or not the copy of what the menu was opened on: nothing is done to it.
                if (!current || current.dataset.sidebarRevision !== token.shelfRevision) return;
                // A card takes the keyboard back before the action runs. The
                // preview leaves it where the menu found it, and hands it back
                // to the card when it closes.
                if (!shelfRoot?.classList.contains("qp-preview-pane")) current.focus({preventScroll: true});
            } else if (token.revision !== state().layout?.revision) return;
            const item = token.items[payload.actionId];
            if (!item?.run || item.disabled) return;
            if (token.object) view.focusObject(token.object, token.scope);
            void item.run();
        }, target),
        listen(EVENTS.CONTEXT_MENU_CLOSED, ({payload}) => {
            if (menu?.id !== payload?.menuId) return;
            menu = null;
            onClose?.();
        }, target),
    ]);

    document.addEventListener("contextmenu", event => {
        event.preventDefault();
        open(event, false);
    });
    document.addEventListener("keydown", event => {
        if (event.key !== "ContextMenu" && !(event.shiftKey && event.key === "F10")) return;
        event.preventDefault();
        open(event, true);
    });
    document.addEventListener("pointerdown", close);
    return {close, isOpen: () => !!menu};
}
