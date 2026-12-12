//! 图片查看器：剪贴板预览与快捷面板的钉图预览共用（0.31.6）。
//!
//! 只管几何与手势——适应视口、以指针为中心滚轮缩放、放大后拖拽平移、双击复位。
//! 图片从哪来、预览何时开关、说明栏写什么，由显示它的窗口自己负责。

/** Geometry uses CSS pixels; scale is relative to the image's natural dimensions. */
export function fitImage(width, height, viewportWidth, viewportHeight) {
    const scale = Math.min(1, viewportWidth / width, viewportHeight / height);
    return clampImage({width, height, viewportWidth, viewportHeight, scale, minScale: scale,
        x: 0, y: 0});
}

function clampImage(state) {
    const clamp = (value, image, viewport) => image <= viewport
        ? (viewport - image) / 2 : Math.max(viewport - image, Math.min(0, value));
    return {...state,
        x: clamp(state.x, state.width * state.scale, state.viewportWidth),
        y: clamp(state.y, state.height * state.scale, state.viewportHeight)};
}

export function zoomImage(state, factor, x, y) {
    const scale = Math.max(state.minScale, Math.min(4, state.scale * factor));
    const ratio = scale / state.scale;
    return clampImage({...state, scale, x: x - (x - state.x) * ratio, y: y - (y - state.y) * ratio});
}

export function panImage(state, dx, dy) {
    return clampImage({...state, x: state.x + dx, y: state.y + dy});
}

/**
 * The view that keeps the same part of the picture on show when an image of
 * other natural dimensions takes the place of the one in `state` — a thumbnail
 * giving way to the original it was made from.
 */
export function rescaleImage(state, next) {
    // A point of the old picture is `rx` / `ry` points of the new one. The
    // scale shrinks by the width's ratio, which holds every column where it is;
    // the rows only move as far as the two ratios differ, about the middle.
    const [rx, ry] = [next.width / state.width, next.height / state.height];
    const middle = state.viewportHeight / 2;
    return clampImage({...state, width: next.width, height: next.height,
        scale: state.scale / rx, minScale: state.minScale / rx,
        y: middle - (middle - state.y) * (ry / rx)});
}

/**
 * One loaded image in a viewport of its own: fitted to begin with, zoomed about
 * the pointer by the wheel, dragged once it is larger than the viewport, and
 * fitted again by a double-click. The same `<img>` stays on show throughout, so
 * an animated GIF or WebP goes on playing.
 *
 * `describe(scale)` is asked for the caption whenever the view changes; it
 * returns the pieces of a line, some of which may be empty.
 */
export function createImageViewer(image, {width, maxHeight, describe = () => [], onDragStart, onDragEnd}) {
    const root = document.createElement("div");
    root.className = "image-viewer";
    const viewport = document.createElement("div");
    viewport.className = "image-viewer-viewport";
    const caption = document.createElement("div");
    caption.className = "image-viewer-caption";
    const bounds = {width, maxHeight};
    let viewHeight = 0;
    // The viewport is no taller than the fitted picture: a small one gets a snug frame.
    const fitted = () => {
        viewHeight = Math.min(bounds.maxHeight,
            image.naturalHeight * Math.min(1, bounds.width / image.naturalWidth));
        viewport.style.height = `${viewHeight}px`;
        return fitImage(image.naturalWidth, image.naturalHeight, bounds.width, viewHeight);
    };
    const size = () => {
        image.style.width = `${image.naturalWidth}px`;
        image.style.height = `${image.naturalHeight}px`;
        image.draggable = false;
    };
    size();
    let state = fitted();
    let drag = null;
    viewport.appendChild(image);
    root.appendChild(viewport);
    root.appendChild(caption);
    const render = () => {
        image.style.transform = `translate(${state.x}px, ${state.y}px) scale(${state.scale})`;
        viewport.classList.toggle("is-zoomed", state.scale > state.minScale);
        caption.textContent = describe(state.scale).filter(Boolean).join(" · ");
        caption.title = caption.textContent;
    };
    const finishDrag = () => {
        if (!drag) return;
        const pointerId = drag.id;
        drag = null;
        viewport.classList.remove("is-dragging");
        if (viewport.hasPointerCapture?.(pointerId)) viewport.releasePointerCapture(pointerId);
        onDragEnd();
    };
    viewport.addEventListener("wheel", event => {
        event.preventDefault();
        event.stopPropagation();
        const rect = viewport.getBoundingClientRect();
        const delta = event.deltaY * (event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? viewHeight : 1);
        state = zoomImage(state, Math.exp(-Math.max(-1000, Math.min(1000, delta)) * 0.002),
            event.clientX - rect.left, event.clientY - rect.top);
        render();
    }, {passive: false});
    viewport.addEventListener("pointerdown", event => {
        if (event.button !== 0 || drag) return;
        event.stopPropagation(); // Images must not enter the surface's text-selection gesture.
        event.preventDefault();
        if (state.scale <= state.minScale) return;
        drag = {id: event.pointerId, x: event.clientX, y: event.clientY};
        viewport.setPointerCapture(event.pointerId);
        viewport.classList.add("is-dragging");
        onDragStart();
    });
    viewport.addEventListener("pointermove", event => {
        if (!drag || event.pointerId !== drag.id) return;
        state = panImage(state, event.clientX - drag.x, event.clientY - drag.y);
        drag.x = event.clientX;
        drag.y = event.clientY;
        render();
    });
    for (const name of ["pointerup", "pointercancel", "lostpointercapture"]) {
        viewport.addEventListener(name, event => {if (drag?.id === event.pointerId) finishDrag();});
    }
    viewport.addEventListener("dblclick", event => {
        event.preventDefault();
        finishDrag();
        state = fitted();
        render();
    });
    render();
    return {
        root, viewport, render, dispose: finishDrag,
        /** The picture on show. */
        get image() { return image; },
        /** Fit again to a viewport of another size, as after the window was resized. */
        refit(nextWidth, nextMaxHeight) {
            Object.assign(bounds, {width: nextWidth, maxHeight: nextMaxHeight});
            finishDrag();
            state = fitted();
            render();
        },
        /** Show `next` where `image` was, keeping the part of the picture that
         *  is on show. The scale stays relative to natural pixels, so it halves
         *  for an image of twice the resolution. */
        setImage(next) {
            if (next === image) return;
            finishDrag();
            state = rescaleImage(state, {width: next.naturalWidth, height: next.naturalHeight});
            viewport.replaceChildren(next);
            image = next;
            size();
            render();
        },
    };
}
