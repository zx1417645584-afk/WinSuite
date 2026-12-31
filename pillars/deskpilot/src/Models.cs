using System;
using System.Collections.Generic;
using System.IO;
using System.Text;
using System.Text.Json.Serialization;
using System.Web.Script.Serialization;

namespace DeskPilot
{
    public class DesktopItem
    {
        public string Id { get; set; }
        public string Name { get; set; }
        public string DisplayName { get; set; }
        public string FullPath { get; set; }
        public string Source { get; set; } // "user" | "public"
        public string Kind { get; set; }   // "shortcut" | "directory" | "file"
        public string Extension { get; set; }
        public long SizeBytes { get; set; }
        public bool SizeApprox { get; set; }
        public int ChildCount { get; set; }
        public int FileCount { get; set; }
        public List<string> TopChildren { get; set; }
        public List<string> SampleInnerNames { get; set; }
        public int InnerImageCount { get; set; }
        public int InnerCodeCount { get; set; }
        public int InnerSpreadsheetCount { get; set; }
        public int InnerExeCount { get; set; }
        public int InnerDocCount { get; set; }
        public int InnerLogCount { get; set; }
        public bool HasCodeRepoMarker { get; set; }
        public bool HasBrowserExtMarker { get; set; }
        public string ContentReason { get; set; }
        public DateTime ModifiedAt { get; set; }

        public DesktopItem()
        {
            TopChildren = new List<string>();
            SampleInnerNames = new List<string>();
        }
        public int DaysSinceModified { get; set; }
        public string ShortcutTarget { get; set; }
        public string ShortcutComment { get; set; }
        public string UrlProtocolTarget { get; set; }
        public string PeCompany { get; set; }
        public string PeProduct { get; set; }
        public string PeDescription { get; set; }
        public string OsTypeName { get; set; }
        public string OsHandlerApp { get; set; }
        public string OsHandlerExe { get; set; }
        public int OsPerceivedType { get; set; }
        public bool ShortcutExists { get; set; }
        public bool IsBrokenShortcut { get; set; }
        public bool IsEmpty { get; set; }
        public bool HasThumbnail { get; set; }
        public string ZoneId { get; set; }
        public string FileTypeGroup { get; set; }
        public bool IsLooseFile { get; set; } // True for scattered images/docs/archives/temp -> folder-grouped; False for apps/folders -> occupy 1 desktop grid slot!
        public string SuggestedFolderName { get; set; }
        public bool IsProtected { get; set; }
        public bool IsSelfProject { get; set; }
        public string CleanupSeverity { get; set; }
    }

    public class CleanupFinding
    {
        public string Id { get; set; }
        public string ItemId { get; set; }
        public string ItemName { get; set; }
        public string FullPath { get; set; }
        public string Source { get; set; }
        public string Kind { get; set; }
        public string Extension { get; set; }
        public bool HasThumbnail { get; set; }
        public string Severity { get; set; } // "critical" | "security" | "recommended" | "review" | "optimize"
        public string Engine { get; set; }
        public string Title { get; set; }
        public string WhatIsIt { get; set; }
        public string WhyCleanable { get; set; }
        public string Impact { get; set; }
        public long ReclaimBytes { get; set; }
        public string SafeAction { get; set; }
    }

    public class CleanupSummary
    {
        public int HealthScore { get; set; }
        public int TotalFindings { get; set; }
        public long TotalReclaimBytes { get; set; }
        public Dictionary<string, int> CountsBySeverity { get; set; }
        public List<CleanupFinding> Findings { get; set; }

        public CleanupSummary()
        {
            CountsBySeverity = new Dictionary<string, int>();
            CountsBySeverity["critical"] = 0;
            CountsBySeverity["security"] = 0;
            CountsBySeverity["recommended"] = 0;
            CountsBySeverity["review"] = 0;
            CountsBySeverity["optimize"] = 0;
            Findings = new List<CleanupFinding>();
        }
    }

    /// <summary>
    /// A single desktop item pinned directly onto the Bento wing grid (immune to auto-classification).
    /// </summary>
    public class PinnedSingleTileConfig
    {
        public string Id { get; set; } = "";
        public string Path { get; set; } = "";
        public string Wing { get; set; } = "left"; // "left" | "right" | "free"
        public int Col { get; set; } = 0;          // 0..47
        public int Row { get; set; } = 0;          // 0..15
        public string CustomLabel { get; set; } = "";
        public string CustomIconPath { get; set; } = "";
        public string Accent { get; set; } = "";
        public int IconSize { get; set; } = 0;     // 0 = follow global, else 22..52
        [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
        public double? FreeX { get; set; }
        [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
        public double? FreeY { get; set; }
    }

    /// <summary>
    /// Custom pixel size override for a desktop widget (0 = use default size).
    /// </summary>
    public class WidgetSizeConfig
    {
        public int Width { get; set; } = 0;
        public int Height { get; set; } = 0;
    }

    /// <summary>
    /// A spatial region on the native Windows desktop defined by Grid Columns x Rows (Cols x Rows).
    /// Each grid cell holds 1 native desktop icon (app shortcut or folder)!
    /// </summary>
    public class DesktopZoneConfig
    {
        public string Id { get; set; }
        public string Name { get; set; }
        public string Accent { get; set; }
        public string Symbol { get; set; }
        public string Description { get; set; }
        public int StartCol { get; set; }
        public int StartRow { get; set; }
        public int Cols { get; set; } // Width in grid cells
        public int Rows { get; set; } // Height in grid cells
        public bool AutoSize { get; set; }       // Automatically calculate Cols x Rows from actual item count!
        public bool CustomPosition { get; set; } // True when user dragged StartCol/StartRow; preserves position while AutoSize still adapts Cols x Rows!
        public List<string> Keywords { get; set; }
        public List<string> Extensions { get; set; }

        // Backward-compatible Bento layout metadata (optional; defaults preserve legacy auto-zone behavior)
        public string BentoWing { get; set; } = "";             // "" auto | "left" | "right" | "free"
        public int BentoCol { get; set; } = -1;                 // -1 auto, else 0..47
        public int BentoRow { get; set; } = -1;                 // -1 auto, else >= 0
        public int BentoCols { get; set; } = 0;                 // 0 auto, else 1..24
        public int BentoRows { get; set; } = 0;                 // 0 auto, else 1..16
        public string BentoViewMode { get; set; } = "auto";     // "auto" | "icons" | "grid" | "list"
        public string BentoGroupKind { get; set; } = "auto_rule"; // "auto_rule" | "manual_group" | "single_tile"
        public int BentoIconSize { get; set; } = 0;             // 0 = follow global, else 22..52
        public string BentoHeaderMode { get; set; } = "inherit"; // "inherit" | "show" | "hide"

        // Free-canvas logical DIP coordinates relative to WorkArea top-left (null = legacy Bento/Grid layout)
        [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
        public double? FreeX { get; set; }
        [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
        public double? FreeY { get; set; }
        [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
        public double? FreeW { get; set; }
        [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
        public double? FreeH { get; set; }

        public int Capacity { get { return Math.Max(1, Cols) * Math.Max(1, Rows); } }

        public DesktopZoneConfig()
        {
            Cols = 4;
            Rows = 3;
            AutoSize = true;
            Keywords = new List<string>();
            Extensions = new List<string>();
        }

        public void NormalizeBento()
        {
            if (Keywords == null) Keywords = new List<string>();
            if (Extensions == null) Extensions = new List<string>();

            string wing = (BentoWing ?? "").Trim().ToLowerInvariant();
            BentoWing = (wing == "left" || wing == "right" || wing == "free") ? wing : "";

            int maxCol = BentoWing == "free" ? 47 : 3;
            BentoCol = BentoCol < 0 ? -1 : Math.Min(maxCol, BentoCol);
            BentoRow = BentoRow < 0 ? -1 : BentoRow;
            BentoCols = BentoCols <= 0 ? 0 : Math.Min(24, BentoCols);
            BentoRows = BentoRows <= 0 ? 0 : Math.Min(16, BentoRows);

            string viewMode = (BentoViewMode ?? "").Trim().ToLowerInvariant();
            if (viewMode != "auto" && viewMode != "icons" && viewMode != "grid" && viewMode != "list")
                viewMode = "auto";
            BentoViewMode = viewMode;

            string groupKind = (BentoGroupKind ?? "").Trim().ToLowerInvariant();
            if (groupKind != "auto_rule" && groupKind != "manual_group" && groupKind != "single_tile")
                groupKind = "auto_rule";
            BentoGroupKind = groupKind;
            BentoIconSize = BentoIconSize <= 0 ? 0 : Math.Max(22, Math.Min(52, BentoIconSize));

            string headerMode = (BentoHeaderMode ?? "").Trim().ToLowerInvariant();
            if (headerMode != "inherit" && headerMode != "show" && headerMode != "hide")
                headerMode = "inherit";
            BentoHeaderMode = headerMode;

            if (FreeX.HasValue && (double.IsNaN(FreeX.Value) || double.IsInfinity(FreeX.Value)))
                FreeX = null;
            if (FreeY.HasValue && (double.IsNaN(FreeY.Value) || double.IsInfinity(FreeY.Value)))
                FreeY = null;
            if (FreeW.HasValue && (double.IsNaN(FreeW.Value) || double.IsInfinity(FreeW.Value) || FreeW.Value <= 1.0))
                FreeW = null;
            if (FreeH.HasValue && (double.IsNaN(FreeH.Value) || double.IsInfinity(FreeH.Value) || FreeH.Value <= 1.0))
                FreeH = null;
        }
    }

    public class AutoWatchConfig
    {
        public bool Enabled { get; set; }
        public bool AutoPositionNewIcons { get; set; }
        public bool AutoFolderLooseFiles { get; set; }
        public int CooldownSeconds { get; set; }

        public AutoWatchConfig()
        {
            Enabled = false;
            AutoPositionNewIcons = true;
            AutoFolderLooseFiles = true;
            CooldownSeconds = 30;
        }
    }

    public class AiConfig
    {
        public bool Enabled { get; set; }
        public string BaseUrl { get; set; }
        public string ApiKey { get; set; }
        public string Model { get; set; }

        public AiConfig()
        {
            Enabled = false;
            BaseUrl = "https://api.deepseek.com/v1";
            ApiKey = "";
            Model = "deepseek-chat";
        }
    }

    public class TranslateHistoryItem
    {
        public string Id { get; set; }
        public string Timestamp { get; set; }
        public string Mode { get; set; } // "text" | "screenshot"
        public string SourceLang { get; set; }
        public string TargetLang { get; set; }
        public string Scene { get; set; }
        public string ModelTier { get; set; } // "standard" | "advanced"
        public string SourceText { get; set; }
        public string TranslatedText { get; set; }
    }

    public class TranslateConfig
    {
        public string SourceLang { get; set; }       // "auto" | "zh" | "en" | "ja" | "ko" | "fr" | "de" | "es" | "ru"
        public string TargetLang { get; set; }       // "zh" | "en" | "ja" | "ko" | "fr" | "de" | "es" | "ru" | "auto"
        public string Scene { get; set; }            // "general" | "tech" | "academic" | "business" | "gaming" | "ecommerce"
        public string ModelTier { get; set; }        // "standard" (deepseek-chat) | "advanced" (deepseek-reasoner)
        public bool AutoTranslateOnInput { get; set; }
        public bool GlobalHotkeyEnabled { get; set; }
        public string ScreenshotHotkey { get; set; } // "Alt+Q" | "Ctrl+Alt+D" | "Alt+S" | "Ctrl+Shift+T" | "F2"
        public bool DefaultOverlayMode { get; set; }

        public TranslateConfig()
        {
            SourceLang = "auto";
            TargetLang = "zh";
            Scene = "general";
            ModelTier = "standard";
            AutoTranslateOnInput = true;
            GlobalHotkeyEnabled = true;
            ScreenshotHotkey = "Alt+Q";
            DefaultOverlayMode = true;
        }
    }

    public class TaskbarBeautyConfig
    {
        public bool Enabled { get; set; }
        public string Style { get; set; } // "transparent" | "blur" | "acrylic" | "translucent" | "default"
        public int BackgroundAlpha { get; set; } // 0..100 (%)
        public bool CenterIcons { get; set; }
        public bool SmoothAnimation { get; set; }
        public double AnimationSpeed { get; set; } // 0.10..0.60
        public bool OpaqueOnMaximize { get; set; }
        public int HorizontalOffsetPx { get; set; }
        public bool AutoHideTaskbar { get; set; }
        public bool RevealOnFullscreenEdge { get; set; }
        public bool SkipEdgeRevealInGames { get; set; }
        public int EdgeRevealDelayMs { get; set; } // 0..500 ms
        public bool HideTaskbarSearch { get; set; }
        public bool HideTaskbarTaskView { get; set; }
        public bool HighlightTaskbarIcons { get; set; }
        public string TaskbarContrastMode { get; set; } // "auto" | "white" | "system"
        public bool HideDesktopIcons { get; set; }
        // Reversible OS-state backups (-1 = not backed up / untouched)
        public int OriginalAutoHideState { get; set; }
        public int OriginalSearchMode { get; set; }
        public int OriginalTaskViewState { get; set; }
        public int OriginalSystemUsesLightTheme { get; set; }
        public int OriginalDesktopIconsVisible { get; set; }

        public TaskbarBeautyConfig()
        {
            Enabled = false;
            Style = "transparent";
            BackgroundAlpha = 45;
            CenterIcons = true;
            SmoothAnimation = true;
            AnimationSpeed = 0.34;
            OpaqueOnMaximize = false;
            HorizontalOffsetPx = 0;
            AutoHideTaskbar = false;
            RevealOnFullscreenEdge = true;
            SkipEdgeRevealInGames = true;
            EdgeRevealDelayMs = 140;
            HideTaskbarSearch = false;
            HideTaskbarTaskView = false;
            HighlightTaskbarIcons = true;
            TaskbarContrastMode = "auto";
            HideDesktopIcons = false;
            OriginalAutoHideState = -1;
            OriginalSearchMode = -1;
            OriginalTaskViewState = -1;
            OriginalSystemUsesLightTheme = -1;
            OriginalDesktopIconsVisible = -1;
        }
    }

    public class DockItemConfig
    {
        public string Id { get; set; }
        public string Label { get; set; }
        public string Kind { get; set; }   // "sys" | "app" | "separator"
        public string Target { get; set; } // "start" | "taskview" | "recycle" | "power" | "deskpilot" | full file/folder path
        public string Arguments { get; set; }

        public DockItemConfig()
        {
            Id = Guid.NewGuid().ToString("N").Substring(0, 8);
            Kind = "app";
        }
    }

    public class DockBarConfig
    {
        public bool Enabled { get; set; }
        public string Style { get; set; }          // "reflection" | "glass_pill" | "minimal"
        public string Orientation { get; set; }    // "horizontal" | "vertical"
        public double TiltAngleDeg { get; set; }   // -45..45 degrees
        public string LayerMode { get; set; }      // "smart" | "topmost" | "desktop"
        public string HoverEffect { get; set; }    // "magnify" | "bounce" | "glow" | "none"

        // Size & spacing
        public int IconSize { get; set; }          // 28..80 px
        public int IconSpacing { get; set; }       // 2..36 px
        public int BottomMarginPx { get; set; }    // 0..screenHeight px
        public int HorizontalOffsetPx { get; set; }// signed DIP offset from horizontal center (0 = centered)

        // Opacity & backdrop
        public double DockOpacity { get; set; }    // 0.30..1.00
        public double BackdropOpacity { get; set; }// 0.00..0.95
        public int BackdropRadius { get; set; }    // 0..32 px
        public double IconShadowOpacity { get; set; } // 0.00..1.00

        // Mirror reflection
        public bool ShowReflection { get; set; }
        public double ReflectionOpacity { get; set; }     // 0.10..1.00
        public double ReflectionHeightRatio { get; set; } // 0.15..0.85
        public int ReflectionGapPx { get; set; }          // -4..14 px
        public double ReflectionBlur { get; set; }        // 0.0..8.0 px

        // Animation & tooltip
        public double HoverScale { get; set; }     // 1.00..1.80
        public double HoverRadius { get; set; }    // 1.0..4.5 icon counts
        public int HoverLiftPx { get; set; }       // 0..26 px
        public double AnimationSpeed { get; set; } // 0.08..0.55
        public bool ShowTooltip { get; set; }
        public int TooltipFontSize { get; set; }   // 10..16 px

        // Running-window linkage, 4-segment layout & global summon hotkey
        public bool ActivateRunningWindow { get; set; }
        public bool ShowRunningIndicator { get; set; }
        public bool ShowLaunchpadButton { get; set; }
        public bool ShowRunningAppsSection { get; set; }
        public bool ShowControlCenterButton { get; set; }
        public bool SummonHotkeyEnabled { get; set; }
        public string SummonHotkey { get; set; }

        public List<DockItemConfig> Items { get; set; }

        public DockBarConfig()
        {
            Enabled = false;
            Style = "liquid";
            Orientation = "horizontal";
            TiltAngleDeg = 0.0;
            LayerMode = "desktop";
            HoverEffect = "magnify";

            IconSize = 46;
            IconSpacing = 12;
            BottomMarginPx = 8;
            HorizontalOffsetPx = 0;

            DockOpacity = 1.0;
            BackdropOpacity = 0.24;
            BackdropRadius = 24;
            IconShadowOpacity = 0.42;

            ShowReflection = false;
            ReflectionOpacity = 0.68;
            ReflectionHeightRatio = 0.68;
            ReflectionGapPx = 0;
            ReflectionBlur = 1.2;

            HoverScale = 1.38;
            HoverRadius = 2.4;
            HoverLiftPx = 6;
            AnimationSpeed = 0.26;
            ShowTooltip = true;
            TooltipFontSize = 12;

            ActivateRunningWindow = true;
            ShowRunningIndicator = true;
            ShowLaunchpadButton = true;
            ShowRunningAppsSection = true;
            ShowControlCenterButton = true;
            SummonHotkeyEnabled = false;
            SummonHotkey = "Alt+D";

            Items = new List<DockItemConfig>();
        }
    }

    public class NativeWallpaperConfig
    {
        public bool Enabled { get; set; }
        public string ActiveWallpaperId { get; set; }
        public int TargetFps { get; set; }            // 60 | 30
        public bool PauseOnOccluded { get; set; }
        public bool AutoPauseWe { get; set; }
        public bool ForceCompatPresent { get; set; }  // Compat GDI-FBO present for legacy GPU drivers / Win11 24H2 / RDP
        public bool SuppressWeAutoRestore { get; set; } // True only when user explicitly stopped the built-in WE renderer

        // 10 live real-time shader parameters (identical to Wallpaper Engine sliders!)
        public double ShipScale { get; set; }         // 0.70 .. 1.35
        public double WaveSpeed { get; set; }         // 0.00 .. 2.50
        public double WaveHeight { get; set; }        // 0.20 .. 2.20
        public double Turbulence { get; set; }        // 0.00 .. 2.20
        public double FoamStrength { get; set; }      // 0.00 .. 2.00
        public double CloudSpeed { get; set; }        // 0.00 .. 2.50
        public double SparkleStrength { get; set; }   // 0.00 .. 2.50
        public double RockStrength { get; set; }      // 0.00 .. 2.50
        public double BobStrength { get; set; }       // 0.00 .. 2.50
        public double SailWind { get; set; }          // 0.00 .. 2.50

        public NativeWallpaperConfig()
        {
            Enabled = false;
            ActiveWallpaperId = "thousand_sunny_starry_sea";
            TargetFps = 60;
            PauseOnOccluded = true;
            AutoPauseWe = true;
            ResetVisualDefaults();
        }

        public void ResetVisualDefaults()
        {
            ShipScale = 1.0;
            WaveSpeed = 1.0;
            WaveHeight = 1.0;
            Turbulence = 1.0;
            FoamStrength = 1.0;
            CloudSpeed = 1.0;
            SparkleStrength = 1.0;
            RockStrength = 1.0;
            BobStrength = 1.0;
            SailWind = 1.0;
        }
    }

    public class TopSystemBarConfig
    {
        public bool Enabled { get; set; }
        public bool HideNativeSystemIcons { get; set; }
        public bool ShowLabels { get; set; }
        public string Style { get; set; }          // "glass_pill" | "reflection" | "minimal"
        public string Orientation { get; set; }    // "horizontal" | "vertical"
        public double TiltAngleDeg { get; set; }   // -45..45 degrees
        public string LayerMode { get; set; }      // "desktop" | "smart" | "topmost"
        public string HoverEffect { get; set; }    // "magnify" | "bounce" | "glow" | "none"

        // Size & spacing
        public int IconSize { get; set; }          // 16..64 px
        public int IconSpacing { get; set; }       // 2..36 px
        public int TopMarginPx { get; set; }       // 0..workHeight px
        public int HorizontalOffsetPx { get; set; }// signed DIP offset from screen horizontal center (0 = centered)
        [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
        public double? FreeX { get; set; }
        [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
        public double? FreeY { get; set; }

        // Opacity & backdrop
        public double BarOpacity { get; set; }        // 0.30..1.00
        public double BackdropOpacity { get; set; }   // 0.00..0.95
        public int BackdropRadius { get; set; }       // 0..32 px
        public double IconShadowOpacity { get; set; } // 0.00..1.00

        // Mirror reflection
        public bool ShowReflection { get; set; }
        public double ReflectionOpacity { get; set; }     // 0.10..1.00
        public double ReflectionHeightRatio { get; set; } // 0.15..1.00
        public int ReflectionGapPx { get; set; }          // -4..14 px
        public double ReflectionBlur { get; set; }        // 0.0..8.0 px

        // Animation & tooltip
        public double HoverScale { get; set; }     // 1.00..1.80
        public double HoverRadius { get; set; }    // 1.0..4.5 item counts
        public int HoverLiftPx { get; set; }       // 0..26 px
        public double AnimationSpeed { get; set; } // 0.08..0.55
        public bool ShowTooltip { get; set; }
        public int TooltipFontSize { get; set; }   // 10..16 px

        public Dictionary<string, int> OriginalIconStates { get; set; }

        public TopSystemBarConfig()
        {
            Enabled = true;
            HideNativeSystemIcons = true;
            ShowLabels = false;
            Style = "liquid";
            Orientation = "horizontal";
            TiltAngleDeg = 0.0;
            LayerMode = "desktop";
            HoverEffect = "magnify";

            IconSize = 28;
            IconSpacing = 12;
            TopMarginPx = 14;
            HorizontalOffsetPx = 0;

            BarOpacity = 1.0;
            BackdropOpacity = 0.68;
            BackdropRadius = 16;
            IconShadowOpacity = 0.42;

            ShowReflection = false;
            ReflectionOpacity = 0.60;
            ReflectionHeightRatio = 0.55;
            ReflectionGapPx = 0;
            ReflectionBlur = 1.2;

            HoverScale = 1.32;
            HoverRadius = 2.2;
            HoverLiftPx = 6;
            AnimationSpeed = 0.26;
            ShowTooltip = true;
            TooltipFontSize = 12;

            OriginalIconStates = new Dictionary<string, int>();
        }
    }

    public class DesktopQuickHideConfig
    {
        public bool Enabled { get; set; }
        public bool DoubleClickDesktopToToggle { get; set; }
        public bool AutoHideIdleEnabled { get; set; }
        public int AutoHideDelaySeconds { get; set; }
        public bool HideZoneFramesToo { get; set; }
        public bool ShowOnDesktopInput { get; set; }

        public DesktopQuickHideConfig()
        {
            Enabled = false;
            DoubleClickDesktopToToggle = true;
            AutoHideIdleEnabled = false;
            AutoHideDelaySeconds = 12;
            HideZoneFramesToo = true;
            ShowOnDesktopInput = true;
        }
    }

    public class RadialMenuActionConfig
    {
        public string Id { get; set; }
        public string Label { get; set; }
        public string Glyph { get; set; }
        public string Target { get; set; }

        public RadialMenuActionConfig()
        {
            Id = string.Empty;
            Label = string.Empty;
            Glyph = string.Empty;
            Target = string.Empty;
        }
    }

    public class RadialMenuConfig
    {
        public bool Enabled { get; set; }
        public string Hotkey { get; set; } // e.g. "Alt+Space", "Alt+W", "Ctrl+Shift+Space"
        public string MaterialStyle { get; set; } // "liquid" | "matte" | "frost"
        public int DiameterPx { get; set; }
        public List<RadialMenuActionConfig> Actions { get; set; }

        public RadialMenuConfig()
        {
            Enabled = false;
            Hotkey = "Alt+W";
            MaterialStyle = "liquid";
            DiameterPx = 304;
            Actions = new List<RadialMenuActionConfig>();
        }
    }

    public class DesktopOrganizerConfig
    {
        public bool Enabled { get; set; }
        public bool Expanded { get; set; }
        public string ActiveTab { get; set; } // "desktop" | "files"
        public string ActiveZoneId { get; set; } // "all" or specific zone Id
        public double PosX { get; set; }
        public double PosY { get; set; }
        public double ExpandedWidth { get; set; }
        public double ExpandedHeight { get; set; }

        public DesktopOrganizerConfig()
        {
            Enabled = false;
            Expanded = false;
            ActiveTab = "desktop";
            ActiveZoneId = "all";
            PosX = -1;
            PosY = -1;
            ExpandedWidth = 344;
            ExpandedHeight = 450;
        }
    }

    public class TodoItemConfig
    {
        public string Id { get; set; }
        public string Title { get; set; }
        public string TimeHint { get; set; }
        public bool Done { get; set; }

        public TodoItemConfig()
        {
            Id = Guid.NewGuid().ToString("N").Substring(0, 8);
            Title = "";
            TimeHint = "";
            Done = false;
        }
    }

    public class DynamicIslandConfig
    {
        public bool Enabled { get; set; }
        public bool Expanded { get; set; }
        public string Skin { get; set; } // "obsidian" | "liquid" | "aurora" | "crystal"
        public int TopMarginPx { get; set; }
        public int HorizontalOffsetPx { get; set; }

        public DynamicIslandConfig()
        {
            Enabled = false;
            Expanded = false;
            Skin = "liquid";
            TopMarginPx = 10;
            HorizontalOffsetPx = 0;
        }
    }

    public class LaunchpadConfig
    {
        public List<string> PinnedPaths { get; set; }

        public LaunchpadConfig()
        {
            PinnedPaths = new List<string>();
        }
    }

    public class ClipboardHistoryConfig
    {
        public bool Enabled { get; set; }
        public string Hotkey { get; set; }
        public int MaxItems { get; set; }
        public int MaxImageMemoryMb { get; set; }
        public bool FilterSensitive { get; set; }
        public bool PersistHistory { get; set; }
        public bool PasteBackAutomatically { get; set; }
        public string MaterialStyle { get; set; }

        public ClipboardHistoryConfig()
        {
            Enabled = true;
            Hotkey = "Alt+V";
            MaxItems = 60;
            MaxImageMemoryMb = 16;
            FilterSensitive = true;
            PersistHistory = true;
            PasteBackAutomatically = true;
            MaterialStyle = "liquid";
        }
    }

    public class QuickSearchConfig
    {
        public bool Enabled { get; set; }
        public string Hotkey { get; set; }
        public bool UseEverythingIpc { get; set; }
        public bool FallbackLocalSearch { get; set; }
        public int MaxResults { get; set; }
        public string MaterialStyle { get; set; }

        public QuickSearchConfig()
        {
            Enabled = true;
            Hotkey = "Alt+D";
            UseEverythingIpc = true;
            FallbackLocalSearch = true;
            MaxResults = 50;
            MaterialStyle = "liquid";
        }
    }

    public class DesktopWidgetsConfig
    {
        public string MaterialStyle { get; set; } // "liquid" | "matte" | "frost" | "minimal"
        public bool EnableWallpaperRefraction { get; set; }
        public double WidgetOpacity { get; set; }

        // 1. Clock widget
        public bool ClockEnabled { get; set; }
        public double ClockX { get; set; }
        public double ClockY { get; set; }
        public string ClockStyle { get; set; } // "minimal" | "card" | "digital"

        // 2. Pomodoro widget
        public bool PomodoroEnabled { get; set; }
        public double PomodoroX { get; set; }
        public double PomodoroY { get; set; }
        public int FocusMinutes { get; set; }
        public int ShortBreakMinutes { get; set; }
        public int LongBreakMinutes { get; set; }

        // 3. Countdown widget
        public bool CountdownEnabled { get; set; }
        public double CountdownX { get; set; }
        public double CountdownY { get; set; }
        public string CountdownTitle { get; set; }
        public string CountdownTargetDate { get; set; } // "yyyy-MM-dd"

        // 4. Quick Note widget
        public bool NoteEnabled { get; set; }
        public double NoteX { get; set; }
        public double NoteY { get; set; }
        public double NoteWidth { get; set; }
        public double NoteHeight { get; set; }
        public string NoteTitle { get; set; }
        public string NoteText { get; set; }

        // 5. Audio Spectrum widget (WASAPI Loopback + FFT, auto-sleeps on silence/occlusion)
        public bool SpectrumEnabled { get; set; }
        public double SpectrumX { get; set; }
        public double SpectrumY { get; set; }
        public double SpectrumWidth { get; set; }
        public double SpectrumHeight { get; set; }
        public int SpectrumBarCount { get; set; }
        public string SpectrumPalette { get; set; } // "aurora" | "ocean" | "sunset" | "mono"

        // 6. System Media (SMTC) widget
        public bool MediaEnabled { get; set; }
        public double MediaX { get; set; }
        public double MediaY { get; set; }

        // 7. Month Calendar widget
        public bool CalendarEnabled { get; set; }
        public double CalendarX { get; set; }
        public double CalendarY { get; set; }

        // 8. Weather widget
        public bool WeatherEnabled { get; set; }
        public double WeatherX { get; set; }
        public double WeatherY { get; set; }
        public string WeatherCity { get; set; }

        // 9. Todo List widget (shared with Top Dynamic Island)
        public bool TodoEnabled { get; set; }
        public double TodoX { get; set; }
        public double TodoY { get; set; }
        public List<TodoItemConfig> TodoItems { get; set; }

        // 10. Chinese Almanac (Lunar & Daily Auspicious) widget
        public bool AlmanacEnabled { get; set; }
        public double AlmanacX { get; set; }
        public double AlmanacY { get; set; }

        // 11. System Performance 3-Rings (CPU / GPU / MEM + Net) widget
        public bool PerfEnabled { get; set; }
        public double PerfX { get; set; }
        public double PerfY { get; set; }

        // 12. Time Photo Frame carousel widget
        public bool PhotoEnabled { get; set; }
        public double PhotoX { get; set; }
        public double PhotoY { get; set; }
        public string PhotoFolder { get; set; }
        public int PhotoIntervalSeconds { get; set; }

        // Per-widget custom size overrides (widgetId -> { Width, Height })
        public Dictionary<string, WidgetSizeConfig> CustomSizes { get; set; } = new Dictionary<string, WidgetSizeConfig>();

        public DesktopWidgetsConfig()
        {
            MaterialStyle = "liquid";
            EnableWallpaperRefraction = true;
            WidgetOpacity = 0.96;

            ClockEnabled = false;
            ClockX = -1;
            ClockY = -1;
            ClockStyle = "card";

            PomodoroEnabled = false;
            PomodoroX = -1;
            PomodoroY = -1;
            FocusMinutes = 25;
            ShortBreakMinutes = 5;
            LongBreakMinutes = 15;

            CountdownEnabled = false;
            CountdownX = -1;
            CountdownY = -1;
            CountdownTitle = "目标倒计时";
            CountdownTargetDate = DateTime.Today.AddDays(30).ToString("yyyy-MM-dd");

            NoteEnabled = false;
            NoteX = -1;
            NoteY = -1;
            NoteWidth = 264;
            NoteHeight = 210;
            NoteTitle = "桌面轻便签";
            NoteText = "• 双击桌面空白处可一键显隐图标\n• 按 Alt+W 呼出液态玻璃轮盘\n• 点击此处即可直接编辑便签";

            SpectrumEnabled = false;
            SpectrumX = -1;
            SpectrumY = -1;
            SpectrumWidth = 340;
            SpectrumHeight = 84;
            SpectrumBarCount = 28;
            SpectrumPalette = "aurora";

            MediaEnabled = false;
            MediaX = -1;
            MediaY = -1;

            CalendarEnabled = false;
            CalendarX = -1;
            CalendarY = -1;

            WeatherEnabled = false;
            WeatherX = -1;
            WeatherY = -1;
            WeatherCity = "";

            TodoEnabled = false;
            TodoX = -1;
            TodoY = -1;
            TodoItems = new List<TodoItemConfig>();

            AlmanacEnabled = false;
            AlmanacX = -1;
            AlmanacY = -1;

            PerfEnabled = false;
            PerfX = -1;
            PerfY = -1;

            PhotoEnabled = false;
            PhotoX = -1;
            PhotoY = -1;
            PhotoFolder = "";
            PhotoIntervalSeconds = 12;
            CustomSizes = new Dictionary<string, WidgetSizeConfig>();
        }
    }

    public class DeskPilotConfig
    {
        public List<DesktopZoneConfig> Zones { get; set; }
        public Dictionary<string, string> ManualZoneOverrides { get; set; } // fullPath -> zoneId
        public List<string> ProtectedPaths { get; set; }
        public List<PinnedSingleTileConfig> PinnedSingleTiles { get; set; } = new List<PinnedSingleTileConfig>();
        public string ActiveLayoutMode { get; set; } // "function" | "filetype"
        public int GridTotalCols { get; set; }
        public int GridTotalRows { get; set; }
        public string LastScreenSignature { get; set; }
        public int MarginLeftPx { get; set; }
        public int MarginTopPx { get; set; }
        public bool ShowDesktopZoneFrames { get; set; }
        public string ZoneFrameStyle { get; set; } // "hud" | "hairline" | "frosted" | "minimal" | "liquid"
        public string GlobalSkin { get; set; } = "liquid"; // "liquid" | "aurora" | "crystal" | "obsidian" | "frosted" | "hairline" | "hud" | "minimal"
        public double ZoneFrameOpacity { get; set; }
        public int GlobalGlassVersion { get; set; } // One-time upgrade marker for global Lume Liquid Glass default
        public string PanelGlassMode { get; set; } // "lume_dark" | "lume_light" (legacy "day"/"frost"/"crystal"/"deep" mapped automatically)
        public string GlassBackdropQuality { get; set; } // "performance" (640x360) | "balanced" (1280x720) | "ultra" (1920x1080)
        public bool SpatialFoldEnabled { get; set; }
        public string SpatialFoldMode { get; set; } // "adaptive" | "trifold"
        public double SpatialFoldMaxAngle { get; set; } // 0.0..22.0 degrees
        public bool SpatialFoldHoverFlatten { get; set; }
        public double SpatialFoldFlatCenterRatio { get; set; } = 0.30; // 0.10..0.50
        public double SpatialFoldHoverFlattenRatio { get; set; } = 0.32; // 0.0..0.60
        public double PrismaticRimIntensity { get; set; } // 0.0..1.0
        public int BentoIconSize { get; set; } = 34; // 22..52
        public double BentoLabelFontSize { get; set; } = 10.0; // 8.0..14.0
        public int BentoCardCornerRadius { get; set; } = 18; // 0..28 (0 = sharp square corners)
        public double BentoCardOpacity { get; set; } = 0.96; // 0.50..1.0
        public int BentoMagneticGapPx { get; set; } = 10; // 4..24
        public bool BentoShowMagneticSeams { get; set; } = true;
        public bool BentoShowCardHeaders { get; set; } = true;
        public AutoWatchConfig AutoWatch { get; set; }
        public AiConfig Ai { get; set; }
        public TranslateConfig Translate { get; set; }
        public TaskbarBeautyConfig TaskbarBeauty { get; set; }
        public DockBarConfig Dock { get; set; }
        public TopSystemBarConfig TopSystemBar { get; set; }
        public NativeWallpaperConfig NativeWallpaper { get; set; }
        public DesktopQuickHideConfig QuickHide { get; set; }
        public RadialMenuConfig RadialMenu { get; set; }
        public DesktopWidgetsConfig Widgets { get; set; }
        public DesktopOrganizerConfig Organizer { get; set; }
        public LaunchpadConfig Launchpad { get; set; }
        public DynamicIslandConfig DynamicIsland { get; set; }
        public ClipboardHistoryConfig ClipboardHistory { get; set; }
        public QuickSearchConfig QuickSearch { get; set; }

        public DeskPilotConfig()
        {
            Zones = new List<DesktopZoneConfig>();
            ManualZoneOverrides = new Dictionary<string, string>();
            ProtectedPaths = new List<string>();
            PinnedSingleTiles = new List<PinnedSingleTileConfig>();
            ActiveLayoutMode = "function";
            GridTotalCols = 24;
            GridTotalRows = 9;
            MarginLeftPx = 12;
            MarginTopPx = 14;
            ShowDesktopZoneFrames = true;
            ZoneFrameStyle = "liquid";
            GlobalSkin = "liquid";
            ZoneFrameOpacity = 0.0;
            GlobalGlassVersion = 1;
            PanelGlassMode = "lume_dark";
            GlassBackdropQuality = "balanced";
            SpatialFoldEnabled = true;
            SpatialFoldMode = "adaptive";
            SpatialFoldMaxAngle = 10.0;
            SpatialFoldHoverFlatten = true;
            SpatialFoldFlatCenterRatio = 0.30;
            SpatialFoldHoverFlattenRatio = 0.32;
            PrismaticRimIntensity = 0.78;
            BentoIconSize = 34;
            BentoLabelFontSize = 10.0;
            BentoCardCornerRadius = 18;
            BentoCardOpacity = 0.96;
            BentoMagneticGapPx = 10;
            BentoShowMagneticSeams = true;
            BentoShowCardHeaders = true;
            AutoWatch = new AutoWatchConfig();
            Ai = new AiConfig();
            Translate = new TranslateConfig();
            TaskbarBeauty = new TaskbarBeautyConfig();
            Dock = new DockBarConfig();
            TopSystemBar = new TopSystemBarConfig();
            NativeWallpaper = new NativeWallpaperConfig();
            QuickHide = new DesktopQuickHideConfig();
            RadialMenu = new RadialMenuConfig();
            Widgets = new DesktopWidgetsConfig();
            Organizer = new DesktopOrganizerConfig();
            Launchpad = new LaunchpadConfig();
            DynamicIsland = new DynamicIslandConfig();
            ClipboardHistory = new ClipboardHistoryConfig();
            QuickSearch = new QuickSearchConfig();
        }

        public static string NormalizeGlobalSkin(string value)
        {
            if (string.IsNullOrWhiteSpace(value)) return "liquid";
            switch (value.Trim().ToLowerInvariant())
            {
                case "liquid": return "liquid";
                case "aurora": return "aurora";
                case "crystal": return "crystal";
                case "obsidian":
                case "matte":
                    return "obsidian";
                case "frosted":
                case "frost":
                    return "frosted";
                case "hairline": return "hairline";
                case "hud": return "hud";
                case "minimal": return "minimal";
                default: return "liquid";
            }
        }

        public static string NormalizeGlassBackdropQuality(string value)
        {
            if (string.IsNullOrWhiteSpace(value)) return "balanced";
            switch (value.Trim().ToLowerInvariant())
            {
                case "performance":
                case "low":
                case "eco":
                case "640x360":
                    return "performance";
                case "ultra":
                case "high":
                case "hd":
                case "1080p":
                case "1920x1080":
                    return "ultra";
                case "balanced":
                case "medium":
                case "720p":
                case "1280x720":
                default:
                    return "balanced";
            }
        }

        public static (int Width, int Height) GetGlassBackdropMaxSize(string quality)
        {
            switch (NormalizeGlassBackdropQuality(quality))
            {
                case "performance": return (640, 360);
                case "ultra": return (1920, 1080);
                default: return (1280, 720);
            }
        }

        public static string FormatGlassBackdropMaxSize(string quality)
        {
            var size = GetGlassBackdropMaxSize(quality);
            return string.Format("{0}x{1}", size.Width, size.Height);
        }

        public static string NormalizeSpatialFoldMode(string mode)
        {
            if (string.IsNullOrWhiteSpace(mode)) return "adaptive";
            return string.Equals(mode.Trim(), "trifold", StringComparison.OrdinalIgnoreCase)
                ? "trifold"
                : "adaptive";
        }

        public static double ClampSpatialFoldMaxAngle(double angle)
        {
            return Math.Max(0.0, Math.Min(22.0, (double.IsNaN(angle) || double.IsInfinity(angle)) ? 10.0 : angle));
        }

        public static double ClampSpatialFoldFlatCenterRatio(double v)
        {
            if (double.IsNaN(v) || double.IsInfinity(v) || v <= 0.01) return 0.30;
            return Math.Max(0.10, Math.Min(0.50, v));
        }

        public static double ClampSpatialFoldHoverFlattenRatio(double v)
        {
            if (double.IsNaN(v) || double.IsInfinity(v)) return 0.32;
            return Math.Max(0.0, Math.Min(0.60, v));
        }

        public static double ClampPrismaticRimIntensity(double v)
        {
            return Math.Max(0.0, Math.Min(1.0, (double.IsNaN(v) || double.IsInfinity(v)) ? 0.78 : v));
        }

        public static int ClampBentoIconSize(int v)
        {
            if (v == 0) return 34;
            return Math.Max(22, Math.Min(52, v));
        }

        public static double ClampBentoLabelFontSize(double v)
        {
            if (double.IsNaN(v) || double.IsInfinity(v) || v <= 0.1) return 10.0;
            return Math.Max(8.0, Math.Min(14.0, v));
        }

        public static int ClampBentoCardCornerRadius(int v)
        {
            return Math.Max(0, Math.Min(28, v));
        }

        public static double ClampBentoCardOpacity(double v)
        {
            if (double.IsNaN(v) || double.IsInfinity(v) || v <= 0.01) return 0.96;
            return Math.Max(0.50, Math.Min(1.0, v));
        }

        public static int ClampBentoMagneticGapPx(int v)
        {
            if (v == 0) return 10;
            return Math.Max(4, Math.Min(24, v));
        }

        /// <summary>
        /// Null-guards and normalizes backward-compatible Bento fields, pinned single tiles,
        /// and widget custom sizes without breaking existing config.json schemas.
        /// </summary>
        public void Normalize()
        {
            if (Zones == null) Zones = new List<DesktopZoneConfig>();
            Zones.RemoveAll(z => z == null);
            for (int i = 0; i < Zones.Count; i++)
            {
                Zones[i].NormalizeBento();
            }

            if (ManualZoneOverrides == null) ManualZoneOverrides = new Dictionary<string, string>();
            if (ProtectedPaths == null) ProtectedPaths = new List<string>();

            if (PinnedSingleTiles == null) PinnedSingleTiles = new List<PinnedSingleTileConfig>();
            PinnedSingleTiles.RemoveAll(t => t == null);
            for (int i = 0; i < PinnedSingleTiles.Count; i++)
            {
                var tile = PinnedSingleTiles[i];
                tile.Id = (tile.Id ?? "").Trim();
                tile.Path = (tile.Path ?? "").Trim();
                string wing = (tile.Wing ?? "").Trim().ToLowerInvariant();
                tile.Wing = (wing == "right" || wing == "free") ? wing : "left";
                int maxCol = tile.Wing == "free" ? 47 : 3;
                tile.Col = Math.Max(0, Math.Min(maxCol, tile.Col));
                tile.Row = Math.Max(0, Math.Min(15, tile.Row));
                tile.CustomLabel = (tile.CustomLabel ?? "").Trim();
                tile.CustomIconPath = (tile.CustomIconPath ?? "").Trim();
                tile.Accent = (tile.Accent ?? "").Trim();
                tile.IconSize = tile.IconSize <= 0 ? 0 : Math.Max(22, Math.Min(52, tile.IconSize));
                if (tile.FreeX.HasValue && (double.IsNaN(tile.FreeX.Value) || double.IsInfinity(tile.FreeX.Value)))
                    tile.FreeX = null;
                if (tile.FreeY.HasValue && (double.IsNaN(tile.FreeY.Value) || double.IsInfinity(tile.FreeY.Value)))
                    tile.FreeY = null;
            }

            if (TopSystemBar != null)
            {
                if (TopSystemBar.FreeX.HasValue && (double.IsNaN(TopSystemBar.FreeX.Value) || double.IsInfinity(TopSystemBar.FreeX.Value)))
                    TopSystemBar.FreeX = null;
                if (TopSystemBar.FreeY.HasValue && (double.IsNaN(TopSystemBar.FreeY.Value) || double.IsInfinity(TopSystemBar.FreeY.Value)))
                    TopSystemBar.FreeY = null;
            }

            GlobalSkin = NormalizeGlobalSkin(GlobalSkin);

            if (Widgets == null) Widgets = new DesktopWidgetsConfig();
            if (Widgets.CustomSizes == null)
            {
                Widgets.CustomSizes = new Dictionary<string, WidgetSizeConfig>();
            }
            else if (Widgets.CustomSizes.Count > 0)
            {
                var cleanedSizes = new Dictionary<string, WidgetSizeConfig>();
                foreach (var kv in Widgets.CustomSizes)
                {
                    string key = (kv.Key ?? "").Trim();
                    if (string.IsNullOrEmpty(key) || kv.Value == null) continue;
                    cleanedSizes[key] = new WidgetSizeConfig
                    {
                        Width = Math.Max(0, kv.Value.Width),
                        Height = Math.Max(0, kv.Value.Height)
                    };
                }
                Widgets.CustomSizes = cleanedSizes;
            }

            GlassBackdropQuality = NormalizeGlassBackdropQuality(GlassBackdropQuality);
            SpatialFoldMode = NormalizeSpatialFoldMode(SpatialFoldMode);
            SpatialFoldMaxAngle = ClampSpatialFoldMaxAngle(SpatialFoldMaxAngle);
            SpatialFoldFlatCenterRatio = ClampSpatialFoldFlatCenterRatio(SpatialFoldFlatCenterRatio);
            SpatialFoldHoverFlattenRatio = ClampSpatialFoldHoverFlattenRatio(SpatialFoldHoverFlattenRatio);
            PrismaticRimIntensity = ClampPrismaticRimIntensity(PrismaticRimIntensity);
            BentoIconSize = ClampBentoIconSize(BentoIconSize);
            BentoLabelFontSize = ClampBentoLabelFontSize(BentoLabelFontSize);
            BentoCardCornerRadius = ClampBentoCardCornerRadius(BentoCardCornerRadius);
            BentoCardOpacity = ClampBentoCardOpacity(BentoCardOpacity);
            BentoMagneticGapPx = ClampBentoMagneticGapPx(BentoMagneticGapPx);
        }
    }

    public class DesktopSnapshot
    {
        public DateTime ScannedAt { get; set; }
        public string UserDesktopPath { get; set; }
        public string PublicDesktopPath { get; set; }
        public long TotalSizeBytes { get; set; }
        public List<DesktopItem> Items { get; set; }
        public CleanupSummary Cleanup { get; set; }
        public bool CleanupAnalyzed { get; set; }

        public DesktopSnapshot()
        {
            Items = new List<DesktopItem>();
            Cleanup = new CleanupSummary();
        }
    }

    public class NativeIconInfo
    {
        public int Index { get; set; }
        public string Label { get; set; }
        public int X { get; set; }
        public int Y { get; set; }
    }

    public class IconLayoutBackup
    {
        public string SavedAt { get; set; }
        public List<NativeIconInfo> Icons { get; set; }
        public IconLayoutBackup() { Icons = new List<NativeIconInfo>(); }
    }

    public class LooseFilePlanItem
    {
        public string ItemId { get; set; }
        public string ItemName { get; set; }
        public string SourcePath { get; set; }
        public string TargetFolderName { get; set; }
        public string TargetPath { get; set; }
        public string FileTypeLabel { get; set; }
        public long SizeBytes { get; set; }
        public bool Selected { get; set; }
    }

    public class TransactionEntry
    {
        public string SourcePath { get; set; }
        public string TargetPath { get; set; }
        public string Action { get; set; } // "move" | "rename" | "recycle"
        public bool Ok { get; set; }
        public string Error { get; set; }
    }

    public class TransactionRecord
    {
        public string Id { get; set; }
        public string Timestamp { get; set; }
        public string Title { get; set; }
        public string Type { get; set; } // "organize" | "cleanup" | "rename"
        public List<TransactionEntry> Entries { get; set; }
        public bool Undone { get; set; }
        public string UndoneAt { get; set; }

        public TransactionRecord()
        {
            Entries = new List<TransactionEntry>();
        }
    }

    public class AiSuggestion
    {
        public string ItemId { get; set; }
        public string ItemName { get; set; }
        public string FullPath { get; set; }
        public string SuggestedZoneId { get; set; }
        public string SuggestedName { get; set; }
        public string Reason { get; set; }
    }

    public static class FormatUtil
    {
        public static string FormatBytes(long bytes)
        {
            if (bytes <= 0) return "0 B";
            if (bytes < 1024) return bytes + " B";
            if (bytes < 1024L * 1024L) return string.Format("{0:0.0} KB", bytes / 1024.0);
            if (bytes < 1024L * 1024L * 1024L) return string.Format("{0:0.0} MB", bytes / (1024.0 * 1024.0));
            return string.Format("{0:0.00} GB", bytes / (1024.0 * 1024.0 * 1024.0));
        }

        public static string SeverityLabel(string sev)
        {
            if (sev == "critical") return "必清垃圾";
            if (sev == "security") return "敏感提醒";
            if (sev == "recommended") return "建议清理";
            if (sev == "review") return "待确认项";
            if (sev == "optimize") return "空间优化";
            return "提示";
        }

        public static string SeverityColorHex(string sev)
        {
            if (sev == "critical") return "#EF4444";
            if (sev == "security") return "#F43F5E";
            if (sev == "recommended") return "#F97316";
            if (sev == "review") return "#EAB308";
            if (sev == "optimize") return "#38BDF8";
            return "#94A3B8";
        }
    }

    public static class JsonStore
    {
        private static readonly JavaScriptSerializer Serializer = new JavaScriptSerializer { MaxJsonLength = 20 * 1024 * 1024 };
        private static readonly object IoLock = new object();

        public static T Load<T>(string filePath) where T : class
        {
            lock (IoLock)
            {
                string[] candidates = new[] { filePath, filePath + ".bak" };
                foreach (string p in candidates)
                {
                    if (!File.Exists(p)) continue;
                    try
                    {
                        string raw = File.ReadAllText(p, Encoding.UTF8);
                        if (string.IsNullOrWhiteSpace(raw)) continue;
                        T parsed = Serializer.Deserialize<T>(raw);
                        if (parsed != null) return parsed;
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("Models.SeverityColorHex", diagEx); }
                }
                return null;
            }
        }

        /// <summary>
        /// Crash-safe atomic JSON write with automatic .bak fallback so power loss or crash NEVER wipes user settings!
        /// </summary>
        public static void Save(string filePath, object data)
        {
            lock (IoLock)
            {
                string dir = Path.GetDirectoryName(filePath);
                if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
                string json = Serializer.Serialize(data);
                string tmp = filePath + ".tmp";
                string bak = filePath + ".bak";
                File.WriteAllText(tmp, json, Encoding.UTF8);
                try
                {
                    if (File.Exists(filePath))
                        File.Replace(tmp, filePath, bak, true);
                    else
                        File.Move(tmp, filePath);
                }
                catch
                {
                    try { if (File.Exists(filePath)) File.Copy(filePath, bak, true); } catch (Exception diagEx) { DiagLog.Swallow("Models.Save", diagEx); }
                    File.Copy(tmp, filePath, true);
                    try { File.Delete(tmp); } catch (Exception diagEx) { DiagLog.Swallow("Models.Save", diagEx); }
                }
            }
        }
    }
}
