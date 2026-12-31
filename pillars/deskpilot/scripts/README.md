# DeskPilot 维护脚本目录

所有脚本均使用系统自带 Windows PowerShell 5.1 编写，零外部依赖。执行时如受系统执行策略限制，可加上 `-ExecutionPolicy Bypass`。

## 1. 静态检查与审计（统一收口）

| 脚本 | 用途 | 常用命令 |
| --- | --- | --- |
| `scripts/check.ps1` | **统一质量硬闸门**（串联技能审计 + 架构分层/编译清单审计 + 编译与全部回归测试；带 `-VerifyRelease` 同时运行安装包无界面探针） | `powershell -ExecutionPolicy Bypass -File .\scripts\check.ps1` |
| `scripts/audit-skills.ps1` | **AI 技能自动体检**：校验 `.agents/skills/deskpilot-*` 的 YAML Frontmatter、字节配额上限、仓库死路径与绝对红线正则锚点 | `powershell -ExecutionPolicy Bypass -File .\scripts\audit-skills.ps1` |
| `scripts/audit-boundaries.ps1` | **架构分层与代码健康审计**：检查跨层禁令、`build.ps1` 源码清单完整性，并盘点超千行大文件清单 | `powershell -ExecutionPolicy Bypass -File .\scripts\audit-boundaries.ps1` |
| `scripts/check-ecosystem.ps1` | **双仓只读联动体检**：串联 DeskPilot 审计、WinRust `custom-stack` 补丁队列零漂移核验、跨仓契约锚点、`C:\Program Files\` 二进制 SHA256 一致性与生态进程内存快照（纯只读，不重启应用；可加 `-RunRustTests`） | `powershell -ExecutionPolicy Bypass -File .\scripts\check-ecosystem.ps1 -SkipDeskPilotTests` |

## 2. 构建、产物探针与性能采样

| 脚本 | 用途 | 常用命令 |
| --- | --- | --- |
| `build.ps1` | 编译主程序 `DeskPilot.exe`（自动串联 `scripts/build-rust.ps1` 纯 Rust 工作区）；加 `-Test` 编译并运行全部隔离回归与 Rust 单测 | `powershell -ExecutionPolicy Bypass -File .\build.ps1 -Test` |
| `scripts/build-rust.ps1` | 离线编译 DeskPilot `rust/` 工作区 6 个原生组件（`DeskPilot.NativeCore.dll`、`DeskPilot.NativeGlass.dll`、`DeskPilot.NativeScan.dll`、`deskpilot-wallpaper.exe`、`deskpilot-setup.exe`、`deskpilot-host.exe`）并同步至 `native/bin/x64`；加 `-Test` 同时运行 Rust 单元测试 | `powershell -ExecutionPolicy Bypass -File .\scripts\build-rust.ps1 -Test` |
| `build-installer.ps1` | 打包 `DeskPilot-Setup.exe` / `DeskPilot-Setup-WP.exe`（`-IncludeWp` / `-Both`） | `powershell -ExecutionPolicy Bypass -File .\build-installer.ps1 -Both` |
| `scripts/verify-package.ps1` | **无界面产物探针**：核验 exe 与安装包体积、SHA256、嵌入式资源完整性及程序集元数据（不启动窗口、不触碰用户数据） | `powershell -ExecutionPolicy Bypass -File .\scripts\verify-package.ps1` |
| `scripts/measure-performance.ps1` | 按进程采样 CPU、工作集、专用内存与线程数 | `powershell -ExecutionPolicy Bypass -File .\scripts\measure-performance.ps1 -Seconds 30` |

## 3. 工作区自洁与资源工具

| 脚本 | 用途 | 常用命令 |
| --- | --- | --- |
| `scripts/workspace-maintenance.ps1` | **工作区安全自洁**：默认只读巡检（dry-run），加 `-Apply` 清理受管临时产物（严禁跨出工作区、拒绝符号链接/联接点，写入 JSON 报告） | `powershell -ExecutionPolicy Bypass -File .\scripts\workspace-maintenance.ps1` |
| `scripts/generate-icon.ps1` | 重新生成 `assets/deskpilot.ico` 与预览 PNG | `powershell -ExecutionPolicy Bypass -File .\scripts\generate-icon.ps1` |
| `scripts/concert_*.py` | 离线 3D 场景/角色网格构建脚本（用于生成 `wallpapers/shinkai_violin_earth` 资源，主程序编译与运行零依赖） | 仅离线美术构建按需执行 |
