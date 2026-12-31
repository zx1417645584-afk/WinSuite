//! Tab 6 (`ConsoleTab::AutoWatchAi`) background watcher daemon & optional AI desktop zone
//! diagnostics view (Monochrome Obsidian aesthetic).
//!
//! 1:1 parity with `src/UI/MainWindow.AutoWatchAi.cs`:
//! - Card 1: Event-driven zero-polling background desktop watcher (`AutoWatch.*`) with 3 toggles,
//!   clamped numeric cooldown input (`3..=3600` sec), action bar, and live daemon status strip.
//! - Card 2: Optional OpenAI/DeepSeek/Ollama-compatible AI desktop zone diagnostics (`Ai.*`) with
//!   masked DPAPI API key input (Ctrl+C/X blocked), dry-run suggestion preview, and one-click
//!   idempotent adoption.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};

use crate::ai_store::{
    AiConfigSnapshot, AiZoneSuggestion, AutoWatchConfigSnapshot, DEFAULT_AI_BASE_URL,
    DEFAULT_AI_MODEL, load_ai_config, load_autowatch_config,
};
use crate::config_store::ConfigStore;
use crate::ime_input::TextInputState;
use crate::layout::Rect;
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::shell::ShellCursor;
use crate::theme::{ThemeMode, ThemePalette};
use crate::widgets::{
    ButtonState, ButtonVariant, CardLevel, LumeButton, LumeCard, LumeSwitch, ScrollView,
};

pub use super::AutoWatchAction;
use super::{
    estimate_label_width, estimate_wrapped_text_height, paint_masked_input, paint_monochrome_badge,
};

pub const COOLDOWN_MIN: i32 = 3;
pub const COOLDOWN_MAX: i32 = 3600;

const CARD_PAD: f32 = 20.0;
const CARD_GAP: f32 = 14.0;
const ROW_H: f32 = 34.0;
const INPUT_H: f32 = 34.0;
const BTN_H: f32 = 32.0;
const VK_C: u16 = 0x43;
const VK_X: u16 = 0x58;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusTarget {
    Cooldown,
    AiBaseUrl,
    AiModel,
    AiApiKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitId {
    SwitchEnabled,
    SwitchAutoPosition,
    SwitchAutoFolder,
    InputCooldown,
    BtnSaveAutoWatch,
    BtnTriggerDaemon,
    BtnRefreshStatus,
    BtnOpenLogs,
    SwitchAiEnabled,
    InputAiBaseUrl,
    InputAiModel,
    InputAiApiKey,
    BtnSaveAiConfig,
    BtnRunAiDiag,
    BtnAdoptSuggestion(usize),
}

#[derive(Debug, Clone, Copy)]
struct HitBox {
    id: HitId,
    rect: Rect,
}

#[derive(Debug, Clone)]
struct SuggestionRow {
    item: AiZoneSuggestion,
    adopted: bool,
}

/// Tab 6 (`ConsoleTab::AutoWatchAi`) background watcher & AI desktop diagnostics view.
pub struct AutoWatchAiView {
    autowatch_cfg: AutoWatchConfigSnapshot,
    ai_cfg: AiConfigSnapshot,

    sw_enabled: LumeSwitch,
    sw_auto_position: LumeSwitch,
    sw_auto_folder: LumeSwitch,
    sw_ai_enabled: LumeSwitch,

    cooldown_input: TextInputState,
    ai_base_url_input: TextInputState,
    ai_model_input: TextInputState,
    ai_api_key_input: TextInputState,

    daemon_status_text: String,
    ai_busy: bool,
    ai_analyzed: bool,
    ai_error: Option<String>,
    suggestions: Vec<SuggestionRow>,

    scroll: ScrollView,
    last_bounds: Rect,
    cooldown_rect: Rect,
    ai_base_url_rect: Rect,
    ai_model_rect: Rect,
    ai_api_key_rect: Rect,

    focused: Option<FocusTarget>,
    hovered: Option<HitId>,
    hits: Vec<HitBox>,
}

impl Default for AutoWatchAiView {
    fn default() -> Self {
        Self::new()
    }
}

impl AutoWatchAiView {
    pub fn new() -> Self {
        let autowatch_cfg = AutoWatchConfigSnapshot::default();
        let ai_cfg = AiConfigSnapshot::default();

        let mut cooldown_input = TextInputState::new("30");
        cooldown_input.set_text(&autowatch_cfg.cooldown_seconds.to_string());

        let mut ai_base_url_input = TextInputState::new(DEFAULT_AI_BASE_URL);
        ai_base_url_input.set_text(&ai_cfg.base_url);

        let mut ai_model_input = TextInputState::new(DEFAULT_AI_MODEL);
        ai_model_input.set_text(&ai_cfg.model);

        let ai_api_key_input = TextInputState::new("Ollama 本地模型可留空");

        Self {
            sw_enabled: LumeSwitch::new(autowatch_cfg.enabled),
            sw_auto_position: LumeSwitch::new(autowatch_cfg.auto_position_new_icons),
            sw_auto_folder: LumeSwitch::new(autowatch_cfg.auto_folder_loose_files),
            sw_ai_enabled: LumeSwitch::new(ai_cfg.enabled),
            autowatch_cfg,
            ai_cfg,
            cooldown_input,
            ai_base_url_input,
            ai_model_input,
            ai_api_key_input,
            daemon_status_text: "后台守护已关闭".to_string(),
            ai_busy: false,
            ai_analyzed: false,
            ai_error: None,
            suggestions: Vec::new(),
            scroll: ScrollView::new(),
            last_bounds: Rect::ZERO,
            cooldown_rect: Rect::ZERO,
            ai_base_url_rect: Rect::ZERO,
            ai_model_rect: Rect::ZERO,
            ai_api_key_rect: Rect::ZERO,
            focused: None,
            hovered: None,
            hits: Vec::new(),
        }
    }

    pub fn sync_from_config(&mut self, store: &ConfigStore) {
        self.autowatch_cfg = load_autowatch_config(store);
        self.ai_cfg = load_ai_config(store);

        self.sw_enabled
            .set_checked_immediate(self.autowatch_cfg.enabled);
        self.sw_auto_position
            .set_checked_immediate(self.autowatch_cfg.auto_position_new_icons);
        self.sw_auto_folder
            .set_checked_immediate(self.autowatch_cfg.auto_folder_loose_files);
        self.sw_ai_enabled.set_checked_immediate(self.ai_cfg.enabled);

        self.cooldown_input
            .set_text(&self.autowatch_cfg.cooldown_seconds.to_string());
        self.ai_base_url_input.set_text(&self.ai_cfg.base_url);
        self.ai_model_input.set_text(&self.ai_cfg.model);
        self.ai_api_key_input.set_text(&self.ai_cfg.api_key_plain);

        self.daemon_status_text = if self.autowatch_cfg.enabled {
            "查询中…".to_string()
        } else {
            "后台守护已关闭".to_string()
        };
    }

    pub fn set_daemon_status(&mut self, status: String) {
        let trimmed = status.trim();
        if trimmed.is_empty() {
            self.daemon_status_text = if self.autowatch_cfg.enabled {
                "后台守护运行中".to_string()
            } else {
                "后台守护已关闭".to_string()
            };
        } else {
            self.daemon_status_text = trimmed.to_string();
        }
    }

    pub fn set_ai_busy(&mut self, busy: bool) {
        self.ai_busy = busy;
        if busy {
            self.ai_error = None;
        }
    }

    pub fn apply_ai_suggestions(&mut self, result: Result<Vec<AiZoneSuggestion>, String>) {
        self.ai_busy = false;
        self.ai_analyzed = true;
        match result {
            Ok(list) => {
                self.ai_error = None;
                self.suggestions = list
                    .into_iter()
                    .map(|item| SuggestionRow {
                        item,
                        adopted: false,
                    })
                    .collect();
            }
            Err(err) => {
                self.ai_error = Some(err);
                self.suggestions.clear();
            }
        }
    }

    pub fn mark_suggestion_adopted(&mut self, full_path: &str) {
        for row in &mut self.suggestions {
            if row.item.full_path.eq_ignore_ascii_case(full_path) {
                row.adopted = true;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Animations, Caret Blink & Focus Management
    // -----------------------------------------------------------------------

    pub fn is_dragging(&self) -> bool {
        self.scroll.dragging_thumb
            || self.active_text_input().is_some_and(|i| i.dragging_select)
    }

    pub fn has_active_animations(&self) -> bool {
        let scroll_moving =
            (self.scroll.target_y - self.scroll.scroll_y).abs() >= ScrollView::STOP_EPSILON_PX;
        let switch_moving = |sw: &LumeSwitch| {
            let target = if sw.checked { 1.0 } else { 0.0 };
            (target - sw.anim_t).abs() >= 0.004
        };
        scroll_moving
            || switch_moving(&self.sw_enabled)
            || switch_moving(&self.sw_auto_position)
            || switch_moving(&self.sw_auto_folder)
            || switch_moving(&self.sw_ai_enabled)
    }

    pub fn step_animations(&mut self, dt: f32) -> bool {
        let mut active = false;
        if self.scroll.step_animation(dt) {
            active = true;
        }
        if self.sw_enabled.step(dt) {
            active = true;
        }
        if self.sw_auto_position.step(dt) {
            active = true;
        }
        if self.sw_auto_folder.step(dt) {
            active = true;
        }
        if self.sw_ai_enabled.step(dt) {
            active = true;
        }
        active
    }

    pub fn needs_caret_blink(&self) -> bool {
        self.active_text_input()
            .is_some_and(|inp| inp.focused && !inp.ime_composing)
    }

    pub fn step_caret_blink(&mut self, dt: f32) -> bool {
        self.active_text_input_mut()
            .is_some_and(|inp| inp.step_caret_blink(dt))
    }

    pub fn active_text_input(&self) -> Option<&TextInputState> {
        match self.focused? {
            FocusTarget::Cooldown => Some(&self.cooldown_input),
            FocusTarget::AiBaseUrl => Some(&self.ai_base_url_input),
            FocusTarget::AiModel => Some(&self.ai_model_input),
            FocusTarget::AiApiKey => Some(&self.ai_api_key_input),
        }
    }

    pub fn active_text_input_mut(&mut self) -> Option<&mut TextInputState> {
        match self.focused? {
            FocusTarget::Cooldown => Some(&mut self.cooldown_input),
            FocusTarget::AiBaseUrl => Some(&mut self.ai_base_url_input),
            FocusTarget::AiModel => Some(&mut self.ai_model_input),
            FocusTarget::AiApiKey => Some(&mut self.ai_api_key_input),
        }
    }

    pub fn active_text_input_rect(&self) -> Option<Rect> {
        match self.focused? {
            FocusTarget::Cooldown => Some(self.cooldown_rect),
            FocusTarget::AiBaseUrl => Some(self.ai_base_url_rect),
            FocusTarget::AiModel => Some(self.ai_model_rect),
            FocusTarget::AiApiKey => Some(self.ai_api_key_rect),
        }
    }

    pub fn clear_focus(&mut self) {
        self.focused = None;
        self.cooldown_input.focused = false;
        self.ai_base_url_input.focused = false;
        self.ai_model_input.focused = false;
        self.ai_api_key_input.focused = false;
    }

    fn set_focus(&mut self, target: Option<FocusTarget>) {
        self.clear_focus();
        self.focused = target;
        if let Some(inp) = self.active_text_input_mut() {
            inp.focused = true;
            inp.caret_blink_sec = 0.0;
        }
    }

    // -----------------------------------------------------------------------
    // Snapshot & Action Helpers
    // -----------------------------------------------------------------------

    fn parse_clamped_cooldown(&self) -> i32 {
        let fallback = self
            .autowatch_cfg
            .cooldown_seconds
            .clamp(COOLDOWN_MIN, COOLDOWN_MAX);
        let trimmed = self.cooldown_input.text.trim();
        if trimmed.is_empty() {
            return fallback;
        }
        match trimmed.parse::<i64>() {
            Ok(v) => v.clamp(i64::from(COOLDOWN_MIN), i64::from(COOLDOWN_MAX)) as i32,
            Err(_) => {
                if trimmed.chars().all(|c| c.is_ascii_digit()) {
                    COOLDOWN_MAX
                } else {
                    fallback
                }
            }
        }
    }

    fn commit_cooldown(&mut self) -> AutoWatchAction {
        let clamped = self.parse_clamped_cooldown();
        self.autowatch_cfg.cooldown_seconds = clamped;
        self.cooldown_input.set_text(&clamped.to_string());
        AutoWatchAction::UpdateCooldownOnly(clamped)
    }

    fn build_autowatch_snapshot(&mut self) -> AutoWatchConfigSnapshot {
        let clamped = self.parse_clamped_cooldown();
        self.cooldown_input.set_text(&clamped.to_string());
        AutoWatchConfigSnapshot {
            enabled: self.sw_enabled.checked,
            auto_position_new_icons: self.sw_auto_position.checked,
            auto_folder_loose_files: self.sw_auto_folder.checked,
            cooldown_seconds: clamped,
        }
    }

    fn build_ai_snapshot(&self) -> AiConfigSnapshot {
        let url = self.ai_base_url_input.text.trim();
        let model = self.ai_model_input.text.trim();
        AiConfigSnapshot {
            enabled: self.sw_ai_enabled.checked,
            base_url: if url.is_empty() {
                DEFAULT_AI_BASE_URL.to_string()
            } else {
                url.to_string()
            },
            api_key_plain: self.ai_api_key_input.text.trim().to_string(),
            model: if model.is_empty() {
                DEFAULT_AI_MODEL.to_string()
            } else {
                model.to_string()
            },
        }
    }

    fn adopt_suggestion_at(&mut self, idx: usize) -> Option<AutoWatchAction> {
        let row = self.suggestions.get_mut(idx)?;
        if row.adopted {
            return None;
        }
        row.adopted = true;
        Some(AutoWatchAction::AdoptAiSuggestion {
            full_path: row.item.full_path.clone(),
            suggested_zone_id: row.item.suggested_zone_id.clone(),
            item_name: row.item.item_name.clone(),
            zone_name: row.item.suggested_zone_name.clone(),
        })
    }

    // -----------------------------------------------------------------------
    // Input Routing (Pointer, Wheel, Keyboard, IME)
    // -----------------------------------------------------------------------

    pub fn cursor_at(&self, px: f32, py: f32) -> ShellCursor {
        if !self.last_bounds.contains(px, py) {
            return ShellCursor::Arrow;
        }
        if let Some(hit) = self.hits.iter().rev().find(|h| h.rect.contains(px, py)) {
            return match hit.id {
                HitId::InputCooldown
                | HitId::InputAiBaseUrl
                | HitId::InputAiModel
                | HitId::InputAiApiKey => ShellCursor::IBeam,
                HitId::BtnRunAiDiag if self.ai_busy => ShellCursor::Arrow,
                HitId::BtnAdoptSuggestion(idx)
                    if self.suggestions.get(idx).is_some_and(|r| r.adopted) =>
                {
                    ShellCursor::Arrow
                }
                _ => ShellCursor::Hand,
            };
        }
        ShellCursor::Arrow
    }

    pub fn on_pointer_move(&mut self, px: f32, py: f32) -> bool {
        let mut dirty = false;
        if self.scroll.on_pointer_move(self.last_bounds, px, py) {
            dirty = true;
        }
        let next = if self.last_bounds.contains(px, py) {
            self.hits
                .iter()
                .rev()
                .find(|h| h.rect.contains(px, py))
                .map(|h| h.id)
        } else {
            None
        };
        if next != self.hovered {
            self.hovered = next;
            dirty = true;
        }
        dirty
    }

    pub fn on_pointer_down(
        &mut self,
        px: f32,
        py: f32,
        shift: bool,
    ) -> (bool, Vec<AutoWatchAction>) {
        let mut actions = Vec::new();
        if self.scroll.on_pointer_down(self.last_bounds, px, py) {
            return (true, actions);
        }

        let hit = if self.last_bounds.contains(px, py) {
            self.hits
                .iter()
                .rev()
                .find(|h| h.rect.contains(px, py))
                .map(|h| h.id)
        } else {
            None
        };

        let was_cooldown = self.focused == Some(FocusTarget::Cooldown);
        if was_cooldown
            && !matches!(
                hit,
                Some(HitId::InputCooldown) | Some(HitId::BtnSaveAutoWatch)
            )
        {
            actions.push(self.commit_cooldown());
        }

        match hit {
            Some(HitId::SwitchEnabled) => {
                self.clear_focus();
                self.sw_enabled.toggle();
            }
            Some(HitId::SwitchAutoPosition) => {
                self.clear_focus();
                self.sw_auto_position.toggle();
            }
            Some(HitId::SwitchAutoFolder) => {
                self.clear_focus();
                self.sw_auto_folder.toggle();
            }
            Some(HitId::InputCooldown) => {
                self.set_focus(Some(FocusTarget::Cooldown));
                self.cooldown_input
                    .on_pointer_down(None, self.cooldown_rect, 12.5, px, py, shift);
            }
            Some(HitId::BtnSaveAutoWatch) => {
                self.clear_focus();
                let prev_enabled = self.autowatch_cfg.enabled;
                let cfg = self.build_autowatch_snapshot();
                let restart_daemon = cfg.enabled || prev_enabled;
                self.autowatch_cfg = cfg.clone();
                if !cfg.enabled {
                    self.daemon_status_text = "后台守护已关闭".to_string();
                } else if self.daemon_status_text == "后台守护已关闭" {
                    self.daemon_status_text = "查询中…".to_string();
                }
                actions.push(AutoWatchAction::SaveAutoWatch {
                    cfg,
                    restart_daemon,
                });
            }
            Some(HitId::BtnTriggerDaemon) => {
                self.clear_focus();
                if self.sw_enabled.checked {
                    actions.push(AutoWatchAction::TriggerDaemonNow);
                }
            }
            Some(HitId::BtnRefreshStatus) => {
                self.clear_focus();
                actions.push(AutoWatchAction::RefreshDaemonStatus);
            }
            Some(HitId::BtnOpenLogs) => {
                self.clear_focus();
                actions.push(AutoWatchAction::OpenDiagLogDir);
            }
            Some(HitId::SwitchAiEnabled) => {
                self.clear_focus();
                self.sw_ai_enabled.toggle();
            }
            Some(HitId::InputAiBaseUrl) => {
                self.set_focus(Some(FocusTarget::AiBaseUrl));
                self.ai_base_url_input
                    .on_pointer_down(None, self.ai_base_url_rect, 12.5, px, py, shift);
            }
            Some(HitId::InputAiModel) => {
                self.set_focus(Some(FocusTarget::AiModel));
                self.ai_model_input
                    .on_pointer_down(None, self.ai_model_rect, 12.5, px, py, shift);
            }
            Some(HitId::InputAiApiKey) => {
                self.set_focus(Some(FocusTarget::AiApiKey));
                let len = self.ai_api_key_input.text.len();
                self.ai_api_key_input.cursor_byte = len;
                if !shift {
                    self.ai_api_key_input.anchor_byte = len;
                }
            }
            Some(HitId::BtnSaveAiConfig) => {
                self.clear_focus();
                let snap = self.build_ai_snapshot();
                self.ai_cfg = snap.clone();
                actions.push(AutoWatchAction::SaveAiConfig(snap));
            }
            Some(HitId::BtnRunAiDiag) => {
                self.clear_focus();
                if !self.ai_busy {
                    let snap = self.build_ai_snapshot();
                    self.ai_cfg = snap.clone();
                    self.ai_busy = true;
                    self.ai_error = None;
                    actions.push(AutoWatchAction::RunAiDesktopDiagnostics(snap));
                }
            }
            Some(HitId::BtnAdoptSuggestion(idx)) => {
                self.clear_focus();
                if let Some(act) = self.adopt_suggestion_at(idx) {
                    actions.push(act);
                }
            }
            None => {
                let had_focus = self.focused.is_some();
                self.clear_focus();
                return (had_focus || !actions.is_empty(), actions);
            }
        }
        (true, actions)
    }

    pub fn on_pointer_up(&mut self) -> bool {
        let mut dirty = false;
        if self.scroll.dragging_thumb {
            self.scroll.on_pointer_up();
            dirty = true;
        }
        if let Some(inp) = self.active_text_input_mut() {
            if inp.dragging_select {
                inp.on_pointer_up();
                dirty = true;
            }
        }
        dirty
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let mut dirty = self.hovered.take().is_some();
        if self.scroll.scrollbar_hovered && !self.scroll.dragging_thumb {
            self.scroll.scrollbar_hovered = false;
            dirty = true;
        }
        dirty
    }

    pub fn on_wheel(&mut self, delta_lines: f32, px: f32, py: f32) -> bool {
        if self.last_bounds.contains(px, py) {
            self.scroll.on_wheel(delta_lines);
            return true;
        }
        false
    }

    pub fn on_key_down(
        &mut self,
        vk: u16,
        ctrl: bool,
        shift: bool,
        hwnd: HWND,
    ) -> (bool, Vec<AutoWatchAction>) {
        let mut actions = Vec::new();
        let Some(focus) = self.focused else {
            return (false, actions);
        };

        if focus == FocusTarget::Cooldown {
            if vk == VK_RETURN.0 {
                actions.push(self.commit_cooldown());
                self.clear_focus();
                return (true, actions);
            }
            if vk == VK_ESCAPE.0 {
                self.cooldown_input
                    .set_text(&self.autowatch_cfg.cooldown_seconds.to_string());
                self.clear_focus();
                return (true, actions);
            }
        }

        // Security: strictly block Ctrl+C / Ctrl+X on the masked API Key field.
        if focus == FocusTarget::AiApiKey && ctrl && (vk == VK_C || vk == VK_X) {
            return (true, actions);
        }

        if vk == VK_ESCAPE.0 {
            self.clear_focus();
            return (true, actions);
        }

        if let Some(inp) = self.active_text_input_mut() {
            if inp.handle_key_down(vk, ctrl, shift, hwnd) {
                return (true, actions);
            }
        }
        (false, actions)
    }

    pub fn on_char(&mut self, wparam: usize) -> bool {
        let Some(focus) = self.focused else {
            return false;
        };
        if focus == FocusTarget::Cooldown {
            if let Some(ch) = char::from_u32(wparam as u32) {
                if !ch.is_ascii_digit() {
                    return false;
                }
            } else {
                return false;
            }
        }
        self.active_text_input_mut()
            .is_some_and(|inp| inp.handle_wm_char(wparam))
    }

    pub fn on_ime_start(&mut self, hwnd: HWND, dpi: f32) {
        let Some(rect) = self.active_text_input_rect() else {
            return;
        };
        if let Some(inp) = self.active_text_input_mut() {
            inp.handle_ime_start(hwnd, rect, dpi);
        }
    }

    pub fn on_ime_composition(&mut self, hwnd: HWND, lparam: isize, dpi: f32) -> bool {
        if self.focused == Some(FocusTarget::Cooldown) {
            return false;
        }
        let Some(rect) = self.active_text_input_rect() else {
            return false;
        };
        self.active_text_input_mut()
            .is_some_and(|inp| inp.handle_ime_composition(hwnd, lparam, rect, dpi))
    }

    pub fn on_ime_end(&mut self) {
        if let Some(inp) = self.active_text_input_mut() {
            inp.handle_ime_end();
        }
    }

    // -----------------------------------------------------------------------
    // Direct2D Rendering (Monochrome Obsidian)
    // -----------------------------------------------------------------------

    fn push_hit(&mut self, id: HitId, rect: Rect) {
        let clipped = rect.intersect(self.last_bounds);
        if !clipped.is_empty() {
            self.hits.push(HitBox { id, rect: clipped });
        }
    }

    fn compute_card1_height(&self) -> f32 {
        // Header (44) + 3 switches (3*38) + cooldown row (42) + actions (42) + status strip (42) + pads
        CARD_PAD * 2.0 + 48.0 + 3.0 * (ROW_H + 4.0) + 46.0 + 44.0 + 42.0
    }

    fn compute_card2_height(&self, card_w: f32) -> f32 {
        let inner_w = (card_w - CARD_PAD * 2.0).max(240.0);
        let two_col = inner_w >= 620.0;
        let inputs_h = if two_col {
            // BaseUrl + Model side-by-side (62) + ApiKey full width (62)
            62.0 + 62.0
        } else {
            62.0 * 3.0
        };
        let preview_h = if self.ai_busy || self.ai_error.is_some() {
            54.0
        } else if !self.suggestions.is_empty() {
            let row_text_w = (inner_w - 116.0).max(120.0);
            let mut sum = 26.0; // section caption
            for row in &self.suggestions {
                let text = format!(
                    "{} → [{}]（{}）",
                    row.item.item_name, row.item.suggested_zone_name, row.item.reason
                );
                let th = estimate_wrapped_text_height(&text, row_text_w, 12.5);
                sum += (th + 18.0).max(46.0) + 8.0;
            }
            sum
        } else if self.ai_analyzed {
            48.0
        } else {
            0.0
        };
        let preview_gap = if preview_h > 0.0 { 14.0 } else { 0.0 };
        // Header (48) + switch (38) + inputs + action row (44) + preview
        CARD_PAD * 2.0 + 48.0 + (ROW_H + 6.0) + inputs_h + 44.0 + preview_gap + preview_h
    }

    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        bounds: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        if bounds.is_empty() {
            return;
        }
        self.last_bounds = bounds;
        self.hits.clear();

        let card_w = (bounds.w - 14.0).max(280.0);
        let c1_h = self.compute_card1_height();
        let c2_h = self.compute_card2_height(card_w);
        let total_h = c1_h + CARD_GAP + c2_h + 12.0;
        self.scroll.set_bounds(bounds.h, total_h);

        painter.push_clip(bounds);

        let y1 = bounds.y - self.scroll.scroll_y;
        let card1_rect = Rect::new(bounds.x, y1, card_w, c1_h);
        self.paint_autowatch_card(painter, card1_rect, mode, palette);

        let y2 = card1_rect.bottom() + CARD_GAP;
        let card2_rect = Rect::new(bounds.x, y2, card_w, c2_h);
        self.paint_ai_card(painter, card2_rect, mode, palette);

        painter.pop_clip();
        self.scroll.paint_scrollbar(painter, bounds, palette);
    }

    fn paint_autowatch_card(
        &mut self,
        painter: &mut FramePainter<'_>,
        card: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, card, mode, palette, CardLevel::Outer, false);

        let x = card.x + CARD_PAD;
        let inner_w = (card.w - CARD_PAD * 2.0).max(200.0);
        let mut y = card.y + CARD_PAD;

        let title_style = TextStyle::new(15.0)
            .with_weight(FontWeight::SemiBold)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_wrap(false)
            .with_ellipsis(true);
        let sub_style = TextStyle::new(12.0)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_wrap(false)
            .with_ellipsis(true);
        let row_style = TextStyle::new(12.8)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_wrap(false)
            .with_ellipsis(true);

        painter.draw_text(
            "后台静默自动入区守护（纯事件零轮询 · 空闲 0% CPU · 0 磁盘唤醒）",
            Rect::new(x, y, inner_w, 22.0),
            title_style,
            palette.fg_primary,
        );
        y += 24.0;
        painter.draw_text(
            "基于文件系统变动事件即时触发，不轮询磁盘；桌面新增快捷方式与散落文件在冷静期后自动归位。",
            Rect::new(x, y, inner_w, 18.0),
            sub_style,
            palette.fg_secondary,
        );
        y += 24.0;

        // 3 Switches
        let switch_rows = [
            (
                "启用后台桌面变动自动守护",
                HitId::SwitchEnabled,
                self.sw_enabled,
            ),
            (
                "新安装软件的快捷方式 / 文件夹 → 自动排入对应区域空位格子",
                HitId::SwitchAutoPosition,
                self.sw_auto_position,
            ),
            (
                "散落的图片 / 表格文档 / 压缩包 → 超过冷静期后自动归入分类文件夹",
                HitId::SwitchAutoFolder,
                self.sw_auto_folder,
            ),
        ];
        for (label, hit_id, sw) in switch_rows {
            let row_rect = Rect::new(x, y, inner_w, ROW_H);
            let hovered = self.hovered == Some(hit_id);
            if hovered {
                painter.fill_rounded_rect(row_rect, 8.0, palette.control_hover_bg.with_alpha(0.35));
            }
            painter.draw_text(
                label,
                Rect::new(x + 4.0, y, (inner_w - LumeSwitch::WIDTH - 16.0).max(80.0), ROW_H),
                row_style,
                palette.fg_primary,
            );
            let _ = sw.paint(
                painter,
                x + inner_w - LumeSwitch::WIDTH - 2.0,
                y + (ROW_H - LumeSwitch::HEIGHT) * 0.5,
                palette,
                hovered,
            );
            self.push_hit(hit_id, row_rect);
            y += ROW_H + 4.0;
        }

        // Cooldown row
        y += 4.0;
        let cd_input_w = 104.0;
        painter.draw_text(
            "新文件冷静期（秒，防止刚保存就被收走）",
            Rect::new(x + 4.0, y, (inner_w - cd_input_w - 56.0).max(120.0), INPUT_H),
            row_style,
            palette.fg_primary,
        );
        let cd_rect = Rect::new(x + inner_w - cd_input_w - 38.0, y, cd_input_w, INPUT_H);
        self.cooldown_rect = cd_rect;
        self.push_hit(HitId::InputCooldown, cd_rect);
        self.cooldown_input.paint(
            painter,
            cd_rect,
            palette,
            12.5,
            self.hovered == Some(HitId::InputCooldown),
        );
        painter.draw_text(
            "3~3600",
            Rect::new(cd_rect.right() + 6.0, y, 36.0, INPUT_H),
            TextStyle::new(11.0)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_wrap(false),
            palette.fg_muted,
        );
        y += INPUT_H + 12.0;

        // Action row
        let mut bx = x;
        let btn_gap = 8.0;
        let buttons: [(&str, HitId, ButtonVariant, bool); 4] = [
            ("保存守护设置", HitId::BtnSaveAutoWatch, ButtonVariant::Primary, true),
            (
                "立即执行一次守护检查",
                HitId::BtnTriggerDaemon,
                ButtonVariant::Secondary,
                self.sw_enabled.checked,
            ),
            ("刷新状态", HitId::BtnRefreshStatus, ButtonVariant::Secondary, true),
            ("日志目录", HitId::BtnOpenLogs, ButtonVariant::Secondary, true),
        ];
        for (label, id, variant, visible) in buttons {
            if !visible {
                continue;
            }
            let bw = (estimate_label_width(label, 12.2) + 28.0).max(84.0);
            let br = Rect::new(bx, y, bw.min((x + inner_w - bx).max(60.0)), BTN_H);
            self.push_hit(id, br);
            LumeButton::paint_with_font(
                painter,
                br,
                label,
                variant,
                variant == ButtonVariant::Primary,
                ButtonState {
                    hovered: self.hovered == Some(id),
                    ..Default::default()
                },
                palette,
                12.2,
            );
            bx = br.right() + btn_gap;
        }
        y += BTN_H + 12.0;

        // Live status strip
        let status_r = Rect::new(x, y, inner_w, 36.0);
        painter.fill_rounded_rect(status_r, 10.0, palette.control_bg);
        painter.stroke_rounded_rect(status_r, 10.0, palette.divider, 1.0);
        let badge_r = Rect::new(status_r.x + 10.0, status_r.y + 7.0, 56.0, 22.0);
        paint_monochrome_badge(
            painter,
            badge_r,
            if self.autowatch_cfg.enabled { "运行中" } else { "已关闭" },
            palette,
            self.autowatch_cfg.enabled,
        );
        let status_line = format!("当前守护状态：{}", self.daemon_status_text);
        painter.draw_text(
            &status_line,
            Rect::new(
                badge_r.right() + 10.0,
                status_r.y,
                (status_r.right() - badge_r.right() - 20.0).max(60.0),
                status_r.h,
            ),
            TextStyle::new(12.2)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_wrap(false)
                .with_ellipsis(true),
            palette.fg_secondary,
        );
    }

    fn paint_ai_card(
        &mut self,
        painter: &mut FramePainter<'_>,
        card: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, card, mode, palette, CardLevel::Outer, false);

        let x = card.x + CARD_PAD;
        let inner_w = (card.w - CARD_PAD * 2.0).max(200.0);
        let mut y = card.y + CARD_PAD;

        let title_style = TextStyle::new(15.0)
            .with_weight(FontWeight::SemiBold)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_wrap(false)
            .with_ellipsis(true);
        let sub_style = TextStyle::new(12.0)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_wrap(false)
            .with_ellipsis(true);
        let label_style = TextStyle::new(12.0)
            .with_weight(FontWeight::Medium)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_wrap(false);

        painter.draw_text(
            "可选 AI 智能分区诊断（兼容 DeepSeek / Ollama / OpenAI）",
            Rect::new(x, y, inner_w, 22.0),
            title_style,
            palette.fg_primary,
        );
        y += 24.0;
        painter.draw_text(
            "仅发送文件名与目录元信息，绝不上传文件内容；给出建议后经你确认才生效。",
            Rect::new(x, y, inner_w, 18.0),
            sub_style,
            palette.fg_secondary,
        );
        y += 24.0;

        // Ai.Enabled switch
        let sw_row = Rect::new(x, y, inner_w, ROW_H);
        let sw_hovered = self.hovered == Some(HitId::SwitchAiEnabled);
        if sw_hovered {
            painter.fill_rounded_rect(sw_row, 8.0, palette.control_hover_bg.with_alpha(0.35));
        }
        painter.draw_text(
            "启用 AI 助手",
            Rect::new(x + 4.0, y, (inner_w - LumeSwitch::WIDTH - 16.0).max(80.0), ROW_H),
            TextStyle::new(12.8)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );
        let _ = self.sw_ai_enabled.paint(
            painter,
            x + inner_w - LumeSwitch::WIDTH - 2.0,
            y + (ROW_H - LumeSwitch::HEIGHT) * 0.5,
            palette,
            sw_hovered,
        );
        self.push_hit(HitId::SwitchAiEnabled, sw_row);
        y += ROW_H + 6.0;

        // 3 inputs: Base URL, Model, API Key (masked)
        let two_col = inner_w >= 620.0;
        if two_col {
            let col_gap = 12.0;
            let url_w = ((inner_w - col_gap) * 0.58).round();
            let model_w = inner_w - col_gap - url_w;

            painter.draw_text(
                "API Base URL",
                Rect::new(x, y, url_w, 18.0),
                label_style,
                palette.fg_secondary,
            );
            painter.draw_text(
                "模型名称",
                Rect::new(x + url_w + col_gap, y, model_w, 18.0),
                label_style,
                palette.fg_secondary,
            );
            y += 20.0;

            let url_r = Rect::new(x, y, url_w, INPUT_H);
            let model_r = Rect::new(x + url_w + col_gap, y, model_w, INPUT_H);
            self.ai_base_url_rect = url_r;
            self.ai_model_rect = model_r;
            self.push_hit(HitId::InputAiBaseUrl, url_r);
            self.push_hit(HitId::InputAiModel, model_r);
            self.ai_base_url_input.paint(
                painter,
                url_r,
                palette,
                12.5,
                self.hovered == Some(HitId::InputAiBaseUrl),
            );
            self.ai_model_input.paint(
                painter,
                model_r,
                palette,
                12.5,
                self.hovered == Some(HitId::InputAiModel),
            );
            y += INPUT_H + 8.0;
        } else {
            painter.draw_text(
                "API Base URL",
                Rect::new(x, y, inner_w, 18.0),
                label_style,
                palette.fg_secondary,
            );
            y += 20.0;
            let url_r = Rect::new(x, y, inner_w, INPUT_H);
            self.ai_base_url_rect = url_r;
            self.push_hit(HitId::InputAiBaseUrl, url_r);
            self.ai_base_url_input.paint(
                painter,
                url_r,
                palette,
                12.5,
                self.hovered == Some(HitId::InputAiBaseUrl),
            );
            y += INPUT_H + 8.0;

            painter.draw_text(
                "模型名称",
                Rect::new(x, y, inner_w, 18.0),
                label_style,
                palette.fg_secondary,
            );
            y += 20.0;
            let model_r = Rect::new(x, y, inner_w, INPUT_H);
            self.ai_model_rect = model_r;
            self.push_hit(HitId::InputAiModel, model_r);
            self.ai_model_input.paint(
                painter,
                model_r,
                palette,
                12.5,
                self.hovered == Some(HitId::InputAiModel),
            );
            y += INPUT_H + 8.0;
        }

        painter.draw_text(
            "API Key (Ollama 可空)",
            Rect::new(x, y, inner_w, 18.0),
            label_style,
            palette.fg_secondary,
        );
        y += 20.0;
        let key_r = Rect::new(x, y, inner_w, INPUT_H);
        self.ai_api_key_rect = key_r;
        self.push_hit(HitId::InputAiApiKey, key_r);
        paint_masked_input(
            painter,
            &self.ai_api_key_input,
            key_r,
            palette,
            12.5,
            self.hovered == Some(HitId::InputAiApiKey),
        );
        y += INPUT_H + 12.0;

        // Action row
        let save_w = (estimate_label_width("保存 AI 配置", 12.2) + 28.0).max(106.0);
        let save_r = Rect::new(x, y, save_w, BTN_H);
        self.push_hit(HitId::BtnSaveAiConfig, save_r);
        LumeButton::paint_with_font(
            painter,
            save_r,
            "保存 AI 配置",
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.hovered == Some(HitId::BtnSaveAiConfig),
                ..Default::default()
            },
            palette,
            12.2,
        );

        let diag_label = if self.ai_busy {
            "正在分析…"
        } else {
            "AI 诊断桌面混乱项"
        };
        let diag_w = (estimate_label_width(diag_label, 12.2) + 30.0).max(146.0);
        let diag_r = Rect::new(save_r.right() + 10.0, y, diag_w, BTN_H);
        self.push_hit(HitId::BtnRunAiDiag, diag_r);
        LumeButton::paint_with_font(
            painter,
            diag_r,
            diag_label,
            ButtonVariant::Primary,
            true,
            ButtonState {
                hovered: !self.ai_busy && self.hovered == Some(HitId::BtnRunAiDiag),
                disabled: self.ai_busy,
                ..Default::default()
            },
            palette,
            12.2,
        );
        y += BTN_H + 14.0;

        // Dry-run suggestion preview area
        self.paint_suggestion_preview(painter, x, y, inner_w, palette);
    }

    fn paint_suggestion_preview(
        &mut self,
        painter: &mut FramePainter<'_>,
        x: f32,
        mut y: f32,
        inner_w: f32,
        palette: &ThemePalette,
    ) {
        if self.ai_busy {
            let box_r = Rect::new(x, y, inner_w, 44.0);
            painter.fill_rounded_rect(box_r, 10.0, palette.control_bg);
            painter.stroke_rounded_rect(box_r, 10.0, palette.divider, 1.0);
            painter.draw_text(
                "正在请求 AI 分析桌面元信息…",
                box_r.inset(14.0, 0.0),
                TextStyle::new(12.5)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center),
                palette.fg_secondary,
            );
            return;
        }

        if let Some(err) = self.ai_error.clone() {
            let box_r = Rect::new(x, y, inner_w, 46.0);
            painter.fill_rounded_rect(box_r, 10.0, palette.control_bg);
            painter.stroke_rounded_rect(box_r, 10.0, palette.fg_muted.with_alpha(0.45), 1.0);
            let badge_r = Rect::new(box_r.x + 12.0, box_r.y + 12.0, 44.0, 22.0);
            paint_monochrome_badge(painter, badge_r, "提示", palette, false);
            painter.draw_text(
                &err,
                Rect::new(
                    badge_r.right() + 10.0,
                    box_r.y,
                    (box_r.right() - badge_r.right() - 22.0).max(60.0),
                    box_r.h,
                ),
                TextStyle::new(12.2)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center)
                    .with_wrap(false)
                    .with_ellipsis(true),
                palette.fg_primary,
            );
            return;
        }

        if !self.suggestions.is_empty() {
            painter.draw_text(
                &format!("AI 诊断建议预览（共 {} 项，点击右侧“采纳”后生效）", self.suggestions.len()),
                Rect::new(x, y, inner_w, 20.0),
                TextStyle::new(12.0)
                    .with_weight(FontWeight::Medium)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center),
                palette.fg_secondary,
            );
            y += 26.0;

            let adopt_w = 72.0;
            let text_w = (inner_w - adopt_w - 36.0).max(120.0);
            let wrap_style = TextStyle::new(12.5)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_wrap(true)
                .with_ellipsis(false);

            let count = self.suggestions.len();
            for idx in 0..count {
                let (text, adopted) = {
                    let row = &self.suggestions[idx];
                    (
                        format!(
                            "{} → [{}]（{}）",
                            row.item.item_name, row.item.suggested_zone_name, row.item.reason
                        ),
                        row.adopted,
                    )
                };
                let th = estimate_wrapped_text_height(&text, text_w, 12.5);
                let row_h = (th + 18.0).max(46.0);
                let row_r = Rect::new(x, y, inner_w, row_h);
                painter.fill_rounded_rect(row_r, 10.0, palette.control_bg);
                painter.stroke_rounded_rect(row_r, 10.0, palette.divider, 1.0);

                painter.draw_text(
                    &text,
                    Rect::new(row_r.x + 12.0, row_r.y + 4.0, text_w, row_h - 8.0),
                    wrap_style,
                    if adopted {
                        palette.fg_muted
                    } else {
                        palette.fg_primary
                    },
                );

                let btn_r = Rect::new(
                    row_r.right() - adopt_w - 10.0,
                    row_r.center_y() - 14.0,
                    adopt_w,
                    28.0,
                );
                let hit_id = HitId::BtnAdoptSuggestion(idx);
                self.push_hit(hit_id, btn_r);
                LumeButton::paint_with_font(
                    painter,
                    btn_r,
                    if adopted { "已采纳" } else { "采纳" },
                    if adopted {
                        ButtonVariant::Ghost
                    } else {
                        ButtonVariant::Secondary
                    },
                    false,
                    ButtonState {
                        hovered: !adopted && self.hovered == Some(hit_id),
                        disabled: adopted,
                        ..Default::default()
                    },
                    palette,
                    12.0,
                );

                y += row_h + 8.0;
            }
            return;
        }

        if self.ai_analyzed {
            let box_r = Rect::new(x, y, inner_w, 44.0);
            painter.fill_rounded_rect(box_r, 10.0, palette.control_bg);
            painter.stroke_rounded_rect(box_r, 10.0, palette.divider, 1.0);
            painter.draw_text(
                "AI 认为当前分类已较为合理，暂无额外调整建议。",
                box_r.inset(14.0, 0.0),
                TextStyle::new(12.5)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center),
                palette.fg_secondary,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooldown_clamps_bounds_and_emits_update_on_enter_and_blur() {
        let mut view = AutoWatchAiView::new();
        view.last_bounds = Rect::new(0.0, 0.0, 800.0, 600.0);

        // Low out-of-range value -> clamped to 3 on Enter
        view.set_focus(Some(FocusTarget::Cooldown));
        view.cooldown_input.set_text("1");
        let (handled, actions) = view.on_key_down(VK_RETURN.0, false, false, HWND::default());
        assert!(handled);
        assert_eq!(view.cooldown_input.text, "3");
        assert_eq!(view.autowatch_cfg.cooldown_seconds, 3);
        assert!(matches!(
            actions.as_slice(),
            [AutoWatchAction::UpdateCooldownOnly(3)]
        ));

        // High out-of-range value -> clamped to 3600 on focus loss (clicking outside)
        view.set_focus(Some(FocusTarget::Cooldown));
        view.cooldown_input.set_text("99999");
        let (dirty, blur_actions) = view.on_pointer_down(10.0, 10.0, false);
        assert!(dirty);
        assert_eq!(view.cooldown_input.text, "3600");
        assert_eq!(view.autowatch_cfg.cooldown_seconds, 3600);
        assert!(matches!(
            blur_actions.as_slice(),
            [AutoWatchAction::UpdateCooldownOnly(3600)]
        ));
    }

    #[test]
    fn adopt_ai_suggestion_marks_adopted_and_blocks_duplicate_clicks() {
        let mut view = AutoWatchAiView::new();
        view.last_bounds = Rect::new(0.0, 0.0, 800.0, 600.0);
        view.apply_ai_suggestions(Ok(vec![AiZoneSuggestion {
            item_id: "item-1".to_string(),
            item_name: "invoice.pdf".to_string(),
            full_path: r"C:\Users\Demo\Desktop\invoice.pdf".to_string(),
            suggested_zone_id: "docs".to_string(),
            suggested_zone_name: "文档区".to_string(),
            reason: "PDF 财务文档".to_string(),
        }]));

        let btn_rect = Rect::new(620.0, 420.0, 72.0, 28.0);
        view.hits.push(HitBox {
            id: HitId::BtnAdoptSuggestion(0),
            rect: btn_rect,
        });

        let (handled1, actions1) = view.on_pointer_down(640.0, 434.0, false);
        assert!(handled1);
        assert_eq!(actions1.len(), 1);
        match &actions1[0] {
            AutoWatchAction::AdoptAiSuggestion {
                full_path,
                suggested_zone_id,
                item_name,
                zone_name,
            } => {
                assert_eq!(full_path, r"C:\Users\Demo\Desktop\invoice.pdf");
                assert_eq!(suggested_zone_id, "docs");
                assert_eq!(item_name, "invoice.pdf");
                assert_eq!(zone_name, "文档区");
            }
            other => panic!("unexpected action: {other:?}"),
        }
        assert!(view.suggestions[0].adopted);

        // Second click on the same adopt button must be ignored (no duplicate action)
        let (_handled2, actions2) = view.on_pointer_down(640.0, 434.0, false);
        assert!(actions2.is_empty());
    }
}
