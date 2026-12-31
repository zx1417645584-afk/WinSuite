# DeskPilot 场景速查索引（Module Index）

> 单一文件定位索引：按「我要改什么 / 查什么」直达对应源码文件，避免全仓库盲搜；UI 组件复用与编码规范见 `docs/ui-conventions.md`。
> 本索引由 `scripts/audit-boundaries.ps1` 自动校验，确保 `src/` 下所有源码文件零遗漏。

## 1. 桌面分区、图标与系统入口

| 场景（我要改什么 / 查什么） | 直达文件 |
| --- | --- |
| 默认分区定义、关键词规则、配置迁移与自适应尺寸 | `src/DesktopEngine.cs` |
| 桌面扫描、增量入区、空位压缩与系统虚拟图标拾取 | `src/Engine/DesktopEngine.Scanner.cs` |
| 文件类型、目录内容、URL/PE 元数据与分区分类规则 | `src/Engine/DesktopEngine.Classify.cs` |
| 桌面网格像素坐标计算、单区实时移动、应用排布与还原 | `src/Engine/DesktopEngine.Layout.cs` |
| 散落文件归档、6 大体检雷达、撤销事务栈与 AI 建议 | `src/Engine/DesktopEngine.Cleanup.cs` |
| 原生 `SysListView32` 坐标读写、桌面贴底层与 Z-Order 同步、快捷方式/PE 元数据、回收站与隐藏/还原系统大图标 | `src/Win32Desktop.cs`, `src/Engine/Win32Desktop.Overlays.cs`, `src/Engine/Win32Desktop.Icons.cs`, `src/Engine/Win32Desktop.Shell.cs` |
| 桌面分区边框渲染与 VSync 丝滑拖动 / 弹性吸附 | `src/ZoneFrameWindow.cs`, `src/UI/ZoneDragHandleWindow.cs` |
| 顶部居中系统原生小图标玻璃条（主体生命周期、视觉/液态玻璃渲染、波浪动画与旋转命中） | `src/TopSystemBarWindow.cs`, `src/UI/TopSystemBarWindow.Visuals.cs`, `src/UI/TopSystemBarWindow.Motion.cs` |
| 顶部系统条配置面板 UI | `src/UI/MainWindow.TopSystemBar.cs` |
| 双击空白桌面快速隐藏/空闲自动隐藏策略状态机与鼠标钩子服务 | `src/Core/DesktopIconHidePolicy.cs`, `src/UI/DesktopQuickHideService.cs` |
| Shell CLSID 图标、软件小图标与缩略图提取 | `src/IconService.cs` |
| 后台新装应用自动入区、散落文件冷静期归档 | `src/AutoWatcherDaemon.cs` |
| 控制台外壳、导航调度、刷新与 45 秒托盘休眠 | `src/MainWindow.cs`, `src/UI/MainWindow.Navigation.cs` |
| 分区画布页（蓝图主画布、顶部条/Dock 叠加层、右侧分区检查器与快捷条） | `src/UI/MainWindow.Zones.cs`, `src/UI/MainWindow.Zones.BlueprintOverlays.cs`, `src/UI/MainWindow.Zones.Inspector.cs` |
| 设置工作台（侧栏导航与搜索、通用设计积木、各模块聚焦设置页、剪贴板与秒搜设置） | `src/UI/MainWindow.Settings.cs`, `src/UI/MainWindow.Settings.Primitives.cs`, `src/UI/MainWindow.Settings.Sections.cs`, `src/UI/MainWindow.Settings.Productivity.cs` |
| 清理/归类/空间页、美化页、小组件页、守护与 AI 页、公共控件 | `src/UI/MainWindow.Cleanup.cs`, `src/UI/MainWindow.Beauty.cs`, `src/UI/MainWindow.Widgets.cs`, `src/UI/MainWindow.AutoWatchAi.cs`, `src/UI/MainWindow.Controls.cs` |

## 2. 桌面美化、液态玻璃、小组件与交互浮窗

| 场景（我要改什么 / 查什么） | 直达文件 |
| --- | --- |
| 应用入口、全局热键唤起、按需控制台子进程 (`--console-host`)、纯 Win32 托盘与屏幕/电源助手、美化同步、Explorer 重启恢复、崩溃还原系统状态 | `src/Program.cs`, `src/UI/Program.Hotkeys.cs`, `src/UI/Program.TrayAndBeauty.cs`, `src/UI/Program.ConsoleHost.cs`, `src/Core/NativeTrayIcon.cs`, `src/Core/ConsoleHostIpc.cs` |
| 底部悬浮 Dock 栏（主体、视觉/液态玻璃渲染、物理波浪与交互执行）、窗口激活链接器与脱钩 Shell/父进程重挂启动器 | `src/DockBarWindow.cs`, `src/UI/DockBarWindow.Visuals.cs`, `src/UI/DockBarWindow.Interaction.cs`, `src/Core/RunningAppLinker.cs`, `src/Core/DetachedProcessLauncher.cs` |
| 原生任务栏透明/磨砂/居中图标、自动隐藏唤醒、P/Invoke 与自适应对比度检测；WinRust 原生/双模式兼容层 | `src/TaskbarBeautifier.cs`, `src/Engine/TaskbarBeautifier.Interop.cs`, `src/Engine/TaskbarBeautifier.RevealAndAutoHide.cs`, `src/Engine/TaskbarBeautifier.AdaptiveContrast.cs`, `src/Core/WinRustCompat.cs` |
| Lume Liquid Glass 玻璃质感渲染器、实时 GPU HLSL (`ps_2_0`) 折射着色器与共享壁纸纹理枢纽 | `src/UI/LiquidGlassChrome.cs`, `src/UI/LiquidGlassChrome.SurfaceHost.cs`, `src/UI/WallpaperRefractionSampler.cs`, `src/UI/WallpaperRefractionSampler.Capture.cs`, `src/UI/LiquidGlassShaderEffect.cs`, `src/UI/SharedWallpaperTextureHub.cs` |
| 纯 Rust 原生热区 DLL 与 .NET 8 `[LibraryImport]` 桥接（Raw Input / 图标 / WinRT SMTC / QuickJS / 光学液态玻璃 + DirectComposition / 空间折叠 / 并行扫描核 / 常驻宿主全套浮层、全局零重叠与磁吸拼缝引擎、Bento 积木编辑态 `Alt+E` 与空间分区、可缩放内置/自定义小组件、CJK IME 与壁纸守护） | `src/Core/NativeCoreInterop.cs`, `src/Core/NativeGlassInterop.cs`, `src/Core/NativeScanInterop.cs`, `rust/deskpilot-core/src/lib.rs`, `rust/deskpilot-glass/src/lib.rs`, `rust/deskpilot-glass/src/spatial_fold.rs`, `rust/deskpilot-scan/src/lib.rs`, `rust/deskpilot-host/src/main.rs`, `rust/deskpilot-host/src/host_wnd.rs`, `rust/deskpilot-host/src/desktop_layout.rs`, `rust/deskpilot-host/src/dock.rs`, `rust/deskpilot-host/src/island.rs`, `rust/deskpilot-host/src/control_center.rs`, `rust/deskpilot-host/src/launchpad.rs`, `rust/deskpilot-host/src/organizer.rs`, `rust/deskpilot-host/src/desktop_snapshot/mod.rs`, `rust/deskpilot-host/src/spatial_zones/mod.rs`, `rust/deskpilot-host/src/spatial_zones/bento_grid.rs`, `rust/deskpilot-host/src/spatial_zones/drag_ghost.rs`, `rust/deskpilot-host/src/spatial_zones/scan.rs`, `rust/deskpilot-host/src/spatial_zones/render.rs`, `rust/deskpilot-host/src/spatial_zones/interact.rs`, `rust/deskpilot-host/src/spatial_zones/reversibility.rs`, `rust/deskpilot-host/src/widgets/mod.rs`, `rust/deskpilot-host/src/custom_widget.rs`, `rust/deskpilot-host/src/ime_edit.rs`, `rust/deskpilot-host/src/radial_menu.rs`, `rust/deskpilot-host/src/screenshot_translate.rs`, `rust/deskpilot-host/src/taskbar.rs`, `rust/deskpilot-host/src/wallpaper_guard.rs` |
| 高性能 `System.Text.Json` 兼容序列化层（替代旧 `JavaScriptSerializer`） | `src/Core/JsonCompatSerializer.cs` |
| 光标径向快捷菜单（极坐标命中计算；浮窗已迁移至 `deskpilot-host`） | `src/Core/RadialMenuMath.cs` |
| 液态玻璃剪贴板历史（监听/敏感过滤/DPAPI 持久化/回贴；浮窗已迁移至 `deskpilot-host`） | `src/Core/ClipboardHistoryService.cs` |
| 全局秒搜联动 Everything（Win32 WM_COPYDATA IPC/本地降级；浮窗已迁移至 `deskpilot-host`） | `src/Core/EverythingIpcClient.cs` |
| AI 液态玻璃小组件工坊（14 种原生积木协议、QuickJS 沙箱与 `.dpwidget` 导入导出、WPF 预览渲染器与创作台；桌面宿主已迁移至 `deskpilot-host`） | `src/Core/CustomWidgetProtocol.cs`, `src/Core/CustomWidgetStudioService.cs`, `src/UI/DeclarativeWidgetRenderer.cs`, `src/UI/MainWindow.WidgetStudio.cs` |
| WASAPI Loopback + FFT 音频频谱、SMTC 媒体控制、网络/蓝牙/亮度/音量系统互操作 | `src/Core/AudioSpectrumEngine.cs`, `src/Core/SystemMediaService.cs`, `src/Core/SystemControlInterop.cs` |
| 前台全屏/窗口遮挡/电源切换事件合并、四态资源调度与共享时钟/性能遥测总线 | `src/Core/SystemStateMonitor.cs`, `src/Core/DesktopResourceGovernor.cs`, `src/Core/DesktopTelemetryAndClockBus.cs` |
| 深色/磨砂/晴空白玉主题色板与控件样式 | `src/UiTheme.cs` |
| 全项目配置模型（`DeskPilotConfig` 等）与原子 JSON 存储 | `src/Models.cs` |

## 3. 动态壁纸与创意工坊

| 场景（我要改什么 / 查什么） | 直达文件 |
| --- | --- |
| 独立 OpenGL 4K 与纯 Rust 全类型壁纸引擎（Scene / Image+GIF+WebP / Video MF+wgpu / Web WebView2 / App Job-Object、控制/遮挡/0-VRAM 休眠与 Rust 零 .NET 独立进程） | `src/NativeWallpaperEngine.cs`, `src/Wallpaper/NativeWallpaperEngine.Control.cs`, `src/Wallpaper/NativeWallpaperEngine.Interop.cs`, `src/Wallpaper/NativeWallpaperRustRunner.cs`, `rust/deskpilot-wallpaper/src/main.rs`, `rust/deskpilot-wallpaper/src/host_common.rs`, `rust/deskpilot-wallpaper/src/image_host.rs`, `rust/deskpilot-wallpaper/src/scene_host.rs`, `rust/deskpilot-wallpaper/src/video_host.rs`, `rust/deskpilot-wallpaper/src/web_host.rs`, `rust/deskpilot-wallpaper/src/app_host.rs` |
| 外部/内置 WE 引擎发现、全目录扫描、PKG 版本预检、纯 Rust Scene 优先路由、日志报错拦截、一键切换引擎 | `src/WallpaperEngineController.cs`, `src/Wallpaper/WallpaperEngineController.RustScene.cs` |
| 内置壁纸引擎原位升级到应用目录（本机新版秒升 + SteamCMD 官方在线直升） | `src/Wallpaper/WallpaperEngineUpgrader.cs` |
| 壁纸切换串行队列（只保留最后一次请求） | `src/Wallpaper/WallpaperManager.cs` |
| 本地壁纸导入（`project.json` / `.pkg` / 视频 / 网页）、自定义库目录关联与实时监听 | `src/Wallpaper/WallpaperImports.cs` |
| 已下载壁纸搜索/排序、体积与来源识别、防误删校验与回收站安全删除 | `src/Wallpaper/WallpaperLibraryManager.cs` |
| `general.properties` 动效解析、条件依赖、引擎全局 `config.json` 读写与备份 | `src/Wallpaper/WallpaperSettings.cs` |
| 创意工坊浏览与 SSR 解析 / 动态 GIF 解码与残片清理 / 静默 SteamCMD | `src/Wallpaper/WorkshopService.cs`, `src/Wallpaper/WorkshopPreviewDecoder.cs`, `src/Wallpaper/WorkshopSteamCmdRunner.cs` |
| 壁纸中心主界面（原生 4K 视图与 WE 动态壁纸库视图/卡片渲染） | `src/UI/MainWindow.Wallpapers.cs`, `src/UI/MainWindow.Wallpapers.We.cs` |
| 已下载壁纸搜索栏、排序筛选、批量管理勾选与删除确认弹窗 | `src/UI/MainWindow.WallpaperManagement.cs` |
| 虚拟化壁纸网格（只创建可见行） | `src/UI/WallpaperGrid.cs` |
| 壁纸动效参数与引擎设置弹窗 | `src/UI/MainWindow.WallpaperSettings.cs` |
| 创意工坊浏览页、下载状态面板、动图预览弹窗与登录设置弹窗 | `src/UI/MainWindow.Workshop.cs`, `src/UI/MainWindow.WorkshopDialogs.cs` |

## 4. 软件卸载、AI 翻译、系统维护、测试与打包

| 场景（我要改什么 / 查什么） | 直达文件 |
| --- | --- |
| 已装软件扫描、UAC 提权注册表/进程强制清理、Win32 穿透强删/服务停删/重启待删队列、无注册表残留应用扫描、卸载残留清理、大头系统垃圾清理规则与启动项管理 | `src/UninstallerEngine.cs`, `src/Engine/UninstallerEngine.ElevatedCleanup.cs`, `src/Engine/UninstallerEngine.ForceDelete.cs`, `src/Engine/UninstallerEngine.OrphanApps.cs`, `src/Engine/UninstallerEngine.Maintenance.cs`, `src/Engine/UninstallerEngine.JunkRules.cs` |
| 事务级软件无损搬家（NTFS 目录联接、全量校验、失败回滚、UAC 零重启提权与一键回退） | `src/Engine/SoftwareMoveEngine.cs`, `src/Engine/SoftwareMoveEngine.Interop.cs` |
| 卸载与维护页面 UI（软件卸载、开机自启、大头垃圾清理分组页与软件搬家页） | `src/UI/MainWindow.Maintenance.cs`, `src/UI/MainWindow.SystemJunk.cs`, `src/UI/MainWindow.SoftwareMove.cs` |
| 分级位图 LRU 缓存预算（`Desktop` / `DockIcons` / `Apps` / `Covers` / `WorkshopCovers`）、安全异步调度、脱敏限频诊断日志与按需内存/模块账本 | `src/Core/BitmapCache.cs`, `src/Core/AsyncFireAndForget.cs`, `src/Core/DiagLog.cs`, `src/Core/MemoryLedger.cs` |
| Windows 原生 OCR（超采样/深色反色/空间分块）与 DeepSeek 流式/截屏纠错翻译服务 | `src/Core/WindowsOcrService.cs`, `src/Core/DeepSeekTranslateService.cs` |
| AI 翻译双栏页（视图与动作/历史/设置）、全屏冻结截屏框选遮罩与无边框原位悬浮翻译层（主体、工具栏与抽屉、布局交互、管线状态、渲染器） | `src/UI/MainWindow.Translate.cs`, `src/UI/MainWindow.Translate.Actions.cs`, `src/UI/ScreenshotCaptureOverlayWindow.cs`, `src/UI/ScreenshotTranslatePopupWindow.cs`, `src/UI/ScreenshotTranslatePopupWindow.Toolbar.cs`, `src/UI/ScreenshotTranslatePopupWindow.Interaction.cs`, `src/UI/ScreenshotTranslatePopupWindow.Pipeline.cs`, `src/UI/ScreenshotTranslatePopupWindow.Renderer.cs` |
| 沙箱隔离回归与性能测试（支持 `--filter` 分模块运行：核心/壁纸、诊断日志、AI 翻译、Lume UI、纯 Rust 原生互操作/边界与内存句柄泄漏门禁、清理与软件搬家） | `tests/PerformanceTests.cs`, `tests/DiagLogTests.cs`, `tests/AiTranslateTests.cs`, `tests/LumeUiTests.cs`, `tests/NativeInteropTests.cs`, `tests/NativeBoundaryAndLeakTests.cs`, `tests/MaintenanceAndMoveTests.cs` |
| 主程序与纯 Rust 编译与测试脚本 | `build.ps1`, `scripts/build-rust.ps1`, `DeskPilot.csproj`, `rust/Cargo.toml` |
| 轻量版与完整版纯 Rust 单文件自解压安装包构建脚本与源码（`DP_RUST_SETUP_V1`） | `build-installer.ps1`, `rust/deskpilot-setup/src/main.rs` |
| 统一静态质量闸门、技能审计、架构审计、产物探针与工作区自洁 | `scripts/check.ps1`, `scripts/README.md` |
