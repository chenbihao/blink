// A name a module imports that the other module does not export is a link
// error: the page's entry module never runs, and nothing else loads it to find
// out (0.30.9 shipped one). This reads the sources, so it needs no DOM.

import assert from "node:assert/strict";
import {existsSync, readdirSync, readFileSync} from "node:fs";
import {fileURLToPath} from "node:url";
import {test} from "node:test";

const panel = new URL("./", import.meta.url);

/** The names declared after the first in `a = 1, b = 2`, read to the end of the statement. */
function* declared(text) {
    let depth = 0, start = 0;
    for (let index = 0; index < text.length; index++) {
        const char = text[index];
        if ("([{".includes(char)) depth++;
        else if (")]}".includes(char)) depth--;
        else if (depth === 0 && (char === ";" || char === ",")) {
            // The first piece is the first declarator's value. Its name was read already.
            const name = text.slice(start, index).trimStart().match(/^([A-Za-z_$][\w$]*)\s*=/);
            if (name && start !== 0) yield name[1];
            if (char === ";") return;
            start = index + 1;
        }
    }
}

/** The names a module exports, or `null` when its source does not say in full. */
function exported(source) {
    if (/^export\s*\*/m.test(source)) return null;
    const names = new Set();
    for (const match of source.matchAll(/^export\s+(?:const|let|var)\s+([A-Za-z_$][\w$]*)/gm)) {
        names.add(match[1]);
        for (const name of declared(source.slice(match.index + match[0].length))) names.add(name);
    }
    for (const match of source.matchAll(/^export\s+(?:async\s+)?(?:function|class)\s+([A-Za-z_$][\w$]*)/gm)) {
        names.add(match[1]);
    }
    for (const match of source.matchAll(/^export\s*\{([^}]*)\}/gm)) {
        for (const piece of match[1].split(",")) {
            const name = piece.trim().split(/\s+as\s+/).pop();
            if (name) names.add(name);
        }
    }
    return names;
}

/** Each `import {…} from "…"` of a module: where from, and the names as they are known there. */
function* imported(source) {
    for (const match of source.matchAll(/^import\s+(?:[\w$]+\s*,\s*)?\{([^}]*)\}\s+from\s+["']([^"']+)["']/gm)) {
        yield [match[2], match[1].split(",").map(piece => piece.trim().split(/\s+as\s+/)[0]).filter(Boolean)];
    }
}

const sources = new Map();
const read = url => {
    if (!sources.has(url.href)) {
        sources.set(url.href, existsSync(fileURLToPath(url)) ? readFileSync(url, "utf8") : null);
    }
    return sources.get(url.href);
};

test("every name a panel module imports is one the other module exports", () => {
    let checked = 0;
    for (const file of readdirSync(panel).filter(name => name.endsWith(".js"))) {
        const source = read(new URL(file, panel));
        for (const [from, names] of imported(source)) {
            const target = new URL(from, new URL(file, panel));
            const namesOf = read(target) === null ? null : exported(read(target));
            // A module outside the frontend, or one that re-exports in full, is not read here.
            if (!namesOf) continue;
            for (const name of names) {
                assert.ok(namesOf.has(name), `${file} imports "${name}" from ${from}, which does not export it`);
                checked++;
            }
        }
    }
    // The guard has read the entry module, which nothing else loads.
    assert.ok(checked > 100, `checked ${checked} imported names`);
});
