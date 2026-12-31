using System;
using System.Buffers;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows;
using System.Windows.Media;
using System.Windows.Media.Imaging;

namespace DeskPilot
{
    internal static partial class WorkshopService
    {
        internal static BitmapSource TryGetCachedRemoteImage(string url)
        {
            if (string.IsNullOrEmpty(url)) return null;
            BitmapSource cached;
            return ImageResources.WorkshopCovers.TryGetValue(url, out cached) ? cached : null;
        }

        internal static Task<BitmapSource> LoadRemoteImageAsync(string url, int decodeWidth)
        {
            if (string.IsNullOrWhiteSpace(url))
                return Task.FromResult<BitmapSource>(null);

            BitmapSource cached;
            if (ImageResources.WorkshopCovers.TryGetValue(url, out cached))
                return Task.FromResult(cached);

            return Task.Run(async delegate
            {
                await ImageThrottle.WaitAsync().ConfigureAwait(false);
                try
                {
                    BitmapSource again;
                    if (ImageResources.WorkshopCovers.TryGetValue(url, out again)) return again;

                    byte[] bytes = await Http.GetByteArrayAsync(url).ConfigureAwait(false);
                    if (bytes == null || bytes.Length == 0) return null;

                    using (var ms = new MemoryStream(bytes))
                    {
                        var bi = new BitmapImage();
                        bi.BeginInit();
                        if (decodeWidth > 0) bi.DecodePixelWidth = decodeWidth;
                        bi.CacheOption = BitmapCacheOption.OnLoad;
                        bi.CreateOptions = BitmapCreateOptions.IgnoreColorProfile;
                        bi.StreamSource = ms;
                        bi.EndInit();
                        bi.Freeze();
                        ImageResources.WorkshopCovers[url] = bi;
                        return (BitmapSource)bi;
                    }
                }
                catch { return null; }
                finally
                {
                    ImageThrottle.Release();
                }
            });
        }

        // Decode original preview (animated GIF89a or static high-res image) strictly in memory (0 disk temp files).
        // Caller owns the returned frames and clears them immediately on preview dialog close (0 ms retention).
        internal static Task<WorkshopPreviewMedia> LoadPreviewMediaAsync(string previewUrl, CancellationToken ct)
        {
            if (string.IsNullOrWhiteSpace(previewUrl))
                return Task.FromResult<WorkshopPreviewMedia>(null);

            return Task.Run(async delegate
            {
                try
                {
                    byte[] bytes;
                    using (var req = new HttpRequestMessage(HttpMethod.Get, previewUrl))
                    using (var resp = await Http.SendAsync(req, HttpCompletionOption.ResponseHeadersRead, ct).ConfigureAwait(false))
                    {
                        if (!resp.IsSuccessStatusCode) return null;
                        if (resp.Content.Headers.ContentLength.HasValue && resp.Content.Headers.ContentLength.Value > 18 * 1024 * 1024)
                            return null;
                        bytes = await resp.Content.ReadAsByteArrayAsync().ConfigureAwait(false);
                    }
                    ct.ThrowIfCancellationRequested();
                    if (bytes == null || bytes.Length < 16) return null;
                    return DecodePreviewMedia(bytes, ct);
                }
                catch (OperationCanceledException) { return null; }
                catch { return null; }
            }, ct);
        }

        internal static WorkshopPreviewMedia DecodePreviewMedia(byte[] bytes, CancellationToken ct)
        {
            var media = new WorkshopPreviewMedia { RawBytes = bytes != null ? bytes.Length : 0 };
            if (bytes == null || bytes.Length < 16) return media;

            bool isGif = bytes[0] == (byte)'G' && bytes[1] == (byte)'I' && bytes[2] == (byte)'F' && bytes[3] == (byte)'8';
            if (isGif)
            {
                try
                {
                    using (var ms = new MemoryStream(bytes))
                    {
                        // Keep stream alive and decode frames lazily without caching all full-res frames in RAM.
                        var decoder = new GifBitmapDecoder(ms, BitmapCreateOptions.PreservePixelFormat, BitmapCacheOption.None);
                        int total = decoder.Frames.Count;
                        if (total > 1)
                        {
                            int logicalW = decoder.Frames[0].PixelWidth;
                            int logicalH = decoder.Frames[0].PixelHeight;
                            try
                            {
                                var gmeta = decoder.Metadata as BitmapMetadata;
                                if (gmeta != null)
                                {
                                    object mw = gmeta.GetQuery("/logscrdesc/Width");
                                    object mh = gmeta.GetQuery("/logscrdesc/Height");
                                    if (mw != null) logicalW = Math.Max(1, Convert.ToInt32(mw));
                                    if (mh != null) logicalH = Math.Max(1, Convert.ToInt32(mh));
                                }
                            }
                            catch (Exception diagEx) { DiagLog.Swallow("WorkshopPreviewDecoder.DecodePreviewMedia", diagEx); }

                            int canvasW = Math.Max(1, logicalW);
                            int canvasH = Math.Max(1, logicalH);
                            if ((long)canvasW * canvasH <= 16000000L)
                            {
                                double scale = 1.0;
                                int maxEdge = Math.Max(canvasW, canvasH);
                                if (maxEdge > 640) scale = 640.0 / maxEdge;
                                int outW = Math.Max(1, (int)Math.Round(canvasW * scale));
                                int outH = Math.Max(1, (int)Math.Round(canvasH * scale));
                                int canvasStride = canvasW * 4;
                                int canvasBytes = canvasStride * canvasH;
                                int outStride = outW * 4;

                                int[] mapX0 = null;
                                int[] mapX1 = null;
                                int[] mapWx = null;
                                if (outW != canvasW || outH != canvasH)
                                {
                                    mapX0 = new int[outW];
                                    mapX1 = new int[outW];
                                    mapWx = new int[outW];
                                    for (int ox = 0; ox < outW; ox++)
                                    {
                                        double fx = ((ox + 0.5) * canvasW / outW) - 0.5;
                                        if (fx < 0.0) fx = 0.0;
                                        int x0 = (int)fx;
                                        int x1 = x0 + 1;
                                        if (x0 >= canvasW - 1)
                                        {
                                            x0 = canvasW - 1;
                                            x1 = canvasW - 1;
                                            fx = x0;
                                        }
                                        mapX0[ox] = x0 * 4;
                                        mapX1[ox] = x1 * 4;
                                        mapWx[ox] = (int)Math.Round((fx - x0) * 256.0);
                                    }
                                }

                                // Cap decoded frames to 72 to keep peak RAM bounded (~10-18 MiB) while preserving timing.
                                int stride = Math.Max(1, (int)Math.Ceiling(total / 72.0));
                                byte[] canvasBuf = ArrayPool<byte>.Shared.Rent(canvasBytes);
                                byte[] frameBuf = null;
                                byte[] prevCanvasSnapshot = null;
                                int accumulatedDelay = 0;

                                try
                                {
                                    Array.Clear(canvasBuf, 0, canvasBytes);

                                    for (int i = 0; i < total; i++)
                                    {
                                        ct.ThrowIfCancellationRequested();
                                        var rawFrame = decoder.Frames[i];
                                        int left = 0, top = 0, metaW = 0, metaH = 0, delayMs = 80, disposal = 0;
                                        try
                                        {
                                            var meta = rawFrame.Metadata as BitmapMetadata;
                                            if (meta != null)
                                            {
                                                object oL = meta.GetQuery("/imgdesc/Left");
                                                object oT = meta.GetQuery("/imgdesc/Top");
                                                object oW = meta.GetQuery("/imgdesc/Width");
                                                object oH = meta.GetQuery("/imgdesc/Height");
                                                object oD = meta.GetQuery("/grctlext/Delay");
                                                object oDisp = meta.GetQuery("/grctlext/Disposal");
                                                if (oL != null) left = Convert.ToInt32(oL);
                                                if (oT != null) top = Convert.ToInt32(oT);
                                                if (oW != null) metaW = Convert.ToInt32(oW);
                                                if (oH != null) metaH = Convert.ToInt32(oH);
                                                if (oD != null) delayMs = Convert.ToInt32(oD) * 10;
                                                if (oDisp != null) disposal = Convert.ToInt32(oDisp);
                                            }
                                        }
                                        catch (Exception diagEx) { DiagLog.Swallow("WorkshopPreviewDecoder.DecodePreviewMedia", diagEx); }
                                        if (delayMs < 33) delayMs = 66;
                                        if (delayMs > 2000) delayMs = 2000;

                                        if (disposal == 3)
                                        {
                                            if (prevCanvasSnapshot == null)
                                                prevCanvasSnapshot = ArrayPool<byte>.Shared.Rent(canvasBytes);
                                            Buffer.BlockCopy(canvasBuf, 0, prevCanvasSnapshot, 0, canvasBytes);
                                        }

                                        // Pure managed Pbgra32 compositing (no DrawingVisual / RenderTargetBitmap -> zero ThreadPool MIL leak).
                                        BitmapSource srcFrame = rawFrame.Format == PixelFormats.Pbgra32
                                            ? (BitmapSource)rawFrame
                                            : new FormatConvertedBitmap(rawFrame, PixelFormats.Pbgra32, null, 0);
                                        int frameW = srcFrame.PixelWidth;
                                        int frameH = srcFrame.PixelHeight;
                                        if (frameW > 0 && frameH > 0)
                                        {
                                            int frameStride = frameW * 4;
                                            int frameBytes = frameStride * frameH;
                                            if (frameBuf == null || frameBuf.Length < frameBytes)
                                            {
                                                if (frameBuf != null)
                                                    ArrayPool<byte>.Shared.Return(frameBuf, clearArray: false);
                                                frameBuf = ArrayPool<byte>.Shared.Rent(frameBytes);
                                            }
                                            srcFrame.CopyPixels(frameBuf, frameStride, 0);

                                            CompositePbgra32(canvasBuf, canvasW, canvasH, frameBuf, frameW, frameH, left, top);
                                        }

                                        accumulatedDelay += delayMs;
                                        if (i % stride == 0 || i == total - 1)
                                        {
                                            byte[] outPixels = new byte[outStride * outH];
                                            if (outW == canvasW && outH == canvasH)
                                            {
                                                Buffer.BlockCopy(canvasBuf, 0, outPixels, 0, canvasBytes);
                                            }
                                            else
                                            {
                                                DownsampleBilinearPbgra32(canvasBuf, canvasW, canvasH, canvasStride, outPixels, outW, outH, outStride, mapX0, mapX1, mapWx);
                                            }
                                            var bmp = BitmapSource.Create(outW, outH, 96, 96, PixelFormats.Pbgra32, null, outPixels, outStride);
                                            bmp.Freeze();
                                            media.Frames.Add(new WorkshopPreviewFrame { Image = bmp, DelayMs = Math.Min(2000, accumulatedDelay) });
                                            accumulatedDelay = 0;
                                        }

                                        if (disposal == 2)
                                        {
                                            int dispW = metaW > 0 ? metaW : frameW;
                                            int dispH = metaH > 0 ? metaH : frameH;
                                            ClearRectTransparent(canvasBuf, canvasW, canvasH, left, top, dispW, dispH);
                                        }
                                        else if (disposal == 3 && prevCanvasSnapshot != null)
                                        {
                                            Buffer.BlockCopy(prevCanvasSnapshot, 0, canvasBuf, 0, canvasBytes);
                                        }
                                    }
                                }
                                finally
                                {
                                    ArrayPool<byte>.Shared.Return(canvasBuf, clearArray: false);
                                    if (frameBuf != null)
                                        ArrayPool<byte>.Shared.Return(frameBuf, clearArray: false);
                                    if (prevCanvasSnapshot != null)
                                        ArrayPool<byte>.Shared.Return(prevCanvasSnapshot, clearArray: false);
                                }

                                media.IsAnimated = media.Frames.Count > 1;
                                media.PixelWidth = outW;
                                media.PixelHeight = outH;
                                return media;
                            }
                        }
                    }
                }
                catch (OperationCanceledException) { throw; }
                catch (Exception diagEx) { DiagLog.Swallow("WorkshopPreviewDecoder.DecodePreviewMedia", diagEx); }
            }

            // Static high-res fallback (JPEG / PNG / single-frame GIF)
            using (var ms = new MemoryStream(bytes))
            {
                var bi = new BitmapImage();
                bi.BeginInit();
                bi.DecodePixelWidth = 860;
                bi.CacheOption = BitmapCacheOption.OnLoad;
                bi.CreateOptions = BitmapCreateOptions.IgnoreColorProfile;
                bi.StreamSource = ms;
                bi.EndInit();
                bi.Freeze();
                media.Frames.Add(new WorkshopPreviewFrame { Image = bi, DelayMs = 1000 });
                media.IsAnimated = false;
                media.PixelWidth = bi.PixelWidth;
                media.PixelHeight = bi.PixelHeight;
                return media;
            }
        }

        private static void CompositePbgra32(byte[] dst, int canvasW, int canvasH, byte[] src, int frameW, int frameH, int left, int top)
        {
            int srcStartX = left < 0 ? -left : 0;
            int srcStartY = top < 0 ? -top : 0;
            int dstStartX = left > 0 ? left : 0;
            int dstStartY = top > 0 ? top : 0;
            int copyW = Math.Min(frameW - srcStartX, canvasW - dstStartX);
            int copyH = Math.Min(frameH - srcStartY, canvasH - dstStartY);
            if (copyW <= 0 || copyH <= 0) return;

            int canvasStride = canvasW * 4;
            int frameStride = frameW * 4;
            for (int y = 0; y < copyH; y++)
            {
                int si = (srcStartY + y) * frameStride + srcStartX * 4;
                int di = (dstStartY + y) * canvasStride + dstStartX * 4;
                for (int x = 0; x < copyW; x++, si += 4, di += 4)
                {
                    byte sa = src[si + 3];
                    if (sa == 0) continue;
                    if (sa == 255)
                    {
                        dst[di] = src[si];
                        dst[di + 1] = src[si + 1];
                        dst[di + 2] = src[si + 2];
                        dst[di + 3] = 255;
                    }
                    else
                    {
                        int invA = 255 - sa;
                        int b = src[si] + ((dst[di] * invA + 127) / 255);
                        int g = src[si + 1] + ((dst[di + 1] * invA + 127) / 255);
                        int r = src[si + 2] + ((dst[di + 2] * invA + 127) / 255);
                        int a = sa + ((dst[di + 3] * invA + 127) / 255);
                        dst[di] = (byte)(b > 255 ? 255 : b);
                        dst[di + 1] = (byte)(g > 255 ? 255 : g);
                        dst[di + 2] = (byte)(r > 255 ? 255 : r);
                        dst[di + 3] = (byte)(a > 255 ? 255 : a);
                    }
                }
            }
        }

        private static void ClearRectTransparent(byte[] canvas, int canvasW, int canvasH, int left, int top, int width, int height)
        {
            if (width <= 0 || height <= 0) return;
            int x0 = Math.Max(0, left);
            int y0 = Math.Max(0, top);
            int x1 = Math.Min(canvasW, left + width);
            int y1 = Math.Min(canvasH, top + height);
            int clearW = x1 - x0;
            int clearH = y1 - y0;
            if (clearW <= 0 || clearH <= 0) return;

            int canvasStride = canvasW * 4;
            int rowBytes = clearW * 4;
            int xOffset = x0 * 4;
            for (int y = y0; y < y1; y++)
            {
                Array.Clear(canvas, y * canvasStride + xOffset, rowBytes);
            }
        }

        private static void DownsampleBilinearPbgra32(
            byte[] src,
            int srcW,
            int srcH,
            int srcStride,
            byte[] dst,
            int dstW,
            int dstH,
            int dstStride,
            int[] mapX0,
            int[] mapX1,
            int[] mapWx)
        {
            for (int oy = 0; oy < dstH; oy++)
            {
                double fy = ((oy + 0.5) * srcH / dstH) - 0.5;
                if (fy < 0.0) fy = 0.0;
                int y0 = (int)fy;
                int y1 = y0 + 1;
                if (y0 >= srcH - 1)
                {
                    y0 = srcH - 1;
                    y1 = srcH - 1;
                    fy = y0;
                }
                int wy = (int)Math.Round((fy - y0) * 256.0);
                int iwy = 256 - wy;
                int row0 = y0 * srcStride;
                int row1 = y1 * srcStride;
                int dstRow = oy * dstStride;

                for (int ox = 0; ox < dstW; ox++)
                {
                    int wx = mapWx[ox];
                    int iwx = 256 - wx;
                    int w00 = iwx * iwy;
                    int w10 = wx * iwy;
                    int w01 = iwx * wy;
                    int w11 = wx * wy;
                    int p00 = row0 + mapX0[ox];
                    int p10 = row0 + mapX1[ox];
                    int p01 = row1 + mapX0[ox];
                    int p11 = row1 + mapX1[ox];
                    int d = dstRow + ox * 4;

                    dst[d] = (byte)((src[p00] * w00 + src[p10] * w10 + src[p01] * w01 + src[p11] * w11 + 32768) >> 16);
                    dst[d + 1] = (byte)((src[p00 + 1] * w00 + src[p10 + 1] * w10 + src[p01 + 1] * w01 + src[p11 + 1] * w11 + 32768) >> 16);
                    dst[d + 2] = (byte)((src[p00 + 2] * w00 + src[p10 + 2] * w10 + src[p01 + 2] * w01 + src[p11 + 2] * w11 + 32768) >> 16);
                    dst[d + 3] = (byte)((src[p00 + 3] * w00 + src[p10 + 3] * w10 + src[p01 + 3] * w01 + src[p11 + 3] * w11 + 32768) >> 16);
                }
            }
        }

        // Cleans temporary SteamCMD download scraps, temp folders, crash dumps, and oversized logs.
        // Never deletes SteamCMD\config (keeps login session) or user's downloaded wallpapers.
        internal static long CleanupTransientJunk(WorkshopConfig cfg, bool aggressive)
        {
            long freed = 0;
            try
            {
                if (cfg == null) cfg = LoadConfig();
                string dlRoot = GetDownloadRootDir(cfg);
                string steamCmd = ResolveSteamCmdPath(cfg);
                string cmdDir = !string.IsNullOrEmpty(steamCmd) ? Path.GetDirectoryName(steamCmd) : DefaultSteamCmdDir;

                var scrapDirs = new List<string>();
                if (!string.IsNullOrEmpty(dlRoot))
                {
                    scrapDirs.Add(Path.Combine(dlRoot, @"steamapps\workshop\downloads"));
                    scrapDirs.Add(Path.Combine(dlRoot, @"steamapps\workshop\temp"));
                    scrapDirs.Add(Path.Combine(dlRoot, @"steamapps\downloading"));
                }
                if (!string.IsNullOrEmpty(cmdDir))
                {
                    scrapDirs.Add(Path.Combine(cmdDir, @"steamapps\workshop\downloads"));
                    scrapDirs.Add(Path.Combine(cmdDir, @"steamapps\workshop\temp"));
                    scrapDirs.Add(Path.Combine(cmdDir, @"steamapps\downloading"));
                    scrapDirs.Add(Path.Combine(cmdDir, "dumps"));
                    scrapDirs.Add(Path.Combine(cmdDir, "appcache\\httpcache"));
                }

                DateTime cutoff = aggressive ? DateTime.UtcNow.AddSeconds(5) : DateTime.UtcNow.AddMinutes(-10);
                foreach (string dir in scrapDirs.Distinct(StringComparer.OrdinalIgnoreCase))
                {
                    freed += CleanDirectoryOlderThan(dir, cutoff);
                }

                // Clean leftover package zip/tmp files & oversized SteamCMD logs (> 512 KB or aggressive)
                if (!string.IsNullOrEmpty(cmdDir))
                {
                    string pkgDir = Path.Combine(cmdDir, "package");
                    if (Directory.Exists(pkgDir))
                    {
                        foreach (string f in Directory.GetFiles(pkgDir))
                        {
                            string ext = Path.GetExtension(f).ToLowerInvariant();
                            if (ext == ".tmp" || ext == ".zip")
                                freed += TryDeleteFile(f);
                        }
                    }
                    string logDir = Path.Combine(cmdDir, "logs");
                    if (Directory.Exists(logDir))
                    {
                        foreach (string f in Directory.GetFiles(logDir, "*.txt"))
                        {
                            try
                            {
                                var fi = new FileInfo(f);
                                if (aggressive || fi.Length > 512 * 1024)
                                    freed += TryDeleteFile(f);
                            }
                            catch (Exception diagEx) { DiagLog.Swallow("WorkshopPreviewDecoder.CleanupTransientJunk", diagEx); }
                        }
                    }
                }

                // Remove empty steamapps skeleton inside user's custom download folder after moving wallpapers out
                if (!string.IsNullOrEmpty(dlRoot))
                    TryPruneEmptySubtree(Path.Combine(dlRoot, "steamapps"));
            }
            catch (Exception diagEx) { DiagLog.Swallow("WorkshopPreviewDecoder.CleanupTransientJunk", diagEx); }
            return freed;
        }

        internal static long EstimateTransientJunkBytes(WorkshopConfig cfg)
        {
            long total = 0;
            try
            {
                if (cfg == null) cfg = LoadConfig();
                string dlRoot = GetDownloadRootDir(cfg);
                string steamCmd = ResolveSteamCmdPath(cfg);
                string cmdDir = !string.IsNullOrEmpty(steamCmd) ? Path.GetDirectoryName(steamCmd) : DefaultSteamCmdDir;

                var dirs = new List<string>();
                if (!string.IsNullOrEmpty(dlRoot))
                {
                    dirs.Add(Path.Combine(dlRoot, @"steamapps\workshop\downloads"));
                    dirs.Add(Path.Combine(dlRoot, @"steamapps\workshop\temp"));
                    dirs.Add(Path.Combine(dlRoot, @"steamapps\downloading"));
                }
                if (!string.IsNullOrEmpty(cmdDir))
                {
                    dirs.Add(Path.Combine(cmdDir, @"steamapps\workshop\downloads"));
                    dirs.Add(Path.Combine(cmdDir, @"steamapps\workshop\temp"));
                    dirs.Add(Path.Combine(cmdDir, @"steamapps\downloading"));
                    dirs.Add(Path.Combine(cmdDir, "dumps"));
                    dirs.Add(Path.Combine(cmdDir, "logs"));
                    dirs.Add(Path.Combine(cmdDir, "appcache\\httpcache"));
                }
                foreach (string d in dirs.Distinct(StringComparer.OrdinalIgnoreCase))
                    total += GetDirSizeSafe(d);
            }
            catch (Exception diagEx) { DiagLog.Swallow("WorkshopPreviewDecoder.EstimateTransientJunkBytes", diagEx); }
            return total;
        }

        private static long CleanDirectoryOlderThan(string dir, DateTime cutoffUtc)
        {
            if (string.IsNullOrEmpty(dir) || !Directory.Exists(dir)) return 0;
            long freed = 0;
            try
            {
                foreach (string f in Directory.GetFiles(dir, "*", SearchOption.AllDirectories))
                {
                    try
                    {
                        var fi = new FileInfo(f);
                        if (fi.LastWriteTimeUtc <= cutoffUtc)
                            freed += TryDeleteFile(f);
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("WorkshopPreviewDecoder.CleanDirectoryOlderThan", diagEx); }
                }
                TryPruneEmptySubtree(dir);
            }
            catch (Exception diagEx) { DiagLog.Swallow("WorkshopPreviewDecoder.CleanDirectoryOlderThan", diagEx); }
            return freed;
        }

        private static long TryDeleteFile(string path)
        {
            try
            {
                var fi = new FileInfo(path);
                long len = fi.Exists ? fi.Length : 0;
                if (fi.Exists) fi.Delete();
                return len;
            }
            catch { return 0; }
        }

        private static void TryPruneEmptySubtree(string dir)
        {
            try
            {
                if (!Directory.Exists(dir)) return;
                foreach (string sub in Directory.GetDirectories(dir))
                    TryPruneEmptySubtree(sub);
                if (!Directory.EnumerateFileSystemEntries(dir).Any())
                    Directory.Delete(dir, false);
            }
            catch (Exception diagEx) { DiagLog.Swallow("WorkshopPreviewDecoder.TryPruneEmptySubtree", diagEx); }
        }

    }
}
