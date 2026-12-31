//! Tab 10 (`ConsoleTab::WidgetStudio`) AI Liquid-Glass Widget Studio view.
//!
//! 1:1 Monochrome Obsidian parity with `MainWindow.WidgetStudio.cs`:
//! - Top card: one-sentence AI generator with prompt input (`Ctrl+Enter`), live elapsed timer
//!   + cancel button, DeepSeek settings jump, web-AI prompt copy, clipboard import, `.dpwidget`
//!   import, and collapsible status banner.
//! - Bottom 2-column workspace (`286px` left | `14px` gap | `1*` right):
//!   - Left: saved custom widget list (`我的 AI 工具`) with `"去桌面组件 →"` link, per-item
//!     `LumeSwitch` desktop toggle, and click-to-load preview.
//!   - Right: live declarative Liquid-Glass preview stage (clickable interactive buttons via
//!     `dry_run_action`), validation strip, 3-toggle permission gate, save/export/delete bar,
//!     and collapsible `manifest.json` & `logic.js` editor.
//! - Delete confirmation overlay rendered in `paint_overlay` (`Enter` confirms, `Escape` cancels).

pub mod preview;

use serde_json::{Value, json};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};

use crate::ai_view::{estimate_label_width, paint_monochrome_badge};
use crate::ime_input::{INPUT_PAD_X, TextInputState};
use crate::layout::Rect;
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::shell::ShellCursor;
use crate::theme::{Color, ThemeMode, ThemePalette};
use crate::widget_studio_store::{
    AiWidgetGenerateResult, CustomWidgetPackage, DryRunPreviewResult, WidgetManifest, WidgetMeta,
    build_web_ai_user_prompt, dry_run_action, validate_and_dry_run,
};
use crate::widgets::{
    ButtonState, ButtonVariant, CardLevel, LumeButton, LumeCard, LumeSwitch, ScrollView, ToastKind,
};

use preview::{PreviewButtonHit, render_widget_preview};

const LEFT_COL_WIDTH: f32 = 286.0;
const COL_GAP: f32 = 14.0;
const CARD_PAD: f32 = 16.0;
const PKG_ROW_HEIGHT: f32 = 66.0;
const PKG_ROW_GAP: f32 = 8.0;
const PREVIEW_STAGE_HEIGHT: f32 = 204.0;

/// Actions emitted by [`WidgetStudioView`] to `ConsoleShell`.
#[derive(Debug, Clone)]
pub enum WidgetStudioAction {
    GenerateWithAi {
        prompt: String,
    },
    CancelGenerate,
    OpenAiSettings,
    CopyWebPrompt(String),
    ImportFromClipboard,
    ImportDpWidgetFile,
    ExportDpWidgetFile(CustomWidgetPackage),
    SavePackage {
        manifest_json: String,
        logic_js: String,
        meta: WidgetMeta,
        enable_on_desktop: bool,
    },
    TogglePackageEnabled {
        id: String,
        enabled: bool,
    },
    DeletePackage(String),
    GoToBeautyWidgets,
    Toast {
        msg: String,
        kind: ToastKind,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusTarget {
    Prompt,
    ManifestCode,
    LogicCode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusTone {
    Busy,
    Ok,
    Err,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoverTarget {
    BtnGenerate,
    BtnCancel,
    BtnAiSettings,
    BtnCopyPrompt,
    BtnImportClip,
    BtnImportFile,
    LinkGoWidgets,
    PkgCard(usize),
    PkgSwitch(usize),
    BtnSaveDesktop,
    BtnSaveOnly,
    BtnExport,
    BtnDelete,
    PreviewBtn(usize),
    PermSystem,
    PermClipboard,
    PermNetwork,
    CodeToggle,
    BtnValidateCode,
    InputPrompt,
    InputManifest,
    InputLogic,
    ModalConfirm,
    ModalCancel,
}

#[derive(Debug, Clone)]
struct DeleteConfirmState {
    id: String,
    name: String,
}

/// Tab 10 AI Widget Studio view state & renderer.
pub struct WidgetStudioView {
    packages: Vec<CustomWidgetPackage>,
    pkg_switches: Vec<LumeSwitch>,
    selected_pkg_id: Option<String>,
    ai_key_configured: bool,

    // Generator state
    prompt_input: TextInputState,
    generating: bool,
    generate_elapsed_secs: f32,
    status_banner: Option<(StatusTone, String)>,

    // Right-pane live draft & preview state
    manifest_input: TextInputState,
    logic_input: TextInputState,
    draft_meta: WidgetMeta,
    perm_system_sw: LumeSwitch,
    perm_clip_sw: LumeSwitch,
    perm_net_sw: LumeSwitch,
    perm_system_user_touched: bool,
    code_expanded: bool,

    preview_manifest: Option<WidgetManifest>,
    preview_state: Value,
    preview_storage: Value,
    validation_error: Option<String>,

    // Scrolling & overlays
    left_scroll: ScrollView,
    right_scroll: ScrollView,
    delete_confirm: Option<DeleteConfirmState>,

    // Focus & pointer state
    focused: Option<FocusTarget>,
    hovered: Option<HoverTarget>,
    last_bounds: Rect,
    last_viewport: Rect,

    // Cached layout hit rects from last paint()
    prompt_rect: Rect,
    btn_generate_rect: Rect,
    btn_cancel_rect: Rect,
    btn_ai_settings_rect: Rect,
    btn_copy_prompt_rect: Rect,
    btn_import_clip_rect: Rect,
    btn_import_file_rect: Rect,

    left_list_viewport: Rect,
    link_go_widgets_rect: Rect,
    pkg_card_rects: Vec<Rect>,
    pkg_switch_rects: Vec<Rect>,

    right_viewport: Rect,
    btn_save_desktop_rect: Rect,
    btn_save_only_rect: Rect,
    btn_export_rect: Rect,
    btn_delete_rect: Rect,
    preview_stage_rect: Rect,
    preview_button_hits: Vec<PreviewButtonHit>,
    perm_system_rect: Rect,
    perm_clip_rect: Rect,
    perm_net_rect: Rect,
    code_toggle_rect: Rect,
    manifest_rect: Rect,
    logic_rect: Rect,
    btn_validate_code_rect: Rect,

    modal_card_rect: Rect,
    modal_confirm_rect: Rect,
    modal_cancel_rect: Rect,
}

impl Default for WidgetStudioView {
    fn default() -> Self {
        Self::new()
    }
}

impl WidgetStudioView {
    pub fn new() -> Self {
        Self {
            packages: Vec::new(),
            pkg_switches: Vec::new(),
            selected_pkg_id: None,
            ai_key_configured: false,

            prompt_input: TextInputState::new(
                "做一个今日喝水计数器和下班倒计时卡片，或一键随机选午饭小工具（Ctrl+Enter 生成）",
            )
            .with_max_chars(1200),
            generating: false,
            generate_elapsed_secs: 0.0,
            status_banner: None,

            manifest_input: TextInputState::new("manifest.json（声明式液态玻璃布局协议）")
                .with_max_chars(32_768),
            logic_input: TextInputState::new("logic.js（QuickJS ES2020 渲染与交互脚本）")
                .with_max_chars(32_768),
            draft_meta: WidgetMeta::default(),
            perm_system_sw: LumeSwitch::new(false),
            perm_clip_sw: LumeSwitch::new(false),
            perm_net_sw: LumeSwitch::new(false),
            perm_system_user_touched: false,
            code_expanded: false,

            preview_manifest: None,
            preview_state: json!({}),
            preview_storage: json!({}),
            validation_error: None,

            left_scroll: ScrollView::default(),
            right_scroll: ScrollView::default(),
            delete_confirm: None,

            focused: None,
            hovered: None,
            last_bounds: Rect::ZERO,
            last_viewport: Rect::ZERO,

            prompt_rect: Rect::ZERO,
            btn_generate_rect: Rect::ZERO,
            btn_cancel_rect: Rect::ZERO,
            btn_ai_settings_rect: Rect::ZERO,
            btn_copy_prompt_rect: Rect::ZERO,
            btn_import_clip_rect: Rect::ZERO,
            btn_import_file_rect: Rect::ZERO,

            left_list_viewport: Rect::ZERO,
            link_go_widgets_rect: Rect::ZERO,
            pkg_card_rects: Vec::new(),
            pkg_switch_rects: Vec::new(),

            right_viewport: Rect::ZERO,
            btn_save_desktop_rect: Rect::ZERO,
            btn_save_only_rect: Rect::ZERO,
            btn_export_rect: Rect::ZERO,
            btn_delete_rect: Rect::ZERO,
            preview_stage_rect: Rect::ZERO,
            preview_button_hits: Vec::new(),
            perm_system_rect: Rect::ZERO,
            perm_clip_rect: Rect::ZERO,
            perm_net_rect: Rect::ZERO,
            code_toggle_rect: Rect::ZERO,
            manifest_rect: Rect::ZERO,
            logic_rect: Rect::ZERO,
            btn_validate_code_rect: Rect::ZERO,

            modal_card_rect: Rect::ZERO,
            modal_confirm_rect: Rect::ZERO,
            modal_cancel_rect: Rect::ZERO,
        }
    }

    // -----------------------------------------------------------------------
    // Shell State Sync APIs
    // -----------------------------------------------------------------------

    pub fn set_packages(&mut self, packages: Vec<CustomWidgetPackage>) {
        self.packages = packages;
        self.pkg_switches = self
            .packages
            .iter()
            .map(|p| LumeSwitch::new(p.meta.enabled))
            .collect();

        if let Some(sel) = self.selected_pkg_id.clone() {
            if let Some(idx) = self.packages.iter().position(|p| p.id == sel) {
                self.select_package_index(idx);
                return;
            }
            self.selected_pkg_id = None;
        }
        if self.preview_manifest.is_none() && !self.packages.is_empty() {
            self.select_package_index(0);
        }
    }

    pub fn set_ai_key_configured(&mut self, configured: bool) {
        self.ai_key_configured = configured;
    }

    pub fn on_generate_started(&mut self) {
        self.generating = true;
        self.generate_elapsed_secs = 0.0;
        self.status_banner = Some((
            StatusTone::Busy,
            "AI 正在生成协议与 QuickJS 脚本，并自动沙箱试运行校验…".to_string(),
        ));
    }

    pub fn on_generate_finished(&mut self, result: Result<AiWidgetGenerateResult, String>) {
        self.generating = false;
        match result {
            Ok(gen_res) => {
                self.selected_pkg_id = None;
                self.apply_dry_run_ok(gen_res.preview, WidgetMeta::default());
                let suffix = if gen_res.self_repaired {
                    "（已自动触发 1 次 AI 自修复并通过沙箱校验）"
                } else {
                    "（已通过协议校验与 QuickJS 沙箱试运行）"
                };
                self.status_banner = Some((
                    StatusTone::Ok,
                    format!("生成成功：{suffix}，可直接点击右侧「保存并贴桌面」。"),
                ));
            }
            Err(err) => {
                self.status_banner = Some((StatusTone::Err, format!("AI 生成失败：{err}")));
            }
        }
    }

    pub fn apply_imported_bundle(
        &mut self,
        result: Result<DryRunPreviewResult, String>,
        source_label: &str,
    ) {
        match result {
            Ok(dry) => {
                self.selected_pkg_id = None;
                self.apply_dry_run_ok(dry, WidgetMeta::default());
                self.status_banner = Some((
                    StatusTone::Ok,
                    format!("已从{source_label}导入并通过 QuickJS 试运行，可直接保存使用。"),
                ));
            }
            Err(err) => {
                self.validation_error = Some(err.clone());
                self.code_expanded = true;
                self.status_banner = Some((StatusTone::Err, format!("{source_label}导入失败：{err}")));
            }
        }
    }

    pub fn on_package_saved(&mut self, pkg: CustomWidgetPackage) {
        let saved_id = pkg.id.clone();
        if let Some(pos) = self.packages.iter().position(|p| p.id == saved_id) {
            self.packages[pos] = pkg.clone();
            if let Some(sw) = self.pkg_switches.get_mut(pos) {
                sw.set_checked(pkg.meta.enabled);
            }
        } else {
            self.packages.insert(0, pkg.clone());
            self.pkg_switches.insert(0, LumeSwitch::new(pkg.meta.enabled));
        }
        self.selected_pkg_id = Some(saved_id);
        self.draft_meta = pkg.meta.clone();
        self.sync_perm_switches_from_meta();
        self.status_banner = Some((
            StatusTone::Ok,
            if pkg.meta.enabled {
                format!("已保存「{}」并贴到桌面。", pkg.manifest.name)
            } else {
                format!("已保存「{}」到桌面组件库。", pkg.manifest.name)
            },
        ));
    }

    pub fn on_package_deleted(&mut self, id: &str) {
        if let Some(pos) = self.packages.iter().position(|p| p.id == id) {
            self.packages.remove(pos);
            if pos < self.pkg_switches.len() {
                self.pkg_switches.remove(pos);
            }
        }
        if self.delete_confirm.as_ref().is_some_and(|d| d.id == id) {
            self.delete_confirm = None;
        }
        if self.selected_pkg_id.as_deref() == Some(id) {
            self.selected_pkg_id = None;
            if !self.packages.is_empty() {
                self.select_package_index(0);
            } else {
                self.preview_manifest = None;
                self.preview_state = json!({});
                self.preview_storage = json!({});
                self.validation_error = None;
                self.manifest_input.clear();
                self.logic_input.clear();
                self.draft_meta = WidgetMeta::default();
                self.sync_perm_switches_from_meta();
            }
        }
        self.status_banner = Some((StatusTone::Ok, format!("已删除自定义组件 `{id}`。")));
    }

    // -----------------------------------------------------------------------
    // Overlay, Animation, Focus & IME APIs
    // -----------------------------------------------------------------------

    pub fn has_open_overlay(&self) -> bool {
        self.delete_confirm.is_some()
    }

    pub fn is_dragging(&self) -> bool {
        self.left_scroll.dragging_thumb
            || self.right_scroll.dragging_thumb
            || self.active_text_input().is_some_and(|i| i.dragging_select)
    }

    pub fn is_generating(&self) -> bool {
        self.generating
    }

    pub fn has_active_animations(&self) -> bool {
        self.generating
            || self.left_scroll.scroll_y != self.left_scroll.target_y
            || self.right_scroll.scroll_y != self.right_scroll.target_y
            || self.perm_system_sw.anim_t != if self.perm_system_sw.checked { 1.0 } else { 0.0 }
            || self.perm_clip_sw.anim_t != if self.perm_clip_sw.checked { 1.0 } else { 0.0 }
            || self.perm_net_sw.anim_t != if self.perm_net_sw.checked { 1.0 } else { 0.0 }
            || self.pkg_switches.iter().any(|sw| {
                let target = if sw.checked { 1.0 } else { 0.0 };
                (sw.anim_t - target).abs() > 0.002
            })
    }

    pub fn step_animations(&mut self, dt: f32) -> bool {
        let dt = dt.max(0.0);
        let mut active = false;
        if self.generating {
            self.generate_elapsed_secs += dt;
            active = true;
        }
        if self.left_scroll.step_animation(dt) {
            active = true;
        }
        if self.right_scroll.step_animation(dt) {
            active = true;
        }
        if self.perm_system_sw.step(dt) {
            active = true;
        }
        if self.perm_clip_sw.step(dt) {
            active = true;
        }
        if self.perm_net_sw.step(dt) {
            active = true;
        }
        for sw in &mut self.pkg_switches {
            if sw.step(dt) {
                active = true;
            }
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
            FocusTarget::Prompt => Some(&self.prompt_input),
            FocusTarget::ManifestCode if self.code_expanded => Some(&self.manifest_input),
            FocusTarget::LogicCode if self.code_expanded => Some(&self.logic_input),
            _ => None,
        }
    }

    pub fn active_text_input_mut(&mut self) -> Option<&mut TextInputState> {
        match self.focused? {
            FocusTarget::Prompt => Some(&mut self.prompt_input),
            FocusTarget::ManifestCode if self.code_expanded => Some(&mut self.manifest_input),
            FocusTarget::LogicCode if self.code_expanded => Some(&mut self.logic_input),
            _ => None,
        }
    }

    pub fn active_text_input_rect(&self) -> Option<Rect> {
        match self.focused? {
            FocusTarget::Prompt => Some(self.prompt_rect),
            FocusTarget::ManifestCode if self.code_expanded => Some(self.manifest_rect),
            FocusTarget::LogicCode if self.code_expanded => Some(self.logic_rect),
            _ => None,
        }
    }

    pub fn clear_focus(&mut self) {
        self.focused = None;
        self.prompt_input.focused = false;
        self.manifest_input.focused = false;
        self.logic_input.focused = false;
    }

    // -----------------------------------------------------------------------
    // Pointer, Wheel, Keyboard & IME Input
    // -----------------------------------------------------------------------

    pub fn cursor_at(&self, px: f32, py: f32) -> ShellCursor {
        if self.delete_confirm.is_some() {
            if self.modal_confirm_rect.contains(px, py) || self.modal_cancel_rect.contains(px, py) {
                return ShellCursor::Hand;
            }
            return ShellCursor::Arrow;
        }
        if self.prompt_rect.contains(px, py)
            || (self.code_expanded
                && (self.manifest_rect.contains(px, py) || self.logic_rect.contains(px, py)))
        {
            return ShellCursor::IBeam;
        }
        if self.hit_test_hover(px, py).is_some() {
            ShellCursor::Hand
        } else {
            ShellCursor::Arrow
        }
    }

    pub fn on_pointer_move(&mut self, px: f32, py: f32) -> bool {
        let mut dirty = false;
        if self.left_scroll.on_pointer_move(self.left_list_viewport, px, py) {
            dirty = true;
        }
        if self.right_scroll.on_pointer_move(self.right_viewport, px, py) {
            dirty = true;
        }
        let next = self.hit_test_hover(px, py);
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
    ) -> (bool, Vec<WidgetStudioAction>) {
        let mut actions = Vec::new();

        if let Some(confirm) = self.delete_confirm.clone() {
            if self.modal_confirm_rect.contains(px, py) {
                self.delete_confirm = None;
                actions.push(WidgetStudioAction::DeletePackage(confirm.id));
                return (true, actions);
            }
            if self.modal_cancel_rect.contains(px, py) || !self.modal_card_rect.contains(px, py) {
                self.delete_confirm = None;
                return (true, actions);
            }
            return (false, actions);
        }

        if self.left_scroll.on_pointer_down(self.left_list_viewport, px, py) {
            return (true, actions);
        }
        if self.right_scroll.on_pointer_down(self.right_viewport, px, py) {
            return (true, actions);
        }

        // Text inputs
        if self.prompt_rect.contains(px, py) {
            self.set_focus(FocusTarget::Prompt);
            self.prompt_input
                .on_pointer_down(None, self.prompt_rect, 13.0, px, py, shift);
            return (true, actions);
        }
        if self.code_expanded && self.manifest_rect.contains(px, py) {
            self.set_focus(FocusTarget::ManifestCode);
            self.manifest_input
                .on_pointer_down(None, self.manifest_rect, 12.0, px, py, shift);
            return (true, actions);
        }
        if self.code_expanded && self.logic_rect.contains(px, py) {
            self.set_focus(FocusTarget::LogicCode);
            self.logic_input
                .on_pointer_down(None, self.logic_rect, 12.0, px, py, shift);
            return (true, actions);
        }

        let had_focus = self.focused.is_some();
        self.clear_focus();

        // Top generator action row
        if self.btn_generate_rect.contains(px, py) {
            if !self.generating {
                self.trigger_generate(&mut actions);
            }
            return (true, actions);
        }
        if self.generating && self.btn_cancel_rect.contains(px, py) {
            self.generating = false;
            self.status_banner = Some((StatusTone::Err, "已取消本次 AI 生成。".to_string()));
            actions.push(WidgetStudioAction::CancelGenerate);
            return (true, actions);
        }
        if self.btn_ai_settings_rect.contains(px, py) {
            actions.push(WidgetStudioAction::OpenAiSettings);
            return (true, actions);
        }
        if self.btn_copy_prompt_rect.contains(px, py) {
            let prompt = build_web_ai_user_prompt(self.prompt_input.text.trim());
            actions.push(WidgetStudioAction::CopyWebPrompt(prompt));
            return (true, actions);
        }
        if self.btn_import_clip_rect.contains(px, py) {
            actions.push(WidgetStudioAction::ImportFromClipboard);
            return (true, actions);
        }
        if self.btn_import_file_rect.contains(px, py) {
            actions.push(WidgetStudioAction::ImportDpWidgetFile);
            return (true, actions);
        }

        // Left column: go to Beauty Widgets link + package list
        if self.link_go_widgets_rect.contains(px, py) {
            actions.push(WidgetStudioAction::GoToBeautyWidgets);
            return (true, actions);
        }
        if self.left_list_viewport.contains(px, py) {
            for (idx, sw_rect) in self.pkg_switch_rects.iter().enumerate() {
                if sw_rect.contains(px, py) {
                    if let (Some(pkg), Some(sw)) =
                        (self.packages.get_mut(idx), self.pkg_switches.get_mut(idx))
                    {
                        let next_enabled = sw.toggle();
                        pkg.meta.enabled = next_enabled;
                        if self.selected_pkg_id.as_deref() == Some(pkg.id.as_str()) {
                            self.draft_meta.enabled = next_enabled;
                        }
                        actions.push(WidgetStudioAction::TogglePackageEnabled {
                            id: pkg.id.clone(),
                            enabled: next_enabled,
                        });
                    }
                    return (true, actions);
                }
            }
            for (idx, card_rect) in self.pkg_card_rects.iter().enumerate() {
                if card_rect.contains(px, py) {
                    self.select_package_index(idx);
                    return (true, actions);
                }
            }
        }

        // Right column actions
        if self.right_viewport.contains(px, py) {
            if self.btn_save_desktop_rect.contains(px, py) {
                self.trigger_save(true, &mut actions);
                return (true, actions);
            }
            if self.btn_save_only_rect.contains(px, py) {
                self.trigger_save(false, &mut actions);
                return (true, actions);
            }
            if self.btn_export_rect.contains(px, py) {
                if let Some(pkg) = self.selected_package().cloned() {
                    actions.push(WidgetStudioAction::ExportDpWidgetFile(pkg));
                } else {
                    actions.push(WidgetStudioAction::Toast {
                        msg: "请先保存当前小工具，再导出 .dpwidget 分享包。".to_string(),
                        kind: ToastKind::Warning,
                    });
                }
                return (true, actions);
            }
            if self.selected_pkg_id.is_some() && self.btn_delete_rect.contains(px, py) {
                if let Some(pkg) = self.selected_package() {
                    self.delete_confirm = Some(DeleteConfirmState {
                        id: pkg.id.clone(),
                        name: pkg.manifest.name.clone(),
                    });
                }
                return (true, actions);
            }

            // Interactive preview buttons -> live QuickJS dry_run_action
            for hit in self.preview_button_hits.clone() {
                if hit.rect.contains(px, py) {
                    if let Some(manifest) = self.preview_manifest.clone() {
                        match dry_run_action(
                            &manifest,
                            &self.logic_input.text,
                            &mut self.preview_storage,
                            &hit.action,
                            &hit.payload,
                        ) {
                            Ok(next_state) => {
                                self.preview_state = next_state;
                                self.validation_error = None;
                            }
                            Err(err) => {
                                self.validation_error = Some(err.clone());
                                actions.push(WidgetStudioAction::Toast {
                                    msg: format!("预览交互失败：{err}"),
                                    kind: ToastKind::Error,
                                });
                            }
                        }
                    }
                    return (true, actions);
                }
            }

            // Permission gate switches
            if self.perm_system_rect.contains(px, py) {
                self.draft_meta.grant_system_stats = self.perm_system_sw.toggle();
                self.perm_system_user_touched = true;
                return (true, actions);
            }
            if self.perm_clip_rect.contains(px, py) {
                self.draft_meta.grant_clipboard_read = self.perm_clip_sw.toggle();
                return (true, actions);
            }
            if self.perm_net_rect.contains(px, py) {
                self.draft_meta.grant_network = self.perm_net_sw.toggle();
                return (true, actions);
            }

            // Collapsible code section
            if self.code_toggle_rect.contains(px, py) {
                self.code_expanded = !self.code_expanded;
                return (true, actions);
            }
            if self.code_expanded && self.btn_validate_code_rect.contains(px, py) {
                self.revalidate_code_draft(&mut actions);
                return (true, actions);
            }
        }

        (had_focus, actions)
    }

    pub fn on_pointer_up(&mut self) -> bool {
        let mut dirty = false;
        if self.left_scroll.dragging_thumb {
            self.left_scroll.on_pointer_up();
            dirty = true;
        }
        if self.right_scroll.dragging_thumb {
            self.right_scroll.on_pointer_up();
            dirty = true;
        }
        self.prompt_input.on_pointer_up();
        self.manifest_input.on_pointer_up();
        self.logic_input.on_pointer_up();
        dirty
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let mut dirty = self.hovered.take().is_some();
        if self.left_scroll.dragging_thumb {
            self.left_scroll.on_pointer_up();
            dirty = true;
        }
        if self.right_scroll.dragging_thumb {
            self.right_scroll.on_pointer_up();
            dirty = true;
        }
        dirty
    }

    pub fn on_wheel(&mut self, delta_lines: f32, px: f32, py: f32) -> bool {
        if self.delete_confirm.is_some() {
            return false;
        }
        if self.left_list_viewport.contains(px, py) && self.left_scroll.is_scrollable() {
            self.left_scroll.on_wheel(delta_lines);
            return true;
        }
        if self.right_viewport.contains(px, py) && self.right_scroll.is_scrollable() {
            self.right_scroll.on_wheel(delta_lines);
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
    ) -> (bool, Vec<WidgetStudioAction>) {
        let mut actions = Vec::new();
        if let Some(confirm) = self.delete_confirm.clone() {
            if vk == VK_ESCAPE.0 {
                self.delete_confirm = None;
                return (true, actions);
            }
            if vk == VK_RETURN.0 {
                self.delete_confirm = None;
                actions.push(WidgetStudioAction::DeletePackage(confirm.id));
                return (true, actions);
            }
            return (false, actions);
        }

        if let Some(focus) = self.focused {
            if focus == FocusTarget::Prompt && ctrl && vk == VK_RETURN.0 {
                if !self.generating {
                    self.trigger_generate(&mut actions);
                }
                return (true, actions);
            }
            if let Some(inp) = self.active_text_input_mut() {
                if inp.handle_key_down(vk, ctrl, shift, hwnd) {
                    return (true, actions);
                }
            }
        }
        (false, actions)
    }

    pub fn on_char(&mut self, wparam: usize) -> bool {
        if self.delete_confirm.is_some() {
            return false;
        }
        if let Some(inp) = self.active_text_input_mut() {
            return inp.handle_wm_char(wparam);
        }
        false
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
        let Some(rect) = self.active_text_input_rect() else {
            return false;
        };
        let Some(inp) = self.active_text_input_mut() else {
            return false;
        };
        inp.handle_ime_composition(hwnd, lparam, rect, dpi)
    }

    pub fn on_ime_end(&mut self) {
        if let Some(inp) = self.active_text_input_mut() {
            inp.handle_ime_end();
        }
    }

    // -----------------------------------------------------------------------
    // Painting
    // -----------------------------------------------------------------------

    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        bounds: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        self.last_bounds = bounds;
        if bounds.is_empty() {
            return;
        }

        let top_h: f32 = if self.status_banner.is_some() {
            212.0
        } else {
            174.0
        };
        let top_rect = Rect::new(bounds.x, bounds.y, bounds.w, top_h.min(bounds.h));
        self.paint_generator_card(painter, top_rect, mode, palette);

        let bottom_y = top_rect.bottom() + 14.0;
        let bottom_h = (bounds.bottom() - bottom_y).max(0.0);
        if bottom_h < 40.0 {
            return;
        }

        let left_w = LEFT_COL_WIDTH.min((bounds.w - COL_GAP) * 0.42).max(200.0);
        let left_rect = Rect::new(bounds.x, bottom_y, left_w, bottom_h);
        let right_rect = Rect::new(
            left_rect.right() + COL_GAP,
            bottom_y,
            (bounds.right() - left_rect.right() - COL_GAP).max(160.0),
            bottom_h,
        );

        self.paint_left_packages_card(painter, left_rect, mode, palette);
        self.paint_right_preview_card(painter, right_rect, mode, palette);
    }

    pub fn paint_overlay(
        &mut self,
        painter: &mut FramePainter<'_>,
        viewport: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        self.last_viewport = viewport;
        let Some(confirm) = self.delete_confirm.clone() else {
            self.modal_card_rect = Rect::ZERO;
            self.modal_confirm_rect = Rect::ZERO;
            self.modal_cancel_rect = Rect::ZERO;
            return;
        };

        painter.fill_rect(viewport, Color::from_rgba(0, 0, 0, 174));

        let card_w = 400.0_f32.min(viewport.w - 32.0).max(260.0);
        let card_h = 186.0_f32;
        let card = Rect::new(
            (viewport.x + (viewport.w - card_w) * 0.5).round(),
            (viewport.y + (viewport.h - card_h) * 0.5).round(),
            card_w,
            card_h,
        );
        self.modal_card_rect = card;

        painter.draw_soft_shadow(card, 18.0, palette.shadow_color, 18.0, 6.0);
        LumeCard::paint(painter, card, mode, palette, CardLevel::Outer, false);

        let title_rect = Rect::new(card.x + 20.0, card.y + 18.0, card.w - 40.0, 24.0);
        painter.draw_text(
            "确认删除自定义小工具",
            title_rect,
            TextStyle::new(15.5)
                .with_weight(FontWeight::SemiBold)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );

        let body_rect = Rect::new(card.x + 20.0, card.y + 52.0, card.w - 40.0, 62.0);
        let body = format!(
            "将永久删除「{}」（ID: {}）及其本地存储数据，桌面已启用实例也会同步移除。此操作不可撤销。",
            confirm.name, confirm.id
        );
        painter.draw_text(
            &body,
            body_rect,
            TextStyle::new(12.5)
                .with_wrap(true)
                .with_valign(VerticalAlign::Top),
            palette.fg_secondary,
        );

        let btn_h = 34.0;
        let btn_y = card.bottom() - 18.0 - btn_h;
        let confirm_w = 96.0;
        let cancel_w = 78.0;
        self.modal_confirm_rect = Rect::new(card.right() - 20.0 - confirm_w, btn_y, confirm_w, btn_h);
        self.modal_cancel_rect =
            Rect::new(self.modal_confirm_rect.x - 10.0 - cancel_w, btn_y, cancel_w, btn_h);

        LumeButton::paint(
            painter,
            self.modal_cancel_rect,
            "取消",
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.hovered == Some(HoverTarget::ModalCancel),
                pressed: false,
                disabled: false,
            },
            palette,
        );
        LumeButton::paint(
            painter,
            self.modal_confirm_rect,
            "确认删除",
            ButtonVariant::Danger,
            false,
            ButtonState {
                hovered: self.hovered == Some(HoverTarget::ModalConfirm),
                pressed: false,
                disabled: false,
            },
            palette,
        );
    }

    // -----------------------------------------------------------------------
    // Private Paint Sections
    // -----------------------------------------------------------------------

    fn paint_generator_card(
        &mut self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, rect, mode, palette, CardLevel::Outer, false);

        let inner = rect.inset(CARD_PAD, 14.0);
        // Header row
        let badge_label = "QuickJS 隔离沙箱就绪";
        let badge_w = estimate_label_width(badge_label, 11.0) + 20.0;
        let badge_rect = Rect::new(inner.right() - badge_w, inner.y, badge_w, 22.0);
        let title_rect = Rect::new(inner.x, inner.y, (badge_rect.x - inner.x - 10.0).max(40.0), 22.0);
        painter.draw_text(
            "一句话出工具（液态玻璃桌面小工具）",
            title_rect,
            TextStyle::new(15.0)
                .with_weight(FontWeight::SemiBold)
                .with_valign(VerticalAlign::Center)
                .with_wrap(false)
                .with_ellipsis(true),
            palette.fg_primary,
        );
        paint_monochrome_badge(painter, badge_rect, badge_label, palette, false);

        // Prompt multiline input
        self.prompt_rect = Rect::new(inner.x, inner.y + 30.0, inner.w, 64.0);
        paint_multiline_input_box(
            painter,
            &self.prompt_input,
            self.prompt_rect,
            palette,
            13.0,
            self.hovered == Some(HoverTarget::InputPrompt),
        );

        // Action row
        let row_y = self.prompt_rect.bottom() + 10.0;
        let btn_h = 34.0;
        let mut x = inner.x;

        let gen_label = if self.generating {
            format!("生成中 ({}s)…", self.generate_elapsed_secs.floor() as u32)
        } else {
            "一键 AI 生成".to_string()
        };
        let gen_w = (estimate_label_width(&gen_label, 12.5) + 28.0).max(114.0);
        self.btn_generate_rect = Rect::new(x, row_y, gen_w, btn_h);
        LumeButton::paint(
            painter,
            self.btn_generate_rect,
            &gen_label,
            ButtonVariant::Primary,
            false,
            ButtonState {
                hovered: self.hovered == Some(HoverTarget::BtnGenerate),
                pressed: false,
                disabled: self.generating,
            },
            palette,
        );
        x = self.btn_generate_rect.right() + 8.0;

        if self.generating {
            self.btn_cancel_rect = Rect::new(x, row_y, 64.0, btn_h);
            LumeButton::paint(
                painter,
                self.btn_cancel_rect,
                "取消",
                ButtonVariant::Danger,
                false,
                ButtonState {
                    hovered: self.hovered == Some(HoverTarget::BtnCancel),
                    pressed: false,
                    disabled: false,
                },
                palette,
            );
            x = self.btn_cancel_rect.right() + 8.0;
        } else {
            self.btn_cancel_rect = Rect::ZERO;
        }

        let cfg_label = if self.ai_key_configured {
            "DeepSeek 配置"
        } else {
            "DeepSeek 配置 · 未设 Key"
        };
        let secondary_specs: [(&str, HoverTarget); 4] = [
            (cfg_label, HoverTarget::BtnAiSettings),
            ("复制 Prompt", HoverTarget::BtnCopyPrompt),
            ("剪贴板导入", HoverTarget::BtnImportClip),
            ("导入 .dpwidget", HoverTarget::BtnImportFile),
        ];
        let mut rects = [Rect::ZERO; 4];
        for (i, (lbl, hover)) in secondary_specs.iter().enumerate() {
            let bw = (estimate_label_width(lbl, 12.5) + 24.0).min((inner.right() - x).max(60.0));
            let r = Rect::new(x, row_y, bw, btn_h);
            rects[i] = r;
            LumeButton::paint(
                painter,
                r,
                lbl,
                ButtonVariant::Secondary,
                false,
                ButtonState {
                    hovered: self.hovered == Some(*hover),
                    pressed: false,
                    disabled: false,
                },
                palette,
            );
            x = r.right() + 8.0;
        }
        self.btn_ai_settings_rect = rects[0];
        self.btn_copy_prompt_rect = rects[1];
        self.btn_import_clip_rect = rects[2];
        self.btn_import_file_rect = rects[3];

        // Collapsible status banner
        if let Some((tone, msg)) = &self.status_banner {
            let banner = Rect::new(inner.x, row_y + btn_h + 10.0, inner.w, 30.0);
            let (bg, border, fg) = status_colors(*tone, palette);
            painter.fill_rounded_rect(banner, 8.0, bg);
            painter.stroke_rounded_rect(banner, 8.0, border, 1.0);
            painter.draw_text(
                msg,
                banner.inset(10.0, 0.0),
                TextStyle::new(12.0)
                    .with_weight(FontWeight::Medium)
                    .with_valign(VerticalAlign::Center)
                    .with_wrap(false)
                    .with_ellipsis(true),
                fg,
            );
        }
    }

    fn paint_left_packages_card(
        &mut self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, rect, mode, palette, CardLevel::Outer, false);

        let inner = rect.inset(14.0, 14.0);
        let link_label = "去桌面组件 →";
        let link_w = estimate_label_width(link_label, 12.0) + 10.0;
        self.link_go_widgets_rect = Rect::new(inner.right() - link_w, inner.y, link_w, 22.0);
        let title_rect = Rect::new(
            inner.x,
            inner.y,
            (self.link_go_widgets_rect.x - inner.x - 6.0).max(40.0),
            22.0,
        );
        painter.draw_text(
            &format!("我的 AI 工具 ({} 款)", self.packages.len()),
            title_rect,
            TextStyle::new(14.0)
                .with_weight(FontWeight::SemiBold)
                .with_valign(VerticalAlign::Center)
                .with_wrap(false)
                .with_ellipsis(true),
            palette.fg_primary,
        );
        painter.draw_text(
            link_label,
            self.link_go_widgets_rect,
            TextStyle::new(12.0)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Trailing)
                .with_valign(VerticalAlign::Center),
            if self.hovered == Some(HoverTarget::LinkGoWidgets) {
                palette.fg_primary
            } else {
                palette.fg_secondary
            },
        );

        let list_vp = Rect::new(
            inner.x,
            inner.y + 32.0,
            inner.w,
            (inner.h - 32.0).max(0.0),
        );
        self.left_list_viewport = list_vp;
        self.pkg_card_rects.clear();
        self.pkg_switch_rects.clear();

        if self.packages.is_empty() {
            self.left_scroll.set_bounds(list_vp.h, 0.0);
            let empty_rect = Rect::new(list_vp.x, list_vp.y + 6.0, list_vp.w, 108.0);
            LumeCard::paint(painter, empty_rect, mode, palette, CardLevel::Inner, false);
            painter.draw_text(
                "还没有自定义液态玻璃小工具\n\n在上方输入一句话想法点击「一键 AI 生成」，或从剪贴板 / .dpwidget 导入现成组件。",
                empty_rect.inset(12.0, 12.0),
                TextStyle::new(12.0)
                    .with_wrap(true)
                    .with_valign(VerticalAlign::Center),
                palette.fg_muted,
            );
            return;
        }

        let content_h = (self.packages.len() as f32) * (PKG_ROW_HEIGHT + PKG_ROW_GAP);
        self.left_scroll.set_bounds(list_vp.h, content_h);
        let scroll_y = self.left_scroll.scroll_y;
        let row_w = if self.left_scroll.is_scrollable() {
            (list_vp.w - 10.0).max(60.0)
        } else {
            list_vp.w
        };

        painter.push_clip(list_vp);
        for idx in 0..self.packages.len() {
            let y = list_vp.y + (idx as f32) * (PKG_ROW_HEIGHT + PKG_ROW_GAP) - scroll_y;
            let card_rect = Rect::new(list_vp.x, y, row_w, PKG_ROW_HEIGHT);
            self.pkg_card_rects.push(card_rect);

            let sw_x = card_rect.right() - 12.0 - LumeSwitch::WIDTH;
            let sw_y = card_rect.center_y() - LumeSwitch::HEIGHT * 0.5;
            let sw_rect = Rect::new(sw_x, sw_y, LumeSwitch::WIDTH, LumeSwitch::HEIGHT);
            self.pkg_switch_rects.push(sw_rect);

            if !card_rect.overlaps(list_vp) {
                continue;
            }

            let pkg = &self.packages[idx];
            let selected = self.selected_pkg_id.as_deref() == Some(pkg.id.as_str());
            let hovered = self.hovered == Some(HoverTarget::PkgCard(idx));
            let level = if selected {
                CardLevel::Outer
            } else {
                CardLevel::Inner
            };
            LumeCard::paint(painter, card_rect, mode, palette, level, hovered);
            if selected {
                painter.stroke_rounded_rect(
                    card_rect,
                    12.0,
                    palette.fg_primary.with_alpha(0.38),
                    1.2,
                );
            }

            let text_w = (sw_x - card_rect.x - 20.0).max(40.0);
            let name_rect = Rect::new(card_rect.x + 12.0, card_rect.y + 11.0, text_w, 20.0);
            let desc_rect = Rect::new(card_rect.x + 12.0, card_rect.y + 33.0, text_w, 20.0);
            painter.draw_text(
                &pkg.manifest.name,
                name_rect,
                TextStyle::new(13.0)
                    .with_weight(FontWeight::SemiBold)
                    .with_valign(VerticalAlign::Center)
                    .with_wrap(false)
                    .with_ellipsis(true),
                palette.fg_primary,
            );
            let desc = if pkg.manifest.description.trim().is_empty() {
                pkg.id.as_str()
            } else {
                pkg.manifest.description.as_str()
            };
            painter.draw_text(
                desc,
                desc_rect,
                TextStyle::new(11.5)
                    .with_valign(VerticalAlign::Center)
                    .with_wrap(false)
                    .with_ellipsis(true),
                palette.fg_muted,
            );

            if let Some(sw) = self.pkg_switches.get(idx) {
                sw.paint(
                    painter,
                    sw_x,
                    sw_y,
                    palette,
                    self.hovered == Some(HoverTarget::PkgSwitch(idx)),
                );
            }
        }
        painter.pop_clip();
        self.left_scroll.paint_scrollbar(painter, list_vp, palette);
    }

    fn paint_right_preview_card(
        &mut self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, rect, mode, palette, CardLevel::Outer, false);

        let inner = rect.inset(CARD_PAD, 14.0);
        self.right_viewport = inner;

        let code_extra_h = if self.code_expanded { 276.0 } else { 0.0 };
        let content_h = 34.0 + 12.0 + PREVIEW_STAGE_HEIGHT + 12.0 + 34.0 + 12.0 + 54.0 + 12.0 + 34.0 + code_extra_h + 12.0;
        self.right_scroll.set_bounds(inner.h, content_h);
        let scroll_y = self.right_scroll.scroll_y;
        let cw = if self.right_scroll.is_scrollable() {
            (inner.w - 10.0).max(120.0)
        } else {
            inner.w
        };

        painter.push_clip(inner);
        let mut y = inner.y - scroll_y;

        // 1. Header & action bar
        let title_rect = Rect::new(inner.x, y, 160.0, 32.0);
        painter.draw_text(
            "实时液态玻璃预览",
            title_rect,
            TextStyle::new(14.5)
                .with_weight(FontWeight::SemiBold)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );

        let mut rx = inner.x + cw;
        let btn_h = 32.0;
        if self.selected_pkg_id.is_some() {
            let del_w = 62.0;
            rx -= del_w;
            self.btn_delete_rect = Rect::new(rx, y, del_w, btn_h);
            LumeButton::paint(
                painter,
                self.btn_delete_rect,
                "删除",
                ButtonVariant::Danger,
                false,
                ButtonState {
                    hovered: self.hovered == Some(HoverTarget::BtnDelete),
                    pressed: false,
                    disabled: false,
                },
                palette,
            );
            rx -= 8.0;
        } else {
            self.btn_delete_rect = Rect::ZERO;
        }

        let exp_w = 62.0;
        rx -= exp_w;
        self.btn_export_rect = Rect::new(rx, y, exp_w, btn_h);
        LumeButton::paint(
            painter,
            self.btn_export_rect,
            "导出",
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.hovered == Some(HoverTarget::BtnExport),
                pressed: false,
                disabled: self.selected_pkg_id.is_none(),
            },
            palette,
        );
        rx -= 8.0;

        let save_only_w = 114.0;
        rx -= save_only_w;
        self.btn_save_only_rect = Rect::new(rx, y, save_only_w, btn_h);
        LumeButton::paint(
            painter,
            self.btn_save_only_rect,
            "保存到桌面组件",
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.hovered == Some(HoverTarget::BtnSaveOnly),
                pressed: false,
                disabled: false,
            },
            palette,
        );
        rx -= 8.0;

        let save_desk_w = 104.0;
        rx -= save_desk_w;
        self.btn_save_desktop_rect = Rect::new(rx, y, save_desk_w, btn_h);
        LumeButton::paint(
            painter,
            self.btn_save_desktop_rect,
            "保存并贴桌面",
            ButtonVariant::Primary,
            false,
            ButtonState {
                hovered: self.hovered == Some(HoverTarget::BtnSaveDesktop),
                pressed: false,
                disabled: false,
            },
            palette,
        );

        y += 44.0;

        // 2. Live Liquid-Glass Preview Stage (>= 184px)
        self.preview_stage_rect = Rect::new(inner.x, y, cw, PREVIEW_STAGE_HEIGHT);
        if let Some(manifest) = self.preview_manifest.clone() {
            self.preview_button_hits = render_widget_preview(
                painter,
                self.preview_stage_rect,
                &manifest,
                &self.preview_state,
                palette,
            );
        } else {
            self.preview_button_hits.clear();
            LumeCard::paint(
                painter,
                self.preview_stage_rect,
                mode,
                palette,
                CardLevel::Inner,
                false,
            );
            painter.draw_text(
                "尚未加载预览组件\n输入一句话由 AI 生成，或在左侧点击已有工具进行实时交互预览。",
                self.preview_stage_rect.inset(24.0, 24.0),
                TextStyle::new(12.5)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center)
                    .with_wrap(true),
                palette.fg_muted,
            );
        }
        y += PREVIEW_STAGE_HEIGHT + 12.0;

        // 3. Validation status strip
        let strip = Rect::new(inner.x, y, cw, 32.0);
        let (strip_tone, strip_msg) = if let Some(err) = &self.validation_error {
            (StatusTone::Err, format!("✗ 校验未通过：{err}"))
        } else if let Some(m) = &self.preview_manifest {
            (
                StatusTone::Ok,
                format!(
                    "✓ 协议校验 & QuickJS 试运行通过（{:.0}×{:.0} · 刷新 {}s）",
                    m.width, m.height, m.refresh_seconds
                ),
            )
        } else {
            (
                StatusTone::Busy,
                "等待生成或选择自定义小工具以启动 QuickJS 沙箱试运行。".to_string(),
            )
        };
        let (s_bg, s_border, s_fg) = status_colors(strip_tone, palette);
        painter.fill_rounded_rect(strip, 8.0, s_bg);
        painter.stroke_rounded_rect(strip, 8.0, s_border, 1.0);
        painter.draw_text(
            &strip_msg,
            strip.inset(10.0, 0.0),
            TextStyle::new(12.0)
                .with_weight(FontWeight::Medium)
                .with_valign(VerticalAlign::Center)
                .with_wrap(false)
                .with_ellipsis(true),
            s_fg,
        );
        y += 44.0;

        // 4. Permission gate row (3 LumeSwitches)
        let perm_card = Rect::new(inner.x, y, cw, 54.0);
        LumeCard::paint(painter, perm_card, mode, palette, CardLevel::Inner, false);
        let col_w = (perm_card.w - 24.0) / 3.0;
        let perm_items = [
            ("只读系统状态 (CPU/GPU/内存)", &self.perm_system_sw, HoverTarget::PermSystem),
            ("只读剪贴板", &self.perm_clip_sw, HoverTarget::PermClipboard),
            ("HTTPS 白名单联网", &self.perm_net_sw, HoverTarget::PermNetwork),
        ];
        let mut perm_rects = [Rect::ZERO; 3];
        for (i, (label, sw, hover)) in perm_items.iter().enumerate() {
            let cell = Rect::new(
                perm_card.x + 12.0 + (i as f32) * col_w,
                perm_card.y,
                col_w - 8.0,
                perm_card.h,
            );
            perm_rects[i] = cell;
            let sw_x = cell.right() - LumeSwitch::WIDTH;
            let sw_y = cell.center_y() - LumeSwitch::HEIGHT * 0.5;
            painter.draw_text(
                label,
                Rect::new(cell.x, cell.y, (sw_x - cell.x - 8.0).max(20.0), cell.h),
                TextStyle::new(11.5)
                    .with_weight(FontWeight::Medium)
                    .with_valign(VerticalAlign::Center)
                    .with_wrap(false)
                    .with_ellipsis(true),
                palette.fg_secondary,
            );
            sw.paint(painter, sw_x, sw_y, palette, self.hovered == Some(*hover));
        }
        self.perm_system_rect = perm_rects[0];
        self.perm_clip_rect = perm_rects[1];
        self.perm_net_rect = perm_rects[2];
        y += 66.0;

        // 5. Collapsible Code Section
        self.code_toggle_rect = Rect::new(inner.x, y, cw, 32.0);
        let toggle_bg = if self.hovered == Some(HoverTarget::CodeToggle) {
            palette.control_hover_bg
        } else {
            palette.control_bg
        };
        painter.fill_rounded_rect(self.code_toggle_rect, 8.0, toggle_bg);
        painter.stroke_rounded_rect(self.code_toggle_rect, 8.0, palette.card_rim, 1.0);
        let arrow = if self.code_expanded { "▾" } else { "▸" };
        painter.draw_text(
            &format!("{arrow} 查看 / 微调底层代码（manifest.json & logic.js）"),
            self.code_toggle_rect.inset(12.0, 0.0),
            TextStyle::new(12.0)
                .with_weight(FontWeight::Medium)
                .with_valign(VerticalAlign::Center),
            palette.fg_secondary,
        );
        y += 40.0;

        if self.code_expanded {
            let lbl_style = TextStyle::new(11.5)
                .with_weight(FontWeight::SemiBold)
                .with_valign(VerticalAlign::Center);
            painter.draw_text("manifest.json", Rect::new(inner.x, y, cw, 18.0), lbl_style, palette.fg_muted);
            y += 22.0;
            self.manifest_rect = Rect::new(inner.x, y, cw, 92.0);
            paint_multiline_input_box(
                painter,
                &self.manifest_input,
                self.manifest_rect,
                palette,
                12.0,
                self.hovered == Some(HoverTarget::InputManifest),
            );
            y += 100.0;

            painter.draw_text("logic.js", Rect::new(inner.x, y, cw, 18.0), lbl_style, palette.fg_muted);
            y += 22.0;
            self.logic_rect = Rect::new(inner.x, y, cw, 92.0);
            paint_multiline_input_box(
                painter,
                &self.logic_input,
                self.logic_rect,
                palette,
                12.0,
                self.hovered == Some(HoverTarget::InputLogic),
            );
            y += 100.0;

            self.btn_validate_code_rect = Rect::new(inner.x, y, 132.0, 32.0);
            LumeButton::paint(
                painter,
                self.btn_validate_code_rect,
                "校验并刷新预览",
                ButtonVariant::Secondary,
                false,
                ButtonState {
                    hovered: self.hovered == Some(HoverTarget::BtnValidateCode),
                    pressed: false,
                    disabled: false,
                },
                palette,
            );
        } else {
            self.manifest_rect = Rect::ZERO;
            self.logic_rect = Rect::ZERO;
            self.btn_validate_code_rect = Rect::ZERO;
        }

        painter.pop_clip();
        self.right_scroll.paint_scrollbar(painter, inner, palette);
    }

    // -----------------------------------------------------------------------
    // Internal Helpers
    // -----------------------------------------------------------------------

    fn selected_package(&self) -> Option<&CustomWidgetPackage> {
        let id = self.selected_pkg_id.as_deref()?;
        self.packages.iter().find(|p| p.id == id)
    }

    fn select_package_index(&mut self, idx: usize) {
        let Some(pkg) = self.packages.get(idx).cloned() else {
            return;
        };
        self.selected_pkg_id = Some(pkg.id.clone());
        self.draft_meta = pkg.meta.clone();
        self.perm_system_user_touched = true;
        self.sync_perm_switches_from_meta();
        self.preview_storage = serde_json::from_str(&pkg.meta.storage_json)
            .ok()
            .filter(|v: &Value| v.is_object())
            .unwrap_or_else(|| json!({}));

        match validate_and_dry_run(&pkg.manifest_json, &pkg.logic_js) {
            Ok(dry) => {
                self.manifest_input.set_text(&dry.normalized_manifest_json);
                self.logic_input.set_text(&dry.logic_js);
                self.preview_manifest = Some(dry.manifest);
                self.preview_state = dry.state;
                self.validation_error = None;
            }
            Err(err) => {
                self.manifest_input.set_text(&pkg.manifest_json);
                self.logic_input.set_text(&pkg.logic_js);
                self.preview_manifest = Some(pkg.manifest);
                self.preview_state = json!({});
                self.validation_error = Some(err);
            }
        }
    }

    fn apply_dry_run_ok(&mut self, dry: DryRunPreviewResult, mut meta: WidgetMeta) {
        if dry.manifest.permissions.system_stats {
            meta.grant_system_stats = true;
        }
        self.draft_meta = meta;
        self.perm_system_user_touched = false;
        self.sync_perm_switches_from_meta();
        self.manifest_input.set_text(&dry.normalized_manifest_json);
        self.logic_input.set_text(&dry.logic_js);
        self.preview_manifest = Some(dry.manifest);
        self.preview_state = dry.state;
        self.preview_storage = json!({});
        self.validation_error = None;
    }

    fn sync_perm_switches_from_meta(&mut self) {
        self.perm_system_sw
            .set_checked_immediate(self.draft_meta.grant_system_stats);
        self.perm_clip_sw
            .set_checked_immediate(self.draft_meta.grant_clipboard_read);
        self.perm_net_sw
            .set_checked_immediate(self.draft_meta.grant_network);
    }

    fn set_focus(&mut self, target: FocusTarget) {
        self.focused = Some(target);
        self.prompt_input.focused = target == FocusTarget::Prompt;
        self.manifest_input.focused = target == FocusTarget::ManifestCode;
        self.logic_input.focused = target == FocusTarget::LogicCode;
    }

    fn trigger_generate(&mut self, actions: &mut Vec<WidgetStudioAction>) {
        let prompt = self.prompt_input.text.trim().to_string();
        if prompt.is_empty() {
            actions.push(WidgetStudioAction::Toast {
                msg: "请先输入一句话工具需求，例如「喝水计数器 + 下班倒计时」。".to_string(),
                kind: ToastKind::Warning,
            });
            return;
        }
        self.on_generate_started();
        actions.push(WidgetStudioAction::GenerateWithAi { prompt });
    }

    fn revalidate_code_draft(&mut self, actions: &mut Vec<WidgetStudioAction>) {
        match validate_and_dry_run(&self.manifest_input.text, &self.logic_input.text) {
            Ok(dry) => {
                self.manifest_input.set_text(&dry.normalized_manifest_json);
                self.logic_input.set_text(&dry.logic_js);
                self.preview_manifest = Some(dry.manifest);
                self.preview_state = dry.state;
                self.validation_error = None;
                actions.push(WidgetStudioAction::Toast {
                    msg: "协议校验 & QuickJS 试运行通过，预览已刷新。".to_string(),
                    kind: ToastKind::Success,
                });
            }
            Err(err) => {
                self.validation_error = Some(err.clone());
                actions.push(WidgetStudioAction::Toast {
                    msg: format!("校验失败：{err}"),
                    kind: ToastKind::Error,
                });
            }
        }
    }

    fn trigger_save(&mut self, enable_on_desktop: bool, actions: &mut Vec<WidgetStudioAction>) {
        if self.manifest_input.text.trim().is_empty() {
            actions.push(WidgetStudioAction::Toast {
                msg: "请先生成、导入或选择一个小工具后再保存。".to_string(),
                kind: ToastKind::Warning,
            });
            return;
        }
        match validate_and_dry_run(&self.manifest_input.text, &self.logic_input.text) {
            Ok(dry) => {
                let mut meta = self.draft_meta.clone();
                if self.selected_pkg_id.is_none()
                    && !self.perm_system_user_touched
                    && dry.manifest.permissions.system_stats
                {
                    meta.grant_system_stats = true;
                    self.draft_meta.grant_system_stats = true;
                    self.perm_system_sw.set_checked(true);
                }
                if let Ok(storage_str) = serde_json::to_string(&self.preview_storage) {
                    meta.storage_json = storage_str;
                }
                self.manifest_input.set_text(&dry.normalized_manifest_json);
                self.logic_input.set_text(&dry.logic_js);
                self.preview_manifest = Some(dry.manifest);
                self.preview_state = dry.state;
                self.validation_error = None;
                actions.push(WidgetStudioAction::SavePackage {
                    manifest_json: dry.normalized_manifest_json,
                    logic_js: dry.logic_js,
                    meta,
                    enable_on_desktop,
                });
            }
            Err(err) => {
                self.validation_error = Some(err.clone());
                self.code_expanded = true;
                actions.push(WidgetStudioAction::Toast {
                    msg: format!("保存前校验未通过：{err}"),
                    kind: ToastKind::Error,
                });
            }
        }
    }

    fn hit_test_hover(&self, px: f32, py: f32) -> Option<HoverTarget> {
        if self.delete_confirm.is_some() {
            if self.modal_confirm_rect.contains(px, py) {
                return Some(HoverTarget::ModalConfirm);
            }
            if self.modal_cancel_rect.contains(px, py) {
                return Some(HoverTarget::ModalCancel);
            }
            return None;
        }

        if self.prompt_rect.contains(px, py) {
            return Some(HoverTarget::InputPrompt);
        }
        if self.btn_generate_rect.contains(px, py) {
            return Some(HoverTarget::BtnGenerate);
        }
        if self.generating && self.btn_cancel_rect.contains(px, py) {
            return Some(HoverTarget::BtnCancel);
        }
        if self.btn_ai_settings_rect.contains(px, py) {
            return Some(HoverTarget::BtnAiSettings);
        }
        if self.btn_copy_prompt_rect.contains(px, py) {
            return Some(HoverTarget::BtnCopyPrompt);
        }
        if self.btn_import_clip_rect.contains(px, py) {
            return Some(HoverTarget::BtnImportClip);
        }
        if self.btn_import_file_rect.contains(px, py) {
            return Some(HoverTarget::BtnImportFile);
        }
        if self.link_go_widgets_rect.contains(px, py) {
            return Some(HoverTarget::LinkGoWidgets);
        }
        if self.left_list_viewport.contains(px, py) {
            for (i, r) in self.pkg_switch_rects.iter().enumerate() {
                if r.contains(px, py) {
                    return Some(HoverTarget::PkgSwitch(i));
                }
            }
            for (i, r) in self.pkg_card_rects.iter().enumerate() {
                if r.contains(px, py) {
                    return Some(HoverTarget::PkgCard(i));
                }
            }
        }
        if self.right_viewport.contains(px, py) {
            if self.btn_save_desktop_rect.contains(px, py) {
                return Some(HoverTarget::BtnSaveDesktop);
            }
            if self.btn_save_only_rect.contains(px, py) {
                return Some(HoverTarget::BtnSaveOnly);
            }
            if self.btn_export_rect.contains(px, py) {
                return Some(HoverTarget::BtnExport);
            }
            if self.selected_pkg_id.is_some() && self.btn_delete_rect.contains(px, py) {
                return Some(HoverTarget::BtnDelete);
            }
            for (i, hit) in self.preview_button_hits.iter().enumerate() {
                if hit.rect.contains(px, py) {
                    return Some(HoverTarget::PreviewBtn(i));
                }
            }
            if self.perm_system_rect.contains(px, py) {
                return Some(HoverTarget::PermSystem);
            }
            if self.perm_clip_rect.contains(px, py) {
                return Some(HoverTarget::PermClipboard);
            }
            if self.perm_net_rect.contains(px, py) {
                return Some(HoverTarget::PermNetwork);
            }
            if self.code_toggle_rect.contains(px, py) {
                return Some(HoverTarget::CodeToggle);
            }
            if self.code_expanded {
                if self.manifest_rect.contains(px, py) {
                    return Some(HoverTarget::InputManifest);
                }
                if self.logic_rect.contains(px, py) {
                    return Some(HoverTarget::InputLogic);
                }
                if self.btn_validate_code_rect.contains(px, py) {
                    return Some(HoverTarget::BtnValidateCode);
                }
            }
        }
        None
    }
}

fn status_colors(tone: StatusTone, palette: &ThemePalette) -> (Color, Color, Color) {
    let is_light = palette.is_light();
    match tone {
        StatusTone::Busy => {
            if is_light {
                (
                    Color::from_rgba(24, 26, 32, 12),
                    Color::from_rgba(24, 26, 32, 26),
                    palette.fg_secondary,
                )
            } else {
                (
                    Color::from_rgba(255, 255, 255, 14),
                    Color::from_rgba(255, 255, 255, 28),
                    palette.fg_secondary,
                )
            }
        }
        StatusTone::Ok => (
            palette.fg_success.with_alpha(if is_light { 0.10 } else { 0.14 }),
            palette.fg_success.with_alpha(0.32),
            palette.fg_success,
        ),
        StatusTone::Err => {
            let err_fg = if is_light {
                Color::from_rgb(0xC2, 0x3B, 0x3B)
            } else {
                Color::from_rgb(0xEE, 0x7A, 0x7A)
            };
            (
                err_fg.with_alpha(if is_light { 0.10 } else { 0.15 }),
                err_fg.with_alpha(0.36),
                err_fg,
            )
        }
    }
}

fn paint_multiline_input_box(
    painter: &mut FramePainter<'_>,
    input: &TextInputState,
    rect: Rect,
    palette: &ThemePalette,
    font_size: f32,
    hovered: bool,
) {
    if rect.is_empty() {
        return;
    }
    let radius = 10.0;
    let bg = if hovered && !input.focused {
        palette.input_bg.lerp(palette.control_hover_bg, 0.35)
    } else {
        palette.input_bg
    };
    painter.fill_rounded_rect(rect, radius, bg);
    let (border, bw) = if input.focused {
        (palette.input_focus_border, 1.5)
    } else if hovered {
        (palette.fg_muted.with_alpha(0.45), 1.0)
    } else {
        (palette.search_border, 1.0)
    };
    painter.stroke_rounded_rect(rect, radius, border, bw);

    let inner = rect.inset(INPUT_PAD_X, 8.0);
    if inner.is_empty() {
        return;
    }
    let style = TextStyle::new(font_size)
        .with_weight(FontWeight::Regular)
        .with_align(TextAlign::Leading)
        .with_valign(VerticalAlign::Top)
        .with_wrap(true)
        .with_ellipsis(true);

    let (display, _sel, _caret) = input.display_text_and_ranges();
    painter.push_clip(inner);
    if display.is_empty() {
        painter.draw_text(&input.placeholder, inner, style, palette.fg_muted);
        if input.focused && input.caret_blink_sec < 0.53 {
            painter.draw_line(
                inner.x + 1.0,
                inner.y + 1.0,
                inner.x + 1.0,
                inner.y + font_size * 1.25,
                palette.fg_primary,
                1.5,
            );
        }
    } else {
        painter.draw_text(&display, inner, style, palette.fg_primary);
        if input.focused && input.caret_blink_sec < 0.53 {
            let suffix_line = display.rsplit('\n').next().unwrap_or("");
            let caret_x = (inner.x
                + painter
                    .measure_text(suffix_line, style.with_wrap(false), inner.w, font_size * 1.5)
                    .width)
                .clamp(inner.x + 1.0, inner.right() - 1.0);
            let line_idx = display.matches('\n').count() as f32;
            let cy = (inner.y + line_idx * font_size * 1.35).min(inner.bottom() - font_size);
            painter.draw_line(
                caret_x,
                cy,
                caret_x,
                (cy + font_size * 1.2).min(inner.bottom()),
                palette.fg_primary,
                1.5,
            );
        }
    }
    painter.pop_clip();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn resolve_template_string_interpolates_dot_paths_and_arrays() {
        let state = json!({
            "user": { "name": "DeskPilot" },
            "stats": { "cpu": 42.5 },
            "items": [
                { "title": "喝水 250ml" },
                { "title": "站立拉伸" }
            ]
        });
        let out = preview::resolve_template_string(
            "{{user.name}} · CPU {{stats.cpu}}% · {{items.0.title}} / {{items[1].title}}{{missing.key}}",
            &state,
        );
        assert_eq!(out, "DeskPilot · CPU 42.5% · 喝水 250ml / 站立拉伸");
    }

    #[test]
    fn apply_imported_bundle_sets_preview_state_and_clears_validation_error() {
        let manifest_json = r#"{
            "schemaVersion": 1,
            "id": "water_counter",
            "name": "喝水计数",
            "width": 260,
            "height": 150,
            "layout": {
                "type": "vstack",
                "children": [
                    { "type": "text", "text": "今日 {{cups}} 杯" }
                ]
            }
        }"#;
        let logic_js = "function render(ctx) { return { cups: 5 }; }";
        let dry = validate_and_dry_run(manifest_json, logic_js).expect("dry run succeeds");

        let mut view = WidgetStudioView::new();
        view.validation_error = Some("old error".to_string());
        view.apply_imported_bundle(Ok(dry), "剪贴板");

        assert!(view.validation_error.is_none());
        assert_eq!(
            view.preview_manifest.as_ref().map(|m| m.id.as_str()),
            Some("water_counter")
        );
        assert_eq!(view.preview_state["cups"], json!(5));
    }

    #[test]
    fn delete_confirmation_overlay_gates_delete_package_action() {
        let manifest_json = r#"{
            "schemaVersion": 1,
            "id": "demo_widget",
            "name": "示例工具",
            "width": 240,
            "height": 140,
            "layout": { "type": "text", "text": "Hi" }
        }"#;
        let logic_js = "function render(ctx) { return {}; }";
        let dry = validate_and_dry_run(manifest_json, logic_js).expect("valid manifest");
        let pkg = CustomWidgetPackage {
            id: "demo_widget".to_string(),
            dir: PathBuf::from("demo_widget"),
            manifest: dry.manifest,
            manifest_json: dry.normalized_manifest_json,
            logic_js: dry.logic_js,
            meta: WidgetMeta::default(),
            modified_unix: 0,
        };

        let mut view = WidgetStudioView::new();
        view.set_packages(vec![pkg]);
        view.delete_confirm = Some(DeleteConfirmState {
            id: "demo_widget".to_string(),
            name: "示例工具".to_string(),
        });
        assert!(view.has_open_overlay());

        // Escape cancels without emitting DeletePackage.
        let (dirty_esc, acts_esc) = view.on_key_down(VK_ESCAPE.0, false, false, HWND::default());
        assert!(dirty_esc);
        assert!(acts_esc.is_empty());
        assert!(!view.has_open_overlay());

        // Re-open and press Enter -> emits DeletePackage("demo_widget").
        view.delete_confirm = Some(DeleteConfirmState {
            id: "demo_widget".to_string(),
            name: "示例工具".to_string(),
        });
        let (dirty_ent, acts_ent) = view.on_key_down(VK_RETURN.0, false, false, HWND::default());
        assert!(dirty_ent);
        assert!(!view.has_open_overlay());
        assert_eq!(acts_ent.len(), 1);
        assert!(matches!(
            &acts_ent[0],
            WidgetStudioAction::DeletePackage(id) if id == "demo_widget"
        ));
    }
}
