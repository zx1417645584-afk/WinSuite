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
		private UIElement BuildCleanupRadarView()
		{
			CleanupSummary cleanup = _engine.LatestSnapshot.Cleanup;
			Grid grid = new Grid();
			grid.RowDefinitions.Add(new RowDefinition
			{
				Height = GridLength.Auto
			});
			grid.RowDefinitions.Add(new RowDefinition
			{
				Height = GridLength.Auto
			});
			grid.RowDefinitions.Add(new RowDefinition
			{
				Height = new GridLength(1.0, GridUnitType.Star)
			});
			grid.RowDefinitions.Add(new RowDefinition
			{
				Height = GridLength.Auto
			});
			Border border = new Border();
			border.CornerRadius = new CornerRadius(14.0);
			border.Background = UiTheme.CardBg(GlassMode);
			border.BorderBrush = UiTheme.BrushHex("#FFFFFF", 20);
			border.BorderThickness = new Thickness(1.0);
			border.Padding = new Thickness(16.0, 12.0, 16.0, 12.0);
			border.Margin = new Thickness(0.0, 0.0, 0.0, 10.0);
			Border border2 = border;
			DockPanel dockPanel = new DockPanel();
			StackPanel stackPanel = new StackPanel();
			stackPanel.Orientation = System.Windows.Controls.Orientation.Horizontal;
			stackPanel.VerticalAlignment = VerticalAlignment.Center;
			StackPanel stackPanel2 = stackPanel;
			stackPanel2.Children.Add(MakeActionBtn(string.Format("仅选 \ud83d\udd34 必清 ({0})", cleanup.CountsBySeverity["critical"]), "#7F1D1D", "#FECACA", delegate
			{
				_selectedCleanupPaths.Clear();
				foreach (CleanupFinding item in cleanup.Findings.Where((CleanupFinding x) => x.Severity == "critical" && x.SafeAction == "recycle"))
				{
					_selectedCleanupPaths.Add(item.FullPath);
				}
				RenderActiveTab();
			}));
			stackPanel2.Children.Add(MakeActionBtn(string.Format("选 必清 + 建议 ({0})", cleanup.CountsBySeverity["critical"] + cleanup.CountsBySeverity["recommended"]), "#7C2D12", "#FED7AA", delegate
			{
				_selectedCleanupPaths.Clear();
				foreach (CleanupFinding item2 in cleanup.Findings.Where((CleanupFinding x) => (x.Severity == "critical" || x.Severity == "recommended") && x.SafeAction == "recycle"))
				{
					_selectedCleanupPaths.Add(item2.FullPath);
				}
				RenderActiveTab();
			}));
			DockPanel.SetDock(stackPanel2, Dock.Right);
			dockPanel.Children.Add(stackPanel2);
			StackPanel stackPanel3 = new StackPanel();
			stackPanel3.Children.Add(new TextBlock
			{
				Text = string.Format("桌面体检雷达 · 健康分 {0}/100 · 检出 {1} 项 · 预计可释放 {2}", cleanup.HealthScore, cleanup.TotalFindings, FormatUtil.FormatBytes(cleanup.TotalReclaimBytes)),
				FontSize = 14.0,
				FontWeight = FontWeights.Bold,
				Foreground = System.Windows.Media.Brushes.White
			});
			stackPanel3.Children.Add(new TextBlock
			{
				Text = "借鉴 Kleaner 透明判决原则：默认 0 自动勾选，每条清晰解释是什么/为何可清/影响，清理全部安全移入 Windows 回收站。",
				FontSize = 11.0,
				Foreground = UiTheme.BrushHex("#94A3B8"),
				Margin = new Thickness(0.0, 3.0, 0.0, 0.0)
			});
			dockPanel.Children.Add(stackPanel3);
			border2.Child = dockPanel;
			Grid.SetRow(border2, 0);
			grid.Children.Add(border2);
			StackPanel stackPanel4 = new StackPanel();
			stackPanel4.Orientation = System.Windows.Controls.Orientation.Horizontal;
			stackPanel4.Margin = new Thickness(0.0, 0.0, 0.0, 10.0);
			StackPanel stackPanel5 = stackPanel4;
			Tuple<string, string>[] array = new Tuple<string, string>[6]
			{
				Tuple.Create("all", "全部 (" + cleanup.TotalFindings + ")"),
				Tuple.Create("critical", "\ud83d\udd34 必清 (" + cleanup.CountsBySeverity["critical"] + ")"),
				Tuple.Create("security", "⚠ 安全 (" + cleanup.CountsBySeverity["security"] + ")"),
				Tuple.Create("recommended", "\ud83d\udfe0 建议 (" + cleanup.CountsBySeverity["recommended"] + ")"),
				Tuple.Create("review", "\ud83d\udfe1 待确认 (" + cleanup.CountsBySeverity["review"] + ")"),
				Tuple.Create("optimize", "\ud83d\udd35 大体积 (" + cleanup.CountsBySeverity["optimize"] + ")")
			};
			Tuple<string, string>[] array2 = array;
			foreach (Tuple<string, string> tuple in array2)
			{
				string fk = tuple.Item1;
				bool flag = _cleanupFilter == fk;
				stackPanel5.Children.Add(MakeActionBtn(tuple.Item2, flag ? "#0284C7" : "#1E293B", flag ? "#FFFFFF" : "#CBD5E1", delegate
				{
					_cleanupFilter = fk;
					RenderActiveTab();
				}));
			}
			Grid.SetRow(stackPanel5, 1);
			grid.Children.Add(stackPanel5);
			StackPanel stackPanel6 = new StackPanel();
			Dictionary<string, List<Action<bool>>> selectionViews = new Dictionary<string, List<Action<bool>>>(StringComparer.OrdinalIgnoreCase);
			Action updateFooter = null;
			List<CleanupFinding> list = cleanup.Findings.Where((CleanupFinding f) => (_cleanupFilter == "all" || f.Severity == _cleanupFilter) && (string.IsNullOrEmpty(_searchQuery) || f.ItemName.IndexOf(_searchQuery, StringComparison.OrdinalIgnoreCase) >= 0 || f.Title.IndexOf(_searchQuery, StringComparison.OrdinalIgnoreCase) >= 0)).ToList();
			foreach (CleanupFinding item3 in list)
			{
				CleanupFinding f2 = item3;
				bool flag2 = _selectedCleanupPaths.Contains(f2.FullPath);
				string hex = FormatUtil.SeverityColorHex(f2.Severity);
				Border card = new Border
				{
					CornerRadius = new CornerRadius(12.0),
					Background = (flag2 ? UiTheme.BrushHex("#881337", 70) : UiTheme.CardBg(GlassMode)),
					BorderBrush = (flag2 ? UiTheme.BrushHex("#FB7185") : UiTheme.BrushHex(hex, 85)),
					BorderThickness = new Thickness(1.0),
					Padding = new Thickness(12.0, 10.0, 12.0, 10.0),
					Margin = new Thickness(0.0, 0.0, 0.0, 8.0)
				};
				Grid grid2 = new Grid();
				grid2.ColumnDefinitions.Add(new ColumnDefinition
				{
					Width = GridLength.Auto
				});
				grid2.ColumnDefinitions.Add(new ColumnDefinition
				{
					Width = GridLength.Auto
				});
				grid2.ColumnDefinitions.Add(new ColumnDefinition
				{
					Width = new GridLength(1.0, GridUnitType.Star)
				});
				grid2.ColumnDefinitions.Add(new ColumnDefinition
				{
					Width = GridLength.Auto
				});
				if (f2.SafeAction != "secure_move")
				{
					System.Windows.Controls.CheckBox cb = new System.Windows.Controls.CheckBox
					{
						IsChecked = flag2,
						VerticalAlignment = VerticalAlignment.Top,
						Margin = new Thickness(0.0, 4.0, 10.0, 0.0)
					};
					List<Action<bool>> related;
					if (!selectionViews.TryGetValue(f2.FullPath, out related))
					{
						selectionViews[f2.FullPath] = (related = new List<Action<bool>>());
					}
					related.Add(delegate(bool selected)
					{
						cb.IsChecked = selected;
						card.Background = (selected ? UiTheme.BrushHex("#881337", 70) : UiTheme.CardBg(GlassMode));
						card.BorderBrush = (selected ? UiTheme.BrushHex("#FB7185") : UiTheme.BrushHex(hex, 85));
					});
					cb.Click += delegate
					{
						bool flag3 = cb.IsChecked == true;
						if (flag3)
						{
							_selectedCleanupPaths.Add(f2.FullPath);
						}
						else
						{
							_selectedCleanupPaths.Remove(f2.FullPath);
						}
						foreach (Action<bool> item4 in related)
						{
							item4(flag3);
						}
						updateFooter();
					};
					Grid.SetColumn(cb, 0);
					grid2.Children.Add(cb);
				}
				DesktopItem desktopItem = _engine.LatestSnapshot.Items.FirstOrDefault((DesktopItem i) => i.Id == f2.ItemId);
				if (desktopItem != null)
				{
					FrameworkElement frameworkElement = BuildSmallItemIcon(desktopItem, 34.0);
					frameworkElement.VerticalAlignment = VerticalAlignment.Top;
					frameworkElement.Margin = new Thickness(0.0, 2.0, 10.0, 0.0);
					Grid.SetColumn(frameworkElement, 1);
					grid2.Children.Add(frameworkElement);
				}
				StackPanel stackPanel7 = new StackPanel();
				StackPanel stackPanel8 = new StackPanel();
				stackPanel8.Orientation = System.Windows.Controls.Orientation.Horizontal;
				StackPanel stackPanel9 = stackPanel8;
				stackPanel9.Children.Add(new Border
				{
					CornerRadius = new CornerRadius(5.0),
					Background = UiTheme.BrushHex(hex, 45),
					Padding = new Thickness(6.0, 1.0, 6.0, 1.0),
					Margin = new Thickness(0.0, 0.0, 8.0, 0.0),
					Child = new TextBlock
					{
						Text = FormatUtil.SeverityLabel(f2.Severity),
						FontSize = 10.5,
						FontWeight = FontWeights.Bold,
						Foreground = UiTheme.BrushHex(hex)
					}
				});
				stackPanel9.Children.Add(new TextBlock
				{
					Text = f2.ItemName,
					FontSize = 13.0,
					FontWeight = FontWeights.Bold,
					Foreground = System.Windows.Media.Brushes.White
				});
				if (f2.ReclaimBytes > 0)
				{
					stackPanel9.Children.Add(new TextBlock
					{
						Text = "  ·  " + FormatUtil.FormatBytes(f2.ReclaimBytes),
						FontSize = 11.5,
						FontWeight = FontWeights.SemiBold,
						Foreground = UiTheme.BrushHex("#34D399")
					});
				}
				stackPanel7.Children.Add(stackPanel9);
				stackPanel7.Children.Add(new TextBlock
				{
					Text = f2.Title,
					FontSize = 11.5,
					Foreground = UiTheme.BrushHex("#E2E8F0"),
					Margin = new Thickness(0.0, 3.0, 0.0, 4.0)
				});
				stackPanel7.Children.Add(new TextBlock
				{
					Text = "是什么：" + f2.WhatIsIt,
					FontSize = 11.0,
					Foreground = UiTheme.BrushHex("#94A3B8"),
					TextWrapping = TextWrapping.Wrap
				});
				stackPanel7.Children.Add(new TextBlock
				{
					Text = "为何可清：" + f2.WhyCleanable,
					FontSize = 11.0,
					Foreground = UiTheme.BrushHex("#94A3B8"),
					TextWrapping = TextWrapping.Wrap
				});
				stackPanel7.Children.Add(new TextBlock
				{
					Text = "清理影响：" + f2.Impact,
					FontSize = 11.0,
					Foreground = UiTheme.BrushHex("#94A3B8"),
					TextWrapping = TextWrapping.Wrap
				});
				Grid.SetColumn(stackPanel7, 2);
				grid2.Children.Add(stackPanel7);
				StackPanel stackPanel10 = new StackPanel();
				stackPanel10.VerticalAlignment = VerticalAlignment.Center;
				stackPanel10.Margin = new Thickness(10.0, 0.0, 0.0, 0.0);
				StackPanel stackPanel11 = stackPanel10;
				stackPanel11.Children.Add(MakeActionBtn("定位查看", "#1E293B", "#FDE68A", delegate
				{
					Win32Desktop.RevealInExplorer(f2.FullPath);
				}));
				System.Windows.Controls.Button button = MakeActionBtn("忽略并保护", "#1E293B", "#6EE7B7", delegate
				{
					_engine.Config.ProtectedPaths.Add(f2.FullPath);
					_engine.SaveConfig();
					_selectedCleanupPaths.Remove(f2.FullPath);
					_engine.ReclassifyInMemory();
					UpdateHeaderStats();
					RebuildNav();
					RenderActiveTab();
				});
				button.Margin = new Thickness(0.0, 6.0, 0.0, 0.0);
				stackPanel11.Children.Add(button);
				Grid.SetColumn(stackPanel11, 3);
				grid2.Children.Add(stackPanel11);
				card.Child = grid2;
				stackPanel6.Children.Add(card);
			}
			ScrollViewer scrollViewer = new ScrollViewer();
			scrollViewer.VerticalScrollBarVisibility = ScrollBarVisibility.Auto;
			scrollViewer.Content = stackPanel6;
			ScrollViewer element = scrollViewer;
			Grid.SetRow(element, 2);
			grid.Children.Add(element);
			long bytes = (from f in cleanup.Findings
				where _selectedCleanupPaths.Contains(f.FullPath)
				group f by f.ItemId).Sum((IGrouping<string, CleanupFinding> g) => g.First().ReclaimBytes);
			Border border3 = new Border();
			border3.CornerRadius = new CornerRadius(12.0);
			border3.Background = UiTheme.InnerCardBg(GlassMode);
			border3.BorderBrush = UiTheme.BrushHex("#FFFFFF", 20);
			border3.BorderThickness = new Thickness(1.0);
			border3.Padding = new Thickness(14.0, 10.0, 14.0, 10.0);
			border3.Margin = new Thickness(0.0, 10.0, 0.0, 0.0);
			Border border4 = border3;
			DockPanel dockPanel2 = new DockPanel();
			StackPanel stackPanel12 = new StackPanel();
			stackPanel12.Orientation = System.Windows.Controls.Orientation.Horizontal;
			StackPanel stackPanel13 = stackPanel12;
			System.Windows.Controls.Button clearBtn = MakeActionBtn("清空勾选", "#1E293B", "#CBD5E1", delegate
			{
				_selectedCleanupPaths.Clear();
				foreach (List<Action<bool>> value in selectionViews.Values)
				{
					foreach (Action<bool> item5 in value)
					{
						item5(false);
					}
				}
				updateFooter();
			});
			stackPanel13.Children.Add(clearBtn);
			System.Windows.Controls.Button delBtn = MakeActionBtn(_recycleBusy ? "⏳ 正在移入回收站..." : string.Format("\ud83d\uddd1 安全移入 Windows 回收站 ({0})", _selectedCleanupPaths.Count), (_selectedCleanupPaths.Count > 0 && !_recycleBusy) ? "#E11D48" : "#334155", "#FFFFFF", async delegate
			{
				if (_selectedCleanupPaths.Count == 0 || _recycleBusy)
				{
					return;
				}
				_recycleBusy = true;
				List<string> targets = _selectedCleanupPaths.ToList();
				SetStatus(string.Format("正在后台安全移入回收站（共 {0} 项），界面保持响应...", targets.Count));
				RenderActiveTab();
				try
				{
					List<TransactionEntry> res = await Win32Desktop.MoveToRecycleBinAsync(targets);
					int okCnt = res.Count((TransactionEntry r) => r.Ok);
					_engine.RecordTransaction(new TransactionRecord
					{
						Id = Guid.NewGuid().ToString("N"),
						Timestamp = DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss"),
						Title = string.Format("清理雷达：安全移入回收站 ({0} 项)", okCnt),
						Type = "cleanup",
						Entries = res
					});
					_selectedCleanupPaths.Clear();
					_recycleBusy = false;
					await RefreshDataAsync();
					SetStatus(string.Format("已安全移入 Windows 回收站 {0} 项", okCnt));
				}
				finally
				{
					_recycleBusy = false;
				}
			});
			stackPanel13.Children.Add(delBtn);
			DockPanel.SetDock(stackPanel13, Dock.Right);
			dockPanel2.Children.Add(stackPanel13);
			TextBlock selectedLabel = new TextBlock
			{
				Text = string.Format("已勾选 {0} 项 · 预计释放 {1}", _selectedCleanupPaths.Count, FormatUtil.FormatBytes(bytes)),
				FontSize = 12.5,
				Foreground = System.Windows.Media.Brushes.White,
				VerticalAlignment = VerticalAlignment.Center
			};
			dockPanel2.Children.Add(selectedLabel);
			updateFooter = delegate
			{
				int count = _selectedCleanupPaths.Count;
				long bytes2 = (from f in cleanup.Findings
					where _selectedCleanupPaths.Contains(f.FullPath)
					group f by f.ItemId).Sum((IGrouping<string, CleanupFinding> g) => g.First().ReclaimBytes);
				selectedLabel.Text = string.Format("已勾选 {0} 项 · 预计释放 {1}", count, FormatUtil.FormatBytes(bytes2));
				clearBtn.Visibility = ((count <= 0) ? Visibility.Collapsed : Visibility.Visible);
				delBtn.IsEnabled = count > 0 && !_recycleBusy;
				if (!_recycleBusy)
				{
					delBtn.Content = "\ud83d\uddd1 安全移入 Windows 回收站 (" + count + ")";
				}
				delBtn.Background = UiTheme.BrushHex(delBtn.IsEnabled ? "#E11D48" : "#334155");
			};
			updateFooter();
			border4.Child = dockPanel2;
			Grid.SetRow(border4, 3);
			grid.Children.Add(border4);
			return grid;
		}

		private UIElement BuildLooseFilesAndUndoView()
		{
			Grid grid = new Grid();
			grid.ColumnDefinitions.Add(new ColumnDefinition
			{
				Width = new GridLength(1.2, GridUnitType.Star)
			});
			grid.ColumnDefinitions.Add(new ColumnDefinition
			{
				Width = new GridLength(0.85, GridUnitType.Star)
			});
			Grid grid2 = new Grid();
			grid2.Margin = new Thickness(0.0, 0.0, 14.0, 0.0);
			Grid grid3 = grid2;
			grid3.RowDefinitions.Add(new RowDefinition
			{
				Height = GridLength.Auto
			});
			grid3.RowDefinitions.Add(new RowDefinition
			{
				Height = new GridLength(1.0, GridUnitType.Star)
			});
			grid3.RowDefinitions.Add(new RowDefinition
			{
				Height = GridLength.Auto
			});
			Border border = new Border();
			border.CornerRadius = new CornerRadius(12.0);
			border.Background = UiTheme.CardBg(GlassMode);
			border.BorderBrush = UiTheme.BrushHex("#38BDF8", 45);
			border.BorderThickness = new Thickness(1.0);
			border.Padding = new Thickness(14.0, 10.0, 14.0, 10.0);
			border.Margin = new Thickness(0.0, 0.0, 0.0, 10.0);
			Border border2 = border;
			StackPanel stackPanel = new StackPanel();
			stackPanel.Children.Add(new TextBlock
			{
				Text = "仅归类散落文件（图片 / 表格文档 / 压缩包 / 抓包）",
				FontSize = 14.0,
				FontWeight = FontWeights.Bold,
				Foreground = System.Windows.Media.Brushes.White
			});
			stackPanel.Children.Add(new TextBlock
			{
				Text = "严格遵守你的规则：所有应用快捷方式 (.lnk/.url)、绿色软件 (.exe) 和现有项目文件夹都留在原生桌面占格子，绝不乱塞进文件夹！",
				FontSize = 11.0,
				Foreground = UiTheme.BrushHex("#94A3B8"),
				TextWrapping = TextWrapping.Wrap,
				Margin = new Thickness(0.0, 3.0, 0.0, 0.0)
			});
			border2.Child = stackPanel;
			Grid.SetRow(border2, 0);
			grid3.Children.Add(border2);
			System.Windows.Controls.Button runBtn = null;
			StackPanel stackPanel2 = new StackPanel();
			if (_loosePlan.Count == 0)
			{
				stackPanel2.Children.Add(new TextBlock
				{
					Text = "太干净了！桌面上目前没有散落的图片/文档/压缩包。",
					Foreground = UiTheme.BrushHex("#34D399"),
					Margin = new Thickness(10.0, 30.0, 10.0, 10.0)
				});
			}
			else
			{
				foreach (LooseFilePlanItem item2 in _loosePlan)
				{
					LooseFilePlanItem item = item2;
					Border row = new Border
					{
						CornerRadius = new CornerRadius(10.0),
						Background = (item.Selected ? UiTheme.BrushHex("#0E2942", 130) : UiTheme.InnerCardBg(GlassMode)),
						BorderBrush = (item.Selected ? UiTheme.BrushHex("#38BDF8", 75) : UiTheme.BrushHex("#FFFFFF", 16)),
						BorderThickness = new Thickness(1.0),
						Padding = new Thickness(10.0, 7.0, 10.0, 7.0),
						Margin = new Thickness(0.0, 0.0, 0.0, 6.0)
					};
					DockPanel dockPanel = new DockPanel();
					System.Windows.Controls.CheckBox cb = new System.Windows.Controls.CheckBox
					{
						IsChecked = item.Selected,
						VerticalAlignment = VerticalAlignment.Center,
						Margin = new Thickness(0.0, 0.0, 10.0, 0.0)
					};
					cb.Click += delegate
					{
						item.Selected = cb.IsChecked == true;
						row.Background = (item.Selected ? UiTheme.BrushHex("#0E2942", 130) : UiTheme.InnerCardBg(GlassMode));
						row.BorderBrush = (item.Selected ? UiTheme.BrushHex("#38BDF8", 75) : UiTheme.BrushHex("#FFFFFF", 16));
						int num2 = _loosePlan.Count((LooseFilePlanItem x) => x.Selected);
						runBtn.Content = "✨ 确认归类选中的 " + num2 + " 个散落文件";
						runBtn.Background = UiTheme.BrushHex((num2 > 0) ? "#0284C7" : "#334155");
					};
					DockPanel.SetDock(cb, Dock.Left);
					dockPanel.Children.Add(cb);
					TextBlock textBlock = new TextBlock();
					textBlock.Text = FormatUtil.FormatBytes(item.SizeBytes);
					textBlock.FontSize = 11.0;
					textBlock.Foreground = UiTheme.BrushHex("#94A3B8");
					textBlock.VerticalAlignment = VerticalAlignment.Center;
					TextBlock element = textBlock;
					DockPanel.SetDock(element, Dock.Right);
					dockPanel.Children.Add(element);
					StackPanel stackPanel3 = new StackPanel();
					StackPanel stackPanel4 = new StackPanel();
					stackPanel4.Orientation = System.Windows.Controls.Orientation.Horizontal;
					StackPanel stackPanel5 = stackPanel4;
					stackPanel5.Children.Add(new Border
					{
						CornerRadius = new CornerRadius(4.0),
						Background = UiTheme.BrushHex((item.FileTypeLabel == "压缩包") ? "#F59E0B" : "#38BDF8", 45),
						Padding = new Thickness(5.0, 1.0, 5.0, 1.0),
						Margin = new Thickness(0.0, 0.0, 7.0, 0.0),
						Child = new TextBlock
						{
							Text = (item.FileTypeLabel ?? "散落文件"),
							FontSize = 10.0,
							FontWeight = FontWeights.SemiBold,
							Foreground = UiTheme.BrushHex((item.FileTypeLabel == "压缩包") ? "#FCD34D" : "#7DD3FC")
						}
					});
					stackPanel5.Children.Add(new TextBlock
					{
						Text = item.ItemName,
						FontSize = 12.0,
						FontWeight = FontWeights.SemiBold,
						Foreground = System.Windows.Media.Brushes.White
					});
					stackPanel3.Children.Add(stackPanel5);
					stackPanel3.Children.Add(new TextBlock
					{
						Text = "→  桌面\\" + item.TargetFolderName + "\\" + item.ItemName,
						FontSize = 10.5,
						Foreground = UiTheme.BrushHex("#7DD3FC"),
						Margin = new Thickness(0.0, 2.0, 0.0, 0.0)
					});
					dockPanel.Children.Add(stackPanel3);
					row.Child = dockPanel;
					stackPanel2.Children.Add(row);
				}
			}
			ScrollViewer scrollViewer = new ScrollViewer();
			scrollViewer.VerticalScrollBarVisibility = ScrollBarVisibility.Auto;
			scrollViewer.Content = stackPanel2;
			ScrollViewer element2 = scrollViewer;
			Grid.SetRow(element2, 1);
			grid3.Children.Add(element2);
			int num = _loosePlan.Count((LooseFilePlanItem x) => x.Selected);
			Border border3 = new Border();
			border3.CornerRadius = new CornerRadius(12.0);
			border3.Background = UiTheme.InnerCardBg(GlassMode);
			border3.Padding = new Thickness(12.0, 9.0, 12.0, 9.0);
			border3.Margin = new Thickness(0.0, 10.0, 0.0, 0.0);
			Border border4 = border3;
			DockPanel dockPanel2 = new DockPanel();
			runBtn = MakeActionBtn(string.Format("✨ 确认归类选中的 {0} 个散落文件", num), (num > 0 && !_recycleBusy) ? "#0284C7" : "#334155", "#FFFFFF", async delegate
			{
				if (_recycleBusy) return;
				List<LooseFilePlanItem> chosen = _loosePlan.Where((LooseFilePlanItem x) => x.Selected).ToList();
				if (chosen.Count == 0)
				{
					try
					{
						await RefreshDataAsync();
						if (_loosePlan.Count == 0)
						{
							SetStatus("桌面当前没有需要归类的散落图片/文档/压缩包");
						}
					}
					catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Cleanup.BuildLooseFilesAndUndoView", diagEx); }
					return;
				}
				_recycleBusy = true;
				try
				{
					List<string> createdFolders = chosen.Select((LooseFilePlanItem p) => p.TargetFolderName).Distinct(StringComparer.OrdinalIgnoreCase).ToList();
					SetStatus(string.Format("正在归类 {0} 个散落文件，请稍候...", chosen.Count));
					TransactionRecord rec2 = await Task.Run(() => _engine.ExecuteLooseFileMoves(chosen, string.Format("散落文件归类 ({0} 项)", chosen.Count)));
					int movedOk = rec2.Entries.Count((TransactionEntry e) => e.Ok);
					int moveFailed = rec2.Entries.Count((TransactionEntry e) => !e.Ok);
					TransactionEntry errEntry = rec2.Entries.FirstOrDefault((TransactionEntry e) => !e.Ok);
					for (int wait = 0; wait < 8; wait++)
					{
						await Task.Delay(200);
						List<NativeIconInfo> live = Win32Desktop.ReadNativeDesktopIcons();
						if (live.Count == 0)
						{
							break;
						}
						HashSet<string> lbls = new HashSet<string>(live.Select((NativeIconInfo x) => x.Label.Trim()), StringComparer.OrdinalIgnoreCase);
						if (createdFolders.All((string f) => lbls.Contains(f)))
						{
							break;
						}
					}
					_recycleBusy = false;
					await RefreshDataAsync();
					if (moveFailed > 0)
					{
						string text = string.Format("成功归类 {0} 个，{1} 个移动失败（可能正被其他程序占用）：{2}", movedOk, moveFailed, (errEntry != null) ? errEntry.Error : "文件被占用");
						SetStatus(text);
						System.Windows.MessageBox.Show(this, text, "散落文件归类提示", MessageBoxButton.OK, MessageBoxImage.Exclamation);
					}
					else
					{
						SetStatus(string.Format("已归类 {0} 个散落文件，右侧可随时一键撤销", movedOk));
					}
				}
				catch (Exception ex)
				{
					SetStatus("散落文件归类出错：" + ex.Message);
				}
				finally
				{
					_recycleBusy = false;
				}
			});
			DockPanel.SetDock(runBtn, Dock.Right);
			dockPanel2.Children.Add(runBtn);
			dockPanel2.Children.Add(new TextBlock
			{
				Text = "整理完可直接回「桌面分区画布」点应用排齐原生图标",
				FontSize = 11.0,
				Foreground = UiTheme.BrushHex("#94A3B8"),
				VerticalAlignment = VerticalAlignment.Center
			});
			border4.Child = dockPanel2;
			Grid.SetRow(border4, 2);
			grid3.Children.Add(border4);
			Grid.SetColumn(grid3, 0);
			grid.Children.Add(grid3);
			Border border5 = new Border();
			border5.CornerRadius = new CornerRadius(14.0);
			border5.Background = UiTheme.CardBg(GlassMode);
			border5.BorderBrush = UiTheme.BrushHex("#FFFFFF", 20);
			border5.BorderThickness = new Thickness(1.0);
			border5.Padding = new Thickness(14.0);
			Border border6 = border5;
			Grid grid4 = new Grid();
			grid4.RowDefinitions.Add(new RowDefinition
			{
				Height = GridLength.Auto
			});
			grid4.RowDefinitions.Add(new RowDefinition
			{
				Height = new GridLength(1.0, GridUnitType.Star)
			});
			TextBlock textBlock2 = new TextBlock();
			textBlock2.Text = "\ud83d\udd52 操作日志 & 后悔药撤销栈";
			textBlock2.FontSize = 13.5;
			textBlock2.FontWeight = FontWeights.Bold;
			textBlock2.Foreground = System.Windows.Media.Brushes.White;
			textBlock2.Margin = new Thickness(0.0, 0.0, 0.0, 10.0);
			TextBlock element3 = textBlock2;
			Grid.SetRow(element3, 0);
			grid4.Children.Add(element3);
			StackPanel stackPanel6 = new StackPanel();
			List<TransactionRecord> list = _engine.LoadTransactions();
			if (list.Count == 0)
			{
				stackPanel6.Children.Add(new TextBlock
				{
					Text = "暂无操作记录，后续所有归类与清理都会自动记录在此，随时可撤销。",
					FontSize = 11.5,
					Foreground = UiTheme.BrushHex("#64748B"),
					TextWrapping = TextWrapping.Wrap
				});
			}
			else
			{
				foreach (TransactionRecord item3 in list)
				{
					TransactionRecord rec = item3;
					Border border7 = new Border();
					border7.CornerRadius = new CornerRadius(10.0);
					border7.Background = UiTheme.InnerCardBg(GlassMode);
					border7.BorderBrush = UiTheme.BrushHex("#FFFFFF", 16);
					border7.BorderThickness = new Thickness(1.0);
					border7.Padding = new Thickness(10.0, 8.0, 10.0, 8.0);
					border7.Margin = new Thickness(0.0, 0.0, 0.0, 8.0);
					Border border8 = border7;
					DockPanel dockPanel3 = new DockPanel();
					if (rec.Undone)
					{
						TextBlock textBlock3 = new TextBlock();
						textBlock3.Text = "已撤销";
						textBlock3.FontSize = 10.5;
						textBlock3.Foreground = UiTheme.BrushHex("#34D399");
						textBlock3.VerticalAlignment = VerticalAlignment.Center;
						TextBlock element4 = textBlock3;
						DockPanel.SetDock(element4, Dock.Right);
						dockPanel3.Children.Add(element4);
					}
					else if (rec.Type != "cleanup")
					{
						System.Windows.Controls.Button element5 = MakeActionBtn("↩ 一键撤销", "#78350F", "#FDE68A", async delegate
						{
							if (_recycleBusy) return;
							_recycleBusy = true;
							try
							{
								string msg = await Task.Run(() => _engine.UndoTransaction(rec.Id));
								_recycleBusy = false;
								await RefreshDataAsync();
								SetStatus(msg);
							}
							catch (Exception ex)
							{
								SetStatus("撤销操作出错：" + ex.Message);
							}
							finally
							{
								_recycleBusy = false;
							}
						});
						DockPanel.SetDock(element5, Dock.Right);
						dockPanel3.Children.Add(element5);
					}
					StackPanel stackPanel7 = new StackPanel();
					stackPanel7.Children.Add(new TextBlock
					{
						Text = rec.Title,
						FontSize = 12.0,
						FontWeight = FontWeights.SemiBold,
						Foreground = System.Windows.Media.Brushes.White,
						TextTrimming = TextTrimming.CharacterEllipsis
					});
					stackPanel7.Children.Add(new TextBlock
					{
						Text = rec.Timestamp,
						FontSize = 10.0,
						Foreground = UiTheme.BrushHex("#64748B"),
						Margin = new Thickness(0.0, 2.0, 0.0, 0.0)
					});
					dockPanel3.Children.Add(stackPanel7);
					border8.Child = dockPanel3;
					stackPanel6.Children.Add(border8);
				}
			}
			ScrollViewer scrollViewer2 = new ScrollViewer();
			scrollViewer2.VerticalScrollBarVisibility = ScrollBarVisibility.Auto;
			scrollViewer2.Content = stackPanel6;
			ScrollViewer element6 = scrollViewer2;
			Grid.SetRow(element6, 1);
			grid4.Children.Add(element6);
			border6.Child = grid4;
			Grid.SetColumn(border6, 1);
			grid.Children.Add(border6);
			return grid;
		}

		private UIElement BuildStorageMapView()
		{
			List<DesktopItem> list = (from i in FilterBySearch(_engine.LatestSnapshot.Items.Where((DesktopItem i) => i.SizeBytes > 0))
				orderby i.SizeBytes descending
				select i).Take(35).ToList();
			long num = ((list.Count > 0) ? list[0].SizeBytes : 1);
			long num2 = Math.Max(1L, _engine.LatestSnapshot.TotalSizeBytes);
			StackPanel stackPanel = new StackPanel();
			stackPanel.Children.Add(new TextBlock
			{
				Text = string.Format("桌面磁盘空间占用 Top {0}（总计 {1}）", list.Count, FormatUtil.FormatBytes(num2)),
				FontSize = 14.0,
				FontWeight = FontWeights.Bold,
				Foreground = System.Windows.Media.Brushes.White,
				Margin = new Thickness(0.0, 0.0, 0.0, 12.0)
			});
			for (int j = 0; j < list.Count; j++)
			{
				DesktopItem item = list[j];
				double num3 = Math.Max(0.02, (double)item.SizeBytes / (double)num);
				double num4 = (double)item.SizeBytes / (double)num2 * 100.0;
				string hex = ((j < 3) ? "#F43F5E" : ((j < 8) ? "#F59E0B" : "#38BDF8"));
				Border border = new Border();
				border.CornerRadius = new CornerRadius(11.0);
				border.Background = UiTheme.CardBg(GlassMode);
				border.BorderBrush = UiTheme.BrushHex("#FFFFFF", 16);
				border.BorderThickness = new Thickness(1.0);
				border.Padding = new Thickness(12.0, 8.0, 12.0, 8.0);
				border.Margin = new Thickness(0.0, 0.0, 0.0, 7.0);
				Border border2 = border;
				Grid grid = new Grid();
				grid.ColumnDefinitions.Add(new ColumnDefinition
				{
					Width = GridLength.Auto
				});
				grid.ColumnDefinitions.Add(new ColumnDefinition
				{
					Width = new GridLength(1.0, GridUnitType.Star)
				});
				grid.ColumnDefinitions.Add(new ColumnDefinition
				{
					Width = GridLength.Auto
				});
				FrameworkElement frameworkElement = BuildSmallItemIcon(item, 30.0);
				frameworkElement.Margin = new Thickness(0.0, 0.0, 10.0, 0.0);
				Grid.SetColumn(frameworkElement, 0);
				grid.Children.Add(frameworkElement);
				StackPanel stackPanel2 = new StackPanel();
				stackPanel2.VerticalAlignment = VerticalAlignment.Center;
				StackPanel stackPanel3 = stackPanel2;
				DockPanel dockPanel = new DockPanel();
				TextBlock textBlock = new TextBlock();
				textBlock.Text = FormatUtil.FormatBytes(item.SizeBytes) + (item.SizeApprox ? "+" : "");
				textBlock.FontSize = 12.0;
				textBlock.FontWeight = FontWeights.Bold;
				textBlock.Foreground = UiTheme.BrushHex("#7DD3FC");
				TextBlock element = textBlock;
				DockPanel.SetDock(element, Dock.Right);
				dockPanel.Children.Add(element);
				dockPanel.Children.Add(new TextBlock
				{
					Text = item.Name,
					FontSize = 12.5,
					FontWeight = FontWeights.SemiBold,
					Foreground = System.Windows.Media.Brushes.White
				});
				stackPanel3.Children.Add(dockPanel);
				Border border3 = new Border();
				border3.Height = 6.0;
				border3.CornerRadius = new CornerRadius(3.0);
				border3.Background = UiTheme.BrushHex("#FFFFFF", 16);
				border3.Margin = new Thickness(0.0, 5.0, 0.0, 4.0);
				Border border4 = border3;
				border4.Child = new Border
				{
					HorizontalAlignment = System.Windows.HorizontalAlignment.Left,
					Width = Math.Max(14.0, num3 * 520.0),
					CornerRadius = new CornerRadius(3.0),
					Background = UiTheme.BrushHex(hex)
				};
				stackPanel3.Children.Add(border4);
				stackPanel3.Children.Add(new TextBlock
				{
					Text = string.Format("占比 {0:0.0}% · {1} · 距上次修改 {2} 天", num4, (item.Kind == "directory") ? (item.FileCount + " 文件") : item.Extension, item.DaysSinceModified),
					FontSize = 10.5,
					Foreground = UiTheme.BrushHex("#94A3B8")
				});
				Grid.SetColumn(stackPanel3, 1);
				grid.Children.Add(stackPanel3);
				StackPanel stackPanel4 = new StackPanel();
				stackPanel4.Orientation = System.Windows.Controls.Orientation.Horizontal;
				stackPanel4.VerticalAlignment = VerticalAlignment.Center;
				stackPanel4.Margin = new Thickness(12.0, 0.0, 0.0, 0.0);
				StackPanel stackPanel5 = stackPanel4;
				stackPanel5.Children.Add(MakeActionBtn("打开", "#1E293B", "#E2E8F0", delegate
				{
					try
					{
						Win32Desktop.OpenPath(item.FullPath);
					}
					catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Cleanup.BuildStorageMapView", diagEx); }
				}));
				stackPanel5.Children.Add(MakeActionBtn("定位", "#1E293B", "#FDE68A", delegate
				{
					Win32Desktop.RevealInExplorer(item.FullPath);
				}));
				if (!item.IsProtected && !item.IsSelfProject)
				{
					stackPanel5.Children.Add(MakeActionBtn("回收站", "#7F1D1D", "#FECACA", async delegate
					{
						if (_recycleBusy)
						{
							return;
						}
						_recycleBusy = true;
						SetStatus("正在将「" + item.Name + "」移入回收站...");
						try
						{
							bool ok = (await Win32Desktop.MoveToRecycleBinAsync(new string[1] { item.FullPath })).Any((TransactionEntry r) => r.Ok);
							_recycleBusy = false;
							await RefreshDataAsync();
							SetStatus(ok ? ("已移入回收站：" + item.Name) : ("移入回收站失败（可能正被程序占用）：" + item.Name));
						}
						finally
						{
							_recycleBusy = false;
						}
					}));
				}
				Grid.SetColumn(stackPanel5, 2);
				grid.Children.Add(stackPanel5);
				border2.Child = grid;
				stackPanel.Children.Add(border2);
			}
			ScrollViewer scrollViewer = new ScrollViewer();
			scrollViewer.VerticalScrollBarVisibility = ScrollBarVisibility.Auto;
			scrollViewer.Content = stackPanel;
			return scrollViewer;
		}

    }
}
