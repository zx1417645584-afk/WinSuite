# DeskPilot UI 编码与组件复用速查（AI 友好版）

> 本文档专为高频 UI 开发与 AI 辅助编程设计：汇总 DeskPilot 纯 C# WPF UI 的目录拆分原则、现成组件工厂、主题令牌与新增页面/设置项/小组件的固定接线步骤，避免重复造轮子或破坏日间模式与休眠回收机制。

## 1. 核心约定（先看这 5 条）
1. **无 XAML，纯 C# `partial class` 组合**：全部 WPF 界面均在 `src/UI/` 下通过代码构造；编译由 `DeskPilot.csproj` 自动收录 `src/**/*.cs`。
2. **单文件体积红线（AI 单次读取友好）**：新增或修改 UI 模块时，保持单文件尽量 **≤ 800 行**（避免触发 `scripts/audit-boundaries.ps1` 的 `>1000` 行超长警告）；超出时优先按「视图构建 / 交互动作 / 弹窗 / 渲染」拆分为 `partial class`。
3. **新增文件必须登记索引**：任何新增 `src/**/*.cs` 必须同步写入 `docs/module-index.md`，否则 `scripts/check.ps1` 门禁直接失败。
4. **日间模式零反色事故**：
   - 文本、卡片、边框一律取 `UiTheme.*(GlassMode)` 令牌，严禁硬编码白色文字或深色死底。
   - 压在壁纸或封面图之上的文字/角标/画布容器，必须设置 `Tag = "KeepOverWallpaper"` 防止被 `HarmonizeDayModeTree` 改色。
5. **休眠与零泄露**：涉及页面级控件缓存字段（例如 `MainWindow` 上的临时引用）时，须在 `ReleasePageReferences()`（`src/MainWindow.cs`）置空，保障隐藏托盘 45 秒后能被 GC 回收。

---

## 2. 现成 UI 组件工厂速查（直接复用，别重写）

### A. 主题与色彩令牌（`src/UiTheme.cs`）
- **文本层级**：`UiTheme.FgPrimary(mode)` / `FgSecondary(mode)` / `FgMuted(mode)` / `FgAccent(mode)` / `FgAccentSoft(mode)` / `FgSuccess(mode)`
- **表面与卡片**：`UiTheme.CardBg(mode)` / `InnerCardBg(mode)` / `JadeCardRim(mode)` / `DividerBrush(mode)` / `InputBg(mode)` / `ControlBg(mode)` / `ControlHoverBg(mode)` / `CanvasGlassBg(mode)`
- **工具方法**：`UiTheme.BrushHex("#RRGGBB", alpha)`、`UiTheme.IsDay(mode)`、`UiTheme.ApplyGlassControlStyles(win, mode)`

### B. 控制台通用控件（`src/UI/MainWindow.Controls.cs`）
- 按钮：`MakeActionBtn(text, bgHex, fgHex, onClick)`、`MakeTinyBtn(text, onClick)`
- 开关：`MakeLumeSwitch(isOn, onChanged)`（带反向同步重载 `out Action<bool> setVisualState`）
- 表单：`MakeInputRow(parent, label, value)`、`AddLiveSliderRow(parent, label, min, max, step, currentValue, formatter, onLiveChange, onCommit)`
- 图标与日间适配：`BuildSmallItemIcon(item, size)`、`HarmonizeDayModeTree(node)`

### C. Settings 2.0 高级设计组件（`src/UI/MainWindow.Settings.Primitives.cs`）
编写任何设置页时，优先直接调用以下 9 个现成积木：
- `BuildSettingsHero(groupLabel, title, subtitle, iconGeom, accentHex, isEnabled, onMasterToggle, ...)` — 顶部头图 + 主开关
- `BuildSettingsSectionCard(title, subtitle, out StackPanel bodyStack)` — 统一圆角分组卡片
- `AddSettingToggleRow(bodyStack, title, desc, isOn, onChanged)` — 标准开关行
- `BuildSegmentedRow(...)` / `BuildSegmentedControl(...)` — 分段单选条
- `BuildInnerSubTabBar(...)` — 页内二级 Pill 标签栏
- `AddCompactSlider(...)` — 紧凑实时滑块行
- `BuildTwoColGrid(out StackPanel leftCol, out StackPanel rightCol, double gap = 28)` — 双列自适应布局
- `BuildSkinChoiceCards(skins, activeKey, onSelect)` — 液态玻璃/材质皮肤卡片组

### D. 桌面悬浮液态玻璃容器（`src/UI/LiquidGlassChrome.cs` + `LiquidGlassChrome.SurfaceHost.cs`）
- 任意独立悬浮窗/浮层直接用 `LiquidGlassChrome.CreateSurface(style, cornerRadius, opacity, child, enableHoverCaustic, includeShadowGutter)`。
- 显示前调用 `RefreshBackdropBeforeShow(...)`（顶层浮窗）或 `RefreshWallpaperRefraction(...)` / `UpdateGpuRect(...)`（贴底桌面组件），严禁自写 WGC 截屏或死循环刷新。

---

## 3. 高频场景 3 步接线清单

### 场景 1：在「设置工作台」新增一个配置项或分区
1. **模型**：在 `src/Models.cs` 给对应配置类加属性并设安全默认值。
2. **界面**：在 `src/UI/MainWindow.Settings.Sections.cs`（或对应子页）复用 `MainWindow.Settings.Primitives.cs` 的 `BuildSettingsSectionCard` / `AddSettingToggleRow` / `AddCompactSlider`。
3. **生效**：改动后调用 `_engine.SaveConfigAsync()` + `TriggerBeautyAndWidgetSync()`（或对应窗口的 `RefreshActiveInstance()`）。

### 场景 2：新增一款桌面小组件
1. **窗口类**：继承 `DesktopWidgetWindowBase`（`src/UI/DesktopWidgetWindowBase.cs`），实现 `SavePosition` / `DisableSelfInConfig`（以及按需重写 `ApplyConfig` / `SetSuspended`），放进 `src/UI/DesktopWidgetsExtra.cs` 或独立文件。
2. **注册与开关**：在 `src/Models.cs`（`DesktopWidgetsConfig`）加开关与坐标字段，并在 `src/UI/DesktopWidgetsManager.cs` 注册创建/销毁/休眠调度。
3. **设置与验收**：在 `src/UI/MainWindow.Settings.Sections.cs`（`BuildSettingsWidgetsSection`）暴露开关，最后运行 `powershell -ExecutionPolicy Bypass -File .\scripts\check.ps1`。

### 场景 3：修改控制台页面（蓝图 / 壁纸 / 翻译 / 清理）
- 先查 `docs/module-index.md` 直达目标分部文件（每个文件均 ≤ 850 行，单次读取完整上下文），改完运行 `.\build.ps1 -Test -TestFilter LumeUi` 快速验证，最终跑全量 `.\scripts\check.ps1`。
