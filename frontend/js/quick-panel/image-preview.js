import {getQuickPanelImage} from "../shared/api.js";
import {createImageViewer} from "../shared/image-viewer.js";
import {button, byId} from "./view.js";
import {tr} from "./strings.js";

const preview = byId("image-preview");
const frame = byId("preview-image-frame");
const title = byId("preview-image-title");
const tools = byId("preview-image-actions");
const failureRow = byId("preview-image-failure");
const closeButton = byId("preview-image-close");
const root = document.documentElement;
const column = byId("sidebar");
const imageKey = ({id, version}) => `${id}:${version}`;
export const imageTitle = image => tr("imageTitle", image);

// How long the pointer rests on a card before its image shows, and how long
// it may be off a hovered preview before that closes.
const SHOW_DELAY = 180;
const LEAVE_DELAY = 240;
// The thumbnails kept in memory for the list and for hovering.
const THUMBNAILS = 24;
// The narrowest a preview is drawn — its tools have to stay on show — and the
// most one that only follows the pointer takes, so the layout stays in view.
const MIN_WIDTH = 210;
const HOVER_WIDTH = 390;

/**
 * How wide the preview of an image is (0.31.10): as wide as its picture is tall,
 * in the picture's own proportion, within the room the panel leaves beside the
 * column. A preview opened on purpose may take all of that room, so a large
 * picture has the space to be looked at; one that follows the pointer keeps to a
 * modest share. `tall` is the height the frame has and `room` the width there
 * is, both without what the preview draws around the frame.
 */
export function previewWidth(image, locked, {tall, room}) {
    const proportion = image.width > 0 && image.height > 0 ? image.width / image.height : 1;
    const limit = Math.max(MIN_WIDTH, locked ? room : Math.min(room, HOVER_WIDTH));
    return Math.round(Math.min(limit, Math.max(MIN_WIDTH, tall * proportion)));
}

/**
 * The preview of a stashed image, over the grid beside the list.
 *
 * Hovering a card shows its thumbnail in the shared image viewer; opening a
 * preview on purpose (a click, or Preview in the menu) keeps it on screen and
 * reads the original. If the original cannot be read the thumbnail stays and
 * the preview offers to try again.
 *
 * Copying the image and the way back to the desktop are in the title bar with
 * the close button: a long title or a narrow window gives up its own room, never
 * theirs. What went wrong with a picture is said under it, beside the way to try
 * again.
 *
 * What the panel does around it is the sidebar's: `act` runs an action on the
 * image, `focus` returns the keyboard to the list once the preview closes,
 * `visible` says whether the image is on show on the desktop, and
 * `isDialogOpen` whether a dialog has the panel.
 */
export function createImagePreview({epoch, act, focus, visible, isDialogOpen}) {
    // The image on show and all that has been loaded for it.
    let current, hover, opening, closing;
    // The preview a menu was opened on: the image stays on show only while that menu exists.
    let menuHeld = null;
    // Whether the pointer is over the preview, and whether a drag of the picture is under way.
    let hovered = false, dragging = false;
    const thumbnails = new Map();

    /** A stashed image's thumbnail, fetched once and shared by the list and the preview. */
    function thumbnail(image) {
        const key = imageKey(image);
        if (thumbnails.has(key)) return thumbnails.get(key);
        const pending = getQuickPanelImage(epoch(), image, true).then(bytes => new Blob([bytes], {type: "image/png"}));
        thumbnails.set(key, pending);
        if (thumbnails.size > THUMBNAILS) thumbnails.delete(thumbnails.keys().next().value);
        void pending.catch(() => {
            if (thumbnails.get(key) === pending) thumbnails.delete(key);
        });
        return pending;
    }

    /** Let a loaded picture go: nothing refers to its bytes after this. */
    function release(img) {
        img.onload = img.onerror = null;
        URL.revokeObjectURL(img.src);
    }

    /** Read `bytes` as a picture. Whoever asked lets it go with `release`. */
    function decode(bytes) {
        return new Promise((resolve, reject) => {
            const img = new Image();
            img.alt = "";
            img.onload = () => resolve(img);
            img.onerror = () => {
                release(img);
                reject(new Error("image_decode_failed"));
            };
            img.src = URL.createObjectURL(bytes);
        });
    }

    // A result is its preview's only while that preview is on show in the session that asked.
    const stale = token => current !== token || epoch() !== token.epoch;

    /**
     * Draw the preview to the width its picture and the room there is make it.
     * The notice at the foot of the panel stops short of the preview, so it reads
     * that width from the root.
     */
    function size(token) {
        const content = preview.parentElement;
        // What the preview draws around its frame: its padding and its border.
        const around = preview.offsetWidth - frame.offsetWidth;
        if (!content || !(frame.clientHeight > 0) || !(around > 0)) return;
        // The room is what lies between the content's edge and the column, which
        // begins where the margin before its list does.
        const lead = parseFloat(globalThis.getComputedStyle?.(column)?.marginInlineStart) || 0;
        const room = column.getBoundingClientRect().left - lead - content.getBoundingClientRect().left - around;
        const width = previewWidth(token.image, token.locked, {tall: frame.clientHeight, room}) + around;
        root.style.setProperty("--qp-preview-width", `${width}px`);
    }

    /** Draw the picture to the room the frame has now, less what the viewer takes around it. */
    function fit(token) {
        // The frame's room follows the preview's width, so that is settled first.
        size(token);
        const room = [frame.clientWidth, frame.clientHeight];
        if (!token.viewer || (token.room && room[0] === token.room[0] && room[1] === token.room[1])) return;
        // The caption under the picture, and the space above it: a margin is
        // not part of the caption's own height, so the whole viewer is measured.
        const chrome = (token.viewer.root.offsetHeight ?? 0) - (token.viewer.viewport.offsetHeight ?? 0);
        token.room = room;
        token.viewer.refit(room[0], Math.max(1, room[1] - chrome));
    }

    /** Put a loaded picture in the frame. */
    function mount(token, img) {
        token.picture = img;
        token.viewer = createImageViewer(img, {
            width: frame.clientWidth, maxHeight: frame.clientHeight,
            // A thumbnail's pixels are not the image's: how much of the image is
            // on show is worth saying only once the original is.
            describe: scale => [token.shown === "original" ? `${Math.round(scale * 100)}%` : "", tr("imageControls")],
            onDragStart() { dragging = true; clearTimeout(opening); clearTimeout(closing); },
            // The drag is over: a hovered preview goes back to closing by itself.
            onDragEnd() { dragging = false; if (!hovered) leave(); },
        });
        frame.replaceChildren(token.viewer.root);
        fit(token);
    }

    /** The picture on show, and everything still loading for it, is dropped. */
    function drop() {
        const token = current;
        current = null;
        token?.viewer?.dispose();
        if (token?.picture) release(token.picture);
        frame.replaceChildren();
        tools.replaceChildren();
        failureRow.replaceChildren();
        failureRow.hidden = true;
        preview.removeAttribute("data-failed");
    }

    /** Read the picture again, in the preview's own way. */
    function retry(token) {
        if (stale(token)) return;
        if (token.picture) return void loadOriginal(token);
        void showThumbnail(token);
        // Only a preview opened on purpose reads the original.
        if (token.locked) void loadOriginal(token);
    }

    /** What can be done with the image on show: in the title bar, each by its icon and its name. */
    function bar(token) {
        const held = tools.contains(document.activeElement) ? document.activeElement.dataset.act : null;
        tools.replaceChildren();
        const add = (name, icon, label, run) => {
            const control = button(label, icon, false);
            control.dataset.act = name;
            control.addEventListener("click", run);
            tools.append(control);
        };
        add("copy", "copy", tr("copyImage"), () => void act(token.image, "copy"));
        // The same state the card's menu goes by: an image already on the desktop is gone to, not put back.
        token.onDesktop = visible(token.image.id);
        add("restore", token.onDesktop ? "external-link" : "pin",
            tr(token.onDesktop ? "focusDesktopImage" : "restoreDesktopImage"), () => void act(token.image, "restore"));
        if (held) (tools.querySelector(`[data-act="${held}"]`) ?? frame).focus({preventScroll: true});
    }

    /**
     * A picture that did not load is said under it with the way to try again.
     * `value` is which picture it was, or none once something is on show.
     */
    function setFailure(token, value) {
        const held = failureRow.contains(document.activeElement);
        token.failure = value;
        failureRow.hidden = !value;
        preview.toggleAttribute("data-failed", !!value);
        failureRow.replaceChildren();
        let again = null;
        if (value) {
            const note = document.createElement("span");
            note.setAttribute("role", "status");
            note.textContent = tr(value === "original" && token.picture ? "originalUnreadable" : "imageUnreadable");
            again = button(tr("retry"));
            again.dataset.act = "retry";
            again.addEventListener("click", () => retry(token));
            failureRow.append(note, again);
        }
        // The keyboard stays on the way to try again while there is one; once there
        // is not, the picture takes it.
        if (held) (again ?? frame).focus({preventScroll: true});
        // The notice takes a line of its own: the picture is drawn to what is left.
        fit(token);
    }

    async function showThumbnail(token) {
        if (token.loadingThumbnail) return;
        token.loadingThumbnail = true;
        try {
            const blob = await thumbnail(token.image);
            if (stale(token) || token.shown === "original") return;
            const img = await decode(blob);
            // The original may have got here first: the thumbnail has nothing left to show.
            if (stale(token) || token.shown === "original") return release(img);
            token.shown = "thumbnail";
            mount(token, img);
            // Once something is on show, what could not be read is said of it.
            if (token.failure === "thumbnail") setFailure(token, null);
            else if (token.failure) setFailure(token, token.failure);
        } catch {
            if (!stale(token) && token.shown !== "original" && !token.failure) setFailure(token, "thumbnail");
        } finally {
            token.loadingThumbnail = false;
        }
    }

    /** The original, for a preview opened on purpose. It takes the thumbnail's place without moving the view. */
    async function loadOriginal(token) {
        if (token.loadingOriginal) return;
        token.loadingOriginal = true;
        try {
            const bytes = await getQuickPanelImage(token.epoch, token.image, false);
            if (stale(token)) return;
            const img = await decode(new Blob([bytes], {type: "image/png"}));
            if (stale(token)) return release(img);
            const shown = token.viewer?.image;
            token.shown = "original";
            if (token.viewer) {
                token.viewer.setImage(img);
                if (shown) release(shown);
                token.picture = img;
            }
            setFailure(token, null);
            if (!token.viewer) mount(token, img);
            // A notice that went away gives the picture its line back; if
            // nothing moved, the view the user had stays as it is.
            bar(token);
            fit(token);
        } catch {
            // What there is to show stays on show: the thumbnail if it arrived, a notice otherwise.
            if (!stale(token)) setFailure(token, "original");
        } finally {
            token.loadingOriginal = false;
        }
    }

    function leave() {
        clearTimeout(opening);
        clearTimeout(closing);
        hover = null;
        // A preview that was opened on purpose, that a menu is about, or whose
        // picture is being dragged stays; a hovered one closes after a buffer.
        if (current && !current.locked && current !== menuHeld && !dragging) closing = setTimeout(() => close(), LEAVE_DELAY);
    }

    /** The keyboard goes back to the image's card unless the caller says not to. */
    function close(restoreFocus = preview.contains(document.activeElement)) {
        const token = current;
        const back = restoreFocus && token != null;
        drop();
        hover = menuHeld = null;
        clearTimeout(opening);
        clearTimeout(closing);
        preview.hidden = true;
        // Without an image on show the preview is no longer the menu's object.
        delete preview.dataset.sidebarItem;
        delete preview.dataset.sidebarRevision;
        root.style.setProperty("--qp-preview-width", "");
        if (back) focus(token.image.id);
        return token != null;
    }

    function label() {
        button(tr("close"), "x", false, closeButton);
        frame.setAttribute("aria-label", tr("previewImage"));
        if (!current) return;
        title.textContent = imageTitle(current.image);
        bar(current);
        // Said again in the language now on show.
        if (current.failure) setFailure(current, current.failure);
    }

    /** A picture takes the frame: its thumbnail, and the original only for a preview opened on purpose. */
    function present(image, locked) {
        const token = current = {image, epoch: epoch(), locked, shown: null, failure: null, viewer: null, picture: null};
        // The context menu reads the preview as the image it shows, the same
        // identity and revision a card in the list carries.
        preview.dataset.sidebarItem = `image:${image.id}`;
        preview.dataset.sidebarRevision = image.version;
        title.textContent = imageTitle(image);
        bar(token);
        // The room is settled before anything is asked for, so the preview does not
        // open at one width and change it when its picture arrives.
        fit(token);
        void showThumbnail(token);
        // Only a preview opened on purpose reads the original.
        if (locked) void loadOriginal(token);
    }

    /**
     * The same image at a new version (0.31.8): an edit of it was confirmed while it
     * was on show. The preview follows it to the new version instead of closing. What
     * was on show belongs to the version it was read for, and whatever is still loading
     * for that version is dropped as stale.
     */
    function follow(image) {
        const previous = current;
        const locked = previous.locked;
        const onFrame = frame.contains(document.activeElement);
        previous.viewer?.dispose();
        frame.replaceChildren();
        if (previous.picture) release(previous.picture);
        // The controls are left in place until `bar` draws them again, so the keyboard
        // stays on its button.
        present(image, locked);
        if (onFrame) frame.focus({preventScroll: true});
    }

    function open(image, locked = false) {
        if (!epoch() || isDialogOpen()) return;
        clearTimeout(opening);
        clearTimeout(closing);
        if (current && imageKey(current.image) === imageKey(image)) {
            if (locked && !current.locked) {
                // A hovered image made a point of: it stays, and the original is read for it.
                current.locked = true;
                closeButton.focus({preventScroll: true});
                // Opened on purpose, it may take the room a hovered one leaves to the layout.
                fit(current);
                if (current.shown !== "original") void loadOriginal(current);
            }
            return;
        }
        drop();
        preview.hidden = false;
        present(image, locked);
        if (locked) closeButton.focus({preventScroll: true});
    }

    /** Keep the image on show until the menu opened on it is done; hover closing takes over after. */
    function lock() {
        clearTimeout(closing);
        menuHeld = current;
    }

    /** The menu is gone (chosen / dismissed / replaced): hover closing applies again. */
    function unlock() {
        menuHeld = null;
        if (!hovered) leave();
    }

    function enter(image) {
        if (current?.locked || menuHeld || dragging || isDialogOpen()) return;
        clearTimeout(opening);
        clearTimeout(closing);
        const token = hover = {image, epoch: epoch()};
        opening = setTimeout(() => {
            if (hover === token && epoch() === token.epoch) open(image);
        }, SHOW_DELAY);
    }

    preview.addEventListener("pointerenter", () => {
        hovered = true;
        clearTimeout(closing);
    });
    preview.addEventListener("pointerleave", () => {
        hovered = false;
        leave();
    });
    preview.addEventListener("focusin", () => clearTimeout(closing));
    preview.addEventListener("focusout", event => {
        if (!preview.contains(event.relatedTarget)) leave();
    });
    closeButton.addEventListener("click", () => close(true));

    return {
        enter, leave, open, close, thumbnail, label, lock, unlock,
        /** The frame changed size under the preview, as after the window was resized. */
        refit() { if (current) fit(current); },
        reconcile(images) {
            if (!current) return;
            const shown = images.find(image => image.id === current.image.id);
            if (!shown) return close();
            // The same image at a new version: the preview follows it, it does not close.
            if (imageKey(shown) !== imageKey(current.image)) return void follow(shown);
            // Whether the image is on the desktop decides what the bar offers.
            if (visible(current.image.id) !== current.onDesktop) bar(current);
        },
        reset() {
            close(false);
            thumbnails.clear();
        },
    };
}
