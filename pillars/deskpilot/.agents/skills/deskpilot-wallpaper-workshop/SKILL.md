---
name: deskpilot-wallpaper-workshop
description: >-
  DeskPilot 壁纸引擎与创意工坊专题：负责原生 OpenGL 4K 引擎、WE 兼容全类型扫描(scene/video/web/pkg)、
  PKG 版本预检与一键切换新版引擎、动效参数配置、内置创意工坊可视化预览(动态 GIF 解码)、无黑框静默 SteamCMD
  登录/动态邮箱验证/批量队列下载与零自膨胀缓存清理。修改壁纸或工坊功能时激活。
---

# 双壁纸引擎与内置创意工坊规范

## 1. 核心入口
- WE 引擎发现、全目录扫描与全类型路由：`src/WallpaperEngineController.cs`、`src/Wallpaper/WallpaperEngineController.RustScene.cs`
- 纯 Rust 全类型独立壁纸进程：`src/Wallpaper/NativeWallpaperRustRunner.cs`、`rust/deskpilot-wallpaper/src/main.rs`
- 原生 OpenGL 4K 引擎：`src/NativeWallpaperEngine.cs`
- 串行切换队列：`src/Wallpaper/WallpaperManager.cs`
- 本地导入、目录关联与实时监听：`src/Wallpaper/WallpaperImports.cs`
- `general.properties` 动效与引擎全局设置：`src/Wallpaper/WallpaperSettings.cs`
- 创意工坊浏览、GIF 解码、静默 SteamCMD 与残片自洁：`src/Wallpaper/WorkshopService.cs`、`src/Wallpaper/WorkshopPreviewDecoder.cs`、`src/Wallpaper/WorkshopSteamCmdRunner.cs`
- 壁纸中心与工坊 UI：`src/UI/MainWindow.Wallpapers.cs`、`src/UI/MainWindow.Workshop.cs`、`src/UI/MainWindow.WorkshopDialogs.cs`、`src/UI/MainWindow.WallpaperSettings.cs`

## 2. 壁纸识别与防黑屏红线
1. **全目录与全类型识别**：`DetectStatus` 覆盖全固定盘符 Steam 工坊 `431960`、WE `projects\myprojects` / `defaultprojects`、内置目录与用户关联目录（最多 3 层嵌套），兼容 `scene` / `video` / `web` / `*.pkg`（含无 `project.json` 独立包）/ `application`。
2. **全类型纯 Rust 渲染与 0-VRAM 休眠**：`scene`（含 `PKGV0001..PKGV9999` / `PKGV0025`）、`video`（Media Foundation + `wgpu` 硬件解码，不支持编码自动回退系统 WebView2 HTTP 206 流媒体）、`web`（系统 WebView2 + `frame-web` WE JS API shim + `--props` 实时监听热更新）与 `application`（Job Object `KILL_ON_JOB_CLOSE`）全部路由至纯 Rust `deskpilot-wallpaper.exe`，安装包零 `wallpaper64.exe` / `libcef.dll` 残留；全屏遮挡 2 秒后自动释放 GPU 资源。
3. **参数解析与多语言适配**：动效参数界面须解析 `general.localization`（`zh-chs` 优先回退 `en-us`），保存参数写入独立 `WallpaperProfiles` JSON 后同步通知运行中的纯 Rust 实例生效。

## 3. 创意工坊体验、安全与零自膨胀红线
1. **全程无黑框与动态两步验证**：SteamCMD 安装初始化、登录、下载一律 `CreateNoWindow = true`；严禁在设置页放置静态邮箱验证码框——点击登录后通过实时监听 `connection_log.txt`（如 `cannot call UpdateAuthSessionWithSteamGuardCode`）在 1 秒内动态弹出 5 位验证码窗口。
2. **敏感凭据 DPAPI 加密**：Steam 密码仅允许使用 Windows DPAPI（`ProtectedData`，`DataProtectionScope.CurrentUser`）加密存储，严禁明文落盘或写入日志。
3. **丝滑动态预览与 0 秒释放**：预览弹窗先用缩略图 0ms 瞬开 + 165ms 淡入缩放，再后台纯内存解码原版 `GIF89a`（限 ≤640px、≤72 帧、0 磁盘临时文件），关闭弹窗瞬间停止计时器并清空帧列表（0 秒滞留）。
4. **缓存与磁盘残片自洁**：工坊缩略图使用独立 `ImageResources.WorkshopCovers`（硬限 12 MiB LRU），主窗口隐藏 45 秒后清零至 0 B；下载完成/取消及 45 秒休眠自动清理 `downloads/temp/dumps` 与超 512 KB 日志，**严禁删除 `SteamCMD\config\` 登录态与已下载壁纸**。
