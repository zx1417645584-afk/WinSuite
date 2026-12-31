//! Desktop item scanner with Pinned Single Tile separation and per-zone content stats.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::config::{HostConfig, PinnedSingleTileConfig, hash_debug_sig, normalize_desktop_item_path};
use crate::desktop_snapshot;
use crate::icons;

use super::types::{SpatialZoneItem, ZoneContentStats};

static SCAN_GENERATION: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static CACHED_SCAN_STATE: RefCell<Option<CachedDesktopScan>> = const { RefCell::new(None) };
}

/// Result of scanning and partitioning desktop items across Bento zones and 1×1 pinned tiles.
#[derive(Clone, Default)]
pub struct DesktopScanResult {
    pub by_zone: HashMap<String, Vec<SpatialZoneItem>>,
    pub by_tile: HashMap<String, SpatialZoneItem>,
    pub zone_stats: HashMap<String, ZoneContentStats>,
}

struct CachedDesktopScan {
    generation: u64,
    config_sig: u64,
    icon_px: i32,
    result: DesktopScanResult,
}

/// Lightweight desktop entry used by [`partition_items_for_zones_and_tiles`] (also unit-testable).
#[derive(Debug, Clone)]
pub struct ScanEntryInput {
    pub full_path: String,
    pub file_name: String,
    pub display_label: String,
    pub ext: String,
    pub is_dir: bool,
}

/// Marks the desktop file/icon scan cache stale (e.g. when `AutoWatcher` detects changes).
pub fn invalidate_scan_cache() {
    SCAN_GENERATION.fetch_add(1, Ordering::AcqRel);
    desktop_snapshot::invalidate_thumbnail_cache();
}

fn fallback_label_from_path(path: &str) -> String {
    let trimmed = path.trim();
    if let Some(rest) = trimmed.strip_prefix("shell::virtual\\") {
        if !rest.is_empty() {
            return rest.to_string();
        }
    }
    let p = Path::new(trimmed);
    p.file_stem()
        .or_else(|| p.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| trimmed.to_string())
}

fn match_sys_id_from_path(norm_path: &str) -> Option<&'static str> {
    if norm_path.contains("mycomputerfolder") || norm_path.ends_with("\\此电脑") {
        Some("thispc")
    } else if norm_path.contains("usersfilesfolder") || norm_path.ends_with("\\用户") {
        Some("user")
    } else if norm_path.contains("recyclebinfolder") || norm_path.ends_with("\\回收站") {
        Some("recycle")
    } else if norm_path.contains("controlpanelfolder") || norm_path.ends_with("\\控制面板") {
        Some("control")
    } else if norm_path.contains("networkplacesfolder") || norm_path.ends_with("\\网络") {
        Some("network")
    } else {
        None
    }
}

fn build_tile_item(
    tile: &PinnedSingleTileConfig,
    full_path: String,
    default_label: String,
    is_dir: bool,
    sys_id: Option<String>,
    icon_px: i32,
    extract_icons: bool,
) -> SpatialZoneItem {
    let label = if !tile.custom_label.trim().is_empty() {
        tile.custom_label.trim().to_string()
    } else {
        default_label
    };
    let sprite = if !extract_icons {
        None
    } else if !tile.custom_icon_path.trim().is_empty() {
        desktop_snapshot::extract_desktop_item_sprite_sized(tile.custom_icon_path.trim(), icon_px)
            .or_else(|| {
                sys_id
                    .as_deref()
                    .map(|sid| icons::extract_sys_target_sprite_sized(sid, icon_px))
                    .or_else(|| desktop_snapshot::extract_desktop_item_sprite_sized(&full_path, icon_px))
            })
    } else if let Some(sid) = sys_id.as_deref() {
        Some(icons::extract_sys_target_sprite_sized(sid, icon_px))
    } else {
        desktop_snapshot::extract_desktop_item_sprite_sized(&full_path, icon_px)
    };
    SpatialZoneItem {
        full_path,
        label,
        is_dir,
        sys_id,
        sprite,
    }
}

/// Pure core partitioning: extracts `cfg.pinned_single_tiles` **BEFORE** auto-classification so
/// pinned tiles never appear inside auto-classified zone boxes, while routing remaining entries
/// into `active_zone_ids` (honoring `ManualZoneOverrides` and keeping `ManualGroup` zones intact).
pub fn partition_items_for_zones_and_tiles(
    cfg: &HostConfig,
    active_zone_ids: &[String],
    entries: &[ScanEntryInput],
    icon_px: i32,
    extract_icons: bool,
) -> DesktopScanResult {
    let mut by_zone: HashMap<String, Vec<SpatialZoneItem>> = HashMap::new();
    let mut zone_stats: HashMap<String, ZoneContentStats> = HashMap::new();
    let mut by_tile: HashMap<String, SpatialZoneItem> = HashMap::new();

    let top_bar_hides_native = cfg.top_system_bar_enabled && cfg.top_system_bar_hide_native_icons;

    // Preserve 100% identical behavior when `active_zone_ids` is non-empty.
    // When empty (e.g. only pinned tiles or only top-bar-hidden `system`), reuse any usable
    // zone in `cfg.zones` first, or fall back to `"other"` so unpinned new files are never dropped.
    let effective_zone_ids: Vec<String> = if !active_zone_ids.is_empty() {
        active_zone_ids.to_vec()
    } else {
        let mut usable: Vec<String> = cfg
            .zones
            .iter()
            .filter(|z| {
                !(top_bar_hides_native && z.id.eq_ignore_ascii_case("system"))
                    && !z.bento_group_kind.eq_ignore_ascii_case("manual_group")
            })
            .map(|z| z.id.clone())
            .collect();
        if usable.is_empty() {
            usable = cfg
                .zones
                .iter()
                .filter(|z| !(top_bar_hides_native && z.id.eq_ignore_ascii_case("system")))
                .map(|z| z.id.clone())
                .collect();
        }
        if usable.is_empty() {
            usable.push("other".to_string());
        }
        usable
    };

    for zid in &effective_zone_ids {
        let lower = zid.to_ascii_lowercase();
        by_zone.entry(lower.clone()).or_default();
        zone_stats.entry(lower).or_default();
    }

    // Build pinned lookup by normalized path BEFORE auto-classification
    let mut pinned_by_path: HashMap<String, &PinnedSingleTileConfig> = HashMap::new();
    for tile in &cfg.pinned_single_tiles {
        let norm = normalize_desktop_item_path(&tile.path);
        if !norm.is_empty() {
            pinned_by_path.entry(norm).or_insert(tile);
        }
    }

    let fallback_zid = effective_zone_ids
        .iter()
        .find(|id| id.eq_ignore_ascii_case("tools"))
        .or_else(|| {
            effective_zone_ids
                .iter()
                .find(|id| !id.eq_ignore_ascii_case("system"))
        })
        .or_else(|| effective_zone_ids.first())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "other".to_string());

    let resolve_bucket = |raw_zid: &str| -> Option<String> {
        let lower = raw_zid.to_ascii_lowercase();
        if by_zone.contains_key(&lower) {
            Some(lower)
        } else if !fallback_zid.is_empty() && by_zone.contains_key(&fallback_zid) {
            Some(fallback_zid.clone())
        } else {
            None
        }
    };

    let extract_px = if extract_icons {
        icon_px
            .max(desktop_snapshot::system_desktop_icon_extract_px())
            .clamp(64, 96)
    } else {
        icon_px
    };

    let mut seen: HashSet<String> = HashSet::new();
    let mut tagged: HashMap<String, Vec<(u8, bool, SpatialZoneItem)>> = HashMap::new();

    for item in entries {
        let dedup_key = normalize_desktop_item_path(&item.full_path);
        if dedup_key.is_empty() || !seen.insert(dedup_key.clone()) {
            continue;
        }

        // Priority 1: PinnedSingleTile extraction (NEVER enters auto-classified zones!)
        if let Some(tile) = pinned_by_path.get(&dedup_key) {
            let tile_key = tile.id.to_ascii_lowercase();
            let built = build_tile_item(
                tile,
                item.full_path.clone(),
                item.display_label.clone(),
                item.is_dir,
                None,
                extract_px,
                extract_icons,
            );
            by_tile.insert(tile_key, built);
            continue;
        }

        let zid = desktop_snapshot::classify_desktop_entry(
            &item.full_path,
            &item.file_name,
            &item.display_label,
            item.is_dir,
            &cfg.zones,
            &cfg.manual_zone_overrides,
            None,
        );
        if !top_bar_hides_native
            && zid.eq_ignore_ascii_case("system")
            && desktop_snapshot::is_builtin_system_label(&item.display_label)
        {
            continue;
        }
        let Some(bucket) = resolve_bucket(&zid) else {
            continue;
        };
        let is_app = !item.is_dir && desktop_snapshot::is_desktop_app_ext(&item.ext);
        let sort_kind = if is_app {
            0u8
        } else if item.is_dir {
            1u8
        } else {
            2u8
        };
        let sprite = if extract_icons {
            desktop_snapshot::extract_desktop_item_sprite_sized(&item.full_path, extract_px)
        } else {
            None
        };
        tagged.entry(bucket).or_default().push((
            sort_kind,
            !is_app,
            SpatialZoneItem {
                full_path: item.full_path.clone(),
                label: item.display_label.clone(),
                is_dir: item.is_dir,
                sys_id: None,
                sprite,
            },
        ));
    }

    // Built-in virtual system icons (also check against pinned_single_tiles before zone routing)
    for (id, label, shell_path) in [
        ("thispc", "此电脑", "shell:MyComputerFolder"),
        ("user", "用户", "shell:UsersFilesFolder"),
        ("recycle", "回收站", "shell:RecycleBinFolder"),
        ("control", "控制面板", "shell:ControlPanelFolder"),
        ("network", "网络", "shell:NetworkPlacesFolder"),
    ] {
        let norm_shell = normalize_desktop_item_path(shell_path);
        let norm_virtual = normalize_desktop_item_path(&format!("shell::virtual\\{label}"));
        if let Some(tile) = pinned_by_path
            .get(&norm_shell)
            .or_else(|| pinned_by_path.get(&norm_virtual))
        {
            seen.insert(norm_shell);
            let tile_key = tile.id.to_ascii_lowercase();
            let built = build_tile_item(
                tile,
                shell_path.to_string(),
                label.to_string(),
                false,
                Some(id.to_string()),
                extract_px,
                extract_icons,
            );
            by_tile.insert(tile_key, built);
            continue;
        }

        if !top_bar_hides_native && !active_zone_ids.is_empty() && seen.insert(norm_shell) {
            let zid = desktop_snapshot::classify_desktop_entry(
                shell_path,
                label,
                label,
                false,
                &cfg.zones,
                &cfg.manual_zone_overrides,
                None,
            );
            if let Some(bucket) = resolve_bucket(&zid) {
                let sprite = if extract_icons {
                    Some(icons::extract_sys_target_sprite_sized(id, extract_px))
                } else {
                    None
                };
                tagged.entry(bucket).or_default().push((
                    0u8,
                    false,
                    SpatialZoneItem {
                        full_path: shell_path.to_string(),
                        label: label.to_string(),
                        is_dir: false,
                        sys_id: Some(id.to_string()),
                        sprite,
                    },
                ));
            }
        }
    }

    // Ensure any PinnedSingleTile pointing outside the Desktop folder still produces a 1×1 item
    for tile in &cfg.pinned_single_tiles {
        let tile_key = tile.id.to_ascii_lowercase();
        if by_tile.contains_key(&tile_key) {
            continue;
        }
        let norm = normalize_desktop_item_path(&tile.path);
        let sys_id = match_sys_id_from_path(&norm).map(str::to_string);
        let is_dir = sys_id.is_none() && Path::new(&tile.path).is_dir();
        let default_label = fallback_label_from_path(&tile.path);
        let built = build_tile_item(
            tile,
            tile.path.clone(),
            default_label,
            is_dir,
            sys_id,
            extract_px,
            extract_icons,
        );
        by_tile.insert(tile_key, built);
    }

    for (bucket, mut list) in tagged {
        list.sort_by(|(ka, _, a), (kb, _, b)| {
            ka.cmp(kb)
                .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
        });
        let non_app_count = list.iter().filter(|(_, non_app, _)| *non_app).count();
        let item_count = list.len();
        zone_stats.insert(
            bucket.clone(),
            ZoneContentStats {
                item_count,
                non_app_count,
            },
        );
        by_zone.insert(bucket, list.into_iter().map(|(_, _, it)| it).collect());
    }

    DesktopScanResult {
        by_zone,
        by_tile,
        zone_stats,
    }
}

/// Scans real desktop items and separates `PinnedSingleTiles` before auto-classifying into zones.
pub fn scan_and_group_desktop_items(
    cfg: &HostConfig,
    active_zone_ids: &[String],
    icon_px: i32,
) -> DesktopScanResult {
    let disk_items = desktop_snapshot::scan_visible_desktop_items();
    let entries: Vec<ScanEntryInput> = disk_items
        .into_iter()
        .map(|it| ScanEntryInput {
            full_path: it.full_path,
            file_name: it.file_name,
            display_label: it.display_label,
            ext: it.ext,
            is_dir: it.is_dir,
        })
        .collect();
    partition_items_for_zones_and_tiles(cfg, active_zone_ids, &entries, icon_px, true)
}

/// Returns cached desktop scan result or refreshes when config, pinned tiles, or generation changed.
pub(crate) fn get_or_refresh_desktop_items(
    cfg: &HostConfig,
    active_zone_ids: &[String],
    icon_px: i32,
) -> DesktopScanResult {
    let extract_px = icon_px
        .max(desktop_snapshot::system_desktop_icon_extract_px())
        .clamp(64, 96);
    let scan_gen = SCAN_GENERATION.load(Ordering::Acquire);
    let mut ov_keys: Vec<(&String, &String)> = cfg.manual_zone_overrides.iter().collect();
    ov_keys.sort_by(|a, b| a.0.cmp(b.0));
    let config_sig = hash_debug_sig(&(
        active_zone_ids,
        cfg.top_system_bar_enabled && cfg.top_system_bar_hide_native_icons,
        &ov_keys,
        cfg.zones
            .iter()
            .map(|z| (&z.id, &z.keywords, &z.extensions, &z.bento_group_kind))
            .collect::<Vec<_>>(),
        cfg.pinned_single_tiles
            .iter()
            .map(|t| (&t.id, &t.path, &t.custom_label, &t.custom_icon_path))
            .collect::<Vec<_>>(),
    ));

    let cached = CACHED_SCAN_STATE.with(|cell| {
        cell.try_borrow().ok().and_then(|g| {
            g.as_ref().and_then(|c| {
                if c.generation == scan_gen && c.config_sig == config_sig && c.icon_px == extract_px
                {
                    Some(c.result.clone())
                } else {
                    None
                }
            })
        })
    });
    if let Some(hit) = cached {
        return hit;
    }

    let fresh = scan_and_group_desktop_items(cfg, active_zone_ids, extract_px);
    CACHED_SCAN_STATE.with(|cell| {
        if let Ok(mut g) = cell.try_borrow_mut() {
            *g = Some(CachedDesktopScan {
                generation: scan_gen,
                config_sig,
                icon_px: extract_px,
                result: fresh.clone(),
            });
        }
    });
    fresh
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ZoneConfig;

    #[test]
    fn empty_active_zone_ids_does_not_drop_unpinned_new_files() {
        let mut cfg = HostConfig::default();
        cfg.top_system_bar_enabled = true;
        cfg.top_system_bar_hide_native_icons = true;
        cfg.zones = vec![ZoneConfig {
            id: "system".to_string(),
            name: "系统".to_string(),
            ..Default::default()
        }];
        cfg.pinned_single_tiles = vec![PinnedSingleTileConfig {
            id: "tile_pin".to_string(),
            path: r"C:\Users\Me\Desktop\App.lnk".to_string(),
            ..Default::default()
        }];

        let entries = vec![
            ScanEntryInput {
                full_path: r"C:\Users\Me\Desktop\App.lnk".to_string(),
                file_name: "App.lnk".to_string(),
                display_label: "App".to_string(),
                ext: ".lnk".to_string(),
                is_dir: false,
            },
            ScanEntryInput {
                full_path: r"C:\Users\Me\Desktop\fresh_photo.png".to_string(),
                file_name: "fresh_photo.png".to_string(),
                display_label: "fresh_photo.png".to_string(),
                ext: ".png".to_string(),
                is_dir: false,
            },
        ];

        // When active_zone_ids is empty and only hidden `system` exists, fall back to `"other"`
        let res = partition_items_for_zones_and_tiles(&cfg, &[], &entries, 48, false);
        assert!(res.by_tile.contains_key("tile_pin"));
        let other_items = res
            .by_zone
            .get("other")
            .expect("unpinned item must route into fallback 'other' bucket");
        assert_eq!(other_items.len(), 1);
        assert_eq!(other_items[0].label, "fresh_photo.png");
        assert_eq!(res.zone_stats.get("other").map(|s| s.item_count), Some(1));

        // When cfg.zones still contains a usable non-hidden zone, reuse it first
        cfg.zones.push(ZoneConfig {
            id: "design".to_string(),
            name: "设计素材".to_string(),
            ..Default::default()
        });
        let res_reuse = partition_items_for_zones_and_tiles(&cfg, &[], &entries, 48, false);
        let design_items = res_reuse
            .by_zone
            .get("design")
            .expect("usable cfg.zones zone must be reused when active_zone_ids is empty");
        assert_eq!(design_items.len(), 1);
        assert_eq!(design_items[0].label, "fresh_photo.png");
    }
}
