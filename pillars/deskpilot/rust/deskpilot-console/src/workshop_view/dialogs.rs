//! Monochrome Obsidian in-window modals for the Steam Workshop view:
//! 1. [`PreviewDialogState`] — Animated GIF / static high-res preview with 165ms fade/scale,
//!    immediate cached thumbnail fallback, pause/resume toggle, and 0-second bitmap retention on close.
//! 2. [`GuardDialogState`] — Dynamic Steam Guard code prompt shown ONLY when `needs_guard_code`
//!    is triggered by SteamCMD (never exposed statically inside Settings).
//! 3. [`SettingsDialogState`] — Isolated SteamCMD status/progress, DPAPI-backed account credentials
//!    (masked `•` password rendering), download/SteamCMD paths, and 12 MiB cover + junk cache manager.

use std::path::PathBuf;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN, VK_TAB};

use crate::ime_input::{INPUT_PAD_X, TextInputState, clamp_char_boundary};
use crate::layout::Rect;
use crate::renderer::{
    D2DRenderer, FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign,
};
use crate::shell::ShellCursor;
use crate::theme::{Color, ThemeMode, ThemePalette};
use crate::wallpaper_store::CoverThumbCache;
use crate::widgets::{
    ButtonState, ButtonVariant, CardLevel, LumeButton, LumeCard, LumeSwitch, ScrollView, ToastKind,
};
use crate::workshop_store::{
    WORKSHOP_COVER_CACHE_BUDGET_BYTES, WorkshopConfig, WorkshopItem, WorkshopRunResult,
    format_bytes_compact, format_count_compact, has_cached_steam_token, resolve_steamcmd_path,
};

use super::WorkshopAction;

const SCRIM_COLOR: Color = Color::from_rgba(0, 0, 0, 173); // rgba(0, 0, 0, 0.68)
const PREVIEW_OPEN_SEC: f32 = 0.165;
const VK_C: u16 = 0x43;
const VK_X: u16 = 0x58;

/// Single GPU-resident Direct2D bitmap frame for animated GIF or static Workshop previews.
#[derive(Debug, Clone)]
pub struct PreviewGpuFrame {
    pub bmp: ID2D1Bitmap1,
    pub delay_ms: u32,
}

/// Read-only context supplied by `WorkshopView` when laying out, interacting with, or painting modals.
#[derive(Debug, Clone, Copy, Default)]
pub struct ModalContext {
    pub is_downloaded: bool,
    pub is_downloading: bool,
    pub is_queued: bool,
    pub cover_bytes: usize,
    pub junk_bytes: u64,
}

/// Active Workshop in-window modal dialog.
#[derive(Debug)]
pub enum WorkshopModal {
    Preview(PreviewDialogState),
    GuardCode(GuardDialogState),
    Settings(SettingsDialogState),
}

// ============================================================================
// 1. Preview Dialog State
// ============================================================================

#[derive(Debug)]
pub struct PreviewDialogState {
    pub item: WorkshopItem,
    pub open_progress: f32,
    pub frames: Vec<PreviewGpuFrame>,
    pub is_animated: bool,
    pub media_width: u32,
    pub media_height: u32,
    pub frame_index: usize,
    pub frame_elapsed_ms: f32,
    pub paused: bool,
    pub loading: bool,
    pub load_failed: bool,
    pub spinner_phase: f32,
}

impl PreviewDialogState {
    pub fn new(item: WorkshopItem) -> Self {
        Self {
            item,
            open_progress: 0.0,
            frames: Vec::new(),
            is_animated: false,
            media_width: 0,
            media_height: 0,
            frame_index: 0,
            frame_elapsed_ms: 0.0,
            paused: false,
            loading: true,
            load_failed: false,
            spinner_phase: 0.0,
        }
    }

    /// Immediately releases all GPU bitmap frames (0-second retention guarantee).
    pub fn clear_frames(&mut self) {
        self.frames.clear();
        self.frames.shrink_to_fit();
        self.is_animated = false;
        self.frame_index = 0;
        self.frame_elapsed_ms = 0.0;
    }

    pub fn set_media_loaded(
        &mut self,
        frames: Vec<PreviewGpuFrame>,
        is_animated: bool,
        width: u32,
        height: u32,
    ) {
        self.frames = frames;
        self.is_animated = is_animated && self.frames.len() > 1;
        self.media_width = width;
        self.media_height = height;
        self.frame_index = 0;
        self.frame_elapsed_ms = 0.0;
        self.loading = false;
        self.load_failed = self.frames.is_empty();
    }

    pub fn set_media_failed(&mut self) {
        self.loading = false;
        self.load_failed = true;
    }

    pub fn has_active_animations(&self) -> bool {
        self.open_progress < 1.0
            || self.loading
            || (self.is_animated && !self.paused && self.frames.len() > 1)
    }

    pub fn step(&mut self, dt_sec: f32) -> bool {
        let dt = dt_sec.clamp(0.0, 0.1);
        let mut redraw = false;

        if self.open_progress < 1.0 {
            self.open_progress = (self.open_progress + dt / PREVIEW_OPEN_SEC).min(1.0);
            redraw = true;
        }
        if self.loading {
            self.spinner_phase = (self.spinner_phase + dt * 4.2) % std::f32::consts::TAU;
            redraw = true;
        }
        if self.is_animated && !self.paused && self.frames.len() > 1 {
            self.frame_elapsed_ms += dt * 1000.0;
            let cur_delay = self
                .frames
                .get(self.frame_index)
                .map(|f| f.delay_ms.max(20) as f32)
                .unwrap_or(50.0);
            if self.frame_elapsed_ms >= cur_delay {
                self.frame_elapsed_ms = (self.frame_elapsed_ms - cur_delay).min(cur_delay);
                self.frame_index = (self.frame_index + 1) % self.frames.len();
                redraw = true;
            }
        }
        redraw
    }
}

// ============================================================================
// 2. Dynamic Steam Guard Dialog State
// ============================================================================

#[derive(Debug, Clone)]
pub struct GuardDialogState {
    pub context_title: String,
    pub code_input: TextInputState,
}

impl GuardDialogState {
    pub fn new(context_title: String) -> Self {
        let mut code_input = TextInputState::new("例如：X7K9M").with_max_chars(10);
        code_input.focused = true;
        Self {
            context_title,
            code_input,
        }
    }

    /// Forces ASCII uppercase and strips whitespace while keeping caret offsets valid.
    pub fn normalize_uppercase(&mut self) {
        let prev_chars_before_cursor = self.code_input.text
            [..clamp_char_boundary(&self.code_input.text, self.code_input.cursor_byte)]
            .chars()
            .filter(|c| !c.is_whitespace())
            .count();
        let prev_chars_before_anchor = self.code_input.text
            [..clamp_char_boundary(&self.code_input.text, self.code_input.anchor_byte)]
            .chars()
            .filter(|c| !c.is_whitespace())
            .count();

        let cleaned: String = self
            .code_input
            .text
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c.to_ascii_uppercase())
            .take(10)
            .collect();

        if cleaned != self.code_input.text {
            self.code_input.text = cleaned;
            self.code_input.cursor_byte =
                char_index_to_byte(&self.code_input.text, prev_chars_before_cursor);
            self.code_input.anchor_byte =
                char_index_to_byte(&self.code_input.text, prev_chars_before_anchor);
        }
    }

    pub fn code_trimmed_upper(&self) -> String {
        self.code_input
            .text
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c.to_ascii_uppercase())
            .collect()
    }
}

// ============================================================================
// 3. Settings Dialog State (Strictly NO Static Guard Code Input)
// ============================================================================

#[derive(Debug, Clone)]
pub struct SettingsDialogState {
    pub username_input: TextInputState,
    pub password_input: TextInputState,
    pub remember_switch: LumeSwitch,
    pub download_dir_input: TextInputState,
    pub steamcmd_path_input: TextInputState,
    pub focused_field: Option<usize>,
    pub has_saved_account: bool,
    pub steamcmd_resolved: bool,
    pub login_verified: bool,
    pub busy: bool,
    pub stage_text: String,
    pub progress_percent: i32,
    pub status_message: String,
    pub status_is_error: bool,
    pub status_is_success: bool,
    pub indeterminate_phase: f32,
    pub scroll: ScrollView,
}

impl SettingsDialogState {
    /// Total number of text fields in Settings (`0`: username, `1`: password,
    /// `2`: download_dir, `3`: steamcmd_path). Strictly excludes any static Guard code field.
    pub const FIELD_COUNT: usize = 4;

    pub fn from_config(cfg: &WorkshopConfig, password_plain: String) -> Self {
        let steamcmd_exe = resolve_steamcmd_path(cfg);
        let steamcmd_resolved = steamcmd_exe.is_some();
        let has_saved_account = !cfg.steam_username.trim().is_empty();
        let login_verified =
            has_saved_account && (cfg.login_verified || has_cached_steam_token(cfg));

        let mut username_input = TextInputState::with_text(&cfg.steam_username, "Steam 登录账号名");
        username_input.focused = true;

        let password_input =
            TextInputState::with_text(password_plain, "密码（留空则沿用已缓存登录令牌）");
        let download_dir_input =
            TextInputState::with_text(&cfg.download_dir, "默认保存至 %AppData%\\DeskPilot\\WorkshopDownloads");
        let steamcmd_path_input = TextInputState::with_text(
            &cfg.steam_cmd_path,
            "留空自动使用 DeskPilot 隔离沙箱 SteamCMD",
        );

        let status_message = if login_verified {
            format!("已通过隔离 SteamCMD 登录验证：{}", cfg.steam_username.trim())
        } else if has_saved_account {
            "账号已填写，点击“登录并验证账号”建立本地缓存令牌（如遇令牌会自动弹窗）".to_string()
        } else if steamcmd_resolved {
            "隔离 SteamCMD 已就绪，填写 Steam 账号后可静默下载工坊壁纸".to_string()
        } else {
            "尚未安装隔离 SteamCMD，可点击“一键安装/初始化”自动部署至沙箱目录".to_string()
        };

        Self {
            username_input,
            password_input,
            remember_switch: LumeSwitch::new(cfg.remember_password),
            download_dir_input,
            steamcmd_path_input,
            focused_field: Some(0),
            has_saved_account,
            steamcmd_resolved,
            login_verified,
            busy: false,
            stage_text: String::new(),
            progress_percent: -1,
            status_message,
            status_is_error: false,
            status_is_success: login_verified,
            indeterminate_phase: 0.0,
            scroll: ScrollView::new(),
        }
    }

    pub fn focus_field(&mut self, idx: Option<usize>) {
        self.focused_field = idx.filter(|&i| i < Self::FIELD_COUNT);
        self.username_input.focused = self.focused_field == Some(0);
        self.password_input.focused = self.focused_field == Some(1);
        self.download_dir_input.focused = self.focused_field == Some(2);
        self.steamcmd_path_input.focused = self.focused_field == Some(3);
    }

    pub fn cycle_focus(&mut self, reverse: bool) {
        let next = match self.focused_field {
            Some(cur) if !reverse => (cur + 1) % Self::FIELD_COUNT,
            Some(cur) => (cur + Self::FIELD_COUNT - 1) % Self::FIELD_COUNT,
            None => 0,
        };
        self.focus_field(Some(next));
    }

    pub fn active_input(&self) -> Option<&TextInputState> {
        match self.focused_field? {
            0 => Some(&self.username_input),
            1 => Some(&self.password_input),
            2 => Some(&self.download_dir_input),
            3 => Some(&self.steamcmd_path_input),
            _ => None,
        }
    }

    pub fn active_input_mut(&mut self) -> Option<&mut TextInputState> {
        match self.focused_field? {
            0 => Some(&mut self.username_input),
            1 => Some(&mut self.password_input),
            2 => Some(&mut self.download_dir_input),
            3 => Some(&mut self.steamcmd_path_input),
            _ => None,
        }
    }

    pub fn set_busy(&mut self, busy: bool, stage: &str, percent: i32) {
        self.busy = busy;
        self.stage_text = stage.to_string();
        self.progress_percent = percent;
        if busy && !stage.is_empty() {
            self.status_message = stage.to_string();
            self.status_is_error = false;
            self.status_is_success = false;
        }
    }

    pub fn on_verify_finished(&mut self, res: &WorkshopRunResult) {
        self.busy = false;
        self.progress_percent = if res.success { 100 } else { -1 };
        self.stage_text.clear();
        if res.success {
            self.login_verified = true;
            self.has_saved_account = !self.username_input.text.trim().is_empty();
            self.steamcmd_resolved = true;
            self.status_is_success = true;
            self.status_is_error = false;
            self.status_message = if res.message.trim().is_empty() {
                "Steam 账号验证成功，已缓存隔离登录令牌。".to_string()
            } else {
                res.message.clone()
            };
        } else {
            self.status_is_success = false;
            self.status_is_error = !res.cancelled;
            self.status_message = if res.message.trim().is_empty() {
                "Steam 账号验证未完成，请检查账号密码或网络连接。".to_string()
            } else {
                res.message.clone()
            };
        }
    }

    pub fn step(&mut self, dt_sec: f32) -> bool {
        let mut active = false;
        if self.remember_switch.step(dt_sec) {
            active = true;
        }
        if self.scroll.step_animation(dt_sec) {
            active = true;
        }
        if self.busy && self.progress_percent < 0 {
            self.indeterminate_phase = (self.indeterminate_phase + dt_sec.clamp(0.0, 0.1) * 1.15) % 1.0;
            active = true;
        }
        active
    }

    pub fn has_active_animations(&self) -> bool {
        let sw_target = if self.remember_switch.checked { 1.0 } else { 0.0 };
        (self.remember_switch.anim_t - sw_target).abs() >= 0.004
            || (self.scroll.target_y - self.scroll.scroll_y).abs() >= ScrollView::STOP_EPSILON_PX
            || (self.busy && self.progress_percent < 0)
    }
}

// ============================================================================
// Modal Interaction & Direct2D Rendering Host
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModalHitTarget {
    Backdrop,
    CloseX,
    // Preview
    PreviewStageToggle,
    PreviewOpenWeb,
    PreviewDelete,
    PreviewApply,
    PreviewDownload,
    // Guard
    GuardInput,
    GuardCancel,
    GuardSubmit,
    // Settings
    SettingsField(usize),
    SettingsRememberRow,
    SettingsPickDownloadDir,
    SettingsOpenDownloadDir,
    SettingsInstallSteamCmd,
    SettingsPickSteamCmd,
    SettingsCleanupCache,
    SettingsSignOut,
    SettingsSaveOnly,
    SettingsVerifyLogin,
}

#[derive(Debug, Clone, Copy)]
struct ModalHitBox {
    rect: Rect,
    target: ModalHitTarget,
    disabled: bool,
}

/// Manages the active [`WorkshopModal`] together with hit-testing, hover/press states,
/// and Monochrome Obsidian Direct2D rendering.
#[derive(Debug, Default)]
pub struct WorkshopModalHost {
    pub active: Option<WorkshopModal>,
    hits: Vec<ModalHitBox>,
    hovered: Option<ModalHitTarget>,
    pressed: Option<ModalHitTarget>,
    last_viewport: Rect,
    last_field_rects: [Rect; 4],
    last_guard_rect: Rect,
}

impl WorkshopModalHost {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    pub fn close(&mut self) -> Vec<WorkshopAction> {
        let mut actions = Vec::new();
        if let Some(modal) = self.active.take() {
            match modal {
                WorkshopModal::Preview(mut p) => {
                    p.clear_frames();
                    actions.push(WorkshopAction::CancelPreviewMedia);
                }
                WorkshopModal::GuardCode(_) => {
                    actions.push(WorkshopAction::CancelGuardCode);
                }
                WorkshopModal::Settings(_) => {}
            }
        }
        self.hits.clear();
        self.hovered = None;
        self.pressed = None;
        actions
    }

    /// Drops GPU bitmap resources immediately (e.g. on device loss or tray hibernation).
    pub fn clear_gpu_resources(&mut self) {
        if let Some(WorkshopModal::Preview(p)) = &mut self.active {
            p.clear_frames();
        }
    }

    pub fn open_preview(&mut self, item: WorkshopItem) {
        if let Some(WorkshopModal::Preview(mut old)) = self.active.take() {
            old.clear_frames();
        }
        self.active = Some(WorkshopModal::Preview(PreviewDialogState::new(item)));
        self.hovered = None;
        self.pressed = None;
    }

    pub fn open_guard(&mut self, context_title: String) {
        if let Some(WorkshopModal::Preview(mut old)) = self.active.take() {
            old.clear_frames();
        }
        self.active = Some(WorkshopModal::GuardCode(GuardDialogState::new(context_title)));
        self.hovered = None;
        self.pressed = None;
    }

    pub fn open_settings(&mut self, cfg: &WorkshopConfig, password_plain: String) {
        if let Some(WorkshopModal::Preview(mut old)) = self.active.take() {
            old.clear_frames();
        }
        self.active = Some(WorkshopModal::Settings(SettingsDialogState::from_config(
            cfg,
            password_plain,
        )));
        self.hovered = None;
        self.pressed = None;
    }

    pub fn focused_field_index(&self) -> Option<usize> {
        match &self.active {
            Some(WorkshopModal::GuardCode(g)) if g.code_input.focused => Some(0),
            Some(WorkshopModal::Settings(s)) => s.focused_field,
            _ => None,
        }
    }

    pub fn active_text_input(&self) -> Option<&TextInputState> {
        match &self.active {
            Some(WorkshopModal::GuardCode(g)) if g.code_input.focused => Some(&g.code_input),
            Some(WorkshopModal::Settings(s)) => s.active_input(),
            _ => None,
        }
    }

    pub fn active_text_input_mut(&mut self) -> Option<&mut TextInputState> {
        match &mut self.active {
            Some(WorkshopModal::GuardCode(g)) if g.code_input.focused => Some(&mut g.code_input),
            Some(WorkshopModal::Settings(s)) => s.active_input_mut(),
            _ => None,
        }
    }

    pub fn active_text_input_rect(&self) -> Option<Rect> {
        match &self.active {
            Some(WorkshopModal::GuardCode(g)) if g.code_input.focused => {
                (!self.last_guard_rect.is_empty()).then_some(self.last_guard_rect)
            }
            Some(WorkshopModal::Settings(s)) => {
                let idx = s.focused_field?;
                let r = *self.last_field_rects.get(idx)?;
                (!r.is_empty()).then_some(r)
            }
            _ => None,
        }
    }

    pub fn needs_caret_blink(&self) -> bool {
        self.active_text_input()
            .is_some_and(|inp| inp.focused && !inp.ime_composing)
    }

    pub fn step_caret_blink(&mut self, dt_sec: f32) -> bool {
        self.active_text_input_mut()
            .is_some_and(|inp| inp.step_caret_blink(dt_sec))
    }

    pub fn has_active_animations(&self) -> bool {
        match &self.active {
            Some(WorkshopModal::Preview(p)) => p.has_active_animations(),
            Some(WorkshopModal::Settings(s)) => s.has_active_animations(),
            _ => false,
        }
    }

    pub fn step_animations(&mut self, dt_sec: f32) -> bool {
        match &mut self.active {
            Some(WorkshopModal::Preview(p)) => p.step(dt_sec),
            Some(WorkshopModal::Settings(s)) => s.step(dt_sec),
            _ => false,
        }
    }

    pub fn cursor_at(&self, px: f32, py: f32) -> ShellCursor {
        match self.hit_test(px, py) {
            Some(ModalHitTarget::GuardInput | ModalHitTarget::SettingsField(_)) => {
                ShellCursor::IBeam
            }
            Some(ModalHitTarget::Backdrop) | None => ShellCursor::Arrow,
            Some(_) => ShellCursor::Hand,
        }
    }

    pub fn on_wheel(&mut self, delta_lines: f32, px: f32, py: f32) -> bool {
        if let Some(WorkshopModal::Settings(s)) = &mut self.active {
            if self.last_viewport.contains(px, py) {
                s.scroll.on_wheel(delta_lines);
                return s.scroll.is_scrollable();
            }
        }
        false
    }

    pub fn on_key_down(
        &mut self,
        vk: u16,
        ctrl: bool,
        shift: bool,
        hwnd: HWND,
    ) -> (bool, Vec<WorkshopAction>) {
        if !self.is_open() {
            return (false, Vec::new());
        }
        if vk == VK_ESCAPE.0 {
            let actions = self.close();
            return (true, actions);
        }

        match &mut self.active {
            Some(WorkshopModal::Preview(_)) => (true, Vec::new()),
            Some(WorkshopModal::GuardCode(g)) => {
                if vk == VK_RETURN.0 {
                    g.normalize_uppercase();
                    let code = g.code_trimmed_upper();
                    if code.is_empty() {
                        return (
                            true,
                            vec![WorkshopAction::Toast {
                                msg: "请输入 Steam 令牌验证码".to_string(),
                                kind: ToastKind::Warning,
                            }],
                        );
                    }
                    self.active = None;
                    self.hits.clear();
                    return (true, vec![WorkshopAction::SubmitGuardCode(code)]);
                }
                let handled = g.code_input.handle_key_down(vk, ctrl, shift, hwnd);
                g.normalize_uppercase();
                (handled, Vec::new())
            }
            Some(WorkshopModal::Settings(s)) => {
                if vk == VK_TAB.0 {
                    s.cycle_focus(shift);
                    return (true, Vec::new());
                }
                if vk == VK_RETURN.0 && !s.busy {
                    let act = build_verify_login_action(s);
                    return (true, vec![act]);
                }
                // Security: prevent Ctrl+C / Ctrl+X from copying plaintext password out of field 1
                if s.focused_field == Some(1) && ctrl && (vk == VK_C || vk == VK_X) {
                    return (true, Vec::new());
                }
                if let Some(inp) = s.active_input_mut() {
                    let handled = inp.handle_key_down(vk, ctrl, shift, hwnd);
                    return (handled, Vec::new());
                }
                (false, Vec::new())
            }
            None => (false, Vec::new()),
        }
    }

    pub fn on_char(&mut self, wparam: usize) -> (bool, Vec<WorkshopAction>) {
        match &mut self.active {
            Some(WorkshopModal::GuardCode(g)) => {
                let changed = g.code_input.handle_wm_char(wparam);
                g.normalize_uppercase();
                (changed, Vec::new())
            }
            Some(WorkshopModal::Settings(s)) => {
                if let Some(inp) = s.active_input_mut() {
                    return (inp.handle_wm_char(wparam), Vec::new());
                }
                (false, Vec::new())
            }
            _ => (false, Vec::new()),
        }
    }

    pub fn on_ime_start(&mut self, hwnd: HWND, dpi: f32) -> bool {
        let Some(rect) = self.active_text_input_rect() else {
            return false;
        };
        if let Some(inp) = self.active_text_input_mut() {
            inp.handle_ime_start(hwnd, rect, dpi);
            return true;
        }
        false
    }

    pub fn on_ime_composition(&mut self, hwnd: HWND, lparam: isize, dpi: f32) -> bool {
        let Some(rect) = self.active_text_input_rect() else {
            return false;
        };
        let changed = if let Some(inp) = self.active_text_input_mut() {
            inp.handle_ime_composition(hwnd, lparam, rect, dpi)
        } else {
            false
        };
        if let Some(WorkshopModal::GuardCode(g)) = &mut self.active {
            g.normalize_uppercase();
        }
        changed
    }

    pub fn on_ime_end(&mut self) -> bool {
        if let Some(inp) = self.active_text_input_mut() {
            inp.handle_ime_end();
            return true;
        }
        false
    }

    pub fn on_pointer_move(
        &mut self,
        renderer: Option<&mut D2DRenderer>,
        px: f32,
        py: f32,
    ) -> bool {
        if !self.is_open() {
            return false;
        }
        // Drag selection inside focused text field
        match &mut self.active {
            Some(WorkshopModal::GuardCode(g)) if g.code_input.dragging_select => {
                let rect = self.last_guard_rect;
                return g.code_input.on_pointer_move(renderer, rect, 16.0, px, py);
            }
            Some(WorkshopModal::Settings(s)) => {
                if let Some(idx) = s.focused_field {
                    let rect = self.last_field_rects[idx];
                    if idx == 1 && s.password_input.dragging_select {
                        return masked_pointer_move(
                            &mut s.password_input,
                            renderer,
                            rect,
                            13.0,
                            px,
                            py,
                        );
                    } else if let Some(inp) = s.active_input_mut() {
                        if inp.dragging_select {
                            return inp.on_pointer_move(renderer, rect, 13.0, px, py);
                        }
                    }
                }
            }
            _ => {}
        }

        let next = self.hit_test(px, py);
        let changed = next != self.hovered;
        self.hovered = next;
        changed
    }

    pub fn on_pointer_down(
        &mut self,
        renderer: Option<&mut D2DRenderer>,
        px: f32,
        py: f32,
        shift: bool,
        ctx: ModalContext,
    ) -> (bool, Vec<WorkshopAction>) {
        if !self.is_open() {
            return (false, Vec::new());
        }
        let target = self.hit_test(px, py);
        self.hovered = target;
        self.pressed = target;

        let Some(hit) = target else {
            return (true, Vec::new());
        };

        match hit {
            ModalHitTarget::Backdrop | ModalHitTarget::CloseX => {
                let actions = self.close();
                (true, actions)
            }
            ModalHitTarget::PreviewStageToggle => {
                if let Some(WorkshopModal::Preview(p)) = &mut self.active {
                    if p.is_animated && p.frames.len() > 1 {
                        p.paused = !p.paused;
                    }
                }
                (true, Vec::new())
            }
            ModalHitTarget::PreviewOpenWeb => {
                let mut actions = Vec::new();
                if let Some(WorkshopModal::Preview(p)) = &self.active {
                    actions.push(WorkshopAction::OpenUrl(p.item.web_url.clone()));
                }
                (true, actions)
            }
            ModalHitTarget::PreviewDelete => {
                let id = match &self.active {
                    Some(WorkshopModal::Preview(p)) => Some(p.item.id.clone()),
                    _ => None,
                };
                let mut actions = self.close();
                if let Some(id) = id {
                    actions.push(WorkshopAction::DeleteDownloaded(id));
                }
                (true, actions)
            }
            ModalHitTarget::PreviewApply => {
                let id = match &self.active {
                    Some(WorkshopModal::Preview(p)) => Some(p.item.id.clone()),
                    _ => None,
                };
                let mut actions = Vec::new();
                if let Some(id) = id {
                    actions.push(WorkshopAction::ApplyDownloaded(id));
                }
                (true, actions)
            }
            ModalHitTarget::PreviewDownload => {
                let mut actions = Vec::new();
                if !ctx.is_downloading && !ctx.is_queued {
                    if let Some(WorkshopModal::Preview(p)) = &self.active {
                        actions.push(WorkshopAction::DownloadItem {
                            id: p.item.id.clone(),
                            title: p.item.title.clone(),
                            expected_bytes: p.item.file_size_bytes,
                        });
                    }
                }
                (true, actions)
            }
            ModalHitTarget::GuardInput => {
                if let Some(WorkshopModal::GuardCode(g)) = &mut self.active {
                    let rect = self.last_guard_rect;
                    g.code_input
                        .on_pointer_down(renderer, rect, 16.0, px, py, shift);
                }
                (true, Vec::new())
            }
            ModalHitTarget::GuardCancel => {
                let actions = self.close();
                (true, actions)
            }
            ModalHitTarget::GuardSubmit => {
                let code = match &mut self.active {
                    Some(WorkshopModal::GuardCode(g)) => {
                        g.normalize_uppercase();
                        g.code_trimmed_upper()
                    }
                    _ => String::new(),
                };
                if code.is_empty() {
                    return (
                        true,
                        vec![WorkshopAction::Toast {
                            msg: "请输入 Steam 令牌验证码".to_string(),
                            kind: ToastKind::Warning,
                        }],
                    );
                }
                self.active = None;
                self.hits.clear();
                (true, vec![WorkshopAction::SubmitGuardCode(code)])
            }
            ModalHitTarget::SettingsField(idx) => {
                if let Some(WorkshopModal::Settings(s)) = &mut self.active {
                    s.focus_field(Some(idx));
                    let rect = self.last_field_rects[idx];
                    if idx == 1 {
                        masked_pointer_down(&mut s.password_input, renderer, rect, 13.0, px, py, shift);
                    } else if let Some(inp) = s.active_input_mut() {
                        inp.on_pointer_down(renderer, rect, 13.0, px, py, shift);
                    }
                }
                (true, Vec::new())
            }
            ModalHitTarget::SettingsRememberRow => {
                if let Some(WorkshopModal::Settings(s)) = &mut self.active {
                    s.remember_switch.toggle();
                }
                (true, Vec::new())
            }
            ModalHitTarget::SettingsPickDownloadDir => {
                (true, vec![WorkshopAction::PickDownloadDir])
            }
            ModalHitTarget::SettingsOpenDownloadDir => {
                let dir = match &self.active {
                    Some(WorkshopModal::Settings(s)) => {
                        let t = s.download_dir_input.text.trim();
                        if t.is_empty() {
                            crate::workshop_store::default_download_dir()
                        } else {
                            PathBuf::from(t)
                        }
                    }
                    _ => crate::workshop_store::default_download_dir(),
                };
                (true, vec![WorkshopAction::OpenFolder(dir)])
            }
            ModalHitTarget::SettingsInstallSteamCmd => {
                (true, vec![WorkshopAction::InstallSteamCmd])
            }
            ModalHitTarget::SettingsPickSteamCmd => {
                (true, vec![WorkshopAction::PickSteamCmdExe])
            }
            ModalHitTarget::SettingsCleanupCache => {
                (true, vec![WorkshopAction::CleanupCacheNow])
            }
            ModalHitTarget::SettingsSignOut => {
                if let Some(WorkshopModal::Settings(s)) = &mut self.active {
                    s.username_input.set_text("");
                    s.password_input.set_text("");
                    s.has_saved_account = false;
                    s.login_verified = false;
                    s.status_is_success = false;
                    s.status_is_error = false;
                    s.status_message = "已退出当前工坊账号并清理沙箱令牌。".to_string();
                }
                (true, vec![WorkshopAction::SignOutSteam])
            }
            ModalHitTarget::SettingsSaveOnly => {
                let mut actions = Vec::new();
                if let Some(WorkshopModal::Settings(s)) = &self.active {
                    actions.push(WorkshopAction::SaveSettings {
                        username: s.username_input.text.trim().to_string(),
                        password: s.password_input.text.clone(),
                        remember: s.remember_switch.checked,
                        download_dir: s.download_dir_input.text.trim().to_string(),
                        steamcmd_path: s.steamcmd_path_input.text.trim().to_string(),
                    });
                }
                (true, actions)
            }
            ModalHitTarget::SettingsVerifyLogin => {
                let mut actions = Vec::new();
                if let Some(WorkshopModal::Settings(s)) = &self.active {
                    if !s.busy {
                        actions.push(build_verify_login_action(s));
                    }
                }
                (true, actions)
            }
        }
    }

    pub fn on_pointer_up(&mut self) -> bool {
        let had_press = self.pressed.take().is_some();
        match &mut self.active {
            Some(WorkshopModal::GuardCode(g)) => {
                g.code_input.on_pointer_up();
            }
            Some(WorkshopModal::Settings(s)) => {
                s.username_input.on_pointer_up();
                s.password_input.on_pointer_up();
                s.download_dir_input.on_pointer_up();
                s.steamcmd_path_input.on_pointer_up();
                s.scroll.on_pointer_up();
            }
            _ => {}
        }
        had_press
    }

    fn hit_test(&self, px: f32, py: f32) -> Option<ModalHitTarget> {
        for hb in self.hits.iter().rev() {
            if !hb.disabled && hb.rect.contains(px, py) {
                return Some(hb.target);
            }
        }
        None
    }

    fn btn_state(&self, target: ModalHitTarget, disabled: bool) -> ButtonState {
        ButtonState {
            hovered: self.hovered == Some(target),
            pressed: self.pressed == Some(target),
            disabled,
        }
    }

    /// Paints the active modal dialog over `viewport` with a Monochrome Obsidian veil.
    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        viewport: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
        ctx: ModalContext,
        covers: &mut CoverThumbCache<ID2D1Bitmap1>,
    ) {
        if !self.is_open() || viewport.is_empty() {
            return;
        }
        self.last_viewport = viewport;
        self.hits.clear();

        let scrim_alpha = match &self.active {
            Some(WorkshopModal::Preview(p)) => ease_out_cubic(p.open_progress),
            _ => 1.0,
        };
        painter.fill_rect(viewport, SCRIM_COLOR.with_alpha(SCRIM_COLOR.a * scrim_alpha));
        self.hits.push(ModalHitBox {
            rect: viewport,
            target: ModalHitTarget::Backdrop,
            disabled: false,
        });

        let kind = match &self.active {
            Some(WorkshopModal::Preview(_)) => 0,
            Some(WorkshopModal::GuardCode(_)) => 1,
            Some(WorkshopModal::Settings(_)) => 2,
            None => return,
        };

        match kind {
            0 => self.paint_preview(painter, viewport, mode, palette, ctx, covers),
            1 => self.paint_guard(painter, viewport, mode, palette),
            2 => self.paint_settings(painter, viewport, mode, palette, ctx),
            _ => {}
        }
    }

    fn paint_preview(
        &mut self,
        painter: &mut FramePainter<'_>,
        viewport: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
        ctx: ModalContext,
        covers: &mut CoverThumbCache<ID2D1Bitmap1>,
    ) {
        let Some(WorkshopModal::Preview(p)) = &self.active else {
            return;
        };
        let t = ease_out_cubic(p.open_progress);
        let scale = 0.94 + 0.06 * t;
        let base_w = 780.0_f32.min((viewport.w - 48.0).max(380.0));
        let base_h = 588.0_f32.min((viewport.h - 48.0).max(360.0));
        let card_w = base_w * scale;
        let card_h = base_h * scale;
        let card = Rect::new(
            viewport.center_x() - card_w * 0.5,
            viewport.center_y() - card_h * 0.5 + (1.0 - t) * 10.0,
            card_w,
            card_h,
        );

        // Card swallows backdrop clicks
        self.hits.push(ModalHitBox {
            rect: card,
            target: ModalHitTarget::PreviewStageToggle,
            disabled: true,
        });

        painter.draw_soft_shadow(card, LumeCard::OUTER_RADIUS, palette.shadow_color, 22.0, 8.0);
        LumeCard::paint(painter, card, mode, palette, CardLevel::Outer, false);

        // Header
        let header_h = 56.0;
        let close_rect = Rect::new(card.right() - 44.0, card.y + 12.0, 30.0, 30.0);
        let title_rect = Rect::new(card.x + 20.0, card.y + 10.0, (card.w - 76.0).max(40.0), 22.0);
        let sub_rect = Rect::new(card.x + 20.0, card.y + 32.0, (card.w - 76.0).max(40.0), 18.0);

        painter.draw_text(
            &p.item.title,
            title_rect,
            TextStyle::new(15.5)
                .with_weight(FontWeight::SemiBold)
                .with_ellipsis(true),
            palette.fg_primary.with_alpha(t),
        );
        let type_upper = p.item.wallpaper_type.to_ascii_uppercase();
        let meta_sub = if p.item.resolution.is_empty() {
            format!("ID #{} · {}", p.item.id, type_upper)
        } else {
            format!("ID #{} · {} · {}", p.item.id, type_upper, p.item.resolution)
        };
        painter.draw_text(
            &meta_sub,
            sub_rect,
            TextStyle::new(11.5).with_ellipsis(true),
            palette.fg_muted.with_alpha(t),
        );

        LumeButton::paint_with_font(
            painter,
            close_rect,
            "×",
            ButtonVariant::Ghost,
            true,
            self.btn_state(ModalHitTarget::CloseX, false),
            palette,
            16.0,
        );
        self.hits.push(ModalHitBox {
            rect: close_rect,
            target: ModalHitTarget::CloseX,
            disabled: false,
        });

        painter.draw_line(
            card.x + 16.0,
            card.y + header_h,
            card.right() - 16.0,
            card.y + header_h,
            palette.divider,
            1.0,
        );

        // Preview Stage
        let footer_h = 58.0;
        let info_h = 112.0;
        let stage_top = card.y + header_h + 14.0;
        let stage_h = (card.h - header_h - footer_h - info_h - 32.0).clamp(160.0, 340.0);
        let stage_rect = Rect::new(card.x + 20.0, stage_top, (card.w - 40.0).max(80.0), stage_h);

        let stage_bg = if palette.is_light() {
            Color::from_rgb(0xEC, 0xEE, 0xF3)
        } else {
            Color::from_rgb(0x0D, 0x0E, 0x12)
        };
        painter.fill_rounded_rect(stage_rect, 12.0, stage_bg);
        painter.stroke_rounded_rect(stage_rect, 12.0, palette.card_rim, 1.0);

        painter.push_rounded_clip(stage_rect, 12.0);
        let mut drew_media = false;
        if let Some(frame) = p.frames.get(p.frame_index) {
            let fit = aspect_fit_rect(
                stage_rect,
                p.media_width.max(1) as f32,
                p.media_height.max(1) as f32,
            );
            painter.draw_bitmap_cover(&frame.bmp, fit, t);
            drew_media = true;
        } else if let Some(entry) = covers.get_mut(&p.item.thumbnail_url) {
            let fit = aspect_fit_rect(
                stage_rect,
                entry.width.max(1) as f32,
                entry.height.max(1) as f32,
            );
            painter.draw_bitmap_cover(&entry.payload, fit, t * 0.92);
            drew_media = true;
        }
        if !drew_media {
            let msg = if p.loading {
                "正在加载高清预览…"
            } else {
                "暂无可用预览图"
            };
            painter.draw_text(
                msg,
                stage_rect,
                TextStyle::new(13.0)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_muted,
            );
        }

        // Bottom-left status pill inside stage
        let status_label = if p.loading {
            "正在加载动图预览…"
        } else if p.is_animated && p.frames.len() > 1 {
            if p.paused {
                "GIF 动图 · 已暂停（点击继续）"
            } else {
                "GIF 动图 · 播放中（点击暂停）"
            }
        } else if !p.frames.is_empty() {
            "高清静态预览"
        } else if p.load_failed {
            "已回退至缩略图预览"
        } else {
            "缩略图预览"
        };
        let pill_style = TextStyle::new(11.0).with_weight(FontWeight::Medium);
        let pill_metrics = painter.measure_text(status_label, pill_style, stage_rect.w - 32.0, 24.0);
        let spinner_pad = if p.loading { 16.0 } else { 0.0 };
        let pill_w = (pill_metrics.width + 20.0 + spinner_pad).min(stage_rect.w - 20.0);
        let pill_rect = Rect::new(stage_rect.x + 12.0, stage_rect.bottom() - 34.0, pill_w, 24.0);
        painter.fill_rounded_rect(pill_rect, 12.0, Color::from_rgba(12, 13, 16, 204));
        painter.stroke_rounded_rect(pill_rect, 12.0, Color::WHITE.with_alpha(0.14), 1.0);
        if p.loading {
            painter.draw_arc(
                pill_rect.x + 13.0,
                pill_rect.center_y(),
                4.8,
                p.spinner_phase,
                4.2,
                Color::from_rgb(0xEF, 0xEF, 0xF2),
                1.5,
            );
        }
        painter.draw_text(
            status_label,
            Rect::new(
                pill_rect.x + 10.0 + spinner_pad,
                pill_rect.y,
                (pill_rect.w - 18.0 - spinner_pad).max(10.0),
                pill_rect.h,
            ),
            pill_style,
            Color::from_rgb(0xEF, 0xEF, 0xF2),
        );
        painter.pop_layer();

        self.hits.push(ModalHitBox {
            rect: stage_rect,
            target: ModalHitTarget::PreviewStageToggle,
            disabled: !(p.is_animated && p.frames.len() > 1),
        });

        // Tags (up to 10 monochrome chips)
        let mut cy = stage_rect.bottom() + 12.0;
        let tag_style = TextStyle::new(11.0).with_weight(FontWeight::Medium);
        let mut tx = card.x + 20.0;
        let max_tx = card.right() - 20.0;
        let tag_h = 22.0;
        let mut tag_rows = 1;
        for tag in p.item.tags.iter().take(10) {
            let tw = (painter.measure_text(tag, tag_style, 160.0, tag_h).width + 16.0).clamp(36.0, 160.0);
            if tx + tw > max_tx && tx > card.x + 20.0 {
                if tag_rows >= 2 {
                    break;
                }
                tag_rows += 1;
                tx = card.x + 20.0;
                cy += tag_h + 6.0;
            }
            let chip = Rect::new(tx, cy, tw, tag_h);
            painter.fill_rounded_rect(chip, 11.0, palette.control_bg);
            painter.stroke_rounded_rect(chip, 11.0, palette.card_rim, 1.0);
            painter.draw_text(
                tag,
                chip.inset(6.0, 0.0),
                tag_style.with_align(TextAlign::Center),
                palette.fg_secondary,
            );
            tx += tw + 6.0;
        }

        // Short description
        let desc_y = cy + tag_h + 8.0;
        let footer_y = card.bottom() - footer_h;
        let desc_h = (footer_y - desc_y - 8.0).max(0.0);
        if desc_h >= 16.0 {
            let desc_text = if p.item.short_description.trim().is_empty() {
                "作者未填写简介。"
            } else {
                p.item.short_description.trim()
            };
            painter.draw_text(
                desc_text,
                Rect::new(card.x + 20.0, desc_y, (card.w - 40.0).max(40.0), desc_h),
                TextStyle::new(12.0)
                    .with_valign(VerticalAlign::Top)
                    .with_wrap(true)
                    .with_ellipsis(true),
                palette.fg_secondary,
            );
        }

        // Footer divider + stats + action buttons
        painter.draw_line(
            card.x + 16.0,
            footer_y,
            card.right() - 16.0,
            footer_y,
            palette.divider,
            1.0,
        );

        let size_str = format_bytes_compact(p.item.file_size_bytes);
        let stats_text = if size_str.is_empty() {
            format!(
                "{} 订阅 · {} 收藏",
                format_count_compact(p.item.subscriptions),
                format_count_compact(p.item.favorited)
            )
        } else {
            format!(
                "{} 订阅 · {} 收藏 · {}",
                format_count_compact(p.item.subscriptions),
                format_count_compact(p.item.favorited),
                size_str
            )
        };

        let btn_h = 34.0;
        let btn_y = footer_y + (footer_h - btn_h) * 0.5;
        let mut right_x = card.right() - 20.0;

        if ctx.is_downloaded {
            let apply_w = 96.0;
            let apply_rect = Rect::new(right_x - apply_w, btn_y, apply_w, btn_h);
            LumeButton::paint(
                painter,
                apply_rect,
                "立即应用",
                ButtonVariant::Primary,
                false,
                self.btn_state(ModalHitTarget::PreviewApply, false),
                palette,
            );
            self.hits.push(ModalHitBox {
                rect: apply_rect,
                target: ModalHitTarget::PreviewApply,
                disabled: false,
            });
            right_x = apply_rect.x - 8.0;

            let del_w = 88.0;
            let del_rect = Rect::new(right_x - del_w, btn_y, del_w, btn_h);
            LumeButton::paint(
                painter,
                del_rect,
                "删除本地",
                ButtonVariant::Danger,
                false,
                self.btn_state(ModalHitTarget::PreviewDelete, false),
                palette,
            );
            self.hits.push(ModalHitBox {
                rect: del_rect,
                target: ModalHitTarget::PreviewDelete,
                disabled: false,
            });
            right_x = del_rect.x - 8.0;
        } else {
            let dl_w = 114.0;
            let dl_rect = Rect::new(right_x - dl_w, btn_y, dl_w, btn_h);
            let (dl_label, dl_variant, dl_disabled) = if ctx.is_downloading {
                ("下载中…", ButtonVariant::Secondary, true)
            } else if ctx.is_queued {
                ("排队中", ButtonVariant::Secondary, true)
            } else {
                ("后台静默下载", ButtonVariant::Primary, false)
            };
            LumeButton::paint(
                painter,
                dl_rect,
                dl_label,
                dl_variant,
                false,
                self.btn_state(ModalHitTarget::PreviewDownload, dl_disabled),
                palette,
            );
            self.hits.push(ModalHitBox {
                rect: dl_rect,
                target: ModalHitTarget::PreviewDownload,
                disabled: dl_disabled,
            });
            right_x = dl_rect.x - 8.0;
        }

        let web_w = 94.0;
        let web_rect = Rect::new(right_x - web_w, btn_y, web_w, btn_h);
        LumeButton::paint(
            painter,
            web_rect,
            "浏览器打开",
            ButtonVariant::Secondary,
            false,
            self.btn_state(ModalHitTarget::PreviewOpenWeb, false),
            palette,
        );
        self.hits.push(ModalHitBox {
            rect: web_rect,
            target: ModalHitTarget::PreviewOpenWeb,
            disabled: false,
        });

        let stats_w = (web_rect.x - card.x - 32.0).max(40.0);
        painter.draw_text(
            &stats_text,
            Rect::new(card.x + 20.0, footer_y, stats_w, footer_h),
            TextStyle::new(12.0).with_ellipsis(true),
            palette.fg_muted,
        );
    }

    fn paint_guard(
        &mut self,
        painter: &mut FramePainter<'_>,
        viewport: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        let card_w = 440.0_f32.min((viewport.w - 40.0).max(300.0));
        let card_h = 236.0;
        let card = Rect::new(
            viewport.center_x() - card_w * 0.5,
            viewport.center_y() - card_h * 0.5,
            card_w,
            card_h,
        );

        // Card swallows backdrop clicks
        self.hits.push(ModalHitBox {
            rect: card,
            target: ModalHitTarget::GuardInput,
            disabled: true,
        });

        painter.draw_soft_shadow(card, LumeCard::OUTER_RADIUS, palette.shadow_color, 20.0, 6.0);
        LumeCard::paint(painter, card, mode, palette, CardLevel::Outer, false);

        let close_rect = Rect::new(card.right() - 42.0, card.y + 12.0, 28.0, 28.0);
        painter.draw_text(
            "需要 Steam 令牌验证码",
            Rect::new(card.x + 22.0, card.y + 14.0, card.w - 72.0, 24.0),
            TextStyle::new(15.5).with_weight(FontWeight::SemiBold),
            palette.fg_primary,
        );
        LumeButton::paint_with_font(
            painter,
            close_rect,
            "×",
            ButtonVariant::Ghost,
            true,
            self.btn_state(ModalHitTarget::CloseX, false),
            palette,
            16.0,
        );
        self.hits.push(ModalHitBox {
            rect: close_rect,
            target: ModalHitTarget::CloseX,
            disabled: false,
        });

        let context_title = match &self.active {
            Some(WorkshopModal::GuardCode(g)) => g.context_title.clone(),
            _ => String::new(),
        };
        let prompt = if context_title.trim().is_empty() {
            "Steam 账号触发邮箱 / 手机令牌验证，请输入收到的验证码（自动大写）并回车确认。".to_string()
        } else {
            format!("正在执行“{}”，请输入收到的 Steam 邮箱或手机令牌验证码（自动大写）：", context_title.trim())
        };
        painter.draw_text(
            &prompt,
            Rect::new(card.x + 22.0, card.y + 46.0, card.w - 44.0, 42.0),
            TextStyle::new(12.2)
                .with_valign(VerticalAlign::Top)
                .with_wrap(true),
            palette.fg_secondary,
        );

        let input_rect = Rect::new(card.x + 22.0, card.y + 102.0, card.w - 44.0, 42.0);
        self.last_guard_rect = input_rect;
        let input_hovered = self.hovered == Some(ModalHitTarget::GuardInput);
        if let Some(WorkshopModal::GuardCode(g)) = &mut self.active {
            g.code_input
                .paint(painter, input_rect, palette, 16.0, input_hovered);
        }
        self.hits.push(ModalHitBox {
            rect: input_rect,
            target: ModalHitTarget::GuardInput,
            disabled: false,
        });

        let btn_y = card.bottom() - 52.0;
        let submit_rect = Rect::new(card.right() - 22.0 - 104.0, btn_y, 104.0, 34.0);
        let cancel_rect = Rect::new(submit_rect.x - 10.0 - 84.0, btn_y, 84.0, 34.0);

        LumeButton::paint(
            painter,
            cancel_rect,
            "取消",
            ButtonVariant::Secondary,
            false,
            self.btn_state(ModalHitTarget::GuardCancel, false),
            palette,
        );
        self.hits.push(ModalHitBox {
            rect: cancel_rect,
            target: ModalHitTarget::GuardCancel,
            disabled: false,
        });

        LumeButton::paint(
            painter,
            submit_rect,
            "确认提交",
            ButtonVariant::Primary,
            false,
            self.btn_state(ModalHitTarget::GuardSubmit, false),
            palette,
        );
        self.hits.push(ModalHitBox {
            rect: submit_rect,
            target: ModalHitTarget::GuardSubmit,
            disabled: false,
        });
    }

    fn paint_settings(
        &mut self,
        painter: &mut FramePainter<'_>,
        viewport: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
        ctx: ModalContext,
    ) {
        let card_w = 648.0_f32.min((viewport.w - 40.0).max(400.0));
        let card_h = 540.0_f32.min((viewport.h - 36.0).max(360.0));
        let card = Rect::new(
            viewport.center_x() - card_w * 0.5,
            viewport.center_y() - card_h * 0.5,
            card_w,
            card_h,
        );

        // Card swallows backdrop clicks
        self.hits.push(ModalHitBox {
            rect: card,
            target: ModalHitTarget::SettingsSaveOnly,
            disabled: true,
        });

        painter.draw_soft_shadow(card, LumeCard::OUTER_RADIUS, palette.shadow_color, 22.0, 8.0);
        LumeCard::paint(painter, card, mode, palette, CardLevel::Outer, false);

        // Header
        let header_h = 60.0;
        let footer_h = 60.0;
        let close_rect = Rect::new(card.right() - 44.0, card.y + 14.0, 30.0, 30.0);
        painter.draw_text(
            "创意工坊与隔离 SteamCMD 设置",
            Rect::new(card.x + 22.0, card.y + 12.0, card.w - 76.0, 22.0),
            TextStyle::new(15.5).with_weight(FontWeight::SemiBold),
            palette.fg_primary,
        );
        painter.draw_text(
            "完全运行在 DeskPilot 隔离沙箱目录，不修改本机 Steam 客户端；令牌仅在需要时动态弹窗",
            Rect::new(card.x + 22.0, card.y + 35.0, card.w - 76.0, 18.0),
            TextStyle::new(11.3).with_ellipsis(true),
            palette.fg_muted,
        );
        LumeButton::paint_with_font(
            painter,
            close_rect,
            "×",
            ButtonVariant::Ghost,
            true,
            self.btn_state(ModalHitTarget::CloseX, false),
            palette,
            16.0,
        );
        self.hits.push(ModalHitBox {
            rect: close_rect,
            target: ModalHitTarget::CloseX,
            disabled: false,
        });
        painter.draw_line(
            card.x + 16.0,
            card.y + header_h,
            card.right() - 16.0,
            card.y + header_h,
            palette.divider,
            1.0,
        );

        let body_vp = Rect::new(
            card.x + 16.0,
            card.y + header_h + 10.0,
            card.w - 32.0,
            (card.h - header_h - footer_h - 20.0).max(80.0),
        );
        let content_h = 398.0;
        let scroll_y = if let Some(WorkshopModal::Settings(s)) = &mut self.active {
            s.scroll.set_bounds(body_vp.h, content_h);
            s.scroll.scroll_y
        } else {
            0.0
        };

        let inner_x = body_vp.x + 6.0;
        let inner_w = (body_vp.w - 18.0).max(240.0);
        let mut y = body_vp.y + 2.0 - scroll_y;

        painter.push_clip(body_vp);

        // 1. Isolated SteamCMD status banner + progress bar
        let (busy, progress_percent, indet_phase, status_msg, is_ok, is_err, has_account) =
            match &self.active {
                Some(WorkshopModal::Settings(s)) => (
                    s.busy,
                    s.progress_percent,
                    s.indeterminate_phase,
                    s.status_message.clone(),
                    s.status_is_success,
                    s.status_is_error,
                    s.has_saved_account || !s.username_input.text.trim().is_empty(),
                ),
                _ => return,
            };

        let banner_h = if busy { 66.0 } else { 44.0 };
        let banner_rect = Rect::new(inner_x, y, inner_w, banner_h);
        LumeCard::paint(painter, banner_rect, mode, palette, CardLevel::Inner, false);

        let dot_col = if busy {
            warning_color(palette)
        } else if is_ok {
            palette.fg_success
        } else if is_err {
            error_tint(palette)
        } else {
            palette.fg_muted
        };
        painter.fill_circle(banner_rect.x + 16.0, banner_rect.y + 22.0, 3.25, dot_col);
        painter.draw_text(
            &status_msg,
            Rect::new(banner_rect.x + 28.0, banner_rect.y + 8.0, banner_rect.w - 40.0, 28.0),
            TextStyle::new(12.2)
                .with_weight(FontWeight::Medium)
                .with_ellipsis(true),
            palette.fg_primary,
        );
        if busy {
            let bar_rect = Rect::new(
                banner_rect.x + 14.0,
                banner_rect.y + 44.0,
                (banner_rect.w - 28.0).max(40.0),
                6.0,
            );
            paint_monochrome_progress_bar(
                painter,
                bar_rect,
                palette,
                progress_percent,
                indet_phase,
            );
        }
        y += banner_h + 14.0;

        // 2. 2-column credentials row: Steam Username + Steam Password (masked •)
        let col_gap = 12.0;
        let col_w = ((inner_w - col_gap) * 0.5).max(110.0);
        let label_style = TextStyle::new(12.0).with_weight(FontWeight::Medium);
        painter.draw_text(
            "Steam 用户名",
            Rect::new(inner_x, y, col_w, 18.0),
            label_style,
            palette.fg_secondary,
        );
        painter.draw_text(
            "Steam 密码（DPAPI 本机加密）",
            Rect::new(inner_x + col_w + col_gap, y, col_w, 18.0),
            label_style,
            palette.fg_secondary,
        );
        y += 22.0;

        let user_rect = Rect::new(inner_x, y, col_w, 36.0);
        let pass_rect = Rect::new(inner_x + col_w + col_gap, y, col_w, 36.0);
        self.last_field_rects[0] = user_rect;
        self.last_field_rects[1] = pass_rect;
        let h0 = self.hovered == Some(ModalHitTarget::SettingsField(0));
        let h1 = self.hovered == Some(ModalHitTarget::SettingsField(1));
        if let Some(WorkshopModal::Settings(s)) = &mut self.active {
            s.username_input.paint(painter, user_rect, palette, 13.0, h0);
            paint_masked_text_input(&mut s.password_input, painter, pass_rect, palette, 13.0, h1);
        }
        self.hits.push(ModalHitBox {
            rect: user_rect,
            target: ModalHitTarget::SettingsField(0),
            disabled: false,
        });
        self.hits.push(ModalHitBox {
            rect: pass_rect,
            target: ModalHitTarget::SettingsField(1),
            disabled: false,
        });
        y += 46.0;

        // 3. Remember password switch row
        let rem_rect = Rect::new(inner_x, y, inner_w, 30.0);
        let rem_hovered = self.hovered == Some(ModalHitTarget::SettingsRememberRow);
        if let Some(WorkshopModal::Settings(s)) = &self.active {
            s.remember_switch
                .paint(painter, rem_rect.x, rem_rect.y + 5.0, palette, rem_hovered);
        }
        painter.draw_text(
            "记住密码（通过 Windows DPAPI 绑定当前系统账户加密保存，不落明文）",
            Rect::new(rem_rect.x + LumeSwitch::WIDTH + 10.0, rem_rect.y, rem_rect.w - 50.0, rem_rect.h),
            TextStyle::new(12.2).with_ellipsis(true),
            palette.fg_secondary,
        );
        self.hits.push(ModalHitBox {
            rect: rem_rect,
            target: ModalHitTarget::SettingsRememberRow,
            disabled: false,
        });
        y += 40.0;

        // 4. Download directory row
        painter.draw_text(
            "壁纸下载目录",
            Rect::new(inner_x, y, inner_w, 18.0),
            label_style,
            palette.fg_secondary,
        );
        y += 22.0;

        let open_w = 56.0;
        let pick_dl_w = 78.0;
        let dl_input_w = (inner_w - open_w - pick_dl_w - 14.0).max(120.0);
        let dl_rect = Rect::new(inner_x, y, dl_input_w, 36.0);
        let pick_dl_rect = Rect::new(dl_rect.right() + 7.0, y, pick_dl_w, 36.0);
        let open_dl_rect = Rect::new(pick_dl_rect.right() + 7.0, y, open_w, 36.0);
        self.last_field_rects[2] = dl_rect;

        let h2 = self.hovered == Some(ModalHitTarget::SettingsField(2));
        if let Some(WorkshopModal::Settings(s)) = &mut self.active {
            s.download_dir_input.paint(painter, dl_rect, palette, 12.5, h2);
        }
        LumeButton::paint_with_font(
            painter,
            pick_dl_rect,
            "选择目录",
            ButtonVariant::Secondary,
            false,
            self.btn_state(ModalHitTarget::SettingsPickDownloadDir, false),
            palette,
            12.0,
        );
        LumeButton::paint_with_font(
            painter,
            open_dl_rect,
            "打开",
            ButtonVariant::Secondary,
            false,
            self.btn_state(ModalHitTarget::SettingsOpenDownloadDir, false),
            palette,
            12.0,
        );
        self.hits.push(ModalHitBox {
            rect: dl_rect,
            target: ModalHitTarget::SettingsField(2),
            disabled: false,
        });
        self.hits.push(ModalHitBox {
            rect: pick_dl_rect,
            target: ModalHitTarget::SettingsPickDownloadDir,
            disabled: false,
        });
        self.hits.push(ModalHitBox {
            rect: open_dl_rect,
            target: ModalHitTarget::SettingsOpenDownloadDir,
            disabled: false,
        });
        y += 48.0;

        // 5. SteamCMD path row
        painter.draw_text(
            "隔离 SteamCMD 路径",
            Rect::new(inner_x, y, inner_w, 18.0),
            label_style,
            palette.fg_secondary,
        );
        y += 22.0;

        let pick_cmd_w = 56.0;
        let inst_cmd_w = 114.0;
        let cmd_input_w = (inner_w - pick_cmd_w - inst_cmd_w - 14.0).max(120.0);
        let cmd_rect = Rect::new(inner_x, y, cmd_input_w, 36.0);
        let inst_cmd_rect = Rect::new(cmd_rect.right() + 7.0, y, inst_cmd_w, 36.0);
        let pick_cmd_rect = Rect::new(inst_cmd_rect.right() + 7.0, y, pick_cmd_w, 36.0);
        self.last_field_rects[3] = cmd_rect;

        let h3 = self.hovered == Some(ModalHitTarget::SettingsField(3));
        if let Some(WorkshopModal::Settings(s)) = &mut self.active {
            s.steamcmd_path_input.paint(painter, cmd_rect, palette, 12.5, h3);
        }
        LumeButton::paint_with_font(
            painter,
            inst_cmd_rect,
            "一键安装/初始化",
            ButtonVariant::Secondary,
            false,
            self.btn_state(ModalHitTarget::SettingsInstallSteamCmd, busy),
            palette,
            11.8,
        );
        LumeButton::paint_with_font(
            painter,
            pick_cmd_rect,
            "选择",
            ButtonVariant::Secondary,
            false,
            self.btn_state(ModalHitTarget::SettingsPickSteamCmd, busy),
            palette,
            12.0,
        );
        self.hits.push(ModalHitBox {
            rect: cmd_rect,
            target: ModalHitTarget::SettingsField(3),
            disabled: false,
        });
        self.hits.push(ModalHitBox {
            rect: inst_cmd_rect,
            target: ModalHitTarget::SettingsInstallSteamCmd,
            disabled: busy,
        });
        self.hits.push(ModalHitBox {
            rect: pick_cmd_rect,
            target: ModalHitTarget::SettingsPickSteamCmd,
            disabled: busy,
        });
        y += 50.0;

        // 6. Cache & transient junk summary inner card
        let cache_card = Rect::new(inner_x, y, inner_w, 54.0);
        LumeCard::paint(painter, cache_card, mode, palette, CardLevel::Inner, false);
        let cover_mb = (ctx.cover_bytes as f64) / (1024.0 * 1024.0);
        let budget_mb = (WORKSHOP_COVER_CACHE_BUDGET_BYTES as f64) / (1024.0 * 1024.0);
        let junk_str = if ctx.junk_bytes == 0 {
            "0 B".to_string()
        } else {
            format_bytes_compact(ctx.junk_bytes)
        };
        let cache_title = format!(
            "工坊缩略图内存: {:.1} / {:.0} MB · 临时下载残片/日志: {}",
            cover_mb, budget_mb, junk_str
        );
        let clean_btn = Rect::new(cache_card.right() - 108.0, cache_card.y + 11.0, 96.0, 32.0);
        painter.draw_text(
            &cache_title,
            Rect::new(cache_card.x + 14.0, cache_card.y + 8.0, cache_card.w - 134.0, 20.0),
            TextStyle::new(12.2)
                .with_weight(FontWeight::Medium)
                .with_ellipsis(true),
            palette.fg_primary,
        );
        painter.draw_text(
            "仅清理缩略图内存与 SteamCMD 临时残片/日志，绝不删除已下载壁纸或登录令牌",
            Rect::new(cache_card.x + 14.0, cache_card.y + 29.0, cache_card.w - 134.0, 18.0),
            TextStyle::new(11.0).with_ellipsis(true),
            palette.fg_muted,
        );
        LumeButton::paint_with_font(
            painter,
            clean_btn,
            "立即清理缓存",
            ButtonVariant::Secondary,
            false,
            self.btn_state(ModalHitTarget::SettingsCleanupCache, false),
            palette,
            11.8,
        );
        self.hits.push(ModalHitBox {
            rect: clean_btn,
            target: ModalHitTarget::SettingsCleanupCache,
            disabled: false,
        });

        if let Some(WorkshopModal::Settings(s)) = &self.active {
            s.scroll.paint_scrollbar(painter, body_vp, palette);
        }
        painter.pop_clip();

        // Footer bar
        let footer_y = card.bottom() - footer_h;
        painter.draw_line(
            card.x + 16.0,
            footer_y,
            card.right() - 16.0,
            footer_y,
            palette.divider,
            1.0,
        );
        let btn_y = footer_y + (footer_h - 34.0) * 0.5;

        if has_account {
            let signout_rect = Rect::new(card.x + 22.0, btn_y, 134.0, 34.0);
            LumeButton::paint_with_font(
                painter,
                signout_rect,
                "退出当前工坊账号",
                ButtonVariant::Danger,
                false,
                self.btn_state(ModalHitTarget::SettingsSignOut, busy),
                palette,
                12.0,
            );
            self.hits.push(ModalHitBox {
                rect: signout_rect,
                target: ModalHitTarget::SettingsSignOut,
                disabled: busy,
            });
        }

        let verify_rect = Rect::new(card.right() - 22.0 - 126.0, btn_y, 126.0, 34.0);
        let save_rect = Rect::new(verify_rect.x - 10.0 - 96.0, btn_y, 96.0, 34.0);

        LumeButton::paint(
            painter,
            save_rect,
            "仅保存设置",
            ButtonVariant::Secondary,
            false,
            self.btn_state(ModalHitTarget::SettingsSaveOnly, busy),
            palette,
        );
        self.hits.push(ModalHitBox {
            rect: save_rect,
            target: ModalHitTarget::SettingsSaveOnly,
            disabled: busy,
        });

        LumeButton::paint(
            painter,
            verify_rect,
            if busy { "验证中…" } else { "登录并验证账号" },
            ButtonVariant::Primary,
            false,
            self.btn_state(ModalHitTarget::SettingsVerifyLogin, busy),
            palette,
        );
        self.hits.push(ModalHitBox {
            rect: verify_rect,
            target: ModalHitTarget::SettingsVerifyLogin,
            disabled: busy,
        });
    }
}

// ============================================================================
// Shared Monochrome Rendering & Masked Password Input Helpers
// ============================================================================

#[inline]
pub(super) fn warning_color(palette: &ThemePalette) -> Color {
    if palette.is_light() {
        Color::from_rgb(0xB4, 0x73, 0x1A)
    } else {
        Color::from_rgb(0xE0, 0xA8, 0x4E)
    }
}

#[inline]
pub(super) fn error_tint(palette: &ThemePalette) -> Color {
    if palette.is_light() {
        Color::from_rgb(0xA8, 0x32, 0x32)
    } else {
        Color::from_rgb(0xD9, 0x86, 0x86)
    }
}

/// Paints a smooth Monochrome Obsidian progress bar (`0..=100` determinate or `< 0` animated sweep).
pub(super) fn paint_monochrome_progress_bar(
    painter: &mut FramePainter<'_>,
    rect: Rect,
    palette: &ThemePalette,
    percent: i32,
    indeterminate_phase: f32,
) {
    if rect.is_empty() {
        return;
    }
    let radius = rect.h * 0.5;
    let track = if palette.is_light() {
        Color::from_rgb(0xDC, 0xDF, 0xE6)
    } else {
        Color::from_rgba(255, 255, 255, 28)
    };
    let fill = if palette.is_light() {
        Color::from_rgb(0x1C, 0x1E, 0x24)
    } else {
        Color::from_rgb(0xEF, 0xEF, 0xF2)
    };

    painter.fill_rounded_rect(rect, radius, track);

    if percent >= 0 {
        let frac = (percent as f32 / 100.0).clamp(0.0, 1.0);
        let fill_w = rect.w * frac;
        if fill_w > 0.5 {
            painter.fill_rounded_rect(Rect::new(rect.x, rect.y, fill_w, rect.h), radius, fill);
        }
    } else {
        // Indeterminate smooth monochrome sweep
        let seg_w = (rect.w * 0.28).clamp(32.0, 140.0);
        let span = rect.w + seg_w;
        let left = rect.x + indeterminate_phase.rem_euclid(1.0) * span - seg_w;
        let clamped_l = left.max(rect.x);
        let clamped_r = (left + seg_w).min(rect.right());
        if clamped_r > clamped_l + 0.5 {
            painter.fill_rounded_rect(
                Rect::new(clamped_l, rect.y, clamped_r - clamped_l, rect.h),
                radius,
                fill.with_alpha(0.85),
            );
        }
    }
}

/// Computes an aspect-preserving `Uniform` fit rectangle centered inside `bounds`.
pub(super) fn aspect_fit_rect(bounds: Rect, src_w: f32, src_h: f32) -> Rect {
    if bounds.is_empty() || src_w <= 0.0 || src_h <= 0.0 {
        return bounds;
    }
    let scale = (bounds.w / src_w).min(bounds.h / src_h);
    let w = (src_w * scale).max(1.0);
    let h = (src_h * scale).max(1.0);
    Rect::new(bounds.center_x() - w * 0.5, bounds.center_y() - h * 0.5, w, h)
}

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let x = 1.0 - t.clamp(0.0, 1.0);
    1.0 - x * x * x
}

fn char_index_to_byte(s: &str, char_idx: usize) -> usize {
    match s.char_indices().nth(char_idx) {
        Some((b, _)) => b,
        None => s.len(),
    }
}

fn byte_to_char_index(s: &str, byte_idx: usize) -> usize {
    let clamped = clamp_char_boundary(s, byte_idx);
    s[..clamped].chars().count()
}

fn build_verify_login_action(s: &SettingsDialogState) -> WorkshopAction {
    WorkshopAction::VerifyLogin {
        username: s.username_input.text.trim().to_string(),
        password: s.password_input.text.clone(),
        remember: s.remember_switch.checked,
        download_dir: s.download_dir_input.text.trim().to_string(),
        steamcmd_path: s.steamcmd_path_input.text.trim().to_string(),
        guard_code: String::new(),
    }
}

/// Paints a [`TextInputState`] with every character visually masked as `•` (`U+2022`)
/// so password plaintext is NEVER drawn on screen.
fn paint_masked_text_input(
    input: &mut TextInputState,
    painter: &mut FramePainter<'_>,
    rect: Rect,
    palette: &ThemePalette,
    font_size: f32,
    hovered: bool,
) {
    let char_count = input.text.chars().count();
    let masked = "•".repeat(char_count);
    let bullet_len = '•'.len_utf8();

    let mut proxy = TextInputState::new(input.placeholder.clone());
    proxy.text = masked;
    proxy.cursor_byte = byte_to_char_index(&input.text, input.cursor_byte) * bullet_len;
    proxy.anchor_byte = byte_to_char_index(&input.text, input.anchor_byte) * bullet_len;
    proxy.scroll_x = input.scroll_x;
    proxy.focused = input.focused;
    proxy.caret_blink_sec = input.caret_blink_sec;
    proxy.paint(painter, rect, palette, font_size, hovered);
    input.scroll_x = proxy.scroll_x;
}

fn masked_pointer_down(
    input: &mut TextInputState,
    renderer: Option<&mut D2DRenderer>,
    rect: Rect,
    font_size: f32,
    px: f32,
    py: f32,
    shift: bool,
) -> bool {
    if !rect.contains(px, py) {
        let was = input.focused;
        input.focused = false;
        input.dragging_select = false;
        return was;
    }
    let char_idx = hit_test_masked_char_index(input, renderer, rect, font_size, px, py);
    let target_byte = char_index_to_byte(&input.text, char_idx);
    input.focused = true;
    input.dragging_select = true;
    input.cursor_byte = target_byte;
    if !shift {
        input.anchor_byte = target_byte;
    }
    input.caret_blink_sec = 0.0;
    true
}

fn masked_pointer_move(
    input: &mut TextInputState,
    renderer: Option<&mut D2DRenderer>,
    rect: Rect,
    font_size: f32,
    px: f32,
    py: f32,
) -> bool {
    if !input.dragging_select {
        return false;
    }
    let char_idx = hit_test_masked_char_index(input, renderer, rect, font_size, px, py);
    let target_byte = char_index_to_byte(&input.text, char_idx);
    if target_byte != input.cursor_byte {
        input.cursor_byte = target_byte;
        input.caret_blink_sec = 0.0;
        return true;
    }
    false
}

fn hit_test_masked_char_index(
    input: &TextInputState,
    renderer: Option<&mut D2DRenderer>,
    rect: Rect,
    font_size: f32,
    px: f32,
    py: f32,
) -> usize {
    let char_count = input.text.chars().count();
    if char_count == 0 {
        return 0;
    }
    let inner = rect.inset(INPUT_PAD_X, 2.0);
    let local_x = px - inner.x + input.scroll_x;
    let local_y = (py - inner.y).clamp(0.0, inner.h.max(1.0));
    let masked = "•".repeat(char_count);

    if let Some(ren) = renderer {
        let style = TextStyle::new(font_size)
            .with_weight(FontWeight::Regular)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_wrap(false)
            .with_ellipsis(false);
        if let Ok(layout) = ren.create_text_layout(&masked, style, 100_000.0, inner.h) {
            let masked_byte = TextInputState::hit_test_layout(&layout, &masked, local_x, local_y);
            return masked[..clamp_char_boundary(&masked, masked_byte)].chars().count();
        }
    }

    if local_x <= 0.0 {
        return 0;
    }
    let approx_bullet_w = (font_size * 0.56).max(4.0);
    ((local_x / approx_bullet_w).round() as usize).min(char_count)
}
