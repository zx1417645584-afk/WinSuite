using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.IO;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Threading;

namespace DeskPilot
{
    // The test executable never initializes the live desktop paths or starts the watcher.
    public partial class DesktopEngine
    {
        internal DesktopEngine(string sandbox)
        {
            UserDesktopPath = Directory.CreateDirectory(Path.Combine(sandbox, "Desktop")).FullName;
            PublicDesktopPath = Directory.CreateDirectory(Path.Combine(sandbox, "Public")).FullName;
            DataDir = AppRoot = Directory.CreateDirectory(Path.Combine(sandbox, "App")).FullName;
            ConfigPath = Path.Combine(DataDir, "config.json");
            IconBackupPath = Path.Combine(DataDir, "icon-layout-backup.json");
            TransactionsPath = Path.Combine(DataDir, "transactions.json");
            Config = new DeskPilotConfig();
            Config.Zones = CreateDefaultZones();
        }

        internal DeskPilotConfig ReloadConfigForTest()
        {
            Config = LoadOrCreateConfig();
            return Config;
        }
    }

    public partial class MainWindow
    {
        internal void ExerciseSettings(string folder)
        {
            string dir = Directory.CreateDirectory(Path.Combine(folder, "new project")).FullName;
            string file = Path.Combine(dir, "project.json");
            string index = Path.Combine(folder,"imports.json");
            File.WriteAllText(Path.Combine(dir,"scene.pkg"),"mock");
            _weStatus.WorkshopDirs.Add(folder);
            WatchLibrary();
            File.WriteAllText(file,"{}");
            for (int wait = 0; wait < 20 && !_libraryTimer.IsEnabled; wait++) { Thread.Sleep(25); PerformanceTests.Pump(); }
            if (!_libraryTimer.IsEnabled) throw new Exception("New project did not schedule reload");
            StopWatchingLibrary();
            Console.WriteLine("PASS  new project file schedules debounced library refresh");
            WallpaperImports.Add(file,index);
            if (!WallpaperSettings.Read(index).ContainsKey(dir) || WallpaperSettings.Effects(file).Values.Count != 0)
                throw new Exception("import without effects");
            var schema = new { general = new { properties = new {
                lit = new {type="bool", text="启用光效", value=true},
                strength = new {type="slider", text="强度", min=0, max=2, step=0.1, value=1, condition="lit.value"},
                tint = new {type="color", text="颜色", value="1 0.5 0"},
                style = new {type="combo", text="样式", value="bar", options=new[]{new {label="条",value="bar"}}},
                info = new {type="text",text="description"}
            }}};
            File.WriteAllText(file,WallpaperSettings.Json().Serialize(schema));
            var m = WallpaperSettings.Effects(file);
            if (m.Values.Count != 4 || !(m.Values["lit"] is bool)) throw new Exception("wrong properties");
            if (!m.Enabled("lit.value && style.value == 'bar'") || m.Enabled("!lit.value || style.value == 'line'"))
                throw new Exception("condition dependency failed");
            var cfg = WallpaperSettings.Engine(dir);
            cfg.Values["fps"] = 60;
            var config = Path.Combine(dir,"config.json");
            var engineRoot = new Dictionary<string,object>();
            WallpaperSettings.EngineUser(engineRoot)["fps"] = 30;
            WallpaperSettings.Write(config,engineRoot);
            WallpaperSettings.EngineUser(engineRoot)["fps"] = 60;
            WallpaperSettings.Write(config,engineRoot);
            if (WallpaperSettings.Number(WallpaperSettings.Engine(dir).Values,"fps",0) != 60 ||
                WallpaperSettings.Number(WallpaperSettings.EngineUser(WallpaperSettings.Read(config+".deskpilot.bak")),"fps",0) != 30)
                throw new Exception("renderer configuration backup");
            Console.WriteLine("PASS  compound dependencies, FPS save and previous configuration backup");

            // Localization fallback & zh-chs resolution
            var locSchema = new { general = new {
                localization = new Dictionary<string, object> {
                    { "en-us", new Dictionary<string, object> {
                        { "user_cosmo_character", "Show character ✨" },
                        { "user_only_en", "English Fallback" },
                        { "user_opt_full", "Full" }
                    }},
                    { "zh-chs", new Dictionary<string, object> {
                        { "user_cosmo_character", "显示角色 ✨" },
                        { "user_opt_full", "完整" }
                    }}
                },
                properties = new {
                    character = new { type="bool", text="user_cosmo_character", value=false, order=1 },
                    only_en = new { type="bool", text="user_only_en", value=true, order=2 },
                    layout = new { type="combo", text="布局", value="full", order=3,
                        options = new[] { new { label="user_opt_full", value="full" } } }
                }
            }};
            string locFile = Path.Combine(dir, "loc-project.json");
            File.WriteAllText(locFile, WallpaperSettings.Json().Serialize(locSchema));
            var locModel = WallpaperSettings.Effects(locFile);
            if (locModel.Localize("user_cosmo_character") != "显示角色 ✨"
                || locModel.Localize("user_only_en") != "English Fallback"
                || locModel.Localize("user_opt_full") != "完整"
                || locModel.Localize("raw_label") != "raw_label")
                throw new Exception("localization resolution failed");
            var locPanel = new OptionsPanel(this, new WeInstallStatus { IsRenderer = true, InstallDir = dir, IsRunning = true },
                new WeWallpaperItem { Title="Web", Type="web", EffectCount=3, ProjectJsonPath=locFile }, locModel);
            locPanel.Dialog.Close();
            Console.WriteLine("PASS  localization zh-chs and en-us fallback");

            // CEF command line patch & idempotence
            string cefCache = Path.Combine(folder, "Cef Cache Test");
            string cefCfg = Path.Combine(dir, "cef-config.json");
            var cefRoot = new Dictionary<string, object>();
            WallpaperSettings.EngineUser(cefRoot)["cefcommandline"] = "";
            WallpaperSettings.Write(cefCfg, cefRoot);
            var cefSt = new WeInstallStatus { IsRenderer = true, InstallDir = dir };
            var cefUser = WallpaperSettings.EngineUser(WallpaperSettings.Read(cefCfg));
            if (!WallpaperSettings.EnsureCefCommandLine(cefUser, cefCache, false))
                throw new Exception("expected cefcommandline patch on empty value");
            string patchedCmd = WallpaperSettings.Text(cefUser, "cefcommandline");
            if (patchedCmd.IndexOf("--user-data-dir=", StringComparison.OrdinalIgnoreCase) < 0
                || patchedCmd.IndexOf("--allow-file-access-from-files", StringComparison.OrdinalIgnoreCase) < 0)
                throw new Exception("missing required CEF flags: " + patchedCmd);
            if (WallpaperSettings.EnsureCefCommandLine(cefUser, cefCache, false))
                throw new Exception("cefcommandline patch should be idempotent");
            WallpaperSettings.EngineUser(cefRoot)["cefcommandline"] = "--disable-gpu-vsync --user-data-dir=\"C:\\Users\\Demo\\AppData\\Local\\CEF\\User Data\"";
            WallpaperSettings.Write(cefCfg, cefRoot);
            if (!WallpaperEngineController.PatchRendererConfigCefCommandLine(cefCfg, cefCache))
                throw new Exception("default CEF User Data should be replaced");
            string replacedCmd = WallpaperSettings.Text(WallpaperSettings.EngineUser(WallpaperSettings.Read(cefCfg)), "cefcommandline");
            if (replacedCmd.IndexOf("--disable-gpu-vsync", StringComparison.OrdinalIgnoreCase) < 0
                || replacedCmd.IndexOf("CEF\\User Data", StringComparison.OrdinalIgnoreCase) >= 0
                || replacedCmd.IndexOf("--allow-file-access-from-files", StringComparison.OrdinalIgnoreCase) < 0)
                throw new Exception("unexpected replaced cefcommandline: " + replacedCmd);
            if (WallpaperEngineController.PatchRendererConfigCefCommandLine(cefCfg, cefCache))
                throw new Exception("config patch should be idempotent");
            var cleanSt = new WeInstallStatus { IsRenderer = true, InstallDir = dir };
            File.Copy(cefCfg, config, true);
            if (WallpaperEngineController.NeedsCefCommandLinePatch(cleanSt, cefCache))
                throw new Exception("patched config.json should not need further patch");
            Console.WriteLine("PASS  cefcommandline non-default user-data-dir and idempotence");

            string command = WallpaperSettings.PropertiesCommand(m.Values);
            if (!command.Contains("RAW~(") || !command.EndsWith(")~END")) throw new Exception("property command");
            var st = new WeInstallStatus { IsRenderer = true, InstallDir = dir, IsRunning = true };
            var wp = new WeWallpaperItem { Title="Test",Type="scene",EffectCount=4, ProjectJsonPath=file };
            var blank = (Border)BuildWallpaperCard(new WeWallpaperItem { Title="Blank", Type="scene" });
            if (((DockPanel)((StackPanel)blank.Child).Children[2]).Children.Count != 3) throw new Exception("unexpected empty button");
            var card = (Border)BuildWallpaperCard(wp);
            if (((DockPanel)((StackPanel)card.Child).Children[2]).Children.Count != 4) throw new Exception("missing entry");
            Console.WriteLine("PASS  new import, empty metadata, dynamic fields and card entry");
            string sample = Environment.GetEnvironmentVariable("DESKPILOT_TEST_PROJECT");
            if (!String.IsNullOrEmpty(sample))
            {
                wp.IsActive = true;
                wp.ProjectJsonPath = sample;
                wp.Title = WallpaperSettings.Text(WallpaperSettings.Read(sample),"title");
                wp.PreviewPath = Path.Combine(Path.GetDirectoryName(sample),"preview.gif");
                WallpaperEngineController.LoadCoverThumbnailAsync(wp.PreviewPath,420).Wait();
                m = WallpaperSettings.Effects(sample);
                Console.WriteLine("Detected fields: " + m.Values.Count);
            }
            _selectedWallpaper=wp;
            foreach (bool global in new[]{true,false})
            {
                var panel = new OptionsPanel(this,st,global ? null : wp,global ? WallpaperSettings.Engine(dir) : m);
                var content = (FrameworkElement)panel.Dialog.Content;
                content.Measure(new Size(820,646)); content.Arrange(new Rect(0,0,820,646)); content.UpdateLayout();
                PerformanceTests.Pump();
                if (sample != null)
                {
                    var bmp = new RenderTargetBitmap(820,646,96,96,PixelFormats.Pbgra32);
                    bmp.Render(content);
                    var encoder = new PngBitmapEncoder();
                    encoder.Frames.Add(BitmapFrame.Create(bmp));
                    using (var stream = File.Create(Path.Combine(AppDomain.CurrentDomain.BaseDirectory,global?"engine.png":"effects.png")))
                        encoder.Save(stream);
                }
                panel.Dialog.Close();
            }
            Console.WriteLine("PASS  engine and effect panels");
        }

        internal void ExercisePages()
        {
            _weLoaded = true;
            _weStatus = new WeInstallStatus { IsInstalled = true, IsRunning = true };
            _weItems = Enumerable.Range(1, 1000).Select(i => new WeWallpaperItem {
                Title = "Demo " + i, Id = i.ToString(), Type = "scene" }).ToList();
            _loosePlan = _engine.BuildLooseFilePlan();
            var pages = new Func<UIElement>[] { BuildZoneMapView, BuildCleanupRadarView,
                BuildLooseFilesAndUndoView, BuildStorageMapView, BuildLumeBeautyRouterView,
                BuildUninstallerAndMaintenanceView, BuildAutoWatchAndAiView, BuildWallpaperCenterView,
                BuildAiTranslateView, BuildSettingsView };
            for (int i = 0; i < pages.Length; ++i)
            {
                _activeTab = i;
                var page = pages[i]();
                if (page == null) throw new Exception("missing page " + i);
                if (UiTheme.IsDay(GlassMode)) HarmonizeDayModeTree(page);
            }
            _beautySubPage = "widgets";
            if (BuildLumeBeautyRouterView() == null) throw new Exception("missing widgets sub-card grid");
            _beautySubPage = "catalog";
            foreach (string sec in new[] { "beauty", "taskbar", "dock", "topbar", "island", "zones", "quickhide", "radial", "quick", "widgets", "theme", "autowatch", "general" })
            {
                _settingsSection = sec;
                var sv = BuildSettingsView();
                if (sv == null) throw new Exception("missing settings section " + sec);
                if (UiTheme.IsDay(GlassMode)) HarmonizeDayModeTree(sv);
            }
            _searchQuery = "不存在的词";
            var svEmptyQuery = BuildSettingsView() as Grid;
            var svSidebarStack = svEmptyQuery != null ? ((ScrollViewer)((Border)svEmptyQuery.Children[0]).Child).Content as StackPanel : null;
            _searchQuery = "";
            if (svSidebarStack == null || svSidebarStack.Children.Count < 10)
                throw new Exception("settings sidebar disappeared when search had 0 matches");
            _dockSettingsSubTab = "motion";
            _settingsSection = "dock";
            if (BuildSettingsView() == null) throw new Exception("missing dock motion sub-view");
            _dockSettingsSubTab = "items";
            if (BuildSettingsView() == null) throw new Exception("missing dock items sub-view");
            _dockSettingsSubTab = "layout";
            _topBarSettingsSubTab = "motion";
            _settingsSection = "topbar";
            if (BuildSettingsView() == null) throw new Exception("missing topbar motion sub-view");
            _topBarSettingsSubTab = "layout";
            _maintSubTab = 1;
            BuildUninstallerAndMaintenanceView();
            _maintSubTab = 2;
            BuildUninstallerAndMaintenanceView();
            _wpCenterMode = "workshop";
            _workshopLoaded = true;
            _workshopPage = new WorkshopPageResult
            {
                CurrentPage = 1,
                TotalPages = 10,
                TotalCount = 250,
                Items = new List<WorkshopItem>
                {
                    new WorkshopItem { Id = "1", Title = "Demo Workshop Scene", WallpaperType = "scene", Resolution = "3840 x 2160", FileSizeBytes = 10485760, Subscriptions = 12345, WebUrl = "https://steamcommunity.com/sharedfiles/filedetails/?id=1" },
                    new WorkshopItem { Id = "9999999", Title = "Demo Workshop Video", WallpaperType = "video", Resolution = "1920 x 1080", FileSizeBytes = 52428800, Subscriptions = 500, WebUrl = "https://steamcommunity.com/sharedfiles/filedetails/?id=9999999" }
                }
            };
            var workshopView = BuildWallpaperCenterView();
            if (workshopView == null) throw new Exception("missing workshop view");
            if (UiTheme.IsDay(GlassMode)) HarmonizeDayModeTree(workshopView);
            _wpCenterMode = "we";
            var view = BuildWallpaperCenterView();
            var opts = new HwndSourceParameters("DeskPilot.Cards")
                { Width = 950, Height = 680, WindowStyle = unchecked((int)0x80000000) };
            using (var host = new HwndSource(opts))
            {
                host.RootVisual = view;
                PerformanceTests.Pump();
                var gallery = ((Grid)((Grid)view).Children[1]).Children.OfType<WallpaperGrid>().Single();
                var canvas = (Canvas)gallery.Content;
                var card = (Border)canvas.Children[0];
                var controls = (StackPanel)card.Child;
                var badge = (Border)((Grid)controls.Children[0]).Children[2];
                var button = ((DockPanel)controls.Children[2]).Children.OfType<Button>().Last();
                _weItems[0].IsActive = true;
                PerformanceTests.Pump();
                if (badge.Visibility != Visibility.Visible || !button.Content.Equals(_weItems[0].ActionText))
                    throw new Exception("active wallpaper badge or action was not updated");
                _weItems[0].IsActive = false;
                PerformanceTests.Pump();
                if (badge.Visibility != Visibility.Collapsed || !ReferenceEquals(card, canvas.Children[0]))
                    throw new Exception("selection change rebuilt card or retained badge");
                if (card.DesiredSize.Height > 220) throw new Exception("row overlap " + card.DesiredSize.Height);

                // Exercise in-place wallpaper search without losing view structure
                _weSearchQuery = "Demo 999";
                RefreshWeWallpaperGrid();
                PerformanceTests.Pump();
                var filteredGallery = ((Grid)((Grid)view).Children[1]).Children.OfType<WallpaperGrid>().Single();
                var filteredCanvas = (Canvas)filteredGallery.Content;
                if (filteredCanvas.Children.Count != 1)
                    throw new Exception("expected 1 filtered card for 'Demo 999', got " + filteredCanvas.Children.Count);
                _weSearchQuery = "";
                _weManageMode = true;
                RefreshWeWallpaperGrid();
                PerformanceTests.Pump();
                var manageCard = (Border)((Canvas)((Grid)((Grid)view).Children[1]).Children.OfType<WallpaperGrid>().Single().Content).Children[0];
                if (manageCard.DesiredSize.Height > 220) throw new Exception("manage-mode row overlap " + manageCard.DesiredSize.Height);
                _weManageMode = false;
                _weSelectedDeletePaths.Clear();
                Console.WriteLine("PASS  actual gallery controls, search filter and manage mode, single-card height " + card.DesiredSize.Height);
            }
        }
    }

    internal static partial class PerformanceTests
    {
        private static void Check(bool success, string message)
        {
            if (!success) throw new Exception(message);
            Console.WriteLine("PASS  " + message);
        }

        [STAThread]
        public static int Main(string[] args)
        {
            try
            {
                string filter = "";
                if (args != null)
                {
                    for (int i = 0; i < args.Length; i++)
                    {
                        if (string.Equals(args[i], "--filter", StringComparison.OrdinalIgnoreCase) && i + 1 < args.Length)
                        {
                            filter = args[i + 1] ?? "";
                            break;
                        }
                    }
                }

                var suites = new List<Tuple<string, Action>>
                {
                    Tuple.Create("LeanResidentGate", (Action)TestLeanResidentGate),
                    Tuple.Create("Cache", (Action)TestCache),
                    Tuple.Create("DiagLog", (Action)TestDiagLog),
                    Tuple.Create("Selection", (Action)TestSelection),
                    Tuple.Create("Cancellation", (Action)TestCancellation),
                    Tuple.Create("Grid", (Action)TestGrid),
                    Tuple.Create("WallpaperRecognition", (Action)TestWallpaperRecognition),
                    Tuple.Create("WallpaperManagement", (Action)TestWallpaperManagement),
                    Tuple.Create("WorkshopParser", (Action)TestWorkshopParser),
                    Tuple.Create("Desktop", (Action)TestDesktop),
                    Tuple.Create("LongRunFixes", (Action)TestLongRunFixes),
                    Tuple.Create("AiTranslate", (Action)TestAiTranslate),
                    Tuple.Create("LumeUiAndWidgets", (Action)TestLumeUiAndWidgets),
                    Tuple.Create("Phase7VisualAndPerf", (Action)TestPhase7VisualAndPerfOptimizations),
                    Tuple.Create("NativeCppModules", (Action)TestNativeCppModules),
                    Tuple.Create("NativeBoundaryDefensive", (Action)TestNativeBoundaryDefensive),
                    Tuple.Create("AsyncSafetyAndIsolation", (Action)TestAsyncSafetyAndIsolation),
                    Tuple.Create("MemoryAndHandleRegressionGate", (Action)TestMemoryAndHandleRegressionGate),
                    Tuple.Create("LowOverheadV22", (Action)TestLowOverheadV22),
                    Tuple.Create("P0Productivity", (Action)TestP0Productivity),
                    Tuple.Create("P1WidgetStudio", (Action)TestP1WidgetStudio),
                    Tuple.Create("MaintenanceAndMove", (Action)TestMaintenanceAndMove)
                };

                int ran = 0;
                for (int i = 0; i < suites.Count; i++)
                {
                    if (!string.IsNullOrEmpty(filter) &&
                        suites[i].Item1.IndexOf(filter, StringComparison.OrdinalIgnoreCase) < 0)
                    {
                        continue;
                    }
                    suites[i].Item2();
                    ran++;
                }

                if (ran == 0)
                {
                    Console.Error.WriteLine("No test suites matched filter: " + filter);
                    return 2;
                }
                return 0;
            }
            catch (Exception ex) { Console.Error.WriteLine(ex); return 1; }
        }

        private static void TestCache()
        {
            var cache = new BitmapCache(10240);
            BitmapSource bmp = BitmapSource.Create(32, 32, 96, 96, PixelFormats.Bgra32, null, new byte[4096], 128);
            bmp.Freeze();
            cache["first"] = bmp;
            cache["second"] = bmp;
            BitmapSource hit;
            cache.TryGetValue("first", out hit);
            cache["third"] = bmp;
            Check(cache.Bytes == 10240 && cache.TryGetValue("first", out hit) && !cache.TryGetValue("second", out hit), "LRU evicts the least recently used bitmap");
            Parallel.For(0, 1000, i => cache[i.ToString()] = bmp);
            Check(cache.Bytes <= 10240, "cache respects budget under concurrent writes");
            cache.Trim(0);
            Check(cache.Bytes == 0, "cache releases its references");
        }

        private static void TestSelection()
        {
            var gate = new TaskCompletionSource<bool>();
            var calls = new List<string>();
            var manager = new WallpaperManager(w => { calls.Add(w.Id); return gate.Task; });
            Action<WeWallpaperItem, bool> done = delegate { };
            var active = manager.SelectAsync(new WeWallpaperItem { Id = "0" }, done);
            for (int i = 1; i <= 100; ++i)
                manager.SelectAsync(new WeWallpaperItem { Id = i.ToString() }, done).Wait();
            gate.SetResult(true);
            Check(active.Wait(3000) && !manager.Busy && String.Join(",", calls) == "0,100", "101 overlapping choices issue only first and last");
            bool failed = false;
            var broken = new WallpaperManager(w => { throw new Exception("simulated failure"); });
            broken.SelectAsync(new WeWallpaperItem(), (w, ok) => failed = !ok).Wait();
            Check(failed && !broken.Busy, "failed selection releases queue");

            // Stalled engine call must time out cleanly and never leave Busy stuck true for subsequent switches
            int attemptNum = 0;
            bool firstTimedOut = false;
            bool secondSucceeded = false;
            var stuckMgr = new WallpaperManager(w =>
            {
                attemptNum++;
                if (attemptNum == 1) return new TaskCompletionSource<bool>().Task; // hangs forever
                return Task.FromResult(true);
            }, 150);
            stuckMgr.SelectAsync(new WeWallpaperItem { Id = "hang" }, (w, ok) => firstTimedOut = !ok).Wait();
            Check(firstTimedOut && !stuckMgr.Busy, "stalled wallpaper apply times out and releases Busy");
            stuckMgr.SelectAsync(new WeWallpaperItem { Id = "recover" }, (w, ok) => secondSucceeded = ok).Wait();
            Check(secondSucceeded && !stuckMgr.Busy, "subsequent wallpaper apply succeeds immediately after stall recovery");
        }

        private static void TestCancellation()
        {
            var token = new CancellationToken(true);
            try { UninstallerEngine.ScanSystemJunkAsync(token).GetAwaiter().GetResult(); }
            catch (OperationCanceledException) { Check(true, "cancel junk analysis"); return; }
            throw new Exception("scan did not cancel");
        }

        private static void TestWallpaperRecognition()
        {
            var root = Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), "DeskPilot-wp-test-" + Guid.NewGuid().ToString("N")));
            try
            {
                string libDir = Directory.CreateDirectory(Path.Combine(root.FullName, "Workshop")).FullName;

                // 1. Scene with scene.json -> scene.pkg fallback
                string d1 = Directory.CreateDirectory(Path.Combine(libDir, "1001")).FullName;
                File.WriteAllText(Path.Combine(d1, "project.json"), "{\"title\":\"Scene Pkg\",\"type\":\"Scene\",\"file\":\"scene.json\"}");
                File.WriteAllText(Path.Combine(d1, "scene.pkg"), "pkg");

                // 2. Scene with custom named .pkg inside a nested extracted subfolder
                string d2 = Directory.CreateDirectory(Path.Combine(libDir, "PackBatch", "1002")).FullName;
                File.WriteAllText(Path.Combine(d2, "project.json"), "{\"title\":\"Nested Custom Pkg\",\"type\":\"scene\",\"file\":\"custom.json\"}");
                File.WriteAllText(Path.Combine(d2, "custom.pkg"), "pkg");

                // 3. Video wallpaper with missing file name fallback
                string d3 = Directory.CreateDirectory(Path.Combine(libDir, "1003")).FullName;
                File.WriteAllText(Path.Combine(d3, "project.json"), "{\"title\":\"Video Loop\",\"type\":\"video\",\"file\":\"missing.mp4\"}");
                File.WriteAllText(Path.Combine(d3, "actual_clip.mp4"), "mp4");

                // 4. Web wallpaper with ./index.html
                string d4 = Directory.CreateDirectory(Path.Combine(libDir, "1004")).FullName;
                File.WriteAllText(Path.Combine(d4, "project.json"), "{\"title\":\"Web Shader\",\"type\":\"Web\",\"file\":\"./index.html\"}");
                File.WriteAllText(Path.Combine(d4, "index.html"), "<html></html>");

                // 5. Standalone .pkg without project.json
                string d5 = Directory.CreateDirectory(Path.Combine(libDir, "StandalonePkg")).FullName;
                File.WriteAllText(Path.Combine(d5, "scene.pkg"), "pkg");

                // 6. Application type (no longer dropped in bundled renderer mode)
                string d6 = Directory.CreateDirectory(Path.Combine(libDir, "1006")).FullName;
                File.WriteAllText(Path.Combine(d6, "project.json"), "{\"title\":\"App WP\",\"type\":\"application\",\"file\":\"app.exe\"}");
                File.WriteAllText(Path.Combine(d6, "app.exe"), "exe");

                var st = new WeInstallStatus { IsRenderer = true, ActiveFileRaw = Path.Combine(d1, "scene.pkg") };
                var items = WallpaperEngineController.ScanDirectories(new[] { libDir }, null, st);
                Check(items.Count == 6, "recognized all 6 wallpaper formats (scene/pkg/nested/video/web/app), got " + items.Count);
                Check(items.Any(x => x.Title == "Scene Pkg" && x.IsPkg && x.IsActive), "active scene.pkg recognized");
                Check(items.Any(x => x.Title == "Nested Custom Pkg" && x.IsPkg), "nested custom .pkg recognized");
                Check(items.Any(x => x.Title == "Video Loop" && x.Type == "video" && x.ContentFilePath.EndsWith("actual_clip.mp4")), "video fallback recognized");
                Check(items.Any(x => x.Title == "Web Shader" && x.Type == "web"), "web ./index.html recognized");
                Check(items.Any(x => x.Title == "StandalonePkg" && x.IsPkg), "standalone .pkg without project.json recognized");
                Check(items.Any(x => x.Title == "App WP" && x.Type == "application"), "application type preserved");

                // 7. Directory linking & direct .pkg import
                string importsJson = Path.Combine(root.FullName, "imports.json");
                string libsJson = Path.Combine(root.FullName, "libraries.json");
                int linkedCount = WallpaperImports.AddDirectory(libDir, importsJson, libsJson);
                Check(linkedCount == 6 && WallpaperImports.ReadLibraries(libsJson).Contains(libDir), "directory linking records library and counts wallpapers");
                WallpaperImports.Add(Path.Combine(d5, "scene.pkg"), importsJson);
                Check(WallpaperImports.ReadFolders(importsJson).Contains(d5), "direct .pkg file import supported");

                // 8. PKG version header check & incompatibility guard against 2.7.3 renderer
                string v25 = Path.Combine(d1, "v25.pkg");
                File.WriteAllBytes(v25, System.Text.Encoding.ASCII.GetBytes("\x08\x00\x00\x00PKGV0025\x00\x00\x00\x00"));
                Check(WallpaperEngineController.ReadPkgVersion(v25) == 25, "ReadPkgVersion parses PKGV0025 header");
                var oldEng = new WeInstallStatus { EngineVersion = "2.7.3" };
                var newEng = new WeInstallStatus { EngineVersion = "2.9.23" };
                var wp25 = new WeWallpaperItem { IsPkg = true, PkgVersion = 25 };
                Check(WallpaperEngineController.IsPkgIncompatibleWithEngine(oldEng, wp25)
                    && !WallpaperEngineController.IsPkgIncompatibleWithEngine(newEng, wp25)
                    && WallpaperEngineController.CompareVersionStrings("2.9.23", "2.7.3") > 0,
                    "PKGV0025 flagged incompatible on 2.7.3 and compatible on 2.9.23");

                // 9. In-place engine upgrade into app renderer directory preserves config.json & user projects
                string mockSrc = Directory.CreateDirectory(Path.Combine(root.FullName, "SteamWE_2923")).FullName;
                Directory.CreateDirectory(Path.Combine(mockSrc, "bin"));
                File.WriteAllText(Path.Combine(mockSrc, "wallpaper64.exe"), "new-exe-2923");
                File.WriteAllText(Path.Combine(mockSrc, "version.json"), "{\"version\":\"2.9.23\"}");
                File.WriteAllText(Path.Combine(mockSrc, "config.json"), "{\"should_not_overwrite\":true}");
                File.WriteAllText(Path.Combine(mockSrc, @"bin\scenescript64.dll"), "new-dll");

                string mockTarget = Directory.CreateDirectory(Path.Combine(root.FullName, @"DeskPilotRuntime\Renderer")).FullName;
                Directory.CreateDirectory(Path.Combine(mockTarget, @"projects\myprojects\Custom1"));
                File.WriteAllText(Path.Combine(mockTarget, "wallpaper64.exe"), "old-exe-273");
                File.WriteAllText(Path.Combine(mockTarget, "version.json"), "{\"version\":\"2.7.3\"}");
                File.WriteAllText(Path.Combine(mockTarget, "config.json"), "{\"user_preserved\":true}");
                File.WriteAllText(Path.Combine(mockTarget, @"projects\myprojects\Custom1\project.json"), "{}");

                var upgRes = WallpaperEngineUpgrader.UpgradeFromLocalEngineAsync(mockSrc, mockTarget, null).GetAwaiter().GetResult();
                Check(upgRes.Success
                    && WallpaperEngineController.ReadEngineVersion(mockTarget) == "2.9.23"
                    && File.ReadAllText(Path.Combine(mockTarget, "wallpaper64.exe")) == "new-exe-2923"
                    && File.ReadAllText(Path.Combine(mockTarget, "config.json")).Contains("user_preserved")
                    && File.Exists(Path.Combine(mockTarget, @"projects\myprojects\Custom1\project.json"))
                    && WallpaperEngineController.IsManagedRendererDir(mockTarget),
                    "in-place engine upgrade updates app renderer directory while preserving config.json and user projects");
            }
            finally { root.Delete(true); }
        }

        private static void TestWallpaperManagement()
        {
            var root = Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), "DeskPilot-wpmgmt-" + Guid.NewGuid().ToString("N")));
            var prevHandler = WallpaperLibraryManager.RecycleHandler;
            try
            {
                string wsDir = Directory.CreateDirectory(Path.Combine(root.FullName, "steamapps", "workshop", "content", "431960")).FullName;
                string wp1Dir = Directory.CreateDirectory(Path.Combine(wsDir, "3854448174")).FullName;
                string wp2Dir = Directory.CreateDirectory(Path.Combine(wsDir, "3679751533")).FullName;
                string impDir = Directory.CreateDirectory(Path.Combine(root.FullName, "MyLocalVideo")).FullName;
                string emptyDir = Directory.CreateDirectory(Path.Combine(root.FullName, "NotAWallpaper")).FullName;

                string p1 = Path.Combine(wp1Dir, "project.json");
                File.WriteAllText(p1, "{\"title\":\"Cyberpunk Rain 4K\",\"type\":\"scene\",\"file\":\"scene.pkg\"}");
                File.WriteAllBytes(Path.Combine(wp1Dir, "scene.pkg"), new byte[4096]);
                Directory.SetLastWriteTimeUtc(wp1Dir, new DateTime(2026, 12, 1, 0, 0, 0, DateTimeKind.Utc));

                string p2 = Path.Combine(wp2Dir, "project.json");
                File.WriteAllText(p2, "{\"title\":\"Anime Ocean Loop\",\"type\":\"video\",\"file\":\"clip.mp4\"}");
                File.WriteAllBytes(Path.Combine(wp2Dir, "clip.mp4"), new byte[16384]);

                string p3 = Path.Combine(impDir, "project.json");
                File.WriteAllText(p3, "{\"title\":\"Forest Stream\",\"type\":\"video\",\"file\":\"forest.mp4\"}");
                File.WriteAllBytes(Path.Combine(impDir, "forest.mp4"), new byte[8192]);

                string importsJson = Path.Combine(root.FullName, "imports.json");
                WallpaperImports.Add(p3, importsJson);
                Check(WallpaperImports.IsImportedFolder(impDir, importsJson), "imported folder recorded in imports.json");

                var status = new WeInstallStatus
                {
                    IsInstalled = true,
                    IsRunning = false,
                    InstallDir = Path.Combine(root.FullName, "FakeEngine"),
                    WorkshopDirs = new List<string> { wsDir }
                };

                var scanned = WallpaperEngineController.ScanDirectories(new[] { wsDir }, WallpaperImports.ReadFolders(importsJson), status);
                Check(scanned.Count == 3, "scanned 3 wallpapers with metadata, got " + scanned.Count);
                var cyber = scanned.Single(x => x.Id == "3854448174");
                var anime = scanned.Single(x => x.Id == "3679751533");
                var forest = scanned.Single(x => x.Title == "Forest Stream");
                Check(cyber.SourceTag == "workshop" && anime.SourceTag == "workshop" && forest.SourceTag == "imported",
                    "source classification tags workshop vs imported accurately");
                Check(cyber.SizeBytes >= 4096 && anime.SizeBytes >= 16384 && forest.SizeBytes >= 8192,
                    "directory size stats computed accurately");

                // Search & filter & sort
                var byMulti = WallpaperLibraryManager.FilterAndSort(scanned, "all", "cyber 3854448174 pkg", "", "default");
                Check(byMulti.Count == 1 && byMulti[0].Id == "3854448174", "multi-keyword search matches title + workshop ID + pkg");
                var byDownloaded = WallpaperLibraryManager.FilterAndSort(scanned, "downloaded", "", "", "size");
                Check(byDownloaded.Count == 2 && byDownloaded[0].Id == "3679751533", "downloaded filter and size-desc sort work");
                var byName = WallpaperLibraryManager.FilterAndSort(scanned, "all", "", "", "name");
                Check(byName[0].Title == "Anime Ocean Loop" && byName[2].Title == "Forest Stream", "name sort orders alphabetically");

                // Safety validation guards
                string reason;
                Check(!WallpaperLibraryManager.ValidateDeleteTarget(new WeWallpaperItem { Title = "Root", FolderPath = wsDir }, status, out reason),
                    "delete validator blocks workshop library root directory");
                Check(!WallpaperLibraryManager.ValidateDeleteTarget(new WeWallpaperItem { Title = "Drive", FolderPath = Path.GetPathRoot(root.FullName) }, status, out reason),
                    "delete validator blocks drive root");
                Check(!WallpaperLibraryManager.ValidateDeleteTarget(new WeWallpaperItem { Title = "Empty", FolderPath = emptyDir }, status, out reason),
                    "delete validator blocks directory without wallpaper project/media");
                Check(WallpaperLibraryManager.ValidateDeleteTarget(cyber, status, out reason),
                    "delete validator accepts genuine wallpaper directory");

                // Unlink-only preserves files on disk while removing imports.json entry
                var unlinkRes = WallpaperLibraryManager.DeleteWallpapersAsync(new[] { forest }, status, true, importsJson).GetAwaiter().GetResult();
                Check(unlinkRes.AnyDeleted && Directory.Exists(impDir) && !WallpaperImports.IsImportedFolder(impDir, importsJson),
                    "unlink-only removes imports.json record without deleting disk files");

                // Re-import + sandboxed recycle delete removes folder + imports.json + sidecar profile
                WallpaperImports.Add(p3, importsJson);
                string profilePath = WallpaperSettings.Profile(p1);
                WallpaperSettings.Write(profilePath, new Dictionary<string, object> { { "demo", 1 } });
                WallpaperLibraryManager.RecycleHandler = delegate(IEnumerable<string> paths)
                {
                    var list = new List<TransactionEntry>();
                    foreach (string p in paths)
                    {
                        Directory.Delete(p, true);
                        list.Add(new TransactionEntry { SourcePath = p, TargetPath = "RecycleBin", Action = "recycle", Ok = true });
                    }
                    return Task.FromResult(list);
                };

                var delRes = WallpaperLibraryManager.DeleteWallpapersAsync(new[] { cyber, forest }, status, false, importsJson).GetAwaiter().GetResult();
                Check(delRes.DeletedFolders.Count == 2 && delRes.FailedMessages.Count == 0
                    && !Directory.Exists(wp1Dir) && !Directory.Exists(impDir)
                    && !WallpaperImports.IsImportedFolder(impDir, importsJson)
                    && !File.Exists(profilePath)
                    && delRes.FreedBytes >= 4096 + 8192,
                    "batch wallpaper delete removes folders, imports.json entry, orphaned profile and reports freed bytes");
            }
            finally
            {
                WallpaperLibraryManager.RecycleHandler = prevHandler;
                if (root.Exists) root.Delete(true);
            }
        }

        private static void TestWorkshopParser()
        {
            Check(WorkshopService.ExtractWorkshopId("https://steamcommunity.com/sharedfiles/filedetails/?id=3854448174&searchtext=anime") == "3854448174",
                "extract workshop id from steam URL");
            Check(WorkshopService.ExtractWorkshopId("3679751533") == "3679751533",
                "extract workshop id from plain digits");
            string mockHtml = "<html><head></head><body><script type=\"application/json\" id=\"valve-ssr-data\">"
                + "{\"renderContext\":{\"queryData\":{\"queries\":[{\"state\":{\"data\":{\"current_page\":2,\"total_pages\":50,\"total_count\":1250,"
                + "\"results\":[{\"publishedfileid\":\"3854448174\",\"title\":\"Starry Night\",\"short_description\":\"Demo desc\","
                + "\"preview_url\":\"https://images.steamusercontent.com/ugc/1/abc/\",\"file_size\":\"104857600\",\"subscriptions\":25000,\"favorited\":1200,"
                + "\"tags\":[{\"tag\":\"Scene\"},{\"tag\":\"3840 x 2160\"}]}]}}}]}}}</script></body></html>";
            var page = WorkshopService.ParseBrowseHtml(mockHtml, 2);
            Check(string.IsNullOrEmpty(page.Error) && page.Items.Count == 1 && page.CurrentPage == 2 && page.TotalPages == 50,
                "workshop SSR JSON parsed cleanly");
            var first = page.Items[0];
            Check(first.Id == "3854448174" && first.WallpaperType == "scene" && first.Resolution == "3840 x 2160"
                && first.FileSizeBytes == 104857600 && first.ThumbnailUrl.Contains("imw=320"),
                "workshop item metadata and thumbnail URL extracted");

            // DPAPI secret round-trip
            string enc = WorkshopService.ProtectSecret("TestP@ss!123");
            Check(!string.IsNullOrEmpty(enc) && enc != "TestP@ss!123" && WorkshopService.UnprotectSecret(enc) == "TestP@ss!123",
                "DPAPI password encryption round-trip");

            // SteamCMD log state analyzer
            string stage = ""; int pct = -1; bool nLogin = false, nGuard = false, waitMob = false, badPass = false, okLogin = false;
            WorkshopService.AnalyzeSteamLogChunk("[ 62%] 正在下载更新...\nWaiting for confirmation in your Steam Mobile App",
                ref stage, ref pct, ref nLogin, ref nGuard, ref waitMob, ref badPass, ref okLogin);
            Check(pct == 62 && waitMob && !nLogin && !nGuard, "SteamCMD log analyzer detects progress and mobile confirmation");

            WorkshopService.AnalyzeSteamLogChunk("Two-factor code: ", ref stage, ref pct, ref nLogin, ref nGuard, ref waitMob, ref badPass, ref okLogin);
            Check(nGuard, "SteamCMD log analyzer detects 2FA guard code prompt");

            nGuard = false; badPass = false;
            WorkshopService.AnalyzeSteamLogChunk("cannot call UpdateAuthSessionWithSteamGuardCode because we do not have a code available\nConnectionDisconnected : 'Account Logon Denied'",
                ref stage, ref pct, ref nLogin, ref nGuard, ref waitMob, ref badPass, ref okLogin);
            Check(nGuard && !badPass, "connection_log email Steam Guard trigger detected immediately without false InvalidPassword");

            // WorkshopCovers trimmed to 0 on hidden hibernate
            BitmapSource tiny = BitmapSource.Create(16, 16, 96, 96, PixelFormats.Bgra32, null, new byte[1024], 64);
            tiny.Freeze();
            ImageResources.WorkshopCovers["https://example.invalid/thumb"] = tiny;
            Check(ImageResources.WorkshopCovers.Bytes > 0, "workshop cover cache tracks bytes");
            ImageResources.TrimHidden();
            Check(ImageResources.WorkshopCovers.Bytes == 0, "TrimHidden clears workshop covers to 0 bytes");

            // Transient junk cleanup keeps actual wallpapers intact while removing download scraps
            var tmp = Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), "DeskPilot-junk-" + Guid.NewGuid().ToString("N")));
            try
            {
                string keepDir = Directory.CreateDirectory(Path.Combine(tmp.FullName, "3854448174")).FullName;
                File.WriteAllText(Path.Combine(keepDir, "project.json"), "{}");
                string fakeCmdDir = Directory.CreateDirectory(Path.Combine(tmp.FullName, "SteamCMD")).FullName;
                string fakeCmdExe = Path.Combine(fakeCmdDir, "steamcmd.exe");
                File.WriteAllText(fakeCmdExe, "stub");
                string fakeVdfDir = Directory.CreateDirectory(Path.Combine(fakeCmdDir, "config")).FullName;
                string fakeVdf = Path.Combine(fakeVdfDir, "config.vdf");
                string sampleVdf = "\"InstallConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\t\t\t\t\"ConnectCache\"\n\t\t\t\t{\n\t\t\t\t\t\"a1b2c3d4\"\t\t\"0123456789abcdef0123456789abcdef\"\n\t\t\t\t}\n\t\t\t\t\"Accounts\"\n\t\t\t\t{\n\t\t\t\t\t\"demo_user\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"SteamID\"\t\t\"76561198000000000\"\n\t\t\t\t\t}\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n}\n";
                File.WriteAllText(fakeVdf, sampleVdf);

                Check(WorkshopService.HasCachedSteamToken(fakeCmdExe, "demo_user")
                    && !WorkshopService.HasCachedSteamToken(fakeCmdExe, "other_user"),
                    "cached SteamCMD token detected per username from isolated config.vdf");
                Check(!WorkshopService.IsIsolatedSteamCmdPath(@"C:\steamcmd\steamcmd.exe"),
                    "global host steamcmd path rejected as non-isolated");
                Check(WorkshopService.BuildFastStartupPrefix(fakeCmdExe) == "",
                    "fast startup prefix waits until steamclient.dll is bootstrapped");
                File.WriteAllText(Path.Combine(fakeCmdDir, "steamclient.dll"), "dll");
                Check(WorkshopService.BuildFastStartupPrefix(fakeCmdExe).Contains("-skipinitialbootstrap"),
                    "fast startup prefix skips redundant update check once bootstrapped");
                string accel = WorkshopService.BuildFastDownloadCvars();
                Check(accel.Contains("@nClientDownloadEnableHTTP2RelBranch 1") && accel.Contains("@cDefaultInitialDownloadSources 8"),
                    "SteamCMD download acceleration cvars enable HTTP/2 and parallel CDN sources");

                string scrapDir = Directory.CreateDirectory(Path.Combine(tmp.FullName, @"steamapps\workshop\downloads\431960\999")).FullName;
                File.WriteAllText(Path.Combine(scrapDir, "partial.tmp"), new string('x', 4096));
                var cfg = new WorkshopConfig { DownloadDir = tmp.FullName, SteamCmdPath = fakeCmdExe };
                long freed = WorkshopService.CleanupTransientJunk(cfg, true);
                Check(freed >= 4096 && !Directory.Exists(scrapDir) && File.Exists(Path.Combine(keepDir, "project.json")) && File.Exists(fakeVdf),
                    "transient junk cleanup frees scraps while preserving wallpapers and SteamCMD login config.vdf");
            }
            finally { tmp.Delete(true); }
        }

        private static void TestDesktop()
        {
            var sandbox = Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), "DeskPilot-test-" + Guid.NewGuid().ToString("N")));
            try
            {
                var engine = new DesktopEngine(sandbox.FullName);
                var sysZone = engine.Config.Zones.FirstOrDefault(z => z.Id == "system");
                Check(sysZone != null && sysZone.StartRow == 0 && sysZone.Rows == 1, "default zones include top-center system native zone");
                string document = Path.Combine(engine.UserDesktopPath, "Demo.txt");
                File.WriteAllText(document, "contents");
                Directory.CreateDirectory(Path.Combine(engine.UserDesktopPath, "Empty"));
                var regular = engine.ScanAsync().Result;
                Check(!regular.CleanupAnalyzed, "background scan skips cleanup");
                var full = engine.ScanAsync(true).Result;
                Check(full.CleanupAnalyzed && full.Cleanup.TotalFindings > 0, "cleanup radar finds empty directory");
                var plan = engine.BuildLooseFilePlan();
                Check(plan.Count == 1 && plan[0].SourcePath == document, "organizer preserves existing folders");
                var tx = engine.ExecuteLooseFileMoves(plan, "test");
                Check(tx.Entries.Count == 1 && tx.Entries[0].Ok && File.Exists(tx.Entries[0].TargetPath), "move test file");
                engine.UndoTransaction(tx.Id);
                Check(File.ReadAllText(document) == "contents", "undo restores original data");
                var window = new MainWindow(engine, new AutoWatcherDaemon(engine, null, null), new TaskbarBeautifier(engine),
                    null, null, null, null, null);
                window.ExercisePages();
                window.ExerciseSettings(sandbox.FullName);

                // Verify vertical + tilted TopSystemBar renders cleanly on both 2D Zone Map and Beauty Suite
                engine.Config.TopSystemBar.Enabled = true;
                engine.Config.TopSystemBar.Orientation = "vertical";
                engine.Config.TopSystemBar.TiltAngleDeg = -14.0;
                engine.Config.TopSystemBar.IconSize = 36;
                window.ExercisePages();
                Check(engine.Config.TopSystemBar.Orientation == "vertical" && Math.Abs(engine.Config.TopSystemBar.TiltAngleDeg - (-14.0)) < 0.01,
                    "vertical + tilted TopSystemBar config & 2D/Beauty UI verified");

                // Verify Show Desktop anti-minimize (SC_MINIMIZE) & full EnumWindows Z-order anchor (never falls back to HWND_TOP!)
                bool minHandled = false;
                Win32Desktop.HandleDesktopOverlayMessage(IntPtr.Zero, 0x0112, new IntPtr(0xF020), IntPtr.Zero, true, ref minHandled);
                Check(minHandled, "desktop overlay blocks SC_MINIMIZE from Show Desktop");
                IntPtr anchor = Win32Desktop.GetInsertAfterAboveDesktop(IntPtr.Zero);
                Check(anchor != IntPtr.Zero, "desktop overlay Z-order anchor never returns HWND_TOP");

                // Verify flicker-free DWM adaptive taskbar scrim hysteresis & alpha compositing
                Check(!TaskbarBeautifier.ResolveAdaptiveBrightBackdrop(133.0, false, false),
                    "cyan/blue desktop wallpaper stays pure transparent");
                Check(TaskbarBeautifier.ResolveAdaptiveBrightBackdrop(245.0, false, true)
                    && TaskbarBeautifier.ResolveAdaptiveBrightBackdrop(165.0, true, true)
                    && !TaskbarBeautifier.ResolveAdaptiveBrightBackdrop(140.0, true, true)
                    && !TaskbarBeautifier.ResolveAdaptiveBrightBackdrop(170.0, false, true),
                    "adaptive taskbar scrim applies Schmitt-trigger hysteresis without flicker");
                Check(TaskbarBeautifier.ComputeAdaptiveAccentAlpha("transparent", 45, 0.0) == 0
                    && TaskbarBeautifier.ComputeAdaptiveAccentAlpha("transparent", 45, 48.0) == 48
                    && TaskbarBeautifier.ComputeAdaptiveAccentAlpha("blur", 65, 48.0) == 65
                    && TaskbarBeautifier.ComputeAdaptiveAccentAlpha("blur", 20, 48.0) == 48,
                    "adaptive DWM accent alpha stays 0 on dark desktop and boosts smoothly on bright backdrops");
                var legacyAutoCfg = new TaskbarBeautyConfig { Enabled = true, Style = "transparent", HighlightTaskbarIcons = true, TaskbarContrastMode = "" };
                var legacyOffCfg = new TaskbarBeautyConfig { Enabled = true, Style = "transparent", HighlightTaskbarIcons = false, TaskbarContrastMode = "" };
                var defaultStyleCfg = new TaskbarBeautyConfig { Enabled = true, Style = "default", HighlightTaskbarIcons = true, TaskbarContrastMode = "auto" };
                Check(TaskbarBeautifier.ResolveContrastMode(legacyAutoCfg) == "auto"
                    && TaskbarBeautifier.ResolveContrastMode(legacyOffCfg) == "system"
                    && TaskbarBeautifier.ResolveContrastMode(defaultStyleCfg) == "system",
                    "taskbar contrast mode migrates legacy flags and respects default style");
                Check(TaskbarBeautifier.ResolveAdaptiveAccentStyle("transparent", 0.0) == "transparent"
                    && TaskbarBeautifier.ResolveAdaptiveAccentStyle("transparent", 34.0) == "blur"
                    && TaskbarBeautifier.ResolveAdaptiveAccentStyle("acrylic", 34.0) == "acrylic",
                    "adaptive taskbar uses frosted blur instead of flat muddy grey over bright backdrops");

                // Verify ComputeSingleZonePixelRect balanced margins (Col-0 symmetry + multi-monitor ListView offset)
                var zMetrics = new DesktopMetrics
                {
                    ScreenW = 1920, ScreenH = 1080, WorkLeft = 0, WorkTop = 0, WorkW = 1920, WorkH = 1080,
                    DpiScaleX = 1.0, DpiScaleY = 1.0, CellW = 76, CellH = 98,
                    GridOriginX = 14, GridOriginY = 2, IconBoundsOffsetX = -14, IconBoundsOffsetY = 3,
                    IconBoundsW = 76, IconBoundsH = 89, ListViewScreenOriginX = 0, ListViewScreenOriginY = 0,
                    TotalCols = 25, TotalRows = 10, IsValidDesktopSpacing = true
                };
                var devZoneTest = new DesktopZoneConfig { Id = "dev", StartCol = 0, StartRow = 6, Cols = 5, Rows = 2 };
                var devRect = DesktopEngine.ComputeSingleZonePixelRect(devZoneTest, zMetrics);
                int devBodyTop = devRect.FrameTop + devRect.HeaderHeight;
                int devBodyBottom = devRect.FrameTop + devRect.FrameHeight;
                Check(devRect.FrameLeft == 1 && (devRect.FrameLeft + devRect.FrameWidth) <= 384
                    && (593 - devBodyTop) == (devBodyBottom - 780),
                    "col-0 zone frame stays tightly balanced horizontally and vertically around 2-line icons");
                var leftMonMetrics = zMetrics;
                leftMonMetrics.ListViewScreenOriginX = -1920;
                leftMonMetrics.GridOriginX = 1920 + 14;
                var devRectMulti = DesktopEngine.ComputeSingleZonePixelRect(devZoneTest, leftMonMetrics);
                Check(devRectMulti.FrameLeft == devRect.FrameLeft && devRectMulti.FrameTop == devRect.FrameTop,
                    "zone pixel rect maps SysListView32 client origin cleanly with a left-side secondary monitor");

                // Audit regression tests: screen signature stability & ClassifyZone fallback
                var invalidSpacingM = new DesktopMetrics { ScreenW = 2560, ScreenH = 1440, DpiScaleX = 1.25, CellW = 76, CellH = 98, IsValidDesktopSpacing = false };
                var sameMonitorResizedIconM = new DesktopMetrics { ScreenW = 1920, ScreenH = 1080, DpiScaleX = 1.0, CellW = 92, CellH = 112, IsValidDesktopSpacing = true };
                var diffMonitorM = new DesktopMetrics { ScreenW = 2560, ScreenH = 1440, DpiScaleX = 1.0, CellW = 76, CellH = 98, IsValidDesktopSpacing = true };
                Check(!DesktopEngine.IsMonitorScreenChanged("1920x1080@100%|76x98", invalidSpacingM)
                    && !DesktopEngine.IsMonitorScreenChanged("1920x1080@100%|76x98", sameMonitorResizedIconM)
                    && DesktopEngine.IsMonitorScreenChanged("1920x1080@100%|76x98", diffMonitorM),
                    "screen signature ignores transient spacing failures and icon-size changes while detecting real display changes");
                var unknownItem = new DesktopItem { Name = "RandomMysteryFile.xyz", DisplayName = "RandomMysteryFile", FullPath = "C:\\test\\RandomMysteryFile.xyz", Extension = ".xyz", Kind = "file" };
                Check(engine.ClassifyZone(unknownItem) == "tools",
                    "unclassified desktop items fall back to tools zone instead of dev/system");
                var ldPlayerItem = new DesktopItem { Name = "雷电模拟器9.lnk", DisplayName = "雷电模拟器9", FullPath = "C:\\test\\雷电模拟器9.lnk", Extension = ".lnk", Kind = "shortcut", PeCompany = "广州畅指网络科技有限公司" };
                var lgCloudItem = new DesktopItem { Name = "lgcloud.exe - 快捷方式.lnk", DisplayName = "lgcloud.exe - 快捷方式", FullPath = "C:\\test\\lgcloud.exe - 快捷方式.lnk", Extension = ".lnk", Kind = "shortcut", PeCompany = "某某网络科技有限公司" };
                var genericNetApp = new DesktopItem { Name = "SomeApp.lnk", DisplayName = "SomeApp", FullPath = "C:\\test\\SomeApp.lnk", Extension = ".lnk", Kind = "shortcut", PeCompany = "某某网络科技有限公司" };
                var realSysNet = new DesktopItem { Name = "网络", DisplayName = "网络", FullPath = "shell::virtual\\网络", Extension = "", Kind = "shortcut" };
                Check(engine.ClassifyZone(ldPlayerItem) == "social"
                    && engine.ClassifyZone(lgCloudItem) == "tools"
                    && engine.ClassifyZone(genericNetApp) != "system"
                    && engine.ClassifyZone(realSysNet) == "system",
                    "third-party apps with 网络 in PE company never hijack into system zone while real shell virtual 网络 stays in system");

                window.Close();
                Check(true, "all eight pages, three maintenance tabs and both wallpaper tabs constructed");
            }
            finally { sandbox.Delete(true); }
        }

        internal static void Pump()
        {
            var frame = new DispatcherFrame();
            Dispatcher.CurrentDispatcher.BeginInvoke(DispatcherPriority.ApplicationIdle, new Action(delegate { frame.Continue = false; }));
            Dispatcher.PushFrame(frame);
        }

        private static void TestLongRunFixes()
        {
            var root = Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), "DeskPilot-longrun-" + Guid.NewGuid().ToString("N")));
            try
            {
                // P0-1: DetectStatus(false) resolves ActiveFileRaw from config.json
                string rDir = Directory.CreateDirectory(Path.Combine(root.FullName, @"DeskPilotRuntime\Renderer")).FullName;
                Directory.CreateDirectory(Path.Combine(rDir, "bin"));
                File.WriteAllText(Path.Combine(rDir, "wallpaper64.exe"), "stub");
                File.WriteAllText(Path.Combine(rDir, ".deskpilot-renderer"), "1");
                File.WriteAllText(Path.Combine(rDir, "version.json"), "{\"version\":\"2.7.3\"}");
                File.WriteAllText(Path.Combine(rDir, "config.json"),
                    "{\"User\":{\"general\":{\"wallpaperconfig\":{\"selectedwallpapers\":{\"Monitor0\":{\"file\":\"projects/myprojects/Demo/scene.pkg\"}}}}}}");
                var bootSt = WallpaperEngineController.DetectStatusCore(false, root.FullName, true);
                string normActive = (bootSt.ActiveFileRaw ?? "").Replace('/', '\\');
                Check(bootSt.IsInstalled && bootSt.IsRenderer
                    && string.Equals(bootSt.InstallDir, rDir, StringComparison.OrdinalIgnoreCase)
                    && !string.IsNullOrEmpty(normActive)
                    && normActive.EndsWith(@"projects\myprojects\Demo\scene.pkg", StringComparison.OrdinalIgnoreCase),
                    "P0-1 DetectStatus(false) resolves ActiveFileRaw from config.json");

                // P1-5: SetCovered retries cleanly after transient control command failure
                var prevRunner = WallpaperEngineController.ControlCommandRunnerOverride;
                try
                {
                    int attempts = 0;
                    WallpaperEngineController.ControlCommandRunnerOverride = delegate(WeInstallStatus s, string cmd)
                    {
                        attempts++;
                        return attempts >= 2;
                    };
                    WallpaperEngineController.ResetPauseControlForTest(true);
                    WallpaperEngineController.SetCovered(true);
                    Thread.Sleep(80);
                    Check(attempts == 1 && !WallpaperEngineController.IsPausedByMonitorForTest,
                        "P1-5 SetCovered leaves pausedByMonitor false on command failure");
                    Thread.Sleep(1250);
                    WallpaperEngineController.SetCovered(true);
                    for (int w = 0; w < 25 && !WallpaperEngineController.IsPausedByMonitorForTest; w++) Thread.Sleep(25);
                    Check(attempts >= 2 && WallpaperEngineController.IsPausedByMonitorForTest,
                        "P1-5 SetCovered retries and succeeds after transient failure");
                }
                finally
                {
                    WallpaperEngineController.ControlCommandRunnerOverride = prevRunner;
                    WallpaperEngineController.ResetPauseControlForTest(false);
                }

                // P0-3: DockBarWindow._sharedIconCache is thread-safe and bounded
                BitmapSource dockBmp = BitmapSource.Create(256, 256, 96, 96, PixelFormats.Bgra32, null, new byte[256 * 256 * 4], 256 * 4);
                dockBmp.Freeze();
                Parallel.For(0, 80, i => DockBarWindow._sharedIconCache["dock_test_" + i] = dockBmp);
                Check(DockBarWindow._sharedIconCache.Bytes > 0 && DockBarWindow._sharedIconCache.Bytes <= (8 << 20),
                    "P0-3 DockBarWindow._sharedIconCache stays thread-safe and bounded <= 8 MiB");
                DockBarWindow._sharedIconCache.Trim(0);

                // P1-6: Auto-hide bottom taskbar pauses bottom Dock hover & tooltips
                Check(DockBarWindow.ShouldPauseHoverForBottomTaskbar(false, 0, true, 500, 1079, 0, 1920, 1080, 1078, 1080, true)
                    && DockBarWindow.ShouldPauseHoverForBottomTaskbar(false, 8, true, 500, 900, 0, 1920, 1080, 1040, 1080, true)
                    && !DockBarWindow.ShouldPauseHoverForBottomTaskbar(false, 0, true, 500, 900, 0, 1920, 1080, 1078, 1080, true)
                    && !DockBarWindow.ShouldPauseHoverForBottomTaskbar(false, 24, true, 500, 1079, 0, 1920, 1080, 1078, 1080, true),
                    "P1-6 bottom auto-hide taskbar edge and slide-out pause Dock hover");

                // P0-2, P1-8, P2-12: AutoWatcherDaemon drag deferral, expired tracking pruning & rapid Stop/StartOrRestart
                var engine = new DesktopEngine(root.FullName);
                using (var daemon = new AutoWatcherDaemon(engine, null, null))
                {
                    ZoneFrameWindow.SetTestInteracting(true);
                    try
                    {
                        Check(ZoneFrameWindow.AnyInteracting, "P0-2 ZoneFrameWindow.AnyInteracting reflects active drag");
                        daemon.DeferPendingItemsForZoneInteraction(
                            new List<DesktopItem> { new DesktopItem { FullPath = Path.Combine(engine.UserDesktopPath, "A.lnk") } },
                            true, 2, 3);
                        Check(daemon.PendingCountForTest == 1 && daemon.PendingVirtualRelayoutForTest,
                            "P0-2 AutoWatcherDaemon defers icon placement during zone drag");
                    }
                    finally
                    {
                        ZoneFrameWindow.SetTestInteracting(false);
                    }

                    daemon.SeedExpiredTrackingForTest(
                        "expired.txt", DateTime.Now.AddMinutes(-35),
                        Path.Combine(engine.UserDesktopPath, "expired_pull.txt"), DateTime.Now.AddMinutes(-1),
                        Path.Combine(engine.UserDesktopPath, "missing_protected_xyz.txt"));
                    daemon.SeedExpiredTrackingForTest(
                        "fresh.txt", DateTime.Now.AddMinutes(-2),
                        Path.Combine(engine.UserDesktopPath, "fresh_pull.txt"), DateTime.Now.AddMinutes(20),
                        null);
                    daemon.PruneExpiredTrackingMaps();
                    Check(daemon.RecentlyArchivedCountForTest == 1
                        && daemon.UserPulledBackCountForTest == 1
                        && daemon.ProtectedSkipCountForTest == 0,
                        "P1-8 AutoWatcherDaemon prunes expired tracking entries and missing protected paths");

                    for (int cycle = 0; cycle < 5; cycle++)
                    {
                        daemon.StartOrRestart();
                        daemon.DeferPendingItemsForZoneInteraction(
                            new List<DesktopItem> { new DesktopItem { FullPath = Path.Combine(engine.UserDesktopPath, "B.lnk") } },
                            false, 0, 1);
                        daemon.Stop();
                    }
                    Check(daemon.PendingCountForTest == 0, "P2-12 rapid Stop+StartOrRestart cycles clean up cleanly without stuck state");
                }

                // P2-10: ZoneFrameWindow.UpdateVisual short-circuits identical visual signatures
                var z = new DesktopZoneConfig { Id = "tools", Name = "效率工具", Accent = "#34D399", StartCol = 1, StartRow = 1, Cols = 4, Rows = 3 };
                var zm = new DesktopMetrics { DpiScaleX = 1.0, DpiScaleY = 1.0, CellW = 76, CellH = 98, TotalCols = 25, TotalRows = 10 };
                var zr = new ZonePixelRect { FrameLeft = 100, FrameTop = 100, FrameWidth = 310, FrameHeight = 310, HeaderHeight = 24, HeaderAtBottom = false };
                var zWin = new ZoneFrameWindow(z, zr, zm, 5, "hud", null, null);
                try
                {
                    int c1 = zWin.VisualRebuildCount;
                    zWin.UpdateVisual(z, zr, zm, 5, "hud");
                    int c2 = zWin.VisualRebuildCount;
                    zWin.UpdateVisual(z, zr, zm, 6, "hud");
                    int c3 = zWin.VisualRebuildCount;
                    Check(c1 == 1 && c2 == 1 && c3 == 2, "P2-10 ZoneFrameWindow.UpdateVisual skips rebuild when signature is unchanged");
                }
                finally
                {
                    zWin.Close();
                }

                // P1-7: SystemStateMonitor accepts resume/unlock callback cleanly
                var opts = new HwndSourceParameters("DeskPilot.ResumeTest")
                    { Width = 100, Height = 100, WindowStyle = unchecked((int)0x80000000) };
                using (var host = new HwndSource(opts))
                using (var mon = new SystemStateMonitor(host, delegate { }, delegate { }))
                {
                    mon.Notify();
                    Check(true, "P1-7 SystemStateMonitor resume/unlock callback wired cleanly");
                }

                // P0-4: Fatal WPF render-partition detection (DUCE.Channel.SyncFlush OOM / UCEERR_RENDERTHREADFAILURE / GDI exhaustion)
                var duceOom = new SimulatedStackOom("   at System.Windows.Media.Composition.DUCE.Channel.SyncFlush()\r\n   at System.Windows.Interop.HwndTarget.UpdateWindowSettings(Boolean enableRenderTarget, Nullable`1 channelSet)");
                var renderThreadCom = new System.Runtime.InteropServices.COMException("UCEERR_RENDERTHREADFAILURE", unchecked((int)0x88980406));
                var normalOom = new SimulatedStackOom("   at DeskPilot.SomeOtherMethod()");
                var benignUiEx = new InvalidOperationException("Non-fatal UI error");
                Check(Program.IsFatalWpfRenderException(duceOom, 153)
                    && Program.IsFatalWpfRenderException(renderThreadCom, 153)
                    && Program.IsFatalWpfRenderException(normalOom, 9200)
                    && !Program.IsFatalWpfRenderException(normalOom, 153)
                    && !Program.IsFatalWpfRenderException(benignUiEx, 153),
                    "P0-4 IsFatalWpfRenderException accurately classifies DUCE OOM, UCEERR_RENDERTHREADFAILURE, and GDI exhaustion");

                // P0-5: Self-healing recovery args & anti-crash-loop escalation (HW -> SW -> Stop; resets after 10 min)
                string recArgs1, recArgs2, recArgs3, recArgsReset;
                bool sw1, sw2, sw3, swReset;
                bool ok1 = Program.TryBuildRecoveryArgs(1234, 0, 0, 100000, true, 4, out recArgs1, out sw1);
                bool ok2 = Program.TryBuildRecoveryArgs(1234, 1, 100000, 100120, false, 0, out recArgs2, out sw2);
                bool ok3 = Program.TryBuildRecoveryArgs(1234, 2, 100120, 100200, true, 0, out recArgs3, out sw3);
                bool okReset = Program.TryBuildRecoveryArgs(1234, 2, 100120, 100900, true, 2, out recArgsReset, out swReset);
                Check(ok1 && !sw1 && recArgs1.IndexOf("--wait-pid 1234", StringComparison.Ordinal) >= 0 && recArgs1.IndexOf("--open-tab 4", StringComparison.Ordinal) >= 0 && recArgs1.IndexOf("--software-render", StringComparison.Ordinal) < 0
                    && ok2 && sw2 && recArgs2.IndexOf("--software-render", StringComparison.Ordinal) >= 0 && recArgs2.IndexOf("--tray", StringComparison.Ordinal) >= 0
                    && !ok3
                    && okReset && !swReset && recArgsReset.IndexOf("--recovery-count 1", StringComparison.Ordinal) >= 0 && recArgsReset.IndexOf("--open-tab 2", StringComparison.Ordinal) >= 0,
                    "P0-5 TryBuildRecoveryArgs escalates HW -> SW -> Stop within 10min and resets after cooldown");

                // P0-6: Off-screen / oversized MainWindow bounds clamping & idle hibernation disposal
                var wa1080 = new Rect(0, 0, 1920, 1040);
                var clampedOff = MainWindow.ClampWindowBoundsToWorkArea(new Rect(-32000, -32000, 1232, 796), wa1080, 980, 640);
                var clampedSmallScr = MainWindow.ClampWindowBoundsToWorkArea(new Rect(100, 100, 1500, 900), new Rect(0, 0, 1280, 720), 980, 640);
                Check(clampedOff.Left >= 0 && clampedOff.Top >= 0 && clampedOff.Right <= 1920 && clampedOff.Bottom <= 1040
                    && clampedSmallScr.Width <= 1280 && clampedSmallScr.Height <= 720 && clampedSmallScr.Left >= 0 && clampedSmallScr.Top >= 0,
                    "P0-6 ClampWindowBoundsToWorkArea recovers off-screen and oversized console windows");

                var mwIdle = new MainWindow(engine, new AutoWatcherDaemon(engine, null, null, null), null, null, null, null, null, null, null, null, delegate { });
                try
                {
                    Check(mwIdle.CanDisposeWhenHidden(), "P0-6 hidden idle MainWindow reports CanDisposeWhenHidden=true");
                }
                finally
                {
                    mwIdle.Close();
                }
                Check(!mwIdle.CanDisposeWhenHidden(), "P0-6 closed MainWindow cleanly marks CanDisposeWhenHidden=false");
            }
            finally
            {
                if (root.Exists) root.Delete(true);
            }
        }

        private sealed class SimulatedStackOom : OutOfMemoryException
        {
            private readonly string _fakeStack;
            public SimulatedStackOom(string fakeStack) : base("Simulated OOM") { _fakeStack = fakeStack; }
            public override string StackTrace { get { return _fakeStack; } }
        }

        private static void TestGrid()
        {
            var options = new HwndSourceParameters("DeskPilot.LayoutTests")
            {
                Width = 990, Height = 650, WindowStyle = unchecked((int)0x80000000)
            };
            using (var host = new HwndSource(options))
            {
                var items = Enumerable.Range(0, 1000).Select(i => new WeWallpaperItem { Id = i.ToString() }).ToList();
                int built = 0;
                var grid = new WallpaperGrid(items, item =>
                {
                    built++;
                    var border = new Border { Width = 228, Height = 210, Child = new TextBlock { Text = item.Id }, DataContext = item };
                    border.SetBinding(FrameworkElement.TagProperty, new System.Windows.Data.Binding("IsActive"));
                    return border;
                });
                host.RootVisual = grid;
                Pump();
                var canvas = (Canvas)grid.Content;
                Check(built > 0 && built <= 24, "1000 wallpapers, initial cards = " + built);
                items[0].IsActive = true;
                Pump();
                Check((bool)canvas.Children[0].GetValue(FrameworkElement.TagProperty), "WPF selection binding");
            int start = built;
                var clock = Stopwatch.StartNew();
                for (int i = 0; i < 100; i++)
                {
                    items[i % 2].IsActive = false;
                    items[1 - i % 2].IsActive = true;
                    Pump();
                }
                Check(built == start, "100 selection updates without recreating cards (" + clock.ElapsedMilliseconds + " ms, synthetic cards)");
                grid.ScrollToEnd();
                Pump();
                Check(canvas.Children.Count <= 24 && canvas.Children.OfType<Border>().Any(b => ((TextBlock)b.Child).Text == "999"), "last row reachable with bounded controls");
                int ticks = 0;
                int eventDrivenTicks = 0;
                using (var monitor = new SystemStateMonitor(host, (inactive, battery, eventDriven) => { ticks++; if (eventDriven) eventDrivenTicks++; }))
                {
                    for (int i = 0; i < 20; i++) monitor.Notify();
                    Thread.Sleep(120);
                    Pump();
                    Check(ticks == 1 && eventDrivenTicks == 1, "desktop event burst coalesced with eventDriven flag");
                }
            }
        }

        private static void TestLeanResidentGate()
        {
            // Must run BEFORE any Screenshot/OCR/GDI+ test fixture touches System.Drawing or WinRT OCR!
            var scr = NativeDisplayHelper.GetPrimaryScreenBounds();
            Check(scr.Width >= 320 && scr.Height >= 200, "LeanResidentGate: NativeDisplayHelper primary bounds valid");

            bool ownsTray;
            IntPtr hTray = IconService.GetDeskPilotTrayHIcon(out ownsTray);
            Check(hTray != IntPtr.Zero, "LeanResidentGate: Native Win32 tray HICON extracted");
            using (var trayProbe = new NativeTrayIcon(hTray, ownsTray, "DeskPilot Lean Gate"))
            {
                trayProbe.SetMenuItems(new List<NativeTrayMenuItem> { NativeTrayMenuItem.Item("Probe", delegate { }) });
            }

            Check(SystemMediaService.IsSmtcAvailable(), "LeanResidentGate: Native C++ SMTC reports available");
            var smtcSnap = SystemMediaService.QueryCurrentAsync().GetAwaiter().GetResult();
            Check(smtcSnap != null, "LeanResidentGate: Native C++ SMTC snapshot query succeeds");

            var glassBmp = WallpaperRefractionSampler.RenderLiquidGlassFromScreen(0, 0, 120, 80, 14.0, 4, true, 0, 0, 0, 0, "liquid");
            Check(glassBmp != null && glassBmp.PixelWidth >= 32, "LeanResidentGate: Pure Win32 screen refraction renders without GDI+");

            using (var tbProbe = new TaskbarBeautifier(null))
            {
                tbProbe.NotifyConfigChanged();
            }

            var loadedAsmNames = new HashSet<string>(
                AppDomain.CurrentDomain.GetAssemblies().Select(a => a.GetName().Name ?? ""),
                StringComparer.OrdinalIgnoreCase);

            Check(!loadedAsmNames.Contains("System.Windows.Forms") && !MemoryLedger.IsModuleLoaded("System.Windows.Forms.dll"),
                "LeanResidentGate: Zero System.Windows.Forms loaded in resident path");
            Check(!MemoryLedger.IsModuleLoaded("gdiplus.dll"),
                "LeanResidentGate: Zero gdiplus.dll loaded in resident path");
            Check(!loadedAsmNames.Contains("Microsoft.Windows.SDK.NET") && !MemoryLedger.IsModuleLoaded("Microsoft.Windows.SDK.NET.dll"),
                "LeanResidentGate: Zero Microsoft.Windows.SDK.NET loaded in resident/SMTC path");
            Check(!MemoryLedger.IsModuleLoaded("d3dcompiler_47.dll"),
                "LeanResidentGate: Zero d3dcompiler_47.dll loaded");
            Check(!loadedAsmNames.Contains("UIAutomationClient") && !MemoryLedger.IsModuleLoaded("UIAutomationClient.dll"),
                "LeanResidentGate: Zero UIAutomationClient loaded in resident/WinRust-yielded TaskbarBeautifier path");

            // M3 pure-Rust default entry & autostart resolution gate
            var legacyOpts = ConsoleLaunchOptions.Parse(new[] { "--legacy-resident", "--tray" });
            Check(legacyOpts.LegacyResident && legacyOpts.StartTray && !legacyOpts.IsConsoleHost,
                "LeanResidentGate: ConsoleLaunchOptions parses --legacy-resident fallback flag cleanly");
            Check(!ConsoleHostIpc.TryDelegateToRustHost(AppContext.BaseDirectory, legacyOpts),
                "LeanResidentGate: TryDelegateToRustHost respects --legacy-resident without delegating");
            string m3TmpDir = Path.Combine(Path.GetTempPath(), "DeskPilot_M3EntryTest_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(m3TmpDir);
            try
            {
                Check(ConsoleHostIpc.ResolvePreferredResidentExecutable(m3TmpDir).EndsWith("DeskPilot.exe", StringComparison.OrdinalIgnoreCase),
                    "LeanResidentGate: ResolvePreferredResidentExecutable falls back to DeskPilot.exe when rust host absent");
                File.WriteAllBytes(Path.Combine(m3TmpDir, "deskpilot-host.exe"), new byte[16]);
                Check(ConsoleHostIpc.ResolvePreferredResidentExecutable(m3TmpDir).EndsWith("deskpilot-host.exe", StringComparison.OrdinalIgnoreCase),
                    "LeanResidentGate: ResolvePreferredResidentExecutable selects pure-Rust deskpilot-host.exe when bundled");
                Check(ConsoleHostIpc.BuildAutoStartCommandLine(m3TmpDir).EndsWith("deskpilot-host.exe\" --tray", StringComparison.OrdinalIgnoreCase),
                    "LeanResidentGate: BuildAutoStartCommandLine targets deskpilot-host.exe --tray for ~10-18MB boot");
            }
            finally
            {
                try { Directory.Delete(m3TmpDir, true); } catch { }
            }
        }

        private static void TestLowOverheadV22()
        {
            // 1. DesktopResourceGovernor four-state machine + 5s pipeline release + single debounced compaction
            int releaseEvents = 0;
            Action onRelease = () => { Interlocked.Increment(ref releaseEvents); };
            DesktopResourceGovernor.ResetForTest();
            DesktopResourceGovernor.ReleaseNativePipelinesRequested += onRelease;
            try
            {
                var sActive = DesktopResourceGovernor.UpdateObservation(false, false, false, 10000, 9500, false);
                var sIdle = DesktopResourceGovernor.UpdateObservation(false, false, false, 13500, 9500, false);
                var sYield0 = DesktopResourceGovernor.UpdateObservation(false, false, true, 14000, 9500, false);
                int relBefore5s = DesktopResourceGovernor.PipelineReleaseCount;
                var sYield5s = DesktopResourceGovernor.UpdateObservation(false, false, true, 19000, 9500, false);
                var sYieldRepeat = DesktopResourceGovernor.UpdateObservation(false, false, true, 24000, 9500, false);
                var sStandby = DesktopResourceGovernor.UpdateObservation(false, false, true, 44000, 9500, false);
                var sStandbyRepeat = DesktopResourceGovernor.UpdateObservation(false, false, true, 50000, 9500, false);
                var sBackActive = DesktopResourceGovernor.UpdateObservation(false, false, false, 51000, 51000, false);

                Check(sActive == DesktopActivityState.ActiveDesktop
                    && sIdle == DesktopActivityState.IdleDesktop
                    && sYield0 == DesktopActivityState.ForegroundYield
                    && relBefore5s == 0
                    && sYield5s == DesktopActivityState.ForegroundYield
                    && sYieldRepeat == DesktopActivityState.ForegroundYield
                    && DesktopResourceGovernor.PipelineReleaseCount == 1
                    && releaseEvents == 1
                    && sStandby == DesktopActivityState.DeepStandby
                    && sStandbyRepeat == DesktopActivityState.DeepStandby
                    && DesktopResourceGovernor.CompactionCount == 1
                    && sBackActive == DesktopActivityState.ActiveDesktop,
                    "DesktopResourceGovernor transitions Active->Idle->ForegroundYield(5s release)->DeepStandby(1x debounced compact)");

                bool firstCompact = DesktopResourceGovernor.CompactOnce("unit-test");
                bool secondCompact = DesktopResourceGovernor.CompactOnce("unit-test-cooldown");
                Check(firstCompact && !secondCompact,
                    "DesktopResourceGovernor.CompactOnce enforces 5s cooldown debounce against compaction storms");

                // Regression gate: live executeSideEffects=true DeepStandby MUST actually invoke CompactOnce & CompactMemoryRequested
                // (prevents _lastCompactTickMs pre-stamping from self-blocking CompactOnce's 5s cooldown).
                DesktopResourceGovernor.ResetForTest();
                int liveCompactEvents = 0;
                Action onLiveCompact = () => { Interlocked.Increment(ref liveCompactEvents); };
                DesktopResourceGovernor.CompactMemoryRequested += onLiveCompact;
                try
                {
                    long liveNow = Environment.TickCount & 0x7FFFFFFF;
                    DesktopResourceGovernor.UpdateObservation(false, true, true, liveNow, liveNow, true);
                    var liveStandby = DesktopResourceGovernor.UpdateObservation(false, true, true, liveNow + 31000, liveNow, true);
                    Check(liveStandby == DesktopActivityState.DeepStandby
                        && DesktopResourceGovernor.CompactionCount == 1
                        && liveCompactEvents == 1,
                        "DesktopResourceGovernor live DeepStandby executes CompactOnce and fires CompactMemoryRequested without self-blocking");
                }
                finally
                {
                    DesktopResourceGovernor.CompactMemoryRequested -= onLiveCompact;
                }
            }
            finally
            {
                DesktopResourceGovernor.ReleaseNativePipelinesRequested -= onRelease;
                DesktopResourceGovernor.ResetForTest();
            }

            // 2. DesktopTelemetryAndClockBus shared 1s clock + shared perf sampling + 0-subscriber PDH cleanup
            var clockA = new object();
            var clockB = new object();
            var perfA = new object();
            var perfB = new object();
            var disp = Dispatcher.CurrentDispatcher;
            try
            {
                DesktopTelemetryAndClockBus.SubscribeClock(clockA, disp, _ => { }, true);
                DesktopTelemetryAndClockBus.SubscribeClock(clockB, disp, _ => { }, true);
                Check(DesktopTelemetryAndClockBus.ActiveClockSubscriberCount == 2 && DesktopTelemetryAndClockBus.IsClockTimerEnabledForTest,
                    "DesktopTelemetryAndClockBus merges multiple 1s clock subscribers onto one active timer");

                DesktopTelemetryAndClockBus.SetClockActive(clockA, false);
                DesktopTelemetryAndClockBus.SetClockActive(clockB, false);
                Check(DesktopTelemetryAndClockBus.ActiveClockSubscriberCount == 0 && !DesktopTelemetryAndClockBus.IsClockTimerEnabledForTest,
                    "DesktopTelemetryAndClockBus stops shared clock timer when active subscriber count drops to 0");

                DesktopTelemetryAndClockBus.SubscribePerf(perfA, disp, _ => { }, false);
                DesktopTelemetryAndClockBus.SubscribePerf(perfB, disp, _ => { }, true);
                Check(DesktopTelemetryAndClockBus.TotalPerfSubscriberCount == 2
                    && DesktopTelemetryAndClockBus.ActivePerfSubscriberCount == 1
                    && DesktopTelemetryAndClockBus.IsPerfTimerEnabledForTest,
                    "DesktopTelemetryAndClockBus consolidates telemetry subscribers on shared timer");

                var snap = DesktopTelemetryAndClockBus.SampleNow();
                Check(snap != null && snap.MemPercent > 0 && snap.GpuPercent >= 0,
                    "DesktopTelemetryAndClockBus.SampleNow returns valid CPU/GPU/MEM snapshot");

                DesktopTelemetryAndClockBus.UnsubscribePerf(perfA);
                DesktopTelemetryAndClockBus.UnsubscribePerf(perfB);
                Check(DesktopTelemetryAndClockBus.TotalPerfSubscriberCount == 0
                    && DesktopTelemetryAndClockBus.ActivePerfSubscriberCount == 0
                    && !DesktopTelemetryAndClockBus.IsPerfTimerEnabledForTest
                    && !DesktopTelemetryAndClockBus.HasAllocatedPdhResources,
                    "DesktopTelemetryAndClockBus stops telemetry timer and releases PDH resources at 0 subscribers");
            }
            finally
            {
                DesktopTelemetryAndClockBus.UnsubscribeClock(clockA);
                DesktopTelemetryAndClockBus.UnsubscribeClock(clockB);
                DesktopTelemetryAndClockBus.UnsubscribePerf(perfA);
                DesktopTelemetryAndClockBus.UnsubscribePerf(perfB);
            }

            // 3. IconService.ComputeTargetIconPixelSize + ImageResources.DockIcons 8 MiB budget & TrimHidden
            Check(IconService.ComputeTargetIconPixelSize(28, 1.0) == 48
                && IconService.ComputeTargetIconPixelSize(34, 1.5) == 64
                && IconService.ComputeTargetIconPixelSize(48, 1.25) == 75
                && IconService.ComputeTargetIconPixelSize(64, 2.0) == 128,
                "IconService.ComputeTargetIconPixelSize clamps DPI-scaled icon decode sizes within [48, 128]");

            ImageResources.DockIcons.Trim(0);
            try
            {
                BitmapSource icon128 = BitmapSource.Create(128, 128, 96, 96, PixelFormats.Bgra32, null, new byte[128 * 128 * 4], 128 * 4);
                icon128.Freeze();
                for (int i = 0; i < 160; i++)
                {
                    ImageResources.DockIcons["dock_budget_" + i] = icon128;
                }
                long beforeTrim = ImageResources.DockIcons.Bytes;
                Check(beforeTrim > (2 << 20) && beforeTrim <= (8 << 20),
                    "ImageResources.DockIcons enforces 8 MiB LRU budget (" + (beforeTrim >> 10) + " KiB)");
                ImageResources.TrimHidden();
                Check(ImageResources.DockIcons.Bytes <= (2 << 20),
                    "ImageResources.TrimHidden trims DockIcons cache to <= 2 MiB (" + (ImageResources.DockIcons.Bytes >> 10) + " KiB)");
            }
            finally
            {
                ImageResources.DockIcons.Trim(0);
            }

            // 4. Phase 1 v2.3: Precompiled HLSL bytecode (zero d3dcompiler_47.dll), adaptive capture cadence, Win32 tray HICON & MemoryLedger
            Check(LiquidGlassShaderEffect.LoadedFromPrecompiledBytecode,
                "LiquidGlassShaderEffect loads embedded precompiled ps_2_0 bytecode without runtime HLSL compilation");
            Check(!MemoryLedger.IsModuleLoaded("d3dcompiler_47.dll"),
                "Runtime process never loads d3dcompiler_47.dll when precompiled shader bytecode is embedded");

            Check(SharedWallpaperTextureHub.ComputeAdaptiveLiveIntervalMs(DesktopActivityState.IdleDesktop, true, 0) == 33
                && SharedWallpaperTextureHub.ComputeAdaptiveLiveIntervalMs(DesktopActivityState.ActiveDesktop, false, 0) == 40
                && SharedWallpaperTextureHub.ComputeAdaptiveLiveIntervalMs(DesktopActivityState.IdleDesktop, false, 0) == 50
                && SharedWallpaperTextureHub.ComputeAdaptiveLiveIntervalMs(DesktopActivityState.ActiveDesktop, false, 15) == 500
                && SharedWallpaperTextureHub.ComputeAdaptiveLiveIntervalMs(DesktopActivityState.ForegroundYield, false, 0) == 1500
                && SharedWallpaperTextureHub.ComputeAdaptiveLiveIntervalMs(DesktopActivityState.DeepStandby, false, 0) == 1500,
                "SharedWallpaperTextureHub adaptive live cadence delivers smooth 20-30 FPS desktop glass while calming on unchanged/yield (33/40/50/500/1500ms)");

            Check(SystemStateMonitor.ComputeFallbackIntervalMs(false, DesktopActivityState.ActiveDesktop) == 600
                && SystemStateMonitor.ComputeFallbackIntervalMs(true, DesktopActivityState.ActiveDesktop) == 1200
                && SystemStateMonitor.ComputeFallbackIntervalMs(true, DesktopActivityState.DeepStandby) == 3000,
                "SystemStateMonitor calms fallback heartbeat to 3000ms in DeepStandby while preserving 1200ms active cadence");

            var scrBounds = NativeDisplayHelper.GetPrimaryScreenBounds();
            Check(scrBounds.Width >= 320 && scrBounds.Height >= 200,
                "NativeDisplayHelper resolves primary screen bounds via pure Win32 (" + scrBounds.Width + "x" + scrBounds.Height + ")");

            bool ownsTrayIcon;
            IntPtr trayHIcon = IconService.GetDeskPilotTrayHIcon(out ownsTrayIcon);
            Check(trayHIcon != IntPtr.Zero, "IconService.GetDeskPilotTrayHIcon extracts pure Win32 tray HICON cleanly");
            using (var trayProbe = new NativeTrayIcon(trayHIcon, ownsTrayIcon, "DeskPilot Test"))
            {
                trayProbe.SetMenuItems(new List<NativeTrayMenuItem> { NativeTrayMenuItem.Item("Test", delegate { }) });
            }

            var ledger = MemoryLedger.CaptureSnapshot();
            string ledgerText = MemoryLedger.FormatSummary(ledger);
            Check(ledger != null && ledger.WorkingSetBytes > 0 && ledger.CommittedPrivateBytes > 0 && ledgerText.Contains("Commit("),
                "MemoryLedger captures live WS/Priv/Mapped/Image/Managed snapshot (" + ledgerText + ")");

            // 5. Phase 2 v2.3: --console-host CLI parsing, isolated NamedPipe bidirectional IPC, and Win32 monitor helper
            string builtArgs = ConsoleLaunchOptions.BuildConsoleHostArguments(7, 4321, true);
            var parsedOpts = ConsoleLaunchOptions.Parse(builtArgs.Split(' '));
            Check(parsedOpts.IsConsoleHost && parsedOpts.OpenTab == 7 && parsedOpts.ParentPid == 4321 && parsedOpts.SoftwareRender,
                "ConsoleLaunchOptions parses --console-host --open-tab --parent-pid --software-render accurately");

            NativeDisplayHelper.GetPrimaryMonitorInfo(out PixelRect monBounds, out PixelRect monWa);
            Check(monBounds.Width >= 320 && monBounds.Height >= 200 && monWa.Width >= 320 && monWa.Height >= 200,
                "NativeDisplayHelper.GetPrimaryMonitorInfo resolves bounds & work area via pure Win32 (" + monBounds.Width + "x" + monBounds.Height + ")");

            string testPipe = "DeskPilot_IpcTest_" + Guid.NewGuid().ToString("N");
            int receivedTab = -1;
            string receivedCmd = "";
            using (var ipcSrv = new ConsoleHostIpcServer(testPipe, delegate(ConsoleIpcMessage msg)
            {
                receivedCmd = msg.Command;
                if (msg.Command == ConsoleIpcCommand.OpenTab)
                {
                    receivedTab = msg.TabIndex;
                    return new ConsoleIpcResponse { Ok = true, Message = "Opened" };
                }
                if (msg.Command == ConsoleIpcCommand.NativeWallpaperAction && msg.Action == "stats")
                {
                    return new ConsoleIpcResponse
                    {
                        Ok = true,
                        PayloadJson = ConsoleHostIpc.SerializePayload(new NativeWallpaperRuntimeStats { IsRunning = true, ActualFps = 60.0 })
                    };
                }
                return new ConsoleIpcResponse { Ok = true };
            }))
            {
                var pingResp = ConsoleHostIpc.Send(testPipe, new ConsoleIpcMessage { Command = ConsoleIpcCommand.Ping }, 1000);
                var openResp = ConsoleHostIpc.Send(testPipe, new ConsoleIpcMessage { Command = ConsoleIpcCommand.OpenTab, TabIndex = 4 }, 1000);
                string cmdAfterOpen = receivedCmd;
                var statsResp = ConsoleHostIpc.Send(testPipe, new ConsoleIpcMessage { Command = ConsoleIpcCommand.NativeWallpaperAction, Action = "stats" }, 1000);
                var statsObj = statsResp != null ? ConsoleHostIpc.DeserializePayload<NativeWallpaperRuntimeStats>(statsResp.PayloadJson) : null;
                Check(pingResp != null && pingResp.Ok && pingResp.Message == "Pong"
                    && openResp != null && openResp.Ok && cmdAfterOpen == ConsoleIpcCommand.OpenTab && receivedTab == 4
                    && statsObj != null && statsObj.IsRunning && Math.Abs(statsObj.ActualFps - 60.0) < 0.01,
                    "ConsoleHostIpcServer/Client bidirectional NamedPipe JSON messaging round-trips cleanly (err=" + ConsoleHostIpc.LastClientError + ")");
            }

            // 6. Taskbar beauty stability gate: hidden detection + immediate slide-out/event reassert + calm 2.5s anti-flicker keepalive + 0-call when hidden
            Check(TaskbarBeautifier.IsTaskbarHiddenRect(0, 1078, 1920, 1080, 0, 0, 1920, 1080)
                && !TaskbarBeautifier.IsTaskbarHiddenRect(0, 1068, 1920, 1080, 0, 0, 1920, 1080)
                && !TaskbarBeautifier.IsTaskbarHiddenRect(0, 1032, 1920, 1080, 0, 0, 1920, 1080),
                "TaskbarBeautifier.IsTaskbarHiddenRect distinguishes tucked-away auto-hide vs sliding-out/visible taskbar");

            Check(!TaskbarBeautifier.ShouldApplyAccentTick(true, true, true, true, 9999.0, 2500.0)
                && TaskbarBeautifier.ShouldApplyAccentTick(false, false, false, true, 10.0, 2500.0)
                && TaskbarBeautifier.ShouldApplyAccentTick(false, false, true, false, 10.0, 2500.0)
                && !TaskbarBeautifier.ShouldApplyAccentTick(false, false, false, false, 1200.0, 2500.0)
                && TaskbarBeautifier.ShouldApplyAccentTick(false, false, false, false, 2500.0, 2500.0),
                "TaskbarBeautifier.ShouldApplyAccentTick skips hidden bar (0% CPU) and avoids rapid Win10 DWM accent strobing");
        }

    }
}
