export function targetLocation(target) {
    if (target.kind === "shell_application") return "shell:AppsFolder\\" + target.app_id;
    return target.url ?? target.path;
}

export function sameTarget(a, b) {
    return !!a && !!b && a.kind === b.kind && targetLocation(a) === targetLocation(b);
}

/** A shortcut file (`.lnk`) stands for what it points to, which only the host can read from it. */
export function isShortcut(target) {
    return !!target?.path && (target.kind === "application" || target.kind === "file")
        && /\.lnk$/i.test(target.path);
}

export function iconUrl(path) {
    return "http://blink-icon.localhost/" + encodeURIComponent(path);
}
