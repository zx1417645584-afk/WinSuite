#nullable enable
using System;
using System.Collections.Generic;
using System.Windows.Media.Imaging;

namespace DeskPilot
{
    // Budget decoded pixels, including a minimum cost for tiny images and metadata.
    internal sealed class BitmapCache
    {
        private sealed class Entry
        {
            public string Key = "";
            public BitmapSource Image = null!;
            public long Cost;
        }
        private readonly LinkedList<Entry> lru = new LinkedList<Entry>();
        private readonly Dictionary<string, LinkedListNode<Entry>> index =
            new Dictionary<string, LinkedListNode<Entry>>(StringComparer.OrdinalIgnoreCase);
        private readonly long budget;
        private long bytes;
        public BitmapCache(long limit) { budget = limit; }
        public long Bytes { get { lock (index) return bytes; } }

        public bool TryGetValue(string key, out BitmapSource? image)
        {
            lock (index)
            {
                if (!index.TryGetValue(key, out LinkedListNode<Entry>? node)) { image = null; return false; }
                lru.Remove(node);
                lru.AddFirst(node);
                image = node.Value.Image;
                return true;
            }
        }

        public BitmapSource? this[string key]
        {
            set
            {
                if (value == null || !value.IsFrozen) return;
                long cost = 1024L + (long)value.PixelWidth * value.PixelHeight * Math.Max(4, (value.Format.BitsPerPixel + 7) / 8);
                lock (index)
                {
                    if (index.TryGetValue(key, out LinkedListNode<Entry>? previous)) Remove(previous);
                    if (cost > budget) return;
                    index[key] = lru.AddFirst(new Entry { Key = key, Image = value, Cost = cost });
                    bytes += cost;
                    Trim(budget);
                }
            }
        }
        private void Remove(LinkedListNode<Entry> node)
        {
            bytes -= node.Value.Cost;
            index.Remove(node.Value.Key);
            lru.Remove(node);
        }
        public void Trim(long limit)
        {
            lock (index)
                while (bytes > limit && lru.Last != null) Remove(lru.Last);
        }
    }

    internal static class ImageResources
    {
        public static readonly BitmapCache Desktop = new BitmapCache(12 << 20);
        public static readonly BitmapCache Apps = new BitmapCache(8 << 20);
        public static readonly BitmapCache Covers = new BitmapCache(24 << 20);
        public static readonly BitmapCache WorkshopCovers = new BitmapCache(12 << 20);
        public static readonly BitmapCache DockIcons = new BitmapCache(8 << 20);
        public static event Action? HiddenTrimRequested;

        public static void TrimHidden()
        {
            Desktop.Trim(3 << 20);
            Apps.Trim(0);
            Covers.Trim(2 << 20);
            WorkshopCovers.Trim(0);
            DockIcons.Trim(2 << 20);
            Action? cb = HiddenTrimRequested;
            if (cb != null)
            {
                try { cb(); } catch (Exception diagEx) { DiagLog.Swallow("ImageResources.HiddenTrimRequested", diagEx); }
            }
        }
    }
}
