---
name: deskpilot-ui-maintenance
description: >-
  DeskPilot UI 主题、虚拟化列表、清理体检、软件卸载与内存休眠专题：负责 WPF 玻璃/日间主题适配、
  WallpaperGrid 虚拟化、BitmapCache 分级预算、45 秒托盘休眠释放与清理/卸载异步取消控制。
  修改 MainWindow 页面、主题配色、缓存预算或清理卸载模块时激活。
---

# UI 表现层、清理维护与内存休眠规范

## 1. 核心入口
- UI 编码规范与组件工厂速查：`docs/ui-conventions.md`
- 主窗口框架与导航：`src/MainWindow.cs`、`src/UI/MainWindow.Navigation.cs`
- 公共控件与设置页积木：`src/UI/MainWindow.Controls.cs`、`src/UI/MainWindow.Settings.Primitives.cs`
- 主题色板与日间模式适配：`src/UiTheme.cs`
- 虚拟化壁纸网格：`src/UI/WallpaperGrid.cs`
- 卸载与系统维护页面：`src/UI/MainWindow.Maintenance.cs`
- 卸载与垃圾扫描引擎：`src/UninstallerEngine.cs`
- 分级位图缓存预算：`src/Core/BitmapCache.cs`
- 系统前台遮挡/电源合并：`src/Core/SystemStateMonitor.cs`

## 2. 不可违背的体验与性能红线
1. **虚拟化与绑定更新**：`WallpaperGrid` 只创建可见行及上下相邻行（约 ≤24 张卡片）；切换当前壁纸时通过 `INotifyPropertyChanged` 与 WPF Binding 原地更新，严禁因选中变更重建整棵卡片视觉树（由 `tests/PerformanceTests.cs` 守护）。
2. **45 秒托盘休眠回收**：窗口隐藏 45 秒后（且无进行中的维护、清理、壁纸切换或工坊下载任务）必须释放页面引用、清空软件与工坊列表，并调用 `ImageResources.TrimHidden()`（将 `Apps` 与 `WorkshopCovers` 清零，`Desktop` 缩至 3 MiB，`Covers` 缩至 2 MiB）。
3. **可取消扫描与不可中断文件事务**：离开维护页或隐藏窗口时取消软件/垃圾扫描（`CancellationToken`），但已启动的文件移动/回收站操作不得随页面关闭被中途打断。
4. **日间模式一致性**：任何新建卡片或弹窗若支持晴空白玉主题，构造完成后须调用 `UiTheme.ApplyGlassControlStyles` 与 `HarmonizeDayModeTree`，并对需压在封面上的深色角标加 `Tag = "KeepOverWallpaper"` 防止被反色。
5. **安全清理原则**：桌面体检雷达默认 0 自动勾选，删除文件一律安全移入 Windows 回收站并保留操作记录可撤销。
