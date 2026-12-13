//! 用户图片编辑会话的唯一状态所有者。
//!
//! 截图 SESSION 只负责捕获；本对象只描述编辑器当前消费的图片来源、底图与输出
//! 生命周期。它不持有 ImageStash 引用，也不读取任何 Tauri API。
//!
//! 0.31.8：宿主为每次打开下发会话身份与提交目标，随会话保存在这里。确认、显式
//! 输出与取消都带着会话身份回传，写到哪里由宿主按会话内保存的目标决定。

export const IMAGE_SOURCE = Object.freeze({
    NONE: 'none',
    SCREENSHOT: 'screenshot',
    LONG_SCREENSHOT: 'long-screenshot',
    CLIPBOARD: 'clipboard',
    HISTORY: 'history',
    PIN: 'pin',
});

/** 确认按钮的去向，由宿主随会话下发。 */
export const COMMIT_TARGET = Object.freeze({
    CLIPBOARD: 'clipboard',
    PIN: 'pin',
    PANEL_IMAGE: 'panel_image',
});

/** 确认就是写回原处的目标：再留「钉图」会造出第二份。 */
export function writesBackInPlace(target) {
    return target === COMMIT_TARGET.PIN || target === COMMIT_TARGET.PANEL_IMAGE;
}

const COMMIT_TARGETS = Object.values(COMMIT_TARGET);

export class ImageEditorSession {
    constructor() {
        this.epoch = 0;
        this.reset();
    }

    get active() {
        return this.source !== IMAGE_SOURCE.NONE;
    }

    get canvasBacked() {
        return this.baseCanvas !== null;
    }

    get canUseCaptureCropFastPath() {
        return this.source === IMAGE_SOURCE.SCREENSHOT && !this.canvasBacked;
    }

    /** 提交与收尾请求随带的会话身份；没绑定会话（截图会话、图片尚未载入）为 null。 */
    get binding() {
        return this.sessionRef ? {sessionRef: this.sessionRef, generation: this.generation} : null;
    }

    /** 确认按钮的去向；只有宿主绑定了提交目标的会话才有。 */
    get commitTarget() {
        return this.sessionRef ? this.commitTargetKind : null;
    }

    reset() {
        this.epoch = (this.epoch || 0) + 1;
        this.source = IMAGE_SOURCE.NONE;
        this.baseCanvas = null;
        this.screenX = 0;
        this.screenY = 0;
        this.ownsScreenshotSession = false;
        this.sessionRef = null;
        this.generation = 0;
        this.commitTargetKind = null;
    }

    beginScreenshotSelection() {
        this.reset();
        this.source = IMAGE_SOURCE.SCREENSHOT;
        this.ownsScreenshotSession = true;
    }

    /** 图片解码前也能按会话取消。底图就绪前保持 active 为 false。 */
    bindHostSession(binding) {
        if (typeof binding?.sessionRef !== 'string' || !binding.sessionRef
            || !Number.isSafeInteger(binding.generation) || !COMMIT_TARGETS.includes(binding.target)) {
            throw new TypeError('图片编辑会话缺少宿主下发的会话身份或提交目标');
        }
        this.sessionRef = binding.sessionRef;
        this.generation = binding.generation;
        this.commitTargetKind = binding.target;
    }

    /**
     * @param {string} source 图片来源（IMAGE_SOURCE）
     * @param {HTMLCanvasElement} baseCanvas 会话底图
     * @param {object} [options] 长截图会话的屏幕落点；其余来源必须带 `binding`
     * @param {{sessionRef: string, generation: number, target: string}} [options.binding]
     *   宿主随会话下发的身份与提交目标
     */
    beginCanvasSource(source, baseCanvas, options = {}) {
        if (!baseCanvas || !Number.isFinite(baseCanvas.width) || !Number.isFinite(baseCanvas.height)
            || baseCanvas.width < 1 || baseCanvas.height < 1) {
            throw new TypeError('图片编辑底图必须是非空 canvas');
        }
        if (![IMAGE_SOURCE.LONG_SCREENSHOT, IMAGE_SOURCE.CLIPBOARD, IMAGE_SOURCE.HISTORY, IMAGE_SOURCE.PIN].includes(source)) {
            throw new TypeError(`不支持的图片编辑来源: ${source}`);
        }
        const binding = options.binding;
        // 长截图仍属于截图会话，走截图输出；其余来源的确认要回到宿主认得的会话里。
        if (source !== IMAGE_SOURCE.LONG_SCREENSHOT) {
            this.bindHostSession(binding);
        } else {
            this.sessionRef = null;
            this.generation = 0;
            this.commitTargetKind = null;
        }
        this.epoch = (this.epoch || 0) + 1;
        this.source = source;
        this.baseCanvas = baseCanvas;
        this.screenX = Number.isFinite(options.screenX) ? options.screenX : 0;
        this.screenY = Number.isFinite(options.screenY) ? options.screenY : 0;
        this.ownsScreenshotSession = source === IMAGE_SOURCE.LONG_SCREENSHOT;
    }
}
