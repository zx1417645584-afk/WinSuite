//! 100% lossless `%APPDATA%\DeskPilot\config.json` store with crash-safe atomic save,
//! automatic `.bak` fallback, and typed accessors aligned with `Models.cs` & `deskpilot-host/src/config.rs`.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use serde_json::{Map, Value, json};
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::core::PCWSTR;

/// Returns the canonical DeskPilot configuration file path:
/// `%APPDATA%\DeskPilot\config.json`, falling back to `<exe_dir>\data\config.json`
/// if `%APPDATA%` is unavailable.
pub fn default_config_path() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let trimmed = appdata.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("DeskPilot").join("config.json");
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("data").join("config.json");
        }
    }
    PathBuf::from("data").join("config.json")
}

/// Normalizes a global skin identifier to DeskPilot's canonical SSOT skin token.
pub fn normalize_global_skin(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "liquid" => "liquid",
        "aurora" => "aurora",
        "crystal" => "crystal",
        "obsidian" | "matte" | "dark" => "obsidian",
        "frosted" | "frost" => "frosted",
        "hairline" => "hairline",
        "hud" => "hud",
        "minimal" => "minimal",
        _ => "liquid",
    }
}

/// Normalizes a Bento wing identifier (`"" | "left" | "right" | "free"`).
pub fn normalize_bento_wing(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "left" => "left",
        "right" => "right",
        "free" => "free",
        _ => "",
    }
}

/// Normalizes a Bento header mode (`"inherit" | "show" | "hide"`).
pub fn normalize_bento_header_mode(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "show" => "show",
        "hide" => "hide",
        _ => "inherit",
    }
}

/// Zero-allocation config key path supporting both top-level keys (`"GlobalSkin"`)
/// and nested section paths (`("TopSystemBar", "IconSize")`, `("Widgets", "ClockEnabled")`, `&["A", "B"]`).
#[derive(Debug, Clone, Copy)]
pub enum ConfigKey<'a> {
    Top(&'a str),
    Nested2(&'a str, &'a str),
    Nested3(&'a str, &'a str, &'a str),
    Slice(&'a [&'a str]),
}

impl<'a> From<&'a str> for ConfigKey<'a> {
    #[inline]
    fn from(k: &'a str) -> Self {
        Self::Top(k)
    }
}

impl<'a> From<(&'a str, &'a str)> for ConfigKey<'a> {
    #[inline]
    fn from((a, b): (&'a str, &'a str)) -> Self {
        Self::Nested2(a, b)
    }
}

impl<'a> From<(&'a str, &'a str, &'a str)> for ConfigKey<'a> {
    #[inline]
    fn from((a, b, c): (&'a str, &'a str, &'a str)) -> Self {
        Self::Nested3(a, b, c)
    }
}

impl<'a> From<&'a [&'a str]> for ConfigKey<'a> {
    #[inline]
    fn from(slice: &'a [&'a str]) -> Self {
        Self::Slice(slice)
    }
}

/// Strongly-typed view over an entry inside `config.json`'s `Zones` array.
#[derive(Debug, Clone, PartialEq)]
pub struct ZoneModel {
    pub id: String,
    pub name: String,
    pub accent: String,
    pub symbol: String,
    pub start_col: i32,
    pub start_row: i32,
    pub cols: i32,
    pub rows: i32,
    pub auto_size: bool,
    pub custom_position: bool,
    pub bento_wing: String,
    pub bento_col: i32,
    pub bento_row: i32,
    pub bento_cols: i32,
    pub bento_rows: i32,
    pub bento_icon_size: i32,
    pub bento_header_mode: String,
    pub free_x: Option<f64>,
    pub free_y: Option<f64>,
    pub free_w: Option<f64>,
    pub free_h: Option<f64>,
    pub keywords: Vec<String>,
    pub extensions: Vec<String>,
}

impl Default for ZoneModel {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            accent: "#38BDF8".to_string(),
            symbol: "📁".to_string(),
            start_col: 0,
            start_row: 0,
            cols: 4,
            rows: 3,
            auto_size: true,
            custom_position: false,
            bento_wing: String::new(),
            bento_col: -1,
            bento_row: -1,
            bento_cols: 0,
            bento_rows: 0,
            bento_icon_size: 0,
            bento_header_mode: "inherit".to_string(),
            free_x: None,
            free_y: None,
            free_w: None,
            free_h: None,
            keywords: Vec::new(),
            extensions: Vec::new(),
        }
    }
}

impl ZoneModel {
    fn from_json_obj(obj: &Map<String, Value>) -> Option<Self> {
        let id = obj
            .get("Id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        if id.is_empty() {
            return None;
        }
        let name = obj
            .get("Name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_string();
        let accent = obj
            .get("Accent")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                obj.get("AccentHex")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or("#38BDF8")
            .to_string();
        let symbol = obj
            .get("Symbol")
            .and_then(Value::as_str)
            .unwrap_or("📁")
            .to_string();
        let start_col = json_as_i32(obj.get("StartCol")).unwrap_or(0);
        let start_row = json_as_i32(obj.get("StartRow")).unwrap_or(0);
        let cols = json_as_i32(obj.get("Cols")).unwrap_or(4).max(1);
        let rows = json_as_i32(obj.get("Rows")).unwrap_or(3).max(1);
        let auto_size = obj.get("AutoSize").and_then(Value::as_bool).unwrap_or(true);
        let custom_position = obj
            .get("CustomPosition")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let bento_wing = obj
            .get("BentoWing")
            .and_then(Value::as_str)
            .map(|s| normalize_bento_wing(s).to_string())
            .unwrap_or_default();
        let bento_col = json_as_i32(obj.get("BentoCol"))
            .map(|v| v.clamp(-1, 47))
            .unwrap_or(-1);
        let bento_row = json_as_i32(obj.get("BentoRow"))
            .map(|v| v.clamp(-1, 15))
            .unwrap_or(-1);
        let bento_cols = json_as_i32(obj.get("BentoCols"))
            .map(|v| v.clamp(0, 24))
            .unwrap_or(0);
        let bento_rows = json_as_i32(obj.get("BentoRows"))
            .map(|v| v.clamp(0, 16))
            .unwrap_or(0);
        let bento_icon_size = json_as_i32(obj.get("BentoIconSize"))
            .map(|v| if v <= 0 { 0 } else { v.clamp(22, 52) })
            .unwrap_or(0);
        let bento_header_mode = obj
            .get("BentoHeaderMode")
            .and_then(Value::as_str)
            .map(|s| normalize_bento_header_mode(s).to_string())
            .unwrap_or_else(|| "inherit".to_string());
        let free_x = json_as_f64(obj.get("FreeX")).filter(|v| v.is_finite());
        let free_y = json_as_f64(obj.get("FreeY")).filter(|v| v.is_finite());
        let free_w = json_as_f64(obj.get("FreeW")).filter(|v| v.is_finite() && *v > 1.0);
        let free_h = json_as_f64(obj.get("FreeH")).filter(|v| v.is_finite() && *v > 1.0);
        let keywords = json_as_string_vec(obj.get("Keywords"));
        let extensions = json_as_string_vec(obj.get("Extensions"));

        Some(Self {
            id,
            name,
            accent,
            symbol,
            start_col,
            start_row,
            cols,
            rows,
            auto_size,
            custom_position,
            bento_wing,
            bento_col,
            bento_row,
            bento_cols,
            bento_rows,
            bento_icon_size,
            bento_header_mode,
            free_x,
            free_y,
            free_w,
            free_h,
            keywords,
            extensions,
        })
    }

    /// Merges all known fields into `obj` while preserving any unknown metadata fields
    /// (such as `Description`, `BentoViewMode`, `BentoGroupKind`, or future schema keys).
    fn merge_into_json_obj(&self, obj: &mut Map<String, Value>) {
        obj.insert("Id".to_string(), Value::String(self.id.clone()));
        obj.insert("Name".to_string(), Value::String(self.name.clone()));
        obj.insert("Accent".to_string(), Value::String(self.accent.clone()));
        obj.insert("Symbol".to_string(), Value::String(self.symbol.clone()));
        obj.insert("StartCol".to_string(), json!(self.start_col));
        obj.insert("StartRow".to_string(), json!(self.start_row));
        obj.insert("Cols".to_string(), json!(self.cols.max(1)));
        obj.insert("Rows".to_string(), json!(self.rows.max(1)));
        obj.insert("AutoSize".to_string(), Value::Bool(self.auto_size));
        obj.insert(
            "CustomPosition".to_string(),
            Value::Bool(self.custom_position),
        );
        obj.insert(
            "BentoWing".to_string(),
            Value::String(normalize_bento_wing(&self.bento_wing).to_string()),
        );
        obj.insert("BentoCol".to_string(), json!(self.bento_col.clamp(-1, 47)));
        obj.insert("BentoRow".to_string(), json!(self.bento_row.clamp(-1, 15)));
        obj.insert(
            "BentoCols".to_string(),
            json!(self.bento_cols.clamp(0, 24)),
        );
        obj.insert(
            "BentoRows".to_string(),
            json!(self.bento_rows.clamp(0, 16)),
        );
        let icon_sz = if self.bento_icon_size <= 0 {
            0
        } else {
            self.bento_icon_size.clamp(22, 52)
        };
        obj.insert("BentoIconSize".to_string(), json!(icon_sz));
        obj.insert(
            "BentoHeaderMode".to_string(),
            Value::String(normalize_bento_header_mode(&self.bento_header_mode).to_string()),
        );
        set_opt_finite_f64(obj, "FreeX", self.free_x);
        set_opt_finite_f64(obj, "FreeY", self.free_y);
        set_opt_finite_f64(obj, "FreeW", self.free_w.filter(|v| *v > 1.0));
        set_opt_finite_f64(obj, "FreeH", self.free_h.filter(|v| *v > 1.0));
        obj.insert(
            "Keywords".to_string(),
            Value::Array(
                self.keywords
                    .iter()
                    .map(|s| Value::String(s.clone()))
                    .collect(),
            ),
        );
        obj.insert(
            "Extensions".to_string(),
            Value::Array(
                self.extensions
                    .iter()
                    .map(|s| Value::String(s.clone()))
                    .collect(),
            ),
        );
    }

    fn to_json_value(&self) -> Value {
        let mut obj = Map::new();
        self.merge_into_json_obj(&mut obj);
        Value::Object(obj)
    }
}

/// Lossless JSON-backed configuration store for DeskPilot's `config.json`.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    pub path: PathBuf,
    pub root: Map<String, Value>,
}

impl ConfigStore {
    /// Loads the user's canonical `%APPDATA%\DeskPilot\config.json` (with retry & `.bak` fallback).
    pub fn load_default() -> Self {
        Self::load_from(default_config_path())
    }

    /// Loads `config.json` from `path` using 4×20ms retry and automatic `<path>.bak` fallback.
    /// If neither file exists or is parseable, initializes a safe default configuration object.
    pub fn load_from(path: PathBuf) -> Self {
        let root = read_json_object_with_retry(&path).unwrap_or_else(build_default_root);
        Self { path, root }
    }

    /// Reloads `self.root` from disk (`4×20ms` retry + `.bak` fallback).
    pub fn reload(&mut self) -> Result<(), String> {
        match read_json_object_with_retry(&self.path) {
            Some(map) => {
                self.root = map;
                Ok(())
            }
            None => Err(format!(
                "Failed to read valid JSON object from {} (or .bak)",
                self.path.display()
            )),
        }
    }

    /// Atomically persists `self.root` to `self.path` without dropping any unknown keys:
    /// ensures parent dir exists -> writes `<path>.tmp` -> backs up existing file to `<path>.bak`
    /// -> atomically replaces `self.path`.
    pub fn save_atomic(&self) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| {
                    format!(
                        "Failed to create config directory {}: {e}",
                        parent.display()
                    )
                })?;
            }
        }

        let json_text = serde_json::to_string_pretty(&Value::Object(self.root.clone()))
            .map_err(|e| format!("Failed to serialize config JSON: {e}"))?;

        let tmp_path = append_path_suffix(&self.path, ".tmp");
        let bak_path = append_path_suffix(&self.path, ".bak");

        fs::write(&tmp_path, json_text.as_bytes()).map_err(|e| {
            format!(
                "Failed to write temporary config {}: {e}",
                tmp_path.display()
            )
        })?;

        if self.path.exists() {
            // Preserve the last known-good file before overwriting.
            let _ = fs::copy(&self.path, &bak_path);
        }

        if let Err(win_err) = atomic_replace_windows(&tmp_path, &self.path) {
            // Safe fallback if a transient AV/indexer handle blocks MoveFileExW.
            if let Err(copy_err) = fs::copy(&tmp_path, &self.path) {
                let _ = fs::remove_file(&tmp_path);
                return Err(format!(
                    "Failed to replace {}: {win_err}; fallback copy failed: {copy_err}",
                    self.path.display()
                ));
            }
            let _ = fs::remove_file(&tmp_path);
        }

        Ok(())
    }

    #[inline]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads a raw JSON value at top-level or nested path.
    pub fn get_value<'a>(&self, key: impl Into<ConfigKey<'a>>) -> Option<&Value> {
        let key = key.into();
        match key {
            ConfigKey::Top(k) => self.root.get(k),
            ConfigKey::Nested2(a, b) => self.root.get(a)?.as_object()?.get(b),
            ConfigKey::Nested3(a, b, c) => {
                self.root.get(a)?.as_object()?.get(b)?.as_object()?.get(c)
            }
            ConfigKey::Slice(parts) => {
                let (&first, rest) = parts.split_first()?;
                let mut cur = self.root.get(first)?;
                for &seg in rest {
                    cur = cur.as_object()?.get(seg)?;
                }
                Some(cur)
            }
        }
    }

    /// Writes a JSON value at top-level or nested path, creating intermediate objects only when
    /// missing and leaving all sibling keys untouched.
    pub fn set_value<'a>(&mut self, key: impl Into<ConfigKey<'a>>, value: Value) {
        let key = key.into();
        match key {
            ConfigKey::Top(k) => {
                self.root.insert(k.to_string(), value);
            }
            ConfigKey::Nested2(a, b) => {
                let sub = ensure_child_object(&mut self.root, a);
                sub.insert(b.to_string(), value);
            }
            ConfigKey::Nested3(a, b, c) => {
                let sub1 = ensure_child_object(&mut self.root, a);
                let sub2 = ensure_child_object(sub1, b);
                sub2.insert(c.to_string(), value);
            }
            ConfigKey::Slice(parts) => {
                let Some((&last, parents)) = parts.split_last() else {
                    return;
                };
                let mut cur = &mut self.root;
                for &seg in parents {
                    cur = ensure_child_object(cur, seg);
                }
                cur.insert(last.to_string(), value);
            }
        }
    }

    pub fn get_bool<'a>(&self, key: impl Into<ConfigKey<'a>>, default: bool) -> bool {
        self.get_value(key)
            .and_then(|v| match v {
                Value::Bool(b) => Some(*b),
                Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                    "true" | "1" | "yes" => Some(true),
                    "false" | "0" | "no" => Some(false),
                    _ => None,
                },
                _ => None,
            })
            .unwrap_or(default)
    }

    pub fn set_bool<'a>(&mut self, key: impl Into<ConfigKey<'a>>, val: bool) {
        self.set_value(key, Value::Bool(val));
    }

    pub fn get_i32<'a>(&self, key: impl Into<ConfigKey<'a>>, default: i32) -> i32 {
        json_as_i32(self.get_value(key)).unwrap_or(default)
    }

    pub fn set_i32<'a>(&mut self, key: impl Into<ConfigKey<'a>>, val: i32) {
        self.set_value(key, json!(val));
    }

    pub fn get_f64<'a>(&self, key: impl Into<ConfigKey<'a>>, default: f64) -> f64 {
        json_as_f64(self.get_value(key))
            .filter(|v| v.is_finite())
            .unwrap_or(default)
    }

    pub fn set_f64<'a>(&mut self, key: impl Into<ConfigKey<'a>>, val: f64) {
        if val.is_finite() {
            self.set_value(key, json!(val));
        }
    }

    pub fn get_str<'a>(&self, key: impl Into<ConfigKey<'a>>, default: &str) -> String {
        self.get_value(key)
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| default.to_string())
    }

    pub fn set_str<'a>(&mut self, key: impl Into<ConfigKey<'a>>, val: &str) {
        self.set_value(key, Value::String(val.to_string()));
    }

    /// Returns all parsed desktop zones in config order.
    pub fn zones(&self) -> Vec<ZoneModel> {
        let Some(arr) = self.root.get("Zones").and_then(Value::as_array) else {
            return Vec::new();
        };
        arr.iter()
            .filter_map(Value::as_object)
            .filter_map(ZoneModel::from_json_obj)
            .collect()
    }

    /// Inserts or updates a zone by `z.id` (case-insensitive match), preserving any unknown
    /// JSON keys on an existing zone object.
    pub fn upsert_zone(&mut self, z: &ZoneModel) {
        if z.id.trim().is_empty() {
            return;
        }
        let arr = ensure_zones_array(&mut self.root);
        for item in arr.iter_mut() {
            if let Some(obj) = item.as_object_mut() {
                let existing_id = obj
                    .get("Id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if existing_id.eq_ignore_ascii_case(&z.id) {
                    z.merge_into_json_obj(obj);
                    return;
                }
            }
        }
        arr.push(z.to_json_value());
    }

    /// Deletes a zone by `id` (case-insensitive). Returns `true` if a zone was removed.
    pub fn delete_zone(&mut self, id: &str) -> bool {
        let Some(arr) = self.root.get_mut("Zones").and_then(Value::as_array_mut) else {
            return false;
        };
        let before = arr.len();
        arr.retain(|item| {
            let item_id = item
                .as_object()
                .and_then(|o| o.get("Id"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            !item_id.eq_ignore_ascii_case(id)
        });
        arr.len() != before
    }

    /// Dual-wing one-click auto reset: clears `FreeX/Y/W/H`, sets `CustomPosition = false`,
    /// `BentoWing = ""`, `BentoCol = -1`, `BentoRow = -1`, `BentoCols = 0`, `BentoRows = 0`
    /// across all zones while preserving every other zone field.
    pub fn reset_zones_to_wing_auto(&mut self) {
        let Some(arr) = self.root.get_mut("Zones").and_then(Value::as_array_mut) else {
            return;
        };
        for item in arr.iter_mut() {
            if let Some(obj) = item.as_object_mut() {
                obj.remove("FreeX");
                obj.remove("FreeY");
                obj.remove("FreeW");
                obj.remove("FreeH");
                obj.insert("CustomPosition".to_string(), Value::Bool(false));
                obj.insert("BentoWing".to_string(), Value::String(String::new()));
                obj.insert("BentoCol".to_string(), json!(-1));
                obj.insert("BentoRow".to_string(), json!(-1));
                obj.insert("BentoCols".to_string(), json!(0));
                obj.insert("BentoRows".to_string(), json!(0));
            }
        }
    }

    /// Replaces `Zones` with DeskPilot's canonical 6 dual-wing default zones.
    pub fn reset_zones_to_default(&mut self) {
        let defaults: Vec<Value> = default_wing_zones()
            .into_iter()
            .map(|z| z.to_json_value())
            .collect();
        self.root.insert("Zones".to_string(), Value::Array(defaults));
    }

    /// Reads the `ManualZoneOverrides` map (`full_path -> zone_id`).
    pub fn manual_zone_overrides(&self) -> HashMap<String, String> {
        let mut out = HashMap::new();
        if let Some(obj) = self
            .root
            .get("ManualZoneOverrides")
            .and_then(Value::as_object)
        {
            for (k, v) in obj {
                if let Some(zone_id) = v.as_str() {
                    let trimmed = zone_id.trim();
                    if !k.trim().is_empty() && !trimmed.is_empty() {
                        out.insert(k.clone(), trimmed.to_string());
                    }
                }
            }
        }
        out
    }

    /// Sets (or removes when `zone_id` is blank) a manual zone override for `full_path`.
    pub fn set_manual_zone_override(&mut self, full_path: &str, zone_id: &str) {
        let path_trimmed = full_path.trim();
        if path_trimmed.is_empty() {
            return;
        }
        let overrides = ensure_child_object(&mut self.root, "ManualZoneOverrides");
        // Avoid case-duplicate Windows path entries.
        let existing_key = overrides
            .keys()
            .find(|k| k.eq_ignore_ascii_case(path_trimmed))
            .cloned();
        let target_zone = zone_id.trim();
        if target_zone.is_empty() {
            if let Some(k) = existing_key {
                overrides.remove(&k);
            } else {
                overrides.remove(path_trimmed);
            }
            return;
        }
        if let Some(k) = existing_key {
            if k != path_trimmed {
                overrides.remove(&k);
            }
        }
        overrides.insert(
            path_trimmed.to_string(),
            Value::String(target_zone.to_string()),
        );
    }

    /// Reads `ProtectedPaths` list from config.
    pub fn protected_paths(&self) -> Vec<String> {
        json_as_string_vec(self.root.get("ProtectedPaths"))
    }

    /// Normalizes a trimmed path and appends it to `ProtectedPaths` if not already present
    /// (case-insensitive). Returns `true` if added, `false` if blank or duplicate.
    pub fn add_protected_path(&mut self, path: &str) -> bool {
        let normalized = normalize_protected_path(path);
        if normalized.is_empty() {
            return false;
        }
        let needs_init = !matches!(self.root.get("ProtectedPaths"), Some(Value::Array(_)));
        if needs_init {
            self.root
                .insert("ProtectedPaths".to_string(), Value::Array(Vec::new()));
        }
        let arr = self
            .root
            .get_mut("ProtectedPaths")
            .and_then(Value::as_array_mut)
            .expect("ProtectedPaths array guaranteed present");
        let already_exists = arr.iter().any(|v| {
            v.as_str()
                .map(normalize_protected_path)
                .is_some_and(|existing| existing.eq_ignore_ascii_case(&normalized))
        });
        if already_exists {
            return false;
        }
        arr.push(Value::String(normalized));
        true
    }

    /// Reads `PinnedSingleTiles` list from config.
    pub fn pinned_single_tiles(&self) -> Vec<String> {
        json_as_string_vec(self.root.get("PinnedSingleTiles"))
    }

    /// Resolves the effective global skin SSOT aligned with `deskpilot-host/src/config.rs`:
    /// `GlobalSkin` -> `Widgets.MaterialStyle` (or `DesktopWidgets.MaterialStyle`) -> `ZoneFrameStyle` -> `"liquid"`.
    /// Always returns one of `"liquid" | "aurora" | "crystal" | "obsidian" | "frosted" | "minimal"`,
    /// folding aliases (`hairline`/`hud` -> `minimal`, `dark`/`matte` -> `obsidian`, `frost` -> `frosted`).
    pub fn effective_global_skin(&self) -> &'static str {
        let candidate = self
            .get_value("GlobalSkin")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.get_value(("Widgets", "MaterialStyle"))
                    .or_else(|| self.get_value(("DesktopWidgets", "MaterialStyle")))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                self.get_value("ZoneFrameStyle")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
        match candidate.map(normalize_global_skin).unwrap_or("liquid") {
            "aurora" => "aurora",
            "crystal" => "crystal",
            "obsidian" => "obsidian",
            "frosted" => "frosted",
            "minimal" | "hairline" | "hud" => "minimal",
            _ => "liquid",
        }
    }

    /// Atomically synchronizes all 9 global skin keys in memory WITHOUT touching any position,
    /// size, or unrelated layout field:
    /// - `GlobalSkin`
    /// - `ZoneFrameStyle`
    /// - `Widgets.MaterialStyle`
    /// - `TopSystemBar.Style`
    /// - `Dock.Style`
    /// - `DynamicIsland.Skin`
    /// - `RadialMenu.MaterialStyle`
    /// - `ClipboardHistory.MaterialStyle`
    /// - `QuickSearch.MaterialStyle`
    pub fn apply_global_skin_atomic(&mut self, skin: &str) {
        let canonical = normalize_global_skin(skin);
        self.set_str("GlobalSkin", canonical);
        self.set_str("ZoneFrameStyle", canonical);
        self.set_str(("Widgets", "MaterialStyle"), canonical);
        self.set_str(("TopSystemBar", "Style"), canonical);
        self.set_str(("Dock", "Style"), canonical);
        self.set_str(("DynamicIsland", "Skin"), canonical);
        self.set_str(("RadialMenu", "MaterialStyle"), canonical);
        self.set_str(("ClipboardHistory", "MaterialStyle"), canonical);
        self.set_str(("QuickSearch", "MaterialStyle"), canonical);
    }
}

/// Returns DeskPilot's standard 6 dual-wing default zones matching `DesktopEngine.CreateDefaultZones()`.
pub fn default_wing_zones() -> Vec<ZoneModel> {
    vec![
        ZoneModel {
            id: "system".to_string(),
            name: "系统原生".to_string(),
            accent: "#60A5FA".to_string(),
            symbol: "🖥".to_string(),
            start_col: 6,
            start_row: 0,
            cols: 4,
            rows: 1,
            keywords: vec![
                "此电脑",
                "this pc",
                "我的电脑",
                "计算机",
                "回收站",
                "recycle bin",
                "控制面板",
                "control panel",
                "网络",
                "network",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            extensions: Vec::new(),
            ..Default::default()
        },
        ZoneModel {
            id: "ecommerce".to_string(),
            name: "电商运营 & 采集".to_string(),
            accent: "#F59E0B".to_string(),
            symbol: "🛒".to_string(),
            start_col: 0,
            start_row: 0,
            cols: 4,
            rows: 3,
            keywords: vec![
                "紫鸟", "ziniao", "adspower", "hubstudio", "bitbrowser", "比特浏览器",
                "虾皮", "shopee", "tiktok", "temu", "amazon", "亚马逊", "ozon", "速卖通",
                "ebay", "etsy", "shopify", "bigseller", "店小秘", "妙手", "sku", "订单",
                "商品", "采集", "选品", "表格",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            extensions: vec![".xls", ".xlsx", ".csv"]
                .into_iter()
                .map(String::from)
                .collect(),
            ..Default::default()
        },
        ZoneModel {
            id: "design".to_string(),
            name: "图像设计与素材".to_string(),
            accent: "#EC4899".to_string(),
            symbol: "🎨".to_string(),
            start_col: 0,
            start_row: 3,
            cols: 4,
            rows: 3,
            keywords: vec![
                "photoshop", "illustrator", "figma", "canva", "blender", "eagle", "upscayl",
                "美图", "meitu", "修图", "抠图", "剪映", "jianying", "capcut", "premiere",
                "midjourney", "comfyui", "素材", "psd", "logo", "图片", "海报", "封面",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            extensions: vec![
                ".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".svg", ".psd", ".mp4", ".mov",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            ..Default::default()
        },
        ZoneModel {
            id: "dev".to_string(),
            name: "研发与自动化项目".to_string(),
            accent: "#38BDF8".to_string(),
            symbol: "💻".to_string(),
            start_col: 0,
            start_row: 6,
            cols: 4,
            rows: 3,
            keywords: vec![
                "git", "github", "cursor", "trae", "windsurf", "visual studio", "vscode",
                "deepseek", "claude", "codex", "ollama", "python", "node", "docker", "postman",
                "apifox", "navicat", "dbeaver", "terminal", "powershell", "pycharm", "idea",
                "桌面自动整理", "api", "sdk", "工作流", "自动化",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            extensions: vec![
                ".json", ".html", ".js", ".ts", ".py", ".ps1", ".rs", ".har", ".log",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            ..Default::default()
        },
        ZoneModel {
            id: "tools".to_string(),
            name: "网络代理 & 效率工具".to_string(),
            accent: "#34D399".to_string(),
            symbol: "🛠".to_string(),
            start_col: 12,
            start_row: 0,
            cols: 4,
            rows: 4,
            keywords: vec![
                "v2ray", "clash", "flclash", "mihomo", "chrome", "edge", "firefox", "brave",
                "wps", "office", "有道", "todesk", "anydesk", "向日葵", "rustdesk", "localsend",
                "everything", "7-zip", "bandizip", "winrar", "diskgenius", "夸克", "百度网盘",
                "阿里云盘", "nvidia", "wallpaper",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            extensions: vec![
                ".exe", ".msi", ".rdp", ".msc", ".txt", ".zip", ".rar", ".7z", ".pdf", ".docx",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            ..Default::default()
        },
        ZoneModel {
            id: "social".to_string(),
            name: "沟通与影音娱乐".to_string(),
            accent: "#A78BFA".to_string(),
            symbol: "🎮".to_string(),
            start_col: 12,
            start_row: 5,
            cols: 4,
            rows: 4,
            keywords: vec![
                "微信", "weixin", "wechat", "企业微信", "钉钉", "dingtalk", "飞书", "feishu",
                "qq", "tim", "telegram", "discord", "slack", "酷狗", "网易云", "spotify",
                "potplayer", "vlc", "bilibili", "steam", "wegame", "epic", "英雄联盟", "lol",
                "雷神加速器", "uu加速器", "模拟器",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            extensions: vec![".url"].into_iter().map(String::from).collect(),
            ..Default::default()
        },
    ]
}

fn build_default_root() -> Map<String, Value> {
    let mut root = Map::new();
    root.insert("ShowDesktopZoneFrames".to_string(), Value::Bool(true));
    root.insert("AutoAdaptLayout".to_string(), Value::Bool(true));
    root.insert(
        "GlobalSkin".to_string(),
        Value::String("liquid".to_string()),
    );
    root.insert(
        "ZoneFrameStyle".to_string(),
        Value::String("liquid".to_string()),
    );
    root.insert(
        "PanelGlassMode".to_string(),
        Value::String("lume_dark".to_string()),
    );
    root.insert(
        "GlassBackdropQuality".to_string(),
        Value::String("balanced".to_string()),
    );
    root.insert("SpatialFoldEnabled".to_string(), Value::Bool(true));
    root.insert(
        "SpatialFoldMode".to_string(),
        Value::String("adaptive".to_string()),
    );
    root.insert("SpatialFoldMaxAngle".to_string(), json!(10.0));
    root.insert("SpatialFoldHoverFlatten".to_string(), Value::Bool(true));
    root.insert("SpatialFoldFlatCenterRatio".to_string(), json!(0.30));
    root.insert("SpatialFoldHoverFlattenRatio".to_string(), json!(0.32));
    root.insert("PrismaticRimIntensity".to_string(), json!(0.78));
    root.insert("BentoIconSize".to_string(), json!(34));
    root.insert("BentoLabelFontSize".to_string(), json!(10.0));
    root.insert("BentoCardCornerRadius".to_string(), json!(18));
    root.insert("BentoCardOpacity".to_string(), json!(0.96));
    root.insert("BentoMagneticGapPx".to_string(), json!(10));
    root.insert("BentoShowMagneticSeams".to_string(), Value::Bool(true));
    root.insert("BentoShowCardHeaders".to_string(), Value::Bool(true));
    root.insert(
        "ManualZoneOverrides".to_string(),
        Value::Object(Map::new()),
    );
    root.insert("ProtectedPaths".to_string(), Value::Array(Vec::new()));
    let zones: Vec<Value> = default_wing_zones()
        .into_iter()
        .map(|z| z.to_json_value())
        .collect();
    root.insert("Zones".to_string(), Value::Array(zones));
    root
}

fn read_json_object_with_retry(path: &Path) -> Option<Map<String, Value>> {
    for attempt in 0..4 {
        if let Some(obj) = try_read_json_object(path) {
            return Some(obj);
        }
        if attempt + 1 < 4 {
            thread::sleep(Duration::from_millis(20));
        }
    }
    let bak = append_path_suffix(path, ".bak");
    try_read_json_object(&bak)
}

fn try_read_json_object(path: &Path) -> Option<Map<String, Value>> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim_start_matches('\u{FEFF}').trim();
    if trimmed.is_empty() {
        return None;
    }
    match serde_json::from_str::<Value>(trimmed).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn append_path_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = OsString::from(path.as_os_str());
    os.push(suffix);
    PathBuf::from(os)
}

fn atomic_replace_windows(src_tmp: &Path, dst: &Path) -> Result<(), String> {
    let src_w: Vec<u16> = src_tmp
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dst_w: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|e| format!("MoveFileExW failed: {e}"))
}

fn ensure_child_object<'a>(parent: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let needs_init = !matches!(parent.get(key), Some(Value::Object(_)));
    if needs_init {
        parent.insert(key.to_string(), Value::Object(Map::new()));
    }
    parent
        .get_mut(key)
        .and_then(Value::as_object_mut)
        .expect("child object guaranteed present")
}

fn ensure_zones_array(root: &mut Map<String, Value>) -> &mut Vec<Value> {
    let needs_init = !matches!(root.get("Zones"), Some(Value::Array(_)));
    if needs_init {
        root.insert("Zones".to_string(), Value::Array(Vec::new()));
    }
    root.get_mut("Zones")
        .and_then(Value::as_array_mut)
        .expect("Zones array guaranteed present")
}

fn set_opt_finite_f64(obj: &mut Map<String, Value>, key: &str, val: Option<f64>) {
    match val.filter(|v| v.is_finite()) {
        Some(v) => {
            obj.insert(key.to_string(), json!(v));
        }
        None => {
            obj.remove(key);
        }
    }
}

fn json_as_i32(val: Option<&Value>) -> Option<i32> {
    match val? {
        Value::Number(n) => n
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.round() as i32)),
        Value::String(s) => s.trim().parse::<i32>().ok(),
        _ => None,
    }
}

fn json_as_f64(val: Option<&Value>) -> Option<f64> {
    match val? {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

fn json_as_string_vec(val: Option<&Value>) -> Vec<String> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(Value::as_str)
        .map(ToString::to_string)
        .collect()
}

fn normalize_protected_path(raw: &str) -> String {
    let replaced = raw.trim().replace('/', "\\");
    if replaced.is_empty() {
        return String::new();
    }
    let trimmed = replaced.trim_end_matches('\\');
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.len() == 2 && trimmed.as_bytes()[0].is_ascii_alphabetic() && trimmed.as_bytes()[1] == b':' {
        format!("{trimmed}\\")
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_config_path(tag: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "deskpilot_console_cfg_{}_{}_{}",
            std::process::id(),
            tag,
            id
        ));
        let _ = fs::create_dir_all(&dir);
        dir.join("config.json")
    }

    fn cleanup_temp_dir(cfg_path: &Path) {
        if let Some(dir) = cfg_path.parent() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn lossless_roundtrip_preserves_unknown_top_nested_and_zone_fields() {
        let path = temp_config_path("lossless");
        let seed = r##"{
            "GlobalSkin": "liquid",
            "FutureUnknownTopLevel": { "alpha": 42, "tags": ["keep", "me"] },
            "TopSystemBar": {
                "IconSize": 28,
                "FreeX": 120.5,
                "FutureBarField": "untouched"
            },
            "Zones": [
                {
                    "Id": "dev",
                    "Name": "研发",
                    "Accent": "#38BDF8",
                    "Symbol": "💻",
                    "StartCol": 0,
                    "StartRow": 6,
                    "Cols": 4,
                    "Rows": 3,
                    "AutoSize": true,
                    "CustomPosition": false,
                    "Description": "preserve-this-description",
                    "FutureZoneExtra": 999,
                    "Keywords": ["rust"],
                    "Extensions": [".rs"]
                }
            ]
        }"##;
        fs::write(&path, seed).expect("seed write");

        let mut store = ConfigStore::load_from(path.clone());
        assert_eq!(store.get_i32(("TopSystemBar", "IconSize"), 0), 28);
        store.set_i32(("TopSystemBar", "IconSize"), 32);
        store.set_f64(("Dock", "TiltAngleDeg"), 11.5);
        store.set_bool(("Widgets", "ClockEnabled"), true);
        store.set_manual_zone_override(r"C:\Users\Demo\Desktop\app.lnk", "dev");

        let mut z = store.zones().into_iter().next().expect("zone exists");
        z.name = "研发与自动化".to_string();
        z.free_x = Some(48.5);
        z.free_y = Some(96.0);
        z.free_w = Some(320.0);
        z.free_h = Some(240.0);
        store.upsert_zone(&z);

        store.save_atomic().expect("atomic save");

        let reloaded = ConfigStore::load_from(path.clone());
        assert_eq!(reloaded.get_i32(("TopSystemBar", "IconSize"), 0), 32);
        assert!((reloaded.get_f64(("TopSystemBar", "FreeX"), 0.0) - 120.5).abs() < 1e-6);
        assert_eq!(
            reloaded.get_str(("TopSystemBar", "FutureBarField"), ""),
            "untouched"
        );
        assert!((reloaded.get_f64(("Dock", "TiltAngleDeg"), 0.0) - 11.5).abs() < 1e-6);
        assert!(reloaded.get_bool(("Widgets", "ClockEnabled"), false));
        assert_eq!(
            reloaded.get_value(("FutureUnknownTopLevel", "alpha")),
            Some(&json!(42))
        );
        assert_eq!(
            reloaded
                .manual_zone_overrides()
                .get(r"C:\Users\Demo\Desktop\app.lnk")
                .map(String::as_str),
            Some("dev")
        );

        let zones_raw = reloaded
            .root
            .get("Zones")
            .and_then(Value::as_array)
            .expect("Zones array");
        let dev_obj = zones_raw[0].as_object().expect("zone obj");
        assert_eq!(
            dev_obj.get("Description").and_then(Value::as_str),
            Some("preserve-this-description")
        );
        assert_eq!(dev_obj.get("FutureZoneExtra"), Some(&json!(999)));

        let reloaded_zone = reloaded.zones().into_iter().next().expect("zone");
        assert_eq!(reloaded_zone.name, "研发与自动化");
        assert_eq!(reloaded_zone.free_x, Some(48.5));
        assert_eq!(reloaded_zone.free_y, Some(96.0));
        assert_eq!(reloaded_zone.free_w, Some(320.0));
        assert_eq!(reloaded_zone.free_h, Some(240.0));

        cleanup_temp_dir(&path);
    }

    #[test]
    fn atomic_save_writes_backup_and_corrupt_primary_falls_back_to_bak() {
        let path = temp_config_path("backup");
        let mut store = ConfigStore::load_from(path.clone());
        store.set_str("GlobalSkin", "aurora");
        store.save_atomic().expect("first save");

        // Second save triggers backup of first save into .bak
        store.set_str("GlobalSkin", "crystal");
        store.save_atomic().expect("second save");

        let bak_path = append_path_suffix(&path, ".bak");
        assert!(bak_path.exists(), ".bak file must exist after overwrite");

        // Corrupt the primary file; load_from must recover cleanly from .bak ("aurora")
        fs::write(&path, "{ corrupt json !!!").expect("corrupt write");
        let recovered = ConfigStore::load_from(path.clone());
        assert_eq!(recovered.get_str("GlobalSkin", ""), "aurora");

        cleanup_temp_dir(&path);
    }

    #[test]
    fn free_rect_clear_and_wing_auto_reset_preserve_other_zone_fields() {
        let path = temp_config_path("wing_reset");
        let mut store = ConfigStore::load_from(path.clone());
        store.reset_zones_to_default();
        assert_eq!(store.zones().len(), 6);

        let mut z = store.zones().into_iter().find(|z| z.id == "dev").unwrap();
        z.custom_position = true;
        z.bento_wing = "free".to_string();
        z.bento_col = 3;
        z.bento_row = 2;
        z.bento_cols = 4;
        z.bento_rows = 3;
        z.free_x = Some(100.0);
        z.free_y = Some(200.0);
        z.free_w = Some(400.0);
        z.free_h = Some(300.0);
        store.upsert_zone(&z);

        let before = store.zones().into_iter().find(|z| z.id == "dev").unwrap();
        assert_eq!(before.free_x, Some(100.0));
        assert_eq!(before.free_w, Some(400.0));
        assert!(before.custom_position);

        store.reset_zones_to_wing_auto();
        let after = store.zones().into_iter().find(|z| z.id == "dev").unwrap();
        assert_eq!(after.free_x, None);
        assert_eq!(after.free_y, None);
        assert_eq!(after.free_w, None);
        assert_eq!(after.free_h, None);
        assert!(!after.custom_position);
        assert_eq!(after.bento_wing, "");
        assert_eq!(after.bento_col, -1);
        assert_eq!(after.bento_row, -1);
        assert_eq!(after.bento_cols, 0);
        assert_eq!(after.bento_rows, 0);
        assert_eq!(after.name, "研发与自动化项目");

        assert!(store.delete_zone("dev"));
        assert!(!store.delete_zone("dev"));
        assert_eq!(store.zones().len(), 5);

        cleanup_temp_dir(&path);
    }

    #[test]
    fn apply_global_skin_atomic_syncs_all_nine_keys_without_touching_geometry() {
        let path = temp_config_path("skin");
        let mut store = ConfigStore::load_from(path.clone());
        store.set_f64(("TopSystemBar", "FreeX"), 333.0);
        store.set_i32(("TopSystemBar", "IconSize"), 30);
        store.set_i32(("Dock", "BottomMarginPx"), 14);
        store.set_f64(("Widgets", "ClockX"), 888.0);
        store.set_f64(("Widgets", "ClockY"), 144.0);
        store.set_i32(("DynamicIsland", "TopMarginPx"), 12);
        store.set_i32(("RadialMenu", "DiameterPx"), 320);

        store.apply_global_skin_atomic("matte"); // alias -> "obsidian"

        assert_eq!(store.get_str("GlobalSkin", ""), "obsidian");
        assert_eq!(store.get_str("ZoneFrameStyle", ""), "obsidian");
        assert_eq!(store.get_str(("Widgets", "MaterialStyle"), ""), "obsidian");
        assert_eq!(store.get_str(("TopSystemBar", "Style"), ""), "obsidian");
        assert_eq!(store.get_str(("Dock", "Style"), ""), "obsidian");
        assert_eq!(store.get_str(("DynamicIsland", "Skin"), ""), "obsidian");
        assert_eq!(
            store.get_str(("RadialMenu", "MaterialStyle"), ""),
            "obsidian"
        );
        assert_eq!(
            store.get_str(("ClipboardHistory", "MaterialStyle"), ""),
            "obsidian"
        );
        assert_eq!(
            store.get_str(("QuickSearch", "MaterialStyle"), ""),
            "obsidian"
        );

        // Position & size untouched!
        assert!((store.get_f64(("TopSystemBar", "FreeX"), 0.0) - 333.0).abs() < 1e-6);
        assert_eq!(store.get_i32(("TopSystemBar", "IconSize"), 0), 30);
        assert_eq!(store.get_i32(("Dock", "BottomMarginPx"), 0), 14);
        assert!((store.get_f64(("Widgets", "ClockX"), 0.0) - 888.0).abs() < 1e-6);
        assert!((store.get_f64(("Widgets", "ClockY"), 0.0) - 144.0).abs() < 1e-6);
        assert_eq!(store.get_i32(("DynamicIsland", "TopMarginPx"), 0), 12);
        assert_eq!(store.get_i32(("RadialMenu", "DiameterPx"), 0), 320);

        cleanup_temp_dir(&path);
    }

    #[test]
    fn protected_paths_and_pinned_single_tiles_roundtrip() {
        let path = temp_config_path("protected_pinned");
        fs::write(
            &path,
            r#"{ "PinnedSingleTiles": ["C:\\Users\\Demo\\Desktop\\Pin.lnk"] }"#,
        )
        .expect("seed write");
        let mut store = ConfigStore::load_from(path.clone());
        assert_eq!(
            store.pinned_single_tiles(),
            vec![r"C:\Users\Demo\Desktop\Pin.lnk".to_string()]
        );

        assert!(!store.add_protected_path("   "));
        assert!(store.add_protected_path(r" C:/Users/Demo/Desktop/Secrets.txt\ "));
        assert!(!store.add_protected_path(r"c:\users\demo\desktop\secrets.txt"));
        assert_eq!(
            store.protected_paths(),
            vec![r"C:\Users\Demo\Desktop\Secrets.txt".to_string()]
        );

        cleanup_temp_dir(&path);
    }

    #[test]
    fn effective_global_skin_follows_host_fallback_and_aliases() {
        let path = temp_config_path("effective_skin");

        // 1. All absent -> "liquid"
        fs::write(&path, r#"{}"#).expect("seed write");
        let empty = ConfigStore::load_from(path.clone());
        assert_eq!(empty.effective_global_skin(), "liquid");

        // 2. Fallback to ZoneFrameStyle (including hairline -> minimal alias)
        fs::write(&path, r#"{ "ZoneFrameStyle": "hairline" }"#).expect("seed write");
        let from_zone = ConfigStore::load_from(path.clone());
        assert_eq!(from_zone.effective_global_skin(), "minimal");

        // 3. Widgets.MaterialStyle overrides ZoneFrameStyle (frost -> frosted)
        fs::write(
            &path,
            r#"{ "ZoneFrameStyle": "hud", "Widgets": { "MaterialStyle": "frost" } }"#,
        )
        .expect("seed write");
        let from_widgets = ConfigStore::load_from(path.clone());
        assert_eq!(from_widgets.effective_global_skin(), "frosted");

        // 4. GlobalSkin overrides both; blank GlobalSkin falls back cleanly
        fs::write(
            &path,
            r#"{ "GlobalSkin": "  ", "Widgets": { "MaterialStyle": "dark" }, "ZoneFrameStyle": "crystal" }"#,
        )
        .expect("seed write");
        let blank_global = ConfigStore::load_from(path.clone());
        assert_eq!(blank_global.effective_global_skin(), "obsidian");

        fs::write(
            &path,
            r#"{ "GlobalSkin": "AURORA", "Widgets": { "MaterialStyle": "minimal" }, "ZoneFrameStyle": "obsidian" }"#,
        )
        .expect("seed write");
        let explicit_global = ConfigStore::load_from(path.clone());
        assert_eq!(explicit_global.effective_global_skin(), "aurora");

        // 5. Unknown value safely defaults to "liquid"
        fs::write(&path, r#"{ "GlobalSkin": "neon_unknown" }"#).expect("seed write");
        let unknown = ConfigStore::load_from(path.clone());
        assert_eq!(unknown.effective_global_skin(), "liquid");

        cleanup_temp_dir(&path);
    }
}
