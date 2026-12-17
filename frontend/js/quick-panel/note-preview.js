import {getStickyNote} from "../shared/api.js";
import {STICKY_COLORS} from "../sticky/palette.js";
import {button, byId} from "./view.js";
import {tr} from "./strings.js";

const pane = byId("note-preview");
const title = byId("preview-note-title");
const body = byId("preview-note-body");
const closeButton = byId("preview-note-close");
const root = document.documentElement;

// How long the pointer rests on a card before its note is read and shown — the
// clipboard preview's dwell — and how long it may be off the card and the pane
// before a hovered preview closes.
const SHOW_DELAY = 350;
const LEAVE_DELAY = 240;

/** How the list and the preview name a note, and the state of it that they show. */
export const noteKey = note => `note:${note.id}`;
export const noteRevision = note => JSON.stringify([note.title, note.summary, note.color, note.visible, note.revision]);

/**
 * The preview of a note in the list (0.31.10): its whole text, over the grid beside
 * the column, where an image shows its preview.
 *
 * The list has each note's title and a summary only. Hovering a card reads the note
 * after a moment and shows it; Preview in the menu keeps it on show. As with the
 * clipboard's full-text preview, the text can be scrolled and selected to copy, and
 * `Escape` closes the preview and takes the keyboard back to the card.
 *
 * The body is read for the note as the list has it. A result is shown only while it
 * is the note the pointer is on, at the revision the list shows, in the panel
 * session that asked for it: a note changed, a card changed or the panel closed
 * while it was on its way, and it is dropped. Reading is all the preview does —
 * whether the note is on the desktop is not its to change.
 *
 * What the panel does around it is the sidebar's: `focus` puts the keyboard on a
 * note's card, `reread` reads the list again, and `isDialogOpen` says whether a
 * dialog has the panel.
 */
export function createNotePreview({epoch, focus, reread, isDialogOpen}) {
    // The note on show and all that is still on its way to it.
    let shown, hover, opening, closing, serial = 0;
    // The preview a menu was opened on: it stays on show only while that menu exists.
    let menuHeld = null;
    // Whether the pointer is over the pane or over the card, and whether a selection is being dragged out.
    let hovered = false, overCard = false, selecting = false;

    // A result belongs to the preview that asked for it only while that is what is on
    // show, in the session that asked.
    const live = token => token.serial === serial && token.epoch === epoch();

    /** What the pane says: the note's text, or — while it cannot — that it is on its way or could not be read. */
    function say(state, text = "") {
        // Text that changed under the reader stays where they were in it.
        const top = body.scrollTop;
        body.dataset.state = state;
        body.textContent = state === "text" ? text
            : tr(state === "loading" ? "noteLoading" : state === "missing" ? "noteMissing" : "blankNote");
        body.scrollTop = top;
    }

    /**
     * The note takes the pane. `keep` leaves the text on show while the note is read
     * again: a preview following the note to a new revision does not blink.
     */
    function show(note, locked, keep = false) {
        const token = shown = {note, locked, serial: ++serial, epoch: epoch()};
        hover = null;
        // The pane is drawn in the note's colour, as the note's card in the list is: the palette
        // sets those colours on the colour class, which only a card carried until now.
        pane.className = `qp-note-preview qp-preview-pane color-${STICKY_COLORS.includes(note.color) ? note.color : "theme"}`;
        // The context menu reads the preview as the note it shows, with the identity
        // and the revision a card in the list carries.
        pane.dataset.sidebarItem = noteKey(note);
        pane.dataset.sidebarRevision = noteRevision(note);
        title.textContent = note.title || tr("blankNote");
        pane.hidden = false;
        if (!keep) say("loading");
        // The notice at the foot of the panel stops short of the preview: it reads the width from the root.
        root.style.setProperty("--qp-preview-width", `${pane.offsetWidth}px`);
        void read(token);
    }

    async function read(token) {
        let note;
        try {
            note = await getStickyNote(token.note.id);
        } catch {
            if (live(token)) say("missing");
            return;
        }
        if (!live(token)) return;
        if (!note) return close();
        // The note is at another revision than the list showed it: this is not the text
        // the card says is there. The list is read again, and the preview follows.
        // The entity comes as it is serialized, `updatedAt` in camelCase; read as anything
        // else, every note is at "another" revision, and nothing is ever shown.
        if (note.updatedAt !== token.note.revision) return reread();
        say(note.content.trim() ? "text" : "blank", note.content);
    }

    /** The same note as it is now: its text changed while it was on show. What was still on its way for the text that was is dropped. */
    function follow(note) {
        show(note, shown.locked, body.dataset.state === "text");
    }

    /** A hovered preview goes once the pointer has had a moment to reach it or its card. */
    function scheduleClose() {
        clearTimeout(closing);
        if (!shown || shown.locked || menuHeld || selecting || hovered || overCard) return;
        closing = setTimeout(() => close(), LEAVE_DELAY);
    }

    function enter(note) {
        if (shown?.locked || menuHeld || selecting || isDialogOpen()) return;
        overCard = true;
        clearTimeout(opening);
        clearTimeout(closing);
        if (shown?.note.id === note.id) return;
        const token = hover = {note};
        opening = setTimeout(() => {
            if (hover === token && epoch()) show(note, false);
        }, SHOW_DELAY);
    }

    function leave() {
        clearTimeout(opening);
        hover = null;
        overCard = false;
        scheduleClose();
    }

    function open(note) {
        if (!epoch() || isDialogOpen()) return;
        clearTimeout(opening);
        clearTimeout(closing);
        hover = null;
        if (shown?.note.id === note.id) shown.locked = true;
        else show(note, true);
        closeButton.focus({preventScroll: true});
    }

    /** The keyboard goes back to the note's card unless the caller says not to. */
    function close(restoreFocus = pane.contains(document.activeElement)) {
        const token = shown;
        const back = restoreFocus && token != null;
        shown = hover = menuHeld = null;
        hovered = overCard = selecting = false;
        ++serial;
        clearTimeout(opening);
        clearTimeout(closing);
        pane.hidden = true;
        // Without a note on show the preview is no longer the menu's object.
        delete pane.dataset.sidebarItem;
        delete pane.dataset.sidebarRevision;
        body.textContent = "";
        delete body.dataset.state;
        root.style.setProperty("--qp-preview-width", "");
        if (back) focus(token.note.id);
        return token != null;
    }

    function label() {
        button(tr("close"), "x", false, closeButton);
        pane.setAttribute("aria-label", tr("previewNote"));
        if (!shown) return;
        title.textContent = shown.note.title || tr("blankNote");
        // What it says while there is no text to show is said again in the language now on show.
        if (body.dataset.state !== "text") say(body.dataset.state);
    }

    /** Keep the note on show until the menu opened on it is done; hover closing takes over after. */
    function lock() {
        clearTimeout(closing);
        menuHeld = shown;
    }

    /** The menu is gone (chosen / dismissed / replaced): hover closing applies again. */
    function unlock() {
        menuHeld = null;
        scheduleClose();
    }

    pane.addEventListener("pointerenter", () => {
        hovered = true;
        clearTimeout(opening);
        clearTimeout(closing);
    });
    pane.addEventListener("pointerleave", () => {
        hovered = false;
        scheduleClose();
    });
    // Selecting text takes the pointer off whatever it rested on. That is not leaving.
    pane.addEventListener("pointerdown", event => {
        if (event.button !== 0) return;
        clearTimeout(opening);
        clearTimeout(closing);
        selecting = true;
    });
    const selected = () => {
        if (!selecting) return;
        selecting = false;
        scheduleClose();
    };
    document.addEventListener("pointerup", selected);
    document.addEventListener("pointercancel", selected);
    pane.addEventListener("focusin", () => clearTimeout(closing));
    pane.addEventListener("focusout", event => {
        if (!pane.contains(event.relatedTarget)) scheduleClose();
    });
    // Keys over the text are the text's: choosing, copying and reading it scroll it,
    // and never act on the panel around it. Escape hands the keyboard back to the card.
    pane.addEventListener("keydown", event => {
        if (event.isComposing || event.keyCode === 229) return;
        const command = event.ctrlKey || event.metaKey;
        const key = event.key.toLowerCase();
        if (["Control", "Shift", "Meta", "ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End",
            "PageUp", "PageDown"].includes(event.key) || (command && ["a", "c"].includes(key))) {
            event.stopPropagation();
            // All of the note, and nothing but it.
            if (command && key === "a") {
                event.preventDefault();
                window.getSelection?.()?.selectAllChildren(body);
            }
        } else if (event.key === "Escape") {
            event.preventDefault();
            event.stopPropagation();
            close(true);
        }
    });
    pane.addEventListener("wheel", event => event.stopPropagation(), {passive: true});
    closeButton.addEventListener("click", () => close(true));

    return {
        enter, leave, open, close, label, lock, unlock,
        /** The window changed size under the preview: the width it was drawn at is said again. */
        refit() {
            if (shown) root.style.setProperty("--qp-preview-width", `${pane.offsetWidth}px`);
        },
        /** The list as it was read again: a note that changed is followed, one that is gone is let go. */
        reconcile(notes) {
            for (const token of [hover, shown].filter(Boolean)) {
                const now = notes.find(note => note.id === token.note.id);
                if (!now) {
                    if (token === shown) close();
                    else leave();
                } else if (now.revision !== token.note.revision) {
                    // Its text is another than the one on show or on its way.
                    if (token === shown) follow(now);
                    else token.note = now;
                } else if (noteRevision(now) !== noteRevision(token.note)) {
                    // Only where it is, or how it is named, changed: the text on show is still its.
                    token.note = now;
                    if (token === shown) pane.dataset.sidebarRevision = noteRevision(now);
                }
            }
        },
        /** Escape closes the preview; whether there was one to close is for the caller to know. */
        escape() {
            if (!shown) return false;
            close(true);
            return true;
        },
        reset() { close(false); },
    };
}
