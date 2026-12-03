import {hideQuickPanelMenu, showQuickPanelMenu} from "../shared/api.js";
import {EVENTS} from "../shared/event-names.js";
import {listen} from "../shared/tauri.js";
import * as view from "./view.js";

export async function attachMenu({state, itemsFor, isCurrent, allowed, onError, idle}) {
    let menu;
    let serial = 0;
    const target = {target: "quick-panel"};

    function close() {
        if (!menu) return false;
        const {id} = menu;
        menu = null;
        void hideQuickPanelMenu(id).catch(() => {});
        return true;
    }

    async function open(event, keyboard) {
        // An inline rename commits when this menu takes the window's focus.
        // Wait for that commit so the items come from the resulting layout.
        await idle?.();
        if (!allowed()) return;
        // A folder's more tile and its empty cells open the folder's own menu.
        const object = event.target.closest("[data-object],[data-resize-group],[data-sidebar-item],[data-folder]");
        const id = Number(object?.dataset.object ?? object?.dataset.resizeGroup ?? object?.dataset.folder) || null;
        const shelf = object?.dataset.sidebarItem;
        // A card can be on show twice, in a folder and in its flyout: act on the one asked.
        const scope = object?.closest("#popover") ?? document;
        const current = state();
        const items = itemsFor(id, event);
        if (!items.length) return;
        event.preventDefault();
        close();
        if (id && !keyboard) view.focusObject(id, scope);
        if (shelf && !keyboard) object.focus({preventScroll: true});
        const token = {
            id: `quick-panel:${current.epoch}:${++serial}`,
            epoch: current.epoch, revision: current.layout?.revision,
            generation: serial, object: id, scope, shelf, shelfRevision: object?.dataset.sidebarRevision, items,
        };
        menu = token;
        const anchor = keyboard && object ? object.getBoundingClientRect() : null;
        const payload = items.map(({label, danger}) => ({
            label, danger, menuId: token.id, generation: token.generation, keyboard,
        }));
        const width = Math.min(330, Math.max(174, ...payload.map(({label}) => label.length * 13 + 48)));
        void showQuickPanelMenu(width, items.length * 31 + 14, payload, current.epoch,
            anchor ? [anchor.left, anchor.bottom] : null).catch(error => {
            if (menu !== token) return;
            close();
            onError(error);
        });
    }

    await Promise.all([
        listen(EVENTS.CONTEXT_MENU_ACTION, ({payload}) => {
            const token = menu;
            if (!token || payload?.menuId !== token.id || payload.generation !== token.generation) return;
            menu = null;
            if (!isCurrent(token.epoch)) return;
            if (token.shelf) {
                const current = document.querySelector(`[data-sidebar-item="${CSS.escape(token.shelf)}"]`);
                if (!current || current.dataset.sidebarRevision !== token.shelfRevision) return;
                current.focus({preventScroll: true});
            } else if (token.revision !== state().layout?.revision) return;
            const item = token.items[payload.actionId];
            if (!item) return;
            if (token.object) view.focusObject(token.object, token.scope);
            void item.run();
        }, target),
        listen(EVENTS.CONTEXT_MENU_CLOSED, ({payload}) => {
            if (menu?.id !== payload?.menuId) return;
            menu = null;
        }, target),
    ]);

    document.addEventListener("contextmenu", event => {
        event.preventDefault();
        open(event, false);
    });
    document.addEventListener("keydown", event => {
        if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) open(event, true);
    });
    document.addEventListener("pointerdown", close);
    return close;
}
