using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Text.RegularExpressions;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using Map = System.Collections.Generic.Dictionary<string, object>;

namespace DeskPilot
{
    public partial class MainWindow
    {
        private void OpenWallpaperOptions(WeWallpaperItem item)
        {
            OpenWallpaperOptionsInternalAsync(item).SafeFireAndForget("MainWindow.OpenWallpaperOptions");
        }

        private async System.Threading.Tasks.Task OpenWallpaperOptionsInternalAsync(WeWallpaperItem item)
        {
            if (_editingWallpaper) return;
            if (_weBusy || _wallpapers.Busy)
            {
                SetStatus("壁纸引擎正在执行其他操作，请稍候再打开设置…");
                return;
            }
            if (item != null && _weLoading)
            {
                SetStatus("正在刷新壁纸库，请稍候再打开动效设置…");
                return;
            }
            _editingWallpaper = true;
            try
            {
                var st = _weStatus;
                WallpaperSettings model = null;
                await System.Threading.Tasks.Task.Run(delegate
                {
                    if (st == null || string.IsNullOrEmpty(st.InstallDir))
                        st = WallpaperEngineController.DetectStatus(false);
                    if (item == null)
                    {
                        if (st == null || string.IsNullOrEmpty(st.InstallDir))
                            throw new InvalidOperationException("未找到内置渲染器目录，请刷新壁纸库后重试。");
                        model = WallpaperSettings.Engine(st.InstallDir);
                    }
                    else
                    {
                        if (string.IsNullOrEmpty(item.ProjectJsonPath) || !System.IO.File.Exists(item.ProjectJsonPath))
                            throw new InvalidOperationException("未找到该壁纸的 project.json，可能已被移动或删除。");
                        model = WallpaperSettings.Effects(item.ProjectJsonPath);
                    }
                });
                if (!IsVisible || _activeTab != 7) return;
                var panel = new OptionsPanel(this, st, item, model);
                if (panel.Dialog.ShowDialog() == true) SetStatus(panel.Result);
            }
            catch (Exception ex)
            {
                SetStatus("打开设置失败：" + ex.Message);
                try { MessageBox.Show(this, "无法打开" + (item == null ? "引擎设置" : "壁纸动效") + "：\n" + ex.Message, "DeskPilot 壁纸设置", MessageBoxButton.OK, MessageBoxImage.Warning); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.WallpaperSettings.OpenWallpaperOptions", diagEx); }
            }
            finally { _editingWallpaper = false; }
        }

        private sealed class OptionsPanel
        {
            internal readonly Window Dialog;
            internal string Result;
            private readonly MainWindow owner;
            private readonly WallpaperSettings model;
            private readonly WeInstallStatus engine;
            private readonly WeWallpaperItem item;
            private readonly StackPanel jumps = new StackPanel();
            private readonly StackPanel sections = new StackPanel();
            private readonly ScrollViewer scroll = new ScrollViewer { VerticalScrollBarVisibility = ScrollBarVisibility.Auto };
            private readonly TextBlock notice;
            private readonly string mode;
            private StackPanel body;
            private Action conditions;
            private bool saving;
            private static readonly CultureInfo Inv = CultureInfo.InvariantCulture;
            private static string Clean(string raw)
            {
                string text = Regex.Replace(raw ?? "", "<[^>]*>", "").Trim();
                if (text == "ui_browse_properties_scheme_color") return "主题色";
                if (Regex.IsMatch(text, @"[\u4e00-\u9fff]")) text = Regex.Replace(text, @"\s*/\s*[A-Za-z].*$", "");
                return System.Net.WebUtility.HtmlDecode(text);
            }

            internal OptionsPanel(MainWindow parent, WeInstallStatus status, WeWallpaperItem wallpaper, WallpaperSettings settings)
            {
                owner = parent; engine = status; item = wallpaper; model = settings; mode = parent.GlassMode;
                bool global = item == null;
                Dialog = new Window {
                    Title = global ? "引擎设置" : "壁纸动效", Owner = parent.IsVisible ? parent : null,
                    WindowStartupLocation = WindowStartupLocation.CenterOwner, ShowInTaskbar = false,
                    ResizeMode = ResizeMode.NoResize, WindowStyle = WindowStyle.None, AllowsTransparency = true,
                    Width = Math.Min(820,SystemParameters.WorkArea.Width - 24), Height = Math.Min(646,SystemParameters.WorkArea.Height - 24),
                    Background = Brushes.Transparent, FontFamily = parent.FontFamily, UseLayoutRounding = true
                };
                UiTheme.ApplyGlassControlStyles(Dialog, mode);
                Dialog.Closing += delegate(object s,System.ComponentModel.CancelEventArgs e) { e.Cancel = saving; };
                Dialog.PreviewKeyDown += delegate(object s,KeyEventArgs e) { if (e.Key == Key.Escape && !saving) Dialog.Close(); };
                var shell = new DockPanel();
                Dialog.Content = new Border { CornerRadius = new CornerRadius(19), BorderThickness = new Thickness(1),
                    BorderBrush = UiTheme.JadeCardRim(mode), Background = UiTheme.IsDay(mode) ? UiTheme.BrushHex("#F2F7FC") : UiTheme.BrushHex("#101C2D"),
                    Padding = new Thickness(22,18,22,18), Child = shell };

                var head = new DockPanel { Margin = new Thickness(0,0,0,17) };
                head.MouseLeftButtonDown += delegate { if (Mouse.LeftButton == MouseButtonState.Pressed) Dialog.DragMove(); };
                var close = Btn("✕",false,delegate { Dialog.Close(); });
                DockPanel.SetDock(close,Dock.Right); head.Children.Add(close);
                head.Children.Add(Label(global ? "引擎设置" : "壁纸动效",21,true));
                DockPanel.SetDock(head,Dock.Top); shell.Children.Add(head);

                var foot = new DockPanel { Margin = new Thickness(0,17,0,0) };
                var save = Btn(global ? (engine.IsRunning ? "应用并重启渲染器" : "保存设置") :
                    (item.IsActive && engine.IsRunning ? "保存并应用" : "保存动效"), true, Save);
                DockPanel.SetDock(save,Dock.Right); foot.Children.Add(save);
                var reset = Btn("恢复默认",false, delegate
                {
                    foreach (var kv in model.Defaults) model.Values[kv.Key] = kv.Value;
                    Render(); notice.Text = "已恢复默认值，保存后生效。";
                });
                DockPanel.SetDock(reset,Dock.Right); foot.Children.Add(reset);
                notice = Label(global ? "仅影响内置渲染器，不更改显示器刷新率。" : "设置独立保存，不会修改原始壁纸文件。",11,false);
                notice.Foreground = UiTheme.FgMuted(mode);
                foot.Children.Add(notice);
                DockPanel.SetDock(foot,Dock.Bottom); shell.Children.Add(foot);

                var side = new StackPanel { Width = 206, Margin = new Thickness(0,0,18,0) };
                DockPanel.SetDock(side,Dock.Left); shell.Children.Add(side);
                var preview = new Grid { Height = 116, ClipToBounds = true, Background = UiTheme.BrushHex("#133450") };
                var pic = item ?? owner._selectedWallpaper;
                if (pic != null && !string.IsNullOrEmpty(pic.PreviewPath))
                {
                    var image = new Image { Stretch = Stretch.UniformToFill };
                    preview.Children.Add(image);
                    image.Source = WallpaperEngineController.TryGetCachedCover(pic.PreviewPath);
                    if (image.Source == null) image.Loaded += async delegate { image.Source = await WallpaperEngineController.LoadCoverThumbnailAsync(pic.PreviewPath,400); };
                }
                var tag = Label(global ? "全局设置" : item.Type.ToUpperInvariant(),10,true);
                tag.Foreground = Brushes.White;
                preview.Children.Add(new Border { Background = UiTheme.BrushHex("#075985",225), HorizontalAlignment = HorizontalAlignment.Left,
                    VerticalAlignment = VerticalAlignment.Bottom, Margin = new Thickness(9), Padding = new Thickness(8,3,8,3), CornerRadius = new CornerRadius(6), Child = tag });
                side.Children.Add(preview);
                var title = Label(global ? "自研纯 Rust 内核" : item.Title,14,true);
                title.Margin = new Thickness(0,12,0,5); title.MaxHeight = 65; title.ToolTip = title.Text; side.Children.Add(title);
                var sub = Label(global ? "所有开关均直接控制 deskpilot-wallpaper.exe；光影项作用于 Scene 壁纸。" :
                    "自动识别 " + model.Values.Count + " 项参数 · " + (item.IsActive ? "当前壁纸" : "再次选用时生效"),11,false);
                sub.Foreground = UiTheme.FgSecondary(mode); side.Children.Add(sub);
                if (global)
                {
                    var presets = Label("快速预设",12,true); presets.Margin = new Thickness(0,22,0,8); side.Children.Add(presets);
                    foreach (string name in new[] {"节能   ·   30 FPS","流畅   ·   60 FPS","高刷   ·   120 FPS"})
                    {
                        string choice = name;
                        var b = Btn(choice,false,delegate
                        {
                            bool eco = choice.StartsWith("节能");
                            int fps = eco ? 30 : choice.StartsWith("流畅") ? 60 : 120;
                            model.Values["fps"] = fps;
                            model.Values["renderscale"] = eco ? 80 : 100;
                            model.Values["resolution"] = "full";
                            model.Values["postprocessing"] = eco ? "disabled" : "enabled";
                            model.Values["gpupreference"] = eco ? "lowpower" : "highperf";
                            model.Values["processpriority"] = eco ? "belownormal" : "normal";
                            model.Values["highprecisiontimer"] = !eco;
                            model.Values["pausevram"] = eco;
                            model.Values["shadows"] = eco ? "disabled" : (fps >= 120 ? "high" : "medium");
                            model.Values["volumetrics"] = eco ? "disabled" : "medium";
                            model.Values["reflection"] = !eco;
                            Render();
                        });
                        b.Margin = new Thickness(0,0,0,7); side.Children.Add(b);
                    }
                }
                else
                {
                    var note = Label("快速定位",12,true);
                    note.Margin = new Thickness(0,20,0,8); side.Children.Add(note);
                    side.Children.Add(new ScrollViewer { Content = jumps, VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                        MaxHeight = Math.Max(65, Dialog.Height - 410) });
                }
                scroll.Content = sections;
                shell.Children.Add(scroll);
                Render();
            }

            private Button Btn(string label, bool primary, Action click)
            {
                var button = owner.MakeActionBtn(label, primary ? "#0369A1" : "#1E293B", primary ? "#FFFFFF" : "#DBEAFE", click);
                button.Padding = new Thickness(14,8,14,8);
                return button;
            }
            private TextBlock Label(string text,double size,bool bold)
            {
                return new TextBlock { Text = text, FontSize = size, FontWeight = bold ? FontWeights.SemiBold : FontWeights.Normal,
                    Foreground = UiTheme.FgPrimary(mode), VerticalAlignment = VerticalAlignment.Center, TextWrapping = TextWrapping.Wrap };
            }
            private void Group(string name)
            {
                body = new StackPanel();
                var heading = Label(name,13,true); heading.Foreground = UiTheme.FgAccent(mode);
                heading.Margin = new Thickness(0,0,0,7); body.Children.Add(heading);
                if (item != null)
                {
                    var jump = Btn(name, false, delegate { scroll.ScrollToVerticalOffset(Math.Max(0,heading.TranslatePoint(new Point(),sections).Y-14)); });
                    jump.HorizontalContentAlignment = HorizontalAlignment.Left;
                    jump.Margin = new Thickness(0,0,6,6);
                    jump.ToolTip = name;
                    jumps.Children.Add(jump);
                }
                sections.Children.Add(new Border { Background = UiTheme.CardBg(mode), BorderBrush = UiTheme.DividerBrush(mode),
                    CornerRadius = new CornerRadius(14), BorderThickness = new Thickness(1), Child = body,
                    Padding = new Thickness(16,13,16,9), Margin = new Thickness(0,0,8,11) });
            }
            private FrameworkElement Row(string name, FrameworkElement control)
            {
                var row = new Grid { MinHeight = 42 };
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1,GridUnitType.Star) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1.35,GridUnitType.Star) });
                var caption = Label(name,12,false);
                caption.Margin = new Thickness(0,6,9,6); row.Children.Add(caption);
                control.VerticalAlignment = VerticalAlignment.Center;
                Grid.SetColumn(control,1); row.Children.Add(control);
                var line = new Border { BorderThickness = new Thickness(0,1,0,0), BorderBrush = UiTheme.DividerBrush(mode), Child = row };
                body.Children.Add(line);
                return line;
            }

            private void Set(string key,object value)
            {
                model.Values[key] = value;
                if (conditions != null) conditions();
            }
            private FrameworkElement Toggle(string key)
            {
                bool on = String.Equals(Convert.ToString(model.Values[key]),"true",StringComparison.OrdinalIgnoreCase) || Convert.ToString(model.Values[key]) == "1";
                var box = new CheckBox { IsChecked = on, Content = on ? "已开启" : "已关闭", HorizontalAlignment = HorizontalAlignment.Right };
                box.Click += delegate { box.Content = box.IsChecked == true ? "已开启" : "已关闭"; Set(key,box.IsChecked == true); };
                return box;
            }
            private FrameworkElement Range(string key,double low,double high,double step)
            {
                if (high <= low) high = low + 1;
                if (step <= 0) step = 1;
                var dock = new DockPanel();
                var value = Label("",12,true); value.Foreground = UiTheme.FgAccent(mode); value.Width = 58;
                value.TextAlignment = TextAlignment.Right; DockPanel.SetDock(value,Dock.Right); dock.Children.Add(value);
                var slider = new Slider { Minimum=low, Maximum=high, TickFrequency=step, SmallChange=step,
                    LargeChange=step*5, IsSnapToTickEnabled=true, Value=WallpaperSettings.Number(model.Values,key,low) };
                Action show = delegate
                {
                    string unit = key == "fps" ? " fps" : (key == "renderscale" || key == "wallpapervolume" ? "%" : "");
                    value.Text = slider.Value.ToString("0.####",Inv) + unit;
                };
                show();
                slider.ValueChanged += delegate { show(); Set(key, Math.Round(slider.Value,6)); };
                dock.Children.Add(slider);
                return dock;
            }
            private FrameworkElement Select(string key,string[] labels, object[] values)
            {
                int i = Array.FindIndex(values,x=>Convert.ToString(x,Inv) == WallpaperSettings.Text(model.Values,key));
                var combo = new ComboBox { ItemsSource=labels, SelectedIndex=i, Height=29 };
                combo.SelectionChanged += delegate { if (combo.SelectedIndex >= 0) Set(key,values[combo.SelectedIndex]); };
                return combo;
            }
            private FrameworkElement ColorPicker(string key)
            {
                var parts = WallpaperSettings.Text(model.Values,key).Split(new[]{' '},StringSplitOptions.RemoveEmptyEntries);
                Func<int,byte> channel = delegate(int i)
                {
                    double n;
                    return (byte)(i < parts.Length && Double.TryParse(parts[i],NumberStyles.Float,Inv,out n) ?
                        Math.Round(Math.Max(0,Math.Min(1,n))*255) : 0);
                };
                byte cr = channel(0), cg = channel(1), cb = channel(2);
                var swatch = new Border { Width=29, Height=19, CornerRadius=new CornerRadius(5), Margin=new Thickness(0,0,9,0) };
                var code = Label("",12,true);
                Action update = delegate
                {
                    code.Text = String.Format("#{0:X2}{1:X2}{2:X2}",cr,cg,cb);
                    swatch.Background = UiTheme.BrushHex(code.Text);
                };
                update();
                var line = new StackPanel { Orientation=Orientation.Horizontal };
                line.Children.Add(swatch); line.Children.Add(code);
                Button button = null;
                button = Btn("",false,delegate
                {
                    IntPtr ownerHwnd = IntPtr.Zero;
                    try { var ownerWin = Window.GetWindow(button); if (ownerWin != null) ownerHwnd = new System.Windows.Interop.WindowInteropHelper(ownerWin).Handle; } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.WallpaperSettings.ColorPickerOwner", diagEx); }
                    if (!NativeDisplayHelper.ShowColorPickerDialog(ownerHwnd, ref cr, ref cg, ref cb)) return;
                    update();
                    Set(key,String.Join(" ",new[]{cr,cg,cb}.Select(x=>(x/255.0).ToString("0.######",Inv))));
                });
                button.Content=line; button.HorizontalAlignment=HorizontalAlignment.Right;
                return button;
            }

            private void Render()
            {
                sections.Children.Clear(); jumps.Children.Clear(); conditions = null;
                if (item == null)
                {
                    Group("帧率与画质");
                    Row("渲染帧率上限",Range("fps",10,Math.Max(240,WallpaperSettings.Number(model.Values,"fps",60)),1));
                    Row("渲染清晰度缩放",Range("renderscale",50,100,5));
                    Row("纹理分辨率",Select("resolution",new[]{"原始分辨率","半分辨率（省显存）"},new[]{"full","half"}));
                    Row("后期泛光 (Bloom)",Select("postprocessing",new[]{"关闭","开启"},new[]{"disabled","enabled"}));
                    Group("性能与调度");
                    Row("显卡偏好",Select("gpupreference",new[]{"高性能独显优先（更丝滑）","节能核显优先（更省电）"},new[]{"highperf","lowpower"}));
                    Row("进程优先级",Select("processpriority",new[]{"标准（推荐，不卡顿）","后台低优先级（省电）"},new[]{"normal","belownormal"}));
                    Row("高精度帧节拍 (1ms)",Toggle("highprecisiontimer"));
                    Row("全屏 / 遮挡自动暂停",Toggle("pauseonoccluded"));
                    Row("暂停后释放显存 (0-VRAM)",Toggle("pausevram"));
                    Group("场景光影效果");
                    Row("3D 阴影贴图",Select("shadows",new[]{"关闭","中 (512)","高 (1024)"},new[]{"disabled","medium","high"}));
                    Row("环境光遮蔽 (SSAO)",Select("volumetrics",new[]{"关闭","开启"},new[]{"disabled","medium"}));
                    Row("平面反射",Toggle("reflection"));
                    Group("声音与视频");
                    Row("壁纸播放音量",Range("wallpapervolume",0,100,1));
                    Row("播放视频声音",Toggle("videoaudiooutput"));
                    return;
                }
                string group = "基础动效";
                bool heading = true;
                foreach (var pair in model.Fields)
                {
                    var field = pair.Value;
                    string key = pair.Key;
                    string name = Clean(model.Localize(WallpaperSettings.Text(field,"text")));
                    if (key == "") { group = String.IsNullOrWhiteSpace(name) ? "其他动效" : name; heading = true; continue; }
                    if (key == "schemecolor") name = "主题色";
                    if (String.IsNullOrWhiteSpace(name)) name = key;
                    FrameworkElement control;
                    switch (WallpaperSettings.Text(field,"type"))
                    {
                        case "bool": control = Toggle(key); break;
                        case "slider":
                            control = Range(key,WallpaperSettings.Number(field,"min",0),WallpaperSettings.Number(field,"max",100),
                                WallpaperSettings.Number(field,"step",WallpaperSettings.Text(field,"fraction")=="True" ? 0.01 : 1));
                            break;
                        case "combo":
                            var opts = WallpaperSettings.Get(field,"options",null) as System.Collections.IEnumerable;
                            var list = opts == null ? new List<Map>() : opts.OfType<Map>().ToList();
                            control = Select(key,list.Select(x=>Clean(model.Localize(WallpaperSettings.Text(x,"label")))).ToArray(),
                                list.Select(x=>WallpaperSettings.Get(x,"value","")).ToArray());
                            break;
                        case "color": control = ColorPicker(key); break;
                        case "scenetexture":
                        case "file":
                            var fileButton = Btn("选择文件",false,null);
                            fileButton.ToolTip = WallpaperSettings.Text(model.Values,key);
                            fileButton.Click += delegate
                            {
                                var pick = new Microsoft.Win32.OpenFileDialog();
                                if (pick.ShowDialog(Dialog) != true) return;
                                fileButton.Content = pick.SafeFileName;
                                fileButton.ToolTip = pick.FileName;
                                Set(key,pick.FileName.Replace('\\','/'));
                            };
                            control = fileButton; break;
                        default:
                            var box = new TextBox { Text = WallpaperSettings.Text(model.Values,key), Padding = new Thickness(7,4,7,4),
                                Background = UiTheme.InputBg(mode), Foreground = UiTheme.FgPrimary(mode), MaxLength = 2000 };
                            box.TextChanged += delegate { Set(key,box.Text); };
                            control = box; break;
                    }
                    if (heading) { Group(group); heading = false; }
                    var row = Row(name,control);
                    string expression = WallpaperSettings.Text(field,"condition");
                    if (expression.Length > 0) conditions += delegate
                    {
                        row.IsEnabled = model.Enabled(expression);
                        row.Opacity = row.IsEnabled ? 1 : 0.45;
                    };
                }
                if (conditions != null) conditions();
                if (model.Values.Count == 0) sections.Children.Add(Label("作者未提供可调整的动效。",13,false));
            }

            private void Save()
            {
                SaveInternalAsync().SafeFireAndForget("MainWindow.WallpaperOptions.Save");
            }

            private async System.Threading.Tasks.Task SaveInternalAsync()
            {
                if (saving) return;
                saving = true;
                var shell = (Border)Dialog.Content;
                shell.IsEnabled = false;
                notice.Text = "正在保存…";
                try
                {
                    Result = item == null ? await WallpaperEngineController.SaveEngineAsync(engine.InstallDir,model.Values,engine.IsRunning)
                        : await WallpaperEngineController.SaveEffectsAsync(item,model.Values);
                    saving = false;
                    Dialog.DialogResult = true;
                }
                catch (Exception ex)
                {
                    notice.Text = "保存失败：" + ex.Message;
                    shell.IsEnabled = true;
                    saving = false;
                }
            }
        }
    }
}
