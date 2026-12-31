using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;

namespace DeskPilot
{
    public partial class MainWindow
    {
		private UIElement BuildAutoWatchAndAiView()
		{
			StackPanel stackPanel = new StackPanel();
			stackPanel.HorizontalAlignment = System.Windows.HorizontalAlignment.Stretch;

			StackPanel stackPanel2 = stackPanel;
			Border border = new Border();
			border.CornerRadius = new CornerRadius(14.0);
			border.Background = UiTheme.CardBg(GlassMode);
			border.BorderBrush = UiTheme.BrushHex("#FFFFFF", 20);
			border.BorderThickness = new Thickness(1.0);
			border.Padding = new Thickness(16.0);
			border.Margin = new Thickness(0.0, 0.0, 0.0, 14.0);
			Border border2 = border;
			StackPanel stackPanel3 = new StackPanel();
			stackPanel3.Children.Add(new TextBlock
			{
				Text = "⚡ 后台静默自动入区守护（纯事件零轮询 · 空闲 0% CPU · 0 磁盘唤醒）",
				FontSize = 14.0,
				FontWeight = FontWeights.Bold,
				Foreground = System.Windows.Media.Brushes.White
			});
			stackPanel3.Children.Add(new TextBlock
			{
				Text = "开启后采用一次性休眠定时 + 单项增量入区 + 休眠唤醒自愈 + 反拔河保护：新文件毫秒级感知且仅动目标分区，空闲时不轮询磁盘，全屏游戏自动避让。",
				FontSize = 11.5,
				Foreground = UiTheme.BrushHex("#94A3B8"),
				Margin = new Thickness(0.0, 4.0, 0.0, 12.0),
				TextWrapping = TextWrapping.Wrap
			});
			System.Windows.Controls.CheckBox cbEnable = new System.Windows.Controls.CheckBox
			{
				Content = "启用后台桌面变动自动守护",
				IsChecked = _engine.Config.AutoWatch.Enabled,
				Foreground = System.Windows.Media.Brushes.White,
				FontSize = 12.5,
				Margin = new Thickness(0.0, 0.0, 0.0, 8.0)
			};
			System.Windows.Controls.CheckBox cbIcons = new System.Windows.Controls.CheckBox
			{
				Content = "新安装软件的快捷方式 / 文件夹 → 自动排入对应区域空位格子",
				IsChecked = _engine.Config.AutoWatch.AutoPositionNewIcons,
				Foreground = UiTheme.BrushHex("#CBD5E1"),
				FontSize = 12.0,
				Margin = new Thickness(18.0, 0.0, 0.0, 6.0)
			};
			System.Windows.Controls.CheckBox cbLoose = new System.Windows.Controls.CheckBox
			{
				Content = "散落的图片 / 表格文档 / 压缩包 → 超过冷静期后自动归入分类文件夹",
				IsChecked = _engine.Config.AutoWatch.AutoFolderLooseFiles,
				Foreground = UiTheme.BrushHex("#CBD5E1"),
				FontSize = 12.0,
				Margin = new Thickness(18.0, 0.0, 0.0, 10.0)
			};
			StackPanel stackPanel4 = new StackPanel();
			stackPanel4.Orientation = System.Windows.Controls.Orientation.Horizontal;
			stackPanel4.Margin = new Thickness(18.0, 0.0, 0.0, 12.0);
			StackPanel stackPanel5 = stackPanel4;
			stackPanel5.Children.Add(new TextBlock
			{
				Text = "新文件冷静期（秒，防止刚保存就被收走）：",
				Foreground = UiTheme.BrushHex("#94A3B8"),
				VerticalAlignment = VerticalAlignment.Center,
				FontSize = 12.0
			});
			System.Windows.Controls.TextBox coolBox = new System.Windows.Controls.TextBox
			{
				Text = _engine.Config.AutoWatch.CooldownSeconds.ToString(),
				Width = 64.0,
				Background = UiTheme.BrushHex("#081324", 125),
				Foreground = System.Windows.Media.Brushes.White,
				BorderBrush = UiTheme.BrushHex("#FFFFFF", 30),
				Padding = new Thickness(6.0, 3.0, 6.0, 3.0)
			};
			Action applyCooldownOnly = delegate
			{
				int result2;
				if (int.TryParse((coolBox.Text ?? "").Trim(), out result2))
				{
					int num = Math.Max(3, Math.Min(3600, result2));
					coolBox.Text = num.ToString();
					if (_engine.Config.AutoWatch.CooldownSeconds != num)
					{
						_engine.Config.AutoWatch.CooldownSeconds = num;
						_engine.SaveConfig();
						NotifyDaemonAction("cooldown");
						SetStatus(string.Format("冷静期已实时更新为 {0} 秒并保存生效", num));
					}
				}
			};
			coolBox.LostFocus += delegate
			{
				applyCooldownOnly();
			};
			coolBox.KeyDown += delegate(object s, System.Windows.Input.KeyEventArgs ev)
			{
				if (ev.Key == Key.Return)
				{
					applyCooldownOnly();
				}
			};
			stackPanel5.Children.Add(coolBox);
			StackPanel stackPanel6 = new StackPanel();
			stackPanel6.Orientation = System.Windows.Controls.Orientation.Horizontal;
			StackPanel stackPanel7 = stackPanel6;
			System.Windows.Controls.Button element = MakeActionBtn("保存守护设置", "#0284C7", "#FFFFFF", delegate
			{
				_engine.Config.AutoWatch.Enabled = cbEnable.IsChecked == true;
				_engine.Config.AutoWatch.AutoPositionNewIcons = cbIcons.IsChecked == true;
				_engine.Config.AutoWatch.AutoFolderLooseFiles = cbLoose.IsChecked == true;
				int result;
				if (int.TryParse((coolBox.Text ?? "").Trim(), out result))
				{
					_engine.Config.AutoWatch.CooldownSeconds = Math.Max(3, Math.Min(3600, result));
				}
				_engine.SaveConfig();
				NotifyDaemonAction("restart");
				RebuildNav();
				if (_onRefreshTray != null)
				{
					_onRefreshTray();
				}
				SetStatus(_engine.Config.AutoWatch.Enabled ? string.Format("后台自动入区守护已启动（冷静期 {0} 秒）", _engine.Config.AutoWatch.CooldownSeconds) : "已切换为纯手动模式");
				RenderActiveTab();
			});
			stackPanel7.Children.Add(element);
			if (_engine.Config.AutoWatch.Enabled)
			{
				stackPanel7.Children.Add(MakeActionBtn("⚡ 立即执行一次守护检查", "#0F766E", "#FFFFFF", delegate
				{
					NotifyDaemonAction("trigger");
					SetStatus("已触发一次立即守护检查，请稍候...");
				}));
			}
			stackPanel3.Children.Add(cbEnable);
			stackPanel3.Children.Add(cbIcons);
			stackPanel3.Children.Add(cbLoose);
			stackPanel3.Children.Add(stackPanel5);
			stackPanel3.Children.Add(stackPanel7);
			_watchStatusText = new TextBlock
			{
				Text = "当前守护状态：" + GetDaemonSummaryForUi(),
				FontSize = 11.0,
				Foreground = UiTheme.BrushHex("#7DD3FC"),
				Margin = new Thickness(0.0, 8.0, 0.0, 0.0),
				TextWrapping = TextWrapping.Wrap
			};
			stackPanel3.Children.Add(_watchStatusText);
			border2.Child = stackPanel3;
			stackPanel2.Children.Add(border2);
			Border border3 = new Border();
			border3.CornerRadius = new CornerRadius(14.0);
			border3.Background = UiTheme.CardBg(GlassMode);
			border3.BorderBrush = UiTheme.BrushHex("#FFFFFF", 20);
			border3.BorderThickness = new Thickness(1.0);
			border3.Padding = new Thickness(16.0);
			Border border4 = border3;
			StackPanel stackPanel8 = new StackPanel();
			stackPanel8.Children.Add(new TextBlock
			{
				Text = "\ud83e\udd16 可选 AI 智能分区诊断（兼容 DeepSeek / Ollama / OpenAI）",
				FontSize = 14.0,
				FontWeight = FontWeights.Bold,
				Foreground = System.Windows.Media.Brushes.White
			});
			stackPanel8.Children.Add(new TextBlock
			{
				Text = "仅发送文件名与目录元信息，绝不上传文件内容；给出建议后经你确认才生效。",
				FontSize = 11.5,
				Foreground = UiTheme.BrushHex("#94A3B8"),
				Margin = new Thickness(0.0, 4.0, 0.0, 10.0)
			});
			System.Windows.Controls.CheckBox cbAi = new System.Windows.Controls.CheckBox
			{
				Content = "启用 AI 助手",
				IsChecked = _engine.Config.Ai.Enabled,
				Foreground = System.Windows.Media.Brushes.White,
				Margin = new Thickness(0.0, 0.0, 0.0, 8.0)
			};
			System.Windows.Controls.TextBox urlBox = MakeInputRow(stackPanel8, "API Base URL", _engine.Config.Ai.BaseUrl);
			System.Windows.Controls.TextBox modelBox = MakeInputRow(stackPanel8, "模型名称", _engine.Config.Ai.Model);
			Grid keyRow = new Grid { Margin = new Thickness(0.0, 0.0, 0.0, 6.0) };
			keyRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(160.0) });
			keyRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1.0, GridUnitType.Star) });
			TextBlock keyLabel = new TextBlock
			{
				Text = "API Key (Ollama可空)",
				Foreground = UiTheme.BrushHex("#CBD5E1"),
				FontSize = 12.0,
				VerticalAlignment = VerticalAlignment.Center
			};
			Grid.SetColumn(keyLabel, 0);
			keyRow.Children.Add(keyLabel);
			System.Windows.Controls.PasswordBox keyBox = new System.Windows.Controls.PasswordBox
			{
				Password = _engine.Config.Ai.ApiKey ?? "",
				Background = UiTheme.InputBg(GlassMode),
				Foreground = UiTheme.FgPrimary(GlassMode),
				CaretBrush = UiTheme.FgAccent(GlassMode),
				BorderBrush = UiTheme.BrushHex("#FFFFFF", 36),
				Padding = new Thickness(8.0, 5.0, 8.0, 5.0),
				FontSize = 12.0
			};
			Grid.SetColumn(keyBox, 1);
			keyRow.Children.Add(keyBox);
			stackPanel8.Children.Add(keyRow);
			StackPanel aiResultPanel = new StackPanel
			{
				Margin = new Thickness(0.0, 10.0, 0.0, 0.0)
			};
			StackPanel stackPanel9 = new StackPanel();
			stackPanel9.Orientation = System.Windows.Controls.Orientation.Horizontal;
			stackPanel9.Margin = new Thickness(0.0, 8.0, 0.0, 0.0);
			StackPanel stackPanel10 = stackPanel9;
			stackPanel10.Children.Add(MakeActionBtn("保存 AI 配置", "#1E293B", "#E2E8F0", delegate
			{
				_engine.Config.Ai.Enabled = cbAi.IsChecked == true;
				_engine.Config.Ai.BaseUrl = urlBox.Text.Trim();
				_engine.Config.Ai.Model = modelBox.Text.Trim();
				_engine.Config.Ai.ApiKey = keyBox.Password.Trim();
				_engine.SaveConfig();
				if (_onSyncTranslateHotkey != null) _onSyncTranslateHotkey();
				SetStatus("已保存 AI 接口配置");
			}));
			stackPanel10.Children.Add(MakeActionBtn("✨ AI 诊断桌面混乱项", "#6D28D9", "#FFFFFF", async delegate
			{
				_engine.Config.Ai.Enabled = cbAi.IsChecked == true;
				_engine.Config.Ai.BaseUrl = urlBox.Text.Trim();
				_engine.Config.Ai.Model = modelBox.Text.Trim();
				_engine.Config.Ai.ApiKey = keyBox.Password.Trim();
				_engine.SaveConfig();
				if (_onSyncTranslateHotkey != null) _onSyncTranslateHotkey();
				aiResultPanel.Children.Clear();
				aiResultPanel.Children.Add(new TextBlock
				{
					Text = "正在请求 AI 分析...",
					Foreground = UiTheme.BrushHex("#C4B5FD"),
					FontSize = 12.0
				});
				try
				{
					List<AiSuggestion> list = await _engine.RequestAiSuggestionsAsync();
					aiResultPanel.Children.Clear();
					if (list.Count == 0)
					{
						aiResultPanel.Children.Add(new TextBlock
						{
							Text = "AI 认为当前分类已较为合理，暂无额外调整建议。",
							Foreground = UiTheme.BrushHex("#34D399"),
							FontSize = 12.0
						});
					}
					foreach (AiSuggestion item in list)
					{
						AiSuggestion sug = item;
						DockPanel dockPanel = new DockPanel
						{
							Margin = new Thickness(0.0, 4.0, 0.0, 4.0)
						};
						System.Windows.Controls.Button element2 = MakeActionBtn("采纳", "#4C1D95", "#EDE9FE", delegate
						{
							if (string.IsNullOrEmpty(sug.FullPath) || !_engine.GetZonesSnapshot().Any((DesktopZoneConfig z) => string.Equals(z.Id, sug.SuggestedZoneId, StringComparison.OrdinalIgnoreCase)))
							{
								SetStatus("该 AI 建议的目标分区无效，已忽略");
								return;
							}
							_engine.Config.ManualZoneOverrides[sug.FullPath] = sug.SuggestedZoneId;
							_engine.SaveConfig();
							_engine.ReclassifyInMemory();
							_engine.ApplySingleZoneIconsLive(sug.SuggestedZoneId);
							if (_onSyncZoneFrames != null) _onSyncZoneFrames();
							SetStatus("已采纳 AI 分区建议并同步桌面：" + sug.ItemName);
						});
						DockPanel.SetDock(element2, Dock.Right);
						dockPanel.Children.Add(element2);
						dockPanel.Children.Add(new TextBlock
						{
							Text = string.Format("{0} → [{1}]（{2}）", sug.ItemName, sug.SuggestedZoneId, sug.Reason),
							Foreground = System.Windows.Media.Brushes.White,
							FontSize = 12.0,
							VerticalAlignment = VerticalAlignment.Center
						});
						aiResultPanel.Children.Add(dockPanel);
					}
				}
				catch (Exception ex)
				{
					aiResultPanel.Children.Clear();
					aiResultPanel.Children.Add(new TextBlock
					{
						Text = "诊断失败：" + ex.Message,
						Foreground = UiTheme.BrushHex("#FDA4AF"),
						FontSize = 11.5,
						TextWrapping = TextWrapping.Wrap
					});
				}
			}));
			stackPanel8.Children.Add(cbAi);
			stackPanel8.Children.Add(stackPanel10);
			stackPanel8.Children.Add(aiResultPanel);
			border4.Child = stackPanel8;
			stackPanel2.Children.Add(border4);
			ScrollViewer scrollViewer = new ScrollViewer();
			scrollViewer.VerticalScrollBarVisibility = ScrollBarVisibility.Auto;
			scrollViewer.Content = stackPanel2;
			return scrollViewer;
		}

    }
}
