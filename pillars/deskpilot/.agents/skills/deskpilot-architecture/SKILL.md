---
name: deskpilot-architecture
description: >-
  DeskPilot 总纲技能：涵盖项目技术栈、进程与窗口拓扑、目录分层边界、C# 5.0 编译器基线、
  缓存预算与模块路由。开展跨模块改造、新功能架构评估或定位入口文件时激活。
---

# DeskPilot 架构总纲

> 详细进程拓扑见 `docs/architecture-overview.md`；按场景找文件见 `docs/module-index.md`。

## 1. 技术基线与硬红线
- **主程序与原生混编链**：常驻宿主、原生加速 DLL、壁纸引擎与安装器全面采用 **纯 Rust（Edition 2024）**（`rust/deskpilot-host`、`rust/deskpilot-core`、`rust/deskpilot-glass`、`rust/deskpilot-scan`、`rust/deskpilot-wallpaper`、`rust/deskpilot-setup`，由 `scripts/build-rust.ps1` 离线构建，彻底消除 C++20/MSVC/CMake 构建链）；按需控制台与业务引擎采用 **.NET 8 LTS (C# 12) WPF + CsWinRT**（`DeskPilot.csproj`，`net8.0-windows10.0.19041.0`）。
- **安装器引导红线**：打包管线 `build-installer.ps1` 采用纯 Rust 自解压安装器 `rust/deskpilot-setup`（`DP_RUST_SETUP_V1` 尾置载荷，零 `.NET Framework` / 零 VC++ 依赖、多线程解压、自动生成轻量 `Uninstall.exe`），不再依赖系统 `.NET Framework 4.x csc.exe`。
- **源码收录规则**：`DeskPilot.csproj` 自动递归收录 `src/**/*.cs`；新增文件须登记在 `docs/module-index.md` 并通过 `scripts/check.ps1`。
- **大文件控制策略**：不再向超千行单文件堆砌新功能，优先用 `partial class` 拆入 `src/UI/`、`src/Engine/`、`src/Wallpaper/` 或 `src/Core/`。

## 2. 分层禁令（由 `scripts/audit-boundaries.ps1` 强制检查）
- `src/Core/` 与 `src/Models.cs` 严禁反向引用 UI 窗口类（`MainWindow`、`DockBarWindow`、`ZoneFrameWindow`、`TopSystemBarWindow`）。
- `src/Wallpaper/` 后端逻辑严禁直接操作 `MainWindow` 控件树（交互统一留在 `src/UI/`）。
- 升级不得覆盖用户 `data/` 或 `%AppData%\DeskPilot\` 配置，路径严禁硬编码固定盘符。

## 3. 专题技能路由（SSOT）
- 原生桌面分区、拖动、顶部系统条与自动守护 → `deskpilot-desktop-zones`
- 双壁纸引擎、PKG 兼容、创意工坊预览/下载与缓存 → `deskpilot-wallpaper-workshop`
- WPF 玻璃主题、虚拟化、清理卸载与休眠回收 → `deskpilot-ui-maintenance`
- 最小日志排障与系统状态恢复 → `deskpilot-diagnostics`
- 长任务防卡死、渐进改码与会话稳定性 → `deskpilot-session-stability`
- 编译、测试、打包与产物探针 → `deskpilot-release-workflow`
- 技能审核、瘦身与同步维护 → `deskpilot-skill-governance`
