import {cancelQuickPanelSearch, searchQuickPanel} from "../shared/api.js";
import {renderIcon} from "../shared/icon.js";
import {iconUrl} from "./targets.js";
import {button} from "./view.js";
import {tr} from "./strings.js";

let generation = 0;

export function mountSearch({container, epoch, choose, initial = "", allowPlace = true}) {
    let seq = 0;
    let timer;
    let pending = false;
    let results = [];
    let selected = 0;
    const field = document.createElement("input");
    const list = document.createElement("div");
    const hint = document.createElement("p");
    const commands = document.createElement("div");
    const useText = button(tr("useTarget"), "plus");
    const place = button(tr("choosePosition"));
    const direct = () => /^(?:https?:|["]?(?:[A-Za-z]:[\\/]|[\\/]{2}))/i.test(field.value.trim());
    list.className = "qp-search-results";
    list.id = "qp-search-results";
    list.setAttribute("role", "listbox");
    list.setAttribute("aria-label", tr("searchResults"));
    hint.className = "qp-search-status";
    hint.setAttribute("role", "status");
    commands.className = "qp-picker-options";
    commands.append(useText, place);
    Object.assign(field, {type: "search", value: initial, placeholder: tr("searchPlaceholder"),
        maxLength: 8192, autocomplete: "off", spellcheck: false});
    field.setAttribute("role", "combobox");
    field.setAttribute("aria-label", tr("searchPlaceholder"));
    field.setAttribute("aria-autocomplete", "list");
    field.setAttribute("aria-controls", list.id);
    container.append(field, list, hint, commands);

    function selection(scroll = false) {
        const rows = Array.from(list.children);
        rows.forEach((row, index) => row.setAttribute("aria-selected", String(index === selected)));
        const picked = rows[selected];
        if (picked) {
            field.setAttribute("aria-activedescendant", picked.id);
            if (scroll) picked.scrollIntoView({block: "nearest"});
        } else field.removeAttribute("aria-activedescendant");
        useText.hidden = !direct();
        place.hidden = !allowPlace || (!direct() && !picked);
    }

    function render() {
        list.hidden = !results.length;
        field.setAttribute("aria-expanded", String(!list.hidden));
        list.replaceChildren(...results.map((result, index) => {
            const row = document.createElement("div");
            row.id = `qp-search-option-${result.index}`;
            row.className = "qp-search-result";
            row.setAttribute("role", "option");
            const icon = renderIcon(result.location.startsWith("http") ? "globe" : "file-text");
            const art = document.createElement("span");
            art.className = "qp-search-icon";
            art.append(icon);
            if (result.iconPath) {
                const img = new Image();
                img.alt = "";
                img.loading = "lazy";
                img.onload = () => icon.remove();
                img.onerror = () => img.remove();
                img.src = iconUrl(result.iconPath);
                art.append(img);
            }
            const content = document.createElement("span");
            const title = document.createElement("strong");
            const location = document.createElement("small");
            title.textContent = result.title;
            location.textContent = result.location;
            location.title = result.location;
            content.append(title, location);
            row.append(art, content);
            row.addEventListener("mousedown", event => event.preventDefault());
            row.addEventListener("click", () => {
                selected = index;
                selection();
                void accept(false, false);
            });
            return row;
        }));
        selection();
    }

    async function accept(choosePlace, useDirect = direct()) {
        if (pending) return;
        const result = results[selected];
        const choice = useDirect ? {kind: "text", value: field.value}
            : result && {kind: "result", seq, index: result.index};
        if (!choice) return;
        pending = true;
        field.readOnly = true;
        try { await choose(choice, choosePlace); }
        finally { pending = false; field.readOnly = false; }
    }

    function cancel() {
        clearTimeout(timer);
        seq = ++generation;
        void cancelQuickPanelSearch(epoch, seq).catch(() => {});
    }

    function search() {
        cancel();
        results = [];
        selected = 0;
        render();
        const query = field.value.trim();
        hint.textContent = query && !direct() ? tr("searching") : "";
        if (!query || direct()) return;
        const request = seq = ++generation;
        timer = setTimeout(() => {
            searchQuickPanel(epoch, request, query, batch => {
                if (request !== seq || batch.seq !== seq || !field.isConnected) return;
                const seen = new Set(results.map(item => item.location));
                batch.results.forEach((item, index) => {
                    if (seen.has(item.location)) return;
                    seen.add(item.location);
                    results.push({...item, index: batch.offset + index});
                });
                render();
                hint.textContent = batch.files ? (results.length ? "" : tr("noResults")) : tr("searchingFiles");
            }).catch(() => {
                if (request === seq && field.isConnected) hint.textContent = tr("searchFailed");
            });
        }, 80);
    }

    field.addEventListener("input", event => { if (!event.isComposing) search(); });
    field.addEventListener("compositionend", search);
    field.addEventListener("keydown", event => {
        if (event.isComposing || event.keyCode === 229) return;
        if (event.key === "Enter") {
            event.preventDefault();
            void accept(false);
        } else if (results.length && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
            event.preventDefault();
            selected = (selected + (event.key === "ArrowDown" ? 1 : results.length - 1)) % results.length;
            selection(true);
        }
    });
    useText.addEventListener("click", () => void accept(false, true));
    place.addEventListener("click", () => void accept(true));
    field.focus();
    if (initial) field.select();
    render();
    return cancel;
}
