import {getQuickPanelImage} from "../shared/api.js";
import {button, byId} from "./view.js";
import {tr} from "./strings.js";

const preview = byId("image-preview");
const frame = byId("preview-image-frame");
const title = byId("preview-image-title");
const actions = byId("preview-image-actions");
const closeButton = byId("preview-image-close");
const imageKey = ({id, version}) => `${id}:${version}`;
export const imageTitle = image => tr("imageTitle", image);

export function createImagePreview({epoch, act, focus, isDialogOpen}) {
    let current, hover, opening, closing;
    const thumbnails = new Map();

    function thumbnail(image) {
        const key = imageKey(image);
        if (thumbnails.has(key)) return thumbnails.get(key);
        const pending = getQuickPanelImage(epoch(), image, true).then(bytes => new Blob([bytes], {type: "image/png"}));
        thumbnails.set(key, pending);
        if (thumbnails.size > 24) thumbnails.delete(thumbnails.keys().next().value);
        void pending.catch(() => {
            if (thumbnails.get(key) === pending) thumbnails.delete(key);
        });
        return pending;
    }

    function clearFrame() {
        const img = frame.querySelector("img");
        if (img) URL.revokeObjectURL(img.src);
        frame.replaceChildren();
        delete frame.dataset.mode;
    }

    function showBlob(blob, mode) {
        clearFrame();
        const img = new Image();
        img.alt = "";
        img.src = URL.createObjectURL(blob);
        frame.dataset.mode = mode;
        frame.append(img);
        frame.scrollTo(0, 0);
    }

    function leave() {
        clearTimeout(opening);
        clearTimeout(closing);
        hover = null;
        if (current && !current.locked) closing = setTimeout(() => close(), 240);
    }

    function close(restoreFocus = false) {
        const wasOpen = Boolean(current);
        const id = current?.image.id;
        current = hover = null;
        clearTimeout(opening);
        clearTimeout(closing);
        preview.hidden = true;
        clearFrame();
        if (restoreFocus && id != null) focus(`image:${id}`);
        return wasOpen;
    }

    function label() {
        button(tr("close"), "x", false, closeButton);
        frame.setAttribute("aria-label", tr("previewImage"));
        if (current) {
            title.textContent = imageTitle(current.image);
            updateActions(current);
        }
    }

    function updateActions(token) {
        const original = button(tr(token.mode === "original" ? "imageFit" : "imageOriginal"));
        original.disabled = token.loading;
        original.addEventListener("click", async () => {
            token.locked = true;
            clearTimeout(closing);
            const mode = token.mode === "original" ? "fit" : "original";
            token.loading = true;
            original.disabled = true;
            try {
                const blob = mode === "fit"
                    ? await thumbnail(token.image)
                    : new Blob([await getQuickPanelImage(token.epoch, token.image, false)], {type: "image/png"});
                if (current !== token || epoch() !== token.epoch) return;
                token.mode = mode;
                showBlob(blob, mode);
            } catch {
                if (current === token && epoch() === token.epoch) {
                    clearFrame();
                    frame.textContent = tr("imageUnreadable");
                }
            } finally {
                if (current === token && epoch() === token.epoch) {
                    token.loading = false;
                    updateActions(token);
                    actions.firstElementChild?.focus({preventScroll: true});
                }
            }
        });
        const copy = button(tr("copyImage"));
        copy.addEventListener("click", () => void act(token.image, "copy"));
        const restore = button(tr("showDesktopImage"));
        restore.addEventListener("click", () => void act(token.image, "restore"));
        actions.replaceChildren(original, copy, restore);
    }

    async function open(image, locked = false) {
        if (!epoch() || isDialogOpen()) return;
        clearTimeout(opening);
        clearTimeout(closing);
        if (current && imageKey(current.image) === imageKey(image)) {
            if (locked) {
                current.locked = true;
                closeButton.focus({preventScroll: true});
            }
            return;
        }
        const token = current = {image, epoch: epoch(), locked, mode: "fit", loading: false};
        preview.hidden = false;
        clearFrame();
        label();
        if (locked) closeButton.focus({preventScroll: true});
        try {
            const blob = await thumbnail(image);
            if (current === token && epoch() === token.epoch && token.mode === "fit") showBlob(blob, "fit");
        } catch {
            if (current === token && epoch() === token.epoch && token.mode === "fit") frame.textContent = tr("imageUnreadable");
        }
    }

    function enter(image) {
        if (current?.locked || isDialogOpen()) return;
        clearTimeout(opening);
        clearTimeout(closing);
        const token = hover = {image, epoch: epoch()};
        opening = setTimeout(() => {
            if (hover === token && epoch() === token.epoch) void open(image);
        }, 180);
    }

    preview.addEventListener("pointerenter", () => clearTimeout(closing));
    preview.addEventListener("pointerleave", leave);
    preview.addEventListener("focusin", () => clearTimeout(closing));
    preview.addEventListener("focusout", event => {
        if (!preview.contains(event.relatedTarget)) leave();
    });
    closeButton.addEventListener("click", () => close(true));

    return {
        enter, leave, open, close, thumbnail, label,
        reconcile(images) {
            if (current && !images.some(image => imageKey(image) === imageKey(current.image))) close(false);
        },
        reset() {
            close(false);
            thumbnails.clear();
        },
    };
}
