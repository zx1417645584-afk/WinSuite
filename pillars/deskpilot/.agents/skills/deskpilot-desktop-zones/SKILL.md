---
name: deskpilot-desktop-zones
description: >-
  DeskPilot 桌面分区与系统原生入口专题：负责 SysListView32 图标坐标操控、默认分区与 system 分类、
  VSync 丝滑拖动、顶部系统原生小图标玻璃条、Explorer 刷新防乱序与后台自动入区守护。修改桌面排布、
  分区框、顶部小图标条、回收站或守护逻辑时激活。
---

# 桌面空间分区与原生系统入口规范

## 1. 核心入口
- 分区配置、扫描、分类、排布与清理引擎：`src/DesktopEngine.cs`、`src/Engine/`
- Win32 桌面图标坐标、回收站与 `HideDesktopIcons`：`src/Win32Desktop.cs`
- 贴底穿透分区框与 VSync 拖动：`src/ZoneFrameWindow.cs`
- 顶部居中系统原生小图标玻璃条：`src/TopSystemBarWindow.cs`
- Shell CLSID 图标提取：`src/IconService.cs`
- 后台自动入区与散落归档守护：`src/AutoWatcherDaemon.cs`

## 2. 不可违背的架构红线
1. **Explorer 刷新防打乱坐标**：调用 `Win32Desktop.SetNativeSystemIconsHidden` 修改注册表并刷新桌面之前，必须先快照全部图标 `(X, Y)` 坐标并在刷新后立即原地恢复，同时在 `src/Program.cs` 中触发一次异步分区对齐，绝不允许启动或切换顶部条导致桌面图标全部重排到左侧。
2. **系统图标显隐 100% 可逆**：隐藏 Windows 原生 5 大图标（此电脑、用户文件夹、回收站、控制面板、网络）前必须将原注册表值备份到 `TopSystemBar.OriginalIconStates`；关闭顶部条、正常退出（`ExitApplication`）及异常崩溃（`EmergencyRestoreOsState`）均必须 100% 还原。
3. **禁止跨进程发送 `WM_SETREDRAW(0)` 给 `explorer.exe`**：若发送方异常退出会导致系统桌面停止重绘。
4. **VSync 零卡顿拖动**：`ZoneDragHandleWindow` 的 `MouseMove` 只做 $O(1)$ 光标坐标采样（免疫 1000Hz 高回报率鼠标）；位置更新绑定 `CompositionTarget.Rendering` 并用 `BeginDeferWindowPos / DeferWindowPos / EndDeferWindowPos` 原子移动；松手走 145ms `CubicEase` 吸附并在后台线程异步提交图标排布，绝不在 `MouseMove` 同步调用 `ApplySingleZoneIconsLive`。
5. **Shell 虚拟路径图标提取**：`shell:::{GUID}` 不能走 `File.Exists` 检查，必须通过 `IconService.GetShellClsidIcon`（`IShellItemImageFactory` + `SHGetStockIconInfo` 兜底）提取 64×64 高清图标。
6. **顶部小图标条与缩略图联动**：当顶部条启用且隐藏桌面重复系统大图标、`system` 分区图标数为 0 时，桌面与分区画布缩略图均隐藏空 `system` 框，切回原生大图标模式后自动恢复显示。
