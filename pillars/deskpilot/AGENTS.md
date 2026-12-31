# DeskPilot · 工程常驻护栏（AGENTS.md）

> 本文档为常驻规则层，只保留项目边界、硬红线、核心入口路由与最新 1 版精简简介。严禁追加历史流水账；发版时原地替换最新版小节。

## 1. 项目边界与技术基线
- **形态**：Windows x64 桌面工具，常驻宿主、光学玻璃、系统核心互操作、并行扫描、双引擎壁纸与自解压安装器全面采用 **纯 Rust（Edition 2024，零 C++20/MSVC/CMake 与 `.NET Framework csc.exe` 依赖）**；按需控制台与业务引擎采用 **.NET 8 LTS (C# 12) WPF + CsWinRT**（`DeskPilot.csproj`）。
- **核心能力域**：原生桌面 `SysListView32` 网格分区与 VSync 拖动、顶部原生系统小图标条、散落文件归类与撤销、清理体检与软件卸载、任务栏/Dock 美化、Lume Liquid Glass 液态玻璃生态、双引擎动态壁纸（原生 OpenGL 4K + 兼容 Wallpaper Engine）、内置创意工坊与原生 OCR/AI 翻译。

## 2. 必须遵守的硬红线
1. **显式授权边界**：严格区分「改源码/修 Bug/跑检查/整理文档」与「重新打包安装包/覆盖安装/重启正在运行的 DeskPilot 实例」；未经明确指令，绝不自动打包安装包或重启用户正在运行的应用。
2. **事实状态分层汇报**：交付汇报必须逐项区分 `已改源码 / 静态检查与回归测试通过 / 已打包安装包 / 已通过产物探针 / 已覆盖安装验收`，不得用前序步骤替代后续结论。
3. **敏感信息零泄露**：Steam 密码、AI API Key 等凭据严禁明文落盘、严禁写入日志/文档/控制台输出；持久化必须走 Windows DPAPI（`ProtectedData`，`DataProtectionScope.CurrentUser`）。
4. **系统状态可逆还原**：修改任务栏样式或隐藏桌面原生系统图标（`HideDesktopIcons`）前必须备份原状态；关闭功能、正常退出（`ExitApplication`）与异常崩溃（`EmergencyRestoreOsState`）均必须 100% 还原。
5. **升级数据无损**：严禁硬编码固定盘符路径；安装与升级必须保留用户已有 `data/` 与 `%AppData%\DeskPilot\` 配置及已下载壁纸，不得用默认快照覆盖。
6. **静默体验与零自膨胀**：创意工坊初始化/登录/下载全程无命令行黑框（`CreateNoWindow = true`），预览动图关闭即清（0 秒），工坊缩略图硬上限 12 MiB LRU，隐藏托盘 45 秒后自动清零并巡检磁盘临时残片。
7. **子代理拆解与防卡死红线**：涉及跨 ≥2 个大文件（单文件 >400 行）的实现/重构、广度调研或长耗时构建验收时，**主对话必须保持轻量调度官角色并主动拆分独立子代理**（只读用 `research`，单模块改码/测试用 `define_subagent` + `invoke_subagent`），严禁把多份上千行源码直接灌进主对话后单轮硬写超大补丁（极易触发 5 分钟 `stream idle timeout` 死循环重试）；具体执行红线见 `.agents/skills/deskpilot-session-stability/SKILL.md`。

## 3. 核心入口与文档路由
- 架构总览：`docs/architecture-overview.md`
- 场景速查索引（单一文件定位表）：`docs/module-index.md`
- UI 编码与组件复用速查（AI 友好版）：`docs/ui-conventions.md`
- 维护脚本索引：`scripts/README.md`
- AI 技能治理体系：`.agents/skills/deskpilot-architecture/SKILL.md` 及 `.agents/skills/deskpilot-skill-governance/SKILL.md`
- 统一静态质量与测试闸门：`powershell -ExecutionPolicy Bypass -File .\scripts\check.ps1`

## 4. 最新版本简介（原地替换）
- **当前基线（2026-12 · 纯 Rust 原生层收口 + 秒弹浮窗升级）**：
  - 彻底移除 C++20/MSVC/CMake 构建链（`native/DeskPilot.NativeCore`、`native/DeskPilot.NativeGlass`、`scripts/build-native.ps1`），改为纯 Rust `deskpilot-core`（Raw Input 鼠标监听、`SysListView32` 图标读写、WinRT SMTC、QuickJS 沙箱）与 `deskpilot-glass`（光学液态玻璃 + DirectComposition）静态链接进 `deskpilot-host` 并同步导出 100% C-ABI 兼容 DLL 供按需 `.NET 8` 控制台使用。
  - `build-installer.ps1` 与 `scripts/verify-package.ps1` 切换为纯 Rust 多线程自解压安装器 `rust/deskpilot-setup`（`DP_RUST_SETUP_V1` 尾置载荷，淘汰 `.NET Framework 4.x csc.exe`）。
  - `deskpilot-host` 新增纯 Rust 秒弹高频浮窗与常驻美化：**`Alt+W` 光标径向菜单**（`radial_menu.rs`）、**`Alt+Q` 截屏 + WinRT OCR + DeepSeek 翻译浮窗**（`screenshot_translate.rs`）与 **原生任务栏美化 + 自适应对比度 + 看门狗崩溃还原**（`taskbar.rs`）。
