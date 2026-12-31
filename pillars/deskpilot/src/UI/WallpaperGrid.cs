using System;
using System.Collections.Generic;
using System.Linq;
using System.Windows;
using System.Windows.Controls;

namespace DeskPilot
{
    // Keep only visible rows plus one row on either side. Scroll coordinates are pixels.
    internal sealed class WallpaperGrid : ScrollViewer
    {
        private const double MinCardStep = 236, Gap = 12, HeightStep = 220;
        private readonly Canvas canvas = new Canvas();
        private readonly IList<WeWallpaperItem> items;
        private readonly Func<WeWallpaperItem, UIElement> build;
        private readonly Dictionary<int, UIElement> shown = new Dictionary<int, UIElement>();

        public WallpaperGrid(IList<WeWallpaperItem> source, Func<WeWallpaperItem, UIElement> factory)
        {
            items = source;
            build = factory;
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled;
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto;
            Content = canvas;
            Loaded += delegate { LayoutCards(); };
            ScrollChanged += delegate { LayoutCards(); };
            SizeChanged += delegate { LayoutCards(); };
        }

        private void LayoutCards()
        {
            if (ViewportWidth <= 0 || ViewportHeight <= 0) return;
            double vw = Math.Max(MinCardStep, ViewportWidth - 2);
            int cols = Math.Max(1, (int)Math.Floor((vw + Gap) / MinCardStep));
            double cardW = Math.Floor((vw - (cols - 1) * Gap) / cols);
            double colPitch = cardW + Gap;
            canvas.Width = vw;
            canvas.Height = ((items.Count + cols - 1) / cols) * HeightStep;
            int first = Math.Max(0, (int)(VerticalOffset / HeightStep) - 1) * cols;
            int end = Math.Min(items.Count, ((int)((VerticalOffset + ViewportHeight) / HeightStep) + 2) * cols);
            foreach (int i in shown.Keys.Where(k => k < first || k >= end).ToArray())
            {
                canvas.Children.Remove(shown[i]);
                shown.Remove(i);
            }
            for (int i = first; i < end; i++)
            {
                UIElement card;
                if (!shown.TryGetValue(i, out card))
                {
                    shown[i] = card = build(items[i]);
                    canvas.Children.Add(card);
                }
                var fe = card as FrameworkElement;
                if (fe != null) fe.Width = cardW;
                Canvas.SetLeft(card, (i % cols) * colPitch);
                Canvas.SetTop(card, (i / cols) * HeightStep);
            }
        }
    }
}
