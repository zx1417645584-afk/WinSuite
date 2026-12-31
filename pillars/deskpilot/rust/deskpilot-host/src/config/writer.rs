//! Lossless surgical JSON writers & persistence helpers for config.json.

use std::io::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Atomically writes `content` to `target` using a unique sibling `.tmp` file + `.bak` snapshot
/// + rename-with-retry so concurrent C#/Rust readers never observe truncated JSON.
pub fn write_config_atomic(target: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create config dir: {e}"))?;
        }
    }
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = PathBuf::from(format!(
        "{}.tmp.{}.{}",
        target.display(),
        std::process::id(),
        seq
    ));
    let bak_path = PathBuf::from(format!("{}.bak", target.display()));

    {
        let mut f = fs::File::create(&tmp_path)
            .map_err(|e| format!("failed to create temp config file: {e}"))?;
        f.write_all(content.as_bytes())
            .map_err(|e| format!("failed to write temp config file: {e}"))?;
        let _ = f.sync_all();
    }

    if target.is_file() {
        let _ = fs::copy(target, &bak_path);
    }

    let mut last_err = None;
    for attempt in 0..5 {
        match fs::rename(&tmp_path, target) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt + 1 < 5 {
                    std::thread::sleep(std::time::Duration::from_millis(12));
                }
            }
        }
    }

    let fallback = fs::write(target, content);
    let _ = fs::remove_file(&tmp_path);
    match fallback {
        Ok(()) => Ok(()),
        Err(e) => Err(format!(
            "atomic rename failed ({:?}) and fallback write failed: {e}",
            last_err
        )),
    }
}

fn json_escape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn replace_number_token_in_object(obj: &str, key: &str, val_str: &str) -> Option<String> {
    let trimmed = find_json_key_value_start(obj, key)?;
    let num_start = (trimmed.as_ptr() as usize) - (obj.as_ptr() as usize);
    let num_len = if trimmed.starts_with("null") {
        4
    } else {
        trimmed
            .find(|c: char| {
                !c.is_ascii_digit() && c != '-' && c != '.' && c != 'e' && c != 'E' && c != '+'
            })
            .unwrap_or(trimmed.len())
    };
    if num_len == 0 {
        return None;
    }
    let mut out = String::with_capacity(obj.len() + val_str.len() + 4);
    out.push_str(&obj[..num_start]);
    out.push_str(val_str);
    out.push_str(&obj[num_start + num_len..]);
    Some(out)
}

fn replace_i32_field_in_object(obj: &str, key: &str, val: i32) -> Option<String> {
    replace_number_token_in_object(obj, key, &val.to_string())
}

fn format_json_f64(val: f64) -> String {
    let clean = if val.abs() < 1e-9 { 0.0 } else { val };
    let s = format!("{:.4}", clean);
    let trimmed = s.trim_end_matches('0');
    if let Some(dot_stripped) = trimmed.strip_suffix('.') {
        format!("{}.0", dot_stripped)
    } else {
        trimmed.to_string()
    }
}

fn insert_top_level_raw_field(json: &str, key: &str, raw_val: &str) -> Option<String> {
    let trimmed_end = json.trim_end();
    let close_brace = trimmed_end.rfind('}')?;
    let before = json[..close_brace].trim_end();
    let mut out = String::with_capacity(json.len() + key.len() + raw_val.len() + 32);
    out.push_str(before);
    if before.ends_with('{') {
        out.push_str("\n  \"");
    } else {
        out.push_str(",\n  \"");
    }
    out.push_str(&json_escape_string(key));
    out.push_str("\": ");
    out.push_str(raw_val);
    out.push('\n');
    out.push_str(&json[close_brace..]);
    Some(out)
}

fn upsert_top_level_bool(json: &str, key: &str, val: bool) -> Option<String> {
    if let Some(updated) = replace_bool_field_in_object(json, key, val) {
        return Some(updated);
    }
    insert_top_level_raw_field(json, key, if val { "true" } else { "false" })
}

fn upsert_top_level_i32(json: &str, key: &str, val: i32) -> Option<String> {
    let val_str = val.to_string();
    if let Some(updated) = replace_number_token_in_object(json, key, &val_str) {
        return Some(updated);
    }
    insert_top_level_raw_field(json, key, &val_str)
}

fn upsert_top_level_f64(json: &str, key: &str, val: f64) -> Option<String> {
    let val_str = format_json_f64(val);
    if let Some(updated) = replace_number_token_in_object(json, key, &val_str) {
        return Some(updated);
    }
    insert_top_level_raw_field(json, key, &val_str)
}

fn upsert_top_level_string(json: &str, key: &str, val: &str) -> Option<String> {
    if let Some(updated) = replace_string_field_in_object(json, key, val) {
        return Some(updated);
    }
    let esc_val = format!("\"{}\"", json_escape_string(val));
    insert_top_level_raw_field(json, key, &esc_val)
}

fn upsert_optional_f64_field_in_object(obj: &str, key: &str, val: Option<f64>) -> String {
    let val_str = match val.filter(|v| v.is_finite()) {
        Some(v) => {
            let clean = if v.abs() < 1e-9 { 0.0 } else { v };
            format!("{:.1}", clean)
        }
        None => "null".to_string(),
    };
    if let Some(updated) = replace_number_token_in_object(obj, key, &val_str) {
        return updated;
    }
    let Some(close_pos) = obj.rfind('}') else {
        return obj.to_string();
    };
    let has_inner = !obj[1..close_pos].trim().is_empty();
    let mut out = String::with_capacity(obj.len() + key.len() + val_str.len() + 16);
    out.push_str(&obj[..close_pos]);
    if has_inner {
        out.push_str(", ");
    }
    out.push_str(&format!("\"{}\": {}", json_escape_string(key), val_str));
    out.push_str(&obj[close_pos..]);
    out
}

fn upsert_i32_field_in_object(obj: &str, key: &str, val: i32) -> Option<String> {
    if let Some(updated) = replace_i32_field_in_object(obj, key, val) {
        return Some(updated);
    }
    let close_pos = obj.rfind('}')?;
    let has_inner = !obj[1..close_pos].trim().is_empty();
    let mut out = String::with_capacity(obj.len() + key.len() + 20);
    out.push_str(&obj[..close_pos]);
    if has_inner {
        out.push_str(", ");
    }
    out.push_str(&format!("\"{}\": {}", json_escape_string(key), val));
    out.push_str(&obj[close_pos..]);
    Some(out)
}

fn replace_string_field_in_object(obj: &str, key: &str, val: &str) -> Option<String> {
    let trimmed = find_json_key_value_start(obj, key)?;
    let s_start = (trimmed.as_ptr() as usize) - (obj.as_ptr() as usize);
    let esc_val = format!("\"{}\"", json_escape_string(val));
    if trimmed.starts_with("null") {
        let mut out = String::with_capacity(obj.len() + esc_val.len());
        out.push_str(&obj[..s_start]);
        out.push_str(&esc_val);
        out.push_str(&obj[s_start + 4..]);
        return Some(out);
    }
    let after_q = trimmed.strip_prefix('"')?;
    let mut esc = false;
    let mut end_rel = None;
    for (i, ch) in after_q.char_indices() {
        if esc {
            esc = false;
        } else if ch == '\\' {
            esc = true;
        } else if ch == '"' {
            end_rel = Some(i + 1);
            break;
        }
    }
    let q_len = end_rel?;
    let s_end = s_start + 1 + q_len;
    let mut out = String::with_capacity(obj.len() + esc_val.len());
    out.push_str(&obj[..s_start]);
    out.push_str(&esc_val);
    out.push_str(&obj[s_end..]);
    Some(out)
}

fn upsert_string_field_in_object(obj: &str, key: &str, val: &str) -> Option<String> {
    if let Some(updated) = replace_string_field_in_object(obj, key, val) {
        return Some(updated);
    }
    let close_pos = obj.rfind('}')?;
    let has_inner = !obj[1..close_pos].trim().is_empty();
    let esc_val = format!("\"{}\"", json_escape_string(val));
    let mut out = String::with_capacity(obj.len() + key.len() + esc_val.len() + 16);
    out.push_str(&obj[..close_pos]);
    if has_inner {
        out.push_str(", ");
    }
    out.push_str(&format!("\"{}\": {}", json_escape_string(key), esc_val));
    out.push_str(&obj[close_pos..]);
    Some(out)
}

fn serialize_string_array(items: &[String]) -> String {
    let mut out = String::from("[");
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push('"');
        out.push_str(&json_escape_string(s));
        out.push('"');
    }
    out.push(']');
    out
}

fn upsert_string_array_field_in_object(obj: &str, key: &str, items: &[String]) -> Option<String> {
    let arr_json = serialize_string_array(items);
    if let Some(existing) = extract_json_array_block(obj, key) {
        let start = (existing.as_ptr() as usize) - (obj.as_ptr() as usize);
        let mut out = String::with_capacity(obj.len() + arr_json.len());
        out.push_str(&obj[..start]);
        out.push_str(&arr_json);
        out.push_str(&obj[start + existing.len()..]);
        return Some(out);
    }
    if let Some(trimmed) = find_json_key_value_start(obj, key) {
        if trimmed.starts_with("null") {
            let start = (trimmed.as_ptr() as usize) - (obj.as_ptr() as usize);
            let mut out = String::with_capacity(obj.len() + arr_json.len());
            out.push_str(&obj[..start]);
            out.push_str(&arr_json);
            out.push_str(&obj[start + 4..]);
            return Some(out);
        }
    }
    let close_pos = obj.rfind('}')?;
    let has_inner = !obj[1..close_pos].trim().is_empty();
    let mut out = String::with_capacity(obj.len() + key.len() + arr_json.len() + 16);
    out.push_str(&obj[..close_pos]);
    if has_inner {
        out.push_str(", ");
    }
    out.push_str(&format!("\"{}\": {}", json_escape_string(key), arr_json));
    out.push_str(&obj[close_pos..]);
    Some(out)
}

fn upsert_bool_field_in_object(obj: &str, key: &str, val: bool) -> Option<String> {
    if let Some(updated) = replace_bool_field_in_object(obj, key, val) {
        return Some(updated);
    }
    let close_pos = obj.rfind('}')?;
    let has_inner = obj[1..close_pos].trim().len() > 0;
    let mut out = String::with_capacity(obj.len() + key.len() + 16);
    out.push_str(&obj[..close_pos]);
    if has_inner {
        out.push_str(", ");
    }
    out.push_str(&format!(
        "\"{}\": {}",
        json_escape_string(key),
        if val { "true" } else { "false" }
    ));
    out.push_str(&obj[close_pos..]);
    Some(out)
}

/// Losslessly updates `StartCol`, `StartRow`, and `CustomPosition: true` for matching `zone_id` inside `config.json`.
pub fn update_zone_grid_in_config_json(
    json: &str,
    zone_id: &str,
    start_col: i32,
    start_row: i32,
) -> Option<String> {
    let arr_slice = extract_json_array_block(json, "Zones")?;
    let arr_offset = (arr_slice.as_ptr() as usize) - (json.as_ptr() as usize);
    let inner = &arr_slice[1..arr_slice.len() - 1];
    let inner_offset = arr_offset + 1;

    for obj in split_top_level_objects(arr_slice) {
        if find_json_string(obj, "Id").as_deref() == Some(zone_id) {
            let obj_offset = (obj.as_ptr() as usize) - (inner.as_ptr() as usize) + inner_offset;
            let mut updated = replace_i32_field_in_object(obj, "StartCol", start_col)?;
            updated = replace_i32_field_in_object(&updated, "StartRow", start_row)?;
            if let Some(with_custom) = upsert_bool_field_in_object(&updated, "CustomPosition", true) {
                updated = with_custom;
            }
            let mut out = String::with_capacity(json.len() + 24);
            out.push_str(&json[..obj_offset]);
            out.push_str(&updated);
            out.push_str(&json[obj_offset + obj.len()..]);
            return Some(out);
        }
    }
    None
}

pub fn save_zone_grid_to_config(
    path: Option<&Path>,
    zone_id: &str,
    start_col: i32,
    start_row: i32,
) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = update_zone_grid_in_config_json(&raw, zone_id, start_col, start_row) else {
        return false;
    };
    fs::write(target, updated).is_ok()
}

/// Losslessly adds a pinned path into `Launchpad.PinnedPaths` in `config.json`.
pub fn add_launchpad_pinned_path_in_config_json(json: &str, new_path: &str) -> Option<String> {
    let clean = new_path.trim();
    if clean.is_empty() {
        return None;
    }
    let escaped = format!("\"{}\"", json_escape_string(clean));
    if let Some(lp_obj) = extract_json_object_block(json, "Launchpad") {
        if let Some(arr) = extract_json_array_block(lp_obj, "PinnedPaths") {
            let existing = parse_json_string_array(arr);
            if existing.iter().any(|p| p.eq_ignore_ascii_case(clean)) {
                return Some(json.to_string());
            }
            let arr_offset = (arr.as_ptr() as usize) - (json.as_ptr() as usize);
            let close_pos = arr_offset + arr.len() - 1;
            let mut out = String::with_capacity(json.len() + escaped.len() + 8);
            out.push_str(&json[..close_pos]);
            if !existing.is_empty() {
                out.push_str(", ");
            }
            out.push_str(&escaped);
            out.push_str(&json[close_pos..]);
            return Some(out);
        }
        let lp_offset = (lp_obj.as_ptr() as usize) - (json.as_ptr() as usize);
        let close_pos = lp_offset + lp_obj.len() - 1;
        let has_inner = lp_obj[1..lp_obj.len() - 1].trim().len() > 0;
        let mut out = String::with_capacity(json.len() + escaped.len() + 32);
        out.push_str(&json[..close_pos]);
        if has_inner {
            out.push_str(", ");
        }
        out.push_str("\"PinnedPaths\": [");
        out.push_str(&escaped);
        out.push(']');
        out.push_str(&json[close_pos..]);
        return Some(out);
    }
    let trimmed_end = json.trim_end();
    let close_brace = trimmed_end.rfind('}')?;
    let mut out = String::with_capacity(json.len() + escaped.len() + 48);
    out.push_str(&json[..close_brace]);
    if json[..close_brace].trim_end().ends_with('{') {
        out.push_str("\n  \"Launchpad\": { \"PinnedPaths\": [");
    } else {
        out.push_str(",\n  \"Launchpad\": { \"PinnedPaths\": [");
    }
    out.push_str(&escaped);
    out.push_str("] }\n");
    out.push_str(&json[close_brace..]);
    Some(out)
}

pub fn save_launchpad_pinned_path(path: Option<&Path>, new_path: &str) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = add_launchpad_pinned_path_in_config_json(&raw, new_path) else {
        return false;
    };
    fs::write(target, updated).is_ok()
}

/// Losslessly updates `BookmarkDrawer.PinnedUrls` in `config.json` without touching unrelated keys.
pub fn update_bookmark_drawer_pinned_urls_in_config_json(
    json: &str,
    pinned_urls: &[String],
) -> Option<String> {
    let mut clean: Vec<String> = Vec::new();
    for raw in pinned_urls {
        let u = raw.trim();
        if !u.is_empty() && !clean.iter().any(|existing| existing.eq_ignore_ascii_case(u)) {
            clean.push(u.to_string());
        }
    }
    if let Some(bd_obj) = extract_json_object_block(json, "BookmarkDrawer") {
        let bd_offset = (bd_obj.as_ptr() as usize) - (json.as_ptr() as usize);
        let updated_obj = upsert_string_array_field_in_object(bd_obj, "PinnedUrls", &clean)?;
        let mut out = String::with_capacity(json.len() + updated_obj.len());
        out.push_str(&json[..bd_offset]);
        out.push_str(&updated_obj);
        out.push_str(&json[bd_offset + bd_obj.len()..]);
        return Some(out);
    }
    let arr_json = serialize_string_array(&clean);
    let block = format!("{{ \"PinnedUrls\": {} }}", arr_json);
    insert_top_level_raw_field(json, "BookmarkDrawer", &block)
}

/// Atomically persists `BookmarkDrawer.PinnedUrls` to `config.json` (creating minimal JSON if missing).
pub fn save_bookmark_drawer_pinned_urls_to_config(
    path: Option<&Path>,
    pinned_urls: &[String],
) -> Result<(), String> {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return Err("config path unavailable".to_string());
    };
    let raw = match fs::read_to_string(target) {
        Ok(s) if !s.trim().is_empty() => s,
        _ => "{}".to_string(),
    };
    let updated = update_bookmark_drawer_pinned_urls_in_config_json(&raw, pinned_urls)
        .ok_or_else(|| "failed to update BookmarkDrawer.PinnedUrls in config.json".to_string())?;
    write_config_atomic(target, &updated)
}

fn replace_bool_field_in_object(obj: &str, key: &str, val: bool) -> Option<String> {
    let trimmed = find_json_key_value_start(obj, key)?;
    let b_start = (trimmed.as_ptr() as usize) - (obj.as_ptr() as usize);
    let b_len = if trimmed.starts_with("true") {
        4
    } else if trimmed.starts_with("false") {
        5
    } else {
        return None;
    };
    let mut out = String::with_capacity(obj.len() + 4);
    out.push_str(&obj[..b_start]);
    out.push_str(if val { "true" } else { "false" });
    out.push_str(&obj[b_start + b_len..]);
    Some(out)
}

fn upsert_bool_field_in_section_json(
    json: &str,
    section: &str,
    key: &str,
    val: bool,
) -> Option<String> {
    let val_str = if val { "true" } else { "false" };
    if let Some(sec_obj) = extract_json_object_block(json, section) {
        let sec_offset = (sec_obj.as_ptr() as usize) - (json.as_ptr() as usize);
        if let Some(updated) = replace_bool_field_in_object(sec_obj, key, val) {
            let mut out = String::with_capacity(json.len() + 8);
            out.push_str(&json[..sec_offset]);
            out.push_str(&updated);
            out.push_str(&json[sec_offset + sec_obj.len()..]);
            return Some(out);
        }
        let close_pos = sec_offset + sec_obj.len() - 1;
        let has_inner = sec_obj[1..sec_obj.len() - 1].trim().len() > 0;
        let mut out = String::with_capacity(json.len() + key.len() + 16);
        out.push_str(&json[..close_pos]);
        if has_inner {
            out.push_str(", ");
        }
        out.push_str(&format!("\"{}\": {}", json_escape_string(key), val_str));
        out.push_str(&json[close_pos..]);
        return Some(out);
    }
    let trimmed_end = json.trim_end();
    let close_brace = trimmed_end.rfind('}')?;
    let mut out = String::with_capacity(json.len() + section.len() + key.len() + 32);
    out.push_str(&json[..close_brace]);
    if !json[..close_brace].trim_end().ends_with('{') {
        out.push(',');
    }
    out.push_str(&format!(
        "\n  \"{}\": {{ \"{}\": {} }}\n",
        json_escape_string(section),
        json_escape_string(key),
        val_str
    ));
    out.push_str(&json[close_brace..]);
    Some(out)
}

pub fn update_dynamic_island_flag_in_config_json(
    json: &str,
    key: &str,
    val: bool,
) -> Option<String> {
    upsert_bool_field_in_section_json(json, "DynamicIsland", key, val)
}

pub fn save_dynamic_island_flag(path: Option<&Path>, key: &str, val: bool) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = update_dynamic_island_flag_in_config_json(&raw, key, val) else {
        return false;
    };
    fs::write(target, updated).is_ok()
}

fn serialize_todo_items_array(items: &[TodoItemConfig]) -> String {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&format!(
            "{{\"Id\":\"{}\",\"Title\":\"{}\",\"TimeHint\":\"{}\",\"Done\":{}}}",
            json_escape_string(&item.id),
            json_escape_string(&item.title),
            json_escape_string(&item.time_hint),
            if item.done { "true" } else { "false" }
        ));
    }
    out.push(']');
    out
}

pub fn update_todo_items_in_config_json(json: &str, items: &[TodoItemConfig]) -> Option<String> {
    let arr_json = serialize_todo_items_array(items);
    let sec_name = if extract_json_object_block(json, "Widgets").is_some() {
        "Widgets"
    } else if extract_json_object_block(json, "DesktopWidgets").is_some() {
        "DesktopWidgets"
    } else {
        "Widgets"
    };
    if let Some(w_obj) = extract_json_object_block(json, sec_name) {
        if let Some(arr_block) = extract_json_array_block(w_obj, "TodoItems") {
            let arr_offset = (arr_block.as_ptr() as usize) - (json.as_ptr() as usize);
            let mut out = String::with_capacity(json.len() + arr_json.len());
            out.push_str(&json[..arr_offset]);
            out.push_str(&arr_json);
            out.push_str(&json[arr_offset + arr_block.len()..]);
            return Some(out);
        }
        let w_offset = (w_obj.as_ptr() as usize) - (json.as_ptr() as usize);
        let close_pos = w_offset + w_obj.len() - 1;
        let has_inner = w_obj[1..w_obj.len() - 1].trim().len() > 0;
        let mut out = String::with_capacity(json.len() + arr_json.len() + 24);
        out.push_str(&json[..close_pos]);
        if has_inner {
            out.push_str(", ");
        }
        out.push_str("\"TodoItems\": ");
        out.push_str(&arr_json);
        out.push_str(&json[close_pos..]);
        return Some(out);
    }
    let trimmed_end = json.trim_end();
    let close_brace = trimmed_end.rfind('}')?;
    let mut out = String::with_capacity(json.len() + arr_json.len() + 48);
    out.push_str(&json[..close_brace]);
    if !json[..close_brace].trim_end().ends_with('{') {
        out.push(',');
    }
    out.push_str(&format!("\n  \"Widgets\": {{ \"TodoItems\": {} }}\n", arr_json));
    out.push_str(&json[close_brace..]);
    Some(out)
}

pub fn save_todo_items_to_config(path: Option<&Path>, items: &[TodoItemConfig]) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = update_todo_items_in_config_json(&raw, items) else {
        return false;
    };
    fs::write(target, updated).is_ok()
}

fn upsert_string_field_in_section_json(
    json: &str,
    section: &str,
    key: &str,
    val: &str,
) -> Option<String> {
    let esc_val = format!("\"{}\"", json_escape_string(val));
    if let Some(sec_obj) = extract_json_object_block(json, section) {
        let sec_offset = (sec_obj.as_ptr() as usize) - (json.as_ptr() as usize);
        let updated = upsert_string_field_in_object(sec_obj, key, val)?;
        let mut out = String::with_capacity(json.len() + key.len() + esc_val.len() + 16);
        out.push_str(&json[..sec_offset]);
        out.push_str(&updated);
        out.push_str(&json[sec_offset + sec_obj.len()..]);
        return Some(out);
    }
    let trimmed_end = json.trim_end();
    let close_brace = trimmed_end.rfind('}')?;
    let mut out = String::with_capacity(json.len() + section.len() + key.len() + esc_val.len() + 32);
    out.push_str(&json[..close_brace]);
    if !json[..close_brace].trim_end().ends_with('{') {
        out.push(',');
    }
    out.push_str(&format!(
        "\n  \"{}\": {{ \"{}\": {} }}\n",
        json_escape_string(section),
        json_escape_string(key),
        esc_val
    ));
    out.push_str(&json[close_brace..]);
    Some(out)
}

fn upsert_f64_field_in_section_json(
    json: &str,
    section: &str,
    key: &str,
    val: f64,
) -> Option<String> {
    let val_str = format!("{:.0}", val.round());
    if let Some(sec_obj) = extract_json_object_block(json, section) {
        let sec_offset = (sec_obj.as_ptr() as usize) - (json.as_ptr() as usize);
        if let Some(trimmed) = find_json_key_value_start(sec_obj, key) {
            let num_len = trimmed
                .find(|c: char| !c.is_ascii_digit() && c != '-' && c != '.' && c != 'e' && c != 'E' && c != '+')
                .unwrap_or(trimmed.len());
            if num_len > 0 {
                let n_start = sec_offset + ((trimmed.as_ptr() as usize) - (sec_obj.as_ptr() as usize));
                let mut out = String::with_capacity(json.len() + 12);
                out.push_str(&json[..n_start]);
                out.push_str(&val_str);
                out.push_str(&json[n_start + num_len..]);
                return Some(out);
            }
        }
        let close_pos = sec_offset + sec_obj.len() - 1;
        let has_inner = sec_obj[1..sec_obj.len() - 1].trim().len() > 0;
        let mut out = String::with_capacity(json.len() + key.len() + 16);
        out.push_str(&json[..close_pos]);
        if has_inner {
            out.push_str(", ");
        }
        out.push_str(&format!("\"{}\": {}", json_escape_string(key), val_str));
        out.push_str(&json[close_pos..]);
        return Some(out);
    }
    let trimmed_end = json.trim_end();
    let close_brace = trimmed_end.rfind('}')?;
    let mut out = String::with_capacity(json.len() + section.len() + key.len() + 32);
    out.push_str(&json[..close_brace]);
    if !json[..close_brace].trim_end().ends_with('{') {
        out.push(',');
    }
    out.push_str(&format!(
        "\n  \"{}\": {{ \"{}\": {} }}\n",
        json_escape_string(section),
        json_escape_string(key),
        val_str
    ));
    out.push_str(&json[close_brace..]);
    Some(out)
}

#[allow(clippy::too_many_arguments)]
pub fn update_organizer_state_in_config_json(
    json: &str,
    enabled: Option<bool>,
    expanded: Option<bool>,
    active_tab: Option<&str>,
    active_zone_id: Option<&str>,
    pos_x: Option<f64>,
    pos_y: Option<f64>,
    expanded_w: Option<f64>,
    expanded_h: Option<f64>,
) -> Option<String> {
    let section = if extract_json_object_block(json, "Organizer").is_some() {
        "Organizer"
    } else if extract_json_object_block(json, "DesktopOrganizer").is_some() {
        "DesktopOrganizer"
    } else {
        "Organizer"
    };
    let mut cur = json.to_string();
    if let Some(v) = enabled {
        cur = upsert_bool_field_in_section_json(&cur, section, "Enabled", v)?;
    }
    if let Some(v) = expanded {
        cur = upsert_bool_field_in_section_json(&cur, section, "Expanded", v)?;
    }
    if let Some(v) = active_tab {
        cur = upsert_string_field_in_section_json(&cur, section, "ActiveTab", v)?;
    }
    if let Some(v) = active_zone_id {
        cur = upsert_string_field_in_section_json(&cur, section, "ActiveZoneId", v)?;
    }
    if let Some(v) = pos_x {
        cur = upsert_f64_field_in_section_json(&cur, section, "PosX", v)?;
    }
    if let Some(v) = pos_y {
        cur = upsert_f64_field_in_section_json(&cur, section, "PosY", v)?;
    }
    if let Some(v) = expanded_w {
        cur = upsert_f64_field_in_section_json(&cur, section, "ExpandedWidth", v)?;
    }
    if let Some(v) = expanded_h {
        cur = upsert_f64_field_in_section_json(&cur, section, "ExpandedHeight", v)?;
    }
    Some(cur)
}

#[allow(clippy::too_many_arguments)]
pub fn save_organizer_state(
    path: Option<&Path>,
    enabled: Option<bool>,
    expanded: Option<bool>,
    active_tab: Option<&str>,
    active_zone_id: Option<&str>,
    pos_x: Option<f64>,
    pos_y: Option<f64>,
    expanded_w: Option<f64>,
    expanded_h: Option<f64>,
) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = update_organizer_state_in_config_json(
        &raw,
        enabled,
        expanded,
        active_tab,
        active_zone_id,
        pos_x,
        pos_y,
        expanded_w,
        expanded_h,
    ) else {
        return false;
    };
    fs::write(target, updated).is_ok()
}

pub fn update_widget_position_in_config_json(
    json: &str,
    x_key: &str,
    y_key: &str,
    x_val: f64,
    y_val: f64,
) -> Option<String> {
    let section = if extract_json_object_block(json, "Widgets").is_some() {
        "Widgets"
    } else if extract_json_object_block(json, "DesktopWidgets").is_some() {
        "DesktopWidgets"
    } else {
        "Widgets"
    };
    let s1 = upsert_f64_field_in_section_json(json, section, x_key, x_val)?;
    upsert_f64_field_in_section_json(&s1, section, y_key, y_val)
}

pub fn save_widget_position(
    path: Option<&Path>,
    x_key: &str,
    y_key: &str,
    x_val: f64,
    y_val: f64,
) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = update_widget_position_in_config_json(&raw, x_key, y_key, x_val, y_val)
    else {
        return false;
    };
    fs::write(target, updated).is_ok()
}

pub fn update_widget_bool_in_config_json(json: &str, key: &str, val: bool) -> Option<String> {
    let section = if extract_json_object_block(json, "Widgets").is_some() {
        "Widgets"
    } else if extract_json_object_block(json, "DesktopWidgets").is_some() {
        "DesktopWidgets"
    } else {
        "Widgets"
    };
    upsert_bool_field_in_section_json(json, section, key, val)
}

pub fn save_widget_bool(path: Option<&Path>, key: &str, val: bool) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = update_widget_bool_in_config_json(&raw, key, val) else {
        return false;
    };
    fs::write(target, updated).is_ok()
}

pub fn update_widget_string_in_config_json(json: &str, key: &str, val: &str) -> Option<String> {
    let section = if extract_json_object_block(json, "Widgets").is_some() {
        "Widgets"
    } else if extract_json_object_block(json, "DesktopWidgets").is_some() {
        "DesktopWidgets"
    } else {
        "Widgets"
    };
    upsert_string_field_in_section_json(json, section, key, val)
}

pub fn save_widget_string(path: Option<&Path>, key: &str, val: &str) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = update_widget_string_in_config_json(&raw, key, val) else {
        return false;
    };
    fs::write(target, updated).is_ok()
}

/// Upserts a section integer field (creating the section if absent). Used for OS-state backups.
#[allow(dead_code)]
pub fn upsert_i32_field_in_section_json(
    json: &str,
    section: &str,
    key: &str,
    val: i32,
) -> Option<String> {
    let val_str = val.to_string();
    if let Some(sec_obj) = extract_json_object_block(json, section) {
        let sec_offset = (sec_obj.as_ptr() as usize) - (json.as_ptr() as usize);
        if let Some(updated) = replace_i32_field_in_object(sec_obj, key, val) {
            let mut out = String::with_capacity(json.len() + 16);
            out.push_str(&json[..sec_offset]);
            out.push_str(&updated);
            out.push_str(&json[sec_offset + sec_obj.len()..]);
            return Some(out);
        }
        let close_pos = sec_offset + sec_obj.len() - 1;
        let has_inner = sec_obj[1..sec_obj.len() - 1].trim().len() > 0;
        let mut out = String::with_capacity(json.len() + key.len() + val_str.len() + 16);
        out.push_str(&json[..close_pos]);
        if has_inner {
            out.push_str(", ");
        }
        out.push_str(&format!("\"{}\": {}", json_escape_string(key), val_str));
        out.push_str(&json[close_pos..]);
        return Some(out);
    }
    let trimmed_end = json.trim_end();
    let close_brace = trimmed_end.rfind('}')?;
    let mut out = String::with_capacity(json.len() + section.len() + key.len() + 32);
    out.push_str(&json[..close_brace]);
    if !json[..close_brace].trim_end().ends_with('{') {
        out.push(',');
    }
    out.push_str(&format!(
        "\n  \"{}\": {{ \"{}\": {} }}\n",
        json_escape_string(section),
        json_escape_string(key),
        val_str
    ));
    out.push_str(&json[close_brace..]);
    Some(out)
}

/// Persists `TopSystemBar.OriginalIconStates` (`{GUID: -1 | 0 | 1}`) into `config.json`.
pub fn save_topbar_original_icon_states(
    path: Option<&Path>,
    states: &[(String, i32)],
) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let mut map_json = String::from("{");
    for (i, (k, v)) in states.iter().enumerate() {
        if i > 0 {
            map_json.push_str(", ");
        }
        map_json.push_str(&format!("\"{}\": {}", json_escape_string(k), v));
    }
    map_json.push('}');

    let updated = if let Some(top_obj) = extract_json_object_block(&raw, "TopSystemBar") {
        let top_offset = (top_obj.as_ptr() as usize) - (raw.as_ptr() as usize);
        if let Some(existing_map) = extract_json_object_block(top_obj, "OriginalIconStates") {
            let map_offset = (existing_map.as_ptr() as usize) - (raw.as_ptr() as usize);
            let mut out = String::with_capacity(raw.len() + map_json.len());
            out.push_str(&raw[..map_offset]);
            out.push_str(&map_json);
            out.push_str(&raw[map_offset + existing_map.len()..]);
            out
        } else {
            let close_pos = top_offset + top_obj.len() - 1;
            let has_inner = top_obj[1..top_obj.len() - 1].trim().len() > 0;
            let mut out = String::with_capacity(raw.len() + map_json.len() + 32);
            out.push_str(&raw[..close_pos]);
            if has_inner {
                out.push_str(", ");
            }
            out.push_str(&format!("\"OriginalIconStates\": {}", map_json));
            out.push_str(&raw[close_pos..]);
            out
        }
    } else {
        let Some(close_brace) = raw.trim_end().rfind('}') else {
            return false;
        };
        let mut out = String::with_capacity(raw.len() + map_json.len() + 64);
        out.push_str(&raw[..close_brace]);
        if !raw[..close_brace].trim_end().ends_with('{') {
            out.push(',');
        }
        out.push_str(&format!(
            "\n  \"TopSystemBar\": {{ \"OriginalIconStates\": {} }}\n",
            map_json
        ));
        out.push_str(&raw[close_brace..]);
        out
    };
    fs::write(target, updated).is_ok()
}

/// Reads persisted `TopSystemBar.OriginalIconStates` from `config.json` if non-empty.
pub fn load_topbar_original_icon_states(path: Option<&Path>) -> HashMap<String, i32> {
    let mut out = HashMap::new();
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return out;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return out;
    };
    let Some(top_obj) = extract_json_object_block(&raw, "TopSystemBar") else {
        return out;
    };
    let Some(map_obj) = extract_json_object_block(top_obj, "OriginalIconStates") else {
        return out;
    };
    let mut cursor = map_obj;
    while let Some(q1) = cursor.find('"') {
        let after_q1 = &cursor[q1 + 1..];
        let Some(q2) = after_q1.find('"') else { break };
        let key = after_q1[..q2].to_string();
        let rest = after_q1[q2 + 1..].trim_start();
        if let Some(after_col) = rest.strip_prefix(':') {
            let trimmed = after_col.trim_start();
            let num_len = trimmed
                .find(|c: char| !c.is_ascii_digit() && c != '-')
                .unwrap_or(trimmed.len());
            if let Ok(val) = trimmed[..num_len].parse::<i32>() {
                if !key.is_empty() {
                    out.insert(key, val);
                }
            }
        }
        cursor = &after_q1[q2 + 1..];
    }
    out
}

pub fn save_taskbar_original_i32(path: Option<&Path>, key: &str, val: i32) {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return;
    };
    if let Some(updated) = upsert_i32_field_in_section_json(&raw, "TaskbarBeauty", key, val) {
        let _ = fs::write(target, updated);
    }
}

/// Losslessly replaces `DockBar.Items` in `config.json` (used by Dock right-click unpin/reorder
/// and drag-and-drop pinning).
pub fn update_dock_items_in_config_json(json: &str, items: &[DockItemConfig]) -> Option<String> {
    let mut arr = String::from("[");
    for (idx, it) in items.iter().enumerate() {
        if idx > 0 {
            arr.push_str(", ");
        }
        arr.push_str("{\"Id\":\"");
        arr.push_str(&json_escape_string(&it.id));
        arr.push_str("\",\"Label\":\"");
        arr.push_str(&json_escape_string(&it.label));
        arr.push_str("\",\"Kind\":\"");
        arr.push_str(&json_escape_string(&it.kind));
        arr.push_str("\",\"Target\":\"");
        arr.push_str(&json_escape_string(&it.target));
        arr.push_str("\",\"Arguments\":\"");
        arr.push_str(&json_escape_string(&it.arguments));
        arr.push_str("\"}");
    }
    arr.push(']');

    if let Some(dock_obj) = extract_json_object_block(json, "Dock")
        .or_else(|| extract_json_object_block(json, "DockBar"))
    {
        let dock_off = (dock_obj.as_ptr() as usize) - (json.as_ptr() as usize);
        if let Some(old_arr) = extract_json_array_block(dock_obj, "Items") {
            let old_off = (old_arr.as_ptr() as usize) - (json.as_ptr() as usize);
            let mut out = String::with_capacity(json.len() + arr.len());
            out.push_str(&json[..old_off]);
            out.push_str(&arr);
            out.push_str(&json[old_off + old_arr.len()..]);
            return Some(out);
        }
        let close_pos = dock_off + dock_obj.len() - 1;
        let has_inner = !dock_obj[1..dock_obj.len() - 1].trim().is_empty();
        let mut out = String::with_capacity(json.len() + arr.len() + 24);
        out.push_str(&json[..close_pos]);
        if has_inner {
            out.push_str(", ");
        }
        out.push_str("\"Items\": ");
        out.push_str(&arr);
        out.push_str(&json[close_pos..]);
        return Some(out);
    }

    let trimmed_end = json.trim_end();
    let close_brace = trimmed_end.rfind('}')?;
    let mut out = String::with_capacity(json.len() + arr.len() + 48);
    out.push_str(&json[..close_brace]);
    if json[..close_brace].trim_end().ends_with('{') {
        out.push_str("\n  \"Dock\": { \"Items\": ");
    } else {
        out.push_str(",\n  \"Dock\": { \"Items\": ");
    }
    out.push_str(&arr);
    out.push_str(" }\n");
    out.push_str(&json[close_brace..]);
    Some(out)
}

pub fn save_dock_items_to_config(path: Option<&Path>, items: &[DockItemConfig]) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = update_dock_items_in_config_json(&raw, items) else {
        return false;
    };
    fs::write(target, updated).is_ok()
}

pub fn save_dock_icon_size(path: Option<&Path>, icon_size: i32) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let section = if extract_json_object_block(&raw, "Dock").is_some() {
        "Dock"
    } else if extract_json_object_block(&raw, "DockBar").is_some() {
        "DockBar"
    } else {
        "Dock"
    };
    let Some(updated) = upsert_i32_field_in_section_json(&raw, section, "IconSize", icon_size) else {
        return false;
    };
    fs::write(target, updated).is_ok()
}

/// Losslessly updates or inserts top-level `"GlassBackdropQuality"` in `config.json`.
pub fn update_glass_backdrop_quality_in_config_json(json: &str, quality: &str) -> Option<String> {
    let norm = normalize_glass_backdrop_quality(quality);
    let esc_val = format!("\"{}\"", norm);
    if let Some(trimmed) = find_json_key_value_start(json, "GlassBackdropQuality") {
        if let Some(after_q) = trimmed.strip_prefix('"') {
            let mut esc = false;
            let mut end_rel = None;
            for (i, ch) in after_q.char_indices() {
                if esc {
                    esc = false;
                } else if ch == '\\' {
                    esc = true;
                } else if ch == '"' {
                    end_rel = Some(i + 1);
                    break;
                }
            }
            if let Some(q_len) = end_rel {
                let s_start = (trimmed.as_ptr() as usize) - (json.as_ptr() as usize);
                let s_end = s_start + 1 + q_len;
                let mut out = String::with_capacity(json.len() + esc_val.len());
                out.push_str(&json[..s_start]);
                out.push_str(&esc_val);
                out.push_str(&json[s_end..]);
                return Some(out);
            }
        }
    }
    let trimmed_end = json.trim_end();
    let close_brace = trimmed_end.rfind('}')?;
    let before = json[..close_brace].trim_end();
    let mut out = String::with_capacity(json.len() + 48);
    out.push_str(before);
    if before.ends_with('{') {
        out.push_str("\n  \"GlassBackdropQuality\": ");
    } else {
        out.push_str(",\n  \"GlassBackdropQuality\": ");
    }
    out.push_str(&esc_val);
    out.push('\n');
    out.push_str(&json[close_brace..]);
    Some(out)
}

#[allow(dead_code)]
pub fn save_glass_backdrop_quality(path: Option<&Path>, quality: &str) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = update_glass_backdrop_quality_in_config_json(&raw, quality) else {
        return false;
    };
    write_config_atomic(target, &updated).is_ok()
}

fn normalize_writer_zone_wing(wing: &str) -> &'static str {
    if wing.trim().eq_ignore_ascii_case("free") {
        "free"
    } else {
        normalize_bento_wing(wing)
    }
}

fn normalize_writer_tile_wing(wing: &str) -> &'static str {
    if wing.trim().eq_ignore_ascii_case("free") {
        "free"
    } else {
        normalize_bento_tile_wing(wing)
    }
}

/// Losslessly updates Bento grid spec fields (`BentoWing`, `BentoCol`, `BentoRow`, `BentoCols`,
/// `BentoRows`, `BentoViewMode`) and sets `CustomPosition: true` on matching `zone_id` inside `Zones`.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn update_zone_bento_spec_in_config_json(
    json: &str,
    zone_id: &str,
    wing: &str,
    col: i32,
    row: i32,
    cols: i32,
    rows: i32,
    view_mode: &str,
) -> Option<String> {
    let arr_slice = extract_json_array_block(json, "Zones")?;
    let arr_offset = (arr_slice.as_ptr() as usize) - (json.as_ptr() as usize);
    let inner = &arr_slice[1..arr_slice.len() - 1];
    let inner_offset = arr_offset + 1;

    let norm_wing = normalize_writer_zone_wing(wing);
    let norm_col = col.clamp(-1, 47);
    let norm_row = row.clamp(-1, 15);
    let norm_cols = cols.clamp(0, 24);
    let norm_rows = rows.clamp(0, 16);
    let norm_view = normalize_bento_view_mode(view_mode);

    for obj in split_top_level_objects(arr_slice) {
        if find_json_string(obj, "Id")
            .map(|id| id.eq_ignore_ascii_case(zone_id))
            .unwrap_or(false)
        {
            let obj_offset = (obj.as_ptr() as usize) - (inner.as_ptr() as usize) + inner_offset;
            let mut updated = upsert_string_field_in_object(obj, "BentoWing", norm_wing)?;
            updated = upsert_i32_field_in_object(&updated, "BentoCol", norm_col)?;
            updated = upsert_i32_field_in_object(&updated, "BentoRow", norm_row)?;
            updated = upsert_i32_field_in_object(&updated, "BentoCols", norm_cols)?;
            updated = upsert_i32_field_in_object(&updated, "BentoRows", norm_rows)?;
            updated = upsert_string_field_in_object(&updated, "BentoViewMode", norm_view)?;
            updated = upsert_bool_field_in_object(&updated, "CustomPosition", true)?;

            let mut out = String::with_capacity(json.len() + 128);
            out.push_str(&json[..obj_offset]);
            out.push_str(&updated);
            out.push_str(&json[obj_offset + obj.len()..]);
            return Some(out);
        }
    }
    None
}

#[allow(dead_code, clippy::too_many_arguments)]
pub fn save_zone_bento_spec_to_config(
    path: Option<&Path>,
    zone_id: &str,
    wing: &str,
    col: i32,
    row: i32,
    cols: i32,
    rows: i32,
    view_mode: &str,
) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = update_zone_bento_spec_in_config_json(
        &raw, zone_id, wing, col, row, cols, rows, view_mode,
    ) else {
        return false;
    };
    write_config_atomic(target, &updated).is_ok()
}

fn serialize_pinned_single_tiles_array(tiles: &[PinnedSingleTileConfig]) -> String {
    let mut out = String::from("[");
    for (idx, t) in tiles.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        let norm_icon_size = if t.icon_size <= 0 {
            0
        } else {
            t.icon_size.clamp(22, 52)
        };
        out.push_str(&format!(
            "{{\"Id\":\"{}\",\"Path\":\"{}\",\"Wing\":\"{}\",\"Col\":{},\"Row\":{},\"CustomLabel\":\"{}\",\"CustomIconPath\":\"{}\",\"Accent\":\"{}\",\"IconSize\":{}",
            json_escape_string(&t.id),
            json_escape_string(&t.path),
            json_escape_string(normalize_writer_tile_wing(&t.wing)),
            t.col.clamp(0, 47),
            t.row.clamp(0, 15),
            json_escape_string(&t.custom_label),
            json_escape_string(&t.custom_icon_path),
            json_escape_string(&t.accent),
            norm_icon_size
        ));
        if let Some(fx) = t.free_x.filter(|v| v.is_finite()) {
            let clean = if fx.abs() < 1e-9 { 0.0 } else { fx };
            out.push_str(&format!(",\"FreeX\":{:.1}", clean));
        }
        if let Some(fy) = t.free_y.filter(|v| v.is_finite()) {
            let clean = if fy.abs() < 1e-9 { 0.0 } else { fy };
            out.push_str(&format!(",\"FreeY\":{:.1}", clean));
        }
        out.push('}');
    }
    out.push(']');
    out
}

/// Losslessly replaces or inserts top-level `"PinnedSingleTiles"` in `config.json`.
#[allow(dead_code)]
pub fn update_pinned_single_tiles_in_config_json(
    json: &str,
    tiles: &[PinnedSingleTileConfig],
) -> Option<String> {
    let arr_json = serialize_pinned_single_tiles_array(tiles);
    if let Some(arr_block) = extract_json_array_block(json, "PinnedSingleTiles") {
        let arr_offset = (arr_block.as_ptr() as usize) - (json.as_ptr() as usize);
        let mut out = String::with_capacity(json.len() + arr_json.len());
        out.push_str(&json[..arr_offset]);
        out.push_str(&arr_json);
        out.push_str(&json[arr_offset + arr_block.len()..]);
        return Some(out);
    }
    if let Some(trimmed) = find_json_key_value_start(json, "PinnedSingleTiles") {
        if trimmed.starts_with("null") {
            let start = (trimmed.as_ptr() as usize) - (json.as_ptr() as usize);
            let mut out = String::with_capacity(json.len() + arr_json.len());
            out.push_str(&json[..start]);
            out.push_str(&arr_json);
            out.push_str(&json[start + 4..]);
            return Some(out);
        }
    }
    let trimmed_end = json.trim_end();
    let close_brace = trimmed_end.rfind('}')?;
    let before = json[..close_brace].trim_end();
    let mut out = String::with_capacity(json.len() + arr_json.len() + 48);
    out.push_str(before);
    if before.ends_with('{') {
        out.push_str("\n  \"PinnedSingleTiles\": ");
    } else {
        out.push_str(",\n  \"PinnedSingleTiles\": ");
    }
    out.push_str(&arr_json);
    out.push('\n');
    out.push_str(&json[close_brace..]);
    Some(out)
}

#[allow(dead_code)]
pub fn save_pinned_single_tiles_to_config(
    path: Option<&Path>,
    tiles: &[PinnedSingleTileConfig],
) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = update_pinned_single_tiles_in_config_json(&raw, tiles) else {
        return false;
    };
    write_config_atomic(target, &updated).is_ok()
}

/// Losslessly inserts, updates, or removes an entry in top-level `"ManualZoneOverrides"`.
#[allow(dead_code)]
pub fn update_manual_zone_override_in_config_json(
    json: &str,
    item_path: &str,
    target_zone_id: Option<&str>,
) -> Option<String> {
    let clean_path = item_path.trim().replace('/', "\\");
    let needle = normalize_desktop_item_path(&clean_path);
    if needle.is_empty() {
        return None;
    }
    let clean_target = target_zone_id.map(str::trim).filter(|s| !s.is_empty());

    let mut entries: Vec<(String, String)> = Vec::new();
    let existing_block = extract_json_object_block(json, "ManualZoneOverrides");
    if let Some(ov_obj) = existing_block {
        let trimmed = ov_obj.trim();
        if let Some(inner) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            let mut cursor = inner;
            while let Some(q1) = cursor.find('"') {
                let Some((raw_key, after_key)) = parse_json_string_literal(&cursor[q1..]) else {
                    break;
                };
                let rest = after_key.trim_start();
                if let Some(after_col) = rest.strip_prefix(':') {
                    let val_s = after_col.trim_start();
                    if let Some((raw_val, after_val)) = parse_json_string_literal(val_s) {
                        if normalize_desktop_item_path(&raw_key) != needle {
                            entries.push((raw_key, raw_val));
                        }
                        cursor = after_val;
                        continue;
                    }
                }
                cursor = after_key;
            }
        }
    } else if clean_target.is_none() {
        return Some(json.to_string());
    }

    if let Some(zid) = clean_target {
        entries.push((clean_path, zid.to_string()));
    }

    let mut map_json = String::from("{");
    for (idx, (k, v)) in entries.iter().enumerate() {
        if idx > 0 {
            map_json.push_str(", ");
        }
        map_json.push_str(&format!(
            "\"{}\": \"{}\"",
            json_escape_string(k),
            json_escape_string(v)
        ));
    }
    map_json.push('}');

    if let Some(ov_obj) = existing_block {
        let off = (ov_obj.as_ptr() as usize) - (json.as_ptr() as usize);
        let mut out = String::with_capacity(json.len() + map_json.len());
        out.push_str(&json[..off]);
        out.push_str(&map_json);
        out.push_str(&json[off + ov_obj.len()..]);
        return Some(out);
    }
    if let Some(trimmed) = find_json_key_value_start(json, "ManualZoneOverrides") {
        if trimmed.starts_with("null") {
            let start = (trimmed.as_ptr() as usize) - (json.as_ptr() as usize);
            let mut out = String::with_capacity(json.len() + map_json.len());
            out.push_str(&json[..start]);
            out.push_str(&map_json);
            out.push_str(&json[start + 4..]);
            return Some(out);
        }
    }
    let trimmed_end = json.trim_end();
    let close_brace = trimmed_end.rfind('}')?;
    let before = json[..close_brace].trim_end();
    let mut out = String::with_capacity(json.len() + map_json.len() + 48);
    out.push_str(before);
    if before.ends_with('{') {
        out.push_str("\n  \"ManualZoneOverrides\": ");
    } else {
        out.push_str(",\n  \"ManualZoneOverrides\": ");
    }
    out.push_str(&map_json);
    out.push('\n');
    out.push_str(&json[close_brace..]);
    Some(out)
}

#[allow(dead_code)]
pub fn save_manual_zone_override_to_config(
    path: Option<&Path>,
    item_path: &str,
    target_zone_id: Option<&str>,
) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = update_manual_zone_override_in_config_json(&raw, item_path, target_zone_id)
    else {
        return false;
    };
    write_config_atomic(target, &updated).is_ok()
}

fn serialize_zone_config(zone: &ZoneConfig) -> String {
    let accent = if zone.accent_hex.trim().is_empty() {
        "#38BDF8"
    } else {
        zone.accent_hex.trim()
    };
    let norm_bento_icon_size = if zone.bento_icon_size <= 0 {
        0
    } else {
        zone.bento_icon_size.clamp(22, 52)
    };
    let mut out = format!(
        "{{\"Id\":\"{}\",\"Name\":\"{}\",\"Accent\":\"{}\",\"StartCol\":{},\"StartRow\":{},\"Cols\":{},\"Rows\":{},\"AutoSize\":{},\"CustomPosition\":{},\"Keywords\":{},\"Extensions\":{},\"BentoWing\":\"{}\",\"BentoCol\":{},\"BentoRow\":{},\"BentoCols\":{},\"BentoRows\":{},\"BentoViewMode\":\"{}\",\"BentoGroupKind\":\"{}\",\"BentoIconSize\":{},\"BentoHeaderMode\":\"{}\"",
        json_escape_string(&zone.id),
        json_escape_string(&zone.name),
        json_escape_string(accent),
        zone.start_col,
        zone.start_row,
        zone.cols.max(1),
        zone.rows.max(1),
        if zone.auto_size { "true" } else { "false" },
        if zone.custom_position { "true" } else { "false" },
        serialize_string_array(&zone.keywords),
        serialize_string_array(&zone.extensions),
        json_escape_string(normalize_writer_zone_wing(&zone.bento_wing)),
        zone.bento_col.clamp(-1, 47),
        zone.bento_row.clamp(-1, 15),
        zone.bento_cols.clamp(0, 24),
        zone.bento_rows.clamp(0, 16),
        json_escape_string(normalize_bento_view_mode(&zone.bento_view_mode)),
        json_escape_string(normalize_bento_group_kind(&zone.bento_group_kind)),
        norm_bento_icon_size,
        json_escape_string(normalize_bento_header_mode(&zone.bento_header_mode)),
    );
    if let Some(fx) = zone.free_x.filter(|v| v.is_finite()) {
        let clean = if fx.abs() < 1e-9 { 0.0 } else { fx };
        out.push_str(&format!(",\"FreeX\":{:.1}", clean));
    }
    if let Some(fy) = zone.free_y.filter(|v| v.is_finite()) {
        let clean = if fy.abs() < 1e-9 { 0.0 } else { fy };
        out.push_str(&format!(",\"FreeY\":{:.1}", clean));
    }
    if let Some(fw) = zone.free_w.filter(|v| v.is_finite() && *v > 1.0) {
        out.push_str(&format!(",\"FreeW\":{:.1}", fw));
    }
    if let Some(fh) = zone.free_h.filter(|v| v.is_finite() && *v > 1.0) {
        out.push_str(&format!(",\"FreeH\":{:.1}", fh));
    }
    out.push('}');
    out
}

/// Losslessly inserts or updates a zone entry inside top-level `"Zones"` (preserving all
/// unknown top-level and per-zone fields).
#[allow(dead_code)]
pub fn upsert_zone_in_config_json(json: &str, zone: &ZoneConfig) -> Option<String> {
    if zone.id.trim().is_empty() {
        return None;
    }
    if let Some(arr_slice) = extract_json_array_block(json, "Zones") {
        let arr_offset = (arr_slice.as_ptr() as usize) - (json.as_ptr() as usize);
        let inner = &arr_slice[1..arr_slice.len() - 1];
        let inner_offset = arr_offset + 1;
        let objects = split_top_level_objects(arr_slice);

        for obj in &objects {
            if find_json_string(obj, "Id")
                .map(|id| id.eq_ignore_ascii_case(&zone.id))
                .unwrap_or(false)
            {
                let obj_offset =
                    (obj.as_ptr() as usize) - (inner.as_ptr() as usize) + inner_offset;
                let accent = if zone.accent_hex.trim().is_empty() {
                    "#38BDF8"
                } else {
                    zone.accent_hex.trim()
                };
                let mut updated = upsert_string_field_in_object(obj, "Name", &zone.name)?;
                updated = upsert_string_field_in_object(&updated, "Accent", accent)?;
                updated = upsert_i32_field_in_object(&updated, "StartCol", zone.start_col)?;
                updated = upsert_i32_field_in_object(&updated, "StartRow", zone.start_row)?;
                updated = upsert_i32_field_in_object(&updated, "Cols", zone.cols.max(1))?;
                updated = upsert_i32_field_in_object(&updated, "Rows", zone.rows.max(1))?;
                updated = upsert_bool_field_in_object(&updated, "AutoSize", zone.auto_size)?;
                updated =
                    upsert_bool_field_in_object(&updated, "CustomPosition", zone.custom_position)?;
                updated = upsert_string_array_field_in_object(&updated, "Keywords", &zone.keywords)?;
                updated =
                    upsert_string_array_field_in_object(&updated, "Extensions", &zone.extensions)?;
                updated = upsert_string_field_in_object(
                    &updated,
                    "BentoWing",
                    normalize_writer_zone_wing(&zone.bento_wing),
                )?;
                updated = upsert_i32_field_in_object(
                    &updated,
                    "BentoCol",
                    zone.bento_col.clamp(-1, 47),
                )?;
                updated = upsert_i32_field_in_object(
                    &updated,
                    "BentoRow",
                    zone.bento_row.clamp(-1, 15),
                )?;
                updated = upsert_i32_field_in_object(
                    &updated,
                    "BentoCols",
                    zone.bento_cols.clamp(0, 24),
                )?;
                updated = upsert_i32_field_in_object(
                    &updated,
                    "BentoRows",
                    zone.bento_rows.clamp(0, 16),
                )?;
                updated = upsert_string_field_in_object(
                    &updated,
                    "BentoViewMode",
                    normalize_bento_view_mode(&zone.bento_view_mode),
                )?;
                updated = upsert_string_field_in_object(
                    &updated,
                    "BentoGroupKind",
                    normalize_bento_group_kind(&zone.bento_group_kind),
                )?;
                let norm_bento_icon_size = if zone.bento_icon_size <= 0 {
                    0
                } else {
                    zone.bento_icon_size.clamp(22, 52)
                };
                if norm_bento_icon_size > 0 || find_json_i32(obj, "BentoIconSize").is_some() {
                    updated = upsert_i32_field_in_object(
                        &updated,
                        "BentoIconSize",
                        norm_bento_icon_size,
                    )?;
                }
                let norm_header_mode = normalize_bento_header_mode(&zone.bento_header_mode);
                if norm_header_mode != "inherit"
                    || find_json_string(obj, "BentoHeaderMode").is_some()
                {
                    updated = upsert_string_field_in_object(
                        &updated,
                        "BentoHeaderMode",
                        norm_header_mode,
                    )?;
                }
                if zone.free_x.is_some() || find_json_key_value_start(obj, "FreeX").is_some() {
                    updated = upsert_optional_f64_field_in_object(&updated, "FreeX", zone.free_x);
                }
                if zone.free_y.is_some() || find_json_key_value_start(obj, "FreeY").is_some() {
                    updated = upsert_optional_f64_field_in_object(&updated, "FreeY", zone.free_y);
                }
                if zone.free_w.is_some() || find_json_key_value_start(obj, "FreeW").is_some() {
                    let fw = zone.free_w.filter(|v| v.is_finite() && *v > 1.0);
                    updated = upsert_optional_f64_field_in_object(&updated, "FreeW", fw);
                }
                if zone.free_h.is_some() || find_json_key_value_start(obj, "FreeH").is_some() {
                    let fh = zone.free_h.filter(|v| v.is_finite() && *v > 1.0);
                    updated = upsert_optional_f64_field_in_object(&updated, "FreeH", fh);
                }

                let mut out = String::with_capacity(json.len() + 256);
                out.push_str(&json[..obj_offset]);
                out.push_str(&updated);
                out.push_str(&json[obj_offset + obj.len()..]);
                return Some(out);
            }
        }

        let zone_json = serialize_zone_config(zone);
        let close_pos = arr_offset + arr_slice.len() - 1;
        let mut out = String::with_capacity(json.len() + zone_json.len() + 8);
        out.push_str(&json[..close_pos]);
        if !objects.is_empty() {
            out.push_str(", ");
        }
        out.push_str(&zone_json);
        out.push_str(&json[close_pos..]);
        return Some(out);
    }

    let arr_json = format!("[{}]", serialize_zone_config(zone));
    if let Some(trimmed) = find_json_key_value_start(json, "Zones") {
        if trimmed.starts_with("null") {
            let start = (trimmed.as_ptr() as usize) - (json.as_ptr() as usize);
            let mut out = String::with_capacity(json.len() + arr_json.len());
            out.push_str(&json[..start]);
            out.push_str(&arr_json);
            out.push_str(&json[start + 4..]);
            return Some(out);
        }
    }
    let trimmed_end = json.trim_end();
    let close_brace = trimmed_end.rfind('}')?;
    let before = json[..close_brace].trim_end();
    let mut out = String::with_capacity(json.len() + arr_json.len() + 32);
    out.push_str(before);
    if before.ends_with('{') {
        out.push_str("\n  \"Zones\": ");
    } else {
        out.push_str(",\n  \"Zones\": ");
    }
    out.push_str(&arr_json);
    out.push('\n');
    out.push_str(&json[close_brace..]);
    Some(out)
}

#[allow(dead_code)]
pub fn upsert_manual_bento_zone_to_config(path: Option<&Path>, zone: &ZoneConfig) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = upsert_zone_in_config_json(&raw, zone) else {
        return false;
    };
    write_config_atomic(target, &updated).is_ok()
}

/// Losslessly removes a zone matching `zone_id` from top-level `"Zones"` while keeping every
/// remaining zone object and all other top-level keys byte-for-byte intact.
#[allow(dead_code)]
pub fn remove_zone_in_config_json(json: &str, zone_id: &str) -> Option<String> {
    if zone_id.trim().is_empty() {
        return None;
    }
    let Some(arr_slice) = extract_json_array_block(json, "Zones") else {
        return if json.trim_start().starts_with('{') {
            Some(json.to_string())
        } else {
            None
        };
    };
    let objects = split_top_level_objects(arr_slice);
    let mut kept: Vec<&str> = Vec::with_capacity(objects.len());
    let mut removed = false;
    for obj in objects {
        if find_json_string(obj, "Id")
            .map(|id| id.eq_ignore_ascii_case(zone_id))
            .unwrap_or(false)
        {
            removed = true;
            continue;
        }
        kept.push(obj);
    }
    if !removed {
        return Some(json.to_string());
    }
    let arr_offset = (arr_slice.as_ptr() as usize) - (json.as_ptr() as usize);
    let mut rebuilt = String::from("[");
    for (idx, obj) in kept.iter().enumerate() {
        if idx > 0 {
            rebuilt.push_str(", ");
        }
        rebuilt.push_str(obj);
    }
    rebuilt.push(']');
    let mut out = String::with_capacity(json.len());
    out.push_str(&json[..arr_offset]);
    out.push_str(&rebuilt);
    out.push_str(&json[arr_offset + arr_slice.len()..]);
    Some(out)
}

#[allow(dead_code)]
pub fn remove_zone_from_config(path: Option<&Path>, zone_id: &str) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = remove_zone_in_config_json(&raw, zone_id) else {
        return false;
    };
    if updated == raw {
        return true;
    }
    write_config_atomic(target, &updated).is_ok()
}

fn serialize_widget_custom_sizes(entries: &[(String, WidgetSizeConfig)]) -> String {
    let mut out = String::from("{");
    for (idx, (k, sz)) in entries.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(&format!(
            "\"{}\": {{\"Width\": {}, \"Height\": {}}}",
            json_escape_string(k),
            sz.width,
            sz.height
        ));
    }
    out.push('}');
    out
}

fn splice_widget_custom_sizes_in_section(
    json: &str,
    section: &str,
    map_json: &str,
) -> Option<String> {
    if let Some(w_obj) = extract_json_object_block(json, section) {
        let w_offset = (w_obj.as_ptr() as usize) - (json.as_ptr() as usize);
        if let Some(existing_map) = extract_json_object_block(w_obj, "CustomSizes") {
            let map_offset = (existing_map.as_ptr() as usize) - (json.as_ptr() as usize);
            let mut out = String::with_capacity(json.len() + map_json.len());
            out.push_str(&json[..map_offset]);
            out.push_str(map_json);
            out.push_str(&json[map_offset + existing_map.len()..]);
            return Some(out);
        }
        if let Some(trimmed) = find_json_key_value_start(w_obj, "CustomSizes") {
            if trimmed.starts_with("null") {
                let start = w_offset + ((trimmed.as_ptr() as usize) - (w_obj.as_ptr() as usize));
                let mut out = String::with_capacity(json.len() + map_json.len());
                out.push_str(&json[..start]);
                out.push_str(map_json);
                out.push_str(&json[start + 4..]);
                return Some(out);
            }
        }
        let close_pos = w_offset + w_obj.len() - 1;
        let has_inner = !w_obj[1..w_obj.len() - 1].trim().is_empty();
        let mut out = String::with_capacity(json.len() + map_json.len() + 32);
        out.push_str(&json[..close_pos]);
        if has_inner {
            out.push_str(", ");
        }
        out.push_str("\"CustomSizes\": ");
        out.push_str(map_json);
        out.push_str(&json[close_pos..]);
        return Some(out);
    }
    let trimmed_end = json.trim_end();
    let close_brace = trimmed_end.rfind('}')?;
    let before = json[..close_brace].trim_end();
    let mut out = String::with_capacity(json.len() + map_json.len() + 64);
    out.push_str(before);
    if before.ends_with('{') {
        out.push_str(&format!(
            "\n  \"{}\": {{ \"CustomSizes\": {} }}\n",
            json_escape_string(section),
            map_json
        ));
    } else {
        out.push_str(&format!(
            ",\n  \"{}\": {{ \"CustomSizes\": {} }}\n",
            json_escape_string(section),
            map_json
        ));
    }
    out.push_str(&json[close_brace..]);
    Some(out)
}

/// Losslessly upserts `Widgets.CustomSizes[widget_key] = {Width, Height}`.
/// Also syncs `NoteWidth`/`NoteHeight` when `widget_key == "note"` and
/// `SpectrumWidth`/`SpectrumHeight` when `widget_key == "spectrum"`.
#[allow(dead_code)]
pub fn update_widget_custom_size_in_config_json(
    json: &str,
    widget_key: &str,
    width: i32,
    height: i32,
) -> Option<String> {
    let key = widget_key.trim().to_ascii_lowercase();
    if key.is_empty() || width <= 0 || height <= 0 {
        return None;
    }
    let section = if extract_json_object_block(json, "Widgets").is_some() {
        "Widgets"
    } else if extract_json_object_block(json, "DesktopWidgets").is_some() {
        "DesktopWidgets"
    } else {
        "Widgets"
    };

    let mut entries = extract_json_object_block(json, section)
        .and_then(|w_obj| extract_json_object_block(w_obj, "CustomSizes"))
        .map(parse_widget_custom_sizes_object)
        .unwrap_or_default();
    let new_sz = WidgetSizeConfig { width, height };
    if let Some(slot) = entries.iter_mut().find(|(k, _)| k == &key) {
        slot.1 = new_sz;
    } else {
        entries.push((key.clone(), new_sz));
    }

    let map_json = serialize_widget_custom_sizes(&entries);
    let mut cur = splice_widget_custom_sizes_in_section(json, section, &map_json)?;
    if key == "note" {
        cur = upsert_f64_field_in_section_json(&cur, section, "NoteWidth", width as f64)?;
        cur = upsert_f64_field_in_section_json(&cur, section, "NoteHeight", height as f64)?;
    } else if key == "spectrum" {
        cur = upsert_f64_field_in_section_json(&cur, section, "SpectrumWidth", width as f64)?;
        cur = upsert_f64_field_in_section_json(&cur, section, "SpectrumHeight", height as f64)?;
    }
    Some(cur)
}

#[allow(dead_code)]
pub fn save_widget_custom_size(
    path: Option<&Path>,
    widget_key: &str,
    width: i32,
    height: i32,
) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) =
        update_widget_custom_size_in_config_json(&raw, widget_key, width, height)
    else {
        return false;
    };
    write_config_atomic(target, &updated).is_ok()
}

/// Losslessly removes `widget_key` from `Widgets.CustomSizes` and resets legacy
/// `NoteWidth`/`NoteHeight` or `SpectrumWidth`/`SpectrumHeight` to defaults when applicable.
#[allow(dead_code)]
pub fn clear_widget_custom_size_in_config_json(json: &str, widget_key: &str) -> Option<String> {
    let key = widget_key.trim().to_ascii_lowercase();
    if key.is_empty() {
        return None;
    }
    let section = if extract_json_object_block(json, "Widgets").is_some() {
        "Widgets"
    } else if extract_json_object_block(json, "DesktopWidgets").is_some() {
        "DesktopWidgets"
    } else {
        return Some(json.to_string());
    };

    let mut cur = json.to_string();
    if let Some(w_obj) = extract_json_object_block(&cur, section) {
        if let Some(cs_obj) = extract_json_object_block(w_obj, "CustomSizes") {
            let mut entries = parse_widget_custom_sizes_object(cs_obj);
            let before_len = entries.len();
            entries.retain(|(k, _)| k != &key);
            if entries.len() != before_len {
                let map_json = serialize_widget_custom_sizes(&entries);
                cur = splice_widget_custom_sizes_in_section(&cur, section, &map_json)?;
            }
        }
    }
    if key == "note" {
        let def = DesktopWidgetsConfig::default();
        cur = upsert_f64_field_in_section_json(&cur, section, "NoteWidth", def.note_width)?;
        cur = upsert_f64_field_in_section_json(&cur, section, "NoteHeight", def.note_height)?;
    } else if key == "spectrum" {
        let def = DesktopWidgetsConfig::default();
        cur = upsert_f64_field_in_section_json(&cur, section, "SpectrumWidth", def.spectrum_width)?;
        cur =
            upsert_f64_field_in_section_json(&cur, section, "SpectrumHeight", def.spectrum_height)?;
    }
    Some(cur)
}

#[allow(dead_code)]
pub fn clear_widget_custom_size(path: Option<&Path>, widget_key: &str) -> bool {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target) else {
        return false;
    };
    let Some(updated) = clear_widget_custom_size_in_config_json(&raw, widget_key) else {
        return false;
    };
    if updated == raw {
        return true;
    }
    write_config_atomic(target, &updated).is_ok()
}

/// Surgical patch for top-level spatial fold & Bento visual settings in `config.json`.
/// Any `None` field leaves the corresponding JSON entry untouched; unknown & DPAPI keys are preserved.
#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct SpatialVisualPatch {
    pub spatial_fold_enabled: Option<bool>,
    pub spatial_fold_mode: Option<String>,
    pub spatial_fold_max_angle: Option<f64>,
    pub spatial_fold_hover_flatten: Option<bool>,
    pub spatial_fold_flat_center_ratio: Option<f64>,
    pub spatial_fold_hover_flatten_ratio: Option<f64>,
    pub prismatic_rim_intensity: Option<f64>,
    pub bento_icon_size: Option<i32>,
    pub bento_label_font_size: Option<f64>,
    pub bento_card_corner_radius: Option<i32>,
    pub bento_card_opacity: Option<f64>,
    pub bento_magnetic_gap_px: Option<i32>,
    pub bento_show_magnetic_seams: Option<bool>,
    pub bento_show_card_headers: Option<bool>,
}

/// Losslessly patches only the `Some(...)` spatial/Bento visual fields at the top level of `config.json`.
pub fn update_spatial_visual_settings_in_config_json(
    json: &str,
    patch: &SpatialVisualPatch,
) -> Option<String> {
    let mut cur = json.to_string();
    if let Some(enabled) = patch.spatial_fold_enabled {
        cur = upsert_top_level_bool(&cur, "SpatialFoldEnabled", enabled)?;
    }
    if let Some(mode) = patch.spatial_fold_mode.as_deref() {
        let norm = match deskpilot_glass::SpatialFoldMode::from_str_lossy(mode) {
            deskpilot_glass::SpatialFoldMode::Trifold => "trifold",
            deskpilot_glass::SpatialFoldMode::Adaptive => "adaptive",
        };
        cur = upsert_top_level_string(&cur, "SpatialFoldMode", norm)?;
    }
    if let Some(angle) = patch.spatial_fold_max_angle {
        let safe = if angle.is_finite() {
            angle.clamp(0.0, 22.0)
        } else {
            10.0
        };
        cur = upsert_top_level_f64(&cur, "SpatialFoldMaxAngle", safe)?;
    }
    if let Some(hover_flatten) = patch.spatial_fold_hover_flatten {
        cur = upsert_top_level_bool(&cur, "SpatialFoldHoverFlatten", hover_flatten)?;
    }
    if let Some(ratio) = patch.spatial_fold_flat_center_ratio {
        let safe = if ratio.is_finite() {
            ratio.clamp(0.10, 0.50)
        } else {
            0.30
        };
        cur = upsert_top_level_f64(&cur, "SpatialFoldFlatCenterRatio", safe)?;
    }
    if let Some(ratio) = patch.spatial_fold_hover_flatten_ratio {
        let safe = if ratio.is_finite() {
            ratio.clamp(0.0, 0.60)
        } else {
            0.32
        };
        cur = upsert_top_level_f64(&cur, "SpatialFoldHoverFlattenRatio", safe)?;
    }
    if let Some(rim) = patch.prismatic_rim_intensity {
        let safe = if rim.is_finite() {
            rim.clamp(0.0, 1.0)
        } else {
            0.78
        };
        cur = upsert_top_level_f64(&cur, "PrismaticRimIntensity", safe)?;
    }
    if let Some(size) = patch.bento_icon_size {
        let safe = if size <= 0 { 34 } else { size.clamp(22, 52) };
        cur = upsert_top_level_i32(&cur, "BentoIconSize", safe)?;
        cur = reset_all_zone_bento_icon_sizes_in_config_json(&cur);
    }
    if let Some(font_size) = patch.bento_label_font_size {
        let safe = if font_size.is_finite() {
            if font_size <= 0.1 {
                10.0
            } else {
                font_size.clamp(8.0, 14.0)
            }
        } else {
            10.0
        };
        cur = upsert_top_level_f64(&cur, "BentoLabelFontSize", safe)?;
    }
    if let Some(radius) = patch.bento_card_corner_radius {
        let safe = if radius < 0 { 18 } else { radius.clamp(0, 28) };
        cur = upsert_top_level_i32(&cur, "BentoCardCornerRadius", safe)?;
    }
    if let Some(opacity) = patch.bento_card_opacity {
        let safe = if opacity.is_finite() {
            if opacity <= 0.01 {
                0.96
            } else {
                opacity.clamp(0.50, 1.0)
            }
        } else {
            0.96
        };
        cur = upsert_top_level_f64(&cur, "BentoCardOpacity", safe)?;
    }
    if let Some(gap) = patch.bento_magnetic_gap_px {
        let safe = if gap <= 0 { 10 } else { gap.clamp(4, 24) };
        cur = upsert_top_level_i32(&cur, "BentoMagneticGapPx", safe)?;
    }
    if let Some(show_seams) = patch.bento_show_magnetic_seams {
        cur = upsert_top_level_bool(&cur, "BentoShowMagneticSeams", show_seams)?;
    }
    if let Some(show_headers) = patch.bento_show_card_headers {
        cur = upsert_top_level_bool(&cur, "BentoShowCardHeaders", show_headers)?;
    }
    Some(cur)
}

pub fn save_spatial_visual_settings_to_path(
    path: Option<&Path>,
    patch: &SpatialVisualPatch,
) -> Result<(), String> {
    let owned_default = default_config_path();
    let target = path
        .or(owned_default.as_deref())
        .ok_or_else(|| "cannot resolve config.json path".to_string())?;
    let raw = match fs::read_to_string(target) {
        Ok(s) if !s.trim().is_empty() => s,
        Ok(_) => "{}".to_string(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".to_string(),
        Err(e) => return Err(format!("failed to read config.json: {e}")),
    };
    let updated = update_spatial_visual_settings_in_config_json(&raw, patch)
        .ok_or_else(|| "invalid config.json root object".to_string())?;
    write_config_atomic(target, &updated)
}

#[allow(dead_code)]
pub fn save_spatial_visual_settings(patch: &SpatialVisualPatch) -> Result<(), String> {
    save_spatial_visual_settings_to_path(None, patch)
}

/// Losslessly resets every zone's per-card `BentoIconSize` to `0` so global icon sizing stays uniform.
fn reset_all_zone_bento_icon_sizes_in_config_json(json: &str) -> String {
    let Some(arr_slice) = extract_json_array_block(json, "Zones") else {
        return json.to_string();
    };
    let base_ptr = json.as_ptr() as usize;
    let mut out = String::with_capacity(json.len() + 32);
    let mut cursor = 0usize;
    let mut changed = false;

    for obj in split_top_level_objects(arr_slice) {
        if find_json_i32(obj, "BentoIconSize").is_some_and(|v| v != 0) {
            if let Some(updated_obj) = upsert_i32_field_in_object(obj, "BentoIconSize", 0) {
                let obj_start = (obj.as_ptr() as usize) - base_ptr;
                let obj_end = obj_start + obj.len();
                out.push_str(&json[cursor..obj_start]);
                out.push_str(&updated_obj);
                cursor = obj_end;
                changed = true;
            }
        }
    }

    if !changed {
        return json.to_string();
    }
    out.push_str(&json[cursor..]);
    out
}

/// Losslessly updates `BentoIconSize` (`0` = inherit global, otherwise `22..=52`) for `zone_id` inside `Zones`.
pub fn update_zone_bento_icon_size_in_config_json(
    json: &str,
    zone_id: &str,
    icon_size: i32,
) -> Option<String> {
    let clean_id = zone_id.trim();
    if clean_id.is_empty() {
        return None;
    }
    let norm = if icon_size <= 0 {
        0
    } else {
        icon_size.clamp(22, 52)
    };
    let arr_slice = extract_json_array_block(json, "Zones")?;
    let arr_offset = (arr_slice.as_ptr() as usize) - (json.as_ptr() as usize);
    let inner = &arr_slice[1..arr_slice.len() - 1];
    let inner_offset = arr_offset + 1;

    for obj in split_top_level_objects(arr_slice) {
        if find_json_string(obj, "Id")
            .map(|id| id.eq_ignore_ascii_case(clean_id))
            .unwrap_or(false)
        {
            let obj_offset = (obj.as_ptr() as usize) - (inner.as_ptr() as usize) + inner_offset;
            let updated = upsert_i32_field_in_object(obj, "BentoIconSize", norm)?;
            let mut out = String::with_capacity(json.len() + 32);
            out.push_str(&json[..obj_offset]);
            out.push_str(&updated);
            out.push_str(&json[obj_offset + obj.len()..]);
            return Some(out);
        }
    }
    None
}

pub fn save_zone_bento_icon_size_to_path(
    path: Option<&Path>,
    zone_id: &str,
    icon_size: i32,
) -> Result<(), String> {
    let owned_default = default_config_path();
    let target = path
        .or(owned_default.as_deref())
        .ok_or_else(|| "cannot resolve config.json path".to_string())?;
    let raw = fs::read_to_string(target)
        .map_err(|e| format!("failed to read config.json: {e}"))?;
    let updated = update_zone_bento_icon_size_in_config_json(&raw, zone_id, icon_size)
        .ok_or_else(|| format!("zone '{}' not found in config.json", zone_id.trim()))?;
    write_config_atomic(target, &updated)
}

#[allow(dead_code)]
pub fn save_zone_bento_icon_size(zone_id: &str, icon_size: i32) -> Result<(), String> {
    save_zone_bento_icon_size_to_path(None, zone_id, icon_size)
}

/// Losslessly updates `BentoHeaderMode` (`"inherit"` / `"show"` / `"hide"`) for `zone_id` inside `Zones`.
pub fn update_zone_bento_header_mode_in_config_json(
    json: &str,
    zone_id: &str,
    mode: &str,
) -> Option<String> {
    let clean_id = zone_id.trim();
    if clean_id.is_empty() {
        return None;
    }
    let norm = normalize_bento_header_mode(mode);
    let arr_slice = extract_json_array_block(json, "Zones")?;
    let arr_offset = (arr_slice.as_ptr() as usize) - (json.as_ptr() as usize);
    let inner = &arr_slice[1..arr_slice.len() - 1];
    let inner_offset = arr_offset + 1;

    for obj in split_top_level_objects(arr_slice) {
        if find_json_string(obj, "Id")
            .map(|id| id.eq_ignore_ascii_case(clean_id))
            .unwrap_or(false)
        {
            let obj_offset = (obj.as_ptr() as usize) - (inner.as_ptr() as usize) + inner_offset;
            let updated = upsert_string_field_in_object(obj, "BentoHeaderMode", norm)?;
            let mut out = String::with_capacity(json.len() + 36);
            out.push_str(&json[..obj_offset]);
            out.push_str(&updated);
            out.push_str(&json[obj_offset + obj.len()..]);
            return Some(out);
        }
    }
    None
}

pub fn save_zone_bento_header_mode_to_path(
    path: Option<&Path>,
    zone_id: &str,
    mode: &str,
) -> Result<(), String> {
    let owned_default = default_config_path();
    let target = path
        .or(owned_default.as_deref())
        .ok_or_else(|| "cannot resolve config.json path".to_string())?;
    let raw = fs::read_to_string(target)
        .map_err(|e| format!("failed to read config.json: {e}"))?;
    let updated = update_zone_bento_header_mode_in_config_json(&raw, zone_id, mode)
        .ok_or_else(|| format!("zone '{}' not found in config.json", zone_id.trim()))?;
    write_config_atomic(target, &updated)
}

#[allow(dead_code)]
pub fn save_zone_bento_header_mode(zone_id: &str, mode: &str) -> Result<(), String> {
    save_zone_bento_header_mode_to_path(None, zone_id, mode)
}

fn path_basename_eq_ignore_ascii_case(full_path: &str, file_name: &str) -> bool {
    let clean = full_path.trim();
    let base = clean.rsplit(['\\', '/']).next().unwrap_or(clean);
    !base.is_empty() && base.eq_ignore_ascii_case(file_name)
}

/// Losslessly updates `IconSize` (`0` = inherit global, otherwise `22..=52`) for a matching tile
/// inside `PinnedSingleTiles` (matching by `Id`, normalized `Path`, or file name).
pub fn update_pinned_tile_icon_size_in_config_json(
    json: &str,
    file_name: &str,
    icon_size: i32,
) -> Option<String> {
    let needle_raw = file_name.trim();
    if needle_raw.is_empty() {
        return None;
    }
    let needle_path = normalize_desktop_item_path(needle_raw);
    let norm = if icon_size <= 0 {
        0
    } else {
        icon_size.clamp(22, 52)
    };
    let arr_slice = extract_json_array_block(json, "PinnedSingleTiles")?;
    let arr_offset = (arr_slice.as_ptr() as usize) - (json.as_ptr() as usize);
    let inner = &arr_slice[1..arr_slice.len() - 1];
    let inner_offset = arr_offset + 1;
    let objects = split_top_level_objects(arr_slice);

    let mut matched_obj: Option<&str> = None;
    for &obj in &objects {
        let id_match = find_json_string(obj, "Id")
            .map(|id| id.eq_ignore_ascii_case(needle_raw))
            .unwrap_or(false);
        let path_match = find_json_string(obj, "Path")
            .map(|p| normalize_desktop_item_path(&p) == needle_path)
            .unwrap_or(false);
        if id_match || path_match {
            matched_obj = Some(obj);
            break;
        }
    }
    if matched_obj.is_none()
        && !needle_raw.contains('\\')
        && !needle_raw.contains('/')
        && !needle_path.starts_with("shell::")
    {
        for &obj in &objects {
            if find_json_string(obj, "Path")
                .map(|p| path_basename_eq_ignore_ascii_case(&p, needle_raw))
                .unwrap_or(false)
            {
                matched_obj = Some(obj);
                break;
            }
        }
    }

    let obj = matched_obj?;
    let obj_offset = (obj.as_ptr() as usize) - (inner.as_ptr() as usize) + inner_offset;
    let updated = upsert_i32_field_in_object(obj, "IconSize", norm)?;
    let mut out = String::with_capacity(json.len() + 24);
    out.push_str(&json[..obj_offset]);
    out.push_str(&updated);
    out.push_str(&json[obj_offset + obj.len()..]);
    Some(out)
}

pub fn save_pinned_tile_icon_size_to_path(
    path: Option<&Path>,
    file_name: &str,
    icon_size: i32,
) -> Result<(), String> {
    let owned_default = default_config_path();
    let target = path
        .or(owned_default.as_deref())
        .ok_or_else(|| "cannot resolve config.json path".to_string())?;
    let raw = fs::read_to_string(target)
        .map_err(|e| format!("failed to read config.json: {e}"))?;
    let updated = update_pinned_tile_icon_size_in_config_json(&raw, file_name, icon_size)
        .ok_or_else(|| format!("pinned tile '{}' not found in config.json", file_name.trim()))?;
    write_config_atomic(target, &updated)
}

#[allow(dead_code)]
pub fn save_pinned_tile_icon_size(file_name: &str, icon_size: i32) -> Result<(), String> {
    save_pinned_tile_icon_size_to_path(None, file_name, icon_size)
}

/// Losslessly updates `FreeX`/`FreeY`/`FreeW`/`FreeH` and `CustomPosition: true` on matching `zone_id`
/// inside `Zones`. When `fallback_bento` is provided, also syncs legacy `BentoWing`/`BentoCol`/
/// `BentoRow`/`BentoCols`/`BentoRows` fields for graceful downgrade compatibility.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn update_zone_free_rect_in_config_json(
    json: &str,
    zone_id: &str,
    free_x: Option<f64>,
    free_y: Option<f64>,
    free_w: Option<f64>,
    free_h: Option<f64>,
    fallback_bento: Option<(&str, i32, i32, i32, i32)>,
) -> Option<String> {
    let clean_id = zone_id.trim();
    if clean_id.is_empty() {
        return None;
    }
    let arr_slice = extract_json_array_block(json, "Zones")?;
    let arr_offset = (arr_slice.as_ptr() as usize) - (json.as_ptr() as usize);
    let inner = &arr_slice[1..arr_slice.len() - 1];
    let inner_offset = arr_offset + 1;

    let fx = free_x.filter(|v| v.is_finite());
    let fy = free_y.filter(|v| v.is_finite());
    let fw = free_w.filter(|v| v.is_finite() && *v > 1.0);
    let fh = free_h.filter(|v| v.is_finite() && *v > 1.0);

    for obj in split_top_level_objects(arr_slice) {
        if find_json_string(obj, "Id")
            .map(|id| id.eq_ignore_ascii_case(clean_id))
            .unwrap_or(false)
        {
            let obj_offset = (obj.as_ptr() as usize) - (inner.as_ptr() as usize) + inner_offset;
            let mut updated = upsert_optional_f64_field_in_object(obj, "FreeX", fx);
            updated = upsert_optional_f64_field_in_object(&updated, "FreeY", fy);
            updated = upsert_optional_f64_field_in_object(&updated, "FreeW", fw);
            updated = upsert_optional_f64_field_in_object(&updated, "FreeH", fh);
            updated = upsert_bool_field_in_object(&updated, "CustomPosition", true)?;
            if let Some((wing, col, row, cols, rows)) = fallback_bento {
                updated = upsert_string_field_in_object(
                    &updated,
                    "BentoWing",
                    normalize_writer_zone_wing(wing),
                )?;
                updated = upsert_i32_field_in_object(&updated, "BentoCol", col.clamp(-1, 47))?;
                updated = upsert_i32_field_in_object(&updated, "BentoRow", row.clamp(-1, 15))?;
                updated = upsert_i32_field_in_object(&updated, "BentoCols", cols.clamp(0, 24))?;
                updated = upsert_i32_field_in_object(&updated, "BentoRows", rows.clamp(0, 16))?;
            }
            let mut out = String::with_capacity(json.len() + 128);
            out.push_str(&json[..obj_offset]);
            out.push_str(&updated);
            out.push_str(&json[obj_offset + obj.len()..]);
            return Some(out);
        }
    }
    None
}

/// Atomically persists free-canvas coordinates (and optional legacy Bento fallback) for `zone_id`.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn save_zone_free_rect_to_config(
    config_path: &Path,
    zone_id: &str,
    free_x: Option<f64>,
    free_y: Option<f64>,
    free_w: Option<f64>,
    free_h: Option<f64>,
    fallback_bento: Option<(&str, i32, i32, i32, i32)>,
) -> Result<(), String> {
    let raw = fs::read_to_string(config_path)
        .map_err(|e| format!("failed to read config.json: {e}"))?;
    let updated = update_zone_free_rect_in_config_json(
        &raw,
        zone_id,
        free_x,
        free_y,
        free_w,
        free_h,
        fallback_bento,
    )
    .ok_or_else(|| format!("zone '{}' not found in config.json", zone_id.trim()))?;
    write_config_atomic(config_path, &updated)
}

/// Losslessly updates `TopSystemBar.FreeX`, `TopSystemBar.FreeY`, and optionally `TopSystemBar.Orientation`.
#[allow(dead_code)]
pub fn update_topbar_free_pos_in_config_json(
    json: &str,
    free_x: Option<f64>,
    free_y: Option<f64>,
    orientation: Option<&str>,
) -> Option<String> {
    let fx = free_x.filter(|v| v.is_finite());
    let fy = free_y.filter(|v| v.is_finite());
    let norm_orient = orientation.map(normalize_topbar_orientation);

    if let Some(top_obj) = extract_json_object_block(json, "TopSystemBar") {
        let top_offset = (top_obj.as_ptr() as usize) - (json.as_ptr() as usize);
        let mut updated = upsert_optional_f64_field_in_object(top_obj, "FreeX", fx);
        updated = upsert_optional_f64_field_in_object(&updated, "FreeY", fy);
        if let Some(orient) = norm_orient {
            updated = upsert_string_field_in_object(&updated, "Orientation", orient)?;
        }
        let mut out = String::with_capacity(json.len() + 64);
        out.push_str(&json[..top_offset]);
        out.push_str(&updated);
        out.push_str(&json[top_offset + top_obj.len()..]);
        return Some(out);
    }

    let mut sec = "{}".to_string();
    sec = upsert_optional_f64_field_in_object(&sec, "FreeX", fx);
    sec = upsert_optional_f64_field_in_object(&sec, "FreeY", fy);
    if let Some(orient) = norm_orient {
        sec = upsert_string_field_in_object(&sec, "Orientation", orient)?;
    }
    insert_top_level_raw_field(json, "TopSystemBar", &sec)
}

/// Atomically persists `TopSystemBar` free-canvas position and optional orientation.
#[allow(dead_code)]
pub fn save_topbar_free_pos_to_config(
    config_path: &Path,
    free_x: Option<f64>,
    free_y: Option<f64>,
    orientation: Option<&str>,
) -> Result<(), String> {
    let raw = match fs::read_to_string(config_path) {
        Ok(s) if !s.trim().is_empty() => s,
        Ok(_) => "{}".to_string(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".to_string(),
        Err(e) => return Err(format!("failed to read config.json: {e}")),
    };
    let updated = update_topbar_free_pos_in_config_json(&raw, free_x, free_y, orientation)
        .ok_or_else(|| "invalid config.json root object".to_string())?;
    write_config_atomic(config_path, &updated)
}

/// Losslessly updates `GlobalSkin` and all sub-module skin fields in one pass without touching
/// any position, size, or unrelated fields.
#[allow(dead_code)]
pub fn update_global_skin_in_config_json(json: &str, skin: &str) -> Option<String> {
    let norm = normalize_global_skin(skin);
    let mut cur = upsert_top_level_string(json, "GlobalSkin", norm)?;
    cur = upsert_top_level_string(&cur, "ZoneFrameStyle", norm)?;

    let widgets_sec = if extract_json_object_block(&cur, "Widgets").is_some() {
        "Widgets"
    } else if extract_json_object_block(&cur, "DesktopWidgets").is_some() {
        "DesktopWidgets"
    } else {
        "Widgets"
    };
    cur = upsert_string_field_in_section_json(&cur, widgets_sec, "MaterialStyle", norm)?;
    cur = upsert_string_field_in_section_json(&cur, "TopSystemBar", "Style", norm)?;

    let dock_sec = if extract_json_object_block(&cur, "Dock").is_some() {
        "Dock"
    } else if extract_json_object_block(&cur, "DockBar").is_some() {
        "DockBar"
    } else {
        "Dock"
    };
    cur = upsert_string_field_in_section_json(&cur, dock_sec, "Style", norm)?;
    cur = upsert_string_field_in_section_json(&cur, "DynamicIsland", "Skin", norm)?;
    cur = upsert_string_field_in_section_json(&cur, "RadialMenu", "MaterialStyle", norm)?;
    cur = upsert_string_field_in_section_json(&cur, "ClipboardHistory", "MaterialStyle", norm)?;
    cur = upsert_string_field_in_section_json(&cur, "QuickSearch", "MaterialStyle", norm)?;
    Some(cur)
}

/// Atomically persists `GlobalSkin` and synchronizes all sub-module skin fields without touching
/// any position or size fields.
#[allow(dead_code)]
pub fn save_global_skin_to_config(config_path: &Path, skin: &str) -> Result<(), String> {
    let raw = match fs::read_to_string(config_path) {
        Ok(s) if !s.trim().is_empty() => s,
        Ok(_) => "{}".to_string(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".to_string(),
        Err(e) => return Err(format!("failed to read config.json: {e}")),
    };
    let updated = update_global_skin_in_config_json(&raw, skin)
        .ok_or_else(|| "invalid config.json root object".to_string())?;
    write_config_atomic(config_path, &updated)
}

fn serialize_u8_map_sorted(map: &HashMap<String, u8>, max_page: u8) -> String {
    let mut entries: Vec<(&String, u8)> = map
        .iter()
        .filter(|(k, _)| !k.trim().is_empty())
        .map(|(k, &v)| (k, v.min(max_page)))
        .collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    if entries.is_empty() {
        return "{}".to_string();
    }
    let mut out = String::from("{");
    for (idx, (k, v)) in entries.into_iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push('"');
        out.push_str(&json_escape_string(&k.trim().to_ascii_lowercase()));
        out.push_str("\": ");
        out.push_str(&v.to_string());
    }
    out.push('}');
    out
}

fn serialize_desktop_pages_object(pages: &DesktopPagesConfig) -> String {
    let count = pages.clamped_page_count();
    let max_idx = count.saturating_sub(1);
    let active = pages.clamped_active_page();
    let names: Vec<String> = (0..count).map(|i| pages.page_name(i)).collect();
    let mut pinned: Vec<String> = Vec::new();
    for raw in &pages.pinned_widgets {
        let k = raw.trim().to_ascii_lowercase();
        if !k.is_empty() && !pinned.iter().any(|p| p == &k) {
            pinned.push(k);
        }
    }
    pinned.sort();

    format!(
        "{{\n    \"Enabled\": {},\n    \"PageCount\": {},\n    \"ActivePage\": {},\n    \"PageNames\": {},\n    \"ZonePages\": {},\n    \"TilePages\": {},\n    \"WidgetPages\": {},\n    \"PinnedWidgets\": {},\n    \"ShowIndicator\": {}\n  }}",
        if pages.enabled { "true" } else { "false" },
        count,
        active,
        serialize_string_array(&names),
        serialize_u8_map_sorted(&pages.zone_pages, max_idx),
        serialize_u8_map_sorted(&pages.tile_pages, max_idx),
        serialize_u8_map_sorted(&pages.widget_pages, max_idx),
        serialize_string_array(&pinned),
        if pages.show_indicator { "true" } else { "false" },
    )
}

/// Losslessly replaces or inserts the top-level `"DesktopPages"` JSON block without disturbing
/// any other key, comment, or DPAPI field in `config.json`.
pub fn update_desktop_pages_in_config_json(
    json: &str,
    pages: &DesktopPagesConfig,
) -> Option<String> {
    let obj_json = serialize_desktop_pages_object(pages);
    if let Some(existing) = extract_json_object_block(json, "DesktopPages") {
        let start = (existing.as_ptr() as usize) - (json.as_ptr() as usize);
        let mut out = String::with_capacity(json.len() + obj_json.len());
        out.push_str(&json[..start]);
        out.push_str(&obj_json);
        out.push_str(&json[start + existing.len()..]);
        return Some(out);
    }
    insert_top_level_raw_field(json, "DesktopPages", &obj_json)
}

/// Atomically persists `DesktopPagesConfig` to `config.json`.
pub fn save_desktop_pages_config(
    path: Option<&Path>,
    pages: &DesktopPagesConfig,
) -> Result<(), String> {
    let owned_default = default_config_path();
    let Some(target) = path.or(owned_default.as_deref()) else {
        return Err("APPDATA config path unavailable".to_string());
    };
    let raw = match fs::read_to_string(target) {
        Ok(s) if !s.trim().is_empty() => s,
        Ok(_) => "{}".to_string(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".to_string(),
        Err(e) => return Err(format!("failed to read config.json: {e}")),
    };
    let updated = update_desktop_pages_in_config_json(&raw, pages)
        .ok_or_else(|| "invalid config.json root object".to_string())?;
    write_config_atomic(target, &updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_JSON: &str = r##"{
  "Ai": {
    "Enabled": true,
    "ApiKey": "dpapi:AQAAANCMnd8BFdERjHoAwE/Cl+sBAAAA_KEEP_UNTOUCHED",
    "CustomUnknownFlag": 42
  },
  "Widgets": {
    "ClockEnabled": true,
    "NoteWidth": 264,
    "NoteHeight": 210
  },
  "Zones": [
    {
      "Id": "dev",
      "Name": "开发",
      "Accent": "#38BDF8",
      "StartCol": 0,
      "StartRow": 1,
      "Cols": 2,
      "Rows": 2,
      "AutoSize": true,
      "CustomPosition": false,
      "FutureZoneMeta": "preserve_me"
    }
  ]
}"##;

    fn assert_dpapi_and_unknown_intact(json: &str) {
        assert!(
            json.contains("\"ApiKey\": \"dpapi:AQAAANCMnd8BFdERjHoAwE/Cl+sBAAAA_KEEP_UNTOUCHED\""),
            "DPAPI ApiKey must stay untouched"
        );
        assert!(
            json.contains("\"CustomUnknownFlag\": 42"),
            "unknown top-level nested field must stay untouched"
        );
    }

    #[test]
    fn bento_spec_and_pinned_tiles_surgical_updates_are_lossless() {
        let s1 = update_zone_bento_spec_in_config_json(
            SAMPLE_JSON,
            "dev",
            "right",
            1,
            3,
            3,
            2,
            "grid",
        )
        .expect("update bento spec");
        assert_dpapi_and_unknown_intact(&s1);
        assert!(s1.contains("\"FutureZoneMeta\": \"preserve_me\""));

        let cfg1 = parse_host_config_json(&s1);
        assert_eq!(cfg1.zones.len(), 1);
        assert!(cfg1.zones[0].custom_position);
        assert_eq!(cfg1.zones[0].bento_wing, "right");
        assert_eq!(cfg1.zones[0].bento_col, 1);
        assert_eq!(cfg1.zones[0].bento_row, 3);
        assert_eq!(cfg1.zones[0].bento_cols, 3);
        assert_eq!(cfg1.zones[0].bento_rows, 2);
        assert_eq!(cfg1.zones[0].bento_view_mode, "grid");

        let tiles = vec![PinnedSingleTileConfig {
            id: "tile_a".into(),
            path: r"C:\Users\Admin\Desktop\Code.lnk".into(),
            wing: "left".into(),
            col: 2,
            row: 5,
            custom_label: "VS Code".into(),
            custom_icon_path: r"C:\Icons\vsc.ico".into(),
            accent: "#38BDF8".into(),
            icon_size: 40,
            free_x: None,
            free_y: None,
        }];
        let s2 = update_pinned_single_tiles_in_config_json(&s1, &tiles).expect("insert tiles");
        assert_dpapi_and_unknown_intact(&s2);
        let cfg2 = parse_host_config_json(&s2);
        assert_eq!(cfg2.pinned_single_tiles, tiles);

        // Replace existing PinnedSingleTiles cleanly with empty slice
        let s3 = update_pinned_single_tiles_in_config_json(&s2, &[]).expect("clear tiles");
        assert_dpapi_and_unknown_intact(&s3);
        assert!(parse_host_config_json(&s3).pinned_single_tiles.is_empty());
        assert_eq!(s3.matches("\"PinnedSingleTiles\"").count(), 1);
    }

    #[test]
    fn manual_overrides_and_zone_upsert_remove_are_lossless() {
        let s1 = update_manual_zone_override_in_config_json(
            SAMPLE_JSON,
            "C:/Desktop/Tool.lnk",
            Some("dev"),
        )
        .expect("insert override");
        let s2 = update_manual_zone_override_in_config_json(
            &s1,
            r"C:\Desktop\Other.lnk",
            Some("manual_grp"),
        )
        .expect("insert second override");
        assert_dpapi_and_unknown_intact(&s2);

        let cfg2 = parse_host_config_json(&s2);
        assert_eq!(
            cfg2.manual_zone_overrides.get(r"c:\desktop\tool.lnk").map(String::as_str),
            Some("dev")
        );
        assert_eq!(
            cfg2.manual_zone_overrides.get(r"c:\desktop\other.lnk").map(String::as_str),
            Some("manual_grp")
        );

        // Remove first override case-insensitively
        let s3 = update_manual_zone_override_in_config_json(&s2, r"c:\desktop\TOOL.lnk", None)
            .expect("remove override");
        let cfg3 = parse_host_config_json(&s3);
        assert!(!cfg3.manual_zone_overrides.contains_key(r"c:\desktop\tool.lnk"));
        assert_eq!(
            cfg3.manual_zone_overrides.get(r"c:\desktop\other.lnk").map(String::as_str),
            Some("manual_grp")
        );

        // Upsert new manual_group zone, update it in-place, then dissolve it
        let mut manual = ZoneConfig {
            id: "manual_grp".into(),
            name: "临时编组".into(),
            accent_hex: "#A855F7".into(),
            start_col: 4,
            start_row: 1,
            cols: 2,
            rows: 2,
            auto_size: false,
            custom_position: true,
            bento_wing: "left".into(),
            bento_col: 0,
            bento_row: 2,
            bento_cols: 2,
            bento_rows: 2,
            bento_view_mode: "icons".into(),
            bento_group_kind: "manual_group".into(),
            ..Default::default()
        };
        let s4 = upsert_zone_in_config_json(&s3, &manual).expect("append manual zone");
        assert_dpapi_and_unknown_intact(&s4);
        assert_eq!(parse_host_config_json(&s4).zones.len(), 2);

        manual.name = "精简编组".into();
        manual.bento_cols = 3;
        let s5 = upsert_zone_in_config_json(&s4, &manual).expect("update manual zone");
        let cfg5 = parse_host_config_json(&s5);
        assert_eq!(cfg5.zones.len(), 2);
        assert_eq!(cfg5.zones[1].name, "精简编组");
        assert_eq!(cfg5.zones[1].bento_cols, 3);
        assert_eq!(cfg5.zones[1].bento_group_kind, "manual_group");

        let s6 = remove_zone_in_config_json(&s5, "manual_grp").expect("remove manual zone");
        assert_dpapi_and_unknown_intact(&s6);
        assert!(s6.contains("\"FutureZoneMeta\": \"preserve_me\""));
        let cfg6 = parse_host_config_json(&s6);
        assert_eq!(cfg6.zones.len(), 1);
        assert_eq!(cfg6.zones[0].id, "dev");
    }

    #[test]
    fn widget_custom_sizes_sync_note_spectrum_and_atomic_save_roundtrip() {
        let s1 = update_widget_custom_size_in_config_json(SAMPLE_JSON, "note", 360, 280)
            .expect("save note custom size");
        let s2 = update_widget_custom_size_in_config_json(&s1, "spectrum", 420, 110)
            .expect("save spectrum custom size");
        let s3 = update_widget_custom_size_in_config_json(&s2, "clock", 310, 175)
            .expect("save clock custom size");
        assert_dpapi_and_unknown_intact(&s3);

        let cfg = parse_host_config_json(&s3);
        assert_eq!(cfg.widgets.note_width, 360.0);
        assert_eq!(cfg.widgets.note_height, 280.0);
        assert_eq!(cfg.widgets.spectrum_width, 420.0);
        assert_eq!(cfg.widgets.spectrum_height, 110.0);
        assert_eq!(
            cfg.widgets.custom_sizes.get("note"),
            Some(&WidgetSizeConfig { width: 360, height: 280 })
        );
        assert_eq!(
            cfg.widgets.custom_sizes.get("spectrum"),
            Some(&WidgetSizeConfig { width: 420, height: 110 })
        );
        assert_eq!(
            cfg.widgets.custom_sizes.get("clock"),
            Some(&WidgetSizeConfig { width: 310, height: 175 })
        );

        // Disk round-trip via atomic save helpers
        let unique = format!(
            "deskpilot_bento_writer_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).expect("create temp dir");
        let cfg_path = dir.join("config.json");
        write_config_atomic(&cfg_path, SAMPLE_JSON).expect("initial atomic write");

        assert!(save_zone_bento_spec_to_config(
            Some(&cfg_path),
            "dev",
            "left",
            0,
            0,
            2,
            3,
            "list"
        ));
        assert!(save_pinned_single_tiles_to_config(
            Some(&cfg_path),
            &[PinnedSingleTileConfig {
                id: "t1".into(),
                path: r"C:\A.lnk".into(),
                ..Default::default()
            }]
        ));
        assert!(save_manual_zone_override_to_config(
            Some(&cfg_path),
            r"C:\B.lnk",
            Some("dev")
        ));
        let manual = ZoneConfig {
            id: "m1".into(),
            name: "M1".into(),
            bento_group_kind: "manual_group".into(),
            ..Default::default()
        };
        assert!(upsert_manual_bento_zone_to_config(Some(&cfg_path), &manual));
        assert!(remove_zone_from_config(Some(&cfg_path), "m1"));
        assert!(save_widget_custom_size(Some(&cfg_path), "note", 400, 300));
        assert!(clear_widget_custom_size(Some(&cfg_path), "note"));

        let final_raw = fs::read_to_string(&cfg_path).expect("read final config");
        assert_dpapi_and_unknown_intact(&final_raw);
        let final_cfg = parse_host_config_json(&final_raw);
        assert_eq!(final_cfg.zones.len(), 1);
        assert_eq!(final_cfg.zones[0].bento_view_mode, "list");
        assert_eq!(final_cfg.pinned_single_tiles.len(), 1);
        assert!(!final_cfg.widgets.custom_sizes.contains_key("note"));
        assert_eq!(final_cfg.widgets.note_width, DesktopWidgetsConfig::default().note_width);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bento_free_wing_and_full_desktop_cols_roundtrip_losslessly() {
        let s1 = update_zone_bento_spec_in_config_json(
            SAMPLE_JSON,
            "dev",
            "free",
            10,
            2,
            2,
            2,
            "grid",
        )
        .expect("update bento spec with free wing and col=10");
        assert_dpapi_and_unknown_intact(&s1);
        let cfg1 = parse_host_config_json(&s1);
        assert_eq!(cfg1.zones[0].bento_wing, "free");
        assert_eq!(cfg1.zones[0].bento_col, 10);

        let mut free_zone = ZoneConfig {
            id: "free_zone".into(),
            name: "自由定位区".into(),
            accent_hex: "#38BDF8".into(),
            custom_position: true,
            bento_wing: "free".into(),
            bento_col: 11,
            bento_row: 3,
            bento_cols: 2,
            bento_rows: 2,
            bento_view_mode: "icons".into(),
            bento_group_kind: "manual_group".into(),
            ..Default::default()
        };
        let s2 = upsert_zone_in_config_json(&s1, &free_zone).expect("insert free-wing zone");
        let cfg2 = parse_host_config_json(&s2);
        assert_eq!(cfg2.zones.len(), 2);
        assert_eq!(cfg2.zones[1].bento_wing, "free");
        assert_eq!(cfg2.zones[1].bento_col, 11);

        free_zone.bento_col = 60;
        let s3 = upsert_zone_in_config_json(&s2, &free_zone).expect("update free-wing zone");
        let cfg3 = parse_host_config_json(&s3);
        assert_eq!(cfg3.zones[1].bento_wing, "free");
        assert_eq!(cfg3.zones[1].bento_col, 47);

        let tiles = vec![
            PinnedSingleTileConfig {
                id: "tile_free_10".into(),
                path: r"C:\Users\Admin\Desktop\AppA.lnk".into(),
                wing: "free".into(),
                col: 10,
                row: 1,
                ..Default::default()
            },
            PinnedSingleTileConfig {
                id: "tile_free_11".into(),
                path: r"C:\Users\Admin\Desktop\AppB.lnk".into(),
                wing: "free".into(),
                col: 11,
                row: 4,
                ..Default::default()
            },
        ];
        let s4 = update_pinned_single_tiles_in_config_json(&s3, &tiles).expect("save free tiles");
        assert_dpapi_and_unknown_intact(&s4);
        let cfg4 = parse_host_config_json(&s4);
        assert_eq!(cfg4.pinned_single_tiles, tiles);
    }

    #[test]
    fn spatial_visual_patch_and_per_card_icon_size_roundtrip_losslessly() {
        let base = r##"{
  "Ai": {
    "Enabled": true,
    "ApiKey": "dpapi:AQAAANCMnd8BFdERjHoAwE/Cl+sBAAAA_KEEP_UNTOUCHED",
    "CustomUnknownFlag": 42
  },
  "SpatialFoldMaxAngle": 10.0,
  "BentoIconSize": 34,
  "Zones": [
    {
      "Id": "dev",
      "Name": "开发",
      "Accent": "#38BDF8",
      "StartCol": 0,
      "StartRow": 1,
      "Cols": 2,
      "Rows": 2,
      "AutoSize": true,
      "CustomPosition": false,
      "FutureZoneMeta": "preserve_me"
    }
  ],
  "PinnedSingleTiles": [
    {
      "Id": "tile_code",
      "Path": "C:\\Users\\Admin\\Desktop\\Code.lnk",
      "Wing": "left",
      "Col": 1,
      "Row": 2,
      "CustomLabel": "Code",
      "CustomIconPath": "",
      "Accent": "#38BDF8"
    }
  ]
}"##;

        let patch = SpatialVisualPatch {
            spatial_fold_enabled: Some(false),
            spatial_fold_mode: Some("trifold".into()),
            spatial_fold_max_angle: Some(21.5),
            spatial_fold_hover_flatten: Some(false),
            spatial_fold_flat_center_ratio: Some(0.24),
            spatial_fold_hover_flatten_ratio: Some(0.45),
            prismatic_rim_intensity: Some(0.62),
            bento_icon_size: Some(44),
            bento_label_font_size: Some(11.5),
            bento_card_corner_radius: Some(22),
            bento_card_opacity: Some(0.88),
            bento_magnetic_gap_px: Some(14),
            bento_show_magnetic_seams: Some(false),
            bento_show_card_headers: Some(false),
        };
        let patched = update_spatial_visual_settings_in_config_json(base, &patch)
            .expect("apply full spatial visual patch");
        assert_dpapi_and_unknown_intact(&patched);
        assert!(patched.contains("\"FutureZoneMeta\": \"preserve_me\""));

        let cfg = parse_host_config_json(&patched);
        assert!(!cfg.spatial_fold_enabled);
        assert_eq!(cfg.spatial_fold_mode, "trifold");
        assert_eq!(cfg.spatial_fold_max_angle, 21.5);
        assert!(!cfg.spatial_fold_hover_flatten);
        assert_eq!(cfg.spatial_fold_flat_center_ratio, 0.24);
        assert_eq!(cfg.spatial_fold_hover_flatten_ratio, 0.45);
        assert_eq!(cfg.prismatic_rim_intensity, 0.62);
        assert_eq!(cfg.bento_icon_size, 44);
        assert_eq!(cfg.bento_label_font_size, 11.5);
        assert_eq!(cfg.bento_card_corner_radius, 22);
        assert_eq!(cfg.bento_card_opacity, 0.88);
        assert_eq!(cfg.bento_magnetic_gap_px, 14);
        assert!(!cfg.bento_show_magnetic_seams);
        assert!(!cfg.bento_show_card_headers);

        // Partial patch should leave untouched fields intact
        let partial = SpatialVisualPatch {
            bento_icon_size: Some(99), // clamped to 52
            ..Default::default()
        };
        let patched2 = update_spatial_visual_settings_in_config_json(&patched, &partial)
            .expect("apply partial patch");
        let cfg2 = parse_host_config_json(&patched2);
        assert_eq!(cfg2.bento_icon_size, 52);
        assert_eq!(cfg2.spatial_fold_max_angle, 21.5);
        assert_eq!(cfg2.bento_card_opacity, 0.88);

        // Zone BentoIconSize update + reset + preservation across upsert_zone_in_config_json
        let z_set = update_zone_bento_icon_size_in_config_json(&patched2, "dev", 48)
            .expect("set zone bento icon size");
        assert!(z_set.contains("\"FutureZoneMeta\": \"preserve_me\""));
        assert_eq!(parse_host_config_json(&z_set).zones[0].bento_icon_size, 48);

        let mut zone_copy = parse_host_config_json(&z_set).zones[0].clone();
        zone_copy.name = "开发工作区".into();
        let z_upserted = upsert_zone_in_config_json(&z_set, &zone_copy).expect("upsert zone");
        assert_eq!(parse_host_config_json(&z_upserted).zones[0].bento_icon_size, 48);
        assert_eq!(parse_host_config_json(&z_upserted).zones[0].name, "开发工作区");

        let z_reset = update_zone_bento_icon_size_in_config_json(&z_upserted, "dev", 0)
            .expect("reset zone bento icon size");
        assert_eq!(parse_host_config_json(&z_reset).zones[0].bento_icon_size, 0);

        // Global BentoIconSize update must automatically zero out legacy per-zone BentoIconSize overrides
        let z_global_reset = update_spatial_visual_settings_in_config_json(
            &z_upserted,
            &SpatialVisualPatch {
                bento_icon_size: Some(36),
                ..Default::default()
            },
        )
        .expect("global icon size update zeroes zone overrides");
        let z_global_cfg = parse_host_config_json(&z_global_reset);
        assert_eq!(z_global_cfg.bento_icon_size, 36);
        assert_eq!(z_global_cfg.zones[0].bento_icon_size, 0);
        assert!(z_global_reset.contains("\"FutureZoneMeta\": \"preserve_me\""));

        // Pinned tile IconSize update by file_name, path, id, and reset
        let t_by_name = update_pinned_tile_icon_size_in_config_json(&z_reset, "Code.lnk", 18)
            .expect("set tile icon size by filename");
        assert_eq!(parse_host_config_json(&t_by_name).pinned_single_tiles[0].icon_size, 22);

        let t_by_id = update_pinned_tile_icon_size_in_config_json(&t_by_name, "tile_code", 46)
            .expect("set tile icon size by id");
        assert_eq!(parse_host_config_json(&t_by_id).pinned_single_tiles[0].icon_size, 46);

        let t_reset = update_pinned_tile_icon_size_in_config_json(
            &t_by_id,
            "c:/users/admin/desktop/code.lnk",
            0,
        )
        .expect("reset tile icon size by path");
        assert_eq!(parse_host_config_json(&t_reset).pinned_single_tiles[0].icon_size, 0);

        // Disk atomic roundtrip
        let unique = format!(
            "deskpilot_spatial_writer_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).expect("create temp dir");
        let cfg_path = dir.join("config.json");
        write_config_atomic(&cfg_path, base).expect("seed config");

        save_spatial_visual_settings_to_path(Some(&cfg_path), &patch).expect("disk save patch");
        save_zone_bento_icon_size_to_path(Some(&cfg_path), "dev", 38).expect("disk save zone icon");
        save_zone_bento_header_mode_to_path(Some(&cfg_path), "dev", "HIDE")
            .expect("disk save zone header mode");
        save_pinned_tile_icon_size_to_path(Some(&cfg_path), "Code.lnk", 42)
            .expect("disk save tile icon");

        let disk_raw = fs::read_to_string(&cfg_path).expect("read disk config");
        assert_dpapi_and_unknown_intact(&disk_raw);
        let disk_cfg = parse_host_config_json(&disk_raw);
        assert_eq!(disk_cfg.spatial_fold_max_angle, 21.5);
        assert_eq!(disk_cfg.bento_icon_size, 44);
        assert!(!disk_cfg.bento_show_card_headers);
        assert_eq!(disk_cfg.zones[0].bento_icon_size, 38);
        assert_eq!(disk_cfg.zones[0].bento_header_mode, "hide");
        assert_eq!(disk_cfg.pinned_single_tiles[0].icon_size, 42);

        // Unlocked BentoCols (0..=24) & BentoRows (0..=16) + BentoHeaderMode preserved across upsert
        let wide_spec = update_zone_bento_spec_in_config_json(
            &disk_raw, "dev", "free", 2, 1, 18, 12, "grid",
        )
        .expect("update wide bento spec");
        let wide_cfg = parse_host_config_json(&wide_spec);
        assert_eq!(wide_cfg.zones[0].bento_cols, 18);
        assert_eq!(wide_cfg.zones[0].bento_rows, 12);
        assert_eq!(wide_cfg.zones[0].bento_header_mode, "hide");

        let mut wide_zone = wide_cfg.zones[0].clone();
        wide_zone.bento_cols = 40;
        wide_zone.bento_rows = 30;
        let upserted_wide =
            upsert_zone_in_config_json(&wide_spec, &wide_zone).expect("upsert wide zone");
        let upserted_cfg = parse_host_config_json(&upserted_wide);
        assert_eq!(upserted_cfg.zones[0].bento_cols, 24);
        assert_eq!(upserted_cfg.zones[0].bento_rows, 16);
        assert_eq!(upserted_cfg.zones[0].bento_header_mode, "hide");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn free_canvas_coords_topbar_and_global_skin_writers_roundtrip_losslessly() {
        // 1. Zone FreeX/Y/W/H + fallback Bento + reset to null
        let s1 = update_zone_free_rect_in_config_json(
            SAMPLE_JSON,
            "dev",
            Some(123.45),
            Some(88.0),
            Some(360.24),
            Some(240.76),
            Some(("free", 5, 2, 4, 3)),
        )
        .expect("update zone free rect");
        assert_dpapi_and_unknown_intact(&s1);
        assert!(s1.contains("\"FutureZoneMeta\": \"preserve_me\""));
        let cfg1 = parse_host_config_json(&s1);
        assert!(cfg1.zones[0].custom_position);
        assert_eq!(cfg1.zones[0].free_x, Some(123.5));
        assert_eq!(cfg1.zones[0].free_y, Some(88.0));
        assert_eq!(cfg1.zones[0].free_w, Some(360.2));
        assert_eq!(cfg1.zones[0].free_h, Some(240.8));
        assert_eq!(cfg1.zones[0].bento_wing, "free");
        assert_eq!(cfg1.zones[0].bento_col, 5);
        assert_eq!(cfg1.zones[0].bento_row, 2);
        assert_eq!(cfg1.zones[0].bento_cols, 4);
        assert_eq!(cfg1.zones[0].bento_rows, 3);

        // Reset FreeX/Y/W/H to None (writes null)
        let s1_null = update_zone_free_rect_in_config_json(
            &s1,
            "dev",
            None,
            None,
            None,
            None,
            None,
        )
        .expect("reset zone free rect to null");
        assert!(s1_null.contains("\"FreeX\": null"));
        let cfg1_null = parse_host_config_json(&s1_null);
        assert_eq!(cfg1_null.zones[0].free_x, None);
        assert_eq!(cfg1_null.zones[0].free_y, None);
        assert_eq!(cfg1_null.zones[0].free_w, None);
        assert_eq!(cfg1_null.zones[0].free_h, None);

        // 2. PinnedSingleTiles FreeX/FreeY only written when Some
        let tiles = vec![
            PinnedSingleTileConfig {
                id: "t_free".into(),
                path: r"C:\Apps\Free.lnk".into(),
                wing: "free".into(),
                col: 1,
                row: 1,
                free_x: Some(410.5),
                free_y: Some(220.0),
                ..Default::default()
            },
            PinnedSingleTileConfig {
                id: "t_grid".into(),
                path: r"C:\Apps\Grid.lnk".into(),
                wing: "left".into(),
                col: 0,
                row: 0,
                free_x: None,
                free_y: None,
                ..Default::default()
            },
        ];
        let s2 = update_pinned_single_tiles_in_config_json(&s1, &tiles).expect("save tiles");
        assert_eq!(s2.matches("\"FreeX\":410.5").count(), 1);
        assert_eq!(s2.matches("\"FreeY\":220.0").count(), 1);
        let cfg2 = parse_host_config_json(&s2);
        assert_eq!(cfg2.pinned_single_tiles, tiles);

        // 3. TopSystemBar free pos + orientation
        let s3 = update_topbar_free_pos_in_config_json(&s2, Some(640.2), Some(18.5), Some("VERTICAL"))
            .expect("update topbar free pos");
        assert_dpapi_and_unknown_intact(&s3);
        let cfg3 = parse_host_config_json(&s3);
        assert_eq!(cfg3.top_system_bar.free_x, Some(640.2));
        assert_eq!(cfg3.top_system_bar.free_y, Some(18.5));
        assert_eq!(cfg3.top_system_bar.orientation, "vertical");

        // 4. GlobalSkin updates all sub-module skins without touching positions/sizes
        let s4 = update_global_skin_in_config_json(&s3, "obsidian").expect("update global skin");
        assert_dpapi_and_unknown_intact(&s4);
        let cfg4 = parse_host_config_json(&s4);
        assert_eq!(cfg4.global_skin, "obsidian");
        assert_eq!(cfg4.zone_frame_style, "obsidian");
        assert_eq!(cfg4.widgets.material_style, "obsidian");
        assert_eq!(cfg4.top_system_bar.skin, "obsidian");
        assert_eq!(cfg4.dock.style, "obsidian");
        assert_eq!(cfg4.dynamic_island.skin, "obsidian");
        assert_eq!(cfg4.radial_menu.material_style, "obsidian");
        assert_eq!(cfg4.clipboard_history.material_style, "obsidian");
        assert_eq!(cfg4.quick_search.material_style, "obsidian");
        // Verify positions/sizes stayed intact
        assert_eq!(cfg4.zones[0].free_x, Some(123.5));
        assert_eq!(cfg4.zones[0].free_w, Some(360.2));
        assert_eq!(cfg4.top_system_bar.free_x, Some(640.2));
        assert_eq!(cfg4.top_system_bar.orientation, "vertical");
        assert_eq!(cfg4.widgets.note_width, 264.0);
        assert_eq!(cfg4.widgets.note_height, 210.0);

        // 5. Disk atomic roundtrip for all three save_* helpers
        let unique = format!(
            "deskpilot_free_canvas_writer_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).expect("create temp dir");
        let cfg_path = dir.join("config.json");
        write_config_atomic(&cfg_path, SAMPLE_JSON).expect("seed config");

        save_zone_free_rect_to_config(
            &cfg_path,
            "dev",
            Some(95.0),
            Some(140.5),
            Some(420.0),
            Some(310.0),
            Some(("free", 2, 1, 3, 2)),
        )
        .expect("save zone free rect");
        save_topbar_free_pos_to_config(&cfg_path, Some(500.0), Some(20.0), Some("vertical"))
            .expect("save topbar free pos");
        save_global_skin_to_config(&cfg_path, "crystal").expect("save global skin");

        let disk_raw = fs::read_to_string(&cfg_path).expect("read disk config");
        assert_dpapi_and_unknown_intact(&disk_raw);
        let disk_cfg = parse_host_config_json(&disk_raw);
        assert_eq!(disk_cfg.zones[0].free_x, Some(95.0));
        assert_eq!(disk_cfg.zones[0].free_y, Some(140.5));
        assert_eq!(disk_cfg.zones[0].free_w, Some(420.0));
        assert_eq!(disk_cfg.zones[0].free_h, Some(310.0));
        assert_eq!(disk_cfg.top_system_bar.free_x, Some(500.0));
        assert_eq!(disk_cfg.top_system_bar.free_y, Some(20.0));
        assert_eq!(disk_cfg.top_system_bar.orientation, "vertical");
        assert_eq!(disk_cfg.global_skin, "crystal");
        assert_eq!(disk_cfg.zone_frame_style, "crystal");
        assert_eq!(disk_cfg.widgets.material_style, "crystal");
        assert_eq!(disk_cfg.top_system_bar.skin, "crystal");
        assert_eq!(disk_cfg.dock.style, "crystal");

        let _ = fs::remove_dir_all(&dir);
    }
}
