---
name: deskpilot-release-workflow
description: >-
  DeskPilot 构建、测试、打包与发版工作流专题：涵盖静态质量闸门 scripts/check.ps1、build.ps1 编译测试、
  build-installer.ps1 双版本安装包打包、scripts/verify-package.ps1 无界面产物探针与工作区自洁。
  执行构建、测试、打包、验证产物或清理工作区时激活。
---

# 构建、测试、打包与产物核验 SOP

## 1. 发版授权与事实汇报底线
1. **未经明确授权，严禁自动打包安装包、覆盖安装或重启用户正在运行的 DeskPilot 实例**。
2. **事实状态分层汇报**：必须逐项写清「已改源码 / 静态闸门与回归测试通过 / 已打包安装包 / 已通过产物探针 / 已覆盖安装验收」，绝不混为一谈。
3. **升级数据无损**：`rust/deskpilot-setup/src/main.rs` 升级与卸载必须保留用户已有 `data/` 与 `%AppData%\DeskPilot\` 配置、壁纸库与个人文件，不得用默认快照覆盖。

## 2. 标准验证与打包流水线

1. **日常改代码后的统一硬闸门（必跑）**：
   ```powershell
   powershell -ExecutionPolicy Bypass -File .\scripts\check.ps1
   ```
   串联执行：
   - `scripts/audit-skills.ps1`（AI 技能体检）
   - `scripts/audit-boundaries.ps1`（架构分层与 `build.ps1` 清单完整性审计）
   - `build.ps1 -Test`（纯 Rust 工作区单测与构建 + `.NET 8` 全量编译 + `tests/PerformanceTests.cs` 隔离回归与原生互操作测试）
2. **授权打包双版本安装包**：
   ```powershell
   powershell -ExecutionPolicy Bypass -File .\build-installer.ps1 -Both
   ```
   一次编译 `DeskPilot.exe`，分别生成轻量版 `DeskPilot-Setup.exe` 与含内置渲染器版 `DeskPilot-Setup-WP.exe`。
3. **打包后无界面产物探针（必跑）**：
   ```powershell
   powershell -ExecutionPolicy Bypass -File .\scripts\verify-package.ps1
   ```
   校验产物存在性、合理体积、SHA256、嵌入式资源（`deskpilot.ico`、`DeskPilot.exe`、`wallpapers.zip`、`wp.zip`）与程序集元数据，且**不启动窗口、不触碰用户真实桌面与配置目录**。
4. **工作区安全自洁**：
   先运行只读巡检 `scripts/workspace-maintenance.ps1`，确认报告后再加 `-Apply` 清理临时产物。
