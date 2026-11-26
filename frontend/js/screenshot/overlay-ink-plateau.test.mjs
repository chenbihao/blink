//! 实心平台判别（overlay-ink-plateau.js，0.29.5）定向用例。
//!
//! 直接调用纯函数，用字符画出来的人工像素钉住"过冲之下的字色"判别：
//! 1. GDI 浅底深字：横笔画的精确字色被越过的彩边夹住 → 认作平台
//! 2. 深底浅字：横笔画左端略欠，同一个字被拆成两簇 → 欠覆盖的那簇不是平台
//! 3. 字色与背景在某个通道上相近：几个灰阶的差别不算"越过"
//! 4. 正常抗锯齿：横笔画上下有过渡行，被更深像素夹住的未满混合色不是平台

import {describe, test} from 'node:test';
import assert from 'node:assert/strict';
import {consistentClusters, findOvershootPlateau} from './overlay-ink-plateau.js';

/**
 * 按字符画图：rows 里每个字符对应 colors 中的一个颜色（'.' 恒为背景）。
 * 返回图像数据、宽度与候选像素（全部非背景像素，按行优先）。
 */
function paint(rows, colors, bg) {
    const iw = rows[0].length;
    const data = new Uint8ClampedArray(iw * rows.length * 4);
    const px = [];
    rows.forEach((row, y) => [...row].forEach((ch, x) => {
        const c = ch === '.' ? bg : colors[ch];
        const o = (y * iw + x) * 4;
        data[o] = c[0];
        data[o + 1] = c[1];
        data[o + 2] = c[2];
        data[o + 3] = 255;
        if (ch !== '.') px.push(y * iw + x);
    }));
    return {data, iw, px, bg: {r: bg[0], g: bg[1], b: bg[2]}};
}

const hex = (c) => ['#', ...['r', 'g', 'b'].map((k) => Math.round(c[k]).toString(16).padStart(2, '0'))].join('');

/** 一致紧簇（十六进制，按像素数降序）与其中被认作过冲平台的那个。 */
function judge(img) {
    const solids = consistentClusters(img.data, img.px, img.bg);
    const plateau = findOvershootPlateau(img.data, img.iw, img.px, img.bg, solids);
    return {solids: solids.map((s) => hex(s.rgb)), plateau: plateau ? hex(plateau.rgb) : null};
}

describe('过冲之下的字色', () => {
    test('GDI 浅底深字：横笔画的精确字色被越过的彩边夹住 → 认作平台', () => {
        // 竖笔画的每一列都是彩边：左列绿通道越过字色，右列红通道越过字色；横笔画整行是精确字色
        const img = paint([
            '.......',
            '.L####R',
            '.L#cR..',
            '.L####R',
            '.L#cR..',
            '.L####R',
            '.......',
        ], {
            '#': [87, 96, 106], c: [87, 96, 106],
            L: [80, 11, 98], R: [11, 96, 60],
        }, [255, 255, 255]);
        const {solids, plateau} = judge(img);
        assert.deepEqual(solids, ['#57606a'], '彩边列相对其它像素是"斜向"的，不构成一致紧簇');
        assert.equal(plateau, '#57606a');
    });

    test('深底浅字：横笔画左端略欠，同一个字被拆成两簇 → 欠覆盖的那簇不是平台', () => {
        // 左端像素与真字色相距 18：够分成两簇，又近到算作同一批成员——单看"越过 + 硬边
        // 连续段"它完全合格
        const img = paint([
            '.a###..',
            '.......',
            '.a###..',
            '.......',
            '.a###..',
        ], {'#': [86, 168, 245], a: [68, 168, 245]}, [30, 30, 35]);
        const {solids, plateau} = judge(img);
        assert.deepEqual(solids, ['#56a8f5', '#44a8f5']);
        assert.equal(plateau, null, '更大的那簇没有过冲，外推即可');
    });

    test('字色与背景在某个通道上相近：几个灰阶的差别不算"越过"', () => {
        // 蓝通道上背景→字色只有 10 级跨度，右侧 3 个像素相对左端"越过"了一倍，实际只差 5 级
        const img = paint([
            '.aaa#..',
            '.......',
            '.aaa#..',
            '.......',
            '.aaa#..',
        ], {'#': [115, 118, 124], a: [100, 117, 119]}, [43, 67, 114]);
        assert.equal(judge(img).plateau, null);
    });
});

describe('正常抗锯齿不误认', () => {
    test('横笔画上下有过渡行：被更深像素左右夹住的未满混合色不是平台', () => {
        // 灰度抗锯齿：横笔画整行是 60% 覆盖，上下各有一行 30% 的过渡；中段两侧是 80% 的深色
        const img = paint([
            '.TTTTTTT.',
            '.QQPPPQQ.',
            '.TTTTTTT.',
        ], {T: [205, 207, 210], P: [154, 160, 166], Q: [121, 128, 136]}, [255, 255, 255]);
        const {solids, plateau} = judge(img);
        assert.deepEqual(solids, ['#cdcfd2', '#798088', '#9aa0a6']);
        assert.equal(plateau, null, '"越过"是相对候选色定义的，对很淡的候选色，相邻更深的未满像素也算越过');
    });

    test('竖笔画的列不构成水平连续段：过冲行里没有横笔画的字形认不出平台', () => {
        const img = paint([
            '.......',
            '.L#cR..',
            '.L#cR..',
            '.L#cR..',
            '.......',
        ], {
            '#': [87, 96, 106], c: [87, 96, 106],
            L: [80, 11, 98], R: [11, 96, 60],
        }, [255, 255, 255]);
        assert.equal(judge(img).plateau, null, '由估计器的行级归簇兜底');
    });
});
