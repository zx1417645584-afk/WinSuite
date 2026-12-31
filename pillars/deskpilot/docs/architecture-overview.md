# DeskPilot 架构总览

## 1. 进程与窗口拓扑

```mermaid
flowchart TD
  H["deskpilot-host.exe · 纯 Rust 常驻主宿主（托盘 / 全局热键 / Watchdog 崩溃还原 / Named Pipe IPC）"] --> Z["zones.rs + deskpilot-glass (DComp 穿透分区框 & 光学液态玻璃)"]
  H --> T["topbar_capsule.rs / dock/ / island/ (顶部系统条 / 悬浮 Dock / 灵动岛)"]
  H --> F["control_center.rs / launchpad.rs / organizer.rs / widgets/ / custom_widget.rs"]
  H --> Q["radial_menu.rs (Alt+W) / screenshot_translate/ (Alt+Q OCR+AI) / clipboard.rs / quick_search.rs"]
  H --> TB["taskbar.rs (原生任务栏美化 + 自适应对比度) / watcher.rs (KnownFolder 守护)"]
  H --> WPG["wallpaper_guard.rs -> deskpilot-wallpaper.exe (纯 Rust 4K/Scene/Video/Web 壁纸 + SHM 帧同步)"]
  H -. "按需唤起 / 关窗即退" .-> C["DeskPilot.exe --console-host (.NET 8 WPF 控制台)"]
  C --> M["MainWindow.cs (分区蓝图 / 壁纸中心 / 创意工坊 / 清理卸载 / 软件无损搬家 / AI 翻译设置)"]
  M --> WS["WorkshopService.cs (工坊 SSR 预览 / GIF 解码 / 静默 SteamCMD)"]
```

## 2. 目录分层规范

| 目录 / 模块 | 架构层 | 职责说明 | 允许依赖 |
| --- | --- | --- | --- |
| `rust/` | 纯 Rust 原生层（`rust`） | 零外部运行时依赖：`deskpilot-host.exe`（常驻宿主：托盘/分区框/顶部系统条/Dock/灵动岛/剪贴板/秒搜/径向菜单/截屏OCR翻译/任务栏美化/文件守护/看门狗）、`deskpilot-core`（`DeskPilot.NativeCore.dll`）、`deskpilot-glass`（`DeskPilot.NativeGlass.dll`）、`deskpilot-scan`（`DeskPilot.NativeScan.dll`）、`deskpilot-wallpaper.exe`、`deskpilot-setup.exe` | 仅 Windows 系统 API |
| `src/Core/` | 基础设施层（`core`） | 缓存预算（`BitmapCache`）、`[LibraryImport]` 原生 DLL 桥接、`System.Text.Json` 兼容层、系统状态合并（`SystemStateMonitor`）、原生 CsWinRT OCR/SMTC、AI 翻译、WASAPI 音频频谱、极坐标与隐藏状态机、诊断日志 | 仅 .NET 8 / WPF 基类，**禁止依赖业务引擎与 UI 窗口** |
| `src/Models.cs` | 数据契约层（`models`） | 全项目配置与领域 DTO、原子 JSON 存储（`JsonStore`） | 仅 .NET 基类，**禁止依赖 UI 窗口与业务服务** |
| `src/Win32Desktop.cs`, `src/IconService.cs` | 系统互操作层（`os`） | Win32 P/Invoke、`SysListView32` 图标操控、Shell CLSID 图标提取、回收站、桌面贴底层 | `core`、`models` |
| `src/DesktopEngine.cs`, `src/Engine/`, `src/UninstallerEngine.cs`, `src/AutoWatcherDaemon.cs` | 业务引擎层（`engine`） | 桌面分类/网格排布/体检归档、任务栏自适应对比度、软件卸载与垃圾扫描、后台自动入区守护 | `core`、`models`、`os`（**禁止引用 UI 窗口类**） |
| `src/Wallpaper/`, `src/WallpaperEngineController.cs`, `src/NativeWallpaperEngine.cs` | 壁纸与工坊层（`wallpaper`） | 双引擎壁纸调度、导入关联、动效参数、创意工坊浏览/动图解码/静默 SteamCMD | `core`、`models`、`os`（**禁止引用 `MainWindow` UI 控件**） |
| `src/UI/`, `src/MainWindow.cs`, `src/UiTheme.cs`, `src/*Window.cs` | 表现层（`ui`） | 控制台分部视图、Liquid Glass 材质与 GPU HLSL 折射着色器、分区框、顶部系统条、Dock、灵动岛、小组件、截屏翻译浮窗 | 全部下层 |
| `src/Program.cs` | 组合根（`host`） | 生命周期、托盘、全局热键、异常兜底还原、Explorer 重启重建 | 全部层 |
| `rust/deskpilot-setup/` | 安装器层 | 纯 Rust 多线程自解压单文件安装器（`DP_RUST_SETUP_V1` 尾置载荷 + 轻量 `Uninstall.exe`），支持轻量版与完整版 | 独立编译 |
| `tests/` | 隔离测试层 | 无桌面副作用的沙箱回归与性能测试（支持 `--filter` 分模块执行） | 引用全量 `src/` |

## 3. 公共技术与资源基线
- **编译方式**：按需控制台使用 `.NET 8 LTS`（`net8.0-windows10.0.19041.0`，C# 12 WPF + CsWinRT + `[LibraryImport]`）经 `DeskPilot.csproj` 编译；全部原生二进制与加速 DLL（`DeskPilot.NativeCore.dll`、`DeskPilot.NativeGlass.dll`、`DeskPilot.NativeScan.dll`、`deskpilot-host.exe`、`deskpilot-wallpaper.exe`、`deskpilot-setup.exe`）统一由 `scripts/build-rust.ps1`（Cargo Edition 2024 离线 Release LTO）构建，彻底移除 C++20/MSVC/CMake 与 `.NET Framework 4.x csc.exe` 构建链。所有 `src/**/*.cs` 须登记在 `docs/module-index.md`（由 `scripts/audit-boundaries.ps1` 强制检查）。
- **内存与缓存预算（`src/Core/BitmapCache.cs`）**：
  - 桌面图标 `Desktop`: 12 MiB（隐藏 45 秒后缩至 3 MiB）
  - 软件图标 `Apps`: 8 MiB（隐藏 45 秒后清零）
  - 本地壁纸封面 `Covers`: 24 MiB（隐藏 45 秒后缩至 2 MiB）
  - 工坊缩略图 `WorkshopCovers`: 12 MiB（隐藏 45 秒后清零至 0 B；预览动图帧关闭即清，永不进缓存）
- **45 秒托盘休眠**：`MainWindow` 隐藏 45 秒后释放页面视觉树引用、清空工坊页与软件列表缓存，并触发一次静默磁盘残片巡检（下载进行中自动避让）。
- **大文件演进策略**：超千行核心文件统一以 `partial class` 按职责拆分至 `src/Core/`、`src/Engine/`、`src/Wallpaper/` 或 `src/UI/` 子模块，避免单文件持续膨胀。
