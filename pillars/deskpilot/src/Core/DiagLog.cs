#nullable enable
using System;
using System.Collections.Generic;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;

namespace DeskPilot
{
    /// <summary>
    /// Lightweight, zero-dependency, rate-limited and secret-sanitizing diagnostic logger.
    /// Designed to replace silent empty catch blocks on critical OS/resource paths without
    /// causing I/O storms, memory growth, or credential leaks.
    /// </summary>
    public static class DiagLog
    {
        private sealed class RateEntry
        {
            public long LastWriteTick;
            public int Suppressed;
        }

        private const int DefaultRateLimitMs = 60000;
        private const long MaxLogBytes = 256 * 1024;
        private const int MaxTrackedScopes = 256;

        private static readonly object _sync = new object();
        private static readonly Dictionary<string, RateEntry> _rates = new Dictionary<string, RateEntry>(StringComparer.OrdinalIgnoreCase);

        private static string? _customLogDir;
        private static int _rateLimitMs = DefaultRateLimitMs;
        private static long _totalRecorded;
        private static long _totalSuppressed;

        private static readonly Regex _rxApiKey = new Regex(@"\b(sk-[A-Za-z0-9_\-]{8,})\b", RegexOptions.Compiled);
        private static readonly Regex _rxBearer = new Regex(@"(?i)(Bearer\s+)[A-Za-z0-9\._\-]{8,}", RegexOptions.Compiled);
        private static readonly Regex _rxKvSecret = new Regex(@"(?i)\b(password|passwd|pwd|apikey|api_key|secret|token|auth_code)\s*([:=])\s*([^\s,;""']+)", RegexOptions.Compiled);
        private static readonly Regex _rxSteamLogin = new Regex(@"(?i)(\+login\s+\S+\s+)(\S+)", RegexOptions.Compiled);

        public static long TotalRecorded
        {
            get { lock (_sync) { return _totalRecorded; } }
        }

        public static long TotalSuppressed
        {
            get { lock (_sync) { return _totalSuppressed; } }
        }

        public static string CurrentLogPath
        {
            get
            {
                string? dir = _customLogDir;
                if (string.IsNullOrEmpty(dir))
                {
                    dir = Path.Combine(
                        Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
                        "DeskPilot",
                        "logs");
                }
                return Path.Combine(dir, "deskpilot-diag.log");
            }
        }

        /// <summary>
        /// Isolates log output and rate-limit window for deterministic sandbox tests.
        /// </summary>
        public static void ConfigureForTest(string? logDirectory, int rateLimitMs)
        {
            lock (_sync)
            {
                _customLogDir = logDirectory;
                _rateLimitMs = rateLimitMs < 0 ? 0 : rateLimitMs;
                _rates.Clear();
                _totalRecorded = 0;
                _totalSuppressed = 0;
            }
        }

        public static void ResetDefault()
        {
            lock (_sync)
            {
                _customLogDir = null;
                _rateLimitMs = DefaultRateLimitMs;
                _rates.Clear();
                _totalRecorded = 0;
                _totalSuppressed = 0;
            }
        }

        public static void Swallow(string? scope, Exception? ex)
        {
            if (ex == null) return;
            string safeScope = string.IsNullOrEmpty(scope) ? "unknown" : scope;
            string exType = ex.GetType().Name;
            string key = safeScope + "|" + exType;
            string msg = Sanitize(ex.Message);
            WriteRateLimited("SWALLOW", key, safeScope, exType + ": " + msg);
        }

        public static void Warn(string? scope, string? message)
        {
            string safeScope = string.IsNullOrEmpty(scope) ? "unknown" : scope;
            WriteRateLimited("WARN", safeScope + "|WARN", safeScope, Sanitize(message));
        }

        public static void Error(string? scope, string? message, Exception? ex = null)
        {
            string safeScope = string.IsNullOrEmpty(scope) ? "unknown" : scope;
            string detail = Sanitize(message);
            if (ex != null)
            {
                string exDetail = ex.GetType().Name + ": " + Sanitize(ex.Message);
                detail = string.IsNullOrEmpty(detail) ? exDetail : (detail + " | " + exDetail);
            }
            WriteRateLimited("ERROR", safeScope + "|ERROR", safeScope, detail);
        }

        public static void Info(string? scope, string? message)
        {
            string safeScope = string.IsNullOrEmpty(scope) ? "unknown" : scope;
            WriteRateLimited("INFO", safeScope + "|INFO", safeScope, Sanitize(message));
        }

        public static string Sanitize(string? text)
        {
            if (string.IsNullOrEmpty(text)) return "";
            string s = text.Replace("\r", " ").Replace("\n", " ").Trim();
            if (s.Length > 320) s = s.Substring(0, 320) + "...";
            s = _rxApiKey.Replace(s, "[REDACTED_KEY]");
            s = _rxBearer.Replace(s, "$1[REDACTED]");
            s = _rxKvSecret.Replace(s, "$1$2[REDACTED]");
            s = _rxSteamLogin.Replace(s, "$1[REDACTED]");
            return s;
        }

        private static void WriteRateLimited(string level, string key, string scope, string detail)
        {
            try
            {
                string? line = null;
                string? path = null;
                lock (_sync)
                {
                    long now = Environment.TickCount & 0x7FFFFFFF;
                    int priorSuppressed = 0;
                    if (_rates.TryGetValue(key, out RateEntry? entry))
                    {
                        long elapsed = (now - entry.LastWriteTick) & 0x7FFFFFFF;
                        if (_rateLimitMs > 0 && elapsed < _rateLimitMs)
                        {
                            entry.Suppressed++;
                            _totalSuppressed++;
                            return;
                        }
                        priorSuppressed = entry.Suppressed;
                        entry.Suppressed = 0;
                        entry.LastWriteTick = now;
                    }
                    else
                    {
                        if (_rates.Count >= MaxTrackedScopes) _rates.Clear();
                        _rates[key] = new RateEntry { LastWriteTick = now, Suppressed = 0 };
                    }

                    _totalRecorded++;
                    string suffix = priorSuppressed > 0
                        ? (" (suppressed " + priorSuppressed + ")")
                        : "";
                    line = string.Format(
                        "{0:yyyy-MM-dd HH:mm:ss.fff} [{1}] [{2}] {3}{4}{5}",
                        DateTime.Now,
                        level,
                        scope,
                        detail ?? "",
                        suffix,
                        Environment.NewLine);
                    path = CurrentLogPath;
                }

                if (string.IsNullOrEmpty(line) || string.IsNullOrEmpty(path)) return;
                string? dir = Path.GetDirectoryName(path);
                if (!string.IsNullOrEmpty(dir) && !Directory.Exists(dir))
                {
                    Directory.CreateDirectory(dir);
                }

                lock (_sync)
                {
                    RotateIfNeeded(path);
                    File.AppendAllText(path, line, Encoding.UTF8);
                }
            }
            catch
            {
                // Logging must never crash or recurse on caller thread.
            }
        }

        private static void RotateIfNeeded(string path)
        {
            try
            {
                if (!File.Exists(path)) return;
                FileInfo fi = new FileInfo(path);
                if (fi.Length < MaxLogBytes) return;
                string prev = path + ".prev";
                if (File.Exists(prev)) File.Delete(prev);
                File.Move(path, prev);
            }
            catch
            {
                // Ignore rotation failure if file is temporarily locked.
            }
        }
    }
}
