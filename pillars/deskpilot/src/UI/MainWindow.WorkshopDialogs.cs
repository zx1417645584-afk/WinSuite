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
        private void OpenWorkshopPreviewDialog(WorkshopItem item)
        {
            if (item == null) return;
            var localMatch = FindLocalByWorkshopId(item.Id);
            bool downloaded = localMatch != null;
            string mode = GlassMode;

            var dlg = new Window
            {
                Title = "创意工坊预览 · " + item.Title,
                Owner = IsVisible ? this : null,
                WindowStartupLocation = WindowStartupLocation.CenterOwner,
                ShowInTaskbar = false,
                ResizeMode = ResizeMode.NoResize,
                WindowStyle = WindowStyle.None,
                AllowsTransparency = true,
                Width = Math.Min(780, SystemParameters.WorkArea.Width - 32),
                Height = Math.Min(620, SystemParameters.WorkArea.Height - 32),
                Background = Brushes.Transparent,
                FontFamily = FontFamily,
                UseLayoutRounding = true
            };
            UiTheme.ApplyGlassControlStyles(dlg, mode);
            dlg.PreviewKeyDown += delegate(object s, KeyEventArgs e) { if (e.Key == Key.Escape) dlg.Close(); };

            var shell = new DockPanel();
            var outer = new Border
            {
                CornerRadius = new CornerRadius(18),
                BorderThickness = new Thickness(1.2),
                BorderBrush = UiTheme.JadeCardRim(mode),
                Background = UiTheme.IsDay(mode) ? UiTheme.BrushHex("#F2F7FC") : UiTheme.BrushHex("#101C2D"),
                Padding = new Thickness(20, 16, 20, 16),
                Child = shell
            };
            dlg.Content = outer;

            var head = new DockPanel { Margin = new Thickness(0, 0, 0, 12) };
            head.MouseLeftButtonDown += delegate { if (Mouse.LeftButton == MouseButtonState.Pressed) dlg.DragMove(); };
            var closeBtn = MakeActionBtn("✕", "#1E293B", "#E2E8F0", delegate { dlg.Close(); });
            closeBtn.Margin = new Thickness(8, 0, 0, 0);
            DockPanel.SetDock(closeBtn, Dock.Right);
            head.Children.Add(closeBtn);
            head.Children.Add(new TextBlock
            {
                Text = item.Title,
                FontSize = 16,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(mode),
                TextTrimming = TextTrimming.CharacterEllipsis,
                VerticalAlignment = VerticalAlignment.Center
            });
            DockPanel.SetDock(head, Dock.Top);
            shell.Children.Add(head);

            var foot = new DockPanel { Margin = new Thickness(0, 12, 0, 0) };
            var rightBtns = new StackPanel { Orientation = Orientation.Horizontal };
            DockPanel.SetDock(rightBtns, Dock.Right);
            rightBtns.Children.Add(MakeActionBtn("🌐 浏览器打开原页", "#1E293B", "#BAE6FD", delegate
            {
                try { Process.Start(item.WebUrl); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.WorkshopDialogs.OpenWorkshopPreviewDialog", diagEx); }
            }));
            if (downloaded)
            {
                rightBtns.Children.Add(MakeActionBtn("🗑 删除本地", "#991B1B", "#FECACA", async delegate
                {
                    dlg.Close();
                    await ConfirmAndDeleteWallpapersAsync(new[] { localMatch });
                }));
                rightBtns.Children.Add(MakeActionBtn("✨ 立即设为当前壁纸", "#059669", "#FFFFFF", async delegate
                {
                    dlg.Close();
                    await SelectWallpaperAsync(localMatch);
                }));
            }
            else
            {
                rightBtns.Children.Add(MakeActionBtn("⬇ 后台静默下载", "#0284C7", "#FFFFFF", delegate
                {
                    dlg.Close();
                    TriggerWorkshopDownload(item.Id, item.Title, item.FileSizeBytes, null);
                }));
            }
            foot.Children.Add(rightBtns);
            foot.Children.Add(new TextBlock
            {
                Text = string.Format("工坊 ID: {0}  ·  大小: {1}  ·  订阅: {2}  ·  收藏: {3}",
                    item.Id,
                    string.IsNullOrEmpty(WorkshopService.FormatBytes(item.FileSizeBytes)) ? "未知" : WorkshopService.FormatBytes(item.FileSizeBytes),
                    WorkshopService.FormatCount(item.Subscriptions),
                    WorkshopService.FormatCount(item.Favorited)),
                FontSize = 11.5,
                Foreground = UiTheme.FgMuted(mode),
                VerticalAlignment = VerticalAlignment.Center
            });
            DockPanel.SetDock(foot, Dock.Bottom);
            shell.Children.Add(foot);

            var bodySp = new StackPanel();
            var previewBorder = new Border
            {
                Height = 340,
                CornerRadius = new CornerRadius(12),
                Background = UiTheme.BrushHex("#0B1324"),
                ClipToBounds = true,
                Margin = new Thickness(0, 0, 0, 10)
            };
            var previewHost = new Grid { Cursor = Cursors.Hand };
            var bigImg = new Image { Stretch = Stretch.Uniform };
            RenderOptions.SetBitmapScalingMode(bigImg, BitmapScalingMode.HighQuality);
            string fullUrl = !string.IsNullOrEmpty(item.PreviewUrl) ? item.PreviewUrl : item.ThumbnailUrl;
            BitmapSource cachedThumb = WorkshopService.TryGetCachedRemoteImage(item.ThumbnailUrl);
            if (cachedThumb != null) bigImg.Source = cachedThumb;
            previewHost.Children.Add(bigImg);

            var previewBadgeText = new TextBlock
            {
                Text = "⏳ 正在加载高清/动态预览…",
                FontSize = 10.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = Brushes.White
            };
            var previewBadge = new Border
            {
                CornerRadius = new CornerRadius(7),
                Background = UiTheme.BrushHex("#0F172A", 205),
                Padding = new Thickness(9, 3, 9, 3),
                HorizontalAlignment = HorizontalAlignment.Left,
                VerticalAlignment = VerticalAlignment.Bottom,
                Margin = new Thickness(10),
                Tag = "KeepOverWallpaper",
                Child = previewBadgeText
            };
            previewHost.Children.Add(previewBadge);
            previewBorder.Child = previewHost;
            bodySp.Children.Add(previewBorder);

            var previewCts = new CancellationTokenSource();
            var previewToken = previewCts.Token;
            bool dlgClosed = false;
            DispatcherTimer animTimer = null;
            List<WorkshopPreviewFrame> animFrames = null;
            int frameIdx = 0;
            bool animPaused = false;

            previewHost.MouseLeftButtonUp += delegate
            {
                if (animTimer == null || animFrames == null || animFrames.Count <= 1) return;
                animPaused = !animPaused;
                if (animPaused)
                {
                    animTimer.Stop();
                    previewBadgeText.Text = string.Format("⏸ 已暂停动图（{0}/{1} 帧 · 点击继续）", frameIdx + 1, animFrames.Count);
                }
                else
                {
                    animTimer.Start();
                    previewBadgeText.Text = string.Format("🎬 实时动图预览 · {0} 帧（点击可暂停）", animFrames.Count);
                }
            };

            if (!string.IsNullOrEmpty(fullUrl))
            {
                WorkshopService.LoadPreviewMediaAsync(fullUrl, previewToken).ContinueWith(delegate(Task<WorkshopPreviewMedia> t)
                {
                    if (previewToken.IsCancellationRequested || t.Status != TaskStatus.RanToCompletion || t.Result == null || t.Result.Frames.Count == 0)
                    {
                        if (t.Status == TaskStatus.RanToCompletion && t.Result != null)
                        {
                            try { t.Result.Frames.Clear(); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.WorkshopDialogs.OpenWorkshopPreviewDialog", diagEx); }
                        }
                        if (!previewToken.IsCancellationRequested)
                        {
                            dlg.Dispatcher.BeginInvoke(new Action(delegate
                            {
                                if (!dlgClosed)
                                    previewBadgeText.Text = "🖼 已显示封面缩略图";
                            }));
                        }
                        return;
                    }
                    var media = t.Result;
                    dlg.Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (dlgClosed || previewToken.IsCancellationRequested) { media.Frames.Clear(); return; }
                        animFrames = media.Frames;
                        frameIdx = 0;
                        bigImg.Source = animFrames[0].Image;

                        if (media.IsAnimated && animFrames.Count > 1)
                        {
                            previewBadgeText.Text = string.Format("🎬 实时动图预览 · {0} 帧（点击可暂停）", animFrames.Count);
                            animTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(animFrames[0].DelayMs) };
                            animTimer.Tick += delegate
                            {
                                if (dlgClosed || animFrames == null || animFrames.Count <= 1 || animPaused) return;
                                frameIdx = (frameIdx + 1) % animFrames.Count;
                                var fr = animFrames[frameIdx];
                                bigImg.Source = fr.Image;
                                animTimer.Interval = TimeSpan.FromMilliseconds(fr.DelayMs);
                            };
                            animTimer.Start();
                        }
                        else
                        {
                            previewBadgeText.Text = string.Format("🖼 高清静态封面 {0}×{1}（作者未上传动图）", media.PixelWidth, media.PixelHeight);
                        }
                    }));
                });
            }

            // Smooth 165ms fade + micro-zoom opening animation
            var scaleTf = new ScaleTransform(0.95, 0.95);
            outer.RenderTransformOrigin = new Point(0.5, 0.5);
            outer.RenderTransform = scaleTf;
            outer.Opacity = 0;
            dlg.Loaded += delegate
            {
                var ease = new CubicEase { EasingMode = EasingMode.EaseOut };
                var dur = new Duration(TimeSpan.FromMilliseconds(165));
                outer.BeginAnimation(UIElement.OpacityProperty, new DoubleAnimation(0, 1, dur) { EasingFunction = ease });
                scaleTf.BeginAnimation(ScaleTransform.ScaleXProperty, new DoubleAnimation(0.95, 1.0, dur) { EasingFunction = ease });
                scaleTf.BeginAnimation(ScaleTransform.ScaleYProperty, new DoubleAnimation(0.95, 1.0, dur) { EasingFunction = ease });
            };

            // Zero-retention cleanup: release all animated GIF frames immediately on close (0 ms retention!)
            dlg.Closed += delegate
            {
                dlgClosed = true;
                try { previewCts.Cancel(); previewCts.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.WorkshopDialogs.OpenWorkshopPreviewDialog", diagEx); }
                if (animTimer != null) { animTimer.Stop(); animTimer = null; }
                bigImg.Source = null;
                if (animFrames != null) { animFrames.Clear(); animFrames = null; }
            };

            if (item.Tags != null && item.Tags.Count > 0)
            {
                var tagWrap = new WrapPanel { Margin = new Thickness(0, 0, 0, 8) };
                foreach (string tag in item.Tags.Take(10))
                {
                    tagWrap.Children.Add(new Border
                    {
                        CornerRadius = new CornerRadius(6),
                        Background = UiTheme.IsDay(mode) ? UiTheme.BrushHex("#DBEAFE") : UiTheme.BrushHex("#1E293B"),
                        Padding = new Thickness(8, 3, 8, 3),
                        Margin = new Thickness(0, 0, 6, 4),
                        Child = new TextBlock { Text = tag, FontSize = 10.5, Foreground = UiTheme.FgSecondary(mode) }
                    });
                }
                bodySp.Children.Add(tagWrap);
            }

            if (!string.IsNullOrWhiteSpace(item.ShortDescription))
            {
                bodySp.Children.Add(new TextBlock
                {
                    Text = item.ShortDescription,
                    FontSize = 12,
                    Foreground = UiTheme.FgSecondary(mode),
                    TextWrapping = TextWrapping.Wrap,
                    LineHeight = 19
                });
            }

            shell.Children.Add(new ScrollViewer { VerticalScrollBarVisibility = ScrollBarVisibility.Auto, Content = bodySp });
            if (UiTheme.IsDay(mode)) HarmonizeDayModeTree(outer);
            dlg.ShowDialog();
        }

        private string PromptSteamGuardCode(string wallpaperTitle)
        {
            string mode = GlassMode;
            string entered = null;
            var dlg = new Window
            {
                Title = "Steam 令牌验证",
                Owner = IsVisible ? this : null,
                WindowStartupLocation = WindowStartupLocation.CenterOwner,
                ShowInTaskbar = false,
                ResizeMode = ResizeMode.NoResize,
                WindowStyle = WindowStyle.None,
                AllowsTransparency = true,
                Width = 440,
                Height = 230,
                Background = Brushes.Transparent,
                FontFamily = FontFamily,
                UseLayoutRounding = true
            };
            UiTheme.ApplyGlassControlStyles(dlg, mode);
            dlg.PreviewKeyDown += delegate(object s, KeyEventArgs e) { if (e.Key == Key.Escape) dlg.Close(); };

            var sp = new StackPanel();
            var outer = new Border
            {
                CornerRadius = new CornerRadius(18),
                BorderThickness = new Thickness(1.2),
                BorderBrush = UiTheme.JadeCardRim(mode),
                Background = UiTheme.IsDay(mode) ? UiTheme.BrushHex("#F2F7FC") : UiTheme.BrushHex("#101C2D"),
                Padding = new Thickness(22, 18, 22, 18),
                Child = sp
            };
            dlg.Content = outer;

            sp.Children.Add(new TextBlock
            {
                Text = "📧 输入 Steam 动态验证码",
                FontSize = 16,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(mode),
                Margin = new Thickness(0, 0, 0, 8)
            });
            sp.Children.Add(new TextBlock
            {
                Text = "Steam 刚刚向你的绑定邮箱（或手机令牌）发送了 5 位动态验证码。请查收后输入以完成「" + wallpaperTitle + "」，本机验证一次后后续下载将自动免验证：",
                FontSize = 11.5,
                Foreground = UiTheme.FgSecondary(mode),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 0, 0, 12)
            });

            var codeBox = new TextBox
            {
                Height = 36,
                FontSize = 16,
                FontWeight = FontWeights.Bold,
                Padding = new Thickness(12, 6, 12, 6),
                CharacterCasing = CharacterCasing.Upper,
                MaxLength = 10,
                Margin = new Thickness(0, 0, 0, 14)
            };
            Action commit = delegate
            {
                string val = (codeBox.Text ?? "").Trim();
                if (string.IsNullOrEmpty(val)) return;
                entered = val;
                dlg.DialogResult = true;
                dlg.Close();
            };
            codeBox.KeyDown += delegate(object s, KeyEventArgs e) { if (e.Key == Key.Enter) commit(); };
            sp.Children.Add(codeBox);

            var row = new StackPanel { Orientation = Orientation.Horizontal, HorizontalAlignment = HorizontalAlignment.Right };
            row.Children.Add(MakeActionBtn("取消", "#1E293B", "#CBD5E1", delegate { dlg.Close(); }));
            var okBtn = MakeActionBtn("✓ 确认并继续下载", "#0284C7", "#FFFFFF", commit);
            okBtn.Margin = new Thickness(0);
            row.Children.Add(okBtn);
            sp.Children.Add(row);

            if (UiTheme.IsDay(mode)) HarmonizeDayModeTree(outer);
            dlg.Loaded += delegate { codeBox.Focus(); };
            dlg.ShowDialog();
            return entered;
        }

        private bool OpenWorkshopSettingsDialog(bool focusPassword)
        {
            var cfg = GetWorkshopConfig();
            string mode = GlassMode;
            CancellationTokenSource verifyCts = null;
            bool busy = false;

            var dlg = new Window
            {
                Title = "创意工坊账号与下载设置",
                Owner = IsVisible ? this : null,
                WindowStartupLocation = WindowStartupLocation.CenterOwner,
                ShowInTaskbar = false,
                ResizeMode = ResizeMode.NoResize,
                WindowStyle = WindowStyle.None,
                AllowsTransparency = true,
                Width = Math.Min(650, SystemParameters.WorkArea.Width - 32),
                Height = 560,
                Background = Brushes.Transparent,
                FontFamily = FontFamily,
                UseLayoutRounding = true
            };
            UiTheme.ApplyGlassControlStyles(dlg, mode);
            dlg.Closing += delegate
            {
                if (verifyCts != null) { try { verifyCts.Cancel(); verifyCts.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.WorkshopDialogs.OpenWorkshopSettingsDialog", diagEx); } }
            };
            dlg.PreviewKeyDown += delegate(object s, KeyEventArgs e) { if (e.Key == Key.Escape && !busy) dlg.Close(); };

            var shell = new DockPanel();
            var outer = new Border
            {
                CornerRadius = new CornerRadius(18),
                BorderThickness = new Thickness(1.2),
                BorderBrush = UiTheme.JadeCardRim(mode),
                Background = UiTheme.IsDay(mode) ? UiTheme.BrushHex("#F2F7FC") : UiTheme.BrushHex("#101C2D"),
                Padding = new Thickness(22, 18, 22, 18),
                Child = shell
            };
            dlg.Content = outer;

            var head = new DockPanel { Margin = new Thickness(0, 0, 0, 12) };
            head.MouseLeftButtonDown += delegate { if (Mouse.LeftButton == MouseButtonState.Pressed) dlg.DragMove(); };
            var closeBtn = MakeActionBtn("✕", "#1E293B", "#E2E8F0", delegate { dlg.Close(); });
            closeBtn.Margin = new Thickness(0);
            DockPanel.SetDock(closeBtn, Dock.Right);
            head.Children.Add(closeBtn);
            head.Children.Add(new TextBlock
            {
                Text = "⚙ Steam 账号登录与下载目录设置（全程界面化无黑框）",
                FontSize = 15.5,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(mode),
                VerticalAlignment = VerticalAlignment.Center
            });
            DockPanel.SetDock(head, Dock.Top);
            shell.Children.Add(head);

            var statusBanner = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = UiTheme.IsDay(mode) ? UiTheme.BrushHex("#E0F2FE") : UiTheme.BrushHex("#0F233B"),
                Padding = new Thickness(12, 8, 12, 8),
                Margin = new Thickness(0, 0, 0, 12)
            };
            var statusSp = new StackPanel();
            var statusText = new TextBlock
            {
                Text = (cfg.LoginVerified || WorkshopService.HasCachedSteamToken(cfg))
                    ? ("✓ 当前账号「" + cfg.SteamUsername + "」已持久化登录（独立沙盒隔离，与本机 Steam 客户端互不影响/不抢用），后续下载自动复用会话并启用 HTTP/2 多源加速。")
                    : "DeskPilot 使用独立隔离的 Valve 官方 SteamCMD 沙盒，不读取也不修改宿主主机 Steam 客户端账号；首次登录后自动持久化登录态，密码由 Windows DPAPI 本机加密保护。",
                FontSize = 11.3,
                Foreground = UiTheme.FgSecondary(mode),
                TextWrapping = TextWrapping.Wrap
            };
            var verifyProgress = new ProgressBar
            {
                Height = 5,
                Minimum = 0,
                Maximum = 100,
                Visibility = Visibility.Collapsed,
                Margin = new Thickness(0, 6, 0, 0),
                Foreground = UiTheme.BrushHex("#0284C7"),
                Background = UiTheme.BrushHex("#334155", 130),
                BorderThickness = new Thickness(0)
            };
            statusSp.Children.Add(statusText);
            statusSp.Children.Add(verifyProgress);
            statusBanner.Child = statusSp;

            var body = new StackPanel();
            body.Children.Add(statusBanner);

            // 1. Steam Username & Password side-by-side
            var credGrid = new Grid { Margin = new Thickness(0, 0, 0, 6) };
            credGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            credGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(12) });
            credGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            var userCol = new StackPanel();
            userCol.Children.Add(new TextBlock { Text = "1. Steam 用户名（需已拥有 Wallpaper Engine）", FontSize = 12, FontWeight = FontWeights.SemiBold, Foreground = UiTheme.FgPrimary(mode), Margin = new Thickness(0, 0, 0, 5) });
            var userBox = new TextBox { Text = cfg.SteamUsername ?? "", Height = 32, Padding = new Thickness(10, 5, 10, 5), FontSize = 12.5 };
            userCol.Children.Add(userBox);
            Grid.SetColumn(userCol, 0);
            credGrid.Children.Add(userCol);

            var passCol = new StackPanel();
            passCol.Children.Add(new TextBlock { Text = "2. Steam 密码（界面加密输入，不弹黑框）", FontSize = 12, FontWeight = FontWeights.SemiBold, Foreground = UiTheme.FgPrimary(mode), Margin = new Thickness(0, 0, 0, 5) });
            var passBox = new PasswordBox
            {
                Height = 32,
                Padding = new Thickness(10, 5, 10, 5),
                FontSize = 12.5,
                Background = UiTheme.IsDay(mode) ? Brushes.White : UiTheme.BrushHex("#162338"),
                Foreground = UiTheme.FgPrimary(mode),
                BorderBrush = UiTheme.JadeCardRim(mode),
                BorderThickness = new Thickness(1)
            };
            string savedPlain = WorkshopService.UnprotectSecret(cfg.EncryptedPassword);
            if (!string.IsNullOrEmpty(savedPlain)) passBox.Password = savedPlain;
            passCol.Children.Add(passBox);
            Grid.SetColumn(passCol, 2);
            credGrid.Children.Add(passCol);
            body.Children.Add(credGrid);

            var rememberCb = new CheckBox
            {
                Content = "在本机加密记住密码（Windows DPAPI），避免登录态过期后重复输入",
                IsChecked = cfg.RememberPassword,
                Foreground = UiTheme.FgSecondary(mode),
                FontSize = 11.5,
                Margin = new Thickness(0, 2, 0, 12)
            };
            body.Children.Add(rememberCb);

            // 3. Download Directory
            body.Children.Add(new TextBlock { Text = "3. 壁纸下载保存目录（可自由选择，下载后自动入库并直接显示在该目录下）", FontSize = 12, FontWeight = FontWeights.SemiBold, Foreground = UiTheme.FgPrimary(mode), Margin = new Thickness(0, 0, 0, 5) });
            var dirDock = new DockPanel { Margin = new Thickness(0, 0, 0, 12) };
            var dirBox = new TextBox { Text = WorkshopService.GetDownloadRootDir(cfg), Height = 32, Padding = new Thickness(10, 5, 10, 5), FontSize = 12, Margin = new Thickness(0, 0, 8, 0) };
            var dirBtnGroup = new StackPanel { Orientation = Orientation.Horizontal };
            DockPanel.SetDock(dirBtnGroup, Dock.Right);
            dirBtnGroup.Children.Add(MakeActionBtn("📂 选择目录", "#1E293B", "#FDE68A", delegate
            {
                var fd = new Microsoft.Win32.OpenFolderDialog { Title = "选择工坊壁纸下载保存目录" };
                if (Directory.Exists(dirBox.Text)) fd.InitialDirectory = dirBox.Text;
                if (fd.ShowDialog() == true && !string.IsNullOrWhiteSpace(fd.FolderName))
                    dirBox.Text = fd.FolderName;
            }));
            var openDirInDlg = MakeActionBtn("↗ 打开", "#1E293B", "#BAE6FD", delegate
            {
                try { Directory.CreateDirectory(dirBox.Text); Win32Desktop.OpenPath(dirBox.Text); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.WorkshopDialogs.OpenWorkshopSettingsDialog", diagEx); }
            });
            openDirInDlg.Margin = new Thickness(0);
            dirBtnGroup.Children.Add(openDirInDlg);
            dirDock.Children.Add(dirBtnGroup);
            dirDock.Children.Add(dirBox);
            body.Children.Add(dirDock);

            // 4. SteamCMD engine (silent background installer)
            body.Children.Add(new TextBlock { Text = "4. 后台下载引擎（Valve 官方 SteamCMD，静默运行）", FontSize = 12, FontWeight = FontWeights.SemiBold, Foreground = UiTheme.FgPrimary(mode), Margin = new Thickness(0, 0, 0, 5) });
            var cmdDock = new DockPanel { Margin = new Thickness(0, 0, 0, 6) };
            var cmdBox = new TextBox { Text = WorkshopService.ResolveSteamCmdPath(cfg) ?? "", Height = 30, Padding = new Thickness(10, 4, 10, 4), FontSize = 11.5, Margin = new Thickness(0, 0, 8, 0) };
            var cmdBtns = new StackPanel { Orientation = Orientation.Horizontal };
            DockPanel.SetDock(cmdBtns, Dock.Right);
            Button installBtn = null;
            installBtn = MakeActionBtn("⬇ 后台一键安装/初始化", "#059669", "#FFFFFF", async delegate
            {
                if (busy) return;
                busy = true;
                installBtn.IsEnabled = false;
                verifyProgress.Visibility = Visibility.Visible;
                verifyProgress.IsIndeterminate = true;
                verifyCts = new CancellationTokenSource();
                try
                {
                    string exe = await WorkshopService.InstallOfficialSteamCmdAsync(delegate(WorkshopProgress p)
                    {
                        dlg.Dispatcher.BeginInvoke(new Action(delegate
                        {
                            statusText.Text = p.Stage;
                            if (p.Percent >= 0) { verifyProgress.IsIndeterminate = false; verifyProgress.Value = p.Percent; }
                            else verifyProgress.IsIndeterminate = true;
                        }));
                    }, verifyCts.Token);
                    cmdBox.Text = exe;
                    statusText.Text = "✓ 官方下载引擎已在后台安装并初始化完成！";
                }
                catch (Exception ex)
                {
                    statusText.Text = "安装失败：" + ex.Message;
                }
                finally
                {
                    busy = false;
                    installBtn.IsEnabled = true;
                    verifyProgress.Visibility = Visibility.Collapsed;
                }
            });
            cmdBtns.Children.Add(installBtn);
            var pickCmdBtn = MakeActionBtn("📂 选择", "#1E293B", "#BAE6FD", delegate
            {
                var picker = new Microsoft.Win32.OpenFileDialog { Title = "选择 steamcmd.exe", Filter = "SteamCMD|steamcmd.exe|所有程序|*.exe" };
                if (picker.ShowDialog(dlg) == true) cmdBox.Text = picker.FileName;
            });
            pickCmdBtn.Margin = new Thickness(0);
            cmdBtns.Children.Add(pickCmdBtn);
            cmdDock.Children.Add(cmdBtns);
            cmdDock.Children.Add(cmdBox);
            body.Children.Add(cmdDock);

            // 6. Cache & Junk Lifecycle Status + One-click Clean
            var cacheBox = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = UiTheme.IsDay(mode) ? UiTheme.BrushHex("#F8FAFC") : UiTheme.BrushHex("#132238"),
                BorderBrush = UiTheme.JadeCardRim(mode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(12, 8, 12, 8),
                Margin = new Thickness(0, 6, 0, 4)
            };
            var cacheDock = new DockPanel();
            long memCacheBytes = ImageResources.WorkshopCovers.Bytes;
            long diskJunkBytes = WorkshopService.EstimateTransientJunkBytes(cfg);
            var cacheInfoTb = new TextBlock
            {
                Text = string.Format("工坊缩略图内存：{0} / 12 MB · 临时下载残片/日志：{1}\n策略：预览动图关闭即清（0秒）；缩略图硬限 12 MB LRU；隐藏到托盘 45 秒自动清零并清理残片。",
                    memCacheBytes > 0 ? WorkshopService.FormatBytes(memCacheBytes) : "0 B",
                    diskJunkBytes > 0 ? WorkshopService.FormatBytes(diskJunkBytes) : "0 B"),
                FontSize = 10.8,
                Foreground = UiTheme.FgMuted(mode),
                TextWrapping = TextWrapping.Wrap,
                VerticalAlignment = VerticalAlignment.Center
            };
            var cleanNowBtn = MakeActionBtn("🧹 立即清理缓存", "#1E293B", "#A7F3D0", async delegate
            {
                ImageResources.WorkshopCovers.Trim(0);
                long freed = await Task.Run(delegate { return WorkshopService.CleanupTransientJunk(cfg, true); });
                cacheInfoTb.Text = string.Format("✓ 已清理！当前缩略图内存：0 B · 本次释放磁盘临时残片/日志：{0}",
                    string.IsNullOrEmpty(WorkshopService.FormatBytes(freed)) ? "0 B" : WorkshopService.FormatBytes(freed));
            });
            cleanNowBtn.Margin = new Thickness(10, 0, 0, 0);
            cleanNowBtn.VerticalAlignment = VerticalAlignment.Center;
            DockPanel.SetDock(cleanNowBtn, Dock.Right);
            cacheDock.Children.Add(cleanNowBtn);
            cacheDock.Children.Add(cacheInfoTb);
            cacheBox.Child = cacheDock;
            body.Children.Add(cacheBox);

            Action saveFieldsToConfig = delegate
            {
                string newUser = (userBox.Text ?? "").Trim();
                string nextCmdPath = (cmdBox.Text ?? "").Trim();
                if (!string.Equals(newUser, cfg.SteamUsername ?? "", StringComparison.OrdinalIgnoreCase))
                    cfg.LoginVerified = !string.IsNullOrEmpty(newUser) && WorkshopService.HasCachedSteamToken(string.IsNullOrEmpty(nextCmdPath) ? WorkshopService.ResolveSteamCmdPath(cfg) : nextCmdPath, newUser);
                cfg.SteamUsername = newUser;
                cfg.RememberPassword = rememberCb.IsChecked == true;
                string pw = passBox.Password ?? "";
                cfg.EncryptedPassword = cfg.RememberPassword && !string.IsNullOrEmpty(pw) ? WorkshopService.ProtectSecret(pw) : "";
                cfg.SteamCmdPath = nextCmdPath;
                cfg.DownloadDir = (dirBox.Text ?? "").Trim();
                WorkshopService.SaveConfig(cfg);
                try
                {
                    string dlRoot = WorkshopService.GetDownloadRootDir(cfg);
                    Directory.CreateDirectory(dlRoot);
                    WallpaperImports.AddDirectory(dlRoot);
                }
                catch (Exception diagEx) { DiagLog.Swallow("MainWindow.WorkshopDialogs.OpenWorkshopSettingsDialog", diagEx); }
                _workshopCfg = cfg;
            };

            // Footer: Sign Out (left) + Login & Verify + Save (right)
            var foot = new DockPanel { Margin = new Thickness(0, 12, 0, 0) };
            var footBtns = new StackPanel { Orientation = Orientation.Horizontal };
            DockPanel.SetDock(footBtns, Dock.Right);

            if (!string.IsNullOrWhiteSpace(cfg.SteamUsername))
            {
                var signOutBtn = MakeActionBtn("🚪 退出当前工坊账号", "#991B1B", "#FECACA", delegate
                {
                    if (busy) return;
                    WorkshopService.SignOutIsolatedAccount(cfg);
                    _workshopCfg = WorkshopService.LoadConfig();
                    userBox.Text = "";
                    passBox.Password = "";
                    statusText.Text = "✓ 已清除 DeskPilot 独立沙盒内的 Steam 登录态（未影响本机 Steam 客户端）。";
                    dlg.DialogResult = true;
                    dlg.Close();
                });
                signOutBtn.ToolTip = "仅清除 DeskPilot 独立沙盒中的登录令牌与加密密码，绝不触碰本机 Steam 客户端";
                DockPanel.SetDock(signOutBtn, Dock.Left);
                foot.Children.Add(signOutBtn);
            }

            Button loginBtn = null;
            loginBtn = MakeActionBtn("🔐 登录并验证账号", "#059669", "#FFFFFF", async delegate
            {
                if (busy) return;
                saveFieldsToConfig();
                if (string.IsNullOrWhiteSpace(cfg.SteamUsername))
                {
                    statusText.Text = "⚠ 请先填写 Steam 用户名。";
                    return;
                }
                if (string.IsNullOrEmpty(passBox.Password) && !cfg.LoginVerified)
                {
                    statusText.Text = "⚠ 请先填写 Steam 密码。";
                    passBox.Focus();
                    return;
                }
                busy = true;
                loginBtn.IsEnabled = false;
                verifyProgress.Visibility = Visibility.Visible;
                verifyProgress.IsIndeterminate = true;
                verifyCts = new CancellationTokenSource();
                try
                {
                    string dynamicCode = null;
                    for (int attempt = 0; attempt < 3; attempt++)
                    {
                        var res = await WorkshopService.VerifyLoginAsync(
                            cfg,
                            passBox.Password,
                            dynamicCode,
                            delegate(WorkshopProgress p)
                            {
                                dlg.Dispatcher.BeginInvoke(new Action(delegate
                                {
                                    statusText.Text = p.Stage;
                                    if (p.Percent >= 0) { verifyProgress.IsIndeterminate = false; verifyProgress.Value = p.Percent; }
                                    else verifyProgress.IsIndeterminate = true;
                                }));
                            },
                            verifyCts.Token);

                        if (res.Success)
                        {
                            _workshopCfg = WorkshopService.LoadConfig();
                            statusText.Text = res.Message;
                            dlg.DialogResult = true;
                            dlg.Close();
                            return;
                        }
                        if (res.NeedsGuardCode)
                        {
                            statusText.Text = "📧 Steam 已向你的绑定邮箱/令牌发送了动态验证码，请在弹窗中输入…";
                            verifyProgress.Visibility = Visibility.Collapsed;
                            string code = PromptSteamGuardCode("Steam 账号首次验证");
                            if (string.IsNullOrWhiteSpace(code))
                            {
                                statusText.Text = "已取消动态验证码输入。";
                                return;
                            }
                            dynamicCode = code.Trim();
                            statusText.Text = "正在提交动态验证码并完成 Steam 登录…";
                            verifyProgress.Visibility = Visibility.Visible;
                            verifyProgress.IsIndeterminate = true;
                            continue;
                        }
                        statusText.Text = "⚠ " + res.Message;
                        return;
                    }
                    statusText.Text = "⚠ 验证码连续失败，请检查邮件中的最新 5 位验证码后重试。";
                }
                catch (Exception ex)
                {
                    statusText.Text = "⚠ 登录验证异常：" + ex.Message;
                }
                finally
                {
                    busy = false;
                    loginBtn.IsEnabled = true;
                    verifyProgress.Visibility = Visibility.Collapsed;
                }
            });
            footBtns.Children.Add(loginBtn);

            var saveBtn = MakeActionBtn("✓ 仅保存设置", "#0284C7", "#FFFFFF", delegate
            {
                if (busy) return;
                saveFieldsToConfig();
                dlg.DialogResult = true;
                dlg.Close();
            });
            saveBtn.Margin = new Thickness(0);
            footBtns.Children.Add(saveBtn);

            foot.Children.Add(footBtns);
            DockPanel.SetDock(foot, Dock.Bottom);
            shell.Children.Add(foot);

            shell.Children.Add(new ScrollViewer { VerticalScrollBarVisibility = ScrollBarVisibility.Auto, Content = body });
            if (UiTheme.IsDay(mode)) HarmonizeDayModeTree(outer);
            dlg.Loaded += delegate
            {
                if (focusPassword && !string.IsNullOrWhiteSpace(userBox.Text)) passBox.Focus();
                else userBox.Focus();
            };

            bool ok = dlg.ShowDialog() == true;
            if (ok)
            {
                SetStatus("已保存创意工坊账号与下载目录设置。");
                if (_activeTab == 7 && _wpCenterMode == "workshop") RenderActiveTab();
            }
            return ok;
        }
    }
}
