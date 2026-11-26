#requires -Version 5.1
<#
.SYNOPSIS
    生成 OCR 字色估计评测语料（0.29.5）：用 GDI 的真实 ClearType 渲染文字，并记录每段文字的
    颜色真值。全部程序化生成，不含私人截图或第三方素材。

.DESCRIPTION
    输出到 <OutputDir>/generated/：
        gen-*.png          语料图片
        manifest.json      每张图的类别、缩放、抗锯齿方式与逐行文字的颜色真值

    字色估计要解决的问题是 Windows ClearType 次像素抗锯齿带来的彩边（笔画仅约 1px 宽时没有
    任何像素是纯字色），所以语料必须由真实的系统文字光栅器生成，而不能像
    testdata/ocr/ppocrv6 的 golden corpus 那样用 Pillow 画（那是灰度抗锯齿）。

    生成后用真实 PP-OCR 模型识别一遍，得到评测脚本要用的字符框：
        cargo test -p blink-infra ocr_corpus_color_probe -- --ignored --nocapture

.PARAMETER OutputDir
    语料根目录，缺省为本脚本所在目录。

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File .\generate_corpus.ps1
#>
param(
    [string]$OutputDir = $PSScriptRoot
)

$ErrorActionPreference = 'Stop'

# 画布 / 文字输出 / 清单都在 C# 里（运行期编译，直接引用 System.Drawing）。PowerShell 的
# class 定义在脚本解析阶段就要解析类型，那时程序集还没加载，所以不能写成 PS 类。
if (-not ('Blink.InkCorpus.InkImage' -as [type])) {
    Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.Text;
using System.Text.RegularExpressions;
using System.Runtime.InteropServices;

namespace Blink.InkCorpus
{
    public class InkRun
    {
        public string Text, Ink, Font;
        public int Weight, X, W;
    }

    public class InkLine
    {
        public string Text;
        public int X, Y, W, H;
        public List<InkRun> Runs = new List<InkRun>();
        /// <summary>本行各颜色的非空白字符数，按首次出现排序——评测据此判断主体色。</summary>
        public List<Dictionary<string, object>> Ink = new List<Dictionary<string, object>>();
    }

    public class InkImage
    {
        // CharSet.Unicode：LOGFONT 的字体名与文字参数都按 UTF-16 编组（缺省的 Ansi 会把
        // ASCII 成对拼成汉字、字体名结构体布局错位）
        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        struct LOGFONT
        {
            public int lfHeight, lfWidth, lfEscapement, lfOrientation, lfWeight;
            public byte lfItalic, lfUnderline, lfStrikeOut, lfCharSet, lfOutPrecision;
            public byte lfClipPrecision, lfQuality, lfPitchAndFamily;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string lfFaceName;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct SIZE { public int cx, cy; }

        [DllImport("gdi32.dll", CharSet = CharSet.Unicode)] static extern IntPtr CreateFontIndirectW(ref LOGFONT lf);
        [DllImport("gdi32.dll")] static extern IntPtr SelectObject(IntPtr hdc, IntPtr obj);
        [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr obj);
        [DllImport("gdi32.dll")] static extern int SetTextColor(IntPtr hdc, int color);
        [DllImport("gdi32.dll")] static extern int SetBkMode(IntPtr hdc, int mode);
        [DllImport("gdi32.dll", CharSet = CharSet.Unicode)] static extern bool ExtTextOutW(IntPtr hdc, int x, int y, uint options, IntPtr clipRect, string text, int length, IntPtr dx);
        [DllImport("gdi32.dll", CharSet = CharSet.Unicode)] static extern bool GetTextExtentPoint32W(IntPtr hdc, string text, int length, out SIZE size);

        const byte DEFAULT_CHARSET = 1;
        const byte CLEARTYPE_QUALITY = 5;
        const byte ANTIALIASED_QUALITY = 4;
        const int TRANSPARENT = 1;

        public int Width, Height, Scale;
        public string Name, Category, Bg;
        public bool ClearType;
        Bitmap bitmap;
        Graphics graphics;
        List<InkLine> lines = new List<InkLine>();
        List<InkRun> pending;
        int lineX, lineY, linePx;
        bool lineShadow;
        string lineFont;

        public InkImage(int width, int height, string bg, string name, string category, int scale, bool clearType)
        {
            Width = width; Height = height; Bg = bg; Name = name; Category = category; Scale = scale; ClearType = clearType;
            bitmap = new Bitmap(width, height, PixelFormat.Format32bppRgb);
            graphics = Graphics.FromImage(bitmap);
            graphics.Clear(Hex(bg));
        }

        static Color Hex(string hex)
        {
            int v = Convert.ToInt32(hex, 16);
            return Color.FromArgb((v >> 16) & 255, (v >> 8) & 255, v & 255);
        }

        public InkImage Rect(int x, int y, int w, int h, string color)
        {
            using (SolidBrush brush = new SolidBrush(Hex(color))) graphics.FillRectangle(brush, x, y, w, h);
            return this;
        }

        public InkImage HorizontalGradient(int x, int y, int w, int h, string from, string to)
        {
            Rectangle rect = new Rectangle(x, y, w, h);
            using (LinearGradientBrush brush = new LinearGradientBrush(rect, Hex(from), Hex(to), 0f)) graphics.FillRectangle(brush, rect);
            return this;
        }

        public InkImage VerticalGradient(int x, int y, int w, int h, string from, string to)
        {
            Rectangle rect = new Rectangle(x, y, w, h);
            using (LinearGradientBrush brush = new LinearGradientBrush(rect, Hex(from), Hex(to), 90f)) graphics.FillRectangle(brush, rect);
            return this;
        }

        /// <summary>柔焦光斑：中心不透明、边缘透明的径向渐变椭圆，叠出低频变化的"虚化照片"底。</summary>
        public InkImage SoftBlob(int cx, int cy, int radius, int alpha, int r, int g, int b)
        {
            using (GraphicsPath path = new GraphicsPath())
            {
                path.AddEllipse(cx - radius, cy - radius, 2 * radius, 2 * radius);
                using (PathGradientBrush brush = new PathGradientBrush(path))
                {
                    brush.CenterColor = Color.FromArgb(alpha, r, g, b);
                    brush.SurroundColors = new Color[] { Color.FromArgb(0, r, g, b) };
                    graphics.FillEllipse(brush, cx - radius, cy - radius, 2 * radius, 2 * radius);
                }
            }
            return this;
        }

        /// <summary>把低分辨率的 source 双三次放大 scale 倍铺满本图：在 1/4 分辨率上画的光斑放大后
        /// 是平滑渐变（逐像素画出的抖动会把 PNG 撑大好几倍）。</summary>
        public InkImage BlitScaled(InkImage source, int scale)
        {
            graphics.InterpolationMode = InterpolationMode.HighQualityBicubic;
            graphics.DrawImage(source.bitmap, new Rectangle(0, 0, source.Width * scale, source.Height * scale));
            return this;
        }

        /// <summary>开始一行：x / y 是行单元左上角。shadow = 桌面图标标签那种柔和的深色投影。</summary>
        public InkImage Line(int x, int y, string font, int px, bool shadow)
        {
            lineX = x; lineY = y; linePx = px; lineShadow = shadow; lineFont = font;
            pending = new List<InkRun>();
            return this;
        }

        /// <summary>追加一段文字，颜色沿用上一段（空格、标点用）。</summary>
        public InkImage Run(string text) { return Run(text, null, 400, null); }

        /// <summary>追加一段同色的文字（缺省沿用本行字体、常规字重）。</summary>
        public InkImage Run(string text, string ink) { return Run(text, ink, 400, null); }

        public InkImage Run(string text, string ink, int weight) { return Run(text, ink, weight, null); }

        public InkImage Run(string text, string ink, int weight, string font)
        {
            InkRun run = new InkRun();
            run.Text = text; run.Ink = ink; run.Weight = weight; run.Font = font ?? lineFont;
            if (string.IsNullOrEmpty(run.Ink)) run.Ink = pending.Count > 0 ? pending[pending.Count - 1].Ink : "000000";
            pending.Add(run);
            return this;
        }

        /// <summary>结束本行：按累计排版宽度逐段输出，并把颜色真值记进清单。</summary>
        public InkImage EndLine()
        {
            InkLine line = new InkLine();
            line.X = lineX; line.Y = lineY;
            Dictionary<string, int> ink = new Dictionary<string, int>();
            List<string> inkOrder = new List<string>();
            if (lineShadow) DrawShadow();
            IntPtr hdc = graphics.GetHdc();
            try
            {
                int x = lineX;
                foreach (InkRun r in pending)
                {
                    int[] box = DrawText(hdc, r.Text, r.Font, r.Weight, Hex(r.Ink), x, lineY, ClearType);
                    x += box[0];
                    line.H = box[1];
                    InkRun copy = new InkRun();
                    copy.Text = r.Text; copy.Ink = r.Ink; copy.X = x - box[0]; copy.W = box[0];
                    line.Runs.Add(copy);
                    int chars = Regex.Replace(r.Text, @"\s", "").Length;
                    if (chars == 0) continue;
                    if (!ink.ContainsKey(r.Ink)) { ink[r.Ink] = 0; inkOrder.Add(r.Ink); }
                    ink[r.Ink] += chars;
                }
                line.W = x - lineX;
            }
            finally
            {
                graphics.ReleaseHdc(hdc);
            }
            StringBuilder text = new StringBuilder();
            foreach (InkRun r in line.Runs) text.Append(r.Text);
            line.Text = text.ToString();
            foreach (string key in inkOrder)
            {
                Dictionary<string, object> entry = new Dictionary<string, object>();
                entry["ink"] = key; entry["chars"] = ink[key];
                line.Ink.Add(entry);
            }
            lines.Add(line);
            pending = null;
            return this;
        }

        /// <summary>带投影的行先画投影：同一行文字用灰度抗锯齿画成黑字白底的蒙版，模糊后下移
        /// 1px、按 60% 不透明度叠上去——桌面图标标签的投影是晕开的半透明深色，不是 1px 硬边。</summary>
        void DrawShadow()
        {
            using (Bitmap mask = new Bitmap(Width, Height, PixelFormat.Format32bppRgb))
            using (Graphics mg = Graphics.FromImage(mask))
            {
                mg.Clear(Color.White);
                IntPtr mhdc = mg.GetHdc();
                int x = lineX;
                int bottom = lineY;
                try
                {
                    foreach (InkRun r in pending)
                    {
                        int[] box = DrawText(mhdc, r.Text, r.Font, r.Weight, Color.Black, x, lineY, false);
                        x += box[0];
                        bottom = lineY + box[1];
                    }
                }
                finally
                {
                    mg.ReleaseHdc(mhdc);
                }
                const int pad = 6;      // 晕开的范围（模糊半径 × 2）再加余量
                Rectangle region = new Rectangle(Math.Max(0, lineX - pad), Math.Max(0, lineY - pad), 0, 0);
                region.Width = Math.Min(Width, x + pad) - region.X;
                region.Height = Math.Min(Height, bottom + pad + 1) - region.Y;
                CompositeShadow(bitmap, mask, region, 1, 0.6f, Hex("0c1014"));
            }
        }

        /// <summary>把蒙版（黑字白底）的覆盖率做两遍 3×3 盒式模糊（近似高斯），下移 dy 像素后
        /// 以 opacity 的不透明度作为投影色 color 叠到 target 的 region 上。</summary>
        static void CompositeShadow(Bitmap target, Bitmap mask, Rectangle region, int dy, float opacity, Color color)
        {
            int w = region.Width, h = region.Height;
            float[] cov = new float[w * h];
            BitmapData md = mask.LockBits(region, ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
            int mStride = Math.Abs(md.Stride);
            byte[] maskBytes = new byte[mStride * h];
            Marshal.Copy(md.Scan0, maskBytes, 0, maskBytes.Length);
            mask.UnlockBits(md);
            for (int y = 0; y < h; y++)
                for (int x = 0; x < w; x++)
                    cov[y * w + x] = (255 - maskBytes[y * mStride + x * 4]) / 255f;

            // 可分离的盒式模糊：先横向再纵向，边缘夹取；两遍之后近似高斯
            float[] tmp = new float[cov.Length];
            for (int pass = 0; pass < 2; pass++)
            {
                for (int y = 0; y < h; y++)
                    for (int x = 0; x < w; x++)
                    {
                        float sum = 0;
                        for (int k = -1; k <= 1; k++)
                            sum += cov[y * w + Math.Max(0, Math.Min(w - 1, x + k))];
                        tmp[y * w + x] = sum / 3f;
                    }
                for (int y = 0; y < h; y++)
                    for (int x = 0; x < w; x++)
                    {
                        float sum = 0;
                        for (int k = -1; k <= 1; k++)
                            sum += tmp[Math.Max(0, Math.Min(h - 1, y + k)) * w + x];
                        cov[y * w + x] = sum / 3f;
                    }
            }

            BitmapData td = target.LockBits(region, ImageLockMode.ReadWrite, PixelFormat.Format32bppArgb);
            int tStride = Math.Abs(td.Stride);
            byte[] targetBytes = new byte[tStride * h];
            Marshal.Copy(td.Scan0, targetBytes, 0, targetBytes.Length);
            for (int y = 0; y < h; y++)
            {
                int sy = y - dy;
                if (sy < 0 || sy >= h) continue;
                for (int x = 0; x < w; x++)
                {
                    float a = opacity * cov[sy * w + x];
                    if (a <= 0) continue;
                    int o = y * tStride + x * 4;        // 32bpp：B, G, R, X
                    targetBytes[o] = (byte)Math.Round(targetBytes[o] + (color.B - targetBytes[o]) * a);
                    targetBytes[o + 1] = (byte)Math.Round(targetBytes[o + 1] + (color.G - targetBytes[o + 1]) * a);
                    targetBytes[o + 2] = (byte)Math.Round(targetBytes[o + 2] + (color.R - targetBytes[o + 2]) * a);
                }
            }
            Marshal.Copy(targetBytes, 0, td.Scan0, targetBytes.Length);
            target.UnlockBits(td);
        }

        /// <summary>用 GDI 在 (x, y)（行单元左上角）输出一段文字，返回 [排版宽度, 行单元高度]。
        /// clearType = false 时用灰度抗锯齿。</summary>
        int[] DrawText(IntPtr hdc, string text, string face, int weight, Color color, int x, int y, bool clearType)
        {
            LOGFONT lf = new LOGFONT();
            lf.lfHeight = -linePx;                 // 负值 = 字符高度（em，像素）
            lf.lfWeight = weight;
            lf.lfCharSet = DEFAULT_CHARSET;        // 缺字形的字符（如等宽字体里的中文）由系统字体链接回退
            lf.lfQuality = clearType ? CLEARTYPE_QUALITY : ANTIALIASED_QUALITY;
            lf.lfFaceName = face;
            IntPtr font = CreateFontIndirectW(ref lf);
            IntPtr old = SelectObject(hdc, font);
            SetTextColor(hdc, color.R | (color.G << 8) | (color.B << 16));    // COLORREF: 0x00BBGGRR
            SetBkMode(hdc, TRANSPARENT);
            ExtTextOutW(hdc, x, y, 0, IntPtr.Zero, text, text.Length, IntPtr.Zero);
            SIZE size;
            GetTextExtentPoint32W(hdc, text, text.Length, out size);
            SelectObject(hdc, old);
            DeleteObject(font);
            return new int[] { size.cx, size.cy };
        }

        public void Save(string path)
        {
            bitmap.Save(path, ImageFormat.Png);
        }

        public int LineCount { get { return lines.Count; } }

        public List<Dictionary<string, object>> ManifestLines()
        {
            List<Dictionary<string, object>> result = new List<Dictionary<string, object>>();
            foreach (InkLine line in lines)
            {
                Dictionary<string, object> rect = new Dictionary<string, object>();
                rect["x"] = line.X; rect["y"] = line.Y; rect["w"] = line.W; rect["h"] = line.H;
                Dictionary<string, object> item = new Dictionary<string, object>();
                item["text"] = line.Text; item["rect"] = rect; item["ink"] = line.Ink;
                result.Add(item);
            }
            return result;
        }

        public void Dispose()
        {
            graphics.Dispose();
            bitmap.Dispose();
        }
    }
}
'@
}

function New-InkImage([int]$w, [int]$h, [string]$bg, [string]$name, [string]$category, [int]$scale, [bool]$clearType) {
    return [Blink.InkCorpus.InkImage]::new($w, $h, $bg, $name, $category, $scale, $clearType)
}

<# 往行对象上按顺序追加若干段常规字重的文字并结束本行。runs 是 @((文字, 颜色), …)。
   PowerShell 的链式调用不能可靠地跨行（行首的点、续行符各有解析陷阱），长链一律走这里。 #>
function Add-Line($img, [int]$x, [int]$y, [string]$font, [int]$px, [object[]]$runs) {
    # 只有一段文字时 @( @('a', 'b') ) 会被摊平成两个字符串——按单段处理
    if ($runs.Count -ge 2 -and $runs[0] -is [string]) { $runs = , @($runs[0], $runs[1]) }
    $line = $img.Line($x, $y, $font, $px, $false)
    foreach ($r in $runs) {
        if ($r.Count -ge 2) { [void]$line.Run($r[0], $r[1]) } else { [void]$line.Run($r[0]) }    # 不带颜色的段沿用上一段
    }
    [void]$line.EndLine()
}

$Mono = 'Consolas'
$Ui = 'Microsoft YaHei UI'

# ── 深色代码界面（本 phase 的主场景：13px 等宽字体、ClearType 彩边最重）──────────
# 配色取 JetBrains 深色主题的语法色：关键字 / 函数调用 / 字符串 / 属性名 / 标识符 / 嵌入提示 / 注释
$Kw = 'cf8e6d'; $Fn = '56a8f5'; $Str = '6aab73'; $Prop = 'c77dbb'; $Id = 'bcbec4'
$Hint = '858a91'; $Comment = '7a7e85'; $Num = '2aacb8'; $LineNo = '4b5059'

function New-DarkCode([string]$name, [int]$scale) {
    # 1x：行高 24px、行号栏 30px；2x 等比放大（高 DPI 下笔画变粗、出现满覆盖像素）
    $px = 13 * $scale
    $lh = 24 * $scale
    $gutter = 30 * $scale
    $img = New-InkImage (760 * $scale) (7 * $lh + 20 * $scale) '1e1f22' $name 'dark-code' $scale $true
    [void]$img.Rect($gutter, 0, 2 * $scale, $img.Height, '2b2d30')    # 行号栏分隔线
    $y0 = 10 * $scale

    foreach ($i in 1..6) {
        Add-Line $img (10 * $scale) ($y0 + ($i - 1) * $lh) $Mono $px @(, @("$i", $LineNo))
    }

    $x = ($gutter + 12) * $scale
    $ind = $x + 2 * $px

    Add-Line $img $x $y0 $Mono $px @(
        @('// 创建会话：发送消息并等待回复', $Comment)
    )
    Add-Line $img $x ($y0 + $lh) $Mono $px @(
        @('export', $Kw), @(' '), @('function', $Kw), @(' '), @('chatPrompt', $Id), @('(', $Id),
        @('conversationId', $Id), @(': ', $Id), @('string', $Hint), @(', ', $Id),
        @('message', $Id), @(': ', $Id), @('string', $Hint), @(') {', $Id)
    )
    Add-Line $img $ind ($y0 + 2 * $lh) $Mono $px @(
        @('return', $Kw), @(' '), @('invoke', $Fn), @('(', $Id), @('"chat_prompt"', $Str), @(', ', $Id),
        @('args', $Id), @(': ', $Id), @('{ ', $Id), @('verbose', $Prop), @(': ', $Id), @('false', $Kw), @(' });', $Id)
    )
    Add-Line $img $x ($y0 + 3 * $lh) $Mono $px @(, @('}', $Id))
    Add-Line $img $x ($y0 + 4 * $lh) $Mono $px @(
        @('const', $Kw), @(' '), @('timeout', $Id), @(' = ', $Id), @('30000', $Num), @(';', $Id)
    )
    Add-Line $img $x ($y0 + 5 * $lh) $Mono $px @(
        @('groupId', $Prop), @(': ', $Id), @('opts.', $Id), @('groupId', $Prop), @(' ', $Id),
        @('?? ', $Id), @('null', $Kw), @(',', $Id)
    )
    return $img
}

# ── 浅色界面：标题 / 正文 / 链接 / 状态文字 / 选中行 / 浅色主题代码块 ──────────────
# clearType = $false 时用灰度抗锯齿光栅化（关闭 ClearType 时的系统文字外观）。
function New-LightUi([string]$name, [bool]$clearType) {
    $category = if ($clearType) { 'light-ui' } else { 'gray-aa' }
    $img = New-InkImage 600 330 'eef1f4' $name $category 1 $clearType
    [void]$img.Rect(20, 16, 560, 298, 'ffffff')      # 卡片
    [void]$img.Rect(24, 152, 552, 30, 'ddf4ff')      # 选中行
    [void]$img.Rect(24, 232, 552, 62, 'f6f8fa')      # 代码块

    [void]$img.Line(40, 30, $Ui, 18, $false).Run('Blink 设置', '1f2328', 700).EndLine()
    [void]$img.Line(40, 66, $Ui, 14, $false).Run('通用设置 General', '57606a').EndLine()
    [void]$img.Line(40, 96, $Ui, 13, $false).Run('启动时自动检查更新，所有数据都在本地处理。', '24292f').EndLine()
    [void]$img.Line(40, 122, $Ui, 13, $false).Run('阅读使用文档 ', '24292f').Run('Read the guide', '0969da').EndLine()
    [void]$img.Line(44, 158, $Ui, 13, $false).Run('外观 Appearance', '0969da').EndLine()
    [void]$img.Line(40, 194, $Ui, 13, $false).Run('已启用 Enabled', '1a7f37', 600).Run('    ').Run('同步失败 Sync failed', 'cf222e').EndLine()
    [void]$img.Line(40, 218, $Ui, 12, $false).Run('版本 0.29.5 · 本地模式 · 上次同步 10:32', '6e7781').EndLine()

    # 浅色主题代码块：VS 浅色语法色
    Add-Line $img 36 240 $Mono 13 @(
        @('const', '0000ff'), @(' '), @('timeout', '001080'), @(' = ', '001080'), @('30000', '09885a'),
        @('; ', '001080'), @('// 超时时间', '008000')
    )
    Add-Line $img 36 264 $Mono 13 @(
        @('invoke', '795e26'), @('(', '001080'), @('"chat_prompt"', 'a31515'), @(');', '001080')
    )
    return $img
}

# ── 壁纸照片：低频变化的虚化照片底 + 带柔和投影的白色标签（桌面图标文字）────────────
function New-Wallpaper {
    $img = New-InkImage 560 340 '1b2a38' 'gen-wallpaper' 'wallpaper-photo' 1 $true
    # 光斑画在 1/4 分辨率上再放大
    $small = New-InkImage 140 85 '1b2a38' 'wallpaper-base' 'wallpaper-photo' 1 $true
    [void]$small.VerticalGradient(0, 0, 140, 85, '1b2a38', '2e4a3c')
    $rnd = [System.Random]::new(20261126)
    $hues = @(@(214, 120, 60), @(60, 140, 200), @(210, 70, 90), @(120, 190, 110), @(200, 170, 60), @(150, 90, 200), @(70, 190, 180))
    foreach ($i in 1..22) {
        $c = $hues[$rnd.Next(0, $hues.Count)]
        [void]$small.SoftBlob($rnd.Next(0, 140), $rnd.Next(0, 85), $rnd.Next(15, 38), $rnd.Next(120, 210), $c[0], $c[1], $c[2])
    }
    [void]$img.BlitScaled($small, 4)
    $small.Dispose()
    [void]$img.Line(36, 96, $Ui, 12, $true).Run('此电脑', 'ffffff').EndLine()
    [void]$img.Line(150, 96, $Ui, 12, $true).Run('回收站', 'ffffff').EndLine()
    [void]$img.Line(270, 96, $Ui, 12, $true).Run('Documents', 'ffffff').EndLine()
    [void]$img.Line(410, 96, $Ui, 12, $true).Run('Photos 2026', 'ffffff').EndLine()
    [void]$img.Line(36, 228, $Ui, 12, $true).Run('项目资料', 'ffffff').EndLine()
    [void]$img.Line(190, 228, $Ui, 12, $true).Run('blink-backup.zip', 'ffffff').EndLine()
    [void]$img.Line(400, 228, $Ui, 12, $true).Run('音乐', 'ffffff').EndLine()
    return $img
}

# ── 渐变底：深色渐变上的浅色标题 + 亮色渐变上的深色文字 ───────────────────────────
function New-Gradient {
    $img = New-InkImage 680 320 '0f2027' 'gen-gradient' 'gradient' 1 $true
    [void]$img.HorizontalGradient(0, 0, 680, 160, '0f2027', '2c5364')
    [void]$img.HorizontalGradient(0, 160, 680, 160, 'ff9966', 'ff5e62')
    [void]$img.Line(48, 34, $Ui, 30, $false).Run('轻启动，快如闪电', 'ffffff', 700).EndLine()
    [void]$img.Line(50, 92, $Ui, 14, $false).Run('本地优先的效率启动器 Local-first launcher', 'dbeafe').EndLine()
    [void]$img.Line(48, 194, $Ui, 22, $false).Run('立即开始 Get started', '3d1300', 700).EndLine()
    [void]$img.Line(50, 240, $Ui, 14, $false).Run('免费开源 Free and open source', '4a1a1a').EndLine()
    return $img
}

$generatedDir = Join-Path $OutputDir 'generated'
[void](New-Item -ItemType Directory -Force -Path $generatedDir)

$images = @(
    (New-DarkCode 'gen-dark-code' 1)
    (New-DarkCode 'gen-hidpi-code' 2)
    (New-LightUi 'gen-light-ui' $true)
    (New-LightUi 'gen-gray-aa' $false)
    (New-Wallpaper)
    (New-Gradient)
)

$items = @()
foreach ($img in $images) {
    $img.Save((Join-Path $generatedDir "$($img.Name).png"))
    $items += [ordered]@{
        image = "$($img.Name).png"
        category = $img.Category
        scale = $img.Scale
        textRendering = if ($img.ClearType) { 'cleartype' } else { 'grayscale-aa' }
        width = $img.Width
        height = $img.Height
        background = $img.Bg
        lines = $img.ManifestLines()
    }
    Write-Host "$($img.Name).png  $($img.Width)x$($img.Height)  $($img.LineCount) 行"
    $img.Dispose()
}

$fontFiles = [ordered]@{}
foreach ($pair in @(@('Consolas', 'consola.ttf'), @('Microsoft YaHei UI', 'msyh.ttc'))) {
    $fontFiles[$pair[0]] = $pair[1]
}

$manifest = [ordered]@{
    version = '1.0'
    generator = 'generate_corpus.ps1'
    note = '程序化生成，不含私人截图或第三方素材。文字由 GDI 以真实 ClearType（cleartype）或灰度抗锯齿（grayscale-aa）光栅化；ink 是逐行各颜色的非空白字符数，按首次出现排序。字形随系统字体版本变化，换机器重新生成的图片与入库版本可能不同。'
    fonts = $fontFiles
    items = $items
}
# 紧凑输出：清单是给评测脚本读的生成物，PowerShell 5.1 的缩进输出会把 7KB 内容撑到近 60KB
$json = $manifest | ConvertTo-Json -Depth 8 -Compress
[System.IO.File]::WriteAllText((Join-Path $generatedDir 'manifest.json'), $json + "`n", [System.Text.UTF8Encoding]::new($false))
Write-Host "manifest.json  $($items.Count) 张"
