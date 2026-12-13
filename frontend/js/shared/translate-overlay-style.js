export const DEFAULT_TRANSLATE_OVERLAY_STYLE = "sampled";

export function normalizeTranslateOverlayStyle(value) {
    return value === "blurNeutral" ? value : DEFAULT_TRANSLATE_OVERLAY_STYLE;
}
