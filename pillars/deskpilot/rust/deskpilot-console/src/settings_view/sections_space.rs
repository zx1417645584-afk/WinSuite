//! Settings sections for Group 3 (`zones`, `quickhide`, `radial`, `clipboard`, `quicksearch`)
//! and Group 4 (`widgets`).

use crate::config_store::ConfigStore;
use crate::desktop_scan::DesktopEntry;
use crate::layout::ConsoleTab;
use crate::settings_view::ui::{
    ActionBtnSpec, BtnTone, CardSpec, ChoiceCardSpec, HeroSpec, HeroToggle, SectionPageSpec,
    SegOption, SettingItem, SliderSpec,
};
use crate::settings_view::{
    FIELD_COUNTDOWN_DATE, FIELD_COUNTDOWN_TITLE, FIELD_PHOTO_FOLDER, FIELD_WEATHER_CITY,
    SectionEvent, SettingsAction, SettingsView, apply_global_skin, canonical_global_skin,
    count_enabled_widgets, describe_material_name,
};
use crate::theme::Color;
use crate::widgets::ToastKind;

// ---------------------------------------------------------------------------
// Public Entrypoints
// ---------------------------------------------------------------------------

pub fn build_section(
    section: &str,
    view: &SettingsView,
    store: &ConfigStore,
    _entries: &[DesktopEntry],
) -> Option<SectionPageSpec> {
    match section {
        "zones" => Some(build_zones(store)),
        "quickhide" => Some(build_quickhide(store)),
        "radial" => Some(build_radial(view, store)),
        "clipboard" => Some(build_clipboard(view, store)),
        "quicksearch" => Some(build_quicksearch(view, store)),
        "widgets" => Some(build_widgets(store)),
        _ => None,
    }
}

pub fn handle_event(
    section: &str,
    event: SectionEvent,
    view: &mut SettingsView,
    store: &mut ConfigStore,
    _entries: &[DesktopEntry],
) -> Vec<SettingsAction> {
    match section {
        "zones" => handle_zones(event, store),
        "quickhide" => handle_quickhide(event, store),
        "radial" => handle_radial(event, store),
        "clipboard" => handle_clipboard(event, store),
        "quicksearch" => handle_quicksearch(event, store),
        "widgets" => handle_widgets(event, view, store),
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Shared Helpers & Monochrome Obsidian Swatch Presets
// ---------------------------------------------------------------------------

fn non_empty_or(raw: String, fallback: &str) -> String {
    if raw.trim().is_empty() {
        fallback.to_string()
    } else {
        raw
    }
}

fn save_config(store: &ConfigStore, actions: &mut Vec<SettingsAction>) {
    if let Err(err) = store.save_atomic() {
        actions.push(SettingsAction::ShowToast(
            format!("配置保存失败：{err}"),
            ToastKind::Error,
        ));
    }
}

fn push_beauty_sync(actions: &mut Vec<SettingsAction>) {
    actions.push(SettingsAction::IpcSyncBeauty);
    actions.push(SettingsAction::IpcRefreshTray);
}

fn push_spatial_commit_sync(actions: &mut Vec<SettingsAction>) {
    actions.push(SettingsAction::IpcSyncBeauty);
    actions.push(SettingsAction::IpcSyncZones);
    actions.push(SettingsAction::IpcRefreshTray);
    actions.push(SettingsAction::IpcRefreshGlass);
}

fn skin_cards_4() -> Vec<ChoiceCardSpec> {
    vec![
        ChoiceCardSpec {
            key: "liquid",
            title: "真·液态玻璃".to_string(),
            subtitle: "高透光学玻璃折射与细腻高光边缘".to_string(),
            swatch_a: Color::from_rgba(52, 62, 78, 224),
            swatch_b: Color::from_rgba(24, 30, 42, 238),
            rim: Color::from_rgba(235, 240, 250, 148),
        },
        ChoiceCardSpec {
            key: "aurora",
            title: "极光冰晶".to_string(),
            subtitle: "冷调冰晶层叠与柔光棱镜微边".to_string(),
            swatch_a: Color::from_rgba(40, 66, 78, 224),
            swatch_b: Color::from_rgba(18, 32, 46, 238),
            rim: Color::from_rgba(196, 232, 248, 150),
        },
        ChoiceCardSpec {
            key: "obsidian",
            title: "深空黑曜".to_string(),
            subtitle: "低反光黑曜石哑光质感与克制描边".to_string(),
            swatch_a: Color::from_rgba(28, 30, 36, 246),
            swatch_b: Color::from_rgba(15, 16, 20, 252),
            rim: Color::from_rgba(255, 255, 255, 86),
        },
        ChoiceCardSpec {
            key: "crystal",
            title: "纯透水晶".to_string(),
            subtitle: "极高通透度与清澈微光细线".to_string(),
            swatch_a: Color::from_rgba(78, 86, 98, 186),
            swatch_b: Color::from_rgba(42, 48, 58, 204),
            rim: Color::from_rgba(255, 255, 255, 168),
        },
    ]
}

fn zone_skin_cards_6() -> Vec<ChoiceCardSpec> {
    vec![
        ChoiceCardSpec {
            key: "liquid",
            title: "液态玻璃".to_string(),
            subtitle: "光学液态玻璃折射分区边框".to_string(),
            swatch_a: Color::from_rgb(0x38, 0x4E, 0x72),
            swatch_b: Color::from_rgb(0x10, 0x15, 0x23),
            rim: Color::from_rgba(206, 226, 255, 185),
        },
        ChoiceCardSpec {
            key: "aurora",
            title: "极光冰晶".to_string(),
            subtitle: "冰蓝折光与冷白高光棱边".to_string(),
            swatch_a: Color::from_rgb(0x52, 0xDB, 0xFF),
            swatch_b: Color::from_rgb(0x0E, 0x3B, 0x6F),
            rim: Color::from_rgba(216, 245, 255, 230),
        },
        ChoiceCardSpec {
            key: "crystal",
            title: "清透水晶".to_string(),
            subtitle: "清透冰白与锐利高光描边".to_string(),
            swatch_a: Color::from_rgb(0xEE, 0xF7, 0xFF),
            swatch_b: Color::from_rgb(0x78, 0x9E, 0xC6),
            rim: Color::from_rgba(255, 255, 255, 245),
        },
        ChoiceCardSpec {
            key: "obsidian",
            title: "黑曜石".to_string(),
            subtitle: "深炭哑光质感与金属细边".to_string(),
            swatch_a: Color::from_rgb(0x25, 0x28, 0x30),
            swatch_b: Color::from_rgb(0x0B, 0x0C, 0x10),
            rim: Color::from_rgba(196, 205, 220, 175),
        },
        ChoiceCardSpec {
            key: "frosted",
            title: "柔雾磨砂".to_string(),
            subtitle: "细腻乳雾与低眩光漫反射".to_string(),
            swatch_a: Color::from_rgb(0xC0, 0xC8, 0xD4),
            swatch_b: Color::from_rgb(0x6B, 0x75, 0x86),
            rim: Color::from_rgba(236, 241, 248, 185),
        },
        ChoiceCardSpec {
            key: "minimal",
            title: "极简轻框".to_string(),
            subtitle: "极细轻边与低视觉干扰留白".to_string(),
            swatch_a: Color::from_rgb(0x13, 0x15, 0x1B),
            swatch_b: Color::from_rgb(0x13, 0x15, 0x1B),
            rim: Color::from_rgba(240, 244, 252, 220),
        },
    ]
}

fn hotkey_status_banner(
    enabled: bool,
    configured_hotkey: &str,
    probe: Option<(bool, &str, &str)>,
) -> SettingItem {
    if !enabled {
        return SettingItem::Banner {
            text: format!("当前功能未开启，开启后将自动注册全局热键 {configured_hotkey}。"),
            positive: false,
            action_btn: None,
        };
    }

    match probe {
        Some((true, _, active_hk)) => {
            let shown = if active_hk.trim().is_empty() {
                configured_hotkey
            } else {
                active_hk.trim()
            };
            SettingItem::Banner {
                text: format!("全局热键 {shown} 已注册并生效（常驻宿主实时监听中）。"),
                positive: true,
                action_btn: None,
            }
        }
        Some((false, err, active_hk)) => {
            let shown = if active_hk.trim().is_empty() {
                configured_hotkey
            } else {
                active_hk.trim()
            };
            let detail = err.trim();
            let text = if detail.is_empty() {
                format!("全局热键 {shown} 暂未注册成功，请确认宿主运行或尝试更换组合键。")
            } else {
                format!("全局热键 {shown} 注册冲突：{detail}，建议更换其他快捷键。")
            };
            SettingItem::Banner {
                text,
                positive: false,
                action_btn: None,
            }
        }
        None => SettingItem::Banner {
            text: format!("正在获取宿主热键 {configured_hotkey} 的实时注册状态…"),
            positive: false,
            action_btn: None,
        },
    }
}

// ---------------------------------------------------------------------------
// Section 6: `zones` · 分区边框与收纳盒
// ---------------------------------------------------------------------------

fn build_zones(store: &ConfigStore) -> SectionPageSpec {
    let show_frames = store.get_bool("ShowDesktopZoneFrames", true);
    let raw_zone_style = store.get_str("ZoneFrameStyle", "");
    let zone_style = if raw_zone_style.trim().is_empty() {
        store.effective_global_skin().to_string()
    } else {
        canonical_global_skin(&raw_zone_style).to_string()
    };
    let organizer_enabled = store.get_bool(("Organizer", "Enabled"), false);

    SectionPageSpec {
        hero: HeroSpec {
            title: "分区边框与收纳盒".to_string(),
            subtitle: "自定义桌面分区光学边框皮肤，或启用轻量化桌面图标收纳盒。".to_string(),
            master_toggle: Some(HeroToggle {
                id: "zones_show_frames",
                label: if show_frames {
                    "边框已开启".to_string()
                } else {
                    "边框已关闭".to_string()
                },
                checked: show_frames,
            }),
            actions: Vec::new(),
        },
        conflict_banner: None,
        subtabs: None,
        cards: vec![
            CardSpec {
                title: "桌面分区边框皮肤".to_string(),
                subtitle: Some("点击任意皮肤卡片时将自动开启桌面分区边框显示。".to_string()),
                items: vec![SettingItem::ChoiceGrid {
                    id: "zones_frame_style",
                    cols: 3,
                    cards: zone_skin_cards_6(),
                    active: zone_style,
                }],
            },
            CardSpec {
                title: "桌面图标收纳盒".to_string(),
                subtitle: Some("在桌面角落提供可折叠的常用图标悬浮收纳区。".to_string()),
                items: vec![
                    SettingItem::Toggle {
                        id: "zones_organizer_enabled",
                        title: "启用桌面图标收纳盒".to_string(),
                        subtitle: Some(
                            "开启后可在桌面显示可拖动的悬浮图标收纳盒，便于临时归集快捷方式"
                                .to_string(),
                        ),
                        checked: organizer_enabled,
                        dimmed: false,
                    },
                    SettingItem::ActionRow {
                        buttons: vec![ActionBtnSpec {
                            id: "zones_organizer_reset",
                            label: "重置收纳盒到右上角默认位置".to_string(),
                            style: BtnTone::Secondary,
                        }],
                    },
                ],
            },
        ],
    }
}

fn handle_zones(event: SectionEvent, store: &mut ConfigStore) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    match event {
        SectionEvent::Toggle {
            id: "zones_show_frames",
            next,
        } => {
            store.set_bool("ShowDesktopZoneFrames", next);
            save_config(store, &mut actions);
            actions.push(SettingsAction::IpcSyncZones);
            actions.push(SettingsAction::IpcRefreshTray);
        }
        SectionEvent::ChoiceCard {
            id: "zones_frame_style",
            key,
        } => {
            let canonical = canonical_global_skin(key);
            store.set_str("ZoneFrameStyle", canonical);
            store.set_bool("ShowDesktopZoneFrames", true);
            save_config(store, &mut actions);
            actions.push(SettingsAction::IpcSyncZones);
            actions.push(SettingsAction::IpcRefreshTray);
            actions.push(SettingsAction::ShowToast(
                format!(
                    "分区边框皮肤已切换为「{}」",
                    describe_material_name(canonical)
                ),
                ToastKind::Success,
            ));
        }
        SectionEvent::Toggle {
            id: "zones_organizer_enabled",
            next,
        } => {
            store.set_bool(("Organizer", "Enabled"), next);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        SectionEvent::Action("zones_organizer_reset") => {
            store.set_f64(("Organizer", "PosX"), -1.0);
            store.set_f64(("Organizer", "PosY"), -1.0);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
            actions.push(SettingsAction::ShowToast(
                "已将收纳盒重置到右上角默认位置".to_string(),
                ToastKind::Success,
            ));
        }
        _ => {}
    }
    actions
}

// ---------------------------------------------------------------------------
// Section 7: `quickhide` · 桌面图标隐藏
// ---------------------------------------------------------------------------

fn build_quickhide(store: &ConfigStore) -> SectionPageSpec {
    let enabled = store.get_bool(("QuickHide", "Enabled"), false);
    let dbl_click = store.get_bool(("QuickHide", "DoubleClickDesktopToToggle"), true);
    let auto_idle = store.get_bool(("QuickHide", "AutoHideIdleEnabled"), false);
    let delay_sec = store
        .get_i32(("QuickHide", "AutoHideDelaySeconds"), 12)
        .clamp(5, 60);

    let mut items = vec![
        SettingItem::Toggle {
            id: "quickhide_dblclick",
            title: "双击桌面空白处切换显隐".to_string(),
            subtitle: Some("双击桌面任意空白区域即可在隐藏与显示桌面图标间快速切换".to_string()),
            checked: dbl_click,
            dimmed: !enabled,
        },
        SettingItem::Toggle {
            id: "quickhide_auto_idle",
            title: "桌面空闲后自动隐藏图标".to_string(),
            subtitle: Some("桌面无操作超过设定时长后自动隐藏图标，移动指针或点击后恢复".to_string()),
            checked: auto_idle,
            dimmed: !enabled,
        },
    ];

    if auto_idle {
        items.push(SettingItem::Slider {
            id: "quickhide_delay",
            title: "空闲等待时长".to_string(),
            value: delay_sec as f64,
            min: 5.0,
            max: 60.0,
            step: 1.0,
            display_value: format!("{delay_sec} 秒"),
            dimmed: !enabled,
            reset_btn: None,
        });
    }

    SectionPageSpec {
        hero: HeroSpec {
            title: "桌面图标隐藏".to_string(),
            subtitle: "双击桌面空白处一键隐现图标，或在空闲片刻后自动收起以展现纯净动态壁纸。"
                .to_string(),
            master_toggle: Some(HeroToggle {
                id: "quickhide_enabled",
                label: if enabled {
                    "已开启".to_string()
                } else {
                    "已关闭".to_string()
                },
                checked: enabled,
            }),
            actions: Vec::new(),
        },
        conflict_banner: None,
        subtabs: None,
        cards: vec![CardSpec {
            title: "触发方式与空闲时间".to_string(),
            subtitle: Some("关闭总开关后，以下快捷隐藏触发方式将暂时停用。".to_string()),
            items,
        }],
    }
}

fn handle_quickhide(event: SectionEvent, store: &mut ConfigStore) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    match event {
        SectionEvent::Toggle {
            id: "quickhide_enabled",
            next,
        } => {
            store.set_bool(("QuickHide", "Enabled"), next);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        SectionEvent::Toggle {
            id: "quickhide_dblclick",
            next,
        } => {
            store.set_bool(("QuickHide", "DoubleClickDesktopToToggle"), next);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        SectionEvent::Toggle {
            id: "quickhide_auto_idle",
            next,
        } => {
            store.set_bool(("QuickHide", "AutoHideIdleEnabled"), next);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        SectionEvent::SliderLive {
            id: "quickhide_delay",
            value,
        } => {
            let secs = value.round().clamp(5.0, 60.0) as i32;
            store.set_i32(("QuickHide", "AutoHideDelaySeconds"), secs);
        }
        SectionEvent::SliderCommit {
            id: "quickhide_delay",
            value,
        } => {
            let secs = value.round().clamp(5.0, 60.0) as i32;
            store.set_i32(("QuickHide", "AutoHideDelaySeconds"), secs);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        _ => {}
    }
    actions
}

// ---------------------------------------------------------------------------
// Section 8: `radial` · 液态快捷轮盘
// ---------------------------------------------------------------------------

fn build_radial(view: &SettingsView, store: &ConfigStore) -> SectionPageSpec {
    let enabled = store.get_bool(("RadialMenu", "Enabled"), false);
    let hotkey = non_empty_or(store.get_str(("RadialMenu", "Hotkey"), "Alt+W"), "Alt+W");
    let skin = non_empty_or(
        store.get_str(("RadialMenu", "MaterialStyle"), "liquid"),
        "liquid",
    );

    let probe = view.runtime.hotkeys.as_ref().map(|hk| {
        (
            hk.radial_registered,
            hk.radial_error.as_str(),
            hk.radial_hotkey.as_str(),
        )
    });

    SectionPageSpec {
        hero: HeroSpec {
            title: "液态快捷轮盘".to_string(),
            subtitle: "在光标处毫秒级弹出径向快捷菜单，直达截屏翻译、整理、秒搜与系统动作。"
                .to_string(),
            master_toggle: Some(HeroToggle {
                id: "radial_enabled",
                label: if enabled {
                    "已开启".to_string()
                } else {
                    "已关闭".to_string()
                },
                checked: enabled,
            }),
            actions: vec![ActionBtnSpec {
                id: "radial_trigger",
                label: "立即唤出测试".to_string(),
                style: BtnTone::Primary,
            }],
        },
        conflict_banner: None,
        subtabs: None,
        cards: vec![
            CardSpec {
                title: "呼出快捷键".to_string(),
                subtitle: Some("选择轮盘呼出热键，并实时校验系统全局热键注册状态。".to_string()),
                items: vec![
                    SettingItem::ComboBox {
                        id: "radial_hotkey",
                        title: "呼出热键".to_string(),
                        options: vec![
                            "Alt+W".to_string(),
                            "Alt+E".to_string(),
                            "Alt+X".to_string(),
                            "Ctrl+Shift+Space".to_string(),
                            "F3".to_string(),
                            "Alt+Space".to_string(),
                        ],
                        active: hotkey.clone(),
                        dimmed: false,
                    },
                    hotkey_status_banner(enabled, &hotkey, probe),
                ],
            },
            CardSpec {
                title: "轮盘光学皮肤".to_string(),
                subtitle: None,
                items: vec![SettingItem::ChoiceGrid {
                    id: "radial_skin",
                    cols: 2,
                    cards: skin_cards_4(),
                    active: skin,
                }],
            },
        ],
    }
}

fn handle_radial(event: SectionEvent, store: &mut ConfigStore) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    match event {
        SectionEvent::Toggle {
            id: "radial_enabled",
            next,
        } => {
            store.set_bool(("RadialMenu", "Enabled"), next);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
            actions.push(SettingsAction::RequestRefreshRuntimeStatus);
        }
        SectionEvent::Action("radial_trigger") => {
            actions.push(SettingsAction::IpcTriggerRadialMenu);
        }
        SectionEvent::ComboSelect {
            id: "radial_hotkey",
            value,
        } => {
            store.set_str(("RadialMenu", "Hotkey"), &value);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
            actions.push(SettingsAction::RequestRefreshRuntimeStatus);
        }
        SectionEvent::ChoiceCard {
            id: "radial_skin",
            key,
        } => {
            store.set_str(("RadialMenu", "MaterialStyle"), key);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        _ => {}
    }
    actions
}

// ---------------------------------------------------------------------------
// Section 9: `clipboard` · 剪贴板历史
// ---------------------------------------------------------------------------

fn build_clipboard(view: &SettingsView, store: &ConfigStore) -> SectionPageSpec {
    let enabled = store.get_bool(("ClipboardHistory", "Enabled"), true);
    let hotkey = non_empty_or(
        store.get_str(("ClipboardHistory", "Hotkey"), "Alt+V"),
        "Alt+V",
    );
    let paste_back = store.get_bool(("ClipboardHistory", "PasteBackAutomatically"), true);
    let filter_sensitive = store.get_bool(("ClipboardHistory", "FilterSensitive"), true);
    let persist_history = store.get_bool(("ClipboardHistory", "PersistHistory"), true);
    let max_items = store
        .get_i32(("ClipboardHistory", "MaxItems"), 60)
        .clamp(20, 200);
    let max_img_mb = store
        .get_i32(("ClipboardHistory", "MaxImageMemoryMb"), 16)
        .clamp(4, 48);
    let skin = non_empty_or(
        store.get_str(("ClipboardHistory", "MaterialStyle"), "liquid"),
        "liquid",
    );

    let probe = view.runtime.hotkeys.as_ref().map(|hk| {
        (
            hk.clipboard_registered,
            hk.clipboard_error.as_str(),
            hk.clipboard_hotkey.as_str(),
        )
    });

    SectionPageSpec {
        hero: HeroSpec {
            title: "剪贴板历史".to_string(),
            subtitle: "随时呼出文本、图片与文件路径历史记录，内置敏感凭据过滤与严格内存预算。"
                .to_string(),
            master_toggle: Some(HeroToggle {
                id: "clipboard_enabled",
                label: if enabled {
                    "已开启".to_string()
                } else {
                    "已关闭".to_string()
                },
                checked: enabled,
            }),
            actions: vec![ActionBtnSpec {
                id: "clipboard_open",
                label: "立即呼出剪贴板".to_string(),
                style: BtnTone::Primary,
            }],
        },
        conflict_banner: None,
        subtabs: None,
        cards: vec![
            CardSpec {
                title: "呼出快捷键与回贴".to_string(),
                subtitle: None,
                items: vec![
                    SettingItem::ComboBox {
                        id: "clipboard_hotkey",
                        title: "呼出热键".to_string(),
                        options: vec![
                            "Alt+V".to_string(),
                            "Ctrl+Shift+V".to_string(),
                            "Alt+C".to_string(),
                            "F4".to_string(),
                            "Ctrl+Alt+V".to_string(),
                        ],
                        active: hotkey.clone(),
                        dimmed: false,
                    },
                    hotkey_status_banner(enabled, &hotkey, probe),
                    SettingItem::Toggle {
                        id: "clipboard_paste_back",
                        title: "选中条目自动回贴到原窗口".to_string(),
                        subtitle: Some("点击或回车选中历史记录后自动恢复原窗口焦点并粘贴".to_string()),
                        checked: paste_back,
                        dimmed: !enabled,
                    },
                ],
            },
            CardSpec {
                title: "隐私保护与内存预算".to_string(),
                subtitle: Some("严格限制截图常驻内存上限，并支持一键清理未置顶或全部历史。".to_string()),
                items: vec![
                    SettingItem::Toggle {
                        id: "clipboard_filter_sensitive",
                        title: "自动过滤密码、API Key 与敏感凭据".to_string(),
                        subtitle: Some("识别常见密钥与凭据管理器来源，避免敏感内容进入历史".to_string()),
                        checked: filter_sensitive,
                        dimmed: !enabled,
                    },
                    SettingItem::Toggle {
                        id: "clipboard_persist",
                        title: "加密持久化文本与文件记录".to_string(),
                        subtitle: Some("采用本机当前用户 DPAPI 加密落盘，重启后保留历史记录".to_string()),
                        checked: persist_history,
                        dimmed: !enabled,
                    },
                    SettingItem::Slider {
                        id: "clipboard_max_items",
                        title: "最大历史条数".to_string(),
                        value: max_items as f64,
                        min: 20.0,
                        max: 200.0,
                        step: 10.0,
                        display_value: format!("{max_items} 条"),
                        dimmed: !enabled,
                        reset_btn: None,
                    },
                    SettingItem::Slider {
                        id: "clipboard_max_img_mb",
                        title: "图片内存 LRU 上限".to_string(),
                        value: max_img_mb as f64,
                        min: 4.0,
                        max: 48.0,
                        step: 4.0,
                        display_value: format!("{max_img_mb} MB"),
                        dimmed: !enabled,
                        reset_btn: None,
                    },
                    SettingItem::ActionRow {
                        buttons: vec![
                            ActionBtnSpec {
                                id: "clipboard_clear_unpinned",
                                label: "清空未置顶历史".to_string(),
                                style: BtnTone::Secondary,
                            },
                            ActionBtnSpec {
                                id: "clipboard_clear_all",
                                label: "彻底清空全部记录".to_string(),
                                style: BtnTone::Danger,
                            },
                        ],
                    },
                ],
            },
            CardSpec {
                title: "浮层光学皮肤".to_string(),
                subtitle: None,
                items: vec![SettingItem::ChoiceGrid {
                    id: "clipboard_skin",
                    cols: 2,
                    cards: skin_cards_4(),
                    active: skin,
                }],
            },
        ],
    }
}

fn handle_clipboard(event: SectionEvent, store: &mut ConfigStore) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    match event {
        SectionEvent::Toggle {
            id: "clipboard_enabled",
            next,
        } => {
            store.set_bool(("ClipboardHistory", "Enabled"), next);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
            actions.push(SettingsAction::RequestRefreshRuntimeStatus);
        }
        SectionEvent::Action("clipboard_open") => {
            actions.push(SettingsAction::IpcOpenClipboard);
        }
        SectionEvent::ComboSelect {
            id: "clipboard_hotkey",
            value,
        } => {
            store.set_str(("ClipboardHistory", "Hotkey"), &value);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
            actions.push(SettingsAction::RequestRefreshRuntimeStatus);
        }
        SectionEvent::Toggle {
            id: "clipboard_paste_back",
            next,
        } => {
            store.set_bool(("ClipboardHistory", "PasteBackAutomatically"), next);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        SectionEvent::Toggle {
            id: "clipboard_filter_sensitive",
            next,
        } => {
            store.set_bool(("ClipboardHistory", "FilterSensitive"), next);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        SectionEvent::Toggle {
            id: "clipboard_persist",
            next,
        } => {
            store.set_bool(("ClipboardHistory", "PersistHistory"), next);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        SectionEvent::SliderLive {
            id: "clipboard_max_items",
            value,
        } => {
            let n = (value / 10.0).round() as i32 * 10;
            store.set_i32(("ClipboardHistory", "MaxItems"), n.clamp(20, 200));
        }
        SectionEvent::SliderCommit {
            id: "clipboard_max_items",
            value,
        } => {
            let n = (value / 10.0).round() as i32 * 10;
            store.set_i32(("ClipboardHistory", "MaxItems"), n.clamp(20, 200));
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        SectionEvent::SliderLive {
            id: "clipboard_max_img_mb",
            value,
        } => {
            let mb = (value / 4.0).round() as i32 * 4;
            store.set_i32(("ClipboardHistory", "MaxImageMemoryMb"), mb.clamp(4, 48));
        }
        SectionEvent::SliderCommit {
            id: "clipboard_max_img_mb",
            value,
        } => {
            let mb = (value / 4.0).round() as i32 * 4;
            store.set_i32(("ClipboardHistory", "MaxImageMemoryMb"), mb.clamp(4, 48));
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        SectionEvent::Action("clipboard_clear_unpinned") => {
            actions.push(SettingsAction::IpcClearClipboard(false));
        }
        SectionEvent::Action("clipboard_clear_all") => {
            actions.push(SettingsAction::IpcClearClipboard(true));
        }
        SectionEvent::ChoiceCard {
            id: "clipboard_skin",
            key,
        } => {
            store.set_str(("ClipboardHistory", "MaterialStyle"), key);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        _ => {}
    }
    actions
}

// ---------------------------------------------------------------------------
// Section 10: `quicksearch` · 全局秒搜
// ---------------------------------------------------------------------------

fn build_quicksearch(view: &SettingsView, store: &ConfigStore) -> SectionPageSpec {
    let enabled = store.get_bool(("QuickSearch", "Enabled"), true);
    let hotkey = non_empty_or(store.get_str(("QuickSearch", "Hotkey"), "Alt+D"), "Alt+D");
    let use_everything = store.get_bool(("QuickSearch", "UseEverythingIpc"), true);
    let fallback_local = store.get_bool(("QuickSearch", "FallbackLocalSearch"), true);
    let skin = non_empty_or(
        store.get_str(("QuickSearch", "MaterialStyle"), "liquid"),
        "liquid",
    );

    let everything_banner = if view.runtime.everything_running {
        SettingItem::Banner {
            text: "已检测到 Everything 正在后台运行，Win32 IPC 全盘毫秒级检索已就绪。".to_string(),
            positive: true,
            action_btn: None,
        }
    } else {
        SettingItem::Banner {
            text: "未检测到 Everything 后台进程，秒搜将自动降级为桌面与常用目录本地极速索引。"
                .to_string(),
            positive: false,
            action_btn: None,
        }
    };

    let probe = view.runtime.hotkeys.as_ref().map(|hk| {
        (
            hk.quick_search_registered,
            hk.quick_search_error.as_str(),
            hk.quick_search_hotkey.as_str(),
        )
    });

    SectionPageSpec {
        hero: HeroSpec {
            title: "全局秒搜".to_string(),
            subtitle: "直连 Everything Win32 IPC 毫秒定位全盘文件与程序，未安装时自动降级本地索引。"
                .to_string(),
            master_toggle: Some(HeroToggle {
                id: "quicksearch_enabled",
                label: if enabled {
                    "已开启".to_string()
                } else {
                    "已关闭".to_string()
                },
                checked: enabled,
            }),
            actions: vec![ActionBtnSpec {
                id: "quicksearch_open",
                label: "立即呼出秒搜".to_string(),
                style: BtnTone::Primary,
            }],
        },
        conflict_banner: None,
        subtabs: None,
        cards: vec![
            CardSpec {
                title: "Everything IPC 连接与快捷键".to_string(),
                subtitle: None,
                items: vec![
                    everything_banner,
                    SettingItem::ComboBox {
                        id: "quicksearch_hotkey",
                        title: "呼出热键".to_string(),
                        options: vec![
                            "Alt+D".to_string(),
                            "Alt+F".to_string(),
                            "Ctrl+Space".to_string(),
                            "Ctrl+Shift+F".to_string(),
                            "Alt+S".to_string(),
                        ],
                        active: hotkey.clone(),
                        dimmed: false,
                    },
                    hotkey_status_banner(enabled, &hotkey, probe),
                    SettingItem::Toggle {
                        id: "quicksearch_use_everything",
                        title: "优先通过 Win32 IPC 联动 Everything".to_string(),
                        subtitle: Some("向运行中的 Everything 发起零弹窗内存查询，获得全盘实时结果".to_string()),
                        checked: use_everything,
                        dimmed: !enabled,
                    },
                    SettingItem::Toggle {
                        id: "quicksearch_fallback_local",
                        title: "未安装 Everything 时自动降级本地极速索引".to_string(),
                        subtitle: Some("在未运行 Everything 的电脑上依然可以毫秒搜索桌面与应用".to_string()),
                        checked: fallback_local,
                        dimmed: !enabled,
                    },
                ],
            },
            CardSpec {
                title: "浮层光学皮肤".to_string(),
                subtitle: None,
                items: vec![SettingItem::ChoiceGrid {
                    id: "quicksearch_skin",
                    cols: 2,
                    cards: skin_cards_4(),
                    active: skin,
                }],
            },
        ],
    }
}

fn handle_quicksearch(event: SectionEvent, store: &mut ConfigStore) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    match event {
        SectionEvent::Toggle {
            id: "quicksearch_enabled",
            next,
        } => {
            store.set_bool(("QuickSearch", "Enabled"), next);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
            actions.push(SettingsAction::RequestRefreshRuntimeStatus);
        }
        SectionEvent::Action("quicksearch_open") => {
            actions.push(SettingsAction::IpcOpenQuickSearch);
        }
        SectionEvent::ComboSelect {
            id: "quicksearch_hotkey",
            value,
        } => {
            store.set_str(("QuickSearch", "Hotkey"), &value);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
            actions.push(SettingsAction::RequestRefreshRuntimeStatus);
        }
        SectionEvent::Toggle {
            id: "quicksearch_use_everything",
            next,
        } => {
            store.set_bool(("QuickSearch", "UseEverythingIpc"), next);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        SectionEvent::Toggle {
            id: "quicksearch_fallback_local",
            next,
        } => {
            store.set_bool(("QuickSearch", "FallbackLocalSearch"), next);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        SectionEvent::ChoiceCard {
            id: "quicksearch_skin",
            key,
        } => {
            store.set_str(("QuickSearch", "MaterialStyle"), key);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }
        _ => {}
    }
    actions
}

// ---------------------------------------------------------------------------
// Section 11: `widgets` · 桌面组件与材质
// ---------------------------------------------------------------------------

fn build_widgets(store: &ConfigStore) -> SectionPageSpec {
    let enabled_cnt = count_enabled_widgets(store);
    let hero_sub = if enabled_cnt > 0 {
        format!(
            "当前已开启 {enabled_cnt} 项桌面组件/收纳盒；集中管理全站光学皮肤、3D 空间折页、积木磁吸外观与数据源。"
        )
    } else {
        "当前尚未开启桌面组件；集中管理全站光学皮肤、3D 空间折页、积木磁吸外观与数据源。"
            .to_string()
    };

    // Card 1: Global skin & backdrop refraction
    let global_fallback = store.effective_global_skin();
    let raw_widget_skin = store.get_str(("Widgets", "MaterialStyle"), "");
    let cur_skin = if raw_widget_skin.trim().is_empty() {
        global_fallback.to_string()
    } else {
        canonical_global_skin(&raw_widget_skin).to_string()
    };
    let wallpaper_refraction = store.get_bool(("Widgets", "EnableWallpaperRefraction"), true);
    let glass_quality = non_empty_or(store.get_str("GlassBackdropQuality", "balanced"), "balanced");

    // Card 1B: 3D spatial fold & prismatic rim
    let fold_enabled = store.get_bool("SpatialFoldEnabled", true);
    let fold_mode = non_empty_or(store.get_str("SpatialFoldMode", "adaptive"), "adaptive");
    let hover_flatten = store.get_bool("SpatialFoldHoverFlatten", true);
    let max_angle = store.get_f64("SpatialFoldMaxAngle", 10.0).clamp(0.0, 22.0);
    let flat_center_pct = (store
        .get_f64("SpatialFoldFlatCenterRatio", 0.30)
        .clamp(0.10, 0.50)
        * 100.0)
        .round();
    let rim_pct = (store
        .get_f64("PrismaticRimIntensity", 0.78)
        .clamp(0.0, 1.0)
        * 100.0)
        .round();
    let hover_ratio_pct = (store
        .get_f64("SpatialFoldHoverFlattenRatio", 0.32)
        .clamp(0.0, 0.60)
        * 100.0)
        .round();

    // Card 1C: Bento desktop blocks & magnetic seams
    let icon_size = store.get_i32("BentoIconSize", 34).clamp(22, 52);
    let label_font = store.get_f64("BentoLabelFontSize", 10.0).clamp(8.0, 14.0);
    let corner_radius = store.get_i32("BentoCardCornerRadius", 18).clamp(0, 28);
    let card_opacity_pct = (store
        .get_f64("BentoCardOpacity", 0.96)
        .clamp(0.50, 1.00)
        * 100.0)
        .round();
    let magnetic_gap = store.get_i32("BentoMagneticGapPx", 10).clamp(4, 24);
    let show_seams = store.get_bool("BentoShowMagneticSeams", true);
    let show_headers = store.get_bool("BentoShowCardHeaders", true);
    let corner_preset_active = match corner_radius {
        18 => "18",
        8 => "8",
        0 => "0",
        _ => "",
    };

    // Card 2: Clock style
    let clock_style = non_empty_or(store.get_str(("Widgets", "ClockStyle"), "card"), "card");

    SectionPageSpec {
        hero: HeroSpec {
            title: "桌面组件与材质".to_string(),
            subtitle: hero_sub,
            master_toggle: None,
            actions: vec![
                ActionBtnSpec {
                    id: "widgets_goto_studio",
                    label: "一句话出工具 →".to_string(),
                    style: BtnTone::Secondary,
                },
                ActionBtnSpec {
                    id: "widgets_goto_beauty",
                    label: "管理 12 款组件开关 →".to_string(),
                    style: BtnTone::Primary,
                },
            ],
        },
        conflict_banner: None,
        subtabs: None,
        cards: vec![
            // Card 1
            CardSpec {
                title: "全站光学皮肤与壁纸折射".to_string(),
                subtitle: Some(
                    "切换皮肤将联动组件、分区、轮盘、灵动岛、剪贴板与秒搜（保留 Dock / 顶部条镜面倒影）。"
                        .to_string(),
                ),
                items: vec![
                    SettingItem::ChoiceGrid {
                        id: "widgets_global_skin",
                        cols: 2,
                        cards: skin_cards_4(),
                        active: cur_skin,
                    },
                    SettingItem::Toggle {
                        id: "widgets_wallpaper_refraction",
                        title: "真实壁纸边缘折射与悬浮投影".to_string(),
                        subtitle: Some("实时采集壁纸底层色彩并叠加液态玻璃折射边光".to_string()),
                        checked: wallpaper_refraction,
                        dimmed: false,
                    },
                    SettingItem::Segmented {
                        id: "widgets_glass_quality",
                        title: "玻璃折射采集画质".to_string(),
                        options: vec![
                            SegOption {
                                key: "performance",
                                label: "性能优先".to_string(),
                            },
                            SegOption {
                                key: "balanced",
                                label: "均衡画质".to_string(),
                            },
                            SegOption {
                                key: "ultra",
                                label: "极致光学".to_string(),
                            },
                        ],
                        active: glass_quality,
                        dimmed: false,
                    },
                    SettingItem::ActionRow {
                        buttons: vec![
                            ActionBtnSpec {
                                id: "widgets_sync_all_skin",
                                label: "全站含 Dock / 顶部条 / 分区框同步当前皮肤".to_string(),
                                style: BtnTone::Secondary,
                            },
                            ActionBtnSpec {
                                id: "widgets_refresh_glass",
                                label: "重新采样实时壁纸折射".to_string(),
                                style: BtnTone::Secondary,
                            },
                        ],
                    },
                ],
            },
            // Card 1B
            CardSpec {
                title: "空间景深折页与棱镜光感".to_string(),
                subtitle: Some(
                    "拖动滑块时以 60Hz 实时推送至常驻宿主预览，松手自动原子落盘。".to_string(),
                ),
                items: vec![
                    SettingItem::Toggle {
                        id: "spatial_fold_enabled",
                        title: "开启 3D 空间折页".to_string(),
                        subtitle: Some("为桌面左右翼卡片赋予柔和的 3D 景深折角透视".to_string()),
                        checked: fold_enabled,
                        dimmed: false,
                    },
                    SettingItem::Segmented {
                        id: "spatial_fold_mode",
                        title: "折页景深模式".to_string(),
                        options: vec![
                            SegOption {
                                key: "adaptive",
                                label: "边缘自适应".to_string(),
                            },
                            SegOption {
                                key: "trifold",
                                label: "三折叠书页".to_string(),
                            },
                        ],
                        active: fold_mode,
                        dimmed: !fold_enabled,
                    },
                    SettingItem::Toggle {
                        id: "spatial_hover_flatten",
                        title: "悬停适度回正与彩边高亮".to_string(),
                        subtitle: Some("指针悬停在折页卡片时平滑展开视角并增强棱镜微光".to_string()),
                        checked: hover_flatten,
                        dimmed: !fold_enabled,
                    },
                    SettingItem::SliderPair(
                        Box::new(SliderSpec {
                            id: "spatial_max_angle",
                            title: "最大空间折角".to_string(),
                            value: max_angle,
                            min: 0.0,
                            max: 22.0,
                            step: 1.0,
                            display_value: format!("{}°", max_angle.round() as i32),
                            dimmed: !fold_enabled,
                            reset_btn: Some(("spatial_reset_angle", "0° 归正".to_string())),
                        }),
                        Box::new(SliderSpec {
                            id: "spatial_flat_center",
                            title: "中路平正带宽度".to_string(),
                            value: flat_center_pct,
                            min: 10.0,
                            max: 50.0,
                            step: 1.0,
                            display_value: format!("{}%", flat_center_pct as i32),
                            dimmed: !fold_enabled,
                            reset_btn: None,
                        }),
                    ),
                    SettingItem::SliderPair(
                        Box::new(SliderSpec {
                            id: "spatial_rim_intensity",
                            title: "棱镜彩边强度".to_string(),
                            value: rim_pct,
                            min: 0.0,
                            max: 100.0,
                            step: 1.0,
                            display_value: format!("{}%", rim_pct as i32),
                            dimmed: false,
                            reset_btn: None,
                        }),
                        Box::new(SliderSpec {
                            id: "spatial_hover_ratio",
                            title: "悬停回正幅度".to_string(),
                            value: hover_ratio_pct,
                            min: 0.0,
                            max: 60.0,
                            step: 1.0,
                            display_value: format!("{}%", hover_ratio_pct as i32),
                            dimmed: !fold_enabled || !hover_flatten,
                            reset_btn: None,
                        }),
                    ),
                ],
            },
            // Card 1C
            CardSpec {
                title: "桌面图标积木与磁吸外观".to_string(),
                subtitle: Some(
                    "实时微调 Bento 图标积木尺寸、边角圆润度、拼接缝隙与玻璃透明度。".to_string(),
                ),
                items: vec![
                    SettingItem::SliderPair(
                        Box::new(SliderSpec {
                            id: "bento_icon_size",
                            title: "全局图标大小".to_string(),
                            value: icon_size as f64,
                            min: 22.0,
                            max: 52.0,
                            step: 1.0,
                            display_value: format!("{icon_size} px"),
                            dimmed: false,
                            reset_btn: None,
                        }),
                        Box::new(SliderSpec {
                            id: "bento_label_font",
                            title: "标签字号".to_string(),
                            value: label_font,
                            min: 8.0,
                            max: 14.0,
                            step: 0.5,
                            display_value: format!("{label_font:.1} pt"),
                            dimmed: false,
                            reset_btn: None,
                        }),
                    ),
                    SettingItem::Segmented {
                        id: "bento_corner_preset",
                        title: "卡片边角风格".to_string(),
                        options: vec![
                            SegOption {
                                key: "18",
                                label: "圆润 (18px)".to_string(),
                            },
                            SegOption {
                                key: "8",
                                label: "微圆 (8px)".to_string(),
                            },
                            SegOption {
                                key: "0",
                                label: "直角 (0px)".to_string(),
                            },
                        ],
                        active: corner_preset_active.to_string(),
                        dimmed: false,
                    },
                    SettingItem::SliderPair(
                        Box::new(SliderSpec {
                            id: "bento_corner_radius",
                            title: "卡片圆角".to_string(),
                            value: corner_radius as f64,
                            min: 0.0,
                            max: 28.0,
                            step: 1.0,
                            display_value: format!("{corner_radius} px"),
                            dimmed: false,
                            reset_btn: None,
                        }),
                        Box::new(SliderSpec {
                            id: "bento_card_opacity",
                            title: "卡片玻璃不透明度".to_string(),
                            value: card_opacity_pct,
                            min: 50.0,
                            max: 100.0,
                            step: 1.0,
                            display_value: format!("{}%", card_opacity_pct as i32),
                            dimmed: false,
                            reset_btn: None,
                        }),
                    ),
                    SettingItem::Slider {
                        id: "bento_magnetic_gap",
                        title: "磁吸拼接缝隙".to_string(),
                        value: magnetic_gap as f64,
                        min: 4.0,
                        max: 24.0,
                        step: 1.0,
                        display_value: format!("{magnetic_gap} px"),
                        dimmed: false,
                        reset_btn: None,
                    },
                    SettingItem::Toggle {
                        id: "bento_show_seams",
                        title: "拖动时显示柔白磁吸微光对齐线".to_string(),
                        subtitle: None,
                        checked: show_seams,
                        dimmed: false,
                    },
                    SettingItem::Toggle {
                        id: "bento_show_headers",
                        title: "显示卡片区域标题栏".to_string(),
                        subtitle: None,
                        checked: show_headers,
                        dimmed: false,
                    },
                    SettingItem::ActionRow {
                        buttons: vec![ActionBtnSpec {
                            id: "bento_reset_appearance",
                            label: "恢复默认外观".to_string(),
                            style: BtnTone::Secondary,
                        }],
                    },
                ],
            },
            // Card 2
            CardSpec {
                title: "时间组件排版样式".to_string(),
                subtitle: None,
                items: vec![SettingItem::Segmented {
                    id: "widgets_clock_style",
                    title: "时钟组件版式".to_string(),
                    options: vec![
                        SegOption {
                            key: "card",
                            label: "现代卡片".to_string(),
                        },
                        SegOption {
                            key: "minimal",
                            label: "极简大字".to_string(),
                        },
                        SegOption {
                            key: "digital",
                            label: "等宽数显".to_string(),
                        },
                    ],
                    active: clock_style,
                    dimmed: false,
                }],
            },
            // Card 3
            CardSpec {
                title: "天气、时光相册与倒数日配置".to_string(),
                subtitle: Some("修改后可按回车或点击右侧保存按钮立即同步至桌面组件。".to_string()),
                items: vec![
                    SettingItem::TextInput {
                        field_id: FIELD_WEATHER_CITY,
                        label: "天气城市".to_string(),
                        placeholder: "留空则自动定位当前城市".to_string(),
                        is_password: false,
                        show_secret: false,
                        toggle_eye_id: None,
                        action_btn: Some(ActionBtnSpec {
                            id: "widgets_save_city",
                            label: "保存城市".to_string(),
                            style: BtnTone::Secondary,
                        }),
                        dimmed: false,
                    },
                    SettingItem::TextInput {
                        field_id: FIELD_PHOTO_FOLDER,
                        label: "时光相册目录".to_string(),
                        placeholder: "默认系统图片库".to_string(),
                        is_password: false,
                        show_secret: false,
                        toggle_eye_id: None,
                        action_btn: Some(ActionBtnSpec {
                            id: "widgets_browse_photo",
                            label: "选择照片目录".to_string(),
                            style: BtnTone::Secondary,
                        }),
                        dimmed: false,
                    },
                    SettingItem::TextInput {
                        field_id: FIELD_COUNTDOWN_TITLE,
                        label: "倒数日事件名称".to_string(),
                        placeholder: "例如：目标倒计时 / 春节".to_string(),
                        is_password: false,
                        show_secret: false,
                        toggle_eye_id: None,
                        action_btn: None,
                        dimmed: false,
                    },
                    SettingItem::TextInput {
                        field_id: FIELD_COUNTDOWN_DATE,
                        label: "倒数日目标日期".to_string(),
                        placeholder: "YYYY-MM-DD".to_string(),
                        is_password: false,
                        show_secret: false,
                        toggle_eye_id: None,
                        action_btn: Some(ActionBtnSpec {
                            id: "widgets_save_countdown",
                            label: "保存倒数日".to_string(),
                            style: BtnTone::Primary,
                        }),
                        dimmed: false,
                    },
                ],
            },
        ],
    }
}

fn handle_widgets(
    event: SectionEvent,
    view: &mut SettingsView,
    store: &mut ConfigStore,
) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    match event {
        // Hero navigation
        SectionEvent::Action("widgets_goto_studio") => {
            actions.push(SettingsAction::NavigateTab(ConsoleTab::WidgetStudio));
        }
        SectionEvent::Action("widgets_goto_beauty") => {
            actions.push(SettingsAction::NavigateTab(ConsoleTab::Beauty));
        }

        // Card 1: Global skin & wallpaper refraction
        SectionEvent::ChoiceCard {
            id: "widgets_global_skin",
            key,
        } => {
            apply_global_skin(store, key, false);
            save_config(store, &mut actions);
            push_spatial_commit_sync(&mut actions);
            actions.push(SettingsAction::ShowToast(
                format!("已切换光学皮肤为「{}」", describe_material_name(key)),
                ToastKind::Success,
            ));
        }
        SectionEvent::Toggle {
            id: "widgets_wallpaper_refraction",
            next,
        } => {
            store.set_bool(("Widgets", "EnableWallpaperRefraction"), next);
            save_config(store, &mut actions);
            push_spatial_commit_sync(&mut actions);
        }
        SectionEvent::Segmented {
            id: "widgets_glass_quality",
            key,
        } => {
            store.set_str("GlassBackdropQuality", key);
            save_config(store, &mut actions);
            push_spatial_commit_sync(&mut actions);
        }
        SectionEvent::Action("widgets_sync_all_skin") => {
            let cur = store.effective_global_skin();
            apply_global_skin(store, cur, true);
            save_config(store, &mut actions);
            push_spatial_commit_sync(&mut actions);
            actions.push(SettingsAction::ShowToast(
                format!(
                    "已将全站（含 Dock / 顶部条 / 分区框）同步为「{}」",
                    describe_material_name(cur)
                ),
                ToastKind::Success,
            ));
        }
        SectionEvent::Action("widgets_refresh_glass") => {
            actions.push(SettingsAction::IpcRefreshGlass);
            actions.push(SettingsAction::ShowToast(
                "已请求重新采样实时壁纸折射".to_string(),
                ToastKind::Info,
            ));
        }

        // Card 1B: 3D spatial fold & prismatic rim
        SectionEvent::Toggle {
            id: "spatial_fold_enabled",
            next,
        } => {
            store.set_bool("SpatialFoldEnabled", next);
            actions.push(SettingsAction::IpcLiveSpatial(
                "fold_enabled",
                String::new(),
                if next { 1.0 } else { 0.0 },
            ));
            save_config(store, &mut actions);
            push_spatial_commit_sync(&mut actions);
        }
        SectionEvent::Segmented {
            id: "spatial_fold_mode",
            key,
        } => {
            store.set_str("SpatialFoldMode", key);
            actions.push(SettingsAction::IpcLiveSpatial(
                "fold_mode",
                key.to_string(),
                0.0,
            ));
            save_config(store, &mut actions);
            push_spatial_commit_sync(&mut actions);
        }
        SectionEvent::Toggle {
            id: "spatial_hover_flatten",
            next,
        } => {
            store.set_bool("SpatialFoldHoverFlatten", next);
            actions.push(SettingsAction::IpcLiveSpatial(
                "hover_flatten",
                String::new(),
                if next { 1.0 } else { 0.0 },
            ));
            save_config(store, &mut actions);
            push_spatial_commit_sync(&mut actions);
        }
        SectionEvent::Action("spatial_reset_angle") => {
            store.set_f64("SpatialFoldMaxAngle", 0.0);
            actions.push(SettingsAction::IpcLiveSpatial(
                "max_angle",
                String::new(),
                0.0,
            ));
            save_config(store, &mut actions);
            push_spatial_commit_sync(&mut actions);
        }
        SectionEvent::SliderLive { id, value } => {
            apply_spatial_slider(id, value, store, &mut actions);
        }
        SectionEvent::SliderCommit { id, value } => {
            if apply_spatial_slider(id, value, store, &mut actions) {
                save_config(store, &mut actions);
                push_spatial_commit_sync(&mut actions);
            }
        }

        // Card 1C: Bento blocks & magnetic seams
        SectionEvent::Segmented {
            id: "bento_corner_preset",
            key,
        } => {
            let radius = match key {
                "18" => 18,
                "8" => 8,
                "0" => 0,
                _ => 18,
            };
            store.set_i32("BentoCardCornerRadius", radius);
            actions.push(SettingsAction::IpcLiveSpatial(
                "corner_radius",
                String::new(),
                radius as f64,
            ));
            save_config(store, &mut actions);
            push_spatial_commit_sync(&mut actions);
        }
        SectionEvent::Toggle {
            id: "bento_show_seams",
            next,
        } => {
            store.set_bool("BentoShowMagneticSeams", next);
            actions.push(SettingsAction::IpcLiveSpatial(
                "show_seams",
                String::new(),
                if next { 1.0 } else { 0.0 },
            ));
            save_config(store, &mut actions);
            push_spatial_commit_sync(&mut actions);
        }
        SectionEvent::Toggle {
            id: "bento_show_headers",
            next,
        } => {
            store.set_bool("BentoShowCardHeaders", next);
            actions.push(SettingsAction::IpcLiveSpatial(
                "show_headers",
                String::new(),
                if next { 1.0 } else { 0.0 },
            ));
            save_config(store, &mut actions);
            push_spatial_commit_sync(&mut actions);
        }
        SectionEvent::Action("bento_reset_appearance") => {
            reset_spatial_and_bento_defaults(store, &mut actions);
        }

        // Card 2: Clock style
        SectionEvent::Segmented {
            id: "widgets_clock_style",
            key,
        } => {
            store.set_str(("Widgets", "ClockStyle"), key);
            save_config(store, &mut actions);
            push_beauty_sync(&mut actions);
        }

        // Card 3: Weather city, photo folder, countdown
        SectionEvent::Action("widgets_save_city") => {
            let city = view.text_value(FIELD_WEATHER_CITY).trim().to_string();
            save_weather_city(view, store, city, true, &mut actions);
        }
        SectionEvent::TextCommit {
            field_id: FIELD_WEATHER_CITY,
            value,
        } => {
            save_weather_city(view, store, value.trim().to_string(), true, &mut actions);
        }
        SectionEvent::TextBlur {
            field_id: FIELD_WEATHER_CITY,
            value,
        } => {
            let trimmed = value.trim().to_string();
            if store.get_str(("Widgets", "WeatherCity"), "") != trimmed {
                save_weather_city(view, store, trimmed, false, &mut actions);
            }
        }
        SectionEvent::Action("widgets_browse_photo") => {
            actions.push(SettingsAction::RequestBrowsePhotoFolder);
        }
        SectionEvent::TextCommit {
            field_id: FIELD_PHOTO_FOLDER,
            value,
        } => {
            save_photo_folder(view, store, value.trim().to_string(), true, &mut actions);
        }
        SectionEvent::TextBlur {
            field_id: FIELD_PHOTO_FOLDER,
            value,
        } => {
            let trimmed = value.trim().to_string();
            if store.get_str(("Widgets", "PhotoFolder"), "") != trimmed {
                save_photo_folder(view, store, trimmed, false, &mut actions);
            }
        }
        SectionEvent::Action("widgets_save_countdown") => {
            save_countdown_both(view, store, true, &mut actions);
        }
        SectionEvent::TextCommit {
            field_id: FIELD_COUNTDOWN_TITLE | FIELD_COUNTDOWN_DATE,
            ..
        } => {
            save_countdown_both(view, store, true, &mut actions);
        }
        SectionEvent::TextBlur {
            field_id: FIELD_COUNTDOWN_TITLE,
            value,
        } => {
            let trimmed = value.trim().to_string();
            let effective = if trimmed.is_empty() {
                "目标倒计时".to_string()
            } else {
                trimmed
            };
            if store.get_str(("Widgets", "CountdownTitle"), "目标倒计时") != effective {
                store.set_str(("Widgets", "CountdownTitle"), &effective);
                view.set_text_value(FIELD_COUNTDOWN_TITLE, effective);
                save_config(store, &mut actions);
                push_beauty_sync(&mut actions);
            }
        }
        SectionEvent::TextBlur {
            field_id: FIELD_COUNTDOWN_DATE,
            value,
        } => {
            let trimmed = value.trim().to_string();
            if store.get_str(("Widgets", "CountdownTargetDate"), "") != trimmed {
                store.set_str(("Widgets", "CountdownTargetDate"), &trimmed);
                view.set_text_value(FIELD_COUNTDOWN_DATE, trimmed);
                save_config(store, &mut actions);
                push_beauty_sync(&mut actions);
            }
        }
        _ => {}
    }
    actions
}

fn apply_spatial_slider(
    id: &'static str,
    value: f64,
    store: &mut ConfigStore,
    actions: &mut Vec<SettingsAction>,
) -> bool {
    match id {
        "spatial_max_angle" => {
            let v = value.round().clamp(0.0, 22.0);
            store.set_f64("SpatialFoldMaxAngle", v);
            actions.push(SettingsAction::IpcLiveSpatial("max_angle", String::new(), v));
            true
        }
        "spatial_flat_center" => {
            let ratio = value.round().clamp(10.0, 50.0) / 100.0;
            store.set_f64("SpatialFoldFlatCenterRatio", ratio);
            actions.push(SettingsAction::IpcLiveSpatial(
                "flat_center",
                String::new(),
                ratio,
            ));
            true
        }
        "spatial_rim_intensity" => {
            let ratio = value.round().clamp(0.0, 100.0) / 100.0;
            store.set_f64("PrismaticRimIntensity", ratio);
            actions.push(SettingsAction::IpcLiveSpatial(
                "rim_intensity",
                String::new(),
                ratio,
            ));
            true
        }
        "spatial_hover_ratio" => {
            let ratio = value.round().clamp(0.0, 60.0) / 100.0;
            store.set_f64("SpatialFoldHoverFlattenRatio", ratio);
            actions.push(SettingsAction::IpcLiveSpatial(
                "hover_flatten_ratio",
                String::new(),
                ratio,
            ));
            true
        }
        "bento_icon_size" => {
            let sz = value.round().clamp(22.0, 52.0) as i32;
            store.set_i32("BentoIconSize", sz);
            actions.push(SettingsAction::IpcLiveSpatial(
                "icon_size",
                String::new(),
                sz as f64,
            ));
            true
        }
        "bento_label_font" => {
            let pt = (value.clamp(8.0, 14.0) * 2.0).round() / 2.0;
            store.set_f64("BentoLabelFontSize", pt);
            actions.push(SettingsAction::IpcLiveSpatial(
                "label_font_size",
                String::new(),
                pt,
            ));
            true
        }
        "bento_corner_radius" => {
            let r = value.round().clamp(0.0, 28.0) as i32;
            store.set_i32("BentoCardCornerRadius", r);
            actions.push(SettingsAction::IpcLiveSpatial(
                "corner_radius",
                String::new(),
                r as f64,
            ));
            true
        }
        "bento_card_opacity" => {
            let op = value.round().clamp(50.0, 100.0) / 100.0;
            store.set_f64("BentoCardOpacity", op);
            actions.push(SettingsAction::IpcLiveSpatial(
                "card_opacity",
                String::new(),
                op,
            ));
            true
        }
        "bento_magnetic_gap" => {
            let gap = value.round().clamp(4.0, 24.0) as i32;
            store.set_i32("BentoMagneticGapPx", gap);
            actions.push(SettingsAction::IpcLiveSpatial(
                "magnetic_gap",
                String::new(),
                gap as f64,
            ));
            true
        }
        _ => false,
    }
}

fn reset_spatial_and_bento_defaults(store: &mut ConfigStore, actions: &mut Vec<SettingsAction>) {
    // 7 Spatial Fold & Prismatic Rim defaults
    store.set_bool("SpatialFoldEnabled", true);
    store.set_str("SpatialFoldMode", "adaptive");
    store.set_bool("SpatialFoldHoverFlatten", true);
    store.set_f64("SpatialFoldMaxAngle", 10.0);
    store.set_f64("SpatialFoldFlatCenterRatio", 0.30);
    store.set_f64("PrismaticRimIntensity", 0.78);
    store.set_f64("SpatialFoldHoverFlattenRatio", 0.32);

    // 7 Bento desktop block & magnetic seam defaults
    store.set_i32("BentoIconSize", 34);
    store.set_f64("BentoLabelFontSize", 10.0);
    store.set_i32("BentoCardCornerRadius", 18);
    store.set_f64("BentoCardOpacity", 0.96);
    store.set_i32("BentoMagneticGapPx", 10);
    store.set_bool("BentoShowMagneticSeams", true);
    store.set_bool("BentoShowCardHeaders", true);

    // Push all 14 live preview updates to resident host
    actions.push(SettingsAction::IpcLiveSpatial(
        "fold_enabled",
        String::new(),
        1.0,
    ));
    actions.push(SettingsAction::IpcLiveSpatial(
        "fold_mode",
        "adaptive".to_string(),
        0.0,
    ));
    actions.push(SettingsAction::IpcLiveSpatial(
        "hover_flatten",
        String::new(),
        1.0,
    ));
    actions.push(SettingsAction::IpcLiveSpatial(
        "max_angle",
        String::new(),
        10.0,
    ));
    actions.push(SettingsAction::IpcLiveSpatial(
        "flat_center",
        String::new(),
        0.30,
    ));
    actions.push(SettingsAction::IpcLiveSpatial(
        "rim_intensity",
        String::new(),
        0.78,
    ));
    actions.push(SettingsAction::IpcLiveSpatial(
        "hover_flatten_ratio",
        String::new(),
        0.32,
    ));
    actions.push(SettingsAction::IpcLiveSpatial(
        "icon_size",
        String::new(),
        34.0,
    ));
    actions.push(SettingsAction::IpcLiveSpatial(
        "label_font_size",
        String::new(),
        10.0,
    ));
    actions.push(SettingsAction::IpcLiveSpatial(
        "corner_radius",
        String::new(),
        18.0,
    ));
    actions.push(SettingsAction::IpcLiveSpatial(
        "card_opacity",
        String::new(),
        0.96,
    ));
    actions.push(SettingsAction::IpcLiveSpatial(
        "magnetic_gap",
        String::new(),
        10.0,
    ));
    actions.push(SettingsAction::IpcLiveSpatial(
        "show_seams",
        String::new(),
        1.0,
    ));
    actions.push(SettingsAction::IpcLiveSpatial(
        "show_headers",
        String::new(),
        1.0,
    ));

    save_config(store, actions);
    push_spatial_commit_sync(actions);
    actions.push(SettingsAction::ShowToast(
        "已恢复空间折页与桌面积木默认外观".to_string(),
        ToastKind::Success,
    ));
}

fn save_weather_city(
    view: &mut SettingsView,
    store: &mut ConfigStore,
    city: String,
    notify: bool,
    actions: &mut Vec<SettingsAction>,
) {
    store.set_str(("Widgets", "WeatherCity"), &city);
    view.set_text_value(FIELD_WEATHER_CITY, city.as_str());
    save_config(store, actions);
    push_beauty_sync(actions);
    if notify {
        let msg = if city.is_empty() {
            "天气城市已清空，将自动定位当前城市".to_string()
        } else {
            format!("天气城市已保存为「{city}」")
        };
        actions.push(SettingsAction::ShowToast(msg, ToastKind::Success));
    }
}

fn save_photo_folder(
    view: &mut SettingsView,
    store: &mut ConfigStore,
    folder: String,
    notify: bool,
    actions: &mut Vec<SettingsAction>,
) {
    store.set_str(("Widgets", "PhotoFolder"), &folder);
    view.set_text_value(FIELD_PHOTO_FOLDER, folder.as_str());
    save_config(store, actions);
    push_beauty_sync(actions);
    if notify {
        let msg = if folder.is_empty() {
            "相册目录已恢复为默认系统图片库".to_string()
        } else {
            "时光相册目录已更新".to_string()
        };
        actions.push(SettingsAction::ShowToast(msg, ToastKind::Success));
    }
}

fn save_countdown_both(
    view: &mut SettingsView,
    store: &mut ConfigStore,
    notify: bool,
    actions: &mut Vec<SettingsAction>,
) {
    let raw_title = view.text_value(FIELD_COUNTDOWN_TITLE).trim().to_string();
    let title = if raw_title.is_empty() {
        "目标倒计时".to_string()
    } else {
        raw_title
    };
    let date = view.text_value(FIELD_COUNTDOWN_DATE).trim().to_string();
    store.set_str(("Widgets", "CountdownTitle"), &title);
    store.set_str(("Widgets", "CountdownTargetDate"), &date);
    view.set_text_value(FIELD_COUNTDOWN_TITLE, title);
    view.set_text_value(FIELD_COUNTDOWN_DATE, date);
    save_config(store, actions);
    push_beauty_sync(actions);
    if notify {
        actions.push(SettingsAction::ShowToast(
            "倒数日配置已保存".to_string(),
            ToastKind::Success,
        ));
    }
}
