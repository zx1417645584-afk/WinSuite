using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Animation;
using System.Windows.Media.Imaging;
using System.Windows.Threading;

namespace DeskPilot
{
    public partial class MainWindow
    {
        private WorkshopConfig _workshopCfg;
        private WorkshopPageResult _workshopPage;
        private bool _workshopLoading;
        private bool _workshopLoaded;
        private string _workshopQuery = "";
        private string _workshopSort = "trend";
        private string _workshopType = "all";
        private string _workshopRes = "all";
        private int _workshopPageNum = 1;
        private CancellationTokenSource _workshopCts;

        // Live GUI download state (zero console windows)
        private string _workshopDownloadingId;
        private string _workshopDlTitle = "";
        private string _workshopDlStage = "";
        private string _workshopDlTargetDir = "";
        private int _workshopDlPercent = -1;
        private bool _workshopDlWaitingMobile;
        private bool _workshopDlFinished;
        private bool _workshopDlSuccess;
        private long _workshopDlExpectedBytes;
        private CancellationTokenSource _workshopDlCts;
        private readonly List<Tuple<string, string, long>> _workshopDlQueue = new List<Tuple<string, string, long>>();

        // Live UI element refs updated smoothly without full tab rebuild
        private TextBlock _wsDlStageTb;
        private ProgressBar _wsDlProgressBar;
        private TextBlock _wsDlPctTb;

        private WorkshopConfig GetWorkshopConfig()
        {
            if (_workshopCfg == null) _workshopCfg = WorkshopService.LoadConfig();
            return _workshopCfg;
        }

        private void ReleaseWorkshopIdleResources()
        {
            if (_workshopCts != null)
            {
                try { _workshopCts.Cancel(); _workshopCts.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Workshop.ReleaseWorkshopIdleResources", diagEx); }
                _workshopCts = null;
            }
            _workshopLoading = false;
            _workshopLoaded = false;
            _workshopPage = null;
            _wsDlStageTb = null;
            _wsDlProgressBar = null;
            _wsDlPctTb = null;
            var cfg = _workshopCfg;
            Task.Run(delegate { WorkshopService.CleanupTransientJunk(cfg, false); });
        }

        private WeWallpaperItem FindLocalByWorkshopId(string workshopId)
        {
            if (string.IsNullOrEmpty(workshopId) || _weItems == null) return null;
            return _weItems.FirstOrDefault(w => string.Equals(w.Id, workshopId, StringComparison.OrdinalIgnoreCase));
        }

        private async Task LoadWorkshopPageAsync(int page)
        {
            if (_workshopCts != null)
            {
                try { _workshopCts.Cancel(); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Workshop.LoadWorkshopPageAsync", diagEx); }
                try { _workshopCts.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Workshop.LoadWorkshopPageAsync", diagEx); }
            }
            var cts = new CancellationTokenSource();
            _workshopCts = cts;
            _workshopPageNum = Math.Max(1, page);
            _workshopLoading = true;
            if (_activeTab == 7 && _wpCenterMode == "workshop") RenderActiveTab();

            try
            {
                var res = await WorkshopService.BrowseAsync(_workshopQuery, _workshopSort, _workshopType, _workshopRes, _workshopPageNum, cts.Token);
                if (cts.IsCancellationRequested) return;
                _workshopPage = res;
                _workshopLoaded = true;
                if (!string.IsNullOrEmpty(res.Error))
                    SetStatus(res.Error);
                else
                    SetStatus(string.Format("创意工坊加载完成：第 {0} 页（共 {1} 项结果）", res.CurrentPage, WorkshopService.FormatCount(res.TotalCount)));
            }
            catch (OperationCanceledException)
            {
                return;
            }
            catch (Exception ex)
            {
                if (cts.IsCancellationRequested) return;
                _workshopPage = new WorkshopPageResult { CurrentPage = _workshopPageNum, Error = "加载创意工坊失败：" + ex.Message };
                _workshopLoaded = true;
            }
            finally
            {
                if (ReferenceEquals(_workshopCts, cts))
                {
                    _workshopLoading = false;
                    if (_activeTab == 7 && _wpCenterMode == "workshop") RenderActiveTab();
                }
            }
        }

        private void PickWorkshopDownloadDir()
        {
            var cfg = GetWorkshopConfig();
            var fd = new Microsoft.Win32.OpenFolderDialog
            {
                Title = "选择创意工坊壁纸下载保存目录（将自动关联到 DeskPilot 壁纸库）"
            };
            string cur = WorkshopService.GetDownloadRootDir(cfg);
            if (Directory.Exists(cur)) fd.InitialDirectory = cur;
            if (fd.ShowDialog() != true || string.IsNullOrWhiteSpace(fd.FolderName))
                return;

            cfg.DownloadDir = fd.FolderName.Trim();
            WorkshopService.SaveConfig(cfg);
            _workshopCfg = cfg;
            try
            {
                Directory.CreateDirectory(cfg.DownloadDir);
                WallpaperImports.AddDirectory(cfg.DownloadDir);
            }
            catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Workshop.PickWorkshopDownloadDir", diagEx); }
            SetStatus("已更换壁纸下载目录：" + cfg.DownloadDir);
            if (_activeTab == 7 && _wpCenterMode == "workshop") RenderActiveTab();
        }

        private void UpdateWorkshopDownloadLiveUi(WorkshopProgress p)
        {
            if (p == null) return;
            _workshopDlStage = p.Stage ?? "";
            _workshopDlPercent = p.Percent;
            _workshopDlWaitingMobile = p.WaitingMobileConfirm;
            Dispatcher.BeginInvoke(new Action(delegate
            {
                if (_wsDlStageTb != null) _wsDlStageTb.Text = _workshopDlStage;
                if (_wsDlProgressBar != null)
                {
                    if (_workshopDlPercent >= 0)
                    {
                        _wsDlProgressBar.IsIndeterminate = false;
                        _wsDlProgressBar.Value = Math.Min(100, Math.Max(0, _workshopDlPercent));
                    }
                    else
                    {
                        _wsDlProgressBar.IsIndeterminate = true;
                    }
                }
                if (_wsDlPctTb != null)
                    _wsDlPctTb.Text = _workshopDlPercent >= 0 ? (_workshopDlPercent + "%") : (_workshopDlWaitingMobile ? "等待手机确认" : "进行中");
            }));
        }

        private void TriggerWorkshopDownload(string workshopId, string title, long expectedBytes = 0, string guardCode = null)
        {
            TriggerWorkshopDownloadInternalAsync(workshopId, title, expectedBytes, guardCode).SafeFireAndForget("MainWindow.Workshop.TriggerWorkshopDownload");
        }

        private async Task TriggerWorkshopDownloadInternalAsync(string workshopId, string title, long expectedBytes = 0, string guardCode = null)
        {
            if (string.IsNullOrEmpty(workshopId))
            {
                SetStatus("未识别到有效的创意工坊壁纸 ID 或链接。");
                return;
            }
            if (!string.IsNullOrEmpty(_workshopDownloadingId))
            {
                if (string.Equals(_workshopDownloadingId, workshopId, StringComparison.OrdinalIgnoreCase)
                    || _workshopDlQueue.Any(q => string.Equals(q.Item1, workshopId, StringComparison.OrdinalIgnoreCase)))
                {
                    SetStatus("壁纸「" + (string.IsNullOrWhiteSpace(title) ? ("#" + workshopId) : title) + "」已在下载队列中。");
                    return;
                }
                string qTitle = string.IsNullOrWhiteSpace(title) ? ("工坊壁纸 #" + workshopId) : title;
                _workshopDlQueue.Add(Tuple.Create(workshopId, qTitle, expectedBytes));
                SetStatus(string.Format("已将「{0}」加入批量下载队列（当前排队 {1} 张，将在同一次连接中连续下载）", qTitle, _workshopDlQueue.Count));
                if (_activeTab == 7 && _wpCenterMode == "workshop") RenderActiveTab();
                return;
            }

            var cfg = GetWorkshopConfig();
            bool hasSession = cfg.LoginVerified || WorkshopService.HasCachedSteamToken(cfg);
            if (string.IsNullOrWhiteSpace(cfg.SteamUsername) || (!hasSession && string.IsNullOrWhiteSpace(cfg.EncryptedPassword)))
            {
                SetStatus("请先在弹窗中输入 Steam 账号和密码完成首次登录（后续将持久化免登录）。");
                if (!OpenWorkshopSettingsDialog(true)) return;
                cfg = GetWorkshopConfig();
                if (string.IsNullOrWhiteSpace(cfg.SteamUsername)) return;
            }

            if (_workshopDlCts != null)
            {
                try { _workshopDlCts.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Workshop.TriggerWorkshopDownload", diagEx); }
            }
            _workshopDlCts = new CancellationTokenSource();

            string display = string.IsNullOrWhiteSpace(title) ? ("工坊壁纸 #" + workshopId) : title;
            _workshopDownloadingId = workshopId;
            _workshopDlTitle = display;
            _workshopDlExpectedBytes = expectedBytes;
            _workshopDlTargetDir = Path.Combine(WorkshopService.GetDownloadRootDir(cfg), workshopId);
            _workshopDlStage = "正在启动后台下载引擎…";
            _workshopDlPercent = -1;
            _workshopDlWaitingMobile = false;
            _workshopDlFinished = false;
            _workshopDlSuccess = false;
            if (_activeTab == 7 && _wpCenterMode == "workshop") RenderActiveTab();
            SetStatus("后台正在下载「" + display + "」…");

            WorkshopRunResult res;
            try
            {
                res = await WorkshopService.DownloadItemAsync(
                    workshopId,
                    expectedBytes,
                    cfg,
                    null,
                    guardCode,
                    UpdateWorkshopDownloadLiveUi,
                    _workshopDlCts.Token);
            }
            catch (OperationCanceledException)
            {
                res = new WorkshopRunResult { Success = false, Cancelled = true, Message = "已取消下载。" };
            }
            catch (Exception ex)
            {
                res = new WorkshopRunResult { Success = false, Message = "下载异常：" + ex.Message };
            }
            finally
            {
                _workshopDownloadingId = null;
            }

            if (res.NeedsGuardCode)
            {
                _workshopDlFinished = true;
                _workshopDlSuccess = false;
                _workshopDlStage = "需要输入 Steam 邮箱/手机令牌 5 位验证码";
                if (_activeTab == 7 && _wpCenterMode == "workshop") RenderActiveTab();
                string code = PromptSteamGuardCode(display);
                if (!string.IsNullOrWhiteSpace(code))
                {
                    TriggerWorkshopDownload(workshopId, display, expectedBytes, code.Trim());
                }
                else if (_workshopDlQueue.Count > 0)
                {
                    _workshopDlQueue.Clear();
                    SetStatus("已取消验证码验证，排队下载已清空。");
                }
                return;
            }

            if (res.NeedsLogin)
            {
                _workshopDlFinished = true;
                _workshopDlSuccess = false;
                _workshopDlStage = res.Message;
                SetStatus(res.Message);
                if (_activeTab == 7 && _wpCenterMode == "workshop") RenderActiveTab();
                if (OpenWorkshopSettingsDialog(true))
                {
                    TriggerWorkshopDownload(workshopId, display, expectedBytes, null);
                }
                else if (_workshopDlQueue.Count > 0)
                {
                    _workshopDlQueue.Clear();
                    SetStatus("已取消登录，排队下载已清空。");
                }
                return;
            }

            _workshopDlFinished = true;
            _workshopDlSuccess = res.Success;
            if (res.Success)
            {
                _workshopDlPercent = 100;
                _workshopDlTargetDir = !string.IsNullOrEmpty(res.OutputPath) ? res.OutputPath : _workshopDlTargetDir;
                _workshopDlStage = "✓ 下载完成并已入库：" + _workshopDlTargetDir;
                SetStatus("壁纸「" + display + "」下载完成！正在刷新本地壁纸库…");
                await ReloadWallpaperLibraryAsync();
                SetStatus("已入库「" + display + "」，可直接点击「✨ 立即应用」使用！");
            }
            else
            {
                _workshopDlPercent = 0;
                _workshopDlStage = res.Cancelled ? "已取消下载" : ("✕ " + res.Message);
                SetStatus(res.Message);
            }
            if (_activeTab == 7 && _wpCenterMode == "workshop") RenderActiveTab();
            if (!res.Cancelled && _workshopDlQueue.Count > 0)
            {
                DrainWorkshopDownloadQueue();
            }
        }

        private void DrainWorkshopDownloadQueue()
        {
            DrainWorkshopDownloadQueueInternalAsync().SafeFireAndForget("MainWindow.Workshop.DrainWorkshopDownloadQueue");
        }

        private async Task DrainWorkshopDownloadQueueInternalAsync()
        {
            if (!string.IsNullOrEmpty(_workshopDownloadingId) || _workshopDlQueue.Count == 0) return;
            var batch = new List<Tuple<string, string, long>>(_workshopDlQueue);
            _workshopDlQueue.Clear();
            var cfg = GetWorkshopConfig();

            if (_workshopDlCts != null) { try { _workshopDlCts.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Workshop.DrainWorkshopDownloadQueue", diagEx); } }
            _workshopDlCts = new CancellationTokenSource();
            _workshopDownloadingId = batch[0].Item1;
            _workshopDlTitle = batch.Count == 1 ? batch[0].Item2 : string.Format("批量下载 {0} 张壁纸（{1} 等）", batch.Count, batch[0].Item2);
            _workshopDlExpectedBytes = batch.Sum(x => Math.Max(0, x.Item3));
            _workshopDlTargetDir = WorkshopService.GetDownloadRootDir(cfg);
            _workshopDlStage = string.Format("正在单次连接批量下载 {0} 张排队壁纸…", batch.Count);
            _workshopDlPercent = -1;
            _workshopDlFinished = false;
            _workshopDlSuccess = false;
            if (_activeTab == 7 && _wpCenterMode == "workshop") RenderActiveTab();

            WorkshopRunResult res;
            try
            {
                res = await WorkshopService.DownloadBatchAsync(batch, cfg, UpdateWorkshopDownloadLiveUi, _workshopDlCts.Token);
            }
            catch (OperationCanceledException)
            {
                res = new WorkshopRunResult { Success = false, Cancelled = true, Message = "已取消批量下载。" };
            }
            catch (Exception ex)
            {
                res = new WorkshopRunResult { Success = false, Message = "批量下载异常：" + ex.Message };
            }
            finally
            {
                _workshopDownloadingId = null;
            }

            _workshopDlFinished = true;
            _workshopDlSuccess = res.Success;
            _workshopDlPercent = res.Success ? 100 : 0;
            _workshopDlStage = res.Success ? ("✓ " + res.Message) : ("⚠ " + res.Message);
            if (res.Success) await ReloadWallpaperLibraryAsync();
            SetStatus(res.Message);
            if (_activeTab == 7 && _wpCenterMode == "workshop") RenderActiveTab();
            if (!res.Cancelled && _workshopDlQueue.Count > 0) DrainWorkshopDownloadQueue();
        }

        private UIElement BuildWorkshopBrowseView()
        {
            var cfg = GetWorkshopConfig();
            string steamCmd = WorkshopService.ResolveSteamCmdPath(cfg);
            bool steamCmdReady = !string.IsNullOrEmpty(steamCmd);
            bool userReady = !string.IsNullOrWhiteSpace(cfg.SteamUsername) && (cfg.LoginVerified || WorkshopService.HasCachedSteamToken(cfg));
            string downloadRoot = WorkshopService.GetDownloadRootDir(cfg);

            var root = new Grid();
            root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

            var topStack = new StackPanel { Margin = new Thickness(0, 0, 0, 6) };

            // 1. Unified Sleek Search, ID Download & Account Bar (single compact 42px Lume strip!)
            var bar = new Border
            {
                CornerRadius = new CornerRadius(12),
                Background = UiTheme.CardBg(GlassMode),
                BorderBrush = UiTheme.JadeCardRim(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(10, 6, 10, 6),
                Margin = new Thickness(0, 0, 0, 8)
            };
            var barDock = new DockPanel();

            var rightTools = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            DockPanel.SetDock(rightTools, Dock.Right);

            var queryOuter = new Border
            {
                CornerRadius = new CornerRadius(9),
                Background = UiTheme.InputBg(GlassMode),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(10, 0, 8, 0),
                Height = 30,
                Margin = new Thickness(0, 0, 8, 0)
            };
            var qInner = new DockPanel();
            qInner.Children.Add(new TextBlock
            {
                Text = "🔍",
                FontSize = 11.5,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 6, 0),
                Foreground = UiTheme.FgMuted(GlassMode)
            });
            var qLayer = new Grid();
            var qPlaceholder = new TextBlock
            {
                Text = "搜索创意工坊壁纸关键词，或粘贴 Steam 链接 / 数字 ID…",
                FontSize = 11.8,
                Foreground = UiTheme.FgMuted(GlassMode),
                VerticalAlignment = VerticalAlignment.Center,
                IsHitTestVisible = false,
                Visibility = string.IsNullOrEmpty(_workshopQuery) ? Visibility.Visible : Visibility.Collapsed
            };
            var queryBox = new TextBox
            {
                Text = _workshopQuery ?? "",
                Background = Brushes.Transparent,
                Foreground = UiTheme.FgPrimary(GlassMode),
                CaretBrush = UiTheme.FgAccent(GlassMode),
                BorderThickness = new Thickness(0),
                Padding = new Thickness(0),
                FontSize = 12,
                VerticalContentAlignment = VerticalAlignment.Center,
                Tag = "KeepOverWallpaper",
                ToolTip = "输入关键词搜索（如 动漫 / 赛博 / 4K），或直接粘贴 Steam 创意工坊链接 / 壁纸数字 ID"
            };
            queryBox.TextChanged += delegate
            {
                qPlaceholder.Visibility = string.IsNullOrEmpty(queryBox.Text) ? Visibility.Visible : Visibility.Collapsed;
            };
            Action runSearchOrId = async delegate
            {
                string raw = (queryBox.Text ?? "").Trim();
                string directId = WorkshopService.ExtractWorkshopId(raw);
                if (!string.IsNullOrEmpty(directId) && (raw.IndexOf("steamcommunity", StringComparison.OrdinalIgnoreCase) >= 0 || raw == directId))
                {
                    TriggerWorkshopDownload(directId, "工坊壁纸 #" + directId, 0, null);
                    return;
                }
                _workshopQuery = raw;
                await LoadWorkshopPageAsync(1);
            };
            queryBox.KeyDown += delegate(object s, KeyEventArgs e)
            {
                if (e.Key == Key.Enter) runSearchOrId();
            };
            qLayer.Children.Add(queryBox);
            qLayer.Children.Add(qPlaceholder);
            qInner.Children.Add(qLayer);
            queryOuter.Child = qInner;

            var btnSearch = MakeActionBtn("搜索", "#0284C7", "#FFFFFF", delegate { runSearchOrId(); });
            btnSearch.Padding = new Thickness(12, 4.5, 12, 4.5);
            rightTools.Children.Add(btnSearch);

            var btnById = MakeActionBtn("链接/ID", "#1E293B", "#E2E8F0", delegate
            {
                string raw = (queryBox.Text ?? "").Trim();
                string id = WorkshopService.ExtractWorkshopId(raw);
                if (string.IsNullOrEmpty(id))
                {
                    try { id = WorkshopService.ExtractWorkshopId(Clipboard.GetText()); }
                    catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Workshop.BuildWorkshopBrowseView", diagEx); }
                }
                if (string.IsNullOrEmpty(id))
                {
                    SetStatus("请在搜索框粘贴 Steam 创意工坊链接或数字 ID（也可先复制链接再点此按钮）。");
                    return;
                }
                queryBox.Text = id;
                TriggerWorkshopDownload(id, "工坊壁纸 #" + id, 0, null);
            });
            btnById.Padding = new Thickness(10, 4.5, 10, 4.5);
            btnById.ToolTip = "直接按 Steam 创意工坊链接或数字 ID 静默下载（留空时自动读取剪贴板）";
            rightTools.Children.Add(btnById);

            rightTools.Children.Add(new Border
            {
                Width = 1,
                Height = 16,
                Background = UiTheme.DividerBrush(GlassMode),
                Margin = new Thickness(4, 0, 10, 0),
                VerticalAlignment = VerticalAlignment.Center
            });

            // Compact clickable account status pill
            var acctPill = new Border
            {
                CornerRadius = new CornerRadius(8),
                Background = UiTheme.ControlBg(GlassMode),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(9, 4.5, 9, 4.5),
                Margin = new Thickness(0, 0, 6, 0),
                Cursor = Cursors.Hand,
                ToolTip = (userReady
                    ? ("Steam 持久登录已就绪：" + cfg.SteamUsername)
                    : (!string.IsNullOrWhiteSpace(cfg.SteamUsername) ? ("待验证：" + cfg.SteamUsername) : "点击登录 Steam 账号"))
                    + "\n下载引擎：" + (steamCmdReady ? "已就绪" : "首次下载自动静默安装")
                    + "\n下载目录：" + downloadRoot
            };
            var acctStack = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            acctStack.Children.Add(new System.Windows.Shapes.Ellipse
            {
                Width = 6.5,
                Height = 6.5,
                Fill = userReady ? UiTheme.BrushHex("#22C55E") : UiTheme.BrushHex("#F59E0B"),
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 6, 0)
            });
            acctStack.Children.Add(new TextBlock
            {
                Text = !string.IsNullOrWhiteSpace(cfg.SteamUsername) ? cfg.SteamUsername : "登录 Steam",
                FontSize = 11.2,
                FontWeight = FontWeights.SemiBold,
                Foreground = UiTheme.FgPrimary(GlassMode),
                MaxWidth = 110,
                TextTrimming = TextTrimming.CharacterEllipsis
            });
            acctPill.Child = acctStack;
            acctPill.MouseLeftButtonDown += delegate { OpenWorkshopSettingsDialog(false); };
            rightTools.Children.Add(acctPill);

            var openDirBtn = MakeActionBtn("📂", "#1E293B", "#E2E8F0", delegate
            {
                try { Directory.CreateDirectory(downloadRoot); Win32Desktop.OpenPath(downloadRoot); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Workshop.BuildWorkshopBrowseView", diagEx); }
            });
            openDirBtn.Padding = new Thickness(8, 4.5, 8, 4.5);
            openDirBtn.ToolTip = "打开下载保存目录：" + downloadRoot;
            rightTools.Children.Add(openDirBtn);

            var changeDirBtn = MakeActionBtn("更改目录", "#1E293B", "#E2E8F0", PickWorkshopDownloadDir);
            changeDirBtn.Padding = new Thickness(9, 4.5, 9, 4.5);
            changeDirBtn.ToolTip = "当前下载目录：" + downloadRoot;
            rightTools.Children.Add(changeDirBtn);

            var cfgTopBtn = MakeActionBtn("⚙ 设置", "#1E293B", "#E2E8F0", delegate { OpenWorkshopSettingsDialog(false); });
            cfgTopBtn.Padding = new Thickness(9, 4.5, 9, 4.5);
            cfgTopBtn.Margin = new Thickness(0);
            cfgTopBtn.ToolTip = "Steam 账号、持久令牌与下载引擎设置";
            rightTools.Children.Add(cfgTopBtn);

            barDock.Children.Add(rightTools);
            barDock.Children.Add(queryOuter);
            bar.Child = barDock;
            topStack.Children.Add(bar);

            // 2. Live Download Status & Progress Panel (shown whenever downloading or after a download finishes)
            _wsDlStageTb = null;
            _wsDlProgressBar = null;
            _wsDlPctTb = null;
            if (!string.IsNullOrEmpty(_workshopDownloadingId) || _workshopDlFinished)
            {
                bool active = !string.IsNullOrEmpty(_workshopDownloadingId);
                var dlCard = new Border
                {
                    CornerRadius = new CornerRadius(14),
                    Background = UiTheme.IsDay(GlassMode) ? UiTheme.BrushHex("#EFF6FF") : UiTheme.BrushHex("#0F233B", 220),
                    BorderBrush = active
                        ? (Brush)UiTheme.BrushHex("#38BDF8", 210)
                        : (_workshopDlSuccess ? UiTheme.BrushHex("#10B981", 210) : UiTheme.BrushHex("#F59E0B", 210)),
                    BorderThickness = new Thickness(1.2),
                    Padding = new Thickness(14, 10, 14, 10),
                    Margin = new Thickness(0, 0, 0, 8)
                };
                var dsp = new StackPanel();
                var dHead = new DockPanel { Margin = new Thickness(0, 0, 0, 6) };
                var dBtns = new StackPanel { Orientation = Orientation.Horizontal };
                DockPanel.SetDock(dBtns, Dock.Right);

                if (active)
                {
                    var cancelBtn = MakeActionBtn("✕ 取消下载", "#991B1B", "#FECACA", delegate
                    {
                        if (_workshopDlCts != null) { try { _workshopDlCts.Cancel(); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Workshop.BuildWorkshopBrowseView", diagEx); } }
                    });
                    cancelBtn.Padding = new Thickness(9, 3, 9, 3);
                    cancelBtn.Margin = new Thickness(0);
                    dBtns.Children.Add(cancelBtn);
                }
                else
                {
                    if (_workshopDlSuccess)
                    {
                        string savedId = Path.GetFileName((_workshopDlTargetDir ?? "").TrimEnd('\\'));
                        var localWp = FindLocalByWorkshopId(savedId);
                        if (localWp != null)
                        {
                            var applyBtn = MakeActionBtn("✨ 立即设为当前壁纸", "#059669", "#FFFFFF", async delegate { await SelectWallpaperAsync(localWp); });
                            applyBtn.Padding = new Thickness(10, 3, 10, 3);
                            dBtns.Children.Add(applyBtn);
                        }
                        var openSavedBtn = MakeActionBtn("📂 打开壁纸文件夹", "#1E293B", "#FDE68A", delegate
                        {
                            if (!string.IsNullOrEmpty(_workshopDlTargetDir) && Directory.Exists(_workshopDlTargetDir))
                                Win32Desktop.OpenPath(_workshopDlTargetDir);
                        });
                        openSavedBtn.Padding = new Thickness(10, 3, 10, 3);
                        dBtns.Children.Add(openSavedBtn);
                    }
                    else
                    {
                        var cfgBtn = MakeActionBtn("⚙ 检查登录设置", "#0369A1", "#FFFFFF", delegate { OpenWorkshopSettingsDialog(false); });
                        cfgBtn.Padding = new Thickness(10, 3, 10, 3);
                        dBtns.Children.Add(cfgBtn);
                    }
                    var dismissBtn = MakeActionBtn("✕", "#1E293B", "#CBD5E1", delegate
                    {
                        _workshopDlFinished = false;
                        RenderActiveTab();
                    });
                    dismissBtn.Padding = new Thickness(8, 3, 8, 3);
                    dismissBtn.Margin = new Thickness(0);
                    dBtns.Children.Add(dismissBtn);
                }
                dHead.Children.Add(dBtns);

                var dLeft = new StackPanel();
                string queueSuffix = (active && _workshopDlQueue.Count > 0) ? string.Format("  （排队中 +{0} 张）", _workshopDlQueue.Count) : "";
                dLeft.Children.Add(new TextBlock
                {
                    Text = (active ? "⬇ 正在下载：" : (_workshopDlSuccess ? "✓ 下载完成：" : "⚠ 下载未完成：")) + _workshopDlTitle + queueSuffix,
                    FontSize = 12.5,
                    FontWeight = FontWeights.Bold,
                    Foreground = UiTheme.FgPrimary(GlassMode),
                    TextTrimming = TextTrimming.CharacterEllipsis
                });
                _wsDlStageTb = new TextBlock
                {
                    Text = _workshopDlStage,
                    FontSize = 11.3,
                    Foreground = _workshopDlWaitingMobile ? UiTheme.BrushHex("#F59E0B") : UiTheme.FgSecondary(GlassMode),
                    Margin = new Thickness(0, 2, 0, 0),
                    TextTrimming = TextTrimming.CharacterEllipsis
                };
                dLeft.Children.Add(_wsDlStageTb);
                dHead.Children.Add(dLeft);
                dsp.Children.Add(dHead);

                var progRow = new DockPanel();
                _wsDlPctTb = new TextBlock
                {
                    Text = _workshopDlPercent >= 0 ? (_workshopDlPercent + "%") : (active ? (_workshopDlWaitingMobile ? "等待手机确认" : "进行中") : ""),
                    FontSize = 11,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = UiTheme.FgSecondary(GlassMode),
                    Margin = new Thickness(10, 0, 0, 0),
                    VerticalAlignment = VerticalAlignment.Center
                };
                DockPanel.SetDock(_wsDlPctTb, Dock.Right);
                progRow.Children.Add(_wsDlPctTb);

                _wsDlProgressBar = new ProgressBar
                {
                    Height = 7,
                    Minimum = 0,
                    Maximum = 100,
                    IsIndeterminate = active && _workshopDlPercent < 0,
                    Value = _workshopDlPercent >= 0 ? _workshopDlPercent : 0,
                    Foreground = _workshopDlSuccess ? UiTheme.BrushHex("#10B981") : UiTheme.BrushHex("#0284C7"),
                    Background = UiTheme.BrushHex("#334155", 130),
                    BorderThickness = new Thickness(0)
                };
                progRow.Children.Add(_wsDlProgressBar);
                dsp.Children.Add(progRow);

                if (!string.IsNullOrEmpty(_workshopDlTargetDir))
                {
                    dsp.Children.Add(new TextBlock
                    {
                        Text = "目标路径：" + _workshopDlTargetDir,
                        FontSize = 10.5,
                        Foreground = UiTheme.FgMuted(GlassMode),
                        Margin = new Thickness(0, 4, 0, 0),
                        TextTrimming = TextTrimming.CharacterEllipsis
                    });
                }

                dlCard.Child = dsp;
                topStack.Children.Add(dlCard);
            }

            // 3. Single-Line Compact Filter & Pagination Strip (ZERO 2-row wrapping, unified Lume palette!)
            var filterDock = new DockPanel { Margin = new Thickness(0, 0, 0, 2) };
            var pager = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            DockPanel.SetDock(pager, Dock.Right);
            int curPage = _workshopPage != null ? _workshopPage.CurrentPage : _workshopPageNum;
            int totalPages = _workshopPage != null ? Math.Max(1, _workshopPage.TotalPages) : 1;

            if (_workshopPage != null && _workshopPage.TotalCount > 0)
            {
                pager.Children.Add(new TextBlock
                {
                    Text = WorkshopService.FormatCount(_workshopPage.TotalCount) + " 项",
                    FontSize = 11,
                    Foreground = UiTheme.FgMuted(GlassMode),
                    VerticalAlignment = VerticalAlignment.Center,
                    Margin = new Thickness(0, 0, 10, 0)
                });
            }

            var prevBtn = MakeActionBtn("‹", "#1E293B", "#CBD5E1", async delegate
            {
                if (curPage > 1 && !_workshopLoading) await LoadWorkshopPageAsync(curPage - 1);
            });
            prevBtn.Padding = new Thickness(9, 3.5, 9, 3.5);
            prevBtn.Margin = new Thickness(0, 0, 4, 0);
            prevBtn.IsEnabled = curPage > 1 && !_workshopLoading;
            prevBtn.ToolTip = "上一页";
            pager.Children.Add(prevBtn);

            pager.Children.Add(new TextBlock
            {
                Text = string.Format("{0} / {1}", curPage, totalPages),
                FontSize = 11.2,
                Foreground = UiTheme.FgSecondary(GlassMode),
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(4, 0, 6, 0)
            });

            var nextBtn = MakeActionBtn("›", "#1E293B", "#CBD5E1", async delegate
            {
                if (curPage < totalPages && !_workshopLoading) await LoadWorkshopPageAsync(curPage + 1);
            });
            nextBtn.Padding = new Thickness(9, 3.5, 9, 3.5);
            nextBtn.Margin = new Thickness(0, 0, 4, 0);
            nextBtn.IsEnabled = curPage < totalPages && !_workshopLoading;
            nextBtn.ToolTip = "下一页";
            pager.Children.Add(nextBtn);

            var wsRefBtn = MakeActionBtn("↻", "#1E293B", "#CBD5E1", async delegate { await LoadWorkshopPageAsync(_workshopPageNum); });
            wsRefBtn.Padding = new Thickness(8, 3.5, 8, 3.5);
            wsRefBtn.Margin = new Thickness(0);
            wsRefBtn.ToolTip = "刷新当前页";
            pager.Children.Add(wsRefBtn);
            filterDock.Children.Add(pager);

            var filterRow = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            var sorts = new[]
            {
                Tuple.Create("trend", "本周热门"),
                Tuple.Create("toprated", "历史高分"),
                Tuple.Create("mostrecent", "最新发布"),
                Tuple.Create("totaluniquesubscribers", "最多订阅")
            };
            foreach (var s in sorts)
            {
                string key = s.Item1;
                bool active = _workshopSort == key;
                var sb = MakeActionBtn(s.Item2, active ? "#0284C7" : "#1E293B", active ? "#FFFFFF" : "#CBD5E1", async delegate
                {
                    _workshopSort = key;
                    await LoadWorkshopPageAsync(1);
                });
                sb.Padding = new Thickness(10, 4, 10, 4);
                sb.Margin = new Thickness(0, 0, 5, 0);
                filterRow.Children.Add(sb);
            }

            filterRow.Children.Add(new Border { Width = 1, Height = 16, Background = UiTheme.DividerBrush(GlassMode), Margin = new Thickness(5, 0, 10, 0), VerticalAlignment = VerticalAlignment.Center });

            var typeCombo = new ComboBox
            {
                Width = 96,
                Height = 27,
                FontSize = 11.2,
                Margin = new Thickness(0, 0, 6, 0),
                VerticalAlignment = VerticalAlignment.Center,
                ToolTip = "按壁纸类型筛选"
            };
            var types = new[]
            {
                Tuple.Create("all", "全部类型"),
                Tuple.Create("Scene", "Scene"),
                Tuple.Create("Video", "Video"),
                Tuple.Create("Web", "Web")
            };
            foreach (var t in types)
                typeCombo.Items.Add(new ComboBoxItem { Content = t.Item2, Tag = t.Item1, IsSelected = _workshopType == t.Item1 });
            typeCombo.SelectionChanged += async delegate
            {
                var sel = typeCombo.SelectedItem as ComboBoxItem;
                if (sel != null && sel.Tag is string && (string)sel.Tag != _workshopType)
                {
                    _workshopType = (string)sel.Tag;
                    await LoadWorkshopPageAsync(1);
                }
            };
            filterRow.Children.Add(typeCombo);

            var resCombo = new ComboBox
            {
                Width = 102,
                Height = 27,
                FontSize = 11.2,
                VerticalAlignment = VerticalAlignment.Center,
                ToolTip = "按分辨率筛选"
            };
            var resolutions = new[]
            {
                Tuple.Create("all", "全部分辨率"),
                Tuple.Create("1920 x 1080", "1080P"),
                Tuple.Create("2560 x 1440", "2K"),
                Tuple.Create("3840 x 2160", "4K")
            };
            foreach (var r in resolutions)
                resCombo.Items.Add(new ComboBoxItem { Content = r.Item2, Tag = r.Item1, IsSelected = _workshopRes == r.Item1 });
            resCombo.SelectionChanged += async delegate
            {
                var sel = resCombo.SelectedItem as ComboBoxItem;
                if (sel != null && sel.Tag is string && (string)sel.Tag != _workshopRes)
                {
                    _workshopRes = (string)sel.Tag;
                    await LoadWorkshopPageAsync(1);
                }
            };
            filterRow.Children.Add(resCombo);

            filterDock.Children.Add(filterRow);
            topStack.Children.Add(filterDock);
            Grid.SetRow(topStack, 0);
            root.Children.Add(topStack);

            // Body Content
            UIElement body;
            if (_workshopLoading && (_workshopPage == null || _workshopPage.Items.Count == 0))
            {
                body = new TextBlock
                {
                    Text = "正在连接 Steam 创意工坊加载预览列表…",
                    Foreground = UiTheme.BrushHex("#BAE6FD"),
                    FontSize = 13.5,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center
                };
            }
            else if (_workshopPage != null && !string.IsNullOrEmpty(_workshopPage.Error) && _workshopPage.Items.Count == 0)
            {
                var errCard = new Border
                {
                    CornerRadius = new CornerRadius(16),
                    Background = UiTheme.CardBg(GlassMode),
                    BorderBrush = UiTheme.JadeCardRim(GlassMode),
                    BorderThickness = new Thickness(1.2),
                    Padding = new Thickness(20, 16, 20, 16),
                    MaxWidth = 680,
                    HorizontalAlignment = HorizontalAlignment.Left,
                    VerticalAlignment = VerticalAlignment.Top
                };
                var esp = new StackPanel();
                esp.Children.Add(new TextBlock { Text = "⚠ 无法加载创意工坊预览", FontSize = 15, FontWeight = FontWeights.Bold, Foreground = Brushes.White });
                esp.Children.Add(new TextBlock
                {
                    Text = _workshopPage.Error,
                    FontSize = 12,
                    Foreground = UiTheme.BrushHex("#FDE68A"),
                    TextWrapping = TextWrapping.Wrap,
                    Margin = new Thickness(0, 8, 0, 12)
                });
                var eb = new StackPanel { Orientation = Orientation.Horizontal };
                eb.Children.Add(MakeActionBtn("↻ 重新加载", "#0284C7", "#FFFFFF", async delegate { await LoadWorkshopPageAsync(_workshopPageNum); }));
                eb.Children.Add(MakeActionBtn("🌐 浏览器打开工坊", "#1E293B", "#BAE6FD", delegate
                {
                    try
                    {
                        Process.Start(new ProcessStartInfo("https://steamcommunity.com/app/431960/workshop/") { UseShellExecute = true });
                    }
                    catch (Exception diagEx)
                    {
                        DiagLog.Swallow("MainWindow.Workshop.OpenBrowser", diagEx);
                    }
                }));
                esp.Children.Add(eb);
                errCard.Child = esp;
                body = errCard;
            }
            else if (_workshopPage == null || _workshopPage.Items.Count == 0)
            {
                body = new TextBlock
                {
                    Text = "当前筛选条件下没有找到工坊壁纸，可尝试更换关键词或清除筛选。",
                    Foreground = UiTheme.FgSecondary(GlassMode),
                    FontSize = 13,
                    Margin = new Thickness(6, 16, 0, 0)
                };
            }
            else
            {
                var cardGrid = new System.Windows.Controls.Primitives.UniformGrid
                {
                    Columns = 4,
                    VerticalAlignment = VerticalAlignment.Top,
                    Margin = new Thickness(-6, 2, -6, 12)
                };
                foreach (var item in _workshopPage.Items)
                    cardGrid.Children.Add(BuildWorkshopCard(item));
                var sv = new ScrollViewer
                {
                    HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                    VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                    Content = cardGrid
                };
                sv.SizeChanged += delegate
                {
                    double w = sv.ViewportWidth > 0 ? sv.ViewportWidth : sv.ActualWidth;
                    if (w > 120) cardGrid.Columns = Math.Max(2, (int)Math.Floor((w + 12) / 242));
                };
                body = sv;
            }

            Grid.SetRow(body, 1);
            root.Children.Add(body);
            return root;
        }

        private UIElement BuildWorkshopCard(WorkshopItem item)
        {
            var localMatch = FindLocalByWorkshopId(item.Id);
            bool downloaded = localMatch != null;
            bool downloading = string.Equals(_workshopDownloadingId, item.Id, StringComparison.OrdinalIgnoreCase);
            bool queued = _workshopDlQueue.Any(q => string.Equals(q.Item1, item.Id, StringComparison.OrdinalIgnoreCase));

            var card = new Border
            {
                CornerRadius = new CornerRadius(14),
                Background = UiTheme.CardBg(GlassMode),
                BorderBrush = downloaded ? (Brush)UiTheme.BrushHex("#10B981", 210) : UiTheme.JadeCardRim(GlassMode),
                BorderThickness = new Thickness(1.0),
                Padding = new Thickness(8),
                Margin = new Thickness(6)
            };

            var csp = new StackPanel();

            var coverHost = new Grid { Height = 118, ClipToBounds = true, Margin = new Thickness(0, 0, 0, 6), Cursor = Cursors.Hand };
            coverHost.ToolTip = "点击查看大图预览与详细简介";
            coverHost.MouseLeftButtonUp += delegate { OpenWorkshopPreviewDialog(item); };

            var coverClip = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = UiTheme.BrushHex("#0F172A", 145),
                ClipToBounds = true
            };
            var coverImg = new Image { Stretch = Stretch.UniformToFill };
            RenderOptions.SetBitmapScalingMode(coverImg, BitmapScalingMode.Fant);
            string thumbUrl = !string.IsNullOrEmpty(item.ThumbnailUrl) ? item.ThumbnailUrl : item.PreviewUrl;
            BitmapSource cached = WorkshopService.TryGetCachedRemoteImage(thumbUrl);
            if (cached != null)
            {
                coverImg.Source = cached;
            }
            else if (!string.IsNullOrEmpty(thumbUrl))
            {
                WorkshopService.LoadRemoteImageAsync(thumbUrl, 320).ContinueWith(delegate(Task<BitmapSource> t)
                {
                    if (t.Status == TaskStatus.RanToCompletion && t.Result != null)
                        Dispatcher.BeginInvoke(System.Windows.Threading.DispatcherPriority.Background, new Action(delegate { coverImg.Source = t.Result; }));
                });
            }
            coverClip.Child = coverImg;
            coverHost.Children.Add(coverClip);

            string typeRaw = (item.WallpaperType ?? "scene").ToLowerInvariant();
            string typeText = typeRaw == "scene" ? "SCENE" : (typeRaw == "video" ? "VIDEO" : (typeRaw == "web" ? "WEB" : typeRaw.ToUpperInvariant()));
            coverHost.Children.Add(new Border
            {
                CornerRadius = new CornerRadius(6),
                Background = UiTheme.BrushHex("#111319", 195),
                Padding = new Thickness(6, 1.5, 6, 1.5),
                HorizontalAlignment = HorizontalAlignment.Left,
                VerticalAlignment = VerticalAlignment.Top,
                Margin = new Thickness(6, 6, 0, 0),
                Tag = "KeepOverWallpaper",
                Child = new TextBlock { Text = typeText, FontSize = 9.5, FontWeight = FontWeights.SemiBold, Foreground = Brushes.White }
            });

            string rightBadgeText = downloaded ? "✓ 已在库中" : WorkshopService.FormatBytes(item.FileSizeBytes);
            if (!string.IsNullOrEmpty(rightBadgeText))
            {
                coverHost.Children.Add(new Border
                {
                    CornerRadius = new CornerRadius(5),
                    Background = downloaded ? UiTheme.BrushHex("#059669", 230) : UiTheme.BrushHex("#0F172A", 205),
                    Padding = new Thickness(6, 1, 6, 1),
                    HorizontalAlignment = HorizontalAlignment.Right,
                    VerticalAlignment = VerticalAlignment.Top,
                    Margin = new Thickness(0, 6, 6, 0),
                    Tag = "KeepOverWallpaper",
                    Child = new TextBlock { Text = rightBadgeText, FontSize = 9.5, FontWeight = FontWeights.SemiBold, Foreground = Brushes.White }
                });
            }
            csp.Children.Add(coverHost);

            csp.Children.Add(new TextBlock
            {
                Text = item.Title,
                FontSize = 11.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = Brushes.White,
                TextTrimming = TextTrimming.CharacterEllipsis,
                Height = 18,
                Margin = new Thickness(2, 0, 2, 2),
                ToolTip = item.Title
            });

            var metaParts = new List<string>();
            if (item.Subscriptions > 0) metaParts.Add(WorkshopService.FormatCount(item.Subscriptions) + " 订阅");
            if (!string.IsNullOrEmpty(item.Resolution)) metaParts.Add(item.Resolution);
            if (downloaded && item.FileSizeBytes > 0) metaParts.Add(WorkshopService.FormatBytes(item.FileSizeBytes));
            csp.Children.Add(new TextBlock
            {
                Text = metaParts.Count > 0 ? string.Join(" · ", metaParts) : ("ID " + item.Id),
                FontSize = 10,
                Foreground = UiTheme.FgMuted(GlassMode),
                TextTrimming = TextTrimming.CharacterEllipsis,
                Height = 15,
                Margin = new Thickness(2, 0, 2, 6)
            });

            var btnRow = new DockPanel();
            var webBtn = MakeActionBtn("🔗", "#1E293B", "#CBD5E1", delegate
            {
                try { Process.Start(item.WebUrl); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Workshop.BuildWorkshopCard", diagEx); }
            });
            webBtn.Padding = new Thickness(7, 4, 7, 4);
            webBtn.Margin = new Thickness(0);
            webBtn.ToolTip = "在浏览器打开 Steam 创意工坊原页";
            DockPanel.SetDock(webBtn, Dock.Right);
            btnRow.Children.Add(webBtn);

            var previewBtn = MakeActionBtn("👁", "#1E293B", "#BAE6FD", delegate { OpenWorkshopPreviewDialog(item); });
            previewBtn.Padding = new Thickness(7, 4, 7, 4);
            previewBtn.Margin = new Thickness(0, 0, 4, 0);
            previewBtn.ToolTip = "大图预览与详情";
            DockPanel.SetDock(previewBtn, Dock.Right);
            btnRow.Children.Add(previewBtn);

            Button mainBtn;
            if (downloaded)
            {
                mainBtn = MakeActionBtn("✨ 立即应用", "#059669", "#FFFFFF", async delegate
                {
                    await SelectWallpaperAsync(localMatch);
                });
            }
            else if (downloading)
            {
                mainBtn = MakeActionBtn("⏳ 下载中…", "#475569", "#E2E8F0", delegate { });
                mainBtn.IsEnabled = false;
            }
            else if (queued)
            {
                mainBtn = MakeActionBtn("🕒 排队中", "#334155", "#FDE68A", delegate { });
                mainBtn.IsEnabled = false;
            }
            else
            {
                mainBtn = MakeActionBtn("⬇ 下载", "#0284C7", "#FFFFFF", delegate
                {
                    TriggerWorkshopDownload(item.Id, item.Title, item.FileSizeBytes, null);
                });
            }
            mainBtn.Padding = new Thickness(10, 4, 10, 4);
            mainBtn.Margin = new Thickness(0, 0, 4, 0);
            btnRow.Children.Add(mainBtn);

            csp.Children.Add(btnRow);
            card.Child = csp;
            if (UiTheme.IsDay(GlassMode)) HarmonizeDayModeTree(card);
            return card;
        }

    }
}
