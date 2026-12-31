$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$assetsDir = Join-Path $root 'assets'
if (!(Test-Path $assetsDir)) { New-Item -ItemType Directory -Path $assetsDir | Out-Null }

$icoPath = Join-Path $assetsDir 'deskpilot.ico'
$png256Path = Join-Path $assetsDir 'deskpilot-256.png'
$previewPath = Join-Path $assetsDir 'icon-preview.png'

$code = @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.IO;

public static class DeskPilotIconGenerator
{
    private static GraphicsPath CreateRoundedRect(float x, float y, float w, float h, float r)
    {
        float d = r * 2f;
        var p = new GraphicsPath();
        p.AddArc(x, y, d, d, 180, 90);
        p.AddArc(x + w - d, y, d, d, 270, 90);
        p.AddArc(x + w - d, y + h - d, d, d, 0, 90);
        p.AddArc(x, y + h - d, d, d, 90, 90);
        p.CloseFigure();
        return p;
    }

    /// <summary>
    /// Ultra-sharp Monochrome Architectural DeskPilot Brand Icon (Lume-inspired crisp B&W luxury):
    /// - Matte pure obsidian squircle (#0A0A0C -> #14151A) with razor-thin #2C3038 edge rim
    /// - Pure crisp white (#FFFFFF) geometric architectural "DP" monogram with 45-degree chamfered outer cuts
    /// - Zero blue/cyan gradients, zero blueprint grids, zero bento-box dots
    /// - Pixel-aligned bold geometry for crystal-clear legibility from 16px tray to 256px Dock/Explorer
    /// </summary>
    public static Bitmap RenderIcon(int size)
    {
        bool tiny = size <= 20;
        bool small = size <= 32;

        var bmp = new Bitmap(size, size, PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(bmp))
        {
            g.Clear(Color.Transparent);
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.InterpolationMode = InterpolationMode.HighQualityBicubic;
            g.CompositingQuality = CompositingQuality.HighQuality;
            g.PixelOffsetMode = PixelOffsetMode.HighQuality;

            float s = size;
            float pad = tiny ? 0.5f : (small ? 1.0f : s * 0.038f);
            float boxW = s - pad * 2f;
            float boxH = s - pad * 2f;
            float rad = tiny ? 3.5f : (boxW * 0.225f);

            using (var squircle = CreateRoundedRect(pad, pad, boxW, boxH, rad))
            {
                // 1. Deep Obsidian Black Matte Backdrop (#08080A -> #101114, zero banding)
                using (var bgBrush = new LinearGradientBrush(
                    new PointF(0, 0),
                    new PointF(s, s),
                    Color.FromArgb(255, 7, 7, 9),
                    Color.FromArgb(255, 16, 17, 20)))
                {
                    g.FillPath(bgBrush, squircle);
                }

                var prevClip = g.Clip;
                g.SetClip(squircle);

                // 2. Razor-Sharp Geometric Architectural "DP" Monogram in Pure Crisp White
                Func<float, float> X = nx => pad + boxW * (nx / 100f);
                Func<float, float> Y = ny => pad + boxH * (ny / 100f);

                float top = tiny ? 21.0f : (small ? 23.0f : 24.5f);
                float bot = tiny ? 79.0f : (small ? 77.0f : 75.5f);
                float stroke = tiny ? 11.5f : (small ? 10.6f : 9.8f);
                float bevel = tiny ? 7.5f : (small ? 8.5f : 9.5f);

                using (var whiteBrush = new SolidBrush(Color.FromArgb(255, 255, 255, 255)))
                {
                    // --- Architectural "D" (left: 16..46.5) ---
                    float dL = tiny ? 14.5f : 16.5f;
                    float dR = tiny ? 45.5f : 46.5f;
                    using (var dPath = new GraphicsPath(FillMode.Alternate))
                    {
                        dPath.AddPolygon(new[]
                        {
                            new PointF(X(dL), Y(top)),
                            new PointF(X(dR - bevel), Y(top)),
                            new PointF(X(dR), Y(top + bevel)),
                            new PointF(X(dR), Y(bot - bevel)),
                            new PointF(X(dR - bevel), Y(bot)),
                            new PointF(X(dL), Y(bot))
                        });

                        float cL = dL + stroke;
                        float cR = dR - stroke;
                        float cT = top + stroke;
                        float cB = bot - stroke;
                        float cBev = Math.Max(3.5f, bevel * 0.52f);
                        dPath.AddPolygon(new[]
                        {
                            new PointF(X(cL), Y(cT)),
                            new PointF(X(cR - cBev), Y(cT)),
                            new PointF(X(cR), Y(cT + cBev)),
                            new PointF(X(cR), Y(cB - cBev)),
                            new PointF(X(cR - cBev), Y(cB)),
                            new PointF(X(cL), Y(cB))
                        });

                        g.FillPath(whiteBrush, dPath);
                    }

                    // --- Architectural "P" (right: 54..85.5) ---
                    float pL = tiny ? 54.5f : 54.5f;
                    float pR = tiny ? 85.5f : 84.5f;
                    float pMid = tiny ? 55.5f : 54.5f;
                    using (var pPath = new GraphicsPath(FillMode.Alternate))
                    {
                        float pStemR = pL + stroke;
                        pPath.AddPolygon(new[]
                        {
                            new PointF(X(pL), Y(top)),
                            new PointF(X(pR - bevel), Y(top)),
                            new PointF(X(pR), Y(top + bevel)),
                            new PointF(X(pR), Y(pMid - bevel * 0.85f)),
                            new PointF(X(pR - bevel * 0.85f), Y(pMid)),
                            new PointF(X(pStemR), Y(pMid)),
                            new PointF(X(pStemR), Y(bot)),
                            new PointF(X(pL), Y(bot))
                        });

                        float pcL = pStemR;
                        float pcR = pR - stroke;
                        float pcT = top + stroke;
                        float pcB = pMid - stroke * 0.90f;
                        float pcBev = Math.Max(2.5f, bevel * 0.42f);
                        if (pcR > pcL + 2f && pcB > pcT + 2f)
                        {
                            pPath.AddPolygon(new[]
                            {
                                new PointF(X(pcL), Y(pcT)),
                                new PointF(X(pcR - pcBev), Y(pcT)),
                                new PointF(X(pcR), Y(pcT + pcBev)),
                                new PointF(X(pcR), Y(pcB - pcBev)),
                                new PointF(X(pcR - pcBev), Y(pcB)),
                                new PointF(X(pcL), Y(pcB))
                            });
                        }

                        g.FillPath(whiteBrush, pPath);
                    }

                    // Crisp geometric pilot accent notch in P's lower-right negative space (sharp 45-deg wing)
                    if (!tiny)
                    {
                        using (var accentBrush = new SolidBrush(Color.FromArgb(215, 226, 232, 240)))
                        {
                            pPathAccent(g, accentBrush, X, Y, pR, bot, stroke);
                        }
                    }
                }

                g.Clip = prevClip;

                // 3. Crisp Thin Monochrome Graphite Rim (separates cleanly on both dark & light taskbars!)
                float rimW = tiny ? 0.9f : (small ? 1.0f : Math.Max(1.1f, s * 0.012f));
                using (var rimBrush = new LinearGradientBrush(
                    new PointF(0, 0),
                    new PointF(s, s),
                    Color.FromArgb(145, 255, 255, 255),
                    Color.FromArgb(65, 160, 165, 175)))
                using (var rimPen = new Pen(rimBrush, rimW))
                {
                    g.DrawPath(rimPen, squircle);
                }
            }
        }
        return bmp;
    }

    private static void pPathAccent(Graphics g, Brush brush, Func<float, float> X, Func<float, float> Y, float pR, float bot, float stroke)
    {
        float aw = stroke * 1.15f;
        float x1 = pR - aw;
        float x2 = pR;
        float y1 = bot - aw;
        float y2 = bot;
        g.FillPolygon(brush, new[]
        {
            new PointF(X(x2), Y(y1)),
            new PointF(X(x2), Y(y2)),
            new PointF(X(x1), Y(y2))
        });
    }

    private static byte[] EncodeBmpIcoFrame(Bitmap bmp)
    {
        int w = bmp.Width;
        int h = bmp.Height;
        int andStride = ((w + 31) / 32) * 4;
        int xorSize = w * h * 4;
        int andSize = andStride * h;

        using (var ms = new MemoryStream())
        using (var bw = new BinaryWriter(ms))
        {
            // BITMAPINFOHEADER (40 bytes)
            bw.Write((uint)40);           // biSize
            bw.Write((int)w);             // biWidth
            bw.Write((int)(h * 2));       // biHeight (XOR + AND)
            bw.Write((ushort)1);          // biPlanes
            bw.Write((ushort)32);         // biBitCount
            bw.Write((uint)0);            // biCompression = BI_RGB
            bw.Write((uint)(xorSize + andSize));
            bw.Write((int)0);
            bw.Write((int)0);
            bw.Write((uint)0);
            bw.Write((uint)0);

            // XOR bitmap: bottom-up BGRA
            for (int y = h - 1; y >= 0; y--)
            {
                for (int x = 0; x < w; x++)
                {
                    Color c = bmp.GetPixel(x, y);
                    bw.Write(c.B);
                    bw.Write(c.G);
                    bw.Write(c.R);
                    bw.Write(c.A);
                }
            }

            // AND mask: bottom-up 1bpp (1 = transparent when alpha == 0)
            byte[] row = new byte[andStride];
            for (int y = h - 1; y >= 0; y--)
            {
                Array.Clear(row, 0, row.Length);
                for (int x = 0; x < w; x++)
                {
                    if (bmp.GetPixel(x, y).A < 16)
                        row[x / 8] |= (byte)(0x80 >> (x % 8));
                }
                bw.Write(row);
            }
            return ms.ToArray();
        }
    }

    public static void GenerateAll(string icoPath, string png256Path, string previewPath)
    {
        int[] sizes = new[] { 16, 20, 24, 32, 48, 64, 128, 256 };
        var frames = new List<byte[]>();
        var bitmaps = new Dictionary<int, Bitmap>();

        foreach (int sz in sizes)
        {
            var bmp = RenderIcon(sz);
            bitmaps[sz] = bmp;
            if (sz <= 48)
            {
                // Official Windows ICO best practice: 32-bit ARGB DIB for <=48px (100% GDI/WinForms/Win32 compatible!)
                frames.Add(EncodeBmpIcoFrame(bmp));
            }
            else
            {
                // PNG-compressed frames for 64/128/256px (Explorer/Dock Jumbo HD!)
                using (var ms = new MemoryStream())
                {
                    bmp.Save(ms, ImageFormat.Png);
                    frames.Add(ms.ToArray());
                }
            }
        }

        bitmaps[256].Save(png256Path, ImageFormat.Png);

        using (var fs = new FileStream(icoPath, FileMode.Create, FileAccess.Write))
        using (var bw = new BinaryWriter(fs))
        {
            bw.Write((ushort)0);
            bw.Write((ushort)1);
            bw.Write((ushort)sizes.Length);

            int offset = 6 + sizes.Length * 16;
            for (int i = 0; i < sizes.Length; i++)
            {
                int sz = sizes[i];
                byte dim = (sz >= 256) ? (byte)0 : (byte)sz;
                bw.Write(dim);
                bw.Write(dim);
                bw.Write((byte)0);
                bw.Write((byte)0);
                bw.Write((ushort)1);
                bw.Write((ushort)32);
                bw.Write((uint)frames[i].Length);
                bw.Write((uint)offset);
                offset += frames[i].Length;
            }
            for (int i = 0; i < frames.Count; i++)
            {
                bw.Write(frames[i]);
            }
        }

        using (var sheet = new Bitmap(760, 360, PixelFormat.Format32bppArgb))
        using (var g = Graphics.FromImage(sheet))
        {
            g.SmoothingMode = SmoothingMode.AntiAlias;
            using (var lightBg = new SolidBrush(Color.FromArgb(255, 229, 229, 229)))
                g.FillRectangle(lightBg, 0, 0, 760, 180);
            using (var darkBg = new SolidBrush(Color.FromArgb(255, 19, 34, 56)))
                g.FillRectangle(darkBg, 0, 180, 760, 180);

            int[] showSizes = new[] { 128, 64, 48, 32, 24, 16 };
            int x = 36;
            using (var font = new Font("Segoe UI", 10f, FontStyle.Bold))
            using (var darkTxt = new SolidBrush(Color.FromArgb(255, 30, 41, 59)))
            using (var lightTxt = new SolidBrush(Color.FromArgb(255, 226, 232, 240)))
            {
                foreach (int sz in showSizes)
                {
                    var b = bitmaps[sz];
                    g.DrawImage(b, x, 90 - sz / 2, sz, sz);
                    g.DrawString(sz + "px", font, darkTxt, x, 155);
                    g.DrawImage(b, x, 270 - sz / 2, sz, sz);
                    g.DrawString(sz + "px", font, lightTxt, x, 332);
                    x += sz + 44;
                }
            }
            sheet.Save(previewPath, ImageFormat.Png);
        }

        foreach (var kv in bitmaps) kv.Value.Dispose();
    }
}
'@

Add-Type -TypeDefinition $code -ReferencedAssemblies @('System.Drawing')
[DeskPilotIconGenerator]::GenerateAll($icoPath, $png256Path, $previewPath)
$fi = Get-Item -LiteralPath $icoPath
Write-Host ("Generated {0} ({1:N1} KB) + preview" -f $fi.Name, ($fi.Length / 1KB))
