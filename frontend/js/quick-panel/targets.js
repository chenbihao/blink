export function targetLocation(target) {
    if (target.kind === "shell_application") return "shell:AppsFolder\\" + target.app_id;
    return target.url ?? target.path;
}

export function sameTarget(a, b) {
    return !!a && !!b && a.kind === b.kind && targetLocation(a) === targetLocation(b);
}

export function iconUrl(path) {
    return "http://blink-icon.localhost/" + encodeURIComponent(path);
}
