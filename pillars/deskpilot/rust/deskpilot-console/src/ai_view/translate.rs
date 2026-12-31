//! Tab 8 (`ConsoleTab::AiTranslate`) DeepSeek real-time streaming translator view.
//!
//! 1:1 Monochrome Obsidian parity with `MainWindow.Translate.cs` & `MainWindow.Translate.Actions.cs`:
//! - Top toolbar: 24-language source/target dropdowns + `⇄` swap, 6-scene dropdown,
//!   `[标准 | 高级]` model tier pill, screenshot-translate CTA (with hotkey conflict indicator),
//!   DeepSeek settings modal trigger, and `历史(N)` drawer toggle.
//! - Collapsible alert/error banner (missing API key, hotkey conflict, runtime error).
//! - Split workspace (`1* | 1px divider | 1*`) + optional `250px` right history drawer (max 30).
//! - 650ms auto-translate input debounce + real-time SSE streaming status & back-translation.
//! - DPAPI-backed settings overlay modal with masked (`•`) API key and blocked `Ctrl+C`/`Ctrl+X`.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};

use crate::ai_store::{
    AiConfigSnapshot, DEFAULT_AI_BASE_URL, SCREENSHOT_HOTKEY_PRESETS, SOURCE_LANGUAGES,
    TARGET_LANGUAGES, TRANSLATE_SCENES, TranslateConfigSnapshot, TranslateResult, language_label,
    load_ai_config, load_translate_config, requires_api_key, scene_label,
};
use crate::config_store::ConfigStore;
use crate::ime_input::{TextInputState, clamp_char_boundary, read_clipboard_text};
use crate::layout::Rect;
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::shell::ShellCursor;
use crate::theme::{Color, ThemeMode, ThemePalette};
use crate::widgets::{
    ButtonState, ButtonVariant, CardLevel, DropdownEvent, DropdownState, LumeButton, LumeCard,
    LumeSwitch, ScrollView, ToastKind,
};

use super::{
    AiTranslateAction, MAX_TRANSLATE_HISTORY, TranslateHistoryItem, estimate_label_width,
    estimate_wrapped_text_height, format_local_hms, paint_masked_input, paint_monochrome_badge,
};

const DEBOUNCE_DELAY_SECS: f32 = 0.65;
const COPIED_FLASH_DURATION_SECS: f32 = 1.5;
const HISTORY_DRAWER_WIDTH: f32 = 250.0;
const TOOLBAR_HEIGHT: f32 = 52.0;
const BANNER_HEIGHT: f32 = 40.0;
const PANE_FOOTER_HEIGHT: f32 = 44.0;
const VK_C: u16 = 0x43;
const VK_V: u16 = 0x56;
const VK_X: u16 = 0x58;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusTarget {
    Source,
    ModalBaseUrl,
    ModalApiKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamPhase {
    Idle,
    Connecting,
    Reasoning,
    Streaming,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitId {
    SwapLang,
    TierStandard,
    TierAdvanced,
    ScreenshotCta,
    OpenSettings,
    ToggleHistory,
    BannerCta,
    SourceArea,
    PasteTranslate,
    ClearSource,
    TranslateOrStop,
    BackTranslate,
    Retranslate,
    CopyResult,
    HistoryClear,
    HistoryItem(usize),
    ModalCard,
    ModalBaseUrl,
    ModalApiKey,
    ModalSwitchHotkey,
    ModalSwitchAuto,
    ModalSwitchOverlay,
    ModalTestConn,
    ModalCancel,
    ModalSave,
}

#[derive(Debug, Clone, Copy)]
struct HitBox {
    id: HitId,
    rect: Rect,
}

/// DeepSeek AI translation workspace (`ConsoleTab::AiTranslate`).
pub struct AiTranslateView {
    // Config snapshots
    ai_cfg: AiConfigSnapshot,
    translate_cfg: TranslateConfigSnapshot,

    // Toolbar dropdowns
    source_dropdown: DropdownState,
    target_dropdown: DropdownState,
    scene_dropdown: DropdownState,

    // Hotkey & runtime status
    hotkey_registered: bool,
    hotkey_error: Option<String>,
    runtime_error: Option<String>,

    // Split workspace state
    source_input: TextInputState,
    source_scroll: ScrollView,
    result_text: String,
    result_scroll: ScrollView,
    last_effective_target: String,
    translating: bool,
    stream_phase: StreamPhase,
    stream_model: String,
    status_line: String,
    copied_flash_secs: f32,

    // Auto-translate debounce
    debounce_remaining_secs: Option<f32>,
    pending_debounced_action: Option<AiTranslateAction>,

    // History drawer
    history_open: bool,
    history: Vec<TranslateHistoryItem>,
    history_scroll: ScrollView,

    // Settings modal
    modal_open: bool,
    modal_base_url: TextInputState,
    modal_api_key: TextInputState,
    modal_switch_hotkey: LumeSwitch,
    modal_hotkey_dropdown: DropdownState,
    modal_switch_auto: LumeSwitch,
    modal_switch_overlay: LumeSwitch,
    modal_testing: bool,
    modal_test_status: Option<(bool, String)>,

    // Focus, hit testing & layout rects
    focused: Option<FocusTarget>,
    hovered: Option<HitId>,
    hits: Vec<HitBox>,
    modal_hits: Vec<HitBox>,
    last_bounds: Rect,
    source_text_rect: Rect,
    result_text_rect: Rect,
    history_list_rect: Rect,
    modal_base_url_rect: Rect,
    modal_api_key_rect: Rect,
}

impl Default for AiTranslateView {
    fn default() -> Self {
        Self::new()
    }
}

impl AiTranslateView {
    pub fn new() -> Self {
        let src_opts = SOURCE_LANGUAGES
            .iter()
            .map(|(_, label)| (*label).to_string())
            .collect();
        let dst_opts = TARGET_LANGUAGES
            .iter()
            .map(|(_, label)| (*label).to_string())
            .collect();
        let scene_opts = TRANSLATE_SCENES
            .iter()
            .map(|(_, label)| (*label).to_string())
            .collect();
        let hotkey_opts = SCREENSHOT_HOTKEY_PRESETS
            .iter()
            .map(|s| (*s).to_string())
            .collect();

        Self {
            ai_cfg: AiConfigSnapshot::default(),
            translate_cfg: TranslateConfigSnapshot::default(),
            source_dropdown: DropdownState::new(src_opts, 0),
            target_dropdown: DropdownState::new(dst_opts, 0),
            scene_dropdown: DropdownState::new(scene_opts, 0),
            hotkey_registered: true,
            hotkey_error: None,
            runtime_error: None,
            source_input: TextInputState::new(
                "输入或粘贴需要翻译的文本（Enter 换行，Ctrl+Enter 立即翻译）…",
            ),
            source_scroll: ScrollView::new(),
            result_text: String::new(),
            result_scroll: ScrollView::new(),
            last_effective_target: "zh".to_string(),
            translating: false,
            stream_phase: StreamPhase::Idle,
            stream_model: String::new(),
            status_line: String::new(),
            copied_flash_secs: 0.0,
            debounce_remaining_secs: None,
            pending_debounced_action: None,
            history_open: false,
            history: Vec::new(),
            history_scroll: ScrollView::new(),
            modal_open: false,
            modal_base_url: TextInputState::with_text(
                DEFAULT_AI_BASE_URL,
                "https://api.deepseek.com/v1",
            ),
            modal_api_key: TextInputState::new("输入 DeepSeek API Key (sk-...)"),
            modal_switch_hotkey: LumeSwitch::new(true),
            modal_hotkey_dropdown: DropdownState::new(hotkey_opts, 0),
            modal_switch_auto: LumeSwitch::new(true),
            modal_switch_overlay: LumeSwitch::new(true),
            modal_testing: false,
            modal_test_status: None,
            focused: None,
            hovered: None,
            hits: Vec::new(),
            modal_hits: Vec::new(),
            last_bounds: Rect::ZERO,
            source_text_rect: Rect::ZERO,
            result_text_rect: Rect::ZERO,
            history_list_rect: Rect::ZERO,
            modal_base_url_rect: Rect::ZERO,
            modal_api_key_rect: Rect::ZERO,
        }
    }

    pub fn sync_from_config(&mut self, store: &ConfigStore) {
        self.ai_cfg = load_ai_config(store);
        self.translate_cfg = load_translate_config(store);
        self.sync_dropdowns_from_cfg();
    }

    fn sync_dropdowns_from_cfg(&mut self) {
        self.source_dropdown.selected =
            find_code_index(SOURCE_LANGUAGES, &self.translate_cfg.source_lang).unwrap_or(0);
        self.target_dropdown.selected =
            find_code_index(TARGET_LANGUAGES, &self.translate_cfg.target_lang).unwrap_or(0);
        self.scene_dropdown.selected =
            find_code_index(TRANSLATE_SCENES, &self.translate_cfg.scene).unwrap_or(0);
        self.modal_hotkey_dropdown.selected =
            find_hotkey_index(&self.translate_cfg.screenshot_hotkey).unwrap_or(0);
    }

    pub fn set_hotkey_status(
        &mut self,
        registered: bool,
        error: Option<String>,
        hotkey: Option<String>,
    ) {
        self.hotkey_registered = registered;
        self.hotkey_error = error.filter(|s| !s.trim().is_empty());
        if let Some(hk) = hotkey {
            let trimmed = hk.trim();
            if !trimmed.is_empty() {
                self.translate_cfg.screenshot_hotkey = trimmed.to_string();
                self.modal_hotkey_dropdown.selected = find_hotkey_index(trimmed).unwrap_or(0);
            }
        }
    }

    /// Loads clipboard or external text into the source editor and immediately emits `StartTranslate`.
    pub fn set_source_and_trigger(&mut self, text: String) -> Option<AiTranslateAction> {
        let normalized = normalize_newlines(&text);
        set_multiline_text(&mut self.source_input, &normalized);
        self.source_scroll.jump_to(0.0);
        self.debounce_remaining_secs = None;
        self.pending_debounced_action = None;
        self.runtime_error = None;
        if self.source_input.text.trim().is_empty() {
            return None;
        }
        Some(self.make_start_translate_action())
    }

    pub fn on_stream_started(&mut self, model: String) {
        self.translating = true;
        self.stream_phase = StreamPhase::Connecting;
        self.stream_model = model;
        self.result_text.clear();
        self.result_scroll.jump_to(0.0);
        self.runtime_error = None;
        self.status_line = "正在连接…".to_string();
    }

    pub fn on_stream_reasoning(&mut self) {
        if !self.translating {
            return;
        }
        self.stream_phase = StreamPhase::Reasoning;
        self.status_line = "DeepSeek 深度推理中…".to_string();
    }

    pub fn on_stream_delta(&mut self, delta: &str) {
        if !self.translating || delta.is_empty() {
            return;
        }
        self.stream_phase = StreamPhase::Streaming;
        self.result_text.push_str(delta);
        self.status_line = "正在生成译文…".to_string();
    }

    pub fn on_stream_finished(&mut self, res: Result<TranslateResult, String>) {
        self.translating = false;
        match res {
            Ok(done) => {
                self.stream_phase = StreamPhase::Done;
                if !done.text.is_empty() {
                    self.result_text = done.text.clone();
                }
                self.last_effective_target = done.effective_target.clone();
                self.runtime_error = None;
                let s_label = scene_label(&self.translate_cfg.scene);
                let t_label = language_label(&done.effective_target);
                let model = if done.model.trim().is_empty() {
                    self.stream_model.as_str()
                } else {
                    done.model.as_str()
                };
                self.status_line = format!(
                    "✓ {} · {} · → {} · {:.1}s",
                    model, s_label, t_label, done.elapsed_secs
                );
                let src_trimmed = self.source_input.text.trim();
                let res_trimmed = self.result_text.trim();
                if !src_trimmed.is_empty() && !res_trimmed.is_empty() {
                    let mode_icon = if self
                        .translate_cfg
                        .model_tier
                        .eq_ignore_ascii_case("advanced")
                    {
                        "✦".to_string()
                    } else {
                        "译".to_string()
                    };
                    self.push_history(TranslateHistoryItem {
                        mode_icon,
                        time_hms: format_local_hms(),
                        target_label: t_label.to_string(),
                        source: self.source_input.text.clone(),
                        result: self.result_text.clone(),
                    });
                }
            }
            Err(err) => {
                self.stream_phase = StreamPhase::Idle;
                let msg = err.trim().to_string();
                if msg.contains("取消") {
                    self.status_line = "已停止翻译".to_string();
                } else {
                    self.runtime_error = Some(msg.clone());
                    self.status_line = "翻译未完成".to_string();
                }
            }
        }
    }

    pub fn on_test_connection_finished(&mut self, res: Result<String, String>) {
        self.modal_testing = false;
        match res {
            Ok(msg) => self.modal_test_status = Some((true, msg)),
            Err(err) => self.modal_test_status = Some((false, err)),
        }
    }

    pub fn take_debounced_action(&mut self) -> Option<AiTranslateAction> {
        self.pending_debounced_action.take()
    }

    pub fn has_open_overlay(&self) -> bool {
        self.modal_open
            || self.source_dropdown.open
            || self.target_dropdown.open
            || self.scene_dropdown.open
            || self.modal_hotkey_dropdown.open
    }

    pub fn is_dragging(&self) -> bool {
        self.source_scroll.dragging_thumb
            || self.result_scroll.dragging_thumb
            || self.history_scroll.dragging_thumb
            || self.active_text_input().is_some_and(|i| i.dragging_select)
    }

    pub fn source_text(&self) -> &str {
        &self.source_input.text
    }

    pub fn is_translating(&self) -> bool {
        self.translating
    }

    pub fn has_active_animations(&self) -> bool {
        self.debounce_remaining_secs.is_some()
            || self.copied_flash_secs > 0.0
            || self.source_scroll.scroll_y != self.source_scroll.target_y
            || self.result_scroll.scroll_y != self.result_scroll.target_y
            || self.history_scroll.scroll_y != self.history_scroll.target_y
            || switch_animating(&self.modal_switch_hotkey)
            || switch_animating(&self.modal_switch_auto)
            || switch_animating(&self.modal_switch_overlay)
    }

    pub fn step_animations(&mut self, dt: f32) -> bool {
        let dt = dt.max(0.0);
        let mut active = false;
        if self.source_scroll.step_animation(dt) {
            active = true;
        }
        if self.result_scroll.step_animation(dt) {
            active = true;
        }
        if self.history_scroll.step_animation(dt) {
            active = true;
        }
        if self.modal_switch_hotkey.step(dt) {
            active = true;
        }
        if self.modal_switch_auto.step(dt) {
            active = true;
        }
        if self.modal_switch_overlay.step(dt) {
            active = true;
        }
        if self.copied_flash_secs > 0.0 {
            self.copied_flash_secs = (self.copied_flash_secs - dt).max(0.0);
            active = true;
        }
        if let Some(rem) = self.debounce_remaining_secs {
            let next = rem - dt;
            if next <= 0.0 {
                self.debounce_remaining_secs = None;
                if !self.source_input.text.trim().is_empty() {
                    self.pending_debounced_action = Some(self.make_start_translate_action());
                }
            } else {
                self.debounce_remaining_secs = Some(next);
            }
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
            FocusTarget::Source => Some(&self.source_input),
            FocusTarget::ModalBaseUrl if self.modal_open => Some(&self.modal_base_url),
            FocusTarget::ModalApiKey if self.modal_open => Some(&self.modal_api_key),
            _ => None,
        }
    }

    pub fn active_text_input_mut(&mut self) -> Option<&mut TextInputState> {
        match self.focused? {
            FocusTarget::Source => Some(&mut self.source_input),
            FocusTarget::ModalBaseUrl if self.modal_open => Some(&mut self.modal_base_url),
            FocusTarget::ModalApiKey if self.modal_open => Some(&mut self.modal_api_key),
            _ => None,
        }
    }

    pub fn active_text_input_rect(&self) -> Option<Rect> {
        match self.focused? {
            FocusTarget::Source => Some(self.source_text_rect),
            FocusTarget::ModalBaseUrl if self.modal_open => Some(self.modal_base_url_rect),
            FocusTarget::ModalApiKey if self.modal_open => Some(self.modal_api_key_rect),
            _ => None,
        }
    }

    pub fn clear_focus(&mut self) {
        self.focused = None;
        self.source_input.focused = false;
        self.modal_base_url.focused = false;
        self.modal_api_key.focused = false;
    }

    fn set_focus(&mut self, target: Option<FocusTarget>) {
        self.clear_focus();
        self.focused = target;
        match target {
            Some(FocusTarget::Source) => {
                self.source_input.focused = true;
                self.source_input.caret_blink_sec = 0.0;
            }
            Some(FocusTarget::ModalBaseUrl) => {
                self.modal_base_url.focused = true;
                self.modal_base_url.caret_blink_sec = 0.0;
            }
            Some(FocusTarget::ModalApiKey) => {
                self.modal_api_key.focused = true;
                self.modal_api_key.caret_blink_sec = 0.0;
            }
            None => {}
        }
    }

    // -----------------------------------------------------------------------
    // Business Logic Helpers
    // -----------------------------------------------------------------------

    fn make_start_translate_action(&self) -> AiTranslateAction {
        AiTranslateAction::StartTranslate {
            text: self.source_input.text.clone(),
            ai: self.ai_cfg.clone(),
            translate: self.translate_cfg.clone(),
        }
    }

    fn make_save_action(&self, retranslate: bool) -> AiTranslateAction {
        AiTranslateAction::SaveConfigAndMaybeRetranslate {
            ai: self.ai_cfg.clone(),
            translate: self.translate_cfg.clone(),
            retranslate: retranslate && !self.source_input.text.trim().is_empty(),
        }
    }

    fn schedule_debounce_if_enabled(&mut self) {
        self.pending_debounced_action = None;
        if self.translate_cfg.auto_translate_on_input && !self.source_input.text.trim().is_empty() {
            self.debounce_remaining_secs = Some(DEBOUNCE_DELAY_SECS);
        } else {
            self.debounce_remaining_secs = None;
        }
    }

    pub fn swap_languages(&mut self) -> AiTranslateAction {
        let prev_src = self.translate_cfg.source_lang.trim().to_ascii_lowercase();
        let prev_dst = self.translate_cfg.target_lang.trim().to_ascii_lowercase();

        if prev_src.is_empty() || prev_src == "auto" {
            self.translate_cfg.source_lang = "auto".to_string();
            self.translate_cfg.target_lang = if prev_dst == "zh" {
                "en".to_string()
            } else {
                "zh".to_string()
            };
        } else {
            let next_src = if prev_dst.is_empty() || prev_dst == "auto" {
                "auto".to_string()
            } else {
                prev_dst
            };
            self.translate_cfg.source_lang = next_src;
            self.translate_cfg.target_lang = prev_src;
        }
        self.sync_dropdowns_from_cfg();

        if !self.result_text.trim().is_empty() {
            let moved = self.result_text.clone();
            set_multiline_text(&mut self.source_input, &moved);
            self.result_text.clear();
            self.source_scroll.jump_to(0.0);
            self.result_scroll.jump_to(0.0);
            self.status_line.clear();
        }
        self.debounce_remaining_secs = None;
        self.pending_debounced_action = None;
        self.make_save_action(true)
    }

    fn back_translate(&mut self) -> Option<AiTranslateAction> {
        if self.result_text.trim().is_empty() {
            return None;
        }
        let cur_target = if !self.last_effective_target.trim().is_empty() {
            self.last_effective_target.trim().to_ascii_lowercase()
        } else {
            self.translate_cfg.target_lang.trim().to_ascii_lowercase()
        };
        self.translate_cfg.source_lang = "auto".to_string();
        self.translate_cfg.target_lang = if cur_target == "en" {
            "zh".to_string()
        } else {
            "en".to_string()
        };
        self.sync_dropdowns_from_cfg();

        let moved = self.result_text.clone();
        set_multiline_text(&mut self.source_input, &moved);
        self.result_text.clear();
        self.source_scroll.jump_to(0.0);
        self.result_scroll.jump_to(0.0);
        self.debounce_remaining_secs = None;
        self.pending_debounced_action = None;
        Some(self.make_save_action(true))
    }

    pub fn push_history(&mut self, item: TranslateHistoryItem) {
        self.history.insert(0, item);
        if self.history.len() > MAX_TRANSLATE_HISTORY {
            self.history.truncate(MAX_TRANSLATE_HISTORY);
        }
    }

    pub fn load_history_item(&mut self, idx: usize) -> bool {
        let Some(item) = self.history.get(idx).cloned() else {
            return false;
        };
        set_multiline_text(&mut self.source_input, &item.source);
        self.result_text = item.result;
        self.source_scroll.jump_to(0.0);
        self.result_scroll.jump_to(0.0);
        self.debounce_remaining_secs = None;
        self.pending_debounced_action = None;
        self.runtime_error = None;
        self.status_line = format!("历史 · {} · → {}", item.time_hms, item.target_label);
        true
    }

    fn open_settings_modal(&mut self) {
        self.close_toolbar_dropdowns();
        self.modal_open = true;
        self.modal_base_url.set_text(if self.ai_cfg.base_url.trim().is_empty() {
            DEFAULT_AI_BASE_URL
        } else {
            self.ai_cfg.base_url.as_str()
        });
        self.modal_api_key.set_text(&self.ai_cfg.api_key_plain);
        self.modal_switch_hotkey
            .set_checked_immediate(self.translate_cfg.global_hotkey_enabled);
        self.modal_hotkey_dropdown.selected =
            find_hotkey_index(&self.translate_cfg.screenshot_hotkey).unwrap_or(0);
        self.modal_hotkey_dropdown.close();
        self.modal_switch_auto
            .set_checked_immediate(self.translate_cfg.auto_translate_on_input);
        self.modal_switch_overlay
            .set_checked_immediate(self.translate_cfg.default_overlay_mode);
        self.modal_testing = false;
        self.modal_test_status = None;
        self.set_focus(Some(FocusTarget::ModalApiKey));
    }

    fn close_settings_modal(&mut self) {
        self.modal_open = false;
        self.modal_hotkey_dropdown.close();
        self.clear_focus();
    }

    fn build_modal_snapshots(&self) -> (AiConfigSnapshot, TranslateConfigSnapshot) {
        let mut ai = self.ai_cfg.clone();
        let url = self.modal_base_url.text.trim();
        ai.base_url = if url.is_empty() {
            DEFAULT_AI_BASE_URL.to_string()
        } else {
            url.to_string()
        };
        ai.api_key_plain = self.modal_api_key.text.trim().to_string();
        if !ai.api_key_plain.is_empty() {
            ai.enabled = true;
        }

        let mut tr = self.translate_cfg.clone();
        tr.global_hotkey_enabled = self.modal_switch_hotkey.checked;
        if let Some(&hk) = SCREENSHOT_HOTKEY_PRESETS.get(self.modal_hotkey_dropdown.selected) {
            tr.screenshot_hotkey = hk.to_string();
        }
        tr.auto_translate_on_input = self.modal_switch_auto.checked;
        tr.default_overlay_mode = self.modal_switch_overlay.checked;
        (ai, tr)
    }

    fn close_toolbar_dropdowns(&mut self) {
        self.source_dropdown.close();
        self.target_dropdown.close();
        self.scene_dropdown.close();
    }

    fn banner_info(&self) -> Option<(String, &'static str)> {
        if requires_api_key(&self.ai_cfg.base_url) && self.ai_cfg.api_key_plain.trim().is_empty() {
            return Some((
                "尚未配置 DeepSeek API Key，请先配置密钥后使用实时翻译与截屏翻译。".to_string(),
                "配置密钥",
            ));
        }
        if let Some(err) = &self.hotkey_error {
            return Some((format!("全局截屏快捷键不可用：{err}"), "更换快捷键"));
        }
        if let Some(err) = &self.runtime_error {
            return Some((err.clone(), "检查配置"));
        }
        None
    }

    // -----------------------------------------------------------------------
    // Input Routing (Pointer, Wheel, Keyboard, IME)
    // -----------------------------------------------------------------------

    pub fn cursor_at(&self, px: f32, py: f32) -> ShellCursor {
        if self.modal_open {
            if self.modal_hotkey_dropdown.open
                && self
                    .modal_hotkey_dropdown
                    .popup_rect(self.last_bounds)
                    .contains(px, py)
            {
                return ShellCursor::Hand;
            }
            if self.modal_base_url_rect.contains(px, py) || self.modal_api_key_rect.contains(px, py)
            {
                return ShellCursor::IBeam;
            }
            if self.modal_hotkey_dropdown.trigger_rect.contains(px, py) {
                return ShellCursor::Hand;
            }
            if let Some(hit) = self.modal_hits.iter().rev().find(|h| h.rect.contains(px, py)) {
                return match hit.id {
                    HitId::ModalBaseUrl | HitId::ModalApiKey => ShellCursor::IBeam,
                    HitId::ModalCard => ShellCursor::Arrow,
                    _ => ShellCursor::Hand,
                };
            }
            return ShellCursor::Arrow;
        }

        if self.source_dropdown.open
            || self.target_dropdown.open
            || self.scene_dropdown.open
        {
            return ShellCursor::Hand;
        }

        if self.source_dropdown.trigger_rect.contains(px, py)
            || self.target_dropdown.trigger_rect.contains(px, py)
            || self.scene_dropdown.trigger_rect.contains(px, py)
        {
            return ShellCursor::Hand;
        }

        if self.source_text_rect.contains(px, py) {
            return ShellCursor::IBeam;
        }

        if let Some(hit) = self.hits.iter().rev().find(|h| h.rect.contains(px, py)) {
            return match hit.id {
                HitId::SourceArea => ShellCursor::IBeam,
                _ => ShellCursor::Hand,
            };
        }
        ShellCursor::Arrow
    }

    pub fn on_pointer_move(&mut self, px: f32, py: f32) -> bool {
        let mut dirty = false;
        if self.modal_open {
            if self
                .modal_hotkey_dropdown
                .on_pointer_move(self.last_bounds, px, py)
            {
                dirty = true;
            }
            let next = self
                .modal_hits
                .iter()
                .rev()
                .find(|h| h.rect.contains(px, py))
                .map(|h| h.id);
            if next != self.hovered {
                self.hovered = next;
                dirty = true;
            }
            return dirty;
        }

        if self.source_scroll.on_pointer_move(self.source_text_rect, px, py) {
            dirty = true;
        }
        if self.result_scroll.on_pointer_move(self.result_text_rect, px, py) {
            dirty = true;
        }
        if self.history_open
            && self
                .history_scroll
                .on_pointer_move(self.history_list_rect, px, py)
        {
            dirty = true;
        }
        if self.source_dropdown.on_pointer_move(self.last_bounds, px, py) {
            dirty = true;
        }
        if self.target_dropdown.on_pointer_move(self.last_bounds, px, py) {
            dirty = true;
        }
        if self.scene_dropdown.on_pointer_move(self.last_bounds, px, py) {
            dirty = true;
        }

        let next = self
            .hits
            .iter()
            .rev()
            .find(|h| h.rect.contains(px, py))
            .map(|h| h.id);
        if next != self.hovered {
            self.hovered = next;
            dirty = true;
        }
        dirty
    }

    pub fn on_pointer_down(&mut self, px: f32, py: f32, shift: bool) -> (bool, Vec<AiTranslateAction>) {
        let mut actions = Vec::new();
        if self.modal_open {
            return self.on_modal_pointer_down(px, py, shift);
        }

        // Open toolbar dropdowns capture clicks first
        if self.source_dropdown.open {
            let ev = self.source_dropdown.on_pointer_down(self.last_bounds, px, py);
            if let DropdownEvent::Selected(idx) = ev {
                if let Some(&(code, _)) = SOURCE_LANGUAGES.get(idx) {
                    self.translate_cfg.source_lang = code.to_string();
                    actions.push(self.make_save_action(true));
                }
            }
            return (true, actions);
        }
        if self.target_dropdown.open {
            let ev = self.target_dropdown.on_pointer_down(self.last_bounds, px, py);
            if let DropdownEvent::Selected(idx) = ev {
                if let Some(&(code, _)) = TARGET_LANGUAGES.get(idx) {
                    self.translate_cfg.target_lang = code.to_string();
                    actions.push(self.make_save_action(true));
                }
            }
            return (true, actions);
        }
        if self.scene_dropdown.open {
            let ev = self.scene_dropdown.on_pointer_down(self.last_bounds, px, py);
            if let DropdownEvent::Selected(idx) = ev {
                if let Some(&(code, _)) = TRANSLATE_SCENES.get(idx) {
                    self.translate_cfg.scene = code.to_string();
                    actions.push(self.make_save_action(true));
                }
            }
            return (true, actions);
        }

        // Dropdown triggers
        if self.source_dropdown.on_pointer_down(self.last_bounds, px, py) != DropdownEvent::None {
            self.target_dropdown.close();
            self.scene_dropdown.close();
            self.clear_focus();
            return (true, actions);
        }
        if self.target_dropdown.on_pointer_down(self.last_bounds, px, py) != DropdownEvent::None {
            self.source_dropdown.close();
            self.scene_dropdown.close();
            self.clear_focus();
            return (true, actions);
        }
        if self.scene_dropdown.on_pointer_down(self.last_bounds, px, py) != DropdownEvent::None {
            self.source_dropdown.close();
            self.target_dropdown.close();
            self.clear_focus();
            return (true, actions);
        }

        // Scrollbars
        if self.source_scroll.on_pointer_down(self.source_text_rect, px, py)
            || self.result_scroll.on_pointer_down(self.result_text_rect, px, py)
            || (self.history_open
                && self
                    .history_scroll
                    .on_pointer_down(self.history_list_rect, px, py))
        {
            return (true, actions);
        }

        let hit = self
            .hits
            .iter()
            .rev()
            .find(|h| h.rect.contains(px, py))
            .map(|h| h.id);

        match hit {
            Some(HitId::SourceArea) => {
                self.set_focus(Some(FocusTarget::Source));
                let end = self.source_input.text.len();
                self.source_input.cursor_byte = end;
                if !shift {
                    self.source_input.anchor_byte = end;
                }
                return (true, actions);
            }
            Some(HitId::SwapLang) => {
                self.clear_focus();
                actions.push(self.swap_languages());
                return (true, actions);
            }
            Some(HitId::TierStandard) => {
                self.clear_focus();
                if self.translate_cfg.model_tier != "standard" {
                    self.translate_cfg.model_tier = "standard".to_string();
                    actions.push(self.make_save_action(true));
                }
                return (true, actions);
            }
            Some(HitId::TierAdvanced) => {
                self.clear_focus();
                if self.translate_cfg.model_tier != "advanced" {
                    self.translate_cfg.model_tier = "advanced".to_string();
                    actions.push(self.make_save_action(true));
                }
                return (true, actions);
            }
            Some(HitId::ScreenshotCta) => {
                self.clear_focus();
                actions.push(AiTranslateAction::TriggerScreenshotTranslate);
                return (true, actions);
            }
            Some(HitId::OpenSettings) | Some(HitId::BannerCta) => {
                self.open_settings_modal();
                return (true, actions);
            }
            Some(HitId::ToggleHistory) => {
                self.history_open = !self.history_open;
                return (true, actions);
            }
            Some(HitId::PasteTranslate) => {
                self.set_focus(Some(FocusTarget::Source));
                actions.push(AiTranslateAction::ReadClipboardAndTranslate);
                return (true, actions);
            }
            Some(HitId::ClearSource) => {
                self.source_input.clear();
                self.result_text.clear();
                self.runtime_error = None;
                self.status_line.clear();
                self.debounce_remaining_secs = None;
                self.pending_debounced_action = None;
                self.source_scroll.jump_to(0.0);
                self.result_scroll.jump_to(0.0);
                return (true, actions);
            }
            Some(HitId::TranslateOrStop) => {
                self.debounce_remaining_secs = None;
                self.pending_debounced_action = None;
                if self.translating {
                    actions.push(AiTranslateAction::StopTranslate);
                } else if self.source_input.text.trim().is_empty() {
                    actions.push(AiTranslateAction::Toast {
                        msg: "请先输入或粘贴需要翻译的文本".to_string(),
                        kind: ToastKind::Warning,
                    });
                } else {
                    actions.push(self.make_start_translate_action());
                }
                return (true, actions);
            }
            Some(HitId::BackTranslate) => {
                if let Some(act) = self.back_translate() {
                    actions.push(act);
                }
                return (true, actions);
            }
            Some(HitId::Retranslate) => {
                if !self.source_input.text.trim().is_empty() {
                    self.debounce_remaining_secs = None;
                    actions.push(self.make_start_translate_action());
                }
                return (true, actions);
            }
            Some(HitId::CopyResult) => {
                if !self.result_text.trim().is_empty() {
                    self.copied_flash_secs = COPIED_FLASH_DURATION_SECS;
                    actions.push(AiTranslateAction::CopyText(self.result_text.clone()));
                }
                return (true, actions);
            }
            Some(HitId::HistoryClear) => {
                self.history.clear();
                self.history_scroll.jump_to(0.0);
                return (true, actions);
            }
            Some(HitId::HistoryItem(idx)) => {
                self.load_history_item(idx);
                return (true, actions);
            }
            _ => {
                let was_focused = self.focused.is_some();
                self.clear_focus();
                return (was_focused, actions);
            }
        }
    }

    fn on_modal_pointer_down(
        &mut self,
        px: f32,
        py: f32,
        shift: bool,
    ) -> (bool, Vec<AiTranslateAction>) {
        let mut actions = Vec::new();
        if self.modal_hotkey_dropdown.open {
            let _ = self
                .modal_hotkey_dropdown
                .on_pointer_down(self.last_bounds, px, py);
            return (true, actions);
        }
        if self
            .modal_hotkey_dropdown
            .on_pointer_down(self.last_bounds, px, py)
            != DropdownEvent::None
        {
            self.clear_focus();
            return (true, actions);
        }

        let hit = self
            .modal_hits
            .iter()
            .rev()
            .find(|h| h.rect.contains(px, py))
            .map(|h| h.id);

        match hit {
            Some(HitId::ModalBaseUrl) => {
                self.set_focus(Some(FocusTarget::ModalBaseUrl));
                self.modal_base_url
                    .on_pointer_down(None, self.modal_base_url_rect, 12.5, px, py, shift);
            }
            Some(HitId::ModalApiKey) => {
                self.set_focus(Some(FocusTarget::ModalApiKey));
                let len = self.modal_api_key.text.len();
                self.modal_api_key.cursor_byte = len;
                if !shift {
                    self.modal_api_key.anchor_byte = len;
                }
            }
            Some(HitId::ModalSwitchHotkey) => {
                self.modal_switch_hotkey.toggle();
            }
            Some(HitId::ModalSwitchAuto) => {
                self.modal_switch_auto.toggle();
            }
            Some(HitId::ModalSwitchOverlay) => {
                self.modal_switch_overlay.toggle();
            }
            Some(HitId::ModalTestConn) => {
                if !self.modal_testing {
                    let (ai, _) = self.build_modal_snapshots();
                    self.modal_testing = true;
                    self.modal_test_status = Some((true, "正在连接 DeepSeek 测试接口…".to_string()));
                    actions.push(AiTranslateAction::TestDeepSeekConnection(ai));
                }
            }
            Some(HitId::ModalCancel) => {
                self.close_settings_modal();
            }
            Some(HitId::ModalSave) => {
                let (ai, tr) = self.build_modal_snapshots();
                self.ai_cfg = ai.clone();
                self.translate_cfg = tr.clone();
                self.sync_dropdowns_from_cfg();
                self.runtime_error = None;
                self.close_settings_modal();
                actions.push(AiTranslateAction::SaveTranslateSettingsModal { ai, translate: tr });
            }
            Some(HitId::ModalCard) => {
                self.clear_focus();
            }
            None => {
                self.close_settings_modal();
            }
            _ => {}
        }
        (true, actions)
    }

    pub fn on_pointer_up(&mut self) -> bool {
        let mut dirty = false;
        if self.source_scroll.dragging_thumb {
            self.source_scroll.on_pointer_up();
            dirty = true;
        }
        if self.result_scroll.dragging_thumb {
            self.result_scroll.on_pointer_up();
            dirty = true;
        }
        if self.history_scroll.dragging_thumb {
            self.history_scroll.on_pointer_up();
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
        for sv in [
            &mut self.source_scroll,
            &mut self.result_scroll,
            &mut self.history_scroll,
        ] {
            if sv.scrollbar_hovered && !sv.dragging_thumb {
                sv.scrollbar_hovered = false;
                dirty = true;
            }
        }
        dirty
    }

    pub fn on_wheel(&mut self, delta_lines: f32, px: f32, py: f32) -> bool {
        if self.modal_open {
            return false;
        }
        if self.history_open && self.history_list_rect.contains(px, py) {
            self.history_scroll.on_wheel(delta_lines);
            return true;
        }
        if self.result_text_rect.contains(px, py) {
            self.result_scroll.on_wheel(delta_lines);
            return true;
        }
        if self.source_text_rect.contains(px, py) {
            self.source_scroll.on_wheel(delta_lines);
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
    ) -> (bool, Vec<AiTranslateAction>) {
        let mut actions = Vec::new();
        if self.modal_open {
            if self.modal_hotkey_dropdown.open {
                let _ = self.modal_hotkey_dropdown.on_key_down(vk);
                return (true, actions);
            }
            if vk == VK_ESCAPE.0 {
                self.close_settings_modal();
                return (true, actions);
            }
            // Security: strictly block Ctrl+C / Ctrl+X on the masked API Key field.
            if self.focused == Some(FocusTarget::ModalApiKey) && ctrl && (vk == VK_C || vk == VK_X)
            {
                return (true, actions);
            }
            if let Some(inp) = self.active_text_input_mut() {
                if inp.handle_key_down(vk, ctrl, shift, hwnd) {
                    return (true, actions);
                }
            }
            return (true, actions);
        }

        if self.source_dropdown.open {
            if let DropdownEvent::Selected(idx) = self.source_dropdown.on_key_down(vk) {
                if let Some(&(code, _)) = SOURCE_LANGUAGES.get(idx) {
                    self.translate_cfg.source_lang = code.to_string();
                    actions.push(self.make_save_action(true));
                }
            }
            return (true, actions);
        }
        if self.target_dropdown.open {
            if let DropdownEvent::Selected(idx) = self.target_dropdown.on_key_down(vk) {
                if let Some(&(code, _)) = TARGET_LANGUAGES.get(idx) {
                    self.translate_cfg.target_lang = code.to_string();
                    actions.push(self.make_save_action(true));
                }
            }
            return (true, actions);
        }
        if self.scene_dropdown.open {
            if let DropdownEvent::Selected(idx) = self.scene_dropdown.on_key_down(vk) {
                if let Some(&(code, _)) = TRANSLATE_SCENES.get(idx) {
                    self.translate_cfg.scene = code.to_string();
                    actions.push(self.make_save_action(true));
                }
            }
            return (true, actions);
        }

        if self.focused == Some(FocusTarget::Source) {
            if vk == VK_RETURN.0 {
                if ctrl {
                    self.debounce_remaining_secs = None;
                    self.pending_debounced_action = None;
                    if !self.source_input.text.trim().is_empty() {
                        actions.push(self.make_start_translate_action());
                    }
                    return (true, actions);
                }
                if insert_multiline_str(&mut self.source_input, "\n") {
                    self.schedule_debounce_if_enabled();
                }
                return (true, actions);
            }
            if ctrl && vk == VK_V {
                if let Some(clip) = read_clipboard_text(hwnd) {
                    if insert_multiline_str(&mut self.source_input, &clip) {
                        if self.translate_cfg.auto_translate_on_input
                            && !self.source_input.text.trim().is_empty()
                        {
                            self.debounce_remaining_secs = None;
                            actions.push(self.make_start_translate_action());
                        } else {
                            self.schedule_debounce_if_enabled();
                        }
                        return (true, actions);
                    }
                }
                return (true, actions);
            }
            let prev_len = self.source_input.text.len();
            let prev_text_hash = self.source_input.text.as_bytes().to_vec();
            if self.source_input.handle_key_down(vk, ctrl, shift, hwnd) {
                if self.source_input.text.len() != prev_len
                    || self.source_input.text.as_bytes() != prev_text_hash.as_slice()
                {
                    self.schedule_debounce_if_enabled();
                }
                return (true, actions);
            }
        }
        (false, actions)
    }

    pub fn on_char(&mut self, wparam: usize) -> bool {
        let Some(focus) = self.focused else {
            return false;
        };
        let changed = match focus {
            FocusTarget::Source => self.source_input.handle_wm_char(wparam),
            FocusTarget::ModalBaseUrl if self.modal_open => self.modal_base_url.handle_wm_char(wparam),
            FocusTarget::ModalApiKey if self.modal_open => self.modal_api_key.handle_wm_char(wparam),
            _ => false,
        };
        if changed && focus == FocusTarget::Source {
            self.schedule_debounce_if_enabled();
        }
        changed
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
        let Some(focus) = self.focused else {
            return false;
        };
        let Some(rect) = self.active_text_input_rect() else {
            return false;
        };
        let prev_text = if focus == FocusTarget::Source {
            Some(self.source_input.text.clone())
        } else {
            None
        };
        let changed = self
            .active_text_input_mut()
            .is_some_and(|inp| inp.handle_ime_composition(hwnd, lparam, rect, dpi));
        if changed && focus == FocusTarget::Source {
            if prev_text.as_deref() != Some(self.source_input.text.as_str()) {
                self.schedule_debounce_if_enabled();
            }
        }
        changed
    }

    pub fn on_ime_end(&mut self) {
        if let Some(inp) = self.active_text_input_mut() {
            inp.handle_ime_end();
        }
    }

    // -----------------------------------------------------------------------
    // Direct2D Rendering (Monochrome Obsidian)
    // -----------------------------------------------------------------------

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

        let gap = 10.0;
        let mut cur_y = bounds.y;

        // Row 0: Top Toolbar Card
        let toolbar_rect = Rect::new(bounds.x, cur_y, bounds.w, TOOLBAR_HEIGHT);
        self.paint_toolbar(painter, toolbar_rect, mode, palette);
        cur_y = toolbar_rect.bottom() + gap;

        // Row 1: Collapsible Alert / Error Banner
        if let Some((msg, cta)) = self.banner_info() {
            let banner_rect = Rect::new(bounds.x, cur_y, bounds.w, BANNER_HEIGHT);
            self.paint_banner(painter, banner_rect, &msg, cta, palette);
            cur_y = banner_rect.bottom() + gap;
        }

        // Row 2: Split Workspace + Optional Right History Drawer
        let body_h = (bounds.bottom() - cur_y).max(160.0);
        let (workspace_rect, drawer_rect) = if self.history_open && bounds.w > 640.0 {
            let ws_w = (bounds.w - HISTORY_DRAWER_WIDTH - gap).max(320.0);
            (
                Rect::new(bounds.x, cur_y, ws_w, body_h),
                Some(Rect::new(
                    bounds.x + ws_w + gap,
                    cur_y,
                    HISTORY_DRAWER_WIDTH,
                    body_h,
                )),
            )
        } else {
            (Rect::new(bounds.x, cur_y, bounds.w, body_h), None)
        };

        self.paint_workspace(painter, workspace_rect, mode, palette);
        if let Some(dr) = drawer_rect {
            self.paint_history_drawer(painter, dr, mode, palette);
        } else {
            self.history_list_rect = Rect::ZERO;
        }
    }

    fn paint_toolbar(
        &mut self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, rect, mode, palette, CardLevel::Outer, false);

        let pad_x = 12.0;
        let ctrl_h = 32.0;
        let cy = rect.center_y() - ctrl_h * 0.5;
        let compact = rect.w < 1040.0;
        let lang_w = if compact { 122.0 } else { 142.0 };
        let scene_w = if compact { 96.0 } else { 108.0 };

        // Left: SourceLang + Swap + TargetLang
        let mut lx = rect.x + pad_x;
        let src_r = Rect::new(lx, cy, lang_w, ctrl_h);
        self.source_dropdown.paint_trigger(painter, src_r, palette);
        lx = src_r.right() + 6.0;

        let swap_r = Rect::new(lx, cy, 34.0, ctrl_h);
        self.hits.push(HitBox {
            id: HitId::SwapLang,
            rect: swap_r,
        });
        LumeButton::paint_with_font(
            painter,
            swap_r,
            "⇄",
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.hovered == Some(HitId::SwapLang),
                ..Default::default()
            },
            palette,
            14.0,
        );
        lx = swap_r.right() + 6.0;

        let dst_r = Rect::new(lx, cy, lang_w, ctrl_h);
        self.target_dropdown.paint_trigger(painter, dst_r, palette);

        // Right-aligned controls (laid out right-to-left)
        let mut rx = rect.right() - pad_x;

        let hist_label = format!("历史({})", self.history.len());
        let hist_w = (estimate_label_width(&hist_label, 12.0) + 22.0).max(66.0);
        rx -= hist_w;
        let hist_r = Rect::new(rx, cy, hist_w, ctrl_h);
        self.hits.push(HitBox {
            id: HitId::ToggleHistory,
            rect: hist_r,
        });
        LumeButton::paint_with_font(
            painter,
            hist_r,
            &hist_label,
            if self.history_open {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            false,
            ButtonState {
                hovered: self.hovered == Some(HitId::ToggleHistory),
                ..Default::default()
            },
            palette,
            12.0,
        );
        rx -= 8.0;

        let cfg_label = "⚙ DeepSeek 配置";
        let cfg_w = (estimate_label_width(cfg_label, 12.0) + 20.0).max(108.0);
        rx -= cfg_w;
        let cfg_r = Rect::new(rx, cy, cfg_w, ctrl_h);
        self.hits.push(HitBox {
            id: HitId::OpenSettings,
            rect: cfg_r,
        });
        LumeButton::paint_with_font(
            painter,
            cfg_r,
            cfg_label,
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.hovered == Some(HitId::OpenSettings),
                ..Default::default()
            },
            palette,
            12.0,
        );
        rx -= 8.0;

        let hk = self.translate_cfg.screenshot_hotkey.as_str();
        let cta_label = if self.hotkey_error.is_some() {
            format!("⚠ 截屏翻译 ({hk})")
        } else {
            format!("截屏翻译 ({hk})")
        };
        let cta_w = (estimate_label_width(&cta_label, 12.0) + 22.0).max(118.0);
        rx -= cta_w;
        let cta_r = Rect::new(rx, cy, cta_w, ctrl_h);
        self.hits.push(HitBox {
            id: HitId::ScreenshotCta,
            rect: cta_r,
        });
        LumeButton::paint_with_font(
            painter,
            cta_r,
            &cta_label,
            if self.hotkey_error.is_some() {
                ButtonVariant::Danger
            } else {
                ButtonVariant::PillAccent
            },
            true,
            ButtonState {
                hovered: self.hovered == Some(HitId::ScreenshotCta),
                ..Default::default()
            },
            palette,
            12.0,
        );
        rx -= 8.0;

        // Model tier segmented pill [标准 | 高级]
        let tier_w = 104.0;
        rx -= tier_w;
        let tier_r = Rect::new(rx, cy, tier_w, ctrl_h);
        self.paint_tier_pill(painter, tier_r, palette);
        rx -= 8.0;

        // Scene dropdown (hide cleanly if extreme narrow width collides with TargetLang)
        let scene_x = (rx - scene_w).max(dst_r.right() + 8.0);
        if scene_x + 68.0 <= rx + 1.0 {
            let actual_w = (rx - scene_x).min(scene_w);
            let scene_r = Rect::new(scene_x, cy, actual_w, ctrl_h);
            self.scene_dropdown
                .paint_trigger(painter, scene_r, palette);
        }
    }

    fn paint_tier_pill(
        &mut self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        palette: &ThemePalette,
    ) {
        let radius = rect.h * 0.5;
        painter.fill_rounded_rect(rect, radius, palette.control_bg);
        painter.stroke_rounded_rect(rect, radius, palette.card_rim, 1.0);

        let is_adv = self
            .translate_cfg
            .model_tier
            .eq_ignore_ascii_case("advanced");
        let pad = 3.0;
        let half_w = (rect.w - pad * 2.0) * 0.5;
        let std_r = Rect::new(rect.x + pad, rect.y + pad, half_w, rect.h - pad * 2.0);
        let adv_r = Rect::new(std_r.right(), rect.y + pad, half_w, rect.h - pad * 2.0);

        self.hits.push(HitBox {
            id: HitId::TierStandard,
            rect: std_r,
        });
        self.hits.push(HitBox {
            id: HitId::TierAdvanced,
            rect: adv_r,
        });

        let active_bg = palette.pill_active_bg;
        let active_fg = palette.pill_active_fg;
        let active_r = if is_adv { adv_r } else { std_r };
        painter.fill_rounded_rect(active_r, active_r.h * 0.5, active_bg);

        let style = TextStyle::new(11.5)
            .with_weight(FontWeight::SemiBold)
            .with_align(TextAlign::Center)
            .with_valign(VerticalAlign::Center)
            .with_wrap(false);
        painter.draw_text(
            "标准",
            std_r,
            style,
            if !is_adv {
                active_fg
            } else {
                palette.fg_secondary
            },
        );
        painter.draw_text(
            "高级",
            adv_r,
            style,
            if is_adv {
                active_fg
            } else {
                palette.fg_secondary
            },
        );
    }

    fn paint_banner(
        &mut self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        msg: &str,
        cta_label: &str,
        palette: &ThemePalette,
    ) {
        let is_light = palette.is_light();
        let bg = if is_light {
            Color::from_rgb(0xF8, 0xF1, 0xF1)
        } else {
            Color::from_rgb(0x1E, 0x1A, 0x1B)
        };
        let border = Color::from_rgb(210, 92, 92).with_alpha(if is_light { 0.34 } else { 0.36 });
        let fg = if is_light {
            Color::from_rgb(0x8E, 0x2E, 0x2E)
        } else {
            Color::from_rgb(0xE8, 0xB8, 0xB8)
        };

        painter.fill_rounded_rect(rect, 12.0, bg);
        painter.stroke_rounded_rect(rect, 12.0, border, 1.0);

        let btn_w = (estimate_label_width(cta_label, 12.0) + 24.0).max(86.0);
        let btn_h = 28.0;
        let btn_r = Rect::new(
            rect.right() - 10.0 - btn_w,
            rect.center_y() - btn_h * 0.5,
            btn_w,
            btn_h,
        );
        self.hits.push(HitBox {
            id: HitId::BannerCta,
            rect: btn_r,
        });

        let text_r = Rect::new(
            rect.x + 14.0,
            rect.y,
            (btn_r.x - rect.x - 22.0).max(40.0),
            rect.h,
        );
        let style = TextStyle::new(12.5)
            .with_weight(FontWeight::Medium)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_wrap(false)
            .with_ellipsis(true);
        painter.draw_text(msg, text_r, style, fg);

        LumeButton::paint_with_font(
            painter,
            btn_r,
            cta_label,
            ButtonVariant::Secondary,
            true,
            ButtonState {
                hovered: self.hovered == Some(HitId::BannerCta),
                ..Default::default()
            },
            palette,
            12.0,
        );
    }

    fn paint_workspace(
        &mut self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, rect, mode, palette, CardLevel::Outer, false);

        let half_w = ((rect.w - 1.0) * 0.5).max(120.0);
        let left_pane = Rect::new(rect.x, rect.y, half_w, rect.h);
        let div_x = left_pane.right();
        let right_pane = Rect::new(div_x + 1.0, rect.y, (rect.right() - (div_x + 1.0)).max(120.0), rect.h);

        // 1px vertical center divider
        painter.draw_line(div_x, rect.y + 10.0, div_x, rect.bottom() - 10.0, palette.divider, 1.0);

        self.paint_source_pane(painter, left_pane, palette);
        self.paint_result_pane(painter, right_pane, palette);
    }

    fn paint_source_pane(
        &mut self,
        painter: &mut FramePainter<'_>,
        pane: Rect,
        palette: &ThemePalette,
    ) {
        let text_area = Rect::new(
            pane.x + 14.0,
            pane.y + 14.0,
            (pane.w - 28.0).max(60.0),
            (pane.h - PANE_FOOTER_HEIGHT - 22.0).max(40.0),
        );
        self.source_text_rect = text_area;
        self.hits.push(HitBox {
            id: HitId::SourceArea,
            rect: text_area,
        });

        // Subtle focus outline around the source editor viewport
        if self.source_input.focused {
            painter.stroke_rounded_rect(
                text_area.inset(-4.0, -4.0),
                10.0,
                palette.input_focus_border.with_alpha(0.55),
                1.0,
            );
        }

        let font_size = 13.5;
        let wrap_style = TextStyle::new(font_size)
            .with_weight(FontWeight::Regular)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Top)
            .with_wrap(true)
            .with_ellipsis(false);

        let (display, preedit_range, caret_byte) = self.source_input.display_text_and_ranges();
        let content_w = (text_area.w - 10.0).max(40.0);
        let measured_h = if display.is_empty() {
            font_size * 1.5
        } else {
            let m = painter.measure_text(&display, wrap_style, content_w, 100_000.0);
            m.height
                .max(estimate_wrapped_text_height(&display, content_w, font_size))
                + 16.0
        };
        self.source_scroll.set_bounds(text_area.h, measured_h);

        painter.push_clip(text_area);
        let draw_y = text_area.y - self.source_scroll.scroll_y;
        if display.is_empty() {
            painter.draw_text(
                &self.source_input.placeholder,
                Rect::new(text_area.x, text_area.y, content_w, text_area.h),
                wrap_style,
                palette.fg_muted,
            );
        } else {
            let draw_rect = Rect::new(text_area.x, draw_y, content_w, measured_h.max(text_area.h));
            painter.draw_text(&display, draw_rect, wrap_style, palette.fg_primary);
        }

        // Inline IME preedit badge indicator if composing
        if let Some((ps, pe)) = preedit_range {
            if pe > ps {
                let badge = Rect::new(text_area.x, text_area.bottom() - 22.0, content_w.min(220.0), 20.0);
                paint_monochrome_badge(painter, badge, &display[ps..pe], palette, false);
            }
        }

        // Blinking caret when focused
        if self.source_input.focused && self.source_input.caret_blink_sec < 0.53 {
            let safe_caret = clamp_char_boundary(&display, caret_byte);
            let before = &display[..safe_caret];
            let (cx, cy) = compute_multiline_caret(painter, before, wrap_style, content_w, font_size);
            let caret_x = (text_area.x + cx).clamp(text_area.x + 1.0, text_area.right() - 4.0);
            let caret_y = draw_y + cy;
            if caret_y + font_size >= text_area.y && caret_y <= text_area.bottom() {
                painter.draw_line(
                    caret_x,
                    caret_y + 1.0,
                    caret_x,
                    caret_y + font_size * 1.28,
                    palette.fg_primary,
                    1.5,
                );
            }
        }
        painter.pop_clip();
        self.source_scroll
            .paint_scrollbar(painter, text_area, palette);

        // Footer divider & controls
        let footer_y = pane.bottom() - PANE_FOOTER_HEIGHT;
        painter.draw_line(pane.x + 12.0, footer_y, pane.right() - 12.0, footer_y, palette.divider, 1.0);

        let btn_h = 28.0;
        let by = footer_y + (PANE_FOOTER_HEIGHT - btn_h) * 0.5;
        let mut lx = pane.x + 12.0;

        let paste_r = Rect::new(lx, by, 86.0, btn_h);
        self.hits.push(HitBox {
            id: HitId::PasteTranslate,
            rect: paste_r,
        });
        LumeButton::paint_with_font(
            painter,
            paste_r,
            "粘贴并翻译",
            ButtonVariant::Ghost,
            false,
            ButtonState {
                hovered: self.hovered == Some(HitId::PasteTranslate),
                ..Default::default()
            },
            palette,
            12.0,
        );
        lx = paste_r.right() + 4.0;

        let clear_r = Rect::new(lx, by, 48.0, btn_h);
        self.hits.push(HitBox {
            id: HitId::ClearSource,
            rect: clear_r,
        });
        LumeButton::paint_with_font(
            painter,
            clear_r,
            "清空",
            ButtonVariant::Ghost,
            false,
            ButtonState {
                hovered: self.hovered == Some(HitId::ClearSource),
                disabled: self.source_input.text.is_empty(),
                ..Default::default()
            },
            palette,
            12.0,
        );

        let action_w = 84.0;
        let action_r = Rect::new(pane.right() - 12.0 - action_w, by, action_w, btn_h);
        self.hits.push(HitBox {
            id: HitId::TranslateOrStop,
            rect: action_r,
        });
        let (act_label, act_var) = if self.translating {
            ("停止", ButtonVariant::Danger)
        } else {
            ("立即翻译", ButtonVariant::Primary)
        };
        LumeButton::paint_with_font(
            painter,
            action_r,
            act_label,
            act_var,
            true,
            ButtonState {
                hovered: self.hovered == Some(HitId::TranslateOrStop),
                ..Default::default()
            },
            palette,
            12.0,
        );

        let count_text = format!("{} 字", self.source_input.text.chars().count());
        let count_r = Rect::new(
            clear_r.right() + 6.0,
            by,
            (action_r.x - clear_r.right() - 14.0).max(20.0),
            btn_h,
        );
        let count_style = TextStyle::new(11.5)
            .with_align(TextAlign::Trailing)
            .with_valign(VerticalAlign::Center)
            .with_wrap(false);
        painter.draw_text(&count_text, count_r, count_style, palette.fg_muted);
    }

    fn paint_result_pane(
        &mut self,
        painter: &mut FramePainter<'_>,
        pane: Rect,
        palette: &ThemePalette,
    ) {
        let text_area = Rect::new(
            pane.x + 14.0,
            pane.y + 14.0,
            (pane.w - 28.0).max(60.0),
            (pane.h - PANE_FOOTER_HEIGHT - 22.0).max(40.0),
        );
        self.result_text_rect = text_area;

        let font_size = 13.5;
        let wrap_style = TextStyle::new(font_size)
            .with_weight(FontWeight::Regular)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Top)
            .with_wrap(true)
            .with_ellipsis(false);

        let content_w = (text_area.w - 10.0).max(40.0);
        let measured_h = if self.result_text.is_empty() {
            font_size * 1.5
        } else {
            let m = painter.measure_text(&self.result_text, wrap_style, content_w, 100_000.0);
            m.height
                .max(estimate_wrapped_text_height(&self.result_text, content_w, font_size))
                + 16.0
        };
        self.result_scroll.set_bounds(text_area.h, measured_h);

        painter.push_clip(text_area);
        if self.result_text.is_empty() {
            let placeholder = match self.stream_phase {
                StreamPhase::Connecting => "正在连接 DeepSeek…",
                StreamPhase::Reasoning => "DeepSeek 正在深度推理中…",
                _ => "DeepSeek 译文将在此实时流式呈现…",
            };
            painter.draw_text(
                placeholder,
                Rect::new(text_area.x, text_area.y, content_w, text_area.h),
                wrap_style,
                palette.fg_muted,
            );
        } else {
            let draw_r = Rect::new(
                text_area.x,
                text_area.y - self.result_scroll.scroll_y,
                content_w,
                measured_h.max(text_area.h),
            );
            painter.draw_text(&self.result_text, draw_r, wrap_style, palette.fg_primary);
        }
        painter.pop_clip();
        self.result_scroll
            .paint_scrollbar(painter, text_area, palette);

        // Footer divider & actions
        let footer_y = pane.bottom() - PANE_FOOTER_HEIGHT;
        painter.draw_line(pane.x + 12.0, footer_y, pane.right() - 12.0, footer_y, palette.divider, 1.0);

        let btn_h = 28.0;
        let by = footer_y + (PANE_FOOTER_HEIGHT - btn_h) * 0.5;
        let mut rx = pane.right() - 12.0;
        let has_result = !self.result_text.trim().is_empty();

        let copy_label = if self.copied_flash_secs > 0.0 {
            "✓ 已复制"
        } else {
            "复制译文"
        };
        let copy_w = 76.0;
        rx -= copy_w;
        let copy_r = Rect::new(rx, by, copy_w, btn_h);
        self.hits.push(HitBox {
            id: HitId::CopyResult,
            rect: copy_r,
        });
        LumeButton::paint_with_font(
            painter,
            copy_r,
            copy_label,
            if self.copied_flash_secs > 0.0 {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            true,
            ButtonState {
                hovered: self.hovered == Some(HitId::CopyResult),
                disabled: !has_result,
                ..Default::default()
            },
            palette,
            12.0,
        );
        rx -= 6.0;

        let re_w = 48.0;
        rx -= re_w;
        let re_r = Rect::new(rx, by, re_w, btn_h);
        self.hits.push(HitBox {
            id: HitId::Retranslate,
            rect: re_r,
        });
        LumeButton::paint_with_font(
            painter,
            re_r,
            "重译",
            ButtonVariant::Ghost,
            false,
            ButtonState {
                hovered: self.hovered == Some(HitId::Retranslate),
                disabled: self.source_input.text.trim().is_empty() || self.translating,
                ..Default::default()
            },
            palette,
            12.0,
        );
        rx -= 4.0;

        let back_w = 68.0;
        rx -= back_w;
        let back_r = Rect::new(rx, by, back_w, btn_h);
        self.hits.push(HitBox {
            id: HitId::BackTranslate,
            rect: back_r,
        });
        LumeButton::paint_with_font(
            painter,
            back_r,
            "回译校验",
            ButtonVariant::Ghost,
            false,
            ButtonState {
                hovered: self.hovered == Some(HitId::BackTranslate),
                disabled: !has_result || self.translating,
                ..Default::default()
            },
            palette,
            12.0,
        );

        let status_r = Rect::new(pane.x + 12.0, by, (back_r.x - pane.x - 18.0).max(20.0), btn_h);
        let status_style = TextStyle::new(11.5)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_wrap(false)
            .with_ellipsis(true);
        let status_col = if self.stream_phase == StreamPhase::Done {
            palette.fg_secondary
        } else {
            palette.fg_muted
        };
        painter.draw_text(&self.status_line, status_r, status_style, status_col);
    }

    fn paint_history_drawer(
        &mut self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, rect, mode, palette, CardLevel::Outer, false);

        let header_h = 40.0;
        let title_r = Rect::new(rect.x + 12.0, rect.y + 6.0, rect.w - 72.0, 28.0);
        let title_style = TextStyle::new(12.5)
            .with_weight(FontWeight::SemiBold)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center);
        painter.draw_text("最近翻译记录", title_r, title_style, palette.fg_primary);

        let clear_r = Rect::new(rect.right() - 56.0, rect.y + 8.0, 46.0, 24.0);
        self.hits.push(HitBox {
            id: HitId::HistoryClear,
            rect: clear_r,
        });
        LumeButton::paint_with_font(
            painter,
            clear_r,
            "清空",
            ButtonVariant::Ghost,
            false,
            ButtonState {
                hovered: self.hovered == Some(HitId::HistoryClear),
                disabled: self.history.is_empty(),
                ..Default::default()
            },
            palette,
            11.5,
        );
        painter.draw_line(
            rect.x + 10.0,
            rect.y + header_h,
            rect.right() - 10.0,
            rect.y + header_h,
            palette.divider,
            1.0,
        );

        let list_vp = Rect::new(
            rect.x + 8.0,
            rect.y + header_h + 6.0,
            (rect.w - 16.0).max(40.0),
            (rect.h - header_h - 14.0).max(40.0),
        );
        self.history_list_rect = list_vp;

        if self.history.is_empty() {
            let empty_style = TextStyle::new(12.0)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center);
            painter.draw_text("暂无翻译历史", list_vp, empty_style, palette.fg_muted);
            return;
        }

        let item_h = 68.0;
        let item_gap = 6.0;
        let total_h = (self.history.len() as f32) * (item_h + item_gap);
        self.history_scroll.set_bounds(list_vp.h, total_h);

        painter.push_clip(list_vp);
        let item_w = (list_vp.w - 8.0).max(40.0);
        for (i, item) in self.history.iter().enumerate() {
            let y = list_vp.y + (i as f32) * (item_h + item_gap) - self.history_scroll.scroll_y;
            if y + item_h < list_vp.y || y > list_vp.bottom() {
                continue;
            }
            let card = Rect::new(list_vp.x, y, item_w, item_h);
            let is_hov = self.hovered == Some(HitId::HistoryItem(i));
            self.hits.push(HitBox {
                id: HitId::HistoryItem(i),
                rect: card,
            });
            LumeCard::paint(painter, card, mode, palette, CardLevel::Inner, is_hov);

            let meta = format!("{}  {} · → {}", item.mode_icon, item.time_hms, item.target_label);
            let meta_style = TextStyle::new(10.5)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_wrap(false)
                .with_ellipsis(true);
            painter.draw_text(
                &meta,
                Rect::new(card.x + 10.0, card.y + 6.0, card.w - 20.0, 16.0),
                meta_style,
                palette.fg_muted,
            );

            let preview_style = TextStyle::new(12.0)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_wrap(false)
                .with_ellipsis(true);
            let src_line = item.source.replace('\n', " ");
            let res_line = item.result.replace('\n', " ");
            painter.draw_text(
                &src_line,
                Rect::new(card.x + 10.0, card.y + 24.0, card.w - 20.0, 18.0),
                preview_style,
                palette.fg_primary,
            );
            painter.draw_text(
                &res_line,
                Rect::new(card.x + 10.0, card.y + 44.0, card.w - 20.0, 18.0),
                preview_style,
                palette.fg_secondary,
            );
        }
        painter.pop_clip();
        self.history_scroll.paint_scrollbar(painter, list_vp, palette);
    }

    pub fn paint_overlay(
        &mut self,
        painter: &mut FramePainter<'_>,
        viewport: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        if self.source_dropdown.open {
            self.source_dropdown
                .paint_overlay(painter, viewport, mode, palette);
        }
        if self.target_dropdown.open {
            self.target_dropdown
                .paint_overlay(painter, viewport, mode, palette);
        }
        if self.scene_dropdown.open {
            self.scene_dropdown
                .paint_overlay(painter, viewport, mode, palette);
        }
        if self.modal_open {
            self.paint_settings_modal(painter, viewport, mode, palette);
        }
    }

    fn paint_settings_modal(
        &mut self,
        painter: &mut FramePainter<'_>,
        viewport: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        self.modal_hits.clear();
        painter.fill_rect(viewport, Color::from_rgba(0, 0, 0, 174));

        let mw = 500.0_f32.min((viewport.w - 40.0).max(340.0));
        let mh = 438.0_f32.min((viewport.h - 40.0).max(360.0));
        let card = Rect::new(
            viewport.x + (viewport.w - mw) * 0.5,
            viewport.y + (viewport.h - mh) * 0.5,
            mw,
            mh,
        );
        self.modal_hits.push(HitBox {
            id: HitId::ModalCard,
            rect: card,
        });

        painter.draw_soft_shadow(card, 16.0, palette.shadow_color, 24.0, 8.0);
        let card_bg = if mode.is_translucent() {
            palette.card_bg.with_alpha(0.96)
        } else {
            palette.card_bg
        };
        painter.fill_rounded_rect(card, 16.0, card_bg);
        painter.stroke_rounded_rect_diag_gradient(
            card,
            16.0,
            &ThemePalette::card_rim_stops(mode),
            1.0,
        );

        let pad = 22.0;
        let inner_w = card.w - pad * 2.0;
        let mut y = card.y + 20.0;

        let title_style = TextStyle::new(15.5)
            .with_weight(FontWeight::SemiBold)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center);
        painter.draw_text(
            "DeepSeek AI 与截屏翻译配置",
            Rect::new(card.x + pad, y, inner_w, 24.0),
            title_style,
            palette.fg_primary,
        );
        y += 32.0;

        let label_style = TextStyle::new(12.0)
            .with_weight(FontWeight::Medium)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center);

        // BaseUrl
        painter.draw_text(
            "接口地址 (BaseUrl)",
            Rect::new(card.x + pad, y, inner_w, 18.0),
            label_style,
            palette.fg_secondary,
        );
        y += 22.0;
        let url_r = Rect::new(card.x + pad, y, inner_w, 34.0);
        self.modal_base_url_rect = url_r;
        self.modal_hits.push(HitBox {
            id: HitId::ModalBaseUrl,
            rect: url_r,
        });
        self.modal_base_url.paint(
            painter,
            url_r,
            palette,
            12.5,
            self.hovered == Some(HitId::ModalBaseUrl),
        );
        y += 44.0;

        // ApiKey (masked)
        painter.draw_text(
            "DeepSeek API Key（DPAPI 本机加密，禁止明文复制）",
            Rect::new(card.x + pad, y, inner_w, 18.0),
            label_style,
            palette.fg_secondary,
        );
        y += 22.0;
        let key_r = Rect::new(card.x + pad, y, inner_w, 34.0);
        self.modal_api_key_rect = key_r;
        self.modal_hits.push(HitBox {
            id: HitId::ModalApiKey,
            rect: key_r,
        });
        paint_masked_input(
            painter,
            &self.modal_api_key,
            key_r,
            palette,
            12.5,
            self.hovered == Some(HitId::ModalApiKey),
        );
        y += 48.0;

        // GlobalHotkeyEnabled switch + ScreenshotHotkey dropdown
        painter.draw_text(
            "启用全局截屏翻译快捷键",
            Rect::new(card.x + pad, y, inner_w - 200.0, 32.0),
            label_style,
            palette.fg_primary,
        );
        let sw_hk_r = self.modal_switch_hotkey.paint(
            painter,
            card.right() - pad - 146.0 - LumeSwitch::WIDTH,
            y + 6.0,
            palette,
            self.hovered == Some(HitId::ModalSwitchHotkey),
        );
        self.modal_hits.push(HitBox {
            id: HitId::ModalSwitchHotkey,
            rect: sw_hk_r,
        });
        let hk_dd_r = Rect::new(card.right() - pad - 134.0, y, 134.0, 32.0);
        self.modal_hotkey_dropdown
            .paint_trigger(painter, hk_dd_r, palette);
        y += 42.0;

        // AutoTranslateOnInput switch
        painter.draw_text(
            "输入停顿 650ms 后自动触发翻译",
            Rect::new(card.x + pad, y, inner_w - 60.0, 28.0),
            label_style,
            palette.fg_primary,
        );
        let sw_auto_r = self.modal_switch_auto.paint(
            painter,
            card.right() - pad - LumeSwitch::WIDTH,
            y + 4.0,
            palette,
            self.hovered == Some(HitId::ModalSwitchAuto),
        );
        self.modal_hits.push(HitBox {
            id: HitId::ModalSwitchAuto,
            rect: sw_auto_r,
        });
        y += 36.0;

        // DefaultOverlayMode switch
        painter.draw_text(
            "截屏翻译默认以原文贴合覆盖模式展示",
            Rect::new(card.x + pad, y, inner_w - 60.0, 28.0),
            label_style,
            palette.fg_primary,
        );
        let sw_ov_r = self.modal_switch_overlay.paint(
            painter,
            card.right() - pad - LumeSwitch::WIDTH,
            y + 4.0,
            palette,
            self.hovered == Some(HitId::ModalSwitchOverlay),
        );
        self.modal_hits.push(HitBox {
            id: HitId::ModalSwitchOverlay,
            rect: sw_ov_r,
        });
        y += 38.0;

        // Test connection status line
        if let Some((ok, msg)) = &self.modal_test_status {
            let col = if *ok {
                palette.fg_success
            } else {
                Color::from_rgb(0xE8, 0x9C, 0x9C)
            };
            let st_style = TextStyle::new(11.5)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_wrap(false)
                .with_ellipsis(true);
            painter.draw_text(msg, Rect::new(card.x + pad, y, inner_w, 22.0), st_style, col);
        }

        // Bottom action buttons
        let btn_h = 34.0;
        let btn_y = card.bottom() - 20.0 - btn_h;
        let test_r = Rect::new(card.x + pad, btn_y, 146.0, btn_h);
        self.modal_hits.push(HitBox {
            id: HitId::ModalTestConn,
            rect: test_r,
        });
        LumeButton::paint_with_font(
            painter,
            test_r,
            if self.modal_testing {
                "正在测试连接…"
            } else {
                "测试 DeepSeek 连接"
            },
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.hovered == Some(HitId::ModalTestConn),
                disabled: self.modal_testing,
                ..Default::default()
            },
            palette,
            12.0,
        );

        let save_r = Rect::new(card.right() - pad - 96.0, btn_y, 96.0, btn_h);
        let cancel_r = Rect::new(save_r.x - 10.0 - 76.0, btn_y, 76.0, btn_h);
        self.modal_hits.push(HitBox {
            id: HitId::ModalCancel,
            rect: cancel_r,
        });
        self.modal_hits.push(HitBox {
            id: HitId::ModalSave,
            rect: save_r,
        });
        LumeButton::paint_with_font(
            painter,
            cancel_r,
            "取消",
            ButtonVariant::Ghost,
            false,
            ButtonState {
                hovered: self.hovered == Some(HitId::ModalCancel),
                ..Default::default()
            },
            palette,
            12.5,
        );
        LumeButton::paint_with_font(
            painter,
            save_r,
            "保存配置",
            ButtonVariant::Primary,
            true,
            ButtonState {
                hovered: self.hovered == Some(HitId::ModalSave),
                ..Default::default()
            },
            palette,
            12.5,
        );

        if self.modal_hotkey_dropdown.open {
            self.modal_hotkey_dropdown
                .paint_overlay(painter, viewport, mode, palette);
        }
    }
}

// ---------------------------------------------------------------------------
// Module-Private Helpers
// ---------------------------------------------------------------------------

fn find_code_index(table: &[(&str, &str)], code: &str) -> Option<usize> {
    let needle = code.trim();
    table
        .iter()
        .position(|(k, _)| k.eq_ignore_ascii_case(needle))
}

fn find_hotkey_index(hk: &str) -> Option<usize> {
    let needle = hk.trim();
    SCREENSHOT_HOTKEY_PRESETS
        .iter()
        .position(|p| p.eq_ignore_ascii_case(needle))
}

fn switch_animating(sw: &LumeSwitch) -> bool {
    let target = if sw.checked { 1.0 } else { 0.0 };
    (target - sw.anim_t).abs() >= 0.004
}

fn normalize_newlines(raw: &str) -> String {
    raw.replace("\r\n", "\n").replace('\r', "\n")
}

fn set_multiline_text(input: &mut TextInputState, text: &str) {
    let clean: String = normalize_newlines(text)
        .chars()
        .filter(|&c| c == '\n' || !c.is_control())
        .collect();
    let len = clean.len();
    input.text = clean;
    input.cursor_byte = len;
    input.anchor_byte = len;
    input.ime_composing = false;
    input.ime_preedit.clear();
    input.ime_preedit_cursor = 0;
    input.caret_blink_sec = 0.0;
}

fn insert_multiline_str(input: &mut TextInputState, raw: &str) -> bool {
    let clean: String = normalize_newlines(raw)
        .chars()
        .filter(|&c| c == '\n' || !c.is_control())
        .collect();
    if clean.is_empty() {
        return false;
    }
    let cur = clamp_char_boundary(&input.text, input.cursor_byte);
    let (start, end) = input.selection_range().unwrap_or((cur, cur));
    input.text.replace_range(start..end, &clean);
    input.cursor_byte = start + clean.len();
    input.anchor_byte = input.cursor_byte;
    input.caret_blink_sec = 0.0;
    true
}

fn compute_multiline_caret(
    painter: &mut FramePainter<'_>,
    before_caret: &str,
    wrap_style: TextStyle,
    max_w: f32,
    font_size: f32,
) -> (f32, f32) {
    if before_caret.is_empty() {
        return (0.0, 0.0);
    }
    let line_h = font_size * 1.38;
    let mut parts = before_caret.split('\n').peekable();
    let mut y = 0.0_f32;
    let mut last_seg = "";
    while let Some(seg) = parts.next() {
        if parts.peek().is_some() {
            if seg.is_empty() {
                y += line_h;
            } else {
                let m = painter.measure_text(seg, wrap_style, max_w, 100_000.0);
                y += m.height.max(line_h);
            }
        } else {
            last_seg = seg;
        }
    }
    if last_seg.is_empty() {
        return (0.0, y);
    }
    let single_style = wrap_style.with_wrap(false);
    let w = painter
        .measure_text(last_seg, single_style, 100_000.0, line_h * 2.0)
        .width;
    let wrapped_rows = (w / max_w.max(1.0)).floor();
    let x = w - wrapped_rows * max_w.max(1.0);
    (x, y + wrapped_rows * line_h)
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_languages_auto_flip_and_moves_result() {
        let mut view = AiTranslateView::new();
        assert_eq!(view.translate_cfg.source_lang, "auto");
        assert_eq!(view.translate_cfg.target_lang, "zh");
        view.source_input.text = "Hello world".to_string();
        view.result_text = "你好世界".to_string();

        let action = view.swap_languages();
        assert_eq!(view.translate_cfg.source_lang, "auto");
        assert_eq!(view.translate_cfg.target_lang, "en");
        assert_eq!(view.source_input.text, "你好世界");
        assert!(view.result_text.is_empty());
        assert!(matches!(
            action,
            AiTranslateAction::SaveConfigAndMaybeRetranslate {
                retranslate: true,
                ..
            }
        ));

        // Flip back: auto + en -> auto + zh
        let _ = view.swap_languages();
        assert_eq!(view.translate_cfg.source_lang, "auto");
        assert_eq!(view.translate_cfg.target_lang, "zh");

        // Explicit language pair swap: ja <-> en
        view.translate_cfg.source_lang = "ja".to_string();
        view.translate_cfg.target_lang = "en".to_string();
        let _ = view.swap_languages();
        assert_eq!(view.translate_cfg.source_lang, "en");
        assert_eq!(view.translate_cfg.target_lang, "ja");
    }

    #[test]
    fn debounce_650ms_emits_start_translate() {
        let mut view = AiTranslateView::new();
        view.translate_cfg.auto_translate_on_input = true;
        view.set_focus(Some(FocusTarget::Source));

        assert!(view.on_char('H' as usize));
        assert!(view.on_char('i' as usize));
        assert!(view.debounce_remaining_secs.is_some());

        // Not yet fired at 0.40s
        let _ = view.step_animations(0.40);
        assert!(view.take_debounced_action().is_none());

        // Fires after crossing 0.65s
        let _ = view.step_animations(0.30);
        let action = view.take_debounced_action();
        match action {
            Some(AiTranslateAction::StartTranslate { text, .. }) => {
                assert_eq!(text, "Hi");
            }
            other => panic!("expected StartTranslate after 650ms debounce, got {other:?}"),
        }
        assert!(view.take_debounced_action().is_none());
    }

    #[test]
    fn history_ring_cap_30_and_load_without_retrigger() {
        let mut view = AiTranslateView::new();
        for i in 0..35 {
            view.push_history(TranslateHistoryItem {
                mode_icon: "译".to_string(),
                time_hms: format!("12:00:{:02}", i % 60),
                target_label: "简体中文".to_string(),
                source: format!("src-{i}"),
                result: format!("dst-{i}"),
            });
        }
        assert_eq!(view.history.len(), MAX_TRANSLATE_HISTORY);
        assert_eq!(view.history[0].source, "src-34");
        assert_eq!(view.history[29].source, "src-5");

        // Loading an entry populates both panes WITHOUT scheduling auto-retranslate
        assert!(view.load_history_item(0));
        assert_eq!(view.source_input.text, "src-34");
        assert_eq!(view.result_text, "dst-34");
        assert!(view.debounce_remaining_secs.is_none());
        assert!(view.take_debounced_action().is_none());
        let _ = view.step_animations(1.0);
        assert!(view.take_debounced_action().is_none());
    }
}
