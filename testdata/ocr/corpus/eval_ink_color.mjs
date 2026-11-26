#!/usr/bin/env node
//! OCR 字色估计的真实渲染评测（0.29.5）。
//!
//! 对 testdata/ocr/corpus/ 下的图片走生产路径的同一组函数逐行估计字色：
//! 行映射用标注引擎的 toOverlayLines，配色用 overlay-ink-color.js（背景平均色、
//! 去彩边字色估计、译文选色）。生成图（generated/）带颜色真值，逐行比对并给出色差；
//! 顶层的真实截图（本地文件，不入库）没有真值，只列出估计结果供人眼核对。
//!
//! 用法：
//!   node testdata/ocr/corpus/eval_ink_color.mjs            # 全部图片，逐行表格 + 汇总
//!   node testdata/ocr/corpus/eval_ink_color.mjs --check    # 追加：对生成图按真值断言，不达标退出码非零
//!   node testdata/ocr/corpus/eval_ink_color.mjs --png      # 追加：写人眼核对用的对比图
//!   node testdata/ocr/corpus/eval_ink_color.mjs --baseline <旧版 overlay-ink-color.js>   # 追加：与旧实现并排对比
//!   node testdata/ocr/corpus/eval_ink_color.mjs dark-code hidpi   # 只跑文件名含这些片段的图片
//!
//! 图片缺 OCR 结果（results/<stem>.ocr.json）时跳过并提示；生成图的 OCR 结果由
//! `cargo test -p blink-infra ocr_corpus_color_probe -- --ignored --nocapture` 产生。

import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';
import {fileURLToPath, pathToFileURL} from 'node:url';

const CORPUS = path.dirname(fileURLToPath(import.meta.url));
const args = process.argv.slice(2);
const flags = new Set(args.filter((a) => a.startsWith('--')));
const baselineAt = flags.has('--baseline') ? args[args.indexOf('--baseline') + 1] : null;
const nameFilters = args.filter((a, i) => !a.startsWith('--') && args[i - 1] !== '--baseline');

// 标注引擎依赖 DOM（只在实际绘制时用到），离线只需要它的 toOverlayLines 纯函数。
globalThis.window = globalThis;
globalThis.document = {
    getElementById: () => null,
    createElement: () => ({
        style: {}, setAttribute() {}, removeAttribute() {}, addEventListener() {}, appendChild() {},
        getContext: () => null,
    }),
    body: {appendChild() {}, contains: () => false, classList: {add() {}, remove() {}}},
    addEventListener() {}, removeEventListener() {}, querySelector: () => null, querySelectorAll: () => [],
};

const inkColor = await import(pathToFileURL(path.join(CORPUS, '../../../frontend/js/screenshot/overlay-ink-color.js')).href);
const {toOverlayLines} = await import(pathToFileURL(path.join(CORPUS, '../../../frontend/js/screenshot/annotation-engine.js')).href);
const baseline = baselineAt ? await import(pathToFileURL(path.resolve(baselineAt)).href) : null;
const {
    sampleAverageBackgroundColorFromPixels: sampleBg, sampleOriginalInkColorsFromPixels: sampleInk,
    chooseStableTranslatedInk, pickInkColorByBg,
} = inkColor;

// ── 颜色与色差 ────────────────────────────────────────────────────────

/** 'rrggbb' / '#rrggbb' → [r, g, b]。 */
const hexRgb = (hex) => {
    const h = String(hex).replace('#', '');
    return [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16));
};
const rgbHex = (c) => '#' + c.map((v) => Math.round(v).toString(16).padStart(2, '0')).join('');
/** 'rgb(r, g, b)' / '#rgb' / '#rrggbb' → [r, g, b]；解析失败返回 null。 */
const parseCss = (css) => {
    const text = String(css || '');
    const m = /rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)/.exec(text);
    if (m) return [+m[1], +m[2], +m[3]];
    const h = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(text.trim());
    if (!h) return null;
    const raw = h[1].length === 3 ? h[1].split('').map((c) => c + c).join('') : h[1];
    return [0, 2, 4].map((i) => parseInt(raw.slice(i, i + 2), 16));
};

/** CIELAB ΔE76（< 2.3 人眼不可辨）。 */
function deltaE76(a, b) {
    const lab = (rgb) => {
        const f = (v) => {
            v /= 255;
            return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
        };
        const [r, g, bl] = rgb.map(f);
        const x = (0.4124 * r + 0.3576 * g + 0.1805 * bl) / 0.95047;
        const y = (0.2126 * r + 0.7152 * g + 0.0722 * bl);
        const z = (0.0193 * r + 0.1192 * g + 0.9505 * bl) / 1.08883;
        const k = (t) => (t > 0.008856 ? Math.cbrt(t) : 7.787 * t + 16 / 116);
        return [116 * k(y) - 16, 500 * (k(x) - k(y)), 200 * (k(y) - k(z))];
    };
    const la = lab(a);
    return Math.hypot(...lab(b).map((v, i) => v - la[i]));
}
const nearestDelta = (c, candidates) => Math.min(...candidates.map((t) => deltaE76(c, t)));

// ── PNG 编解码（8-bit 非 interlace：gray / rgb / palette + alpha）──────────

function decodePng(buf) {
    const sig = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    if (!buf.subarray(0, 8).equals(sig)) throw new Error('非 PNG 文件');
    let off = 8, width = 0, height = 0, bitDepth = 0, colorType = 0, interlace = 0;
    let palette = null;
    const idat = [];
    while (off < buf.length) {
        const len = buf.readUInt32BE(off);
        const type = buf.toString('ascii', off + 4, off + 8);
        const data = buf.subarray(off + 8, off + 8 + len);
        if (type === 'IHDR') {
            width = data.readUInt32BE(0);
            height = data.readUInt32BE(4);
            bitDepth = data[8];
            colorType = data[9];
            interlace = data[12];
        } else if (type === 'PLTE') palette = data;
        else if (type === 'IDAT') idat.push(data);
        else if (type === 'IEND') break;
        off += 12 + len;
    }
    if (bitDepth !== 8) throw new Error(`不支持的位深 ${bitDepth}`);
    if (interlace !== 0) throw new Error('不支持 interlace PNG');
    const channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[colorType];
    if (!channels) throw new Error(`不支持的 colorType ${colorType}`);
    const raw = zlib.inflateSync(Buffer.concat(idat));
    const stride = width * channels;
    const out = new Uint8ClampedArray(width * height * 4);
    const pals = [];
    if (palette) for (let i = 0; i < palette.length; i += 3) pals.push([palette[i], palette[i + 1], palette[i + 2]]);
    let prev = new Uint8Array(stride);
    for (let y = 0; y < height; y++) {
        const rs = y * (stride + 1);
        const filter = raw[rs];
        const row = new Uint8Array(stride);
        for (let i = 0; i < stride; i++) {
            const x = raw[rs + 1 + i];
            const a = i >= channels ? row[i - channels] : 0;
            const b = prev[i];
            const c = i >= channels ? prev[i - channels] : 0;
            let v;
            if (filter === 0) v = x;
            else if (filter === 1) v = x + a;
            else if (filter === 2) v = x + b;
            else if (filter === 3) v = x + Math.floor((a + b) / 2);
            else {
                const p = a + b - c, pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
                v = x + (pa <= pb && pa <= pc ? a : (pb <= pc ? b : c));
            }
            row[i] = v & 0xff;
        }
        prev = row;
        for (let x = 0; x < width; x++) {
            const si = x * channels, di = (y * width + x) * 4;
            if (colorType === 3) {
                const [r, g, b] = pals[row[si]] || [0, 0, 0];
                out[di] = r; out[di + 1] = g; out[di + 2] = b; out[di + 3] = 255;
            } else if (colorType === 0) {
                out[di] = out[di + 1] = out[di + 2] = row[si]; out[di + 3] = 255;
            } else if (colorType === 4) {
                out[di] = out[di + 1] = out[di + 2] = row[si]; out[di + 3] = row[si + 1];
            } else {
                out[di] = row[si]; out[di + 1] = row[si + 1]; out[di + 2] = row[si + 2];
                out[di + 3] = channels === 4 ? row[si + 3] : 255;
            }
        }
    }
    return {width, height, data: out};
}

/** RGBA8 → PNG（filter 0），仅供人工目检对比图。 */
function encodePng(width, height, rgba) {
    const raw = Buffer.alloc(height * (width * 4 + 1));
    for (let y = 0; y < height; y++) {
        raw[y * (width * 4 + 1)] = 0;
        Buffer.from(rgba.buffer, rgba.byteOffset + y * width * 4, width * 4).copy(raw, y * (width * 4 + 1) + 1);
    }
    const crcTable = encodePng._t || (encodePng._t = (() => {
        const t = new Int32Array(256);
        for (let n = 0; n < 256; n++) {
            let c = n;
            for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
            t[n] = c;
        }
        return t;
    })());
    const crc32 = (b) => {
        let c = -1;
        for (let i = 0; i < b.length; i++) c = crcTable[(c ^ b[i]) & 0xff] ^ (c >>> 8);
        return (c ^ -1) >>> 0;
    };
    const chunk = (type, data) => {
        const len = Buffer.alloc(4);
        len.writeUInt32BE(data.length);
        const td = Buffer.concat([Buffer.from(type, 'ascii'), data]);
        const crc = Buffer.alloc(4);
        crc.writeUInt32BE(crc32(td));
        return Buffer.concat([len, td, crc]);
    };
    const ihdr = Buffer.alloc(13);
    ihdr.writeUInt32BE(width, 0);
    ihdr.writeUInt32BE(height, 4);
    ihdr[8] = 8; ihdr[9] = 6;
    return Buffer.concat([
        Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
        chunk('IHDR', ihdr), chunk('IDAT', zlib.deflateSync(raw)), chunk('IEND', Buffer.alloc(0)),
    ]);
}

// ── 语料清单 ──────────────────────────────────────────────────────────

/** (图片目录, 结果子目录)：顶层是本地真实截图，generated/ 是入库的程序化语料。 */
function collectImages() {
    const items = [];
    for (const [dir, sub] of [[CORPUS, ''], [path.join(CORPUS, 'generated'), 'generated']]) {
        if (!fs.existsSync(dir)) continue;
        for (const f of fs.readdirSync(dir).sort()) {
            if (!f.endsWith('.png')) continue;
            const stem = f.slice(0, -4);
            if (nameFilters.length && !nameFilters.some((s) => stem.includes(s))) continue;
            items.push({stem, file: path.join(dir, f), sub});
        }
    }
    return items;
}

function loadManifest() {
    const file = path.join(CORPUS, 'generated', 'manifest.json');
    if (!fs.existsSync(file)) return new Map();
    const manifest = JSON.parse(fs.readFileSync(file, 'utf8'));
    return new Map(manifest.items.map((item) => [item.image, {category: item.category, item}]));
}

/** 清单行与 OCR 行按矩形匹配：OCR 行包含清单行的中心，取重叠面积最大者。 */
function matchTruthLine(truthLines, rect) {
    let best = null;
    let bestOverlap = 0;
    for (const truth of truthLines) {
        const t = truth.rect;
        const overlap = Math.max(0, Math.min(rect.x + rect.w, t.x + t.w) - Math.max(rect.x, t.x))
            * Math.max(0, Math.min(rect.y + rect.h, t.y + t.h) - Math.max(rect.y, t.y));
        if (overlap > bestOverlap) {
            bestOverlap = overlap;
            best = truth;
        }
    }
    // 清单的行单元比字形高（含行距空白），重叠面积达到清单行宽 × 字号的一半即认可
    return best && bestOverlap >= best.rect.w * 4 ? best : null;
}

/** 一行的生产路径估计结果（给定实现）。 */
function estimate(mod, img, line) {
    const r = line.rect;
    const bgCss = mod.sampleAverageBackgroundColorFromPixels(img, r) || 'rgba(255, 255, 255, 0.95)';
    const sampled = mod.sampleOriginalInkColorsFromPixels(
        img, r, bgCss, line.charRects, line.wordRects, line.srcText);
    const translated = sampled
        ? mod.chooseStableTranslatedInk(sampled, mod.pickInkColorByBg(bgCss), bgCss) : null;
    return {bgCss, sampled, translated};
}

/**
 * 生成图的一行对真值的四项色差（null = 该项不适用）：
 * - ink      行级字色到"占比 ≥ 15% 的真值色"的最小色差
 * - miss     占比 ≥ 25% 的真值色到调色板的最小色差，取最大（真值色漏检）
 * - spurious 占归属字符 ≥ 15% 的调色板色到真值色的最小色差，取最大（凭空多出的颜色）
 * - trans    译文色到"占比 ≥ 15% 的真值色"的最小色差
 */
function truthDeltas(sampled, translated, truth) {
    const total = truth.ink.reduce((s, k) => s + k.chars, 0);
    const major = truth.ink.filter((k) => k.chars / total >= 0.15).map((k) => hexRgb(k.ink));
    const out = {ink: null, miss: null, spurious: null, trans: null};
    if (!sampled) return out;
    const ink = parseCss(sampled.ink);
    out.ink = nearestDelta(ink, major);
    const trans = parseCss(translated);
    out.trans = trans ? nearestDelta(trans, major) : null;
    const palette = (sampled.palette || []).map((k) => ({rgb: parseCss(k.rgb), n: k.n}));
    if (palette.length) {
        const all = truth.ink.map((k) => hexRgb(k.ink));
        const units = palette.reduce((s, k) => s + k.n, 0);
        out.miss = Math.max(...truth.ink
            .filter((k) => k.chars / total >= 0.25)
            .map((k) => nearestDelta(hexRgb(k.ink), palette.map((p) => p.rgb))));
        out.spurious = Math.max(0, ...palette
            .filter((k) => k.n >= Math.max(2, units * 0.15))
            .map((k) => nearestDelta(k.rgb, all)));
    }
    return out;
}

const mean = (xs) => (xs.length ? xs.reduce((a, b) => a + b, 0) / xs.length : NaN);
const fmt = (v) => (v == null || Number.isNaN(v) ? '  -  ' : v.toFixed(1).padStart(5));

// ── 主流程 ────────────────────────────────────────────────────────────

const manifest = loadManifest();
const images = collectImages();
if (images.length === 0) {
    console.error('❌ 没有匹配的语料图片');
    process.exit(1);
}
const compareDir = path.join(CORPUS, 'results', 'ink-compare');
const categories = new Map();   // category → 各项色差数组
const failures = [];

for (const {stem, file, sub} of images) {
    const ocrFile = path.join(CORPUS, 'results', sub, `${stem}.ocr.json`);
    if (!fs.existsSync(ocrFile)) {
        console.log(`\n## ${stem}.png：缺 OCR 结果（${path.relative(CORPUS, ocrFile)}），跳过`);
        continue;
    }
    const img = decodePng(fs.readFileSync(file));
    const lines = toOverlayLines(JSON.parse(fs.readFileSync(ocrFile, 'utf8')));
    const truth = manifest.get(`${stem}.png`) || null;
    console.log(`\n## ${stem}.png（${img.width}x${img.height}，${lines.length} 行${truth ? `，真值：${truth.category}` : '，本地真实截图，无真值'}）`);
    const truthHead = truth ? ' 真值 | 行级 ΔE | 漏检 | 多出 | 译文 ΔE |' : '';
    console.log(`| # | 文本 | 行级字色${baseline ? '（旧 → 新）' : ''} | 调色板 | 译文色 |${truthHead}`);
    console.log('|---|---|---|---|---|' + (truth ? '---|---|---|---|---|' : ''));
    const strips = [];
    lines.forEach((line, i) => {
        const now = estimate(inkColor, img, line);
        const old = baseline ? estimate(baseline, img, line) : null;
        const text = line.srcText.length > 26 ? line.srcText.slice(0, 26) + '…' : line.srcText;
        const palette = now.sampled && now.sampled.palette
            ? now.sampled.palette.map((k) => `${rgbHex(parseCss(k.rgb))}×${k.n}`).join(' ')
            : (now.sampled ? '（整行路径）' : '—');
        const inkCell = old
            ? `${old.sampled ? rgbHex(parseCss(old.sampled.ink)) : '—'} → ${now.sampled ? rgbHex(parseCss(now.sampled.ink)) : '—'}`
            : (now.sampled ? rgbHex(parseCss(now.sampled.ink)) : '—');
        let tail = '';
        let deltas = null;
        if (truth) {
            const truthLine = matchTruthLine(truth.item.lines, line.rect);
            deltas = truthDeltas(now.sampled, now.translated, truthLine || {ink: []});
            const truthCell = truthLine ? truthLine.ink.map((k) => `${k.ink}×${k.chars}`).join(' ') : '未匹配';
            tail = ` | ${truthCell} | ${fmt(deltas.ink)} | ${fmt(deltas.miss)} | ${fmt(deltas.spurious)} | ${fmt(deltas.trans)} |`;
        }
        console.log(`| ${i + 1} | ${text.replaceAll('|', '\\|')} | ${inkCell} | ${palette} | ${now.translated ? rgbHex(parseCss(now.translated)) : '—'} |${tail}`);
        if (deltas) {
            const bucket = categories.get(truth.category) || {ink: [], miss: [], spurious: [], trans: []};
            for (const key of Object.keys(bucket)) if (deltas[key] != null) bucket[key].push(deltas[key]);
            categories.set(truth.category, bucket);
        }
        strips.push({line, bg: parseCss(now.bgCss), sampled: now.sampled, translated: now.translated && parseCss(now.translated)});
    });
    if (truth && strips.length === 0) failures.push(`${stem}.png：OCR 没有识别出任何行`);
    if (!flags.has('--png')) continue;
    fs.mkdirSync(compareDir, {recursive: true});
    fs.writeFileSync(path.join(compareDir, `${stem}.png`), encodePng(...renderCompare(img, strips)));
}

// 汇总：生成图按类别的色差均值
if (categories.size) {
    console.log('\n## 汇总（生成图，ΔE76 均值）');
    console.log('| 类别 | 行数 | 行级字色 | 真值漏检 | 多出颜色 | 译文色 |');
    console.log('|---|---|---|---|---|---|');
    for (const [category, bucket] of categories) {
        console.log(`| ${category} | ${bucket.ink.length} | ${fmt(mean(bucket.ink)).trim()} | ${fmt(mean(bucket.miss)).trim()} | ${fmt(mean(bucket.spurious)).trim()} | ${fmt(mean(bucket.trans)).trim()} |`);
    }
}

// --check：对生成图按真值断言（各类别 ΔE76 均值上限）。入库的图片与字符框是固定的，评测
// 结果不随机器变化；阈值取当前实测值（见 README）的约两倍，留出重新生成语料后的浮动
if (flags.has('--check')) {
    const LIMITS = {
        'dark-code': {ink: 4, miss: 4, spurious: 4, trans: 4},
        'light-ui': {ink: 3, miss: 8, spurious: 3, trans: 3},
        'gray-aa': {ink: 2, miss: 2, spurious: 2, trans: 2},
        'wallpaper-photo': {ink: 3, miss: 3, spurious: 3, trans: 3},
        gradient: {ink: 2, miss: 2, spurious: 2, trans: 2},
    };
    const required = ['dark-code', 'light-ui', 'gray-aa', 'wallpaper-photo', 'gradient'];
    for (const category of required) {
        if (!categories.has(category)) failures.push(`缺少类别 ${category} 的生成图或其 OCR 结果`);
    }
    for (const [category, bucket] of categories) {
        for (const [key, limit] of Object.entries(LIMITS[category] || {})) {
            const value = mean(bucket[key]);
            if (Number.isNaN(value)) {
                failures.push(`${category}：没有可评估的 ${key} 数据`);
            } else if (value > limit) {
                failures.push(`${category}：${key} 色差均值 ${value.toFixed(1)} 超过 ${limit}`);
            }
        }
    }
    if (failures.length) {
        console.error('\n❌ 未达标：');
        for (const f of failures) console.error(`  - ${f}`);
        process.exit(1);
    }
    console.log('\n✅ 生成图全部达标');
}

/** 对比图：每个识别行一条带——原图（3×）在上，其下两排色条（逐字符色 / 译文色），左侧色块为背景平均色。 */
function renderCompare(img, strips) {
    const SCALE = 3, ROW_H = 10, GAP = 3, SW = 34;
    const lineWidth = Math.max(1, ...strips.map((s) => s.line.rect.x + s.line.rect.w));
    const W = lineWidth * SCALE + SW + GAP * 2;
    const rowH = (s) => Math.ceil(s.line.rect.h) * SCALE + ROW_H * 2 + GAP * 3;
    const H = strips.reduce((h, s) => h + rowH(s), GAP);
    const out = new Uint8ClampedArray(W * H * 4).fill(255);
    const put = (x, y, c) => {
        if (x < 0 || y < 0 || x >= W || y >= H || !c) return;
        const k = (y * W + x) * 4;
        out[k] = c[0]; out[k + 1] = c[1]; out[k + 2] = c[2]; out[k + 3] = 255;
    };
    let y = GAP;
    for (const s of strips) {
        const r = s.line.rect;
        const rh = Math.ceil(r.h);
        for (let yy = 0; yy < rh * SCALE; yy++) {
            for (let xx = 0; xx < SW; xx++) put(xx, y + yy, yy < (rh * SCALE >> 1) ? s.bg : s.translated);
            for (let xx = 0; xx < Math.ceil(r.w) * SCALE; xx++) {
                const sx = Math.min(img.width - 1, Math.max(0, Math.round(r.x) + (xx / SCALE | 0)));
                const sy = Math.min(img.height - 1, Math.max(0, Math.round(r.y) + (yy / SCALE | 0)));
                const k = (sy * img.width + sx) * 4;
                put(SW + GAP + xx, y + yy, [img.data[k], img.data[k + 1], img.data[k + 2]]);
            }
        }
        // 逐字符色条：有字符框按字符框画；否则整行画行级字色
        const chars = s.line.charRects;
        const inks = s.sampled && s.sampled.charInks;
        const y0 = y + rh * SCALE + GAP;
        for (let yy = 0; yy < ROW_H; yy++) for (let xx = 0; xx < Math.ceil(r.w) * SCALE; xx++) put(SW + GAP + xx, y0 + yy, s.bg);
        const paint = (x0, x1, css) => {
            const c = parseCss(css);
            if (!c) return;
            for (let yy = 0; yy < ROW_H; yy++) {
                for (let xx = Math.round((x0 - r.x) * SCALE); xx < Math.max(xx0(x0, r), Math.round((x1 - r.x) * SCALE)); xx++) put(SW + GAP + xx, y0 + yy, c);
            }
        };
        const xx0 = (x0, r) => Math.round((x0 - r.x) * SCALE) + 1;
        if (s.sampled && chars && chars.length && inks && inks.length === chars.length) {
            chars.forEach((cr, ci) => paint(cr.x, cr.x + cr.w, inks[ci] || s.sampled.ink));
        } else if (s.sampled) {
            paint(r.x, r.x + r.w, s.sampled.ink);
        }
        y += rowH(s);
    }
    return [W, H, out];
}
