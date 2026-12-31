---
name: deskpilot-diagnostics
description: >-
  DeskPilot 排障与系统恢复专题：提供最小脱敏日志定位入口（崩溃日志、渲染器日志、SteamCMD 连接与工坊日志）、
  常见问题快速定位清单及任务栏/桌面图标异常恢复闭环。排查黑屏、下载失败、图标错乱或崩溃时激活。
---

# 最小脱敏日志排障与恢复手册

> 排障铁律：优先读取最小范围、最新尾部日志，**严禁在日志、终端或文档中输出用户 Steam 密码、API Key 或敏感隐私内容**。

## 1. 关键日志与配置定位表

| 故障现象 | 首查日志 / 配置 | 关注关键字 |
| --- | --- | --- |
| 主程序异常崩溃 | `data/crash.log`（或安装目录 `data\crash.log`） | 最近一次异常堆栈与时间戳 |
| 壁纸切换后黑屏/无反应 | 渲染器目录 `log.txt` 与 `config.json` | `version .* not supported`（PKG 版本超引擎上限）、`Failed opening: scene.json` |
| 创意工坊登录卡住 / 邮箱码不弹 | `%AppData%\DeskPilot\SteamCMD\logs\connection_log.txt`（实时刷盘）与 `console_log.txt` | `UpdateAuthSessionWithSteamGuardCode`、`Account Logon Denied`、`RecvMsgClientLogOnResponse.*OK` |
| 壁纸未识别或路径丢失 | `%AppData%\DeskPilot\WallpaperProfiles\imports.json` 与 `libraries.json` | 目标目录路径是否仍存在、`project.json` 或 `*.pkg` 是否完整 |
| 性能与内存异常 | 运行 `scripts/measure-performance.ps1` | 对比托盘隐藏 45 秒前后工作集、专用内存与线程数 |

## 2. 系统状态异常恢复闭环
1. **任务栏样式异常**：退出 DeskPilot 自动触发 `TaskbarBeautifier.RestoreNativeTaskbar()`（见 `src/Program.cs` 与 `src/TaskbarBeautifier.cs`）。
2. **原生桌面系统图标（此电脑/回收站等）未恢复**：关闭「顶部原生条」或正常退出 DeskPilot 自动按 `OriginalIconStates` 恢复 `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\HideDesktopIcons\NewStartPanel`。
3. **桌面图标位置错乱**：`data/icon-layout-backup.json` 保存每次排布前坐标快照，可在控制台一键还原。
4. **引擎配置损坏**：保存内置渲染器全局设置前均备份为 `config.json.deskpilot.bak`（见 `src/Wallpaper/WallpaperSettings.cs`）。
