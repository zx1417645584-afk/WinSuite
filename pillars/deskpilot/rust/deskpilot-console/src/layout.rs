//! 1:1 DeskPilot Lume 5-row frameless shell geometry, 7 pill navigation groups,
//! 11 internal tabs, and 8-way border resize hit-testing.

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

pub const DEFAULT_WIN_W: f32 = 1232.0;
pub const DEFAULT_WIN_H: f32 = 796.0;
pub const MIN_WIN_W: f32 = 980.0;
pub const MIN_WIN_H: f32 = 640.0;
pub const SHADOW_MARGIN: f32 = 16.0;
pub const SHELL_RADIUS: f32 = 26.0;
pub const TITLEBAR_H: f32 = 36.0;
pub const NAV_ROW_H: f32 = 58.0;
pub const SUBNAV_ROW_H: f32 = 34.0;
pub const STATUSBAR_H: f32 = 24.0;
pub const PILL_NAV_H: f32 = 44.0;
pub const PILL_TAB_H: f32 = 34.0;
pub const SEARCH_W: f32 = 210.0;
pub const SEARCH_H: f32 = 38.0;

pub const SHELL_PAD_X: f32 = 28.0;
pub const TITLEBAR_PAD_LEFT: f32 = 18.0;
pub const TITLEBAR_PAD_RIGHT: f32 = 10.0;
pub const CHROME_BTN_H: f32 = 26.0;
pub const CHROME_BTN_GAP: f32 = 2.0;
pub const CHROME_DIVIDER_W: f32 = 1.0;
pub const CHROME_DIVIDER_H: f32 = 12.0;
pub const CHROME_DIVIDER_MARGIN: f32 = 6.0;
pub const PILL_NAV_PAD: f32 = 4.0;
pub const PILL_NAV_RADIUS: f32 = 23.0;
pub const PILL_TAB_RADIUS: f32 = 18.0;
pub const SEARCH_RADIUS: f32 = 19.0;
pub const SEARCH_CLEAR_SIZE: f32 = 18.0;
pub const SUBNAV_PILL_H: f32 = 26.0;
pub const SUBNAV_PILL_RADIUS: f32 = 14.0;
pub const SUBNAV_PILL_GAP: f32 = 6.0;
pub const RESIZE_BORDER_INNER: f32 = 7.0;
pub const RESIZE_BORDER_OUTER: f32 = 5.0;
pub const RESIZE_CORNER: f32 = 16.0;

/// Axis-aligned rectangle in DIP logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
    };

    #[inline]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub const fn right(self) -> f32 {
        self.x + self.w
    }

    #[inline]
    pub const fn bottom(self) -> f32 {
        self.y + self.h
    }

    #[inline]
    pub const fn center_x(self) -> f32 {
        self.x + self.w * 0.5
    }

    #[inline]
    pub const fn center_y(self) -> f32 {
        self.y + self.h * 0.5
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    #[inline]
    pub fn contains(self, px: f32, py: f32) -> bool {
        !self.is_empty()
            && px >= self.x
            && px < self.right()
            && py >= self.y
            && py < self.bottom()
    }

    #[inline]
    pub fn inset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - dx * 2.0).max(0.0),
            h: (self.h - dy * 2.0).max(0.0),
        }
    }

    #[inline]
    pub fn intersect(self, other: Self) -> Self {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= left || bottom <= top {
            Self::ZERO
        } else {
            Self::new(left, top, right - left, bottom - top)
        }
    }

    #[inline]
    pub fn overlaps(self, other: Self) -> bool {
        !self.intersect(other).is_empty()
    }

    #[inline]
    pub const fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }
}

/// Seven top-level floating pill navigation groups matching `MainWindow.Navigation.cs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum NavGroup {
    #[default]
    DesktopSpace = 0,
    MyWallpapers = 1,
    Workshop = 2,
    Beauty = 3,
    Cleanup = 4,
    AiTools = 5,
    Settings = 6,
}

/// Eleven internal console tabs matching `_activeTab` indices (`0..=10`) in `MainWindow.cs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum ConsoleTab {
    #[default]
    ZonesMap = 0,
    CleanupRadar = 1,
    LooseFiles = 2,
    StorageMap = 3,
    Beauty = 4,
    Maintenance = 5,
    AutoWatchAi = 6,
    Wallpapers = 7,
    AiTranslate = 8,
    Settings = 9,
    WidgetStudio = 10,
}

/// Quick actions displayed on the right side of the `DesktopSpace` sub-navigation bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesktopQuickAction {
    OrganizeAndArrange,
    ArrangeOnly,
    RestoreIconLayout,
}

/// Descriptor for a contextual sub-navigation pill tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubTabSpec {
    pub tab: ConsoleTab,
    pub label: &'static str,
}

/// Descriptor for a right-aligned sub-navigation quick action pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuickActionSpec {
    pub action: DesktopQuickAction,
    pub label: &'static str,
    pub accent: bool,
}

const DESKTOP_SUB_TABS: [SubTabSpec; 2] = [
    SubTabSpec {
        tab: ConsoleTab::ZonesMap,
        label: "分区画布",
    },
    SubTabSpec {
        tab: ConsoleTab::StorageMap,
        label: "空间排行",
    },
];

const CLEANUP_SUB_TABS: [SubTabSpec; 3] = [
    SubTabSpec {
        tab: ConsoleTab::CleanupRadar,
        label: "清理体检雷达",
    },
    SubTabSpec {
        tab: ConsoleTab::LooseFiles,
        label: "散落文件归类",
    },
    SubTabSpec {
        tab: ConsoleTab::Maintenance,
        label: "软件卸载 & 维护",
    },
];

const AI_SUB_TABS: [SubTabSpec; 3] = [
    SubTabSpec {
        tab: ConsoleTab::AiTranslate,
        label: "AI 翻译",
    },
    SubTabSpec {
        tab: ConsoleTab::WidgetStudio,
        label: "✨ 一句话出工具",
    },
    SubTabSpec {
        tab: ConsoleTab::AutoWatchAi,
        label: "自动守护 & AI",
    },
];

const DESKTOP_QUICK_ACTIONS: [QuickActionSpec; 3] = [
    QuickActionSpec {
        action: DesktopQuickAction::OrganizeAndArrange,
        label: "收散落并排布",
        accent: true,
    },
    QuickActionSpec {
        action: DesktopQuickAction::ArrangeOnly,
        label: "仅排布图标",
        accent: false,
    },
    QuickActionSpec {
        action: DesktopQuickAction::RestoreIconLayout,
        label: "还原位置",
        accent: false,
    },
];

impl NavGroup {
    pub const ALL: [Self; 7] = [
        Self::DesktopSpace,
        Self::MyWallpapers,
        Self::Workshop,
        Self::Beauty,
        Self::Cleanup,
        Self::AiTools,
        Self::Settings,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DesktopSpace => "桌面空间",
            Self::MyWallpapers => "我的壁纸",
            Self::Workshop => "创意工坊",
            Self::Beauty => "桌面美化",
            Self::Cleanup => "清理维护",
            Self::AiTools => "AI 工具",
            Self::Settings => "设置",
        }
    }

    #[inline]
    pub const fn default_tab(self) -> ConsoleTab {
        match self {
            Self::DesktopSpace => ConsoleTab::ZonesMap,
            Self::MyWallpapers => ConsoleTab::Wallpapers,
            Self::Workshop => ConsoleTab::Wallpapers,
            Self::Beauty => ConsoleTab::Beauty,
            Self::Cleanup => ConsoleTab::CleanupRadar,
            Self::AiTools => ConsoleTab::AiTranslate,
            Self::Settings => ConsoleTab::Settings,
        }
    }

    #[inline]
    pub const fn sub_tabs(self) -> &'static [SubTabSpec] {
        match self {
            Self::DesktopSpace => &DESKTOP_SUB_TABS,
            Self::Cleanup => &CLEANUP_SUB_TABS,
            Self::AiTools => &AI_SUB_TABS,
            Self::MyWallpapers | Self::Workshop | Self::Beauty | Self::Settings => &[],
        }
    }

    #[inline]
    pub const fn quick_actions(self) -> &'static [QuickActionSpec] {
        match self {
            Self::DesktopSpace => &DESKTOP_QUICK_ACTIONS,
            _ => &[],
        }
    }

    #[inline]
    pub const fn has_subnav(self) -> bool {
        !self.sub_tabs().is_empty()
    }

    /// Returns the contextual top-right search box placeholder for this navigation group.
    #[inline]
    pub const fn search_placeholder(self) -> &'static str {
        match self {
            Self::DesktopSpace => "搜索分区或桌面图标...",
            Self::MyWallpapers => "搜索壁纸名称或标签...",
            Self::Workshop => "搜索创意工坊壁纸...",
            Self::Beauty => "搜索美化功能或组件...",
            Self::Cleanup => "搜索清理项或软件...",
            Self::AiTools => "搜索 AI 功能或组件...",
            Self::Settings => "搜索设置项...",
        }
    }
}

impl ConsoleTab {
    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::ZonesMap),
            1 => Some(Self::CleanupRadar),
            2 => Some(Self::LooseFiles),
            3 => Some(Self::StorageMap),
            4 => Some(Self::Beauty),
            5 => Some(Self::Maintenance),
            6 => Some(Self::AutoWatchAi),
            7 => Some(Self::Wallpapers),
            8 => Some(Self::AiTranslate),
            9 => Some(Self::Settings),
            10 => Some(Self::WidgetStudio),
            _ => None,
        }
    }

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Maps an internal tab back to its owning top-level pill group.
    #[inline]
    pub const fn nav_group(self, workshop_mode: bool) -> NavGroup {
        match self {
            Self::ZonesMap | Self::StorageMap => NavGroup::DesktopSpace,
            Self::Wallpapers => {
                if workshop_mode {
                    NavGroup::Workshop
                } else {
                    NavGroup::MyWallpapers
                }
            }
            Self::Beauty => NavGroup::Beauty,
            Self::CleanupRadar | Self::LooseFiles | Self::Maintenance => NavGroup::Cleanup,
            Self::AiTranslate | Self::WidgetStudio | Self::AutoWatchAi => NavGroup::AiTools,
            Self::Settings => NavGroup::Settings,
        }
    }
}

/// Six chrome icon buttons + center divider on the right of Row 0 (`30/30/30 | 28/28/28`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TitlebarButtons {
    pub theme: Rect,
    pub refresh: Rect,
    pub exit: Rect,
    pub divider: Rect,
    pub minimize: Rect,
    pub maximize: Rect,
    pub hide: Rect,
}

impl TitlebarButtons {
    /// Returns the 6 interactive button rectangles in left-to-right visual order.
    #[inline]
    pub const fn interactive_rects(&self) -> [Rect; 6] {
        [
            self.theme,
            self.refresh,
            self.exit,
            self.minimize,
            self.maximize,
            self.hide,
        ]
    }
}

/// Laid-out top-level pill item.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PillTabRect {
    pub group: NavGroup,
    pub label: &'static str,
    pub rect: Rect,
}

/// Laid-out contextual sub-navigation tab item.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SubTabRect {
    pub tab: ConsoleTab,
    pub label: &'static str,
    pub rect: Rect,
}

/// Laid-out desktop space quick-action pill on the right of Row 2.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuickActionRect {
    pub action: DesktopQuickAction,
    pub label: &'static str,
    pub accent: bool,
    pub rect: Rect,
}

/// 8-way frameless window resize hit-test result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResizeHit {
    None,
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl ResizeHit {
    /// Converts directly to Win32 `WM_NCHITTEST` `HT*` codes (`HTCLIENT = 1`, `HTLEFT = 10`, etc.).
    #[inline]
    pub const fn to_ht_code(self) -> isize {
        match self {
            Self::None => 1,         // HTCLIENT
            Self::Left => 10,        // HTLEFT
            Self::Right => 11,       // HTRIGHT
            Self::Top => 12,         // HTTOP
            Self::TopLeft => 13,     // HTTOPLEFT
            Self::TopRight => 14,    // HTTOPRIGHT
            Self::Bottom => 15,      // HTBOTTOM
            Self::BottomLeft => 16,  // HTBOTTOMLEFT
            Self::BottomRight => 17, // HTBOTTOMRIGHT
        }
    }
}

/// Complete computed geometry for a single frame of the DeskPilot console shell.
#[derive(Debug, Clone, PartialEq)]
pub struct ShellLayout {
    pub window_rect: Rect,
    pub maximized: bool,
    pub shadow_margin: f32,
    pub shell_radius: f32,
    pub shadow_rect: Rect,
    pub shell_rect: Rect,
    pub titlebar_rect: Rect,
    pub brand_rect: Rect,
    pub stats_rect: Rect,
    pub titlebar_buttons: TitlebarButtons,
    pub nav_row_rect: Rect,
    pub pill_nav_rect: Rect,
    pub pill_tabs: [PillTabRect; 7],
    pub search_rect: Rect,
    pub search_clear_rect: Rect,
    pub subnav_rect: Rect,
    pub subnav_tabs: Vec<SubTabRect>,
    pub subnav_actions: Vec<QuickActionRect>,
    pub content_outer_rect: Rect,
    pub content_rect: Rect,
    pub statusbar_rect: Rect,
}

/// Estimates natural pill width in DIP for Chinese/ASCII labels without needing DirectWrite.
fn estimate_pill_text_width(label: &str, font_size: f32) -> f32 {
    let mut w = 0.0_f32;
    for ch in label.chars() {
        if ch.is_ascii_whitespace() {
            w += font_size * 0.32;
        } else if ch.is_ascii() {
            w += font_size * 0.58;
        } else {
            w += font_size * 1.02;
        }
    }
    w
}

impl ShellLayout {
    /// Computes the full 1:1 5-row shell geometry in DIP logical coordinates.
    pub fn compute(win_w: f32, win_h: f32, maximized: bool, active_group: NavGroup) -> Self {
        let w = win_w.max(1.0);
        let h = win_h.max(1.0);
        let window_rect = Rect::new(0.0, 0.0, w, h);

        let shadow_margin = if maximized { 0.0 } else { SHADOW_MARGIN };
        let shell_radius = if maximized { 0.0 } else { SHELL_RADIUS };
        let shell_rect = window_rect.inset(shadow_margin, shadow_margin);
        let shadow_rect = if maximized { Rect::ZERO } else { shell_rect };

        // Row 0: 36px frameless drag titlebar
        let titlebar_rect = Rect::new(shell_rect.x, shell_rect.y, shell_rect.w, TITLEBAR_H);
        let brand_rect = Rect::new(
            shell_rect.x + TITLEBAR_PAD_LEFT,
            titlebar_rect.y,
            116.0,
            TITLEBAR_H,
        );

        let btn_y = titlebar_rect.y + (TITLEBAR_H - CHROME_BTN_H) * 0.5;
        let div_y = titlebar_rect.y + (TITLEBAR_H - CHROME_DIVIDER_H) * 0.5;

        // Right-to-left exact widths: 30 / 30 / 30 + (6 + 1 + 6) + 28 / 28 / 28
        let right_edge = shell_rect.right() - TITLEBAR_PAD_RIGHT;
        let hide = Rect::new(right_edge - 28.0, btn_y, 28.0, CHROME_BTN_H);
        let maximize = Rect::new(hide.x - CHROME_BTN_GAP - 28.0, btn_y, 28.0, CHROME_BTN_H);
        let minimize = Rect::new(
            maximize.x - CHROME_BTN_GAP - 28.0,
            btn_y,
            28.0,
            CHROME_BTN_H,
        );
        let divider = Rect::new(
            minimize.x - CHROME_DIVIDER_MARGIN - CHROME_DIVIDER_W,
            div_y,
            CHROME_DIVIDER_W,
            CHROME_DIVIDER_H,
        );
        let exit = Rect::new(
            divider.x - CHROME_DIVIDER_MARGIN - 30.0,
            btn_y,
            30.0,
            CHROME_BTN_H,
        );
        let refresh = Rect::new(exit.x - CHROME_BTN_GAP - 30.0, btn_y, 30.0, CHROME_BTN_H);
        let theme = Rect::new(refresh.x - CHROME_BTN_GAP - 30.0, btn_y, 30.0, CHROME_BTN_H);

        let titlebar_buttons = TitlebarButtons {
            theme,
            refresh,
            exit,
            divider,
            minimize,
            maximize,
            hide,
        };

        let stats_left = brand_rect.right() + 12.0;
        let stats_right = (theme.x - 12.0).max(stats_left);
        let stats_rect = Rect::new(
            stats_left,
            titlebar_rect.y,
            stats_right - stats_left,
            TITLEBAR_H,
        );

        // Row 1: 58px centered floating pill navigation + right 210px pill search
        let nav_row_rect = Rect::new(shell_rect.x, titlebar_rect.bottom(), shell_rect.w, NAV_ROW_H);
        let nav_usable_top = nav_row_rect.y + 4.0;
        let nav_usable_h = (NAV_ROW_H - 10.0).max(0.0);
        let nav_left_bound = shell_rect.x + SHELL_PAD_X;
        let nav_right_bound = shell_rect.right() - SHELL_PAD_X;

        let search_y = nav_usable_top + (nav_usable_h - SEARCH_H) * 0.5;
        let search_rect = Rect::new(
            (nav_right_bound - SEARCH_W).max(nav_left_bound),
            search_y,
            SEARCH_W.min((nav_right_bound - nav_left_bound).max(0.0)),
            SEARCH_H,
        );
        let search_clear_rect = Rect::new(
            search_rect.right() - 10.0 - SEARCH_CLEAR_SIZE,
            search_rect.y + (search_rect.h - SEARCH_CLEAR_SIZE) * 0.5,
            SEARCH_CLEAR_SIZE,
            SEARCH_CLEAR_SIZE,
        );

        // Compute natural pill widths (matching WPF MinWidth=82, Padding=16 each side, FontSize=13)
        let mut raw_widths = [0.0_f32; 7];
        let mut raw_total = 0.0_f32;
        for (i, group) in NavGroup::ALL.iter().enumerate() {
            let est = estimate_pill_text_width(group.label(), 13.0) + 32.0;
            let pw = est.max(82.0).ceil();
            raw_widths[i] = pw;
            raw_total += pw;
        }

        let max_pill_outer_w = ((search_rect.x - 12.0) - nav_left_bound).max(7.0 * 44.0);
        let mut pill_outer_w = raw_total + PILL_NAV_PAD * 2.0;
        let scale = if pill_outer_w > max_pill_outer_w {
            let inner_budget = (max_pill_outer_w - PILL_NAV_PAD * 2.0).max(7.0 * 32.0);
            pill_outer_w = inner_budget + PILL_NAV_PAD * 2.0;
            inner_budget / raw_total
        } else {
            1.0
        };

        let centered_x = shell_rect.center_x() - pill_outer_w * 0.5;
        let max_pill_x = (search_rect.x - 12.0 - pill_outer_w).max(nav_left_bound);
        let pill_nav_x = centered_x.min(max_pill_x).max(nav_left_bound);
        let pill_nav_y = nav_usable_top + (nav_usable_h - PILL_NAV_H) * 0.5;
        let pill_nav_rect = Rect::new(pill_nav_x, pill_nav_y, pill_outer_w, PILL_NAV_H);

        let tab_y = pill_nav_rect.y + (PILL_NAV_H - PILL_TAB_H) * 0.5;
        let mut cursor_x = pill_nav_rect.x + PILL_NAV_PAD;
        let mut pill_tabs = [PillTabRect {
            group: NavGroup::DesktopSpace,
            label: "",
            rect: Rect::ZERO,
        }; 7];
        for (i, &group) in NavGroup::ALL.iter().enumerate() {
            let w_i = (raw_widths[i] * scale).floor();
            let rect = Rect::new(cursor_x, tab_y, w_i, PILL_TAB_H);
            pill_tabs[i] = PillTabRect {
                group,
                label: group.label(),
                rect,
            };
            cursor_x += w_i;
        }

        // Row 2: Contextual slim sub-navigation (collapses to 0px on single-view groups)
        let subnav_y = nav_row_rect.bottom();
        let subnav_w = (shell_rect.w - SHELL_PAD_X * 2.0).max(0.0);
        let (subnav_rect, subnav_tabs, subnav_actions) = if active_group.has_subnav() {
            let bar = Rect::new(shell_rect.x + SHELL_PAD_X, subnav_y, subnav_w, SUBNAV_ROW_H);
            let mut left_x = bar.x;
            let mut tabs = Vec::with_capacity(active_group.sub_tabs().len());
            for spec in active_group.sub_tabs() {
                let tw = (estimate_pill_text_width(spec.label, 12.0) + 28.0)
                    .max(76.0)
                    .ceil();
                tabs.push(SubTabRect {
                    tab: spec.tab,
                    label: spec.label,
                    rect: Rect::new(left_x, bar.y, tw, SUBNAV_PILL_H),
                });
                left_x += tw + SUBNAV_PILL_GAP;
            }

            let actions_spec = active_group.quick_actions();
            let mut actions = Vec::with_capacity(actions_spec.len());
            if !actions_spec.is_empty() {
                let widths: Vec<f32> = actions_spec
                    .iter()
                    .map(|a| (estimate_pill_text_width(a.label, 11.5) + 24.0).max(70.0).ceil())
                    .collect();
                let total_actions_w: f32 = widths.iter().sum::<f32>()
                    + SUBNAV_PILL_GAP * (actions_spec.len().saturating_sub(1) as f32);
                let mut rx = (bar.right() - total_actions_w).max(left_x + 8.0);
                for (spec, aw) in actions_spec.iter().zip(widths.into_iter()) {
                    actions.push(QuickActionRect {
                        action: spec.action,
                        label: spec.label,
                        accent: spec.accent,
                        rect: Rect::new(rx, bar.y, aw, SUBNAV_PILL_H),
                    });
                    rx += aw + SUBNAV_PILL_GAP;
                }
            }
            (bar, tabs, actions)
        } else {
            (
                Rect::new(shell_rect.x + SHELL_PAD_X, subnav_y, subnav_w, 0.0),
                Vec::new(),
                Vec::new(),
            )
        };

        // Row 4: Whisper-quiet 24px bottom status bar
        let statusbar_y = (shell_rect.bottom() - STATUSBAR_H).max(subnav_rect.bottom());
        let statusbar_rect = Rect::new(
            shell_rect.x + SHELL_PAD_X,
            statusbar_y,
            (shell_rect.w - SHELL_PAD_X * 2.0).max(0.0),
            STATUSBAR_H,
        );

        // Row 3: Full-width spacious content viewport
        let content_top = subnav_rect.bottom();
        let content_outer_h = (statusbar_rect.y - content_top).max(0.0);
        let content_outer_rect = Rect::new(shell_rect.x, content_top, shell_rect.w, content_outer_h);
        let content_rect = Rect::new(
            shell_rect.x + SHELL_PAD_X,
            content_top + 4.0,
            (shell_rect.w - SHELL_PAD_X * 2.0).max(0.0),
            (content_outer_h - 12.0).max(0.0),
        );

        Self {
            window_rect,
            maximized,
            shadow_margin,
            shell_radius,
            shadow_rect,
            shell_rect,
            titlebar_rect,
            brand_rect,
            stats_rect,
            titlebar_buttons,
            nav_row_rect,
            pill_nav_rect,
            pill_tabs,
            search_rect,
            search_clear_rect,
            subnav_rect,
            subnav_tabs,
            subnav_actions,
            content_outer_rect,
            content_rect,
            statusbar_rect,
        }
    }

    /// Performs 8-way frameless window resize hit-testing in DIP client coordinates.
    pub fn hit_test_resize_border(&self, px: f32, py: f32) -> ResizeHit {
        if self.maximized || self.shell_rect.is_empty() {
            return ResizeHit::None;
        }
        let s = self.shell_rect;
        let outer_left = s.x - RESIZE_BORDER_OUTER;
        let outer_right = s.right() + RESIZE_BORDER_OUTER;
        let outer_top = s.y - RESIZE_BORDER_OUTER;
        let outer_bottom = s.bottom() + RESIZE_BORDER_OUTER;

        if px < outer_left || px >= outer_right || py < outer_top || py >= outer_bottom {
            return ResizeHit::None;
        }

        let in_left_edge = px < s.x + RESIZE_BORDER_INNER;
        let in_right_edge = px >= s.right() - RESIZE_BORDER_INNER;
        let in_top_edge = py < s.y + RESIZE_BORDER_INNER;
        let in_bottom_edge = py >= s.bottom() - RESIZE_BORDER_INNER;

        let near_left_corner = px < s.x + RESIZE_CORNER;
        let near_right_corner = px >= s.right() - RESIZE_CORNER;
        let near_top_corner = py < s.y + RESIZE_CORNER;
        let near_bottom_corner = py >= s.bottom() - RESIZE_CORNER;

        if (in_left_edge || in_top_edge) && near_left_corner && near_top_corner {
            return ResizeHit::TopLeft;
        }
        if (in_right_edge || in_top_edge) && near_right_corner && near_top_corner {
            return ResizeHit::TopRight;
        }
        if (in_left_edge || in_bottom_edge) && near_left_corner && near_bottom_corner {
            return ResizeHit::BottomLeft;
        }
        if (in_right_edge || in_bottom_edge) && near_right_corner && near_bottom_corner {
            return ResizeHit::BottomRight;
        }

        if in_left_edge {
            ResizeHit::Left
        } else if in_right_edge {
            ResizeHit::Right
        } else if in_top_edge {
            ResizeHit::Top
        } else if in_bottom_edge {
            ResizeHit::Bottom
        } else {
            ResizeHit::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_operations_work_accurately() {
        let r = Rect::new(10.0, 20.0, 100.0, 50.0);
        assert_eq!(r.right(), 110.0);
        assert_eq!(r.bottom(), 70.0);
        assert!(r.contains(10.0, 20.0));
        assert!(r.contains(109.9, 69.9));
        assert!(!r.contains(110.0, 20.0));
        assert!(!r.contains(10.0, 70.0));

        let inset = r.inset(5.0, 10.0);
        assert_eq!(inset, Rect::new(15.0, 30.0, 90.0, 30.0));

        let over = r.intersect(Rect::new(50.0, 40.0, 100.0, 100.0));
        assert_eq!(over, Rect::new(50.0, 40.0, 60.0, 30.0));

        let disjoint = r.intersect(Rect::new(200.0, 200.0, 10.0, 10.0));
        assert!(disjoint.is_empty());
    }

    #[test]
    fn nav_groups_and_11_tabs_map_1_to_1() {
        assert_eq!(NavGroup::ALL.len(), 7);
        assert_eq!(NavGroup::DesktopSpace.label(), "桌面空间");
        assert_eq!(NavGroup::MyWallpapers.label(), "我的壁纸");
        assert_eq!(NavGroup::Workshop.label(), "创意工坊");
        assert_eq!(NavGroup::Beauty.label(), "桌面美化");
        assert_eq!(NavGroup::Cleanup.label(), "清理维护");
        assert_eq!(NavGroup::AiTools.label(), "AI 工具");
        assert_eq!(NavGroup::Settings.label(), "设置");

        assert_eq!(NavGroup::DesktopSpace.default_tab(), ConsoleTab::ZonesMap);
        assert_eq!(NavGroup::MyWallpapers.default_tab(), ConsoleTab::Wallpapers);
        assert_eq!(NavGroup::Workshop.default_tab(), ConsoleTab::Wallpapers);
        assert_eq!(NavGroup::Beauty.default_tab(), ConsoleTab::Beauty);
        assert_eq!(NavGroup::Cleanup.default_tab(), ConsoleTab::CleanupRadar);
        assert_eq!(NavGroup::AiTools.default_tab(), ConsoleTab::AiTranslate);
        assert_eq!(NavGroup::Settings.default_tab(), ConsoleTab::Settings);

        for idx in 0..=10 {
            let tab = ConsoleTab::from_index(idx).expect("valid tab index");
            assert_eq!(tab.index(), idx);
        }
        assert_eq!(ConsoleTab::from_index(11), None);

        assert_eq!(
            ConsoleTab::Wallpapers.nav_group(false),
            NavGroup::MyWallpapers
        );
        assert_eq!(ConsoleTab::Wallpapers.nav_group(true), NavGroup::Workshop);
        assert_eq!(ConsoleTab::WidgetStudio.nav_group(false), NavGroup::AiTools);
        assert_eq!(
            NavGroup::DesktopSpace.quick_actions().len(),
            3
        );
        assert_eq!(
            NavGroup::DesktopSpace.quick_actions()[0].label,
            "收散落并排布"
        );
        assert_eq!(
            NavGroup::DesktopSpace.quick_actions()[1].label,
            "仅排布图标"
        );
        assert_eq!(NavGroup::DesktopSpace.quick_actions()[2].label, "还原位置");
    }

    #[test]
    fn normal_and_maximized_five_row_geometry_is_exact() {
        let normal = ShellLayout::compute(
            DEFAULT_WIN_W,
            DEFAULT_WIN_H,
            false,
            NavGroup::DesktopSpace,
        );
        assert_eq!(normal.shadow_margin, SHADOW_MARGIN);
        assert_eq!(normal.shell_radius, SHELL_RADIUS);
        assert_eq!(
            normal.shell_rect,
            Rect::new(16.0, 16.0, DEFAULT_WIN_W - 32.0, DEFAULT_WIN_H - 32.0)
        );
        assert_eq!(normal.titlebar_rect.h, TITLEBAR_H);
        assert_eq!(normal.nav_row_rect.h, NAV_ROW_H);
        assert_eq!(normal.subnav_rect.h, SUBNAV_ROW_H);
        assert_eq!(normal.statusbar_rect.h, STATUSBAR_H);
        assert_eq!(normal.subnav_tabs.len(), 2);
        assert_eq!(normal.subnav_actions.len(), 3);
        assert!((normal.content_outer_rect.y - normal.subnav_rect.bottom()).abs() < 1e-4);
        assert!((normal.content_outer_rect.bottom() - normal.statusbar_rect.y).abs() < 1e-4);

        let maxed = ShellLayout::compute(1920.0, 1080.0, true, NavGroup::DesktopSpace);
        assert_eq!(maxed.shadow_margin, 0.0);
        assert_eq!(maxed.shell_radius, 0.0);
        assert!(maxed.shadow_rect.is_empty());
        assert_eq!(maxed.shell_rect, Rect::new(0.0, 0.0, 1920.0, 1080.0));
        assert_eq!(maxed.titlebar_rect.y, 0.0);
        assert_eq!(maxed.statusbar_rect.bottom(), 1080.0);
    }

    #[test]
    fn single_view_groups_collapse_subnav_to_zero_height() {
        for group in [
            NavGroup::MyWallpapers,
            NavGroup::Workshop,
            NavGroup::Beauty,
            NavGroup::Settings,
        ] {
            let layout = ShellLayout::compute(DEFAULT_WIN_W, DEFAULT_WIN_H, false, group);
            assert_eq!(layout.subnav_rect.h, 0.0, "group {group:?} must collapse subnav");
            assert!(layout.subnav_tabs.is_empty());
            assert!(layout.subnav_actions.is_empty());
            assert_eq!(layout.content_outer_rect.y, layout.nav_row_rect.bottom());
        }
    }

    #[test]
    fn seven_pills_are_centered_and_never_overlap_each_other_or_search() {
        let default_layout =
            ShellLayout::compute(DEFAULT_WIN_W, DEFAULT_WIN_H, false, NavGroup::DesktopSpace);
        let center_delta =
            (default_layout.pill_nav_rect.center_x() - default_layout.shell_rect.center_x()).abs();
        assert!(
            center_delta < 1.0,
            "default layout pill nav must be centered, delta={center_delta}"
        );

        for width in [DEFAULT_WIN_W, MIN_WIN_W, 1600.0] {
            let layout = ShellLayout::compute(width, DEFAULT_WIN_H, false, NavGroup::DesktopSpace);
            assert!(
                !layout.pill_nav_rect.overlaps(layout.search_rect),
                "pill nav overlaps search at width={width}"
            );
            assert!(
                layout.pill_nav_rect.right() <= layout.search_rect.x - 11.5,
                "pill nav must keep breathing room before search at width={width}"
            );
            for i in 0..7 {
                let r = layout.pill_tabs[i].rect;
                assert!(!r.is_empty());
                assert!(r.x >= layout.pill_nav_rect.x);
                assert!(r.right() <= layout.pill_nav_rect.right() + 0.5);
                if i > 0 {
                    let prev = layout.pill_tabs[i - 1].rect;
                    assert!(
                        !prev.overlaps(r),
                        "pill tab {} overlaps {} at width={width}",
                        i - 1,
                        i
                    );
                    assert!(prev.right() <= r.x + 1e-4);
                }
            }
        }
    }

    #[test]
    fn titlebar_six_buttons_have_exact_widths_and_never_overlap() {
        let layout =
            ShellLayout::compute(DEFAULT_WIN_W, DEFAULT_WIN_H, false, NavGroup::DesktopSpace);
        let b = layout.titlebar_buttons;
        assert_eq!(b.theme.w, 30.0);
        assert_eq!(b.refresh.w, 30.0);
        assert_eq!(b.exit.w, 30.0);
        assert_eq!(b.divider.w, 1.0);
        assert_eq!(b.minimize.w, 28.0);
        assert_eq!(b.maximize.w, 28.0);
        assert_eq!(b.hide.w, 28.0);

        let ordered = [
            b.theme,
            b.refresh,
            b.exit,
            b.divider,
            b.minimize,
            b.maximize,
            b.hide,
        ];
        for pair in ordered.windows(2) {
            assert!(!pair[0].overlaps(pair[1]));
            assert!(pair[0].right() < pair[1].x);
        }
        assert!((b.hide.right() - (layout.shell_rect.right() - TITLEBAR_PAD_RIGHT)).abs() < 1e-4);
    }

    #[test]
    fn resize_border_hit_test_covers_all_eight_directions() {
        let layout =
            ShellLayout::compute(DEFAULT_WIN_W, DEFAULT_WIN_H, false, NavGroup::DesktopSpace);
        let s = layout.shell_rect;

        assert_eq!(layout.hit_test_resize_border(s.x + 2.0, s.y + 2.0), ResizeHit::TopLeft);
        assert_eq!(
            layout.hit_test_resize_border(s.right() - 2.0, s.y + 2.0),
            ResizeHit::TopRight
        );
        assert_eq!(
            layout.hit_test_resize_border(s.x + 2.0, s.bottom() - 2.0),
            ResizeHit::BottomLeft
        );
        assert_eq!(
            layout.hit_test_resize_border(s.right() - 2.0, s.bottom() - 2.0),
            ResizeHit::BottomRight
        );
        assert_eq!(
            layout.hit_test_resize_border(s.x + 2.0, s.center_y()),
            ResizeHit::Left
        );
        assert_eq!(
            layout.hit_test_resize_border(s.right() - 2.0, s.center_y()),
            ResizeHit::Right
        );
        assert_eq!(
            layout.hit_test_resize_border(s.center_x(), s.y + 2.0),
            ResizeHit::Top
        );
        assert_eq!(
            layout.hit_test_resize_border(s.center_x(), s.bottom() - 2.0),
            ResizeHit::Bottom
        );
        assert_eq!(
            layout.hit_test_resize_border(s.center_x(), s.center_y()),
            ResizeHit::None
        );
        assert_eq!(layout.hit_test_resize_border(0.0, 0.0), ResizeHit::None);

        let maxed = ShellLayout::compute(1920.0, 1080.0, true, NavGroup::DesktopSpace);
        assert_eq!(maxed.hit_test_resize_border(2.0, 2.0), ResizeHit::None);
    }

    #[test]
    fn nav_groups_provide_contextual_search_placeholders() {
        assert_eq!(
            NavGroup::DesktopSpace.search_placeholder(),
            "搜索分区或桌面图标..."
        );
        assert_eq!(
            NavGroup::MyWallpapers.search_placeholder(),
            "搜索壁纸名称或标签..."
        );
        assert_eq!(
            NavGroup::Workshop.search_placeholder(),
            "搜索创意工坊壁纸..."
        );
        assert_eq!(
            NavGroup::Beauty.search_placeholder(),
            "搜索美化功能或组件..."
        );
        assert_eq!(
            NavGroup::Cleanup.search_placeholder(),
            "搜索清理项或软件..."
        );
        assert_eq!(
            NavGroup::AiTools.search_placeholder(),
            "搜索 AI 功能或组件..."
        );
        assert_eq!(NavGroup::Settings.search_placeholder(), "搜索设置项...");
    }
}
