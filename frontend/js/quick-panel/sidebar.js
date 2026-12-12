import {
    actOnQuickPanelImage, editQuickPanelSidebar, getContentActions, getQuickPanelNoteCandidates,
    getQuickPanelSidebar, hideQuickPanel, openContentEditor,
} from "../shared/api.js";
import {commandErrorText, listen, normalizeError} from "../shared/tauri.js";
import {EVENTS} from "../shared/event-names.js";
import {getLang} from "../i18n/index.js";
import {STICKY_COLORS} from "../sticky/palette.js";
import {
    contentFailedLabel, contentLoadingLabel, contentMenuRows, oneLine, panelImageContent, recognizedNotice,
    runContentActionOn,
} from "../shared/content-menu.js";
import {button, byId, feedback, narrow as windowIsNarrow} from "./view.js";
import {chooseSidebarNote, confirmPanelAction, error as dialogError, isOpen} from "./dialogs.js";
import {createImagePreview, imageTitle} from "./image-preview.js";
import {tr} from "./strings.js";

/** Recognized text shown in the one-line notice; the rest is on the clipboard. */
const RECOGNIZED_PREVIEW = 40;

const aside = byId("sidebar");
const list = byId("sidebar-scroll");
const toggle = byId("sidebar-toggle");
const tabs = {images: byId("sidebar-images"), notes: byId("sidebar-notes")};
const sidebarEvents = [
    EVENTS.QUICK_PANEL_SIDEBAR_CHANGED, EVENTS.PIN_WINDOW_CLOSED,
    EVENTS.STICKY_CREATED, EVENTS.STICKY_CONTENT_CHANGED, EVENTS.STICKY_VISIBILITY_CHANGED,
    EVENTS.STICKY_APPEARANCE_CHANGED, EVENTS.STICKY_TRASHED, EVENTS.STICKY_RESTORED, EVENTS.STICKY_DELETED,
];

function paragraph(text) {
    const node = document.createElement("p");
    node.textContent = text;
    return node;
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
    let displayed, observer, reloadTimer, picker = 0;
    const thumbnailUrls = new Set();
    const pendingActions = new Map();
    const preview = createImagePreview({epoch, act: imageAction, focus, isDialogOpen: isOpen});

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
            if (restoreFocus) toggle.focus();
        }
    }

    /** Measure the window. A sidebar that stopped fitting closes, and what had focus returns to its toggle. */
    function measure() {
        const next = windowIsNarrow();
        if (next === narrow) return;
        narrow = next;
        setDrawer(false, aside.contains(document.activeElement));
    }

    function render(force = false) {
        force ||= getLang() !== displayed?.language;
        const signature = JSON.stringify([tab, data]);
        if (!force && signature === displayed?.signature) return;
        if (force) {
            button(tr("sidebar"), "pin", false, toggle);
            aside.setAttribute("aria-label", tr("sidebar"));
            byId("sidebar-tabs").setAttribute("aria-label", tr("sidebar"));
            for (const [key, control] of Object.entries(tabs)) {
                button(tr(key), key === "images" ? "image" : "sticky-note", true, control);
            }
            preview.label();
        }
        for (const [key, control] of Object.entries(tabs)) {
            control.setAttribute("aria-pressed", String((tab ?? "images") === key));
        }
        displayed = {signature, language: getLang()};
        const selected = document.activeElement?.dataset.sidebarItem;
        const oldIndex = [...list.querySelectorAll("[data-sidebar-item]")].findIndex(node => node.dataset.sidebarItem === selected);
        const scroll = list.scrollTop;
        clearList();
        list.replaceChildren();
        if (!data) return;
        if (data.blocked) {
            list.append(paragraph(tr(data.has_backup ? "sidebarBackup" : "sidebarUnreadable")));
            if (data.has_backup) {
                const recover = button(tr("restore"));
                recover.addEventListener("click", () => void edit({kind: "recover"}));
                list.append(recover);
            } else return;
        }
        if (tab === "images") renderImages();
        else renderNotes();
        list.scrollTop = scroll;
        if (selected && !focus(selected, false)) {
            const items = list.querySelectorAll("[data-sidebar-item]");
            (items[Math.min(oldIndex, items.length - 1)] ?? tabs[tab]).focus({preventScroll: true});
        }
    }

    function renderImages() {
        if (!data.images.length) {
            list.append(paragraph(tr("imageEmpty")));
            return;
        }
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
        if (!data.blocked) {
            const add = button(tr("addExistingNote"), "plus");
            add.className = "qp-add-note";
            add.addEventListener("click", () => void pickNote());
            list.append(add);
        }
        for (const note of data.notes) {
            const title = note.title || tr(note.missing ? "noteMissing" : "notes");
            const detail = note.trashed ? tr("noteTrashed") : (note.summary || (note.visible ? tr("desktopVisible") : ""));
            const card = button(title, null, false);
            const color = STICKY_COLORS.includes(note.color) ? note.color : "theme";
            card.className = `qp-sidebar-card qp-note-card color-${color}`;
            card.dataset.sidebarItem = `note:${note.id}`;
            card.dataset.sidebarRevision = JSON.stringify([data.revision, note.missing, note.trashed, note.visible]);
            cardText(card, title, detail);
            card.addEventListener("click", () => {
                if (note.trashed) void manageTrash(note);
                else if (!note.missing) void openNote(note);
            });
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

    async function refresh(request = epoch()) {
        if (!request) return;
        const sequence = ++loadSequence;
        try {
            const result = await getQuickPanelSidebar(request);
            if (epoch() !== request || sequence !== loadSequence) return;
            data = result;
            tab ??= result.tab;
            preview.reconcile(data.images);
            render();
        } catch {
            if (epoch() === request && sequence === loadSequence && !data) {
                list.replaceChildren(paragraph(tr("sidebarUnreadable")));
                const retry = button(tr("retry"));
                retry.addEventListener("click", () => void refresh(request));
                list.append(retry);
            }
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
        const key = {
            sidebar_conflict: "sidebarChanged", sidebar_missing: "sidebarChanged",
            note_hide_failed: "noteHideFailed", note_save_failed: "noteSaveFailed",
            note_hide_pending: "noteHideFailed", editor_busy: "noteEditorBusy",
        }[code.code] ?? {
            sidebar_conflict: "sidebarChanged", sidebar_missing: "sidebarChanged",
            note_hide_failed: "noteHideFailed", note_save_failed: "noteSaveFailed", note_hide_pending: "noteHideFailed",
        }[code.message] ?? fallback;
        complain(tr(key));
    }

    /**
     * A content action that did not run to a result. The image being gone or
     * replaced has the panel's own wording; otherwise the backend says why.
     */
    function contentFailure(error, fallback) {
        const code = normalizeError(error);
        if (code.message === "old_session") return;
        const changed = code.detail?.reason === "content_missing" || code.detail?.reason === "content_changed";
        complain(changed ? tr("sidebarChanged") : fallback ?? commandErrorText(error, tr("actionFailed")));
    }

    /** Recognized text is on the clipboard: say so with a one-line preview and a way into the editor. */
    function recognized({message, text, hint, editSource, copied}) {
        if (!copied) return feedback(message);
        const edit = editSource
            ? [[tr("editRecognized"), () => void openContentEditor({body: text, source: editSource})
                .catch(error => report(error, "openFailed"))]]
            : [];
        feedback(recognizedNotice(message, hint, oneLine(text, RECOGNIZED_PREVIEW)), edit);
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
            const {id, title, icon} = row.action;
            return [{
                label: title, icon,
                // An action belongs to the panel session it starts in: it steps aside
                // for, and reports in, that one. A result that lands after the panel
                // was closed and reopened is the business of a panel that has gone.
                run: () => {
                    const request = epoch();
                    if (!request) return;
                    const live = () => epoch() === request;
                    return runContentActionOn(panelImageContent(image), id, {
                        // The editor or the chat window takes over from here: the panel steps aside.
                        handoff: () => {
                            if (live()) void hideQuickPanel(request).catch(error => console.warn("quick panel handoff:", error));
                        },
                        done: message => { if (message && live()) feedback(message); },
                        text: result => { if (live()) recognized(result); },
                        failed: (error, fallback) => { if (live()) contentFailure(error, fallback); },
                    });
                },
            }];
        });
    }

    async function perform(key, run, fallback, success = "") {
        if (pendingActions.has(key) || !epoch()) return false;
        const request = epoch();
        pendingActions.set(key, request);
        try {
            await run(request);
            if (epoch() !== request) return false;
            if (success) feedback(tr(success));
            await refresh(request);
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
        return perform(`image:${image.id}`, request => actOnQuickPanelImage(request, image, action), fallback, success);
    }
    const manageTrash = note => edit({kind: "manage_trash", id: note.id});
    const openNote = note => perform(`note:${note.id}`, () =>
        openContentEditor({source: {kind: "sticky", stickyId: note.id}}), "openFailed");

    async function pickNote() {
        if (!data || isOpen()) return;
        const token = ++picker;
        const request = epoch();
        try {
            const notes = await getQuickPanelNoteCandidates(request);
            if (token !== picker || epoch() !== request || tab !== "notes" || aside.hidden || isOpen()) return;
            chooseSidebarNote(notes, async note => {
                const ok = await edit({kind: "fix_note", id: note.id});
                if (ok) requestAnimationFrame(() => {
                    if (epoch() === request) focus(`note:${note.id}`);
                });
                return ok;
            });
        } catch (error) {
            if (token === picker && epoch() === request) report(error, "noteFixFailed");
        }
    }

    function switchTab(next, write = true) {
        if (tab === next) return;
        tab = next;
        preview.close(false);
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
     * The menu for a card in the list or for the preview: what the panel does
     * with the item itself, then what can be done with its content, then the
     * one that takes it out of the panel.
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
            return [
                // The preview is already on screen when its own menu is asked for.
                ...(inside ? [] : [item("previewImage", () => preview.open(image, true), {icon: "eye"})]),
                item(visible ? "focusDesktopImage" : "showDesktopImage", () => imageAction(image, "restore"), {icon: "pin"}),
                {separator: true},
                // What can be done with the image is the backend's to say (phase 0.31).
                {label: contentLoadingLabel(), disabled: true, pending: contentItems(image)},
                {separator: true},
                ...(!data.blocked ? [item("removeImage", () => {
                    preview.close(false);
                    confirmPanelAction(tr("removeImage"), tr("removeImageDetail"), tr("removeImage"), () => imageAction(image, "remove"));
                }, {danger: true, icon: "trash-2"})] : []),
            ];
        }
        const note = data.notes.find(note => `note:${note.id}` === key);
        if (!note) return [];
        const items = [];
        if (note.trashed) items.push(item("showTrash", () => manageTrash(note)));
        else if (!note.missing) {
            items.push(item("openNoteEditor", () => openNote(note)));
            items.push(item(note.visible ? "hideDesktopNote" : "showDesktopNote", () =>
                edit({kind: note.visible ? "hide_note" : "show_note", id: note.id}, key)));
        }
        if (!data.blocked) {
            const revision = data.revision;
            items.push(item("unfixNote", () => edit({kind: "unfix_note", id: note.id, revision}, key), {danger: true}));
        }
        return items;
    }

    for (const [key, control] of Object.entries(tabs)) {
        control.addEventListener("click", () => switchTab(key));
    }
    toggle.addEventListener("click", () => {
        setDrawer(!drawer);
        if (drawer) tabs[tab ?? "images"].focus();
    });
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
        unlockPreview: () => preview.unlock(),
        measure,
        async start(request, intent) {
            const target = {sidebar_image: "images", sidebar_note: "notes"}[intent?.kind];
            if (target) {
                setDrawer(true);
            }
            await refresh(request);
            if (epoch() !== request) return;
            if (target) switchTab(target);
            if (intent?.kind === "sidebar_image") focus(`image:${intent.id}`);
            if (intent?.kind === "sidebar_note") focus(`note:${intent.id}`);
        },
        hide() {
            ++loadSequence;
            ++picker;
            preview.reset();
            clearList();
            clearTimeout(reloadTimer);
            pendingActions.clear();
            data = tab = displayed = undefined;
            list.replaceChildren();
            setDrawer(false);
        },
        escape() {
            if (preview.close(true)) return true;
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
