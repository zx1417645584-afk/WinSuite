//! Group 5 Settings Sections (`theme` and `autowatch`).
//!
//! Implements:
//! - Section 12 (`theme`): Console Monochrome Obsidian / Liquid Glass / Light theme switcher.
//! - Section 13 (`autowatch`): Zero-polling background desktop auto-watch daemon & DPAPI-protected AI assistant.

use crate::config_store::ConfigStore;
use crate::desktop_scan::DesktopEntry;
use crate::dpapi;
use crate::settings_view::ui::{
    ActionBtnSpec, BtnTone, CardSpec, ChoiceCardSpec, HeroSpec, HeroToggle, SectionPageSpec,
    SettingItem,
};
use crate::settings_view::{
    FIELD_AI_API_KEY, FIELD_AI_BASE_URL, FIELD_AI_MODEL, FIELD_AUTOWATCH_COOLDOWN, SectionEvent,
    SettingsAction, SettingsView,
};
use crate::theme::{Color, ThemeMode};
use crate::widgets::ToastKind;

const COOLDOWN_MIN_SEC: i32 = 3;
const COOLDOWN_MAX_SEC: i32 = 3600;
const COOLDOWN_DEFAULT_SEC: i32 = 30;

/// Builds the declarative [`SectionPageSpec`] for Group 5 sections (`theme`, `autowatch`).
pub fn build_section(
    section: &str,
    view: &SettingsView,
    store: &ConfigStore,
    _entries: &[DesktopEntry],
) -> Option<SectionPageSpec> {
    match section {
        "theme" => Some(build_theme_section(store)),
        "autowatch" => Some(build_autowatch_section(view, store)),
        _ => None,
    }
}

/// Handles user interaction events for Group 5 sections (`theme`, `autowatch`).
pub fn handle_event(
    section: &str,
    event: SectionEvent,
    view: &mut SettingsView,
    store: &mut ConfigStore,
    _entries: &[DesktopEntry],
) -> Vec<SettingsAction> {
    match section {
        "theme" => handle_theme_event(event, store),
        "autowatch" => handle_autowatch_event(event, view, store),
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// 1. Section 12: `theme` (界面外观主题)
// ---------------------------------------------------------------------------

fn normalize_theme_mode(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "lume_light" | "day" => "lume_light",
        "lume_glass" | "crystal" => "lume_glass",
        _ => "lume_dark",
    }
}

fn theme_mode_from_key(key: &str) -> ThemeMode {
    match normalize_theme_mode(key) {
        "lume_light" => ThemeMode::LumeLight,
        "lume_glass" => ThemeMode::LumeGlass,
        _ => ThemeMode::LumeDark,
    }
}

fn theme_display_name(key: &str) -> &'static str {
    match normalize_theme_mode(key) {
        "lume_light" => "浅蓝极简",
        "lume_glass" => "液态深玻",
        _ => "深空哑光",
    }
}

fn build_theme_section(store: &ConfigStore) -> SectionPageSpec {
    let active_mode = normalize_theme_mode(&store.get_str("PanelGlassMode", "lume_dark"));

    let card = CardSpec {
        title: "控制台主题风格".to_string(),
        subtitle: Some("实时切换控制台画布与卡片层次，仅影响控制台外观并自动保存".to_string()),
        items: vec![SettingItem::ChoiceGrid {
            id: "theme.mode",
            cols: 3,
            active: active_mode.to_string(),
            cards: vec![
                ChoiceCardSpec {
                    key: "lume_dark",
                    title: "深空哑光".to_string(),
                    subtitle: "沉稳低眩光暗色画布，夜间专注首选".to_string(),
                    swatch_a: Color::from_rgb(0x12, 0x13, 0x17),
                    swatch_b: Color::from_rgb(0x1C, 0x1F, 0x27),
                    rim: Color::from_rgb(0xEF, 0xEF, 0xF2),
                },
                ChoiceCardSpec {
                    key: "lume_glass",
                    title: "液态深玻".to_string(),
                    subtitle: "通透深色玻璃层次与微弱顶部高光".to_string(),
                    swatch_a: Color::from_rgb(0x17, 0x1B, 0x26),
                    swatch_b: Color::from_rgb(0x23, 0x29, 0x3A),
                    rim: Color::from_rgb(0xD8, 0xDC, 0xE6),
                },
                ChoiceCardSpec {
                    key: "lume_light",
                    title: "浅蓝极简".to_string(),
                    subtitle: "清爽日光白玉卡片与柔和灰白层次".to_string(),
                    swatch_a: Color::from_rgb(0xF2, 0xF4, 0xF8),
                    swatch_b: Color::from_rgb(0xFF, 0xFF, 0xFF),
                    rim: Color::from_rgb(0x18, 0x1A, 0x1F),
                },
            ],
        }],
    };

    SectionPageSpec {
        hero: HeroSpec {
            title: "界面外观主题".to_string(),
            subtitle: "切换 DeskPilot 控制台的深色、液态玻璃与浅色风格".to_string(),
            master_toggle: None,
            actions: Vec::new(),
        },
        conflict_banner: None,
        subtabs: None,
        cards: vec![card],
    }
}

fn handle_theme_event(event: SectionEvent, store: &mut ConfigStore) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    if let SectionEvent::ChoiceCard {
        id: "theme.mode",
        key,
    } = event
    {
        let canonical = normalize_theme_mode(key);
        store.set_str("PanelGlassMode", canonical);
        if save_store(store, &mut actions) {
            let mode = theme_mode_from_key(canonical);
            let label = theme_display_name(canonical);
            actions.push(SettingsAction::ThemeChanged(mode));
            actions.push(SettingsAction::ShowToast(
                format!("已切换控制台主题：{label}"),
                ToastKind::Success,
            ));
            actions.push(SettingsAction::SetStatus(format!("当前控制台主题：{label}")));
        }
    }
    actions
}

// ---------------------------------------------------------------------------
// 2. Section 13: `autowatch` (自动守护与 AI)
// ---------------------------------------------------------------------------

fn build_autowatch_section(view: &SettingsView, store: &ConfigStore) -> SectionPageSpec {
    let aw_enabled = store.get_bool(("AutoWatch", "Enabled"), false);
    let auto_position = store.get_bool(("AutoWatch", "AutoPositionNewIcons"), true);
    let auto_folder = store.get_bool(("AutoWatch", "AutoFolderLooseFiles"), true);
    let ai_enabled = store.get_bool(("Ai", "Enabled"), false);

    let hero_actions = if aw_enabled {
        vec![ActionBtnSpec {
            id: "autowatch.trigger",
            label: "立即执行一次检查".to_string(),
            style: BtnTone::Primary,
        }]
    } else {
        Vec::new()
    };

    let mut daemon_buttons = vec![ActionBtnSpec {
        id: "autowatch.save",
        label: "保存守护设置".to_string(),
        style: BtnTone::Primary,
    }];
    if aw_enabled {
        daemon_buttons.push(ActionBtnSpec {
            id: "autowatch.trigger_card",
            label: "立即执行一次守护检查".to_string(),
            style: BtnTone::Secondary,
        });
    }

    let summary = {
        let raw = view.runtime.daemon_summary.trim();
        if !raw.is_empty() {
            raw
        } else if aw_enabled {
            "后台守护就绪"
        } else {
            "未启动"
        }
    };

    let daemon_card = CardSpec {
        title: "后台静默自动入区守护".to_string(),
        subtitle: Some("纯事件零轮询 · 空闲 0% CPU · 0 磁盘唤醒".to_string()),
        items: vec![
            SettingItem::Toggle {
                id: "autowatch.enabled",
                title: "启用后台桌面变动自动守护".to_string(),
                subtitle: None,
                checked: aw_enabled,
                dimmed: false,
            },
            SettingItem::Toggle {
                id: "autowatch.auto_position_new_icons",
                title: "新安装软件快捷方式 / 文件夹自动排入对应分区空位".to_string(),
                subtitle: None,
                checked: auto_position,
                dimmed: false,
            },
            SettingItem::Toggle {
                id: "autowatch.auto_folder_loose_files",
                title: "散落图片 / 文档 / 压缩包超过冷静期自动归入分类文件夹".to_string(),
                subtitle: None,
                checked: auto_folder,
                dimmed: false,
            },
            SettingItem::TextInput {
                field_id: FIELD_AUTOWATCH_COOLDOWN,
                label: "新文件冷静期（秒，范围 3~3600）".to_string(),
                placeholder: "30".to_string(),
                is_password: false,
                show_secret: true,
                toggle_eye_id: None,
                action_btn: None,
                dimmed: false,
            },
            SettingItem::ActionRow {
                buttons: daemon_buttons,
            },
            SettingItem::Banner {
                text: format!("当前守护状态：{summary}"),
                positive: aw_enabled,
                action_btn: None,
            },
        ],
    };

    let ai_card = CardSpec {
        title: "可选 AI 智能分区诊断".to_string(),
        subtitle: Some("兼容 DeepSeek / Ollama / OpenAI · API Key 经 Windows DPAPI 加密落盘".to_string()),
        items: vec![
            SettingItem::Toggle {
                id: "ai.enabled",
                title: "启用 AI 助手".to_string(),
                subtitle: None,
                checked: ai_enabled,
                dimmed: false,
            },
            SettingItem::TextInput {
                field_id: FIELD_AI_BASE_URL,
                label: "API Base URL".to_string(),
                placeholder: "https://api.deepseek.com/v1".to_string(),
                is_password: false,
                show_secret: true,
                toggle_eye_id: None,
                action_btn: None,
                dimmed: false,
            },
            SettingItem::TextInput {
                field_id: FIELD_AI_MODEL,
                label: "模型名称".to_string(),
                placeholder: "deepseek-chat".to_string(),
                is_password: false,
                show_secret: true,
                toggle_eye_id: None,
                action_btn: None,
                dimmed: false,
            },
            SettingItem::TextInput {
                field_id: FIELD_AI_API_KEY,
                label: "API Key (Ollama 可留空)".to_string(),
                placeholder: "sk-...".to_string(),
                is_password: true,
                show_secret: view.show_api_key,
                toggle_eye_id: Some("ai.toggle_eye"),
                action_btn: None,
                dimmed: false,
            },
            SettingItem::ActionRow {
                buttons: vec![
                    ActionBtnSpec {
                        id: "ai.save",
                        label: "保存 AI 配置".to_string(),
                        style: BtnTone::Primary,
                    },
                    ActionBtnSpec {
                        id: "ai.diagnose",
                        label: "AI 诊断桌面混乱项".to_string(),
                        style: BtnTone::Secondary,
                    },
                ],
            },
        ],
    };

    SectionPageSpec {
        hero: HeroSpec {
            title: "自动守护与 AI".to_string(),
            subtitle: "新文件静默入区、散落归档冷静期与 AI 分区诊断接口".to_string(),
            master_toggle: Some(HeroToggle {
                id: "autowatch.master",
                label: if aw_enabled {
                    "已开启".to_string()
                } else {
                    "已关闭".to_string()
                },
                checked: aw_enabled,
            }),
            actions: hero_actions,
        },
        conflict_banner: None,
        subtabs: None,
        cards: vec![daemon_card, ai_card],
    }
}

fn handle_autowatch_event(
    event: SectionEvent,
    view: &mut SettingsView,
    store: &mut ConfigStore,
) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    match event {
        SectionEvent::Toggle {
            id: "autowatch.master" | "autowatch.enabled",
            next,
        } => {
            store.set_bool(("AutoWatch", "Enabled"), next);
            if save_store(store, &mut actions) {
                actions.push(SettingsAction::IpcDaemonAction("restart"));
                actions.push(SettingsAction::IpcRefreshTray);
                actions.push(SettingsAction::RequestRefreshRuntimeStatus);
                let label = if next { "已开启" } else { "已关闭" };
                actions.push(SettingsAction::ShowToast(
                    format!("后台自动守护{label}"),
                    ToastKind::Success,
                ));
                actions.push(SettingsAction::SetStatus(format!("后台自动守护{label}")));
            }
        }
        SectionEvent::Toggle {
            id: "autowatch.auto_position_new_icons",
            next,
        } => {
            store.set_bool(("AutoWatch", "AutoPositionNewIcons"), next);
            if save_store(store, &mut actions) {
                actions.push(SettingsAction::IpcDaemonAction("restart"));
                actions.push(SettingsAction::RequestRefreshRuntimeStatus);
                actions.push(SettingsAction::SetStatus(
                    if next {
                        "已开启新图标自动排入分区空位"
                    } else {
                        "已关闭新图标自动排入分区空位"
                    }
                    .to_string(),
                ));
            }
        }
        SectionEvent::Toggle {
            id: "autowatch.auto_folder_loose_files",
            next,
        } => {
            store.set_bool(("AutoWatch", "AutoFolderLooseFiles"), next);
            if save_store(store, &mut actions) {
                actions.push(SettingsAction::IpcDaemonAction("restart"));
                actions.push(SettingsAction::RequestRefreshRuntimeStatus);
                actions.push(SettingsAction::SetStatus(
                    if next {
                        "已开启散落文件冷静期自动归档"
                    } else {
                        "已关闭散落文件冷静期自动归档"
                    }
                    .to_string(),
                ));
            }
        }
        SectionEvent::Toggle {
            id: "ai.enabled",
            next,
        } => {
            store.set_bool(("Ai", "Enabled"), next);
            if save_store(store, &mut actions) {
                actions.push(SettingsAction::IpcSyncTranslateHotkey);
                let label = if next { "已启用" } else { "已关闭" };
                actions.push(SettingsAction::ShowToast(
                    format!("AI 助手{label}"),
                    ToastKind::Success,
                ));
                actions.push(SettingsAction::SetStatus(format!("AI 助手{label}")));
            }
        }
        SectionEvent::TextCommit {
            field_id: FIELD_AUTOWATCH_COOLDOWN,
            value,
        } => {
            commit_cooldown(&value, view, store, &mut actions, true);
        }
        SectionEvent::TextBlur {
            field_id: FIELD_AUTOWATCH_COOLDOWN,
            value,
        } => {
            commit_cooldown(&value, view, store, &mut actions, false);
        }
        SectionEvent::TextCommit {
            field_id: field_id @ (FIELD_AI_BASE_URL | FIELD_AI_MODEL | FIELD_AI_API_KEY),
            value,
        } => {
            view.set_text_value(field_id, value);
            save_ai_config(view, store, &mut actions, true);
        }
        SectionEvent::Action("autowatch.save") => {
            let enabled = store.get_bool(("AutoWatch", "Enabled"), false);
            let auto_pos = store.get_bool(("AutoWatch", "AutoPositionNewIcons"), true);
            let auto_folder = store.get_bool(("AutoWatch", "AutoFolderLooseFiles"), true);
            let clamped = parse_clamped_cooldown(view.text_value(FIELD_AUTOWATCH_COOLDOWN), store);

            view.set_text_value(FIELD_AUTOWATCH_COOLDOWN, clamped.to_string());
            store.set_bool(("AutoWatch", "Enabled"), enabled);
            store.set_bool(("AutoWatch", "AutoPositionNewIcons"), auto_pos);
            store.set_bool(("AutoWatch", "AutoFolderLooseFiles"), auto_folder);
            store.set_i32(("AutoWatch", "CooldownSeconds"), clamped);

            if save_store(store, &mut actions) {
                actions.push(SettingsAction::IpcDaemonAction("restart"));
                actions.push(SettingsAction::IpcRefreshTray);
                actions.push(SettingsAction::RequestRefreshRuntimeStatus);
                actions.push(SettingsAction::ShowToast(
                    "后台守护设置已保存".to_string(),
                    ToastKind::Success,
                ));
                actions.push(SettingsAction::SetStatus(format!(
                    "后台守护设置已保存（冷静期 {clamped} 秒）"
                )));
            }
        }
        SectionEvent::Action("autowatch.trigger" | "autowatch.trigger_card") => {
            actions.push(SettingsAction::IpcDaemonAction("trigger"));
            actions.push(SettingsAction::RequestRefreshRuntimeStatus);
            actions.push(SettingsAction::ShowToast(
                "已请求立即执行一次守护检查".to_string(),
                ToastKind::Info,
            ));
            actions.push(SettingsAction::SetStatus("已触发后台守护检查".to_string()));
        }
        SectionEvent::Action("ai.toggle_eye") => {
            view.show_api_key = !view.show_api_key;
        }
        SectionEvent::Action("ai.save") => {
            save_ai_config(view, store, &mut actions, true);
        }
        SectionEvent::Action("ai.diagnose") => {
            if save_ai_config(view, store, &mut actions, false) {
                actions.push(SettingsAction::RequestAiDiagnose);
                actions.push(SettingsAction::SetStatus(
                    "已发起 AI 桌面混乱项诊断".to_string(),
                ));
            }
        }
        _ => {}
    }
    actions
}

// ---------------------------------------------------------------------------
// 3. Shared Persistence & DPAPI Helpers
// ---------------------------------------------------------------------------

fn parse_clamped_cooldown(raw: &str, store: &ConfigStore) -> i32 {
    let fallback = store
        .get_i32(("AutoWatch", "CooldownSeconds"), COOLDOWN_DEFAULT_SEC)
        .clamp(COOLDOWN_MIN_SEC, COOLDOWN_MAX_SEC);
    raw.trim()
        .parse::<i32>()
        .map(|v| v.clamp(COOLDOWN_MIN_SEC, COOLDOWN_MAX_SEC))
        .unwrap_or(fallback)
}

fn commit_cooldown(
    raw: &str,
    view: &mut SettingsView,
    store: &mut ConfigStore,
    actions: &mut Vec<SettingsAction>,
    emit_toast: bool,
) {
    let clamped = parse_clamped_cooldown(raw, store);
    view.set_text_value(FIELD_AUTOWATCH_COOLDOWN, clamped.to_string());
    store.set_i32(("AutoWatch", "CooldownSeconds"), clamped);
    if save_store(store, actions) {
        actions.push(SettingsAction::IpcDaemonAction("cooldown"));
        actions.push(SettingsAction::RequestRefreshRuntimeStatus);
        if emit_toast {
            actions.push(SettingsAction::ShowToast(
                format!("新文件冷静期已更新为 {clamped} 秒"),
                ToastKind::Success,
            ));
        }
        actions.push(SettingsAction::SetStatus(format!(
            "新文件冷静期已设置为 {clamped} 秒"
        )));
    }
}

/// Persists AI settings while strictly enforcing Windows DPAPI encryption for `Ai.ApiKey`.
///
/// Empty keys store `""`. Non-empty keys MUST succeed via [`dpapi::protect_secret`] (`"dpapi:<base64>"`);
/// on encryption failure this aborts immediately without writing any plaintext to `store`, toasts, or status.
fn save_ai_config(
    view: &mut SettingsView,
    store: &mut ConfigStore,
    actions: &mut Vec<SettingsAction>,
    emit_toast: bool,
) -> bool {
    let enabled = store.get_bool(("Ai", "Enabled"), false);
    let base_url = view.text_value(FIELD_AI_BASE_URL).trim().to_string();
    let model = view.text_value(FIELD_AI_MODEL).trim().to_string();
    let trimmed_key = view.text_value(FIELD_AI_API_KEY).trim().to_string();

    let protected_key = if trimmed_key.is_empty() {
        String::new()
    } else {
        match dpapi::protect_secret(&trimmed_key) {
            Ok(cipher) => cipher,
            Err(_) => {
                let msg = "API Key DPAPI 加密失败，配置未保存".to_string();
                actions.push(SettingsAction::ShowToast(msg.clone(), ToastKind::Error));
                actions.push(SettingsAction::SetStatus(msg));
                return false;
            }
        }
    };

    view.set_text_value(FIELD_AI_BASE_URL, base_url.clone());
    view.set_text_value(FIELD_AI_MODEL, model.clone());

    store.set_bool(("Ai", "Enabled"), enabled);
    store.set_str(("Ai", "BaseUrl"), &base_url);
    store.set_str(("Ai", "Model"), &model);
    store.set_str(("Ai", "ApiKey"), &protected_key);

    if !save_store(store, actions) {
        return false;
    }

    actions.push(SettingsAction::IpcSyncTranslateHotkey);
    if emit_toast {
        let detail = if protected_key.is_empty() {
            "本地无 Key 模式"
        } else {
            "API Key 已通过 DPAPI 加密落盘"
        };
        actions.push(SettingsAction::ShowToast(
            format!("AI 配置已保存（{detail}）"),
            ToastKind::Success,
        ));
        actions.push(SettingsAction::SetStatus(format!("AI 配置已保存（{detail}）")));
    }
    true
}

fn save_store(store: &ConfigStore, actions: &mut Vec<SettingsAction>) -> bool {
    if let Err(err) = store.save_atomic() {
        let msg = format!("保存配置失败：{err}");
        actions.push(SettingsAction::ShowToast(msg.clone(), ToastKind::Error));
        actions.push(SettingsAction::SetStatus(msg));
        return false;
    }
    true
}

// ---------------------------------------------------------------------------
// 4. Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempStore {
        store: ConfigStore,
    }

    impl TempStore {
        fn new() -> Self {
            let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir()
                .join(format!("deskpilot_sections_system_{pid}_{seq}.json"));
            Self {
                store: ConfigStore {
                    path,
                    root: serde_json::Map::new(),
                },
            }
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.store.path);
            let tmp = PathBuf::from(format!("{}.tmp", self.store.path.display()));
            let _ = std::fs::remove_file(tmp);
        }
    }

    #[test]
    fn theme_section_normalizes_legacy_modes_and_emits_theme_changed() {
        let mut ts = TempStore::new();
        ts.store.set_str("PanelGlassMode", "day");
        let mut view = SettingsView::new(&ts.store);

        let page = build_section("theme", &view, &ts.store, &[]).expect("theme section");
        assert!(page.hero.master_toggle.is_none());
        assert_eq!(page.cards.len(), 1);
        match &page.cards[0].items[0] {
            SettingItem::ChoiceGrid {
                id,
                cols,
                cards,
                active,
            } => {
                assert_eq!(*id, "theme.mode");
                assert_eq!(*cols, 3);
                assert_eq!(cards.len(), 3);
                assert_eq!(active, "lume_light");
            }
            other => panic!("expected ChoiceGrid, got {other:?}"),
        }

        ts.store.set_str("PanelGlassMode", "crystal");
        let page2 = build_section("theme", &view, &ts.store, &[]).expect("theme section");
        if let SettingItem::ChoiceGrid { active, .. } = &page2.cards[0].items[0] {
            assert_eq!(active, "lume_glass");
        }

        let actions = handle_event(
            "theme",
            SectionEvent::ChoiceCard {
                id: "theme.mode",
                key: "lume_glass",
            },
            &mut view,
            &mut ts.store,
            &[],
        );
        assert_eq!(ts.store.get_str("PanelGlassMode", ""), "lume_glass");
        assert!(actions.contains(&SettingsAction::ThemeChanged(ThemeMode::LumeGlass)));
        assert!(actions
            .iter()
            .any(|a| matches!(a, SettingsAction::ShowToast(_, ToastKind::Success))));
        assert!(actions.iter().any(|a| matches!(a, SettingsAction::SetStatus(_))));
    }

    #[test]
    fn autowatch_conditional_trigger_buttons_and_cooldown_clamping() {
        let mut ts = TempStore::new();
        let mut view = SettingsView::new(&ts.store);

        // Disabled by default: hero trigger button & card trigger button hidden.
        let page_off = build_section("autowatch", &view, &ts.store, &[]).expect("autowatch");
        assert!(page_off.hero.actions.is_empty());
        if let SettingItem::ActionRow { buttons } = &page_off.cards[0].items[4] {
            assert_eq!(buttons.len(), 1);
        }
        if let SettingItem::Banner { text, positive, .. } = &page_off.cards[0].items[5] {
            assert_eq!(text, "当前守护状态：未启动");
            assert!(!positive);
        }

        // Toggle enabled -> trigger buttons appear.
        let toggle_actions = handle_event(
            "autowatch",
            SectionEvent::Toggle {
                id: "autowatch.enabled",
                next: true,
            },
            &mut view,
            &mut ts.store,
            &[],
        );
        assert!(ts.store.get_bool(("AutoWatch", "Enabled"), false));
        assert!(toggle_actions.contains(&SettingsAction::IpcDaemonAction("restart")));
        assert!(toggle_actions.contains(&SettingsAction::IpcRefreshTray));

        let page_on = build_section("autowatch", &view, &ts.store, &[]).expect("autowatch");
        assert_eq!(page_on.hero.actions.len(), 1);
        if let SettingItem::ActionRow { buttons } = &page_on.cards[0].items[4] {
            assert_eq!(buttons.len(), 2);
        }

        // Clamp cooldown to [3, 3600]
        let blur_actions = handle_event(
            "autowatch",
            SectionEvent::TextBlur {
                field_id: FIELD_AUTOWATCH_COOLDOWN,
                value: "99999".to_string(),
            },
            &mut view,
            &mut ts.store,
            &[],
        );
        assert_eq!(ts.store.get_i32(("AutoWatch", "CooldownSeconds"), 0), 3600);
        assert_eq!(view.text_value(FIELD_AUTOWATCH_COOLDOWN), "3600");
        assert!(blur_actions.contains(&SettingsAction::IpcDaemonAction("cooldown")));

        let commit_actions = handle_event(
            "autowatch",
            SectionEvent::TextCommit {
                field_id: FIELD_AUTOWATCH_COOLDOWN,
                value: "1".to_string(),
            },
            &mut view,
            &mut ts.store,
            &[],
        );
        assert_eq!(ts.store.get_i32(("AutoWatch", "CooldownSeconds"), 0), 3);
        assert_eq!(view.text_value(FIELD_AUTOWATCH_COOLDOWN), "3");
        assert!(commit_actions.contains(&SettingsAction::IpcDaemonAction("cooldown")));
    }

    #[test]
    fn ai_config_encrypts_api_key_with_dpapi_and_never_leaks_plaintext() {
        let mut ts = TempStore::new();
        let mut view = SettingsView::new(&ts.store);
        let secret = "sk-deepseek-unit-test-secret-9876543210";

        view.set_text_value(FIELD_AI_BASE_URL, "  https://api.deepseek.com/v1  ");
        view.set_text_value(FIELD_AI_MODEL, "  deepseek-chat  ");
        view.set_text_value(FIELD_AI_API_KEY, format!("  {secret}  "));

        let actions = handle_event(
            "autowatch",
            SectionEvent::Action("ai.save"),
            &mut view,
            &mut ts.store,
            &[],
        );
        assert!(actions.contains(&SettingsAction::IpcSyncTranslateHotkey));
        assert_eq!(
            ts.store.get_str(("Ai", "BaseUrl"), ""),
            "https://api.deepseek.com/v1"
        );
        assert_eq!(ts.store.get_str(("Ai", "Model"), ""), "deepseek-chat");

        let stored_key = ts.store.get_str(("Ai", "ApiKey"), "");
        assert!(stored_key.starts_with(dpapi::DPAPI_PREFIX));
        assert!(!stored_key.contains(secret));
        assert_eq!(
            dpapi::unprotect_secret(&stored_key).expect("decrypt"),
            secret
        );

        // Verify emitted toast/status never contain plaintext key
        for act in &actions {
            match act {
                SettingsAction::ShowToast(msg, _) | SettingsAction::SetStatus(msg) => {
                    assert!(!msg.contains(secret), "plaintext leaked into UI message");
                }
                _ => {}
            }
        }

        // Toggle eye visibility
        assert!(!view.show_api_key);
        let _ = handle_event(
            "autowatch",
            SectionEvent::Action("ai.toggle_eye"),
            &mut view,
            &mut ts.store,
            &[],
        );
        assert!(view.show_api_key);

        // Diagnose saves with DPAPI and emits RequestAiDiagnose
        let diag_actions = handle_event(
            "autowatch",
            SectionEvent::Action("ai.diagnose"),
            &mut view,
            &mut ts.store,
            &[],
        );
        assert!(diag_actions.contains(&SettingsAction::IpcSyncTranslateHotkey));
        assert!(diag_actions.contains(&SettingsAction::RequestAiDiagnose));

        // Empty key clears stored ApiKey to ""
        view.set_text_value(FIELD_AI_API_KEY, "   ");
        let _ = handle_event(
            "autowatch",
            SectionEvent::TextCommit {
                field_id: FIELD_AI_API_KEY,
                value: "   ".to_string(),
            },
            &mut view,
            &mut ts.store,
            &[],
        );
        assert_eq!(ts.store.get_str(("Ai", "ApiKey"), "nonempty"), "");
    }
}
