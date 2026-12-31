using System;
using System.IO;
using System.Text;
using System.Threading;

namespace DeskPilot
{
    internal static partial class PerformanceTests
    {
        private static void TestDiagLog()
        {
            string dir = Path.Combine(Path.GetTempPath(), "DeskPilotDiagTest_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(dir);
            try
            {
                // 1. Secret sanitization
                string raw = "Failed auth: Bearer eyJhbGciOiJIUzI1NiJ9 key=sk-live1234567890abcdef password=MySecretPass123 +login alice SuperSecretPwd";
                string sanitized = DiagLog.Sanitize(raw);
                Check(!sanitized.Contains("sk-live1234567890abcdef")
                    && !sanitized.Contains("eyJhbGciOiJIUzI1NiJ9")
                    && !sanitized.Contains("MySecretPass123")
                    && !sanitized.Contains("SuperSecretPwd")
                    && sanitized.Contains("[REDACTED"),
                    "DiagLog.Sanitize strips API keys, Bearer tokens, passwords and SteamCMD credentials");

                // 2. Rate limiting and suppressed counter
                DiagLog.ConfigureForTest(dir, 5000);
                for (int i = 0; i < 10; i++)
                {
                    DiagLog.Swallow("Test.Loop", new InvalidOperationException("boom password=topsecret"));
                }
                Check(DiagLog.TotalRecorded == 1 && DiagLog.TotalSuppressed == 9,
                    "DiagLog rate-limits repeated scope errors cleanly (1 recorded, 9 suppressed)");

                string content = File.ReadAllText(DiagLog.CurrentLogPath, Encoding.UTF8);
                Check(content.Contains("[SWALLOW]") && content.Contains("[Test.Loop]") && !content.Contains("topsecret"),
                    "DiagLog writes sanitized diagnostic record to isolated log file");

                // 3. Log rotation above 256 KiB
                DiagLog.ConfigureForTest(dir, 0);
                File.WriteAllText(DiagLog.CurrentLogPath, new string('A', 270 * 1024), Encoding.UTF8);
                DiagLog.Warn("Test.Rotate", "trigger rotation");
                Check(File.Exists(DiagLog.CurrentLogPath + ".prev") && new FileInfo(DiagLog.CurrentLogPath).Length < 4096,
                    "DiagLog rotates log file cleanly once size exceeds 256 KiB cap");
            }
            finally
            {
                DiagLog.ResetDefault();
                try { if (Directory.Exists(dir)) Directory.Delete(dir, true); } catch { }
            }
        }
    }
}
