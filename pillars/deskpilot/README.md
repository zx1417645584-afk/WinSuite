# DeskPilot · 原生 Windows 桌面空间分区、液态玻璃美化与智能效率管家

Windows x64 桌面工具，常驻宿主、光学液态玻璃、系统核心互操作、并行扫描、双引擎壁纸与多线程自解压安装器全面采用 **纯 Rust（Edition 2024，静态 CRT，零 C++20/MSVC/CMake 与 `.NET Framework 4.x csc.exe` 依赖）**；按需图形控制台与业务引擎采用 **.NET 8 LTS (C# 12) WPF + 原生 CsWinRT**（`DeskPilot.csproj`）。核心涵盖原生桌面网格分区、Lume Liquid Glass 桌面生态、双引擎 4K/WE 动态壁纸与内置创意工坊、原生 OCR + AI 原位截屏翻译、透明清理体检及软件卸载。

## 核心能力矩阵
- **桌面空间与原生入口**：原生 `SysListView32` 网格分区 + VSync 拖动、顶部原生系统小图标玻璃条、双击空白隐藏桌面图标、`ReadDirectoryChangesW` 零轮询后台新装应用自动入区守护。
- **Lume Liquid Glass 桌面美化生态**：纯 Rust `deskpilot-glass` 光学折射液态玻璃 + DirectComposition 与 WPF GPU HLSL 材质、悬浮 Dock、顶部灵动岛控制台、剪贴板历史、全局秒搜、应用启动台、`Alt+W` 光标径向快捷菜单、桌面收纳胶囊、桌面小组件（时钟/天气/待办/性能/SMTC 音乐/WASAPI FFT 频谱等）及自适应对比度任务栏（含看门狗崩溃还原）。
- **双引擎动态壁纸与创意工坊**：纯 Rust `deskpilot-wallpaper.exe` 原生 4K 引擎 + 兼容 Wallpaper Engine（全格式扫描 / `PKGV0025` 版本预检 / 原位升级）+ 内置创意工坊（SSR 预览、动图解码、无黑框静默 SteamCMD 下载、DPAPI 凭据加密）。
- **AI 原位截屏翻译与透明维护**：`Alt+Q` 秒弹截屏 + Windows 原生 WinRT OCR + DeepSeek 翻译浮窗、6 大透明体检雷达、软件卸载残留清理与系统启动项管理。

## 动态壁纸

在「壁纸中心」打开「动态壁纸库」，在卡片上选择「设为当前壁纸」。DeskPilot 提供选图、暂停、恢复、静音和停止渲染操作。「原生 4K 壁纸」标签由纯 Rust `deskpilot-wallpaper.exe` 驱动。

* `./build-installer.ps1 -IncludeWp` 生成内置完整动态壁纸素材与渲染支持的 `DeskPilot-Setup-WP.exe`。
* `./build-installer.ps1` 生成轻量版 `DeskPilot-Setup.exe`，随附原生壁纸并可对接另行安装的 Wallpaper Engine。
* 添加本地壁纸时，把含 `project.json` 的项目文件夹放到 `DeskPilotRuntime\Renderer\projects\myprojects` 下，点击「刷新壁纸库」。支持场景、视频和网页项目。仅添加来源可信的网页壁纸。
* DeskPilot 优先使用已经运行的 Wallpaper Engine 实例。退出 DeskPilot 会停止随附的渲染进程；升级与卸载均严格保留用户 `data/`、`%AppData%\DeskPilot\` 配置及壁纸库。

## 壁纸导入和调整

在动态壁纸库点击「导入」选择已解压项目的 `project.json`。DeskPilot 保存目录关联，原文件留在原处。打开图库期间，已识别的本地和工坊目录发生项目变动后会合并刷新；关闭图库后停止监听，重新进入时补扫。

- 每次扫描读取 `general.properties`。具有可调属性的卡片显示「动效」，顶部「当前动效」打开正在使用的壁纸。支持开关、滑块、颜色、下拉列表、文字输入和文件选择，控件依照作者排序及分组生成。
- 点击「保存并应用」向当前主屏壁纸发送设置；其他壁纸在下次选用时应用。配置按项目路径保存在 `%AppData%\DeskPilot\WallpaperProfiles`，移动目录后请重新导入。
- 内置引擎的「引擎设置」包含渲染帧率、抗锯齿、纹理分辨率、后期、光影、音频增益和视频选项；运行中保存全局设置会平滑重启内置渲染器并备份 `config.json.deskpilot.bak`。

## 核心设计理念
1. **原生桌面「长 × 宽」空间网格分区（零映射层）**：
   * 直接操控 Windows 原生桌面 `SysListView32` 图标坐标，把桌面按网格划分成可自由调整大小（`列数 × 行数`）与位置的功能区域（默认左右排布、正中央留白展示动态壁纸）。
   * **1 格 = 1 个应用快捷方式或现有文件夹**，绝不把常用应用强塞进文件夹；每次排布前自动备份原生图标坐标，支持一键还原。
2. **仅归类散落文件**：
   * 只有散落的图片、文档表格、压缩包、抓包日志才归类进原生分类文件夹（Dry-Run 预览 + 操作历史一键撤销）。
3. **Kleaner 风格透明清理体检雷达**：
   * 6 大检测引擎（失效快捷方式、空目录/0字节、敏感明文密钥提醒、重复快捷方式、已解压冗余压缩包、临时图/超分大图/抓包），每条清晰说明「是什么 / 为何可清 / 影响」，默认 0 自动勾选，全部安全移入 Windows 回收站。
4. **超轻常驻宿主与按需控制台**：
   * 默认由纯 Rust `deskpilot-host.exe` 驻留托盘（极低内存与空闲 0 CPU）；打开管理控制台时按需拉起 `.NET 8` WPF 界面，隐藏托盘 45 秒后自动释放页面缓存并巡检磁盘临时残片。

## 使用方式与构建
* 常规运行：安装后默认由 **`deskpilot-host.exe`** 作为主入口（开机静默进托盘，按需打开 **`DeskPilot.exe`** 控制台）。
* 单独编译纯 Rust 原生工作区：运行 `.\scripts\build-rust.ps1`（使用 Cargo Edition 2024 离线 Release LTO 构建 `deskpilot-core`、`deskpilot-glass`、`deskpilot-scan`、`deskpilot-host`、`deskpilot-wallpaper`、`deskpilot-setup`，支持 `-Test` 运行全量 Rust 单元测试）。
* 全量源码编译：在 PowerShell 中运行 `.\build.ps1`（先调用 `scripts/build-rust.ps1` 构建全部纯 Rust 原生二进制与 C-ABI DLL，再使用 `.NET 8 SDK` 编译 `DeskPilot.csproj`）。
* 统一质量闸门（技能治理审计 + 架构边界与纯 Rust 红线审计 + Rust/C# 隔离回归测试）：运行 `powershell -ExecutionPolicy Bypass -File .\scripts\check.ps1`。
* 架构与代码导航：架构总览见 `docs/architecture-overview.md`，全仓库单一文件速查表见 `docs/module-index.md`，UI 编码与组件复用速查见 `docs/ui-conventions.md`。

## 性能和回归测试

- 运行 `./build.ps1 -Test` 执行纯 Rust 单元测试并编译运行 `.NET 8` 隔离回归测试（支持 `./build.ps1 -Test -TestFilter <关键字>` 按模块过滤）。测试目录使用临时数据，零桌面副作用。
- 运行 `./build-installer.ps1 -Both` 发布 `.NET 8 x64` 应用并基于纯 Rust `deskpilot-setup.exe`（`DP_RUST_SETUP_V1` 尾置载荷）封装轻量版与完整版单文件自解压安装包，任意干净 Windows 10/11 零依赖启动；可使用 `./scripts/verify-package.ps1` 进行无界面产物探针验收。
- 运行 `./scripts/measure-performance.ps1 -Seconds 30` 按进程采样 CPU 平均占用、工作集、专用内存和线程数。比较版本时保持相同壁纸、窗口可见性和屏幕设置，托盘模式应等待至少 45 秒再测。

## 运行架构

- **纯 Rust 原生层（`rust/`）**：
  - `deskpilot-host.exe`：常驻主宿主，承接托盘、原生分区框、顶部系统条、悬浮 Dock、灵动岛、剪贴板、全局秒搜、`Alt+W` 径向菜单、`Alt+Q` 截屏 OCR + DeepSeek 翻译、原生任务栏美化/看门狗崩溃还原及 `ReadDirectoryChangesW` 文件守护。
  - `deskpilot-core` / `deskpilot-glass` / `deskpilot-scan`：静态链接进 `deskpilot-host`，同时导出 C-ABI 兼容 DLL（`DeskPilot.NativeCore.dll`、`DeskPilot.NativeGlass.dll`、`DeskPilot.NativeScan.dll`）供 `.NET 8` 控制台经 `[LibraryImport]` 调用。
  - `deskpilot-wallpaper.exe` 与 `deskpilot-setup.exe`：独立纯 Rust 动态壁纸引擎与多线程自解压安装/卸载器（自动生成轻量 `Uninstall.exe`）。
- **按需 `.NET 8` 控制台层（`src/`）**：
  - `Program.cs` 负责控制台生命周期与全局协调；`src/Core/SystemStateMonitor.cs` 合并前台窗口、遮挡（主屏覆盖 ≥ 94% 或独占全屏暂停）、电源与会话事件。
  - `src/Core/BitmapCache.cs` 按解码像素成本管理四类缓存上限：`Desktop` 12 MiB、`Apps` 8 MiB、`Covers` 24 MiB、`WorkshopCovers` 12 MiB（隐藏 45 秒后 `Apps` 与 `WorkshopCovers` 清零，`Desktop` 缩至 3 MiB，`Covers` 缩至 2 MiB；预览动图帧关闭即清）。
  - `src/Wallpaper/WallpaperManager.cs` 串行调度切换请求，`src/UI/WallpaperGrid.cs` 虚拟化可见行渲染；软件列表与垃圾扫描在离开页面时取消，已启动的文件操作不随页面关闭中断。
