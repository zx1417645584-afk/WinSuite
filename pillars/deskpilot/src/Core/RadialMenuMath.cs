#nullable enable
using System;

namespace DeskPilot
{
    /// <summary>
    /// Pure polar geometry & hit-testing helpers for the DeskPilot Radial Quick Menu.
    /// Zero Win32 / WPF dependencies so it can be deterministically unit-tested.
    /// </summary>
    public static class RadialMenuMath
    {
        public static bool IsInRing(double x, double y, double centerX, double centerY, double innerRadius, double outerRadius)
        {
            if (double.IsNaN(x) || double.IsNaN(y) || double.IsInfinity(x) || double.IsInfinity(y))
                return false;
            double dx = x - centerX;
            double dy = y - centerY;
            double distSq = dx * dx + dy * dy;
            return distSq >= innerRadius * innerRadius && distSq <= outerRadius * outerRadius;
        }

        /// <summary>
        /// Returns the 0-based sector index for point (x, y) inside the annulus, or -1 if outside the ring.
        /// Sector 0 is centered straight up (-90 degrees) and proceeds clockwise.
        /// </summary>
        public static int HitSector(double x, double y, double centerX, double centerY, double innerRadius, double outerRadius, int sectorCount)
        {
            if (sectorCount <= 0) return -1;
            if (!IsInRing(x, y, centerX, centerY, innerRadius, outerRadius)) return -1;

            double dx = x - centerX;
            double dy = y - centerY;
            // Convert atan2 so 0 deg = straight up (12 o'clock), increasing clockwise [0, 360)
            double angleDeg = Math.Atan2(dy, dx) * (180.0 / Math.PI) + 90.0;
            double step = 360.0 / sectorCount;
            angleDeg += step * 0.5;
            while (angleDeg < 0.0) angleDeg += 360.0;
            while (angleDeg >= 360.0) angleDeg -= 360.0;

            int idx = (int)(angleDeg / step);
            if (idx < 0) idx = 0;
            if (idx >= sectorCount) idx = sectorCount - 1;
            return idx;
        }

        public static void GetSectorCenter(int sectorIndex, int sectorCount, double centerX, double centerY, double midRadius, out double px, out double py)
        {
            if (sectorCount <= 0 || sectorIndex < 0 || sectorIndex >= sectorCount)
            {
                px = centerX;
                py = centerY;
                return;
            }
            double deg = -90.0 + (360.0 / sectorCount) * sectorIndex;
            double rad = deg * (Math.PI / 180.0);
            px = centerX + Math.Cos(rad) * midRadius;
            py = centerY + Math.Sin(rad) * midRadius;
        }
    }
}
