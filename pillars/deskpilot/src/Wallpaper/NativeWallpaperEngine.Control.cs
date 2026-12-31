using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using Microsoft.Win32;


namespace DeskPilot
{
    public sealed partial class NativeWallpaperEngine
    {
        // ======================== Pack Discovery ========================
        public static List<NativeWallpaperPack> DiscoverNativePacks()
        {
            return DiscoverNativePacks(null);
        }

        public static List<NativeWallpaperPack> DiscoverNativePacks(string extraRoot)
        {
            var list = new List<NativeWallpaperPack>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var probeRoots = new List<string>();

            if (!string.IsNullOrEmpty(extraRoot))
                probeRoots.Add(extraRoot);

            string baseDir = AppDomain.CurrentDomain.BaseDirectory;
            if (!string.IsNullOrEmpty(baseDir))
                probeRoots.Add(Path.Combine(baseDir, "wallpapers"));

            // Also probe %AppData%\DeskPilot\wallpapers for user-dropped custom packs
            try
            {
                string appData = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);
                if (!string.IsNullOrEmpty(appData))
                    probeRoots.Add(Path.Combine(appData, @"DeskPilot\wallpapers"));
            }
            catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperEngine.DiscoverNativePacks", diagEx); }

            var ser = new JavaScriptSerializer { MaxJsonLength = 4 * 1024 * 1024 };

            foreach (string root in probeRoots)
            {
                if (!Directory.Exists(root)) continue;
                IEnumerable<string> dirs;
                try { dirs = Directory.EnumerateDirectories(root); }
                catch { continue; }

                foreach (string dir in dirs)
                {
                    string shaderPath = Path.Combine(dir, "shader.frag");
                    if (!File.Exists(shaderPath)) continue;

                    string bgPath = FirstExisting(dir, new[] { "bg_4k.jpg", "bg.jpg", "bg.png", "sky_shinkai.jpg" });
                    string shipPath = FirstExisting(dir, new[] { "ship_4k.png", "ship.png", "girl_shinkai.png" });
                    string previewPath = FirstExisting(dir, new[] { "preview.jpg", "preview.png", "bg_4k.jpg", "bg.jpg", "sky_shinkai.jpg" });
                    if (string.IsNullOrEmpty(bgPath) && string.IsNullOrEmpty(previewPath)) continue;
                    string id = Path.GetFileName(dir.TrimEnd('\\'));
                    if (!seen.Add(id)) continue;

                    string title = id;
                    string desc = "DeskPilot 原生 OpenGL 独立动态壁纸";
                    string pjPath = Path.Combine(dir, "project.json");
                    if (File.Exists(pjPath))
                    {
                        try
                        {
                            var pj = ser.DeserializeObject(File.ReadAllText(pjPath, Encoding.UTF8)) as IDictionary<string, object>;
                            if (pj != null)
                            {
                                if (pj.ContainsKey("title") && pj["title"] != null)
                                    title = Convert.ToString(pj["title"]).Trim();
                                if (pj.ContainsKey("description") && pj["description"] != null)
                                    desc = Convert.ToString(pj["description"]).Trim();
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperEngine.DiscoverNativePacks", diagEx); }
                    }

                    list.Add(new NativeWallpaperPack
                    {
                        Id = id,
                        Title = title,
                        Description = desc,
                        FolderPath = dir,
                        ShaderPath = shaderPath,
                        BgPath = bgPath,
                        ShipPath = shipPath,
                        PreviewPath = previewPath
                    });
                }
            }
            return list;
        }

        private static string FirstExisting(string dir, string[] names)
        {
            foreach (string n in names)
            {
                string p = Path.Combine(dir, n);
                if (File.Exists(p)) return p;
            }
            return "";
        }

        // ======================== Public Control API ========================
        public void ApplyConfigLive(NativeWallpaperConfig cfg)
        {
            if (cfg == null) return;
            bool compatChanged = (_forceCompatPresent != cfg.ForceCompatPresent);
            _shipScale = ClampF((float)cfg.ShipScale, 0.70f, 1.35f);
            _waveSpeed = ClampF((float)cfg.WaveSpeed, 0.0f, 2.5f);
            _waveHeight = ClampF((float)cfg.WaveHeight, 0.2f, 2.2f);
            _turbulence = ClampF((float)cfg.Turbulence, 0.0f, 2.2f);
            _foamStrength = ClampF((float)cfg.FoamStrength, 0.0f, 2.0f);
            _cloudSpeed = ClampF((float)cfg.CloudSpeed, 0.0f, 2.5f);
            _sparkleStrength = ClampF((float)cfg.SparkleStrength, 0.0f, 2.5f);
            _rockStrength = ClampF((float)cfg.RockStrength, 0.0f, 2.5f);
            _bobStrength = ClampF((float)cfg.BobStrength, 0.0f, 2.5f);
            _sailWind = ClampF((float)cfg.SailWind, 0.0f, 2.5f);
            _targetFps = cfg.TargetFps <= 35 ? 30 : 60;
            _pauseOnOccluded = cfg.PauseOnOccluded;
            _forceCompatPresent = cfg.ForceCompatPresent;
            _wakeEvent.Set();

            if (compatChanged && _isRunning && _activePack != null)
            {
                var cur = _activePack;
                Start(cur);
            }
        }

        public void SyncWithConfig(NativeWallpaperConfig cfg)
        {
            if (_disposed) return;
            int gen = Interlocked.Increment(ref _syncGeneration);
            LogDiag(string.Format("SyncWithConfig enabled={0} id={1} gen={2}", cfg != null && cfg.Enabled, cfg != null ? cfg.ActiveWallpaperId : "null", gen));
            if (cfg == null || !cfg.Enabled)
            {
                if (_renderThread != null || _isRunning || _activeHostHwnd != IntPtr.Zero) Stop(true);
                return;
            }

            ApplyConfigLive(cfg);
            var packs = DiscoverNativePacks();
            LogDiag(string.Format("DiscoverNativePacks count={0} baseDir={1}", packs.Count, AppDomain.CurrentDomain.BaseDirectory));
            NativeWallpaperPack target = null;
            foreach (var pk in packs)
            {
                if (string.Equals(pk.Id, cfg.ActiveWallpaperId, StringComparison.OrdinalIgnoreCase))
                {
                    target = pk;
                    break;
                }
            }
            if (target == null && packs.Count > 0) target = packs[0];
            if (target == null)
            {
                _lastError = "未找到内置壁纸资源包（wallpapers\\thousand_sunny_starry_sea）";
                Stop(true);
                return;
            }

            if (_isRunning && _activePack != null && string.Equals(_activePack.Id, target.Id, StringComparison.OrdinalIgnoreCase))
            {
                return; // Already running this pack — live uniforms already applied in 0.001ms!
            }

            if (cfg.AutoPauseWe)
            {
                // Cleanly quit managed built-in WE renderer (or stop external WE) BEFORE mounting WorkerW
                // so switching back to WE later always gets a fresh, healthy WorkerW attachment!
                try
                {
                    WallpaperEngineController.StopForNativeHandoff();
                }
                catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperEngine.SyncWithConfig", diagEx); }
            }

            // If user already switched away (e.g. back to WE or stopped Native) while WE was shutting down, abort cleanly!
            if (_disposed || Volatile.Read(ref _syncGeneration) != gen) return;

            Start(target);
        }

        public void Start(NativeWallpaperPack pack)
        {
            if (_disposed || pack == null) return;
            lock (_lifecycleLock)
            {
                StopLocked(false);
                _activePack = pack;
                _stopRequested = false;
                _reattachRequested = false;
                _manualPaused = false;
                _isOccluded = false;
                _lastError = "";
                _actualFps = 0f;
                _wakeEvent.Reset();

                _renderThread = new Thread(RenderThreadMain);
                _renderThread.IsBackground = true;
                _renderThread.Priority = ThreadPriority.Normal;
                _renderThread.Name = "DeskPilot.NativeGLWallpaper";
                _renderThread.Start(pack);
            }
        }

        public void Stop(bool refreshStaticWallpaper = true)
        {
            Interlocked.Increment(ref _syncGeneration);
            lock (_lifecycleLock)
            {
                StopLocked(refreshStaticWallpaper);
            }
            RaiseStatusChanged();
        }

        private void StopLocked(bool refreshStaticWallpaper)
        {
            _stopRequested = true;
            _wakeEvent.Set();
            if (_renderThread != null)
            {
                try
                {
                    if (!_renderThread.Join(2500))
                    {
                        // Cooperative teardown (.NET 8 removed Thread.Abort): close host HWND to unblock any WGL/message wait
                        IntPtr stuckHwnd = _activeHostHwnd;
                        if (stuckHwnd != IntPtr.Zero)
                        {
                            try { PostMessage(stuckHwnd, 0x0010, IntPtr.Zero, IntPtr.Zero); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperEngine.StopLocked", diagEx); }
                        }
                        _wakeEvent.Set();
                        try { _renderThread.Join(500); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperEngine.StopLocked", diagEx); }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperEngine.StopLocked", diagEx); }
                _renderThread = null;
            }
            // Safety net: ensure DeskPilot_NativeGLWallpaperHost is NEVER left orphaned on WorkerW blocking WE!
            IntPtr leftover = _activeHostHwnd;
            if (leftover != IntPtr.Zero)
            {
                _activeHostHwnd = IntPtr.Zero;
                try { if (IsWindow(leftover)) DestroyWindow(leftover); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperEngine.StopLocked", diagEx); }
            }
            _isRunning = false;
            _actualFps = 0f;

            if (refreshStaticWallpaper && _activePack != null)
            {
                RefreshSystemStaticWallpaper();
            }
        }

        public void SetManualPaused(bool paused)
        {
            _manualPaused = paused;
            if (!paused) _wakeEvent.Set();
            RaiseStatusChanged();
        }

        public void RequestReattachOrResize()
        {
            if (!_isRunning) return;
            _reattachRequested = true;
            _wakeEvent.Set();
        }

        public NativeWallpaperRuntimeStats GetStats()
        {
            bool paused = _manualPaused || _displayOff || _sessionLocked || _powerSuspended || (_pauseOnOccluded && _isOccluded);
            string reason = "";
            if (_manualPaused) reason = "手动暂停";
            else if (_displayOff) reason = "显示器休眠";
            else if (_sessionLocked) reason = "锁屏休眠 (0% GPU)";
            else if (_powerSuspended) reason = "系统待机";
            else if (_pauseOnOccluded && _isOccluded) reason = "窗口遮挡自动休眠 (0% GPU)";

            return new NativeWallpaperRuntimeStats
            {
                IsRunning = _isRunning,
                IsPaused = paused,
                PauseReason = reason,
                ActiveId = _activePack != null ? _activePack.Id : "",
                RendererInfo = _rendererInfo,
                ActualFps = paused ? 0.0 : _actualFps,
                LastError = _lastError
            };
        }

        private void OnSessionSwitch(object sender, SessionSwitchEventArgs e)
        {
            if (e.Reason == SessionSwitchReason.SessionLock || e.Reason == SessionSwitchReason.ConsoleDisconnect || e.Reason == SessionSwitchReason.RemoteDisconnect)
            {
                _sessionLocked = true;
                RaiseStatusChanged();
            }
            else if (e.Reason == SessionSwitchReason.SessionUnlock || e.Reason == SessionSwitchReason.ConsoleConnect || e.Reason == SessionSwitchReason.RemoteConnect)
            {
                _sessionLocked = false;
                _reattachRequested = true;
                _wakeEvent.Set();
                RaiseStatusChanged();
            }
        }

        private void OnPowerModeChanged(object sender, PowerModeChangedEventArgs e)
        {
            if (e.Mode == PowerModes.Suspend)
            {
                _powerSuspended = true;
                RaiseStatusChanged();
            }
            else if (e.Mode == PowerModes.Resume)
            {
                _powerSuspended = false;
                _reattachRequested = true;
                _wakeEvent.Set();
                RaiseStatusChanged();
            }
        }

        private void RaiseStatusChanged()
        {
            var cb = StatusChanged;
            if (cb != null)
            {
                try { cb(GetStats()); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperEngine.RaiseStatusChanged", diagEx); }
            }
        }

        // ======================== WorkerW Resolution (Win10 + Win11 24H2) ========================
        private static bool ResolveWallpaperHost(out IntPtr parentHwnd, out IntPtr insertAfterHwnd, out string hostMode)
        {
            parentHwnd = IntPtr.Zero;
            insertAfterHwnd = IntPtr.Zero; // HWND_TOP
            hostMode = "none";

            IntPtr progman = FindWindowW("Progman", null);
            if (progman == IntPtr.Zero) return false;

            // Ensure Windows client-area animations are enabled before 0x052C (otherwise Win10 refuses to spawn WorkerW behind icons!)
            try
            {
                int animEnabled = 1;
                if (SystemParametersInfoW(0x1042 /* SPI_GETCLIENTAREAANIMATION */, 0, out animEnabled, 0) && animEnabled == 0)
                {
                    SystemParametersInfoW(0x1043 /* SPI_SETCLIENTAREAANIMATION */, 0, new IntPtr(1), 0);
                    LogDiag("ENABLED SPI_SETCLIENTAREAANIMATION so Win10 can spawn WorkerW");
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperEngine.ResolveWallpaperHost", diagEx); }

            IntPtr res;
            SendMessageTimeoutW(progman, 0x052C, new IntPtr(0xD), new IntPtr(0x1), 0x0000, 1000, out res);
            if (FindWallpaperHostInternal(progman, out parentHwnd, out insertAfterHwnd, out hostMode))
                return true;

            SendMessageTimeoutW(progman, 0x052C, IntPtr.Zero, IntPtr.Zero, 0x0000, 1000, out res);
            Thread.Sleep(90);
            if (FindWallpaperHostInternal(progman, out parentHwnd, out insertAfterHwnd, out hostMode))
                return true;

            IntPtr defInProgman = FindWindowExW(progman, IntPtr.Zero, "SHELLDLL_DefView", null);
            parentHwnd = progman;
            insertAfterHwnd = defInProgman != IntPtr.Zero ? defInProgman : new IntPtr(1 /* HWND_BOTTOM */);
            hostMode = "Fallback_Progman";
            return true;
        }

        private static bool FindWallpaperHostInternal(IntPtr progman, out IntPtr parentHwnd, out IntPtr insertAfterHwnd, out string hostMode)
        {
            parentHwnd = IntPtr.Zero;
            insertAfterHwnd = IntPtr.Zero;
            hostMode = "none";

            // Case 1: Classic Win10 & Win11 22H2/23H2 — top-level WorkerW immediately behind the WorkerW hosting SHELLDLL_DefView
            IntPtr targetWorker = IntPtr.Zero;
            EnumWindows(delegate(IntPtr topHwnd, IntPtr lParam)
            {
                IntPtr defView = FindWindowExW(topHwnd, IntPtr.Zero, "SHELLDLL_DefView", null);
                if (defView != IntPtr.Zero)
                {
                    IntPtr behind = FindWindowExW(IntPtr.Zero, topHwnd, "WorkerW", null);
                    if (behind != IntPtr.Zero)
                    {
                        targetWorker = behind;
                        return false;
                    }
                }
                return true;
            }, IntPtr.Zero);

            if (targetWorker != IntPtr.Zero)
            {
                parentHwnd = targetWorker;
                insertAfterHwnd = IntPtr.Zero; // HWND_TOP inside the dedicated background WorkerW
                hostMode = "Classic_WorkerW";
                return true;
            }

            // Case 2: Windows 11 24H2+ Raised Desktop — SHELLDLL_DefView stays inside Progman and child WorkerW uses WS_EX_NOREDIRECTIONBITMAP!
            // CRITICAL WIN11 24H2 FIX: Parent to Progman and insert immediately BEHIND SHELLDLL_DefView (above child WorkerW)!
            IntPtr progDefView = FindWindowExW(progman, IntPtr.Zero, "SHELLDLL_DefView", null);
            IntPtr childWorker = FindWindowExW(progman, IntPtr.Zero, "WorkerW", null);
            if (progDefView != IntPtr.Zero && childWorker != IntPtr.Zero)
            {
                parentHwnd = progman;
                insertAfterHwnd = progDefView;
                hostMode = "Win11_24H2_Progman";
                return true;
            }

            return false;
        }

        private static bool ShouldAutoUseCompatPresent(string glVer, string glRenderer, string hostMode)
        {
            // Universal anti-black-screen policy across 99% of Windows 10/11 PCs:
            // - Direct cross-process WorkerW OpenGL SwapBuffers is ONLY guaranteed reliable on modern NVIDIA >= 510 + Classic Win10 WorkerW (non-RDP).
            // - Intel UHD/Iris/HD, AMD Radeon, legacy NVIDIA < 510 (e.g. 461.92), Win11 24H2+, and RDP/virtual displays all
            //   automatically use the GPU-FBO + native GDI StretchDIBits Compat Bridge (~5ms/frame, 100% immune to DWM black screen!).
            if (hostMode != "Classic_WorkerW") return true;
            if (NativeDisplayHelper.IsTerminalServerSession()) return true;

            string r = (glRenderer ?? "").ToLowerInvariant();
            string v = (glVer ?? "").ToLowerInvariant();

            bool isNvidia = r.Contains("nvidia") || r.Contains("geforce") || r.Contains("quadro") || r.Contains("rtx") || r.Contains("gtx") || v.Contains("nvidia ");
            if (!isNvidia) return true; // Intel / AMD / Microsoft / unknown -> safe universal GPU-FBO + GDI bridge!

            int nvIdx = v.IndexOf("nvidia ", StringComparison.Ordinal);
            if (nvIdx >= 0)
            {
                string tail = v.Substring(nvIdx + 7).Trim();
                int end = 0;
                while (end < tail.Length && (char.IsDigit(tail[end]) || tail[end] == '.')) end++;
                double drvVer;
                if (end > 0 && double.TryParse(tail.Substring(0, end), System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out drvVer))
                {
                    if (drvVer >= 510.0) return false; // Modern NVIDIA 510+ on Classic Win10 WorkerW -> Direct 0% CPU SwapBuffers!
                }
            }
            return true;
        }

        private static bool IsIntegratedOrSoftwareGpu(string glRenderer)
        {
            string r = (glRenderer ?? "").ToLowerInvariant();
            return r.Contains("intel") || r.Contains("uhd") || r.Contains("iris") || r.Contains("hd graphics")
                || r.Contains("gdi generic") || r.Contains("microsoft") || r.Contains("llvmpipe") || r.Contains("swiftshader");
        }

        private static void RefreshSystemStaticWallpaper()
        {
            try
            {
                // SPI_SETDESKWALLPAPER with null redraws current Windows static wallpaper cleanly without changing user's file!
                SystemParametersInfoW(0x0014, 0, null, 0x02);
            }
            catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperEngine.RefreshSystemStaticWallpaper", diagEx); }
        }

        internal bool NeedsVisibilityCheck { get { return _isRunning && _pauseOnOccluded && !_manualPaused; } }

        internal static bool IsDesktopCovered()
        {
            PixelRect bounds, wa;
            NativeDisplayHelper.GetPrimaryMonitorInfo(out bounds, out wa);
            string reason;
            return CheckDesktopOccluded(new RECT { Left = wa.Left, Top = wa.Top, Right = wa.Right, Bottom = wa.Bottom }, out reason);
        }

        internal void UpdateDesktopState(bool unavailable, bool covered, bool battery)
        {
            _onBattery = battery;
            bool changed = _displayOff != unavailable || _isOccluded != covered;
            _displayOff = unavailable;
            _isOccluded = covered;
            if (changed && !_disposed) _wakeEvent.Set();
        }

        // ======================== Smart Occlusion Check (Zero Desktop False Positives!) ========================
        private static bool CheckDesktopOccluded(RECT primaryWork, out string occluderInfo)
        {
            occluderInfo = "";

            // 0. FAST PATH: If user clicked desktop or hit Win+D (foreground IS Progman or WorkerW), desktop is 100% VISIBLE!
            try
            {
                IntPtr fg = GetForegroundWindow();
                if (fg != IntPtr.Zero)
                {
                    var fgCls = new StringBuilder(64);
                    GetClassNameW(fg, fgCls, fgCls.Capacity);
                    string fc = fgCls.ToString();
                    if (fc == "Progman" || fc == "WorkerW")
                        return false;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperEngine.CheckDesktopOccluded", diagEx); }

            // 1. ONLY QUNS_RUNNING_D3D_FULL_SCREEN (3) is an exclusive fullscreen 3D game!
            //    CRITICAL FIX: NEVER check QUNS_BUSY (2) — Windows returns QUNS_BUSY (2) on desktop focus/Win+D!
            try
            {
                int quns;
                if (SHQueryUserNotificationState(out quns) == 0 && quns == 3)
                {
                    occluderInfo = "D3D_FULLSCREEN";
                    return true;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperEngine.CheckDesktopOccluded", diagEx); }

            int workW = Math.Max(1, primaryWork.Right - primaryWork.Left);
            int workH = Math.Max(1, primaryWork.Bottom - primaryWork.Top);
            long workArea = (long)workW * workH;
            bool occluded = false;
            string hitDesc = "";

            // 2. Top-down Z-order walk:
            //    CRITICAL WIN+D FIX: The instant we reach the desktop icon layer (Progman or WorkerW holding SHELLDLL_DefView),
            //    STOP WALKING! On Win+D ("Show Desktop"), Windows raises WorkerW ABOVE maximized app windows without minimizing them;
            //    any window below SHELLDLL_DefView in Z-order is BEHIND the desktop and CANNOT occlude the wallpaper!
            EnumWindows(delegate(IntPtr hwnd, IntPtr lParam)
            {
                if (!IsWindowVisible(hwnd) || IsIconic(hwnd)) return true;

                var cls = new StringBuilder(64);
                GetClassNameW(hwnd, cls, cls.Capacity);
                string c = cls.ToString();

                // Hit desktop icon layer -> everything below this in Z-order is BEHIND the desktop! Stop immediately!
                if (c == "Progman" || (c == "WorkerW" && FindWindowExW(hwnd, IntPtr.Zero, "SHELLDLL_DefView", null) != IntPtr.Zero))
                {
                    return false;
                }
                if (c == "WorkerW" || c == "Shell_TrayWnd" || c == "Shell_SecondaryTrayWnd" || c == "Windows.UI.Core.CoreWindow")
                    return true;

                // Ignore cloaked UWP/virtual-desktop ghost windows
                int cloaked = 0;
                if (DwmGetWindowAttribute(hwnd, 14 /* DWMWA_CLOAKED */, out cloaked, 4) == 0 && cloaked != 0)
                    return true;

                // Ignore DeskPilot's own windows (ZoneFrameWindow, DockBarWindow, floating MainWindow)
                uint pid;
                GetWindowThreadProcessId(hwnd, out pid);
                if (pid == _selfPid) return true;

                int exStyle = GetWindowLongW(hwnd, -20 /* GWL_EXSTYLE */);
                if ((exStyle & 0x00000020) != 0) return true; // WS_EX_TRANSPARENT
                if ((exStyle & 0x00000080) != 0) return true; // WS_EX_TOOLWINDOW
                if ((exStyle & 0x08000000) != 0) return true; // WS_EX_NOACTIVATE

                RECT r;
                if (DwmGetWindowAttribute(hwnd, 9 /* DWMWA_EXTENDED_FRAME_BOUNDS */, out r, Marshal.SizeOf(typeof(RECT))) != 0)
                {
                    if (!GetWindowRect(hwnd, out r)) return true;
                }

                int interL = Math.Max(r.Left, primaryWork.Left);
                int interT = Math.Max(r.Top, primaryWork.Top);
                int interR = Math.Min(r.Right, primaryWork.Right);
                int interB = Math.Min(r.Bottom, primaryWork.Bottom);
                if (interR <= interL || interB <= interT) return true;

                long interArea = (long)(interR - interL) * (interB - interT);
                if (interArea < (long)(workArea * 0.94)) return true;

                occluded = true;
                hitDesc = c + "(pid=" + pid + ")";
                return false;
            }, IntPtr.Zero);

            occluderInfo = hitDesc;
            return occluded;
        }

    }
}
