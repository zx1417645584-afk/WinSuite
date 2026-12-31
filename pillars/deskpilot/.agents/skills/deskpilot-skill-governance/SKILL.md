---
name: deskpilot-skill-governance
description: >-
  DeskPilot 技能维护官（Meta-Skill）：负责审核、同步、瘦身与去重所有 `.agents/skills/deskpilot-*` 技能，
  消除过期路径、控制体积配额并守护绝对红线。每当准备打包发版、完成架构或模块改造、修复严重回归、
  运行 `scripts/audit-skills.ps1` 报警或用户要求审查整理技能时激活。
---

# DeskPilot 技能治理与自动维护手册

> 本技能与零依赖静态体检脚本 `scripts/audit-skills.ps1`（已接入 `scripts/check.ps1`）协同运行，
> 确保所有技能**永不过时、永不臃肿、永不丢红线**。

## 1. 自动触发时机
1. **每次重大改造或授权打包前**：对照第 2 节映射表检查受影响技能并同步更新。
2. **修复严重回归/踩坑后**：将根因压缩成 **1 条简洁红线**，只写入**唯一责任技能**（严禁多处复制）。
3. **新增核心文件/模块/脚本时**：同步更新 `docs/module-index.md`、责任技能入口表与 YAML `description` 触发词。
4. **`scripts/audit-skills.ps1` 报警时**：立即修复死路径、体积超标或红线锚点缺失。

## 2. 源码目录 → 责任技能单一事实来源（SSOT）映射表

| 变更范围 | 责任技能 | 同步重点 |
| --- | --- | --- |
| `src/DesktopEngine.cs`、`src/Engine/`、`src/Win32Desktop.cs`、`src/ZoneFrameWindow.cs`、`src/TopSystemBarWindow.cs`、`src/IconService.cs`、`src/AutoWatcherDaemon.cs` | `deskpilot-desktop-zones` | 分区规则、VSync 拖动、顶部原生条与防乱序红线 |
| `src/Wallpaper/`、`src/WallpaperEngineController.cs`、`src/NativeWallpaperEngine.cs`、`src/UI/MainWindow.Wallpapers.cs`、`src/UI/MainWindow.Workshop.cs`、`src/UI/MainWindow.WallpaperSettings.cs` | `deskpilot-wallpaper-workshop` | 双引擎兼容、PKG 版本预检、动态预览、静默 SteamCMD 与缓存自洁 |
| `src/MainWindow.cs`、`src/UiTheme.cs`、`src/UI/WallpaperGrid.cs`、`src/UI/MainWindow.Maintenance.cs`、`src/UninstallerEngine.cs`、`src/Core/` | `deskpilot-ui-maintenance` | 主题适配、虚拟化绑定、缓存预算、45 秒休眠与可取消扫描 |
| `src/Program.cs`、`src/TaskbarBeautifier.cs`、日志与恢复链路 | `deskpilot-diagnostics` | 排障日志路径、异常兜底与系统状态还原闭环 |
| 长任务防卡死、大重构改码节奏、上下文阈值与跨会话交接 | `deskpilot-session-stability` | 渐进读码、禁黑盒巨型编辑、打断优先与超时止损 |
| `build.ps1`、`build-installer.ps1`、`installer/`、`scripts/`、`tests/` | `deskpilot-release-workflow` | 构建测试流程、产物探针、发版授权底线与自洁脚本 |
| 跨模块技术栈/目录分层/公共基线变更 | `deskpilot-architecture` + `docs/architecture-overview.md` + `docs/module-index.md` | 仅留总纲与路由，不复制专题细则 |

## 3. 四维审核与瘦身红线
1. **事实一致性**：所有反引号仓库路径、脚本参数与技术基线必须与现网 100% 一致。
2. **单一事实来源**：规范只在唯一责任技能写细；跨技能引用限 1 行 `（见 deskpilot-xxx）`。
3. **硬体积配额**：总纲/排障/发布/治理类 **≤ 6.5 KB（6656 B）**；核心专题类 **≤ 8.5 KB（8704 B）**。
4. **绝对红线守护（瘦身时 100% 不可删除）**：发版授权底线、敏感凭据 DPAPI 加密、C# 5.0 语法基线、Explorer 刷新防乱序与退出还原系统状态、无黑框静默下载与零黑屏校验、45 秒休眠防自膨胀。

## 4. 一键体检命令
`powershell -ExecutionPolicy Bypass -File .\scripts\audit-skills.ps1`（已内置于 `scripts/check.ps1`）。
