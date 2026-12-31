//! Sections 1–5 (`global_skin`, `taskbar`, `dock`, `topbar`, `island`).
//!
//! Full 1:1 implementation of Group 1 (Global Style) and Group 2 (Desktop Bars & Dynamic Island)
//! in strict Monochrome Obsidian styling with 60Hz live preview IPC and atomic JSON persistence.

use serde_json::{Value, json};

use crate::config_store::ConfigStore;
use crate::desktop_scan::DesktopEntry;
use crate::settings_view::ui::{
    ActionBtnSpec, BtnTone, CardSpec, ChoiceCardSpec, HeroSpec, HeroToggle, PillItem,
    SectionPageSpec, SegOption, SettingItem, SliderSpec, SubTabSpec,
};
use crate::settings_view::{
    SectionEvent, SettingsAction, SettingsView, apply_global_skin, describe_material_name,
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
    entries: &[DesktopEntry],
) -> Option<SectionPageSpec> {
    match section {
        "global_skin" => Some(build_global_skin(store)),
        "taskbar" => Some(build_taskbar(view, store)),
        "dock" => Some(build_dock(view, store, entries)),
        "topbar" => Some(build_topbar(view, store)),
        "island" => Some(build_island(store)),
        _ => None,
    }
}

pub fn handle_event(
    section: &str,
    event: SectionEvent,
    _view: &mut SettingsView,
    store: &mut ConfigStore,
    entries: &[DesktopEntry],
) -> Vec<SettingsAction> {
    match section {
        "global_skin" => handle_global_skin(event, store),
        "taskbar" => handle_taskbar(event, store),
        "dock" => handle_dock(event, store, entries),
        "topbar" => handle_topbar(event, store),
        "island" => handle_island(event, store),
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Shared Monochrome Obsidian Primitives & Helpers
// ---------------------------------------------------------------------------

#[inline]
fn round_1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

#[inline]
fn round_2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn save_or_toast(store: &ConfigStore, actions: &mut Vec<SettingsAction>) {
    if let Err(err) = store.save_atomic() {
        actions.push(SettingsAction::ShowToast(
            format!("保存配置失败：{err}"),
            ToastKind::Error,
        ));
    }
}

fn seg(key: &'static str, label: &str) -> SegOption {
    SegOption {
        key,
        label: label.to_string(),
    }
}

fn hero_toggle(id: &'static str, checked: bool) -> Option<HeroToggle> {
    Some(HeroToggle {
        id,
        label: if checked { "已开启" } else { "未开启" }.to_string(),
        checked,
    })
}

fn action_btn(id: &'static str, label: &str, style: BtnTone) -> ActionBtnSpec {
    ActionBtnSpec {
        id,
        label: label.to_string(),
        style,
    }
}

fn slider_spec(
    id: &'static str,
    title: &str,
    value: f64,
    min: f64,
    max: f64,
    step: f64,
    display_value: String,
    dimmed: bool,
) -> Box<SliderSpec> {
    Box::new(SliderSpec {
        id,
        title: title.to_string(),
        value,
        min,
        max,
        step,
        display_value,
        dimmed,
        reset_btn: None,
    })
}

fn skin_card(key: &'static str) -> ChoiceCardSpec {
    match key {
        "aurora" => ChoiceCardSpec {
            key: "aurora",
            title: "极光冰晶".to_string(),
            subtitle: "冰蓝折光与冷白高光边缘".to_string(),
            swatch_a: Color::from_rgb(0x52, 0xDB, 0xFF),
            swatch_b: Color::from_rgb(0x0E, 0x3B, 0x6F),
            rim: Color::from_rgba(216, 245, 255, 230),
        },
        "crystal" => ChoiceCardSpec {
            key: "crystal",
            title: "清透水晶".to_string(),
            subtitle: "高透亮边与锐利玻璃折光".to_string(),
            swatch_a: Color::from_rgb(0xEE, 0xF7, 0xFF),
            swatch_b: Color::from_rgb(0x78, 0x9E, 0xC6),
            rim: Color::from_rgba(255, 255, 255, 245),
        },
        "obsidian" => ChoiceCardSpec {
            key: "obsidian",
            title: "黑曜石".to_string(),
            subtitle: "深炭哑光与内敛金属描边".to_string(),
            swatch_a: Color::from_rgb(0x25, 0x28, 0x30),
            swatch_b: Color::from_rgb(0x0B, 0x0C, 0x10),
            rim: Color::from_rgba(196, 205, 220, 175),
        },
        "frosted" => ChoiceCardSpec {
            key: "frosted",
            title: "柔雾磨砂".to_string(),
            subtitle: "细腻雾面与低眩光漫反射".to_string(),
            swatch_a: Color::from_rgb(0xC0, 0xC8, 0xD4),
            swatch_b: Color::from_rgb(0x6B, 0x75, 0x86),
            rim: Color::from_rgba(236, 241, 248, 185),
        },
        "minimal" => ChoiceCardSpec {
            key: "minimal",
            title: "极简轻框".to_string(),
            subtitle: "极细轻边与低视觉干扰留白".to_string(),
            swatch_a: Color::from_rgb(0x13, 0x15, 0x1B),
            swatch_b: Color::from_rgb(0x13, 0x15, 0x1B),
            rim: Color::from_rgba(240, 244, 252, 220),
        },
        "reflection" => ChoiceCardSpec {
            key: "reflection",
            title: "镜面倒影".to_string(),
            subtitle: "玻璃台面与图标镜面倒影".to_string(),
            swatch_a: Color::from_rgb(0x3B, 0x4D, 0x6B),
            swatch_b: Color::from_rgb(0x14, 0x1A, 0x26),
            rim: Color::from_rgba(205, 222, 245, 175),
        },
        _ => ChoiceCardSpec {
            key: "liquid",
            title: "液态玻璃".to_string(),
            subtitle: "水润透光与柔滑光学边缘".to_string(),
            swatch_a: Color::from_rgb(0x38, 0x4E, 0x72),
            swatch_b: Color::from_rgb(0x10, 0x15, 0x23),
            rim: Color::from_rgba(206, 226, 255, 185),
        },
    }
}

fn bar_skin_cards() -> Vec<ChoiceCardSpec> {
    vec![
        skin_card("liquid"),
        skin_card("reflection"),
        skin_card("aurora"),
        skin_card("obsidian"),
        skin_card("crystal"),
    ]
}

fn conflict_banner(view: &SettingsView, prefer_taskbarx: bool) -> Option<SettingItem> {
    let taskbarx = view.runtime.taskbarx_running;
    let nexus = view.runtime.nexus_running;
    if !taskbarx && !nexus {
        return None;
    }
    let show_taskbarx = (prefer_taskbarx && taskbarx) || (!nexus && taskbarx);
    if show_taskbarx {
        Some(SettingItem::Banner {
            text: "检测到外部任务栏美化进程 TaskbarX 正在运行，可能与 DeskPilot 内置任务栏接管产生冲突。".to_string(),
            positive: false,
            action_btn: Some(action_btn(
                "kill_taskbarx",
                "结束 TaskbarX 并接管",
                BtnTone::Danger,
            )),
        })
    } else {
        Some(SettingItem::Banner {
            text: "检测到外部进程 Nexus Dock 正在运行，可能与 DeskPilot 内置悬浮 Dock 产生冲突。".to_string(),
            positive: false,
            action_btn: Some(action_btn(
                "kill_nexus",
                "结束 Nexus 并接管",
                BtnTone::Danger,
            )),
        })
    }
}

fn layer_options() -> Vec<SegOption> {
    vec![
        seg("desktop", "贴合桌面底层"),
        seg("smart", "智能避让重叠窗口"),
        seg("topmost", "始终置顶悬浮"),
    ]
}

fn orientation_options() -> Vec<SegOption> {
    vec![seg("horizontal", "水平排列"), seg("vertical", "垂直排列")]
}

fn hover_effect_options() -> Vec<SegOption> {
    vec![
        seg("magnify", "波浪推开放大"),
        seg("bounce", "轻盈上浮弹跳"),
        seg("glow", "柔和发光聚焦"),
        seg("none", "关闭动效"),
    ]
}

// ---------------------------------------------------------------------------
// Section 1: global_skin
// ---------------------------------------------------------------------------

fn build_global_skin(store: &ConfigStore) -> SectionPageSpec {
    let current_skin = store.effective_global_skin().to_string();
    let refraction = store.get_bool(("Widgets", "EnableWallpaperRefraction"), true);
    let quality = store.get_str("GlassBackdropQuality", "balanced");

    SectionPageSpec {
        hero: HeroSpec {
            title: "全局风格与皮肤".to_string(),
            subtitle: "统一控制全站光学玻璃材质、真实壁纸边缘折射与采样画质".to_string(),
            master_toggle: None,
            actions: vec![action_btn(
                "global_refresh_glass",
                "重新采样实时壁纸折射",
                BtnTone::Secondary,
            )],
        },
        conflict_banner: None,
        subtabs: None,
        cards: vec![
            CardSpec {
                title: "全站光学玻璃皮肤".to_string(),
                subtitle: Some(
                    "点击卡片原子同步全站 9 处视觉材质，绝不修改任何分区/组件坐标与尺寸"
                        .to_string(),
                ),
                items: vec![
                    SettingItem::ChoiceGrid {
                        id: "global_skin_choice",
                        cols: 3,
                        cards: vec![
                            skin_card("aurora"),
                            skin_card("liquid"),
                            skin_card("crystal"),
                            skin_card("obsidian"),
                            skin_card("frosted"),
                            skin_card("minimal"),
                        ],
                        active: current_skin,
                    },
                    SettingItem::HintText {
                        text: "全站皮肤切换将同步更新桌面分区边框、悬浮组件、液态轮盘、灵动岛、剪贴板历史、全局秒搜、Dock 与顶部系统条外观，所有位置坐标与固定图标列表保持不变。".to_string(),
                    },
                ],
            },
            CardSpec {
                title: "光学折射与采样画质".to_string(),
                subtitle: None,
                items: vec![
                    SettingItem::Toggle {
                        id: "global_refraction",
                        title: "真实壁纸边缘折射与悬浮投影".to_string(),
                        subtitle: Some(
                            "采集实时壁纸纹理驱动玻璃边缘折射光带与柔和悬浮阴影".to_string(),
                        ),
                        checked: refraction,
                        dimmed: false,
                    },
                    SettingItem::Segmented {
                        id: "global_backdrop_quality",
                        title: "光学折射采集画质".to_string(),
                        options: vec![
                            seg("performance", "省内存 640×360"),
                            seg("balanced", "均衡 1280×720（推荐）"),
                            seg("ultra", "超清 1920×1080"),
                        ],
                        active: quality,
                        dimmed: false,
                    },
                    SettingItem::ActionRow {
                        buttons: vec![action_btn(
                            "global_refresh_glass",
                            "重新采样实时壁纸折射",
                            BtnTone::Primary,
                        )],
                    },
                ],
            },
        ],
    }
}

fn handle_global_skin(event: SectionEvent, store: &mut ConfigStore) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    match event {
        SectionEvent::ChoiceCard {
            id: "global_skin_choice",
            key,
        } => {
            apply_global_skin(store, key, true);
            save_or_toast(store, &mut actions);
            actions.push(SettingsAction::IpcSyncBeauty);
            actions.push(SettingsAction::IpcSyncZones);
            actions.push(SettingsAction::IpcRefreshTray);
            actions.push(SettingsAction::IpcRefreshGlass);
            actions.push(SettingsAction::ShowToast(
                format!("已同步全站光学皮肤：{}", describe_material_name(key)),
                ToastKind::Success,
            ));
        }
        SectionEvent::Toggle {
            id: "global_refraction",
            next,
        } => {
            store.set_bool(("Widgets", "EnableWallpaperRefraction"), next);
            save_or_toast(store, &mut actions);
            actions.push(SettingsAction::IpcSyncBeauty);
            actions.push(SettingsAction::IpcRefreshTray);
            actions.push(SettingsAction::IpcRefreshGlass);
        }
        SectionEvent::Segmented {
            id: "global_backdrop_quality",
            key,
        } => {
            store.set_str("GlassBackdropQuality", key);
            save_or_toast(store, &mut actions);
            actions.push(SettingsAction::IpcSyncBeauty);
            actions.push(SettingsAction::IpcRefreshTray);
            actions.push(SettingsAction::IpcRefreshGlass);
        }
        SectionEvent::Action("global_refresh_glass") => {
            actions.push(SettingsAction::IpcRefreshGlass);
            actions.push(SettingsAction::ShowToast(
                "已触发实时壁纸光学折射重新采样".to_string(),
                ToastKind::Info,
            ));
        }
        _ => {}
    }
    actions
}

// ---------------------------------------------------------------------------
// Section 2: taskbar
// ---------------------------------------------------------------------------

fn build_taskbar(view: &SettingsView, store: &ConfigStore) -> SectionPageSpec {
    let enabled = store.get_bool(("TaskbarBeauty", "Enabled"), false);
    let style = store.get_str(("TaskbarBeauty", "Style"), "transparent");
    let center_icons = store.get_bool(("TaskbarBeauty", "CenterIcons"), true);
    let smooth_anim = store.get_bool(("TaskbarBeauty", "SmoothAnimation"), true);
    let opaque_max = store.get_bool(("TaskbarBeauty", "OpaqueOnMaximize"), false);

    let auto_hide = store.get_bool(("TaskbarBeauty", "AutoHideTaskbar"), false);
    let reveal_edge = store.get_bool(("TaskbarBeauty", "RevealOnFullscreenEdge"), true);
    let skip_games = store.get_bool(("TaskbarBeauty", "SkipEdgeRevealInGames"), true);
    let hide_search = store.get_bool(("TaskbarBeauty", "HideTaskbarSearch"), false);
    let hide_taskview = store.get_bool(("TaskbarBeauty", "HideTaskbarTaskView"), false);

    let contrast_raw = store.get_str(("TaskbarBeauty", "TaskbarContrastMode"), "auto");
    let contrast = if contrast_raw.trim().is_empty() {
        "auto".to_string()
    } else {
        contrast_raw
    };
    let bg_alpha = store
        .get_i32(("TaskbarBeauty", "BackgroundAlpha"), 45)
        .clamp(0, 100);
    let h_offset = store
        .get_i32(("TaskbarBeauty", "HorizontalOffsetPx"), 0)
        .clamp(-300, 300);
    let anim_speed = store
        .get_f64(("TaskbarBeauty", "AnimationSpeed"), 0.34)
        .clamp(0.10, 0.60);
    let reveal_delay = store
        .get_i32(("TaskbarBeauty", "EdgeRevealDelayMs"), 140)
        .clamp(0, 500);

    SectionPageSpec {
        hero: HeroSpec {
            title: "原生任务栏".to_string(),
            subtitle: "透明/毛玻璃背景样式、图标居中平滑动画、自动隐藏接管与系统安全还原"
                .to_string(),
            master_toggle: hero_toggle("tb_enabled", enabled),
            actions: vec![action_btn("tb_restore", "还原系统默认", BtnTone::Danger)],
        },
        conflict_banner: conflict_banner(view, true),
        subtabs: None,
        cards: vec![
            CardSpec {
                title: "背景样式与图标排布".to_string(),
                subtitle: None,
                items: vec![
                    SettingItem::Segmented {
                        id: "tb_style",
                        title: "背景样式".to_string(),
                        options: vec![
                            seg("transparent", "全透明"),
                            seg("blur", "毛玻璃模糊"),
                            seg("acrylic", "亚克力深玻"),
                            seg("translucent", "深色半透"),
                            seg("default", "系统默认"),
                        ],
                        active: style,
                        dimmed: false,
                    },
                    SettingItem::Toggle {
                        id: "tb_center_icons",
                        title: "任务栏图标居中对齐".to_string(),
                        subtitle: None,
                        checked: center_icons,
                        dimmed: false,
                    },
                    SettingItem::Toggle {
                        id: "tb_smooth_anim",
                        title: "图标平滑滑动动画".to_string(),
                        subtitle: None,
                        checked: smooth_anim,
                        dimmed: !center_icons,
                    },
                    SettingItem::Toggle {
                        id: "tb_opaque_max",
                        title: "窗口最大化时自动切回毛玻璃".to_string(),
                        subtitle: None,
                        checked: opaque_max,
                        dimmed: false,
                    },
                ],
            },
            CardSpec {
                title: "自动隐藏接管与精简项".to_string(),
                subtitle: None,
                items: vec![
                    SettingItem::Toggle {
                        id: "tb_auto_hide",
                        title: "接管系统自动隐藏任务栏".to_string(),
                        subtitle: Some(
                            "开启时自动联动启用原生任务栏接管，退出或崩溃时自动还原原状态"
                                .to_string(),
                        ),
                        checked: auto_hide,
                        dimmed: false,
                    },
                    SettingItem::Toggle {
                        id: "tb_reveal_edge",
                        title: "全屏/无边框应用贴边穿透唤出".to_string(),
                        subtitle: None,
                        checked: reveal_edge,
                        dimmed: !auto_hide,
                    },
                    SettingItem::Toggle {
                        id: "tb_skip_games",
                        title: "全屏游戏防误触保护".to_string(),
                        subtitle: None,
                        checked: skip_games,
                        dimmed: !auto_hide || !reveal_edge,
                    },
                    SettingItem::Toggle {
                        id: "tb_hide_search",
                        title: "隐藏任务栏搜索框".to_string(),
                        subtitle: None,
                        checked: hide_search,
                        dimmed: false,
                    },
                    SettingItem::Toggle {
                        id: "tb_hide_taskview",
                        title: "隐藏任务视图按钮".to_string(),
                        subtitle: None,
                        checked: hide_taskview,
                        dimmed: false,
                    },
                ],
            },
            CardSpec {
                title: "文字对比度与参数微调".to_string(),
                subtitle: None,
                items: vec![
                    SettingItem::Segmented {
                        id: "tb_contrast",
                        title: "文字/图标对比".to_string(),
                        options: vec![
                            seg("auto", "智能对比衬底"),
                            seg("white", "固定纯白高亮"),
                            seg("system", "跟随系统默认"),
                        ],
                        active: contrast,
                        dimmed: false,
                    },
                    SettingItem::SliderPair(
                        slider_spec(
                            "tb_bg_alpha",
                            "背景不透明度",
                            bg_alpha as f64,
                            0.0,
                            100.0,
                            1.0,
                            format!("{bg_alpha}%"),
                            false,
                        ),
                        slider_spec(
                            "tb_h_offset",
                            "居中水平偏移",
                            h_offset as f64,
                            -300.0,
                            300.0,
                            2.0,
                            format!("{h_offset} px"),
                            !center_icons,
                        ),
                    ),
                    SettingItem::SliderPair(
                        slider_spec(
                            "tb_anim_speed",
                            "居中滑动速度",
                            anim_speed,
                            0.10,
                            0.60,
                            0.02,
                            format!("{anim_speed:.2}"),
                            !center_icons || !smooth_anim,
                        ),
                        slider_spec(
                            "tb_reveal_delay",
                            "贴边唤出延迟",
                            reveal_delay as f64,
                            0.0,
                            500.0,
                            20.0,
                            format!("{reveal_delay} ms"),
                            !auto_hide,
                        ),
                    ),
                ],
            },
        ],
    }
}

fn apply_taskbar_slider(id: &'static str, value: f64, store: &mut ConfigStore) -> bool {
    match id {
        "tb_bg_alpha" => {
            store.set_i32(
                ("TaskbarBeauty", "BackgroundAlpha"),
                (value.round() as i32).clamp(0, 100),
            );
            true
        }
        "tb_h_offset" => {
            store.set_i32(
                ("TaskbarBeauty", "HorizontalOffsetPx"),
                (value.round() as i32).clamp(-300, 300),
            );
            true
        }
        "tb_anim_speed" => {
            store.set_f64(
                ("TaskbarBeauty", "AnimationSpeed"),
                round_2(value.clamp(0.10, 0.60)),
            );
            true
        }
        "tb_reveal_delay" => {
            store.set_i32(
                ("TaskbarBeauty", "EdgeRevealDelayMs"),
                (value.round() as i32).clamp(0, 500),
            );
            true
        }
        _ => false,
    }
}

fn handle_taskbar(event: SectionEvent, store: &mut ConfigStore) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    match event {
        SectionEvent::Toggle { id, next } => match id {
            "tb_enabled" => {
                store.set_bool(("TaskbarBeauty", "Enabled"), next);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcRefreshTray);
            }
            "tb_center_icons" => {
                store.set_bool(("TaskbarBeauty", "CenterIcons"), next);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcRefreshTray);
            }
            "tb_smooth_anim" => {
                store.set_bool(("TaskbarBeauty", "SmoothAnimation"), next);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcTaskbarAction("notify"));
            }
            "tb_opaque_max" => {
                store.set_bool(("TaskbarBeauty", "OpaqueOnMaximize"), next);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcTaskbarAction("notify"));
            }
            "tb_auto_hide" => {
                store.set_bool(("TaskbarBeauty", "AutoHideTaskbar"), next);
                if next {
                    store.set_bool(("TaskbarBeauty", "Enabled"), true);
                }
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcTaskbarAction("sync"));
                actions.push(SettingsAction::IpcRefreshTray);
            }
            "tb_reveal_edge" => {
                store.set_bool(("TaskbarBeauty", "RevealOnFullscreenEdge"), next);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcTaskbarAction("notify"));
            }
            "tb_skip_games" => {
                store.set_bool(("TaskbarBeauty", "SkipEdgeRevealInGames"), next);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcTaskbarAction("notify"));
            }
            "tb_hide_search" => {
                store.set_bool(("TaskbarBeauty", "HideTaskbarSearch"), next);
                if next {
                    store.set_bool(("TaskbarBeauty", "Enabled"), true);
                }
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcTaskbarAction("sync"));
                actions.push(SettingsAction::IpcRefreshTray);
            }
            "tb_hide_taskview" => {
                store.set_bool(("TaskbarBeauty", "HideTaskbarTaskView"), next);
                if next {
                    store.set_bool(("TaskbarBeauty", "Enabled"), true);
                }
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcTaskbarAction("sync"));
                actions.push(SettingsAction::IpcRefreshTray);
            }
            _ => {}
        },
        SectionEvent::Segmented { id, key } => match id {
            "tb_style" => {
                store.set_str(("TaskbarBeauty", "Style"), key);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcRefreshTray);
            }
            "tb_contrast" => {
                let highlight = key != "system";
                store.set_str(("TaskbarBeauty", "TaskbarContrastMode"), key);
                store.set_bool(("TaskbarBeauty", "HighlightTaskbarIcons"), highlight);
                if highlight {
                    store.set_bool(("TaskbarBeauty", "Enabled"), true);
                }
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcTaskbarAction("sync"));
                actions.push(SettingsAction::IpcRefreshTray);
            }
            _ => {}
        },
        SectionEvent::SliderLive { id, value } => {
            let _ = apply_taskbar_slider(id, value, store);
        }
        SectionEvent::SliderCommit { id, value } => {
            if apply_taskbar_slider(id, value, store) {
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcTaskbarAction("notify"));
            }
        }
        SectionEvent::Action("tb_restore") => {
            store.set_bool(("TaskbarBeauty", "Enabled"), false);
            store.set_bool(("TaskbarBeauty", "AutoHideTaskbar"), false);
            store.set_bool(("TaskbarBeauty", "HideDesktopIcons"), false);
            store.set_bool(("TaskbarBeauty", "HideTaskbarSearch"), false);
            store.set_bool(("TaskbarBeauty", "HideTaskbarTaskView"), false);
            save_or_toast(store, &mut actions);
            actions.push(SettingsAction::IpcSyncBeauty);
            actions.push(SettingsAction::IpcTaskbarAction("restore"));
            actions.push(SettingsAction::IpcSyncZones);
            actions.push(SettingsAction::IpcRefreshTray);
            actions.push(SettingsAction::ShowToast(
                "已还原任务栏系统默认状态".to_string(),
                ToastKind::Success,
            ));
        }
        SectionEvent::Action("kill_taskbarx") => {
            actions.push(SettingsAction::RequestKillConflictProcess("TaskbarX"));
        }
        SectionEvent::Action("kill_nexus") => {
            actions.push(SettingsAction::RequestKillConflictProcess("Nexus"));
        }
        _ => {}
    }
    actions
}

// ---------------------------------------------------------------------------
// Section 5: island
// ---------------------------------------------------------------------------

fn build_island(store: &ConfigStore) -> SectionPageSpec {
    let enabled = store.get_bool(("DynamicIsland", "Enabled"), false);
    let skin = store.get_str(("DynamicIsland", "Skin"), "liquid");

    SectionPageSpec {
        hero: HeroSpec {
            title: "顶部灵动岛".to_string(),
            subtitle: "常驻媒体播放与系统状态悬浮胶囊，支持独立光学外观皮肤切换".to_string(),
            master_toggle: hero_toggle("island_enabled", enabled),
            actions: Vec::new(),
        },
        conflict_banner: None,
        subtabs: None,
        cards: vec![CardSpec {
            title: "光学外观皮肤".to_string(),
            subtitle: Some("选择顶部灵动岛的独立材质风格".to_string()),
            items: vec![SettingItem::ChoiceGrid {
                id: "island_skin",
                cols: 2,
                cards: vec![
                    skin_card("obsidian"),
                    skin_card("liquid"),
                    skin_card("aurora"),
                    skin_card("crystal"),
                ],
                active: skin,
            }],
        }],
    }
}

fn handle_island(event: SectionEvent, store: &mut ConfigStore) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    match event {
        SectionEvent::Toggle {
            id: "island_enabled",
            next,
        } => {
            store.set_bool(("DynamicIsland", "Enabled"), next);
            save_or_toast(store, &mut actions);
            actions.push(SettingsAction::IpcSyncBeauty);
            actions.push(SettingsAction::IpcRefreshTray);
        }
        SectionEvent::ChoiceCard {
            id: "island_skin",
            key,
        } => {
            store.set_str(("DynamicIsland", "Skin"), key);
            save_or_toast(store, &mut actions);
            actions.push(SettingsAction::IpcSyncBeauty);
            actions.push(SettingsAction::IpcRefreshTray);
            actions.push(SettingsAction::ShowToast(
                format!("灵动岛外观已切换：{}", describe_material_name(key)),
                ToastKind::Success,
            ));
        }
        _ => {}
    }
    actions
}

// ---------------------------------------------------------------------------
// Section 3: dock
// ---------------------------------------------------------------------------

const DOCK_SYS_COMMANDS: [(&str, &str); 16] = [
    ("launchpad", "启动台"),
    ("control_center", "控制中心"),
    ("showdesktop", "显示桌面"),
    ("toggleicons", "显隐桌面图标"),
    ("start", "开始菜单"),
    ("taskview", "任务视图"),
    ("recycle", "回收站"),
    ("thispc", "此电脑"),
    ("screenshot", "截屏翻译"),
    ("settings", "系统设置"),
    ("taskmgr", "任务管理器"),
    ("run", "运行对话"),
    ("clipboard", "剪贴板历史"),
    ("lock", "锁定屏幕"),
    ("power", "电源菜单"),
    ("deskpilot", "DeskPilot 控制台"),
];

#[derive(Debug, Clone)]
struct DockItemRecord {
    id: String,
    label: String,
    kind: String,
    target: String,
    arguments: String,
}

fn read_dock_items(store: &ConfigStore) -> Vec<DockItemRecord> {
    let Some(arr) = store.get_value(("Dock", "Items")).and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(Value::as_object)
        .map(|obj| {
            let get_s = |k: &str| {
                obj.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            DockItemRecord {
                id: get_s("Id"),
                label: get_s("Label"),
                kind: get_s("Kind"),
                target: get_s("Target"),
                arguments: get_s("Arguments"),
            }
        })
        .collect()
}

fn write_dock_items(store: &mut ConfigStore, items: &[DockItemRecord]) {
    let arr: Vec<Value> = items
        .iter()
        .map(|it| {
            json!({
                "Id": it.id,
                "Label": it.label,
                "Kind": it.kind,
                "Target": it.target,
                "Arguments": it.arguments,
            })
        })
        .collect();
    store.set_value(("Dock", "Items"), Value::Array(arr));
}

fn is_dock_desktop_candidate(entry: &DesktopEntry) -> bool {
    if entry.is_dir {
        return false;
    }
    let ext = entry
        .extension
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    matches!(ext.as_str(), "lnk" | "exe" | "url")
}

fn strip_shortcut_ext(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    for suffix in [".lnk", ".exe", ".url"] {
        if lower.ends_with(suffix) && name.len() > suffix.len() {
            return name[..name.len() - suffix.len()].to_string();
        }
    }
    name.to_string()
}

fn next_unique_dock_id(prefix: &str, items: &[DockItemRecord]) -> String {
    let mut seq = 1usize;
    loop {
        let candidate = format!("{prefix}_{seq}");
        if !items.iter().any(|it| it.id.eq_ignore_ascii_case(&candidate)) {
            return candidate;
        }
        seq += 1;
    }
}

fn sys_command_label(cmd: &str) -> &'static str {
    DOCK_SYS_COMMANDS
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(cmd))
        .map_or("系统指令", |(_, label)| *label)
}

fn build_dock(
    view: &SettingsView,
    store: &ConfigStore,
    entries: &[DesktopEntry],
) -> SectionPageSpec {
    let enabled = store.get_bool(("Dock", "Enabled"), false);
    let items = read_dock_items(store);
    let active_tab = match view.dock_subtab {
        "motion" => "motion",
        "items" => "items",
        _ => "layout",
    };

    let subtabs = vec![
        SubTabSpec {
            id: "layout",
            label: "外观与布局".to_string(),
        },
        SubTabSpec {
            id: "motion",
            label: "动效与镜面倒影".to_string(),
        },
        SubTabSpec {
            id: "items",
            label: format!("图标与快捷管理 ({})", items.len()),
        },
    ];

    let cards = match active_tab {
        "motion" => build_dock_motion_cards(store),
        "items" => build_dock_items_cards(&items, entries),
        _ => build_dock_layout_cards(store),
    };

    SectionPageSpec {
        hero: HeroSpec {
            title: "底部悬浮 Dock".to_string(),
            subtitle: "启动台入口、自由倾斜姿态、波浪动效、镜面倒影与快捷图标管理".to_string(),
            master_toggle: hero_toggle("dock_enabled", enabled),
            actions: vec![
                action_btn("dock_open_launchpad", "打开启动台", BtnTone::Primary),
                action_btn("dock_recenter", "归位底部居中", BtnTone::Secondary),
                action_btn("dock_reset_defaults", "恢复默认", BtnTone::Secondary),
            ],
        },
        conflict_banner: conflict_banner(view, false),
        subtabs: Some(("dock", subtabs, active_tab.to_string())),
        cards,
    }
}

fn build_dock_layout_cards(store: &ConfigStore) -> Vec<CardSpec> {
    let style = store.get_str(("Dock", "Style"), "liquid");
    let layer = store.get_str(("Dock", "LayerMode"), "desktop");
    let orientation = store.get_str(("Dock", "Orientation"), "horizontal");
    let tilt = store.get_i32(("Dock", "TiltAngleDeg"), 0).clamp(-45, 45);

    let icon_size = store.get_i32(("Dock", "IconSize"), 46).clamp(28, 80);
    let icon_spacing = store.get_i32(("Dock", "IconSpacing"), 12).clamp(2, 36);
    let bottom_margin = store.get_i32(("Dock", "BottomMarginPx"), 8).max(0);
    let bottom_margin_max = bottom_margin.max(300) as f64;
    let h_offset = store.get_i32(("Dock", "HorizontalOffsetPx"), 0);
    let h_offset_bound = h_offset.unsigned_abs().max(600) as f64;

    let dock_opacity_pct = (store
        .get_f64(("Dock", "DockOpacity"), 1.0)
        .clamp(0.30, 1.00)
        * 100.0)
        .round() as i32;
    let shadow_pct = (store
        .get_f64(("Dock", "IconShadowOpacity"), 0.42)
        .clamp(0.0, 1.0)
        * 100.0)
        .round() as i32;
    let backdrop_pct = (store
        .get_f64(("Dock", "BackdropOpacity"), 0.24)
        .clamp(0.0, 0.95)
        * 100.0)
        .round() as i32;
    let backdrop_radius = store.get_i32(("Dock", "BackdropRadius"), 24).clamp(0, 32);

    vec![
        CardSpec {
            title: "外观皮肤".to_string(),
            subtitle: Some("选择 Dock 玻璃胶囊皮肤，选中「镜面倒影」将联动开启倒影效果".to_string()),
            items: vec![SettingItem::ChoiceGrid {
                id: "dock_skin",
                cols: 3,
                cards: bar_skin_cards(),
                active: style,
            }],
        },
        CardSpec {
            title: "显示层级与摆放姿态".to_string(),
            subtitle: None,
            items: vec![
                SettingItem::Segmented {
                    id: "dock_layer",
                    title: "显示层级".to_string(),
                    options: layer_options(),
                    active: layer,
                    dimmed: false,
                },
                SettingItem::Segmented {
                    id: "dock_orientation",
                    title: "排列方向".to_string(),
                    options: orientation_options(),
                    active: orientation,
                    dimmed: false,
                },
                SettingItem::Slider {
                    id: "dock_tilt",
                    title: "倾斜角度".to_string(),
                    value: tilt as f64,
                    min: -45.0,
                    max: 45.0,
                    step: 1.0,
                    display_value: format!("{tilt}°"),
                    dimmed: false,
                    reset_btn: Some(("dock_tilt_reset", "0° 归正".to_string())),
                },
            ],
        },
        CardSpec {
            title: "尺寸、位置与胶囊材质".to_string(),
            subtitle: None,
            items: vec![
                SettingItem::SliderPair(
                    slider_spec(
                        "dock_icon_size",
                        "图标大小",
                        icon_size as f64,
                        28.0,
                        80.0,
                        1.0,
                        format!("{icon_size} px"),
                        false,
                    ),
                    slider_spec(
                        "dock_icon_spacing",
                        "图标间距",
                        icon_spacing as f64,
                        2.0,
                        36.0,
                        1.0,
                        format!("{icon_spacing} px"),
                        false,
                    ),
                ),
                SettingItem::SliderPair(
                    slider_spec(
                        "dock_bottom_margin",
                        "距屏幕底边距",
                        bottom_margin as f64,
                        0.0,
                        bottom_margin_max,
                        1.0,
                        format!("{bottom_margin} px"),
                        false,
                    ),
                    slider_spec(
                        "dock_h_offset",
                        "水平位置偏移",
                        h_offset as f64,
                        -h_offset_bound,
                        h_offset_bound,
                        2.0,
                        format!("{h_offset} px"),
                        false,
                    ),
                ),
                SettingItem::SliderPair(
                    slider_spec(
                        "dock_opacity",
                        "整体不透明度",
                        dock_opacity_pct as f64,
                        30.0,
                        100.0,
                        1.0,
                        format!("{dock_opacity_pct}%"),
                        false,
                    ),
                    slider_spec(
                        "dock_icon_shadow",
                        "图标阴影强度",
                        shadow_pct as f64,
                        0.0,
                        100.0,
                        2.0,
                        format!("{shadow_pct}%"),
                        false,
                    ),
                ),
                SettingItem::SliderPair(
                    slider_spec(
                        "dock_backdrop_opacity",
                        "胶囊背景透明度",
                        backdrop_pct as f64,
                        0.0,
                        95.0,
                        1.0,
                        format!("{backdrop_pct}%"),
                        false,
                    ),
                    slider_spec(
                        "dock_backdrop_radius",
                        "胶囊圆角半径",
                        backdrop_radius as f64,
                        0.0,
                        32.0,
                        1.0,
                        format!("{backdrop_radius} px"),
                        false,
                    ),
                ),
            ],
        },
    ]
}

fn build_dock_motion_cards(store: &ConfigStore) -> Vec<CardSpec> {
    let hover_effect = store.get_str(("Dock", "HoverEffect"), "magnify");
    let no_hover = hover_effect.eq_ignore_ascii_case("none");
    let hover_scale = store
        .get_f64(("Dock", "HoverScale"), 1.38)
        .clamp(1.00, 1.80);
    let hover_radius = store
        .get_f64(("Dock", "HoverRadius"), 2.4)
        .clamp(1.0, 4.5);
    let hover_lift = store.get_i32(("Dock", "HoverLiftPx"), 6).clamp(0, 26);
    let anim_speed = store
        .get_f64(("Dock", "AnimationSpeed"), 0.26)
        .clamp(0.08, 0.55);

    let show_refl = store.get_bool(("Dock", "ShowReflection"), false);
    let refl_opacity_pct = (store
        .get_f64(("Dock", "ReflectionOpacity"), 0.68)
        .clamp(0.10, 1.00)
        * 100.0)
        .round() as i32;
    let refl_height_pct = (store
        .get_f64(("Dock", "ReflectionHeightRatio"), 0.68)
        .clamp(0.15, 1.00)
        * 100.0)
        .round() as i32;
    let refl_gap = store.get_i32(("Dock", "ReflectionGapPx"), 0).clamp(-4, 14);
    let refl_blur = store
        .get_f64(("Dock", "ReflectionBlur"), 1.2)
        .clamp(0.0, 8.0);

    let show_tooltip = store.get_bool(("Dock", "ShowTooltip"), true);
    let tooltip_size = store
        .get_i32(("Dock", "TooltipFontSize"), 12)
        .clamp(10, 16);

    let mut refl_items = vec![SettingItem::Toggle {
        id: "dock_show_reflection",
        title: "启用图标镜面倒影".to_string(),
        subtitle: Some("在 Dock 图标下方渲染实时玻璃倒影，开启后展开倒影微调参数".to_string()),
        checked: show_refl,
        dimmed: false,
    }];
    if show_refl {
        refl_items.push(SettingItem::SliderPair(
            slider_spec(
                "dock_refl_opacity",
                "倒影不透明度",
                refl_opacity_pct as f64,
                10.0,
                100.0,
                2.0,
                format!("{refl_opacity_pct}%"),
                false,
            ),
            slider_spec(
                "dock_refl_height",
                "倒影高度比例",
                refl_height_pct as f64,
                15.0,
                100.0,
                2.0,
                format!("{refl_height_pct}%"),
                false,
            ),
        ));
        refl_items.push(SettingItem::SliderPair(
            slider_spec(
                "dock_refl_gap",
                "图标与倒影间距",
                refl_gap as f64,
                -4.0,
                14.0,
                1.0,
                format!("{refl_gap} px"),
                false,
            ),
            slider_spec(
                "dock_refl_blur",
                "倒影柔化模糊",
                refl_blur,
                0.0,
                8.0,
                0.2,
                format!("{refl_blur:.1} px"),
                false,
            ),
        ));
    }

    let mut tooltip_items = vec![SettingItem::Toggle {
        id: "dock_show_tooltip",
        title: "显示悬停气泡名称".to_string(),
        subtitle: None,
        checked: show_tooltip,
        dimmed: false,
    }];
    if show_tooltip {
        tooltip_items.push(SettingItem::Stepper {
            id: "dock_tooltip_size",
            title: "气泡文字字号".to_string(),
            value: tooltip_size,
            min: 10,
            max: 16,
            display_value: format!("{tooltip_size} px"),
            dimmed: false,
        });
    }

    vec![
        CardSpec {
            title: "悬停交互动效".to_string(),
            subtitle: None,
            items: vec![
                SettingItem::Segmented {
                    id: "dock_hover_effect",
                    title: "动效模式".to_string(),
                    options: hover_effect_options(),
                    active: hover_effect,
                    dimmed: false,
                },
                SettingItem::SliderPair(
                    slider_spec(
                        "dock_hover_scale",
                        "悬停放大倍率",
                        hover_scale,
                        1.00,
                        1.80,
                        0.02,
                        format!("{hover_scale:.2}×"),
                        no_hover,
                    ),
                    slider_spec(
                        "dock_hover_radius",
                        "波浪影响范围",
                        hover_radius,
                        1.0,
                        4.5,
                        0.1,
                        format!("{hover_radius:.1} 格"),
                        no_hover,
                    ),
                ),
                SettingItem::SliderPair(
                    slider_spec(
                        "dock_hover_lift",
                        "悬停上浮高度",
                        hover_lift as f64,
                        0.0,
                        26.0,
                        1.0,
                        format!("{hover_lift} px"),
                        no_hover,
                    ),
                    slider_spec(
                        "dock_anim_speed",
                        "动画跟手速度",
                        anim_speed,
                        0.08,
                        0.55,
                        0.02,
                        format!("{anim_speed:.2}"),
                        no_hover,
                    ),
                ),
            ],
        },
        CardSpec {
            title: "镜面倒影效果".to_string(),
            subtitle: None,
            items: refl_items,
        },
        CardSpec {
            title: "悬停气泡名称".to_string(),
            subtitle: None,
            items: tooltip_items,
        },
    ]
}

fn build_dock_items_cards(items: &[DockItemRecord], entries: &[DesktopEntry]) -> Vec<CardSpec> {
    let mut list_items = vec![SettingItem::ActionRow {
        buttons: vec![
            action_btn("dock_browse_app", "+ 浏览添加本地软件", BtnTone::Primary),
            action_btn("dock_add_sep", "+ 视觉分隔线", BtnTone::Secondary),
            action_btn("dock_rebuild_default", "从桌面重建默认列表", BtnTone::Secondary),
        ],
    }];

    if items.is_empty() {
        list_items.push(SettingItem::HintText {
            text: "当前固定清单为空，可点击上方按钮添加本地软件、从桌面重建默认列表，或在下方快速固定。".to_string(),
        });
    } else {
        for (idx, item) in items.iter().enumerate() {
            let kind_lower = item.kind.to_ascii_lowercase();
            let kind_badge = match kind_lower.as_str() {
                "sys" => "系统",
                "separator" => "分隔线",
                _ => "应用",
            }
            .to_string();
            let label = if kind_lower == "separator" {
                "── 视觉分隔线 ──".to_string()
            } else if !item.label.trim().is_empty() {
                item.label.clone()
            } else if kind_lower == "sys" {
                sys_command_label(&item.target).to_string()
            } else {
                item.target.clone()
            };
            list_items.push(SettingItem::ReorderRow {
                index: idx,
                label,
                kind_badge,
                can_up: idx > 0,
                can_down: idx + 1 < items.len(),
                up_id: format!("up:{idx}"),
                down_id: format!("down:{idx}"),
                remove_id: format!("rm:{idx}"),
            });
        }
    }

    let desktop_pills: Vec<PillItem> = entries
        .iter()
        .filter(|e| is_dock_desktop_candidate(e))
        .map(|e| {
            let active = items.iter().any(|it| {
                it.kind.eq_ignore_ascii_case("app") && it.target.eq_ignore_ascii_case(&e.full_path)
            });
            PillItem {
                key: e.full_path.clone(),
                label: strip_shortcut_ext(&e.name),
                active,
            }
        })
        .collect();

    let sys_pills: Vec<PillItem> = DOCK_SYS_COMMANDS
        .iter()
        .map(|&(cmd, label)| {
            let active = items.iter().any(|it| {
                it.kind.eq_ignore_ascii_case("sys") && it.target.eq_ignore_ascii_case(cmd)
            });
            PillItem {
                key: cmd.to_string(),
                label: label.to_string(),
                active,
            }
        })
        .collect();

    vec![
        CardSpec {
            title: "已固定图标清单".to_string(),
            subtitle: Some(format!(
                "当前已固定 {} 项，支持上下排序、插入分隔线或一键移除",
                items.len()
            )),
            items: list_items,
        },
        CardSpec {
            title: "从桌面一键固定 / 移除".to_string(),
            subtitle: Some("点击桌面快捷方式（.lnk / .exe / .url）即时切换固定状态".to_string()),
            items: vec![SettingItem::PillGrid {
                id: "dock_desktop_pins",
                title: None,
                pills: desktop_pills,
            }],
        },
        CardSpec {
            title: "Windows 原生系统指令库".to_string(),
            subtitle: Some("内置 16 项常用系统与 DeskPilot 快捷指令，点击切换固定".to_string()),
            items: vec![SettingItem::PillGrid {
                id: "dock_sys_cmds",
                title: None,
                pills: sys_pills,
            }],
        },
    ]
}

fn apply_dock_slider(id: &'static str, value: f64, store: &mut ConfigStore) -> Option<(&'static str, f64)> {
    match id {
        "dock_tilt" => {
            let v = (value.round() as i32).clamp(-45, 45);
            store.set_i32(("Dock", "TiltAngleDeg"), v);
            Some(("tilt", v as f64))
        }
        "dock_icon_size" => {
            let v = (value.round() as i32).clamp(28, 80);
            store.set_i32(("Dock", "IconSize"), v);
            Some(("refresh", v as f64))
        }
        "dock_icon_spacing" => {
            let v = (value.round() as i32).clamp(2, 36);
            store.set_i32(("Dock", "IconSpacing"), v);
            Some(("refresh", v as f64))
        }
        "dock_bottom_margin" => {
            let v = (value.round() as i32).max(0);
            store.set_i32(("Dock", "BottomMarginPx"), v);
            Some(("reposition", v as f64))
        }
        "dock_h_offset" => {
            let v = value.round() as i32;
            store.set_i32(("Dock", "HorizontalOffsetPx"), v);
            Some(("reposition", v as f64))
        }
        "dock_opacity" => {
            let v = round_2((value / 100.0).clamp(0.30, 1.00));
            store.set_f64(("Dock", "DockOpacity"), v);
            Some(("refresh", v))
        }
        "dock_icon_shadow" => {
            let v = round_2((value / 100.0).clamp(0.0, 1.0));
            store.set_f64(("Dock", "IconShadowOpacity"), v);
            Some(("refresh", v))
        }
        "dock_backdrop_opacity" => {
            let v = round_2((value / 100.0).clamp(0.0, 0.95));
            store.set_f64(("Dock", "BackdropOpacity"), v);
            Some(("refresh", v))
        }
        "dock_backdrop_radius" => {
            let v = (value.round() as i32).clamp(0, 32);
            store.set_i32(("Dock", "BackdropRadius"), v);
            Some(("refresh", v as f64))
        }
        "dock_hover_scale" => {
            let v = round_2(value.clamp(1.00, 1.80));
            store.set_f64(("Dock", "HoverScale"), v);
            Some(("refresh", v))
        }
        "dock_hover_radius" => {
            let v = round_1(value.clamp(1.0, 4.5));
            store.set_f64(("Dock", "HoverRadius"), v);
            Some(("refresh", v))
        }
        "dock_hover_lift" => {
            let v = (value.round() as i32).clamp(0, 26);
            store.set_i32(("Dock", "HoverLiftPx"), v);
            Some(("refresh", v as f64))
        }
        "dock_anim_speed" => {
            let v = round_2(value.clamp(0.08, 0.55));
            store.set_f64(("Dock", "AnimationSpeed"), v);
            Some(("refresh", v))
        }
        "dock_refl_opacity" => {
            let v = round_2((value / 100.0).clamp(0.10, 1.00));
            store.set_f64(("Dock", "ReflectionOpacity"), v);
            Some(("refresh", v))
        }
        "dock_refl_height" => {
            let v = round_2((value / 100.0).clamp(0.15, 1.00));
            store.set_f64(("Dock", "ReflectionHeightRatio"), v);
            Some(("refresh", v))
        }
        "dock_refl_gap" => {
            let v = (value.round() as i32).clamp(-4, 14);
            store.set_i32(("Dock", "ReflectionGapPx"), v);
            Some(("refresh", v as f64))
        }
        "dock_refl_blur" => {
            let v = round_1(value.clamp(0.0, 8.0));
            store.set_f64(("Dock", "ReflectionBlur"), v);
            Some(("refresh", v))
        }
        _ => None,
    }
}

fn reset_dock_visual_defaults(store: &mut ConfigStore) {
    store.set_str(("Dock", "Style"), "liquid");
    store.set_str(("Dock", "LayerMode"), "desktop");
    store.set_str(("Dock", "Orientation"), "horizontal");
    store.set_i32(("Dock", "TiltAngleDeg"), 0);
    store.set_i32(("Dock", "IconSize"), 46);
    store.set_i32(("Dock", "IconSpacing"), 12);
    store.set_i32(("Dock", "BottomMarginPx"), 8);
    store.set_i32(("Dock", "HorizontalOffsetPx"), 0);
    store.set_f64(("Dock", "DockOpacity"), 1.0);
    store.set_f64(("Dock", "IconShadowOpacity"), 0.42);
    store.set_f64(("Dock", "BackdropOpacity"), 0.24);
    store.set_i32(("Dock", "BackdropRadius"), 24);
    store.set_str(("Dock", "HoverEffect"), "magnify");
    store.set_f64(("Dock", "HoverScale"), 1.38);
    store.set_f64(("Dock", "HoverRadius"), 2.4);
    store.set_i32(("Dock", "HoverLiftPx"), 6);
    store.set_f64(("Dock", "AnimationSpeed"), 0.26);
    store.set_bool(("Dock", "ShowReflection"), false);
    store.set_f64(("Dock", "ReflectionOpacity"), 0.68);
    store.set_f64(("Dock", "ReflectionHeightRatio"), 0.68);
    store.set_i32(("Dock", "ReflectionGapPx"), 0);
    store.set_f64(("Dock", "ReflectionBlur"), 1.2);
    store.set_bool(("Dock", "ShowTooltip"), true);
    store.set_i32(("Dock", "TooltipFontSize"), 12);
}

fn rebuild_default_dock_items(entries: &[DesktopEntry]) -> Vec<DockItemRecord> {
    let mut rebuilt = Vec::new();
    rebuilt.push(DockItemRecord {
        id: "sys_launchpad".to_string(),
        label: "启动台".to_string(),
        kind: "sys".to_string(),
        target: "launchpad".to_string(),
        arguments: String::new(),
    });
    rebuilt.push(DockItemRecord {
        id: "sys_control_center".to_string(),
        label: "控制中心".to_string(),
        kind: "sys".to_string(),
        target: "control_center".to_string(),
        arguments: String::new(),
    });
    rebuilt.push(DockItemRecord {
        id: "sep_1".to_string(),
        label: "分隔线".to_string(),
        kind: "separator".to_string(),
        target: String::new(),
        arguments: String::new(),
    });

    for (idx, entry) in entries
        .iter()
        .filter(|e| is_dock_desktop_candidate(e))
        .take(13)
        .enumerate()
    {
        rebuilt.push(DockItemRecord {
            id: format!("app_{}", idx + 1),
            label: strip_shortcut_ext(&entry.name),
            kind: "app".to_string(),
            target: entry.full_path.clone(),
            arguments: String::new(),
        });
    }

    rebuilt.push(DockItemRecord {
        id: "sep_2".to_string(),
        label: "分隔线".to_string(),
        kind: "separator".to_string(),
        target: String::new(),
        arguments: String::new(),
    });
    rebuilt.push(DockItemRecord {
        id: "sys_power".to_string(),
        label: "电源菜单".to_string(),
        kind: "sys".to_string(),
        target: "power".to_string(),
        arguments: String::new(),
    });
    rebuilt.push(DockItemRecord {
        id: "sys_deskpilot".to_string(),
        label: "DeskPilot 控制台".to_string(),
        kind: "sys".to_string(),
        target: "deskpilot".to_string(),
        arguments: String::new(),
    });
    rebuilt
}

fn handle_dock(
    event: SectionEvent,
    store: &mut ConfigStore,
    entries: &[DesktopEntry],
) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    match event {
        SectionEvent::Toggle { id, next } => match id {
            "dock_enabled" => {
                store.set_bool(("Dock", "Enabled"), next);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcRefreshTray);
            }
            "dock_show_reflection" => {
                store.set_bool(("Dock", "ShowReflection"), next);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcLiveDock("refresh", 0.0));
            }
            "dock_show_tooltip" => {
                store.set_bool(("Dock", "ShowTooltip"), next);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcLiveDock("refresh", 0.0));
            }
            _ => {}
        },
        SectionEvent::ChoiceCard {
            id: "dock_skin",
            key,
        } => {
            store.set_str(("Dock", "Style"), key);
            store.set_bool(("Dock", "ShowReflection"), key == "reflection");
            save_or_toast(store, &mut actions);
            actions.push(SettingsAction::IpcSyncBeauty);
            actions.push(SettingsAction::IpcLiveDock("refresh", 0.0));
        }
        SectionEvent::Segmented { id, key } => match id {
            "dock_layer" => {
                store.set_str(("Dock", "LayerMode"), key);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
            }
            "dock_orientation" => {
                store.set_str(("Dock", "Orientation"), key);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcLiveDock("reposition", 0.0));
            }
            "dock_hover_effect" => {
                store.set_str(("Dock", "HoverEffect"), key);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcLiveDock("refresh", 0.0));
            }
            _ => {}
        },
        SectionEvent::SliderLive { id, value } => {
            if let Some((ipc_act, ipc_val)) = apply_dock_slider(id, value, store) {
                actions.push(SettingsAction::IpcLiveDock(ipc_act, ipc_val));
            }
        }
        SectionEvent::SliderCommit { id, value } => {
            if let Some((ipc_act, ipc_val)) = apply_dock_slider(id, value, store) {
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcLiveDock(ipc_act, ipc_val));
                actions.push(SettingsAction::IpcSyncBeauty);
            }
        }
        SectionEvent::Stepper {
            id: "dock_tooltip_size",
            next,
        } => {
            store.set_i32(("Dock", "TooltipFontSize"), next.clamp(10, 16));
            save_or_toast(store, &mut actions);
            actions.push(SettingsAction::IpcSyncBeauty);
            actions.push(SettingsAction::IpcLiveDock("refresh", 0.0));
        }
        SectionEvent::Action(id) => match id {
            "dock_open_launchpad" => {
                actions.push(SettingsAction::IpcTriggerLaunchpad);
            }
            "dock_recenter" => {
                store.set_str(("Dock", "Orientation"), "horizontal");
                store.set_i32(("Dock", "TiltAngleDeg"), 0);
                store.set_i32(("Dock", "HorizontalOffsetPx"), 0);
                store.set_i32(("Dock", "BottomMarginPx"), 12);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcLiveDock("reposition", 0.0));
                actions.push(SettingsAction::ShowToast(
                    "Dock 已归位到底部居中".to_string(),
                    ToastKind::Success,
                ));
            }
            "dock_tilt_reset" => {
                store.set_i32(("Dock", "TiltAngleDeg"), 0);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcLiveDock("tilt", 0.0));
                actions.push(SettingsAction::IpcSyncBeauty);
            }
            "dock_reset_defaults" => {
                reset_dock_visual_defaults(store);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcLiveDock("reposition", 0.0));
                actions.push(SettingsAction::ShowToast(
                    "Dock 外观与动效参数已恢复默认（保留已固定图标）".to_string(),
                    ToastKind::Success,
                ));
            }
            "dock_browse_app" => {
                actions.push(SettingsAction::RequestBrowseDockApp);
            }
            "dock_add_sep" => {
                let mut items = read_dock_items(store);
                let id = next_unique_dock_id("sep", &items);
                items.push(DockItemRecord {
                    id,
                    label: "分隔线".to_string(),
                    kind: "separator".to_string(),
                    target: String::new(),
                    arguments: String::new(),
                });
                write_dock_items(store, &items);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
            }
            "dock_rebuild_default" => {
                let rebuilt = rebuild_default_dock_items(entries);
                let count = rebuilt.len();
                write_dock_items(store, &rebuilt);
                store.set_bool(("Dock", "ShowLaunchpadButton"), true);
                store.set_bool(("Dock", "ShowControlCenterButton"), true);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::ShowToast(
                    format!("已从桌面重建默认 Dock 列表（共 {count} 项）"),
                    ToastKind::Success,
                ));
            }
            "kill_taskbarx" => {
                actions.push(SettingsAction::RequestKillConflictProcess("TaskbarX"));
            }
            "kill_nexus" => {
                actions.push(SettingsAction::RequestKillConflictProcess("Nexus"));
            }
            _ => {}
        },
        SectionEvent::Reorder(action_id) => {
            let Some((op, idx_str)) = action_id.split_once(':') else {
                return actions;
            };
            let Ok(idx) = idx_str.parse::<usize>() else {
                return actions;
            };
            let mut items = read_dock_items(store);
            let mut changed = false;
            match op {
                "up" if idx > 0 && idx < items.len() => {
                    items.swap(idx - 1, idx);
                    changed = true;
                }
                "down" if idx + 1 < items.len() => {
                    items.swap(idx, idx + 1);
                    changed = true;
                }
                "rm" if idx < items.len() => {
                    let removed = items.remove(idx);
                    if removed.kind.eq_ignore_ascii_case("sys") {
                        if removed.target.eq_ignore_ascii_case("launchpad") {
                            store.set_bool(("Dock", "ShowLaunchpadButton"), false);
                        } else if removed.target.eq_ignore_ascii_case("control_center") {
                            store.set_bool(("Dock", "ShowControlCenterButton"), false);
                        }
                    }
                    changed = true;
                }
                _ => {}
            }
            if changed {
                write_dock_items(store, &items);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
            }
        }
        SectionEvent::Pill { id, key } => match id {
            "dock_desktop_pins" => {
                let mut items = read_dock_items(store);
                let existed = items.iter().any(|it| {
                    it.kind.eq_ignore_ascii_case("app") && it.target.eq_ignore_ascii_case(&key)
                });
                if existed {
                    items.retain(|it| {
                        !(it.kind.eq_ignore_ascii_case("app")
                            && it.target.eq_ignore_ascii_case(&key))
                    });
                } else {
                    let label = entries
                        .iter()
                        .find(|e| e.full_path.eq_ignore_ascii_case(&key))
                        .map(|e| strip_shortcut_ext(&e.name))
                        .unwrap_or_else(|| {
                            std::path::Path::new(&key)
                                .file_stem()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_else(|| key.clone())
                        });
                    let item_id = next_unique_dock_id("app", &items);
                    items.push(DockItemRecord {
                        id: item_id,
                        label,
                        kind: "app".to_string(),
                        target: key,
                        arguments: String::new(),
                    });
                }
                write_dock_items(store, &items);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
            }
            "dock_sys_cmds" => {
                let mut items = read_dock_items(store);
                let existed = items.iter().any(|it| {
                    it.kind.eq_ignore_ascii_case("sys") && it.target.eq_ignore_ascii_case(&key)
                });
                if existed {
                    items.retain(|it| {
                        !(it.kind.eq_ignore_ascii_case("sys")
                            && it.target.eq_ignore_ascii_case(&key))
                    });
                    if key.eq_ignore_ascii_case("launchpad") {
                        store.set_bool(("Dock", "ShowLaunchpadButton"), false);
                    } else if key.eq_ignore_ascii_case("control_center") {
                        store.set_bool(("Dock", "ShowControlCenterButton"), false);
                    }
                } else {
                    let label = sys_command_label(&key).to_string();
                    items.push(DockItemRecord {
                        id: format!("sys_{key}"),
                        label,
                        kind: "sys".to_string(),
                        target: key.clone(),
                        arguments: String::new(),
                    });
                    if key.eq_ignore_ascii_case("launchpad") {
                        store.set_bool(("Dock", "ShowLaunchpadButton"), true);
                    } else if key.eq_ignore_ascii_case("control_center") {
                        store.set_bool(("Dock", "ShowControlCenterButton"), true);
                    }
                }
                write_dock_items(store, &items);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
            }
            _ => {}
        },
        _ => {}
    }
    actions
}

// ---------------------------------------------------------------------------
// Section 4: topbar
// ---------------------------------------------------------------------------

fn build_topbar(view: &SettingsView, store: &ConfigStore) -> SectionPageSpec {
    let enabled = store.get_bool(("TopSystemBar", "Enabled"), true);
    let active_tab = match view.topbar_subtab {
        "motion" => "motion",
        _ => "layout",
    };

    let subtabs = vec![
        SubTabSpec {
            id: "layout",
            label: "外观与布局".to_string(),
        },
        SubTabSpec {
            id: "motion",
            label: "动效与镜面倒影".to_string(),
        },
    ];

    let cards = match active_tab {
        "motion" => build_topbar_motion_cards(store),
        _ => build_topbar_layout_cards(store),
    };

    SectionPageSpec {
        hero: HeroSpec {
            title: "顶部系统条".to_string(),
            subtitle: "顶部原生系统小图标玻璃胶囊条、隐藏桌面重复系统大图标与悬停动效".to_string(),
            master_toggle: hero_toggle("tbbar_enabled", enabled),
            actions: vec![
                action_btn("tbbar_recenter", "归位顶部居中", BtnTone::Secondary),
                action_btn("tbbar_reset_defaults", "恢复默认", BtnTone::Secondary),
            ],
        },
        conflict_banner: None,
        subtabs: Some(("topbar", subtabs, active_tab.to_string())),
        cards,
    }
}

fn build_topbar_layout_cards(store: &ConfigStore) -> Vec<CardSpec> {
    let hide_native = store.get_bool(("TopSystemBar", "HideNativeSystemIcons"), true);
    let style = store.get_str(("TopSystemBar", "Style"), "liquid");
    let layer = store.get_str(("TopSystemBar", "LayerMode"), "desktop");
    let orientation = store.get_str(("TopSystemBar", "Orientation"), "horizontal");
    let tilt = store
        .get_i32(("TopSystemBar", "TiltAngleDeg"), 0)
        .clamp(-45, 45);

    let icon_size = store.get_i32(("TopSystemBar", "IconSize"), 28).clamp(16, 64);
    let icon_spacing = store
        .get_i32(("TopSystemBar", "IconSpacing"), 12)
        .clamp(2, 36);
    let top_margin = store.get_i32(("TopSystemBar", "TopMarginPx"), 14).max(0);
    let top_margin_max = top_margin.max(300) as f64;
    let h_offset = store.get_i32(("TopSystemBar", "HorizontalOffsetPx"), 0);
    let h_offset_bound = h_offset.unsigned_abs().max(900) as f64;

    let bar_opacity_pct = (store
        .get_f64(("TopSystemBar", "BarOpacity"), 1.0)
        .clamp(0.30, 1.00)
        * 100.0)
        .round() as i32;
    let shadow_pct = (store
        .get_f64(("TopSystemBar", "IconShadowOpacity"), 0.42)
        .clamp(0.0, 1.0)
        * 100.0)
        .round() as i32;
    let backdrop_pct = (store
        .get_f64(("TopSystemBar", "BackdropOpacity"), 0.68)
        .clamp(0.0, 0.95)
        * 100.0)
        .round() as i32;
    let backdrop_radius = store
        .get_i32(("TopSystemBar", "BackdropRadius"), 16)
        .clamp(0, 32);

    vec![
        CardSpec {
            title: "原生图标联动与皮肤".to_string(),
            subtitle: None,
            items: vec![
                SettingItem::Toggle {
                    id: "tbbar_hide_native",
                    title: "自动隐藏桌面重复的系统大图标".to_string(),
                    subtitle: Some(
                        "开启顶部系统条后隐藏桌面原生此电脑/回收站等大图标，关闭或退出时安全还原"
                            .to_string(),
                    ),
                    checked: hide_native,
                    dimmed: false,
                },
                SettingItem::ChoiceGrid {
                    id: "tbbar_skin",
                    cols: 3,
                    cards: bar_skin_cards(),
                    active: style,
                },
            ],
        },
        CardSpec {
            title: "显示层级与摆放姿态".to_string(),
            subtitle: None,
            items: vec![
                SettingItem::Segmented {
                    id: "tbbar_layer",
                    title: "显示层级".to_string(),
                    options: layer_options(),
                    active: layer,
                    dimmed: false,
                },
                SettingItem::Segmented {
                    id: "tbbar_orientation",
                    title: "排列方向".to_string(),
                    options: orientation_options(),
                    active: orientation,
                    dimmed: false,
                },
                SettingItem::Slider {
                    id: "tbbar_tilt",
                    title: "倾斜角度".to_string(),
                    value: tilt as f64,
                    min: -45.0,
                    max: 45.0,
                    step: 1.0,
                    display_value: format!("{tilt}°"),
                    dimmed: false,
                    reset_btn: Some(("tbbar_tilt_reset", "0° 归正".to_string())),
                },
            ],
        },
        CardSpec {
            title: "尺寸、位置与胶囊材质".to_string(),
            subtitle: None,
            items: vec![
                SettingItem::SliderPair(
                    slider_spec(
                        "tbbar_icon_size",
                        "图标大小",
                        icon_size as f64,
                        16.0,
                        64.0,
                        1.0,
                        format!("{icon_size} px"),
                        false,
                    ),
                    slider_spec(
                        "tbbar_icon_spacing",
                        "图标间距",
                        icon_spacing as f64,
                        2.0,
                        36.0,
                        1.0,
                        format!("{icon_spacing} px"),
                        false,
                    ),
                ),
                SettingItem::SliderPair(
                    slider_spec(
                        "tbbar_top_margin",
                        "距屏幕顶边距",
                        top_margin as f64,
                        0.0,
                        top_margin_max,
                        1.0,
                        format!("{top_margin} px"),
                        false,
                    ),
                    slider_spec(
                        "tbbar_h_offset",
                        "水平位置偏移",
                        h_offset as f64,
                        -h_offset_bound,
                        h_offset_bound,
                        2.0,
                        format!("{h_offset} px"),
                        false,
                    ),
                ),
                SettingItem::SliderPair(
                    slider_spec(
                        "tbbar_opacity",
                        "整体不透明度",
                        bar_opacity_pct as f64,
                        30.0,
                        100.0,
                        1.0,
                        format!("{bar_opacity_pct}%"),
                        false,
                    ),
                    slider_spec(
                        "tbbar_icon_shadow",
                        "图标阴影强度",
                        shadow_pct as f64,
                        0.0,
                        100.0,
                        2.0,
                        format!("{shadow_pct}%"),
                        false,
                    ),
                ),
                SettingItem::SliderPair(
                    slider_spec(
                        "tbbar_backdrop_opacity",
                        "胶囊背景透明度",
                        backdrop_pct as f64,
                        0.0,
                        95.0,
                        1.0,
                        format!("{backdrop_pct}%"),
                        false,
                    ),
                    slider_spec(
                        "tbbar_backdrop_radius",
                        "胶囊圆角半径",
                        backdrop_radius as f64,
                        0.0,
                        32.0,
                        1.0,
                        format!("{backdrop_radius} px"),
                        false,
                    ),
                ),
            ],
        },
    ]
}

fn build_topbar_motion_cards(store: &ConfigStore) -> Vec<CardSpec> {
    let hover_effect = store.get_str(("TopSystemBar", "HoverEffect"), "magnify");
    let no_hover = hover_effect.eq_ignore_ascii_case("none");
    let hover_scale = store
        .get_f64(("TopSystemBar", "HoverScale"), 1.32)
        .clamp(1.00, 1.80);
    let hover_radius = store
        .get_f64(("TopSystemBar", "HoverRadius"), 2.2)
        .clamp(1.0, 4.5);
    let hover_lift = store
        .get_i32(("TopSystemBar", "HoverLiftPx"), 6)
        .clamp(0, 26);
    let anim_speed = store
        .get_f64(("TopSystemBar", "AnimationSpeed"), 0.26)
        .clamp(0.08, 0.55);

    let show_refl = store.get_bool(("TopSystemBar", "ShowReflection"), false);
    let refl_opacity_pct = (store
        .get_f64(("TopSystemBar", "ReflectionOpacity"), 0.60)
        .clamp(0.10, 1.00)
        * 100.0)
        .round() as i32;
    let refl_height_pct = (store
        .get_f64(("TopSystemBar", "ReflectionHeightRatio"), 0.55)
        .clamp(0.15, 1.00)
        * 100.0)
        .round() as i32;
    let refl_gap = store
        .get_i32(("TopSystemBar", "ReflectionGapPx"), 0)
        .clamp(-4, 14);
    let refl_blur = store
        .get_f64(("TopSystemBar", "ReflectionBlur"), 1.2)
        .clamp(0.0, 8.0);

    let show_tooltip = store.get_bool(("TopSystemBar", "ShowTooltip"), true);
    let tooltip_size = store
        .get_i32(("TopSystemBar", "TooltipFontSize"), 12)
        .clamp(10, 16);

    let mut refl_items = vec![SettingItem::Toggle {
        id: "tbbar_show_reflection",
        title: "启用图标镜面倒影".to_string(),
        subtitle: Some("在顶部系统条图标下方渲染玻璃镜面倒影，开启后展开详细参数".to_string()),
        checked: show_refl,
        dimmed: false,
    }];
    if show_refl {
        refl_items.push(SettingItem::SliderPair(
            slider_spec(
                "tbbar_refl_opacity",
                "倒影不透明度",
                refl_opacity_pct as f64,
                10.0,
                100.0,
                2.0,
                format!("{refl_opacity_pct}%"),
                false,
            ),
            slider_spec(
                "tbbar_refl_height",
                "倒影高度比例",
                refl_height_pct as f64,
                15.0,
                100.0,
                2.0,
                format!("{refl_height_pct}%"),
                false,
            ),
        ));
        refl_items.push(SettingItem::SliderPair(
            slider_spec(
                "tbbar_refl_gap",
                "图标与倒影间距",
                refl_gap as f64,
                -4.0,
                14.0,
                1.0,
                format!("{refl_gap} px"),
                false,
            ),
            slider_spec(
                "tbbar_refl_blur",
                "倒影柔化模糊",
                refl_blur,
                0.0,
                8.0,
                0.2,
                format!("{refl_blur:.1} px"),
                false,
            ),
        ));
    }

    let mut tooltip_items = vec![SettingItem::Toggle {
        id: "tbbar_show_tooltip",
        title: "显示悬停气泡名称".to_string(),
        subtitle: None,
        checked: show_tooltip,
        dimmed: false,
    }];
    if show_tooltip {
        tooltip_items.push(SettingItem::Stepper {
            id: "tbbar_tooltip_size",
            title: "气泡文字字号".to_string(),
            value: tooltip_size,
            min: 10,
            max: 16,
            display_value: format!("{tooltip_size} px"),
            dimmed: false,
        });
    }

    vec![
        CardSpec {
            title: "悬停交互动效".to_string(),
            subtitle: None,
            items: vec![
                SettingItem::Segmented {
                    id: "tbbar_hover_effect",
                    title: "动效模式".to_string(),
                    options: hover_effect_options(),
                    active: hover_effect,
                    dimmed: false,
                },
                SettingItem::SliderPair(
                    slider_spec(
                        "tbbar_hover_scale",
                        "悬停放大倍率",
                        hover_scale,
                        1.00,
                        1.80,
                        0.02,
                        format!("{hover_scale:.2}×"),
                        no_hover,
                    ),
                    slider_spec(
                        "tbbar_hover_radius",
                        "波浪影响范围",
                        hover_radius,
                        1.0,
                        4.5,
                        0.1,
                        format!("{hover_radius:.1} 格"),
                        no_hover,
                    ),
                ),
                SettingItem::SliderPair(
                    slider_spec(
                        "tbbar_hover_lift",
                        "悬停上浮高度",
                        hover_lift as f64,
                        0.0,
                        26.0,
                        1.0,
                        format!("{hover_lift} px"),
                        no_hover,
                    ),
                    slider_spec(
                        "tbbar_anim_speed",
                        "动画跟手速度",
                        anim_speed,
                        0.08,
                        0.55,
                        0.02,
                        format!("{anim_speed:.2}"),
                        no_hover,
                    ),
                ),
            ],
        },
        CardSpec {
            title: "镜面倒影效果".to_string(),
            subtitle: None,
            items: refl_items,
        },
        CardSpec {
            title: "悬停气泡名称".to_string(),
            subtitle: None,
            items: tooltip_items,
        },
    ]
}

fn apply_topbar_slider(
    id: &'static str,
    value: f64,
    store: &mut ConfigStore,
) -> Option<(&'static str, f64)> {
    match id {
        "tbbar_tilt" => {
            let v = (value.round() as i32).clamp(-45, 45);
            store.set_i32(("TopSystemBar", "TiltAngleDeg"), v);
            Some(("tilt", v as f64))
        }
        "tbbar_icon_size" => {
            let v = (value.round() as i32).clamp(16, 64);
            store.set_i32(("TopSystemBar", "IconSize"), v);
            Some(("refresh", v as f64))
        }
        "tbbar_icon_spacing" => {
            let v = (value.round() as i32).clamp(2, 36);
            store.set_i32(("TopSystemBar", "IconSpacing"), v);
            Some(("refresh", v as f64))
        }
        "tbbar_top_margin" => {
            let v = (value.round() as i32).max(0);
            store.set_i32(("TopSystemBar", "TopMarginPx"), v);
            Some(("reposition", v as f64))
        }
        "tbbar_h_offset" => {
            let v = value.round() as i32;
            store.set_i32(("TopSystemBar", "HorizontalOffsetPx"), v);
            Some(("reposition", v as f64))
        }
        "tbbar_opacity" => {
            let v = round_2((value / 100.0).clamp(0.30, 1.00));
            store.set_f64(("TopSystemBar", "BarOpacity"), v);
            Some(("refresh", v))
        }
        "tbbar_icon_shadow" => {
            let v = round_2((value / 100.0).clamp(0.0, 1.0));
            store.set_f64(("TopSystemBar", "IconShadowOpacity"), v);
            Some(("refresh", v))
        }
        "tbbar_backdrop_opacity" => {
            let v = round_2((value / 100.0).clamp(0.0, 0.95));
            store.set_f64(("TopSystemBar", "BackdropOpacity"), v);
            Some(("refresh", v))
        }
        "tbbar_backdrop_radius" => {
            let v = (value.round() as i32).clamp(0, 32);
            store.set_i32(("TopSystemBar", "BackdropRadius"), v);
            Some(("refresh", v as f64))
        }
        "tbbar_hover_scale" => {
            let v = round_2(value.clamp(1.00, 1.80));
            store.set_f64(("TopSystemBar", "HoverScale"), v);
            Some(("refresh", v))
        }
        "tbbar_hover_radius" => {
            let v = round_1(value.clamp(1.0, 4.5));
            store.set_f64(("TopSystemBar", "HoverRadius"), v);
            Some(("refresh", v))
        }
        "tbbar_hover_lift" => {
            let v = (value.round() as i32).clamp(0, 26);
            store.set_i32(("TopSystemBar", "HoverLiftPx"), v);
            Some(("refresh", v as f64))
        }
        "tbbar_anim_speed" => {
            let v = round_2(value.clamp(0.08, 0.55));
            store.set_f64(("TopSystemBar", "AnimationSpeed"), v);
            Some(("refresh", v))
        }
        "tbbar_refl_opacity" => {
            let v = round_2((value / 100.0).clamp(0.10, 1.00));
            store.set_f64(("TopSystemBar", "ReflectionOpacity"), v);
            Some(("refresh", v))
        }
        "tbbar_refl_height" => {
            let v = round_2((value / 100.0).clamp(0.15, 1.00));
            store.set_f64(("TopSystemBar", "ReflectionHeightRatio"), v);
            Some(("refresh", v))
        }
        "tbbar_refl_gap" => {
            let v = (value.round() as i32).clamp(-4, 14);
            store.set_i32(("TopSystemBar", "ReflectionGapPx"), v);
            Some(("refresh", v as f64))
        }
        "tbbar_refl_blur" => {
            let v = round_1(value.clamp(0.0, 8.0));
            store.set_f64(("TopSystemBar", "ReflectionBlur"), v);
            Some(("refresh", v))
        }
        _ => None,
    }
}

fn reset_topbar_visual_defaults(store: &mut ConfigStore) {
    store.set_bool(("TopSystemBar", "ShowLabels"), false);
    store.set_str(("TopSystemBar", "Style"), "liquid");
    store.set_str(("TopSystemBar", "LayerMode"), "desktop");
    store.set_str(("TopSystemBar", "Orientation"), "horizontal");
    store.set_i32(("TopSystemBar", "TiltAngleDeg"), 0);
    store.set_i32(("TopSystemBar", "IconSize"), 28);
    store.set_i32(("TopSystemBar", "IconSpacing"), 12);
    store.set_i32(("TopSystemBar", "TopMarginPx"), 14);
    store.set_i32(("TopSystemBar", "HorizontalOffsetPx"), 0);
    store.set_f64(("TopSystemBar", "BarOpacity"), 1.0);
    store.set_f64(("TopSystemBar", "IconShadowOpacity"), 0.42);
    store.set_f64(("TopSystemBar", "BackdropOpacity"), 0.68);
    store.set_i32(("TopSystemBar", "BackdropRadius"), 16);
    store.set_str(("TopSystemBar", "HoverEffect"), "magnify");
    store.set_f64(("TopSystemBar", "HoverScale"), 1.32);
    store.set_f64(("TopSystemBar", "HoverRadius"), 2.2);
    store.set_i32(("TopSystemBar", "HoverLiftPx"), 6);
    store.set_f64(("TopSystemBar", "AnimationSpeed"), 0.26);
    store.set_bool(("TopSystemBar", "ShowReflection"), false);
    store.set_f64(("TopSystemBar", "ReflectionOpacity"), 0.60);
    store.set_f64(("TopSystemBar", "ReflectionHeightRatio"), 0.55);
    store.set_i32(("TopSystemBar", "ReflectionGapPx"), 0);
    store.set_f64(("TopSystemBar", "ReflectionBlur"), 1.2);
    store.set_bool(("TopSystemBar", "ShowTooltip"), true);
    store.set_i32(("TopSystemBar", "TooltipFontSize"), 12);
}

fn handle_topbar(event: SectionEvent, store: &mut ConfigStore) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    match event {
        SectionEvent::Toggle { id, next } => match id {
            "tbbar_enabled" => {
                store.set_bool(("TopSystemBar", "Enabled"), next);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcSyncZones);
                actions.push(SettingsAction::IpcRefreshTray);
            }
            "tbbar_hide_native" => {
                store.set_bool(("TopSystemBar", "HideNativeSystemIcons"), next);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcSyncZones);
                actions.push(SettingsAction::IpcRefreshTray);
            }
            "tbbar_show_reflection" => {
                store.set_bool(("TopSystemBar", "ShowReflection"), next);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcLiveTopBar("refresh", 0.0));
            }
            "tbbar_show_tooltip" => {
                store.set_bool(("TopSystemBar", "ShowTooltip"), next);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcLiveTopBar("refresh", 0.0));
            }
            _ => {}
        },
        SectionEvent::ChoiceCard {
            id: "tbbar_skin",
            key,
        } => {
            store.set_str(("TopSystemBar", "Style"), key);
            store.set_bool(("TopSystemBar", "ShowReflection"), key == "reflection");
            save_or_toast(store, &mut actions);
            actions.push(SettingsAction::IpcSyncBeauty);
            actions.push(SettingsAction::IpcLiveTopBar("refresh", 0.0));
        }
        SectionEvent::Segmented { id, key } => match id {
            "tbbar_layer" => {
                store.set_str(("TopSystemBar", "LayerMode"), key);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
            }
            "tbbar_orientation" => {
                store.set_str(("TopSystemBar", "Orientation"), key);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcLiveTopBar("reposition", 0.0));
            }
            "tbbar_hover_effect" => {
                store.set_str(("TopSystemBar", "HoverEffect"), key);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcLiveTopBar("refresh", 0.0));
            }
            _ => {}
        },
        SectionEvent::SliderLive { id, value } => {
            if let Some((ipc_act, ipc_val)) = apply_topbar_slider(id, value, store) {
                actions.push(SettingsAction::IpcLiveTopBar(ipc_act, ipc_val));
            }
        }
        SectionEvent::SliderCommit { id, value } => {
            if let Some((ipc_act, ipc_val)) = apply_topbar_slider(id, value, store) {
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcLiveTopBar(ipc_act, ipc_val));
                actions.push(SettingsAction::IpcSyncBeauty);
            }
        }
        SectionEvent::Stepper {
            id: "tbbar_tooltip_size",
            next,
        } => {
            store.set_i32(("TopSystemBar", "TooltipFontSize"), next.clamp(10, 16));
            save_or_toast(store, &mut actions);
            actions.push(SettingsAction::IpcSyncBeauty);
            actions.push(SettingsAction::IpcLiveTopBar("refresh", 0.0));
        }
        SectionEvent::Action(id) => match id {
            "tbbar_recenter" => {
                store.set_bool(("TopSystemBar", "Enabled"), true);
                store.set_str(("TopSystemBar", "Orientation"), "horizontal");
                store.set_i32(("TopSystemBar", "TiltAngleDeg"), 0);
                store.set_i32(("TopSystemBar", "HorizontalOffsetPx"), 0);
                store.set_i32(("TopSystemBar", "TopMarginPx"), 14);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcLiveTopBar("reposition", 0.0));
                actions.push(SettingsAction::IpcSyncZones);
                actions.push(SettingsAction::IpcRefreshTray);
                actions.push(SettingsAction::ShowToast(
                    "顶部系统条已归位到顶部居中".to_string(),
                    ToastKind::Success,
                ));
            }
            "tbbar_tilt_reset" => {
                store.set_i32(("TopSystemBar", "TiltAngleDeg"), 0);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcLiveTopBar("tilt", 0.0));
                actions.push(SettingsAction::IpcSyncBeauty);
            }
            "tbbar_reset_defaults" => {
                reset_topbar_visual_defaults(store);
                save_or_toast(store, &mut actions);
                actions.push(SettingsAction::IpcSyncBeauty);
                actions.push(SettingsAction::IpcLiveTopBar("reposition", 0.0));
                actions.push(SettingsAction::ShowToast(
                    "顶部系统条外观与动效已恢复默认".to_string(),
                    ToastKind::Success,
                ));
            }
            _ => {}
        },
        _ => {}
    }
    actions
}
