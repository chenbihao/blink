import {
    actOnQuickPanelImage, createStickyNote, editQuickPanelSidebar, getContentActions, getQuickPanelSidebar,
    hideQuickPanel, openContentEditor, removeStickyNote, showStickyWindow,
} from "../shared/api.js";
import {commandErrorText, listen, normalizeError} from "../shared/tauri.js";
import {EVENTS} from "../shared/event-names.js";
import {getLang, t} from "../i18n/index.js";
import {renderKey} from "../shared/kbd.js";
import {STICKY_COLORS} from "../sticky/palette.js";
import {
    CONTENT_ACTION, contentFailedLabel, contentLoadingLabel, contentMenuRows, oneLine, panelImageContent, recognizedNotice,
    runContentActionOn,
} from "../shared/content-menu.js";
import {button, byId, feedback, narrow as windowIsNarrow} from "./view.js";
import {confirmPanelAction, error as dialogError, isOpen} from "./dialogs.js";
import {createImagePreview, imageTitle} from "./image-preview.js";
import {createNotePreview, noteKey, noteRevision} from "./note-preview.js";
import {tr} from "./strings.js";

/** Recognized text shown in the one-line summary; the rest is on the clipboard and in the editor. */
const RECOGNIZED_PREVIEW = 40;
const imageKey = ({id, version}) => `${id}:${version}`;
/** The number that chooses a column while `Alt` is held, as a tool's does on the screenshot toolbar. */
const SHORTCUT = {images: "1", notes: "2"};
const COLUMN = Object.fromEntries(Object.entries(SHORTCUT).map(([key, number]) => [number, key]));

/** The number in the corner of a tab, for whoever holds `Alt`. It is decoration: the tab itself says the shortcut. */
function hint(number, control) {
    const badge = renderKey(number);
    badge.classList.add("kbd-hint");
    badge.setAttribute("aria-hidden", "true");
    control.append(badge);
}

/** What a failure from the host is called in the panel, by the code it answers with. */
const SAID = {
    sidebar_conflict: "sidebarChanged", sidebar_missing: "sidebarChanged",
    note_hide_failed: "noteHideFailed", note_save_failed: "noteSaveFailed", note_show_failed: "noteShowFailed",
    conflict: "noteChangedConflict", not_found: "noteNotFound", editor_busy: "noteEditorBusy",
};

const aside = byId("sidebar");
const list = byId("sidebar-scroll");
const toggle = byId("sidebar-toggle");
const tabs = {images: byId("sidebar-images"), notes: byId("sidebar-notes")};
const sidebarEvents = [
    EVENTS.QUICK_PANEL_SIDEBAR_CHANGED, EVENTS.PIN_WINDOW_CLOSED,
    EVENTS.STICKY_CREATED, EVENTS.STICKY_CONTENT_CHANGED, EVENTS.STICKY_VISIBILITY_CHANGED,
    EVENTS.STICKY_APPEARANCE_CHANGED, EVENTS.STICKY_DELETED,
];

function paragraph(text) {
    const node = document.createElement("p");
    node.textContent = text;
    return node;
}

/** A line in the list with its available actions. */
function notice(name, text, ...controls) {
    const row = document.createElement("div");
    row.className = "qp-sidebar-notice";
    row.dataset.sidebarNotice = name;
    row.setAttribute("role", "status");
    row.append(paragraph(text));
    for (const control of controls) {
        if (control) row.append(control);
    }
    return row;
}

function cardText(card, title, detail) {
    const text = document.createElement("span");
    text.className = "qp-sidebar-card-text";
    const name = document.createElement("strong");
    name.textContent = title;
    text.append(name);
    if (detail) {
        const subtitle = document.createElement("small");
        subtitle.textContent = detail;
        text.append(subtitle);
        card.setAttribute("aria-label", `${title} · ${detail}`);
    }
    card.append(text);
}

export function createSidebar({epoch}) {
    let data, tab, drawer = false, loadSequence = 0, prefs = Promise.resolve();
    // Whether the window is too narrow for the sidebar beside the grid. The
    // threshold follows the density's cell, so it is measured again on a change.
    let narrow = false;
    // The last read of the sidebar failed while a list was on show, so what is
    // on show may be out of date.
    let stale = false;
    // Keep the result beside its image, including when the clipboard write failed.
    let recognized, recognizedSerial = 0, recognitionRequest = 0;
    // The images as the list last drew them, for finding what took a card's place.
    let shownImages = [];
    let displayed, observer, reloadTimer;
    const thumbnailUrls = new Set();
    const pendingActions = new Map();
    const preview = createImagePreview({
        epoch, act: imageAction, focus: returnFocus, isDialogOpen: isOpen,
        visible: id => data?.visible_images.includes(id) ?? false,
    });
    // A note's text is read only once its preview is asked for. What the list says of a
    // note that no longer holds is set right by reading the list again.
    const notePreview = createNotePreview({
        epoch, focus: returnToNote, isDialogOpen: isOpen, reread: () => void refresh(),
    });

    function clearList() {
        observer?.disconnect();
        for (const url of thumbnailUrls) URL.revokeObjectURL(url);
        thumbnailUrls.clear();
    }

    function setDrawer(open, restoreFocus = false) {
        drawer = open && narrow;
        aside.hidden = narrow && !drawer;
        toggle.hidden = !narrow;
        toggle.setAttribute("aria-expanded", String(drawer));
        if (aside.hidden) {
            preview.close(false);
            notePreview.close(false);
            if (restoreFocus) toggle.focus();
        }
    }

    /** Measure the window. A sidebar that stopped fitting closes, and what had focus returns to its toggle. */
    function measure() {
        const next = windowIsNarrow();
        notePreview.refit();
        if (next === narrow) return preview.refit();
        narrow = next;
        setDrawer(false, aside.contains(document.activeElement));
        preview.refit();
    }

    function render(force = false) {
        force ||= getLang() !== displayed?.language;
        const signature = JSON.stringify([tab, data, stale, recognized?.serial]);
        if (!force && signature === displayed?.signature) return;
        if (force) {
            button(tr("sidebar"), "pin", false, toggle);
            // Too narrow for the column, its tabs are out of sight in the drawer: both
            // numbers sit under the button that opens it until the drawer is on show.
            for (const number of Object.values(SHORTCUT)) hint(number, toggle);
            aside.setAttribute("aria-label", tr("sidebar"));
            byId("sidebar-tabs").setAttribute("aria-label", tr("sidebar"));
            for (const [key, control] of Object.entries(tabs)) {
                button(tr(key), key === "images" ? "image" : "sticky-note", true, control);
                control.setAttribute("aria-keyshortcuts", `Alt+${SHORTCUT[key]}`);
                hint(SHORTCUT[key], control);
            }
            preview.label();
            notePreview.label();
        }
        for (const [key, control] of Object.entries(tabs)) {
            control.setAttribute("aria-pressed", String((tab ?? "images") === key));
        }
        displayed = {signature, language: getLang()};
        const active = document.activeElement;
        const selected = active?.dataset.sidebarItem;
        const oldIndex = [...list.querySelectorAll("[data-sidebar-item]")].findIndex(node => node.dataset.sidebarItem === selected);
        // A notice's button is part of the list too: the keyboard stays on it.
        const held = active?.closest("[data-sidebar-notice]")?.dataset.sidebarNotice;
        const scroll = list.scrollTop;
        clearList();
        list.replaceChildren();
        if (stale) list.append(staleNotice());
        if (data?.blocked) {
            list.append(paragraph(tr(data.has_backup ? "sidebarBackup" : "sidebarUnreadable")));
            if (data.has_backup) {
                const recover = button(tr("restore"));
                recover.addEventListener("click", () => void edit({kind: "recover"}));
                list.append(recover);
            }
        }
        // Notes do not depend on the sidebar file: they are listed whatever became of it.
        if (data && (tab === "notes" || !data.blocked || data.has_backup)) {
            if (tab === "images") renderImages();
            else renderNotes();
        }
        list.scrollTop = scroll;
        if (held) {
            const back = list.querySelector(`[data-sidebar-notice="${held}"] button`) ?? tabs[tab ?? "images"];
            back?.focus({preventScroll: true});
            return;
        }
        if (selected && !focus(selected, false)) {
            const items = list.querySelectorAll("[data-sidebar-item]");
            (items[Math.min(oldIndex, items.length - 1)] ?? tabs[tab]).focus({preventScroll: true});
        }
    }

    /** The list on show is what was last read: say so where the list is, and offer to read again. */
    function staleNotice() {
        const retry = button(tr("retry"));
        retry.addEventListener("click", () => void refresh());
        return notice("stale", tr(data ? "sidebarStale" : "sidebarUnreadable"), retry);
    }

    /** What the last recognition found: a line of it here, and beside it the way into the editor. */
    function recognizedRow() {
        const {result} = recognized;
        let edit, retry;
        if (result.retryCopy) {
            retry = button(t("content.retry_copy"));
            retry.addEventListener("click", () => void result.retryCopy());
        }
        if (result.editSource) {
            edit = button(tr("editRecognized"));
            edit.addEventListener("click", () => void openContentEditor({body: result.text, source: result.editSource})
                .catch(error => report(error, "openFailed")));
        }
        const text = recognizedNotice(result.message, result.copied ? result.hint : null,
            oneLine(result.text, RECOGNIZED_PREVIEW));
        return notice("recognized", text, retry, edit);
    }

    function renderImages() {
        shownImages = data.images.map(image => image.id);
        if (!data.images.length) {
            list.append(paragraph(tr("imageEmpty")));
            return;
        }
        if (recognized) list.append(recognizedRow());
        const date = new Intl.DateTimeFormat(getLang() === "zh" ? "zh-CN" : "en-US", {
            month: "short", day: "numeric", hour: "numeric", minute: "2-digit",
        });
        const load = new Map();
        const request = epoch();
        const loader = new IntersectionObserver(entries => {
            for (const entry of entries.filter(item => item.isIntersecting)) {
                const card = entry.target;
                loader.unobserve(card);
                const item = load.get(card);
                load.delete(card);
                if (!item || !card.isConnected || epoch() !== request) continue;
                const {image, img} = item;
                void preview.thumbnail(image).then(blob => {
                    if (epoch() !== request || !img.isConnected) return;
                    const url = URL.createObjectURL(blob);
                    thumbnailUrls.add(url);
                    img.src = url;
                }).catch(() => {
                    if (epoch() === request && img.isConnected) img.hidden = true;
                });
            }
        }, {root: list});
        observer = loader;
        for (const image of data.images) {
            const card = button(imageTitle(image), null, false);
            card.className = "qp-sidebar-card qp-image-card";
            card.dataset.sidebarItem = `image:${image.id}`;
            card.dataset.sidebarRevision = image.version;
            const thumbnail = document.createElement("span");
            thumbnail.className = "qp-image-thumb";
            const img = new Image();
            img.alt = "";
            thumbnail.append(img);
            card.append(thumbnail);
            const visible = data.visible_images.includes(image.id);
            cardText(card, tr("imageDimensions", image), visible ? tr("desktopVisible") : date.format(image.saved_at));
            card.addEventListener("pointerenter", () => preview.enter(image));
            card.addEventListener("pointerleave", preview.leave);
            card.addEventListener("click", () => void preview.open(image, true));
            list.append(card);
            load.set(card, {image, img});
            loader.observe(card);
        }
    }

    function renderNotes() {
        const add = button(tr("newNote"), "plus");
        add.className = "qp-add-note";
        add.addEventListener("click", () => void createNote());
        list.append(add);
        if (!data.notes.length) list.append(paragraph(tr("emptyNotes")));
        for (const note of data.notes) {
            const title = note.title || tr("blankNote");
            // Where the note is comes first: every note is on the list, on the desktop or put away.
            const detail = [note.visible ? tr("desktopVisible") : tr("collapsedNote"), note.summary]
                .filter(Boolean).join(" · ");
            const card = button(title, null, false);
            const color = STICKY_COLORS.includes(note.color) ? note.color : "theme";
            card.className = `qp-sidebar-card qp-note-card color-${color}`;
            card.dataset.sidebarItem = noteKey(note);
            card.dataset.sidebarRevision = noteRevision(note);
            cardText(card, title, detail);
            card.addEventListener("pointerenter", () => notePreview.enter(note));
            card.addEventListener("pointerleave", notePreview.leave);
            card.addEventListener("click", () => void showNote(note));
            list.append(card);
        }
    }

    function focus(key, scroll = true) {
        const target = list.querySelector(`[data-sidebar-item="${CSS.escape(key)}"]`);
        if (!target || aside.hidden) return false;
        target.focus({preventScroll: true});
        if (scroll) target.scrollIntoView({block: "nearest", inline: "nearest"});
        return true;
    }

    /**
     * The keyboard comes back from image `id`: to its card, to the card that
     * now stands where it did (`at`, its place among the images as they were),
     * or to the Images tab when the list has nothing left.
     */
    function returnFocus(id, at = shownImages.indexOf(id)) {
        if (focus(`image:${id}`, false)) return;
        const items = [...list.querySelectorAll("[data-sidebar-item]")].filter(node => node.dataset.sidebarItem.startsWith("image:"));
        (items[Math.min(Math.max(at, 0), items.length - 1)] ?? tabs.images).focus({preventScroll: true});
    }

    /** The keyboard comes back from a note: to its card, or to the Notes tab once the list no longer has it. */
    function returnToNote(id) {
        if (!focus(noteKey({id}), false)) tabs.notes.focus({preventScroll: true});
    }

    /** The keyboard comes back from a removed note: to the one now standing where it did, or to the Notes tab. */
    function returnFromNote(id, at) {
        const items = [...list.querySelectorAll("[data-sidebar-item]")]
            .filter(node => node.dataset.sidebarItem.startsWith("note:"));
        const target = items[Math.min(Math.max(at, 0), items.length - 1)];
        if (target && focus(target.dataset.sidebarItem, false)) return;
        tabs.notes.focus({preventScroll: true});
    }

    async function refresh(request = epoch()) {
        if (!request) return;
        const sequence = ++loadSequence;
        try {
            const result = await getQuickPanelSidebar(request);
            if (epoch() !== request || sequence !== loadSequence) return;
            data = result;
            tab ??= result.tab;
            stale = false;
            // A recognition belongs to the image as it was: a copy that changed is another image.
            if (recognized && !result.images.some(image => imageKey(image) === recognized.key)) recognized = null;
            preview.reconcile(data.images);
            notePreview.reconcile(data.notes);
            render();
        } catch {
            if (epoch() !== request || sequence !== loadSequence || stale) return;
            stale = true;
            render();
        }
    }

    /** A failure goes where the user is looking: the dialog if one is open, else a notice. */
    function complain(text) {
        if (isOpen()) dialogError(text);
        else feedback(text, [], true);
    }

    function report(error, fallback) {
        const code = normalizeError(error);
        if (code.message === "old_session") return;
        complain(tr(SAID[code.code] ?? SAID[code.message] ?? fallback));
    }

    /**
     * A content action that did not run to a result. The image being gone or
     * replaced has the panel's own wording; otherwise the backend says why.
     */
    function contentFailure(error) {
        const code = normalizeError(error);
        if (code.message === "old_session") return;
        const changed = code.detail?.reason === "content_missing" || code.detail?.reason === "content_changed";
        complain(changed ? tr("sidebarChanged") : commandErrorText(error, tr("actionFailed")));
    }

    /** Whether this image still has a place for a recognition result. */
    function recognitionVisible(key) {
        return tab === "images" && !aside.hidden && data?.images.some(item => imageKey(item) === key);
    }

    function recognizedText(result, image) {
        const key = imageKey(image);
        if (!recognitionVisible(key)) return;
        // A recognition replaces the one before it, whatever it found: a line
        // left from an earlier go would read as what this one came up with.
        const had = recognized;
        recognized = result.text ? {key, serial: ++recognizedSerial, result} : null;
        if (recognized || had) render();
        if (!result.text) feedback(result.message);
    }

    /** The catalog's rows for a stashed image, each run as a content action on the panel's behalf. */
    async function contentItems(image) {
        let actions;
        try {
            actions = await getContentActions(panelImageContent(image));
        } catch (error) {
            console.warn("content actions:", error);
            return [{label: contentFailedLabel(), disabled: true}];
        }
        return contentMenuRows(actions).flatMap(row => {
            if (row.separator) return [{separator: true}];
            const {id, title} = row.action;
            return [{
                // The menu is redrawn when these rows arrive: each keeps its
                // place for the keyboard by what it does, not by where it is.
                key: id, label: title,
                // An action belongs to the panel session it starts in: it steps aside
                // for, and reports in, that one. A result that lands after the panel
                // was closed and reopened is the business of a panel that has gone.
                run: () => {
                    const request = epoch();
                    if (!request) return;
                    const live = () => epoch() === request;
                    const recognition = id === CONTENT_ACTION.ocr ? ++recognitionRequest : recognitionRequest;
                    if (id === CONTENT_ACTION.ocr && recognized?.result.retryCopy) {
                        // Starting another recognition supersedes the previous copy retry.
                        recognized = null;
                        render();
                    }
                    const key = imageKey(image);
                    const textIsCurrent = () => live() && recognition === recognitionRequest && recognitionVisible(key);
                    return runContentActionOn(panelImageContent(image), id, {
                        textIsCurrent,
                        // The editor or the chat window takes over from here: the panel steps aside.
                        handoff: () => {
                            if (live()) void hideQuickPanel(request).catch(error => console.warn("quick panel handoff:", error));
                        },
                        done: message => { if (message && live()) feedback(message); },
                        text: result => { if (live()) recognizedText(result, image); },
                        failed: error => {
                            if (id === CONTENT_ACTION.ocr ? textIsCurrent() : live()) contentFailure(error);
                        },
                    });
                },
            }];
        });
    }

    /** `after` runs once the sidebar has been read again — late enough for a dialog the action was confirmed in to be gone. */
    async function perform(key, run, fallback, success = "", after = null) {
        if (pendingActions.has(key) || !epoch()) return false;
        const request = epoch();
        pendingActions.set(key, request);
        try {
            await run(request);
            if (epoch() !== request) return false;
            if (success) feedback(tr(success));
            await refresh(request);
            if (after && epoch() === request) setTimeout(() => {
                if (epoch() === request && !isOpen() && tab === "images" && !aside.hidden) after();
            }, 0);
            return epoch() === request;
        } catch (error) {
            if (epoch() === request) {
                report(error, fallback);
                void refresh(request);
            }
            return false;
        } finally {
            if (pendingActions.get(key) === request) pendingActions.delete(key);
        }
    }

    const edit = (change, key = change.kind) =>
        perform(key, request => editQuickPanelSidebar(request, change), "sidebarSaveFailed");
    function imageAction(image, action) {
        const success = action === "copy" ? "imageCopied" : "";
        const fallback = action === "restore" ? "restoreImageFailed" : action === "copy" ? "copyFailed" : "sidebarSaveFailed";
        // A card taken out leaves a gap the keyboard should not fall through: its
        // neighbours close ranks, and the one now at its place is where focus goes.
        const at = data?.images.indexOf(image) ?? -1;
        const after = action === "remove" ? () => returnFocus(image.id, at) : null;
        return perform(`image:${image.id}`, request => actOnQuickPanelImage(request, image, action), fallback, success, after);
    }
    const openNote = note => perform(`note:${note.id}`, () =>
        openContentEditor({source: {kind: "sticky", stickyId: note.id}}), "openFailed");
    // Off the desktop, a note goes back to where it was; on it, the user is taken to its window.
    const showNote = note => edit({kind: "show_note", id: note.id}, `note:${note.id}`);
    /** What the first confirm of a removal says: the note as the list has it, and that there is no way back. */
    const removeNoteDetail = note => tr("removeNoteConfirm", {
        summary: oneLine([note.title, note.summary].filter(Boolean).join(" · ") || tr("blankNote"), 60),
    });
    /**
     * Remove a note permanently (0.31.11). The host runs on the id and the
     * revision the confirm showed. If the desktop body was saved on its way, or
     * the editor still holds the lease, it answers `needs_reconfirm` with the
     * revision and summary now in the note: the second confirm is asked with
     * those, and only then does it run. A removal whose revision another entry
     * has moved is a conflict, said in so many words.
     */
    const removeNoteAction = (note, reconfirmed = false, revisionOverride = null) => {
        // A card taken out leaves a gap the keyboard should not fall through: its
        // neighbours close ranks, and the one now at its place is where focus goes.
        const at = data?.notes.indexOf(note) ?? -1;
        // A retry from the confirm runs on what the list now says, not on the
        // stale card; the second confirm runs on the revision the host returned.
        const target = revisionOverride !== null ? {...note, revision: revisionOverride}
            : data?.notes.find(item => noteKey(item) === noteKey(note)) ?? note;
        // The second confirm takes the dialog over: the first confirm's wrapper
        // must not close it, so a handoff answers false to it, whatever the
        // exchange itself came to.
        let handoff = false;
        const result = perform(`note:remove:${target.id}`, async () => {
            const outcome = await removeStickyNote(target.id, target.revision, reconfirmed);
            if (outcome?.kind === "needs_reconfirm") {
                handoff = true;
                confirmPanelAction(tr("removeNote"), tr("removeNoteReconfirm", {
                    summary: oneLine(outcome.summary || target.title || tr("blankNote"), 60),
                }), tr("removeNoteAction"), () =>
                    removeNoteAction(target, true, outcome.revision));
                return false;
            }
            return outcome != null;
        }, "noteActionFailed", "", () => returnFromNote(target.id, at));
        return result.then(ok => (handoff ? false : ok));
    };
    /** A new note opens on the desktop with the keyboard in it; the list has it when it is read again. */
    const createNote = () => perform("note:new", async () => {
        const note = await createStickyNote("");
        // Shown whatever became of the panel session in the meantime: the note exists now, and a
        // note that is on no desktop and in no list is not what New note means.
        await showStickyWindow(note.id);
    }, "noteCreateFailed");

    function switchTab(next, write = true) {
        if (tab === next) return;
        tab = next;
        // A recognition is the images' business: leaving them leaves it.
        recognized = null;
        recognitionRequest++;
        preview.close(false);
        notePreview.close(false);
        list.scrollTop = 0;
        render();
        if (write && epoch() && !data?.blocked) {
            const request = epoch();
            prefs = prefs.catch(() => {}).then(async () => {
                if (epoch() !== request) return;
                await editQuickPanelSidebar(request, {kind: "tab", tab: next});
            }).catch(error => { if (epoch() === request) report(error, "sidebarSaveFailed"); });
        }
    }

    /**
     * The menu for a card in the list or for the preview, in words only: what
     * the panel does with the item itself, then what can be done with its
     * content, then the one that takes it out of the panel.
     */
    function menuItems(key, {preview: inside = false} = {}) {
        const item = (label, run, options) => ({label: tr(label), run, ...options});
        if (!data || !key) return [];
        if (tab === "images") {
            const image = data.images.find(image => `image:${image.id}` === key);
            if (!image) return [];
            const visible = data.visible_images.includes(image.id);
            // The menu window takes the pointer off the preview: what it shows has to stay until the menu is done.
            if (inside) preview.lock();
            // The content rows arrive after the rest and are drawn into the same
            // menu. A `key` is what a row is wherever it ends up, so the
            // keyboard keeps hold of the row it was on across that.
            return [
                // The preview is already on screen when its own menu is asked for.
                ...(inside ? [] : [item("previewImage", () => preview.open(image, true), {key: "preview"})]),
                // Off the desktop, the image goes back to where it was; on it, the user is taken to that window.
                item(visible ? "focusDesktopImage" : "restoreDesktopImage", () => imageAction(image, "restore"), {key: "desktop"}),
                {separator: true},
                // What can be done with the image is the backend's to say (phase 0.31).
                {label: contentLoadingLabel(), disabled: true, pending: contentItems(image)},
                {separator: true},
                ...(!data.blocked ? [item("removeImage", () => {
                    // A dialog is about to take the panel: the preview's card takes the keyboard first.
                    preview.close(true);
                    confirmPanelAction(tr("removeImage"), tr("removeImageDetail"), tr("removeImage"), () => imageAction(image, "remove"));
                }, {key: "remove", danger: true})] : []),
            ];
        }
        const note = data.notes.find(note => noteKey(note) === key);
        if (!note) return [];
        // The menu window takes the pointer off the preview: what it shows has to stay until the menu is done.
        if (inside) notePreview.lock();
        return [
            // The preview is already on screen when its own menu is asked for.
            ...(inside ? [] : [item("previewNote", () => notePreview.open(note), {key: "preview"})]),
            // Off the desktop the note is shown where it was; on it, it is put away into this list.
            item(note.visible ? "hideDesktopNote" : "showDesktopNote", () =>
                edit({kind: note.visible ? "hide_note" : "show_note", id: note.id}, key)),
            item("openNoteEditor", () => openNote(note)),
            // Removing a note permanently stands alone at the end (0.31.11): the
            // confirm says what the note holds and that there is no way back.
            {separator: true},
            item("removeNote", () => {
                // A dialog is about to take the panel: the preview's card takes the keyboard first.
                notePreview.close(true);
                confirmPanelAction(tr("removeNote"), removeNoteDetail(note), tr("removeNoteAction"),
                    () => removeNoteAction(note));
            }, {key: "remove", danger: true}),
        ];
    }

    /**
     * `Alt+1` and `Alt+2` choose a column, as clicking its tab does: the same switch,
     * kept as the one to open on, the preview on show let go, and the tab taking the
     * keyboard. Too narrow for the column beside the grid, the column opens in its
     * drawer. A field the user is typing in keeps the key.
     */
    function shortcut(event) {
        if (!event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return false;
        const next = COLUMN[event.key];
        if (!next || event.target.closest?.("input, textarea, select, [contenteditable]")) return false;
        event.preventDefault();
        if (narrow && !drawer) setDrawer(true);
        switchTab(next);
        tabs[next].focus({preventScroll: true});
        return true;
    }

    for (const [key, control] of Object.entries(tabs)) {
        control.addEventListener("click", () => switchTab(key));
    }
    toggle.addEventListener("click", () => {
        setDrawer(!drawer);
        if (drawer) tabs[tab ?? "images"].focus();
    });
    // The preview is drawn to the room the window leaves it, which changes with the window and the density.
    window.addEventListener("resize", measure);
    list.addEventListener("keydown", event => {
        const step = {ArrowUp: -1, ArrowDown: 1}[event.key];
        if (!step || !event.target.dataset.sidebarItem) return;
        const items = [...list.querySelectorAll("[data-sidebar-item]")];
        const target = items[items.indexOf(event.target) + step];
        event.preventDefault();
        if (target) focus(target.dataset.sidebarItem);
    });
    measure();
    setDrawer(false);
    render();

    return {
        render,
        menuItems,
        shortcut,
        unlockPreview: () => {
            preview.unlock();
            notePreview.unlock();
        },
        measure,
        async start(request, intent) {
            // Asked for by Sticky Manager: the notes are where the user is going, also when the
            // window is too narrow for the column beside the grid.
            if (intent?.kind === "sidebar_note") setDrawer(true);
            await refresh(request);
            if (epoch() !== request) return;
            if (intent?.kind === "sidebar_note") {
                // Which tab the panel opens on stays the user's own choice: this visit does not change it.
                switchTab("notes", false);
                if (!intent.id || !focus(noteKey({id: intent.id}))) tabs.notes.focus();
            }
        },
        hide() {
            ++loadSequence;
            preview.reset();
            notePreview.reset();
            clearList();
            clearTimeout(reloadTimer);
            pendingActions.clear();
            data = tab = displayed = recognized = undefined;
            stale = false;
            shownImages = [];
            list.replaceChildren();
            setDrawer(false);
        },
        escape() {
            if (preview.close(true) || notePreview.escape()) return true;
            if (!drawer) return false;
            setDrawer(false, true);
            return true;
        },
        listen: () => Promise.all(sidebarEvents.map(name => listen(name, () => {
            if (!epoch()) return;
            const request = epoch();
            clearTimeout(reloadTimer);
            reloadTimer = setTimeout(() => { if (epoch() === request) void refresh(request); }, 40);
        }, {target: "quick-panel"}))),
    };
}
