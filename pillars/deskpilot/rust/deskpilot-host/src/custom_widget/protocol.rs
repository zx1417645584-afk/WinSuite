//! Custom Widget JSON parser, manifest/meta models & QuickJS-NG sandbox runtime.

use super::*;

// --- Minimal Zero-Dependency JSON Parser ---

#[derive(Debug, Clone, PartialEq)]
pub enum JsonVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(Vec<(String, JsonVal)>),
}

impl JsonVal {
    pub fn get(&self, key: &str) -> Option<&JsonVal> {
        let JsonVal::Obj(pairs) = self else {
            return None;
        };
        pairs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JsonVal::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JsonVal::Num(n) => Some(*n),
            JsonVal::Str(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    }

    pub fn to_display_string(&self) -> String {
        match self {
            JsonVal::Null => String::new(),
            JsonVal::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            JsonVal::Num(n) => {
                if (n.fract()).abs() < 1e-6 {
                    format!("{:.0}", n)
                } else {
                    format!("{:.2}", n)
                }
            }
            JsonVal::Str(s) => s.clone(),
            JsonVal::Arr(a) => format!("[{}]", a.len()),
            JsonVal::Obj(_) => "{...}".to_string(),
        }
    }

    pub fn to_json_string(&self) -> String {
        match self {
            JsonVal::Null => "null".to_string(),
            JsonVal::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            JsonVal::Num(n) => {
                if n.is_finite() {
                    if (n.fract()).abs() < 1e-9 {
                        format!("{:.0}", n)
                    } else {
                        format!("{}", n)
                    }
                } else {
                    "0".to_string()
                }
            }
            JsonVal::Str(s) => format!("\"{}\"", escape_json_str(s)),
            JsonVal::Arr(arr) => {
                let parts: Vec<String> = arr.iter().map(|v| v.to_json_string()).collect();
                format!("[{}]", parts.join(","))
            }
            JsonVal::Obj(pairs) => {
                let parts: Vec<String> = pairs
                    .iter()
                    .map(|(k, v)| format!("\"{}\":{}", escape_json_str(k), v.to_json_string()))
                    .collect();
                format!("{{{}}}", parts.join(","))
            }
        }
    }
}

fn escape_json_str(s: &str) -> String {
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

pub fn parse_json_val(input: &str) -> Option<JsonVal> {
    let bytes = input.as_bytes();
    let mut pos = 0usize;
    parse_val_at(bytes, &mut pos)
}

fn skip_ws(b: &[u8], pos: &mut usize) {
    while *pos < b.len() {
        let c = b[*pos];
        if matches!(c, b' ' | b'\t' | b'\r' | b'\n') {
            *pos += 1;
        } else if *pos + 1 < b.len() && c == b'/' && b[*pos + 1] == b'/' {
            while *pos < b.len() && b[*pos] != b'\n' {
                *pos += 1;
            }
        } else {
            break;
        }
    }
}

fn parse_str_at(b: &[u8], pos: &mut usize) -> Option<String> {
    skip_ws(b, pos);
    if *pos >= b.len() || b[*pos] != b'"' {
        return None;
    }
    *pos += 1;
    let start = *pos;
    let mut out = String::new();
    let mut raw_slice_start = start;
    while *pos < b.len() {
        let ch = b[*pos];
        if ch == b'"' {
            if let Ok(s) = core::str::from_utf8(&b[raw_slice_start..*pos]) {
                out.push_str(s);
            }
            *pos += 1;
            return Some(out);
        }
        if ch == b'\\' {
            if let Ok(s) = core::str::from_utf8(&b[raw_slice_start..*pos]) {
                out.push_str(s);
            }
            *pos += 1;
            if *pos >= b.len() {
                return None;
            }
            match b[*pos] {
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' if *pos + 4 < b.len() => {
                    if let Ok(hex) = core::str::from_utf8(&b[*pos + 1..*pos + 5]) {
                        if let Ok(code) = u32::from_str_radix(hex, 16) {
                            if let Some(uc) = char::from_u32(code) {
                                out.push(uc);
                            }
                        }
                    }
                    *pos += 4;
                }
                other => out.push(other as char),
            }
            *pos += 1;
            raw_slice_start = *pos;
        } else {
            *pos += 1;
        }
    }
    None
}

fn parse_val_at(b: &[u8], pos: &mut usize) -> Option<JsonVal> {
    skip_ws(b, pos);
    if *pos >= b.len() {
        return None;
    }
    match b[*pos] {
        b'"' => parse_str_at(b, pos).map(JsonVal::Str),
        b'{' => {
            *pos += 1;
            let mut pairs = Vec::new();
            loop {
                skip_ws(b, pos);
                if *pos >= b.len() {
                    return None;
                }
                if b[*pos] == b'}' {
                    *pos += 1;
                    return Some(JsonVal::Obj(pairs));
                }
                let k = parse_str_at(b, pos)?;
                skip_ws(b, pos);
                if *pos >= b.len() || b[*pos] != b':' {
                    return None;
                }
                *pos += 1;
                let v = parse_val_at(b, pos)?;
                pairs.push((k, v));
                skip_ws(b, pos);
                if *pos < b.len() && b[*pos] == b',' {
                    *pos += 1;
                }
            }
        }
        b'[' => {
            *pos += 1;
            let mut arr = Vec::new();
            loop {
                skip_ws(b, pos);
                if *pos >= b.len() {
                    return None;
                }
                if b[*pos] == b']' {
                    *pos += 1;
                    return Some(JsonVal::Arr(arr));
                }
                let v = parse_val_at(b, pos)?;
                arr.push(v);
                skip_ws(b, pos);
                if *pos < b.len() && b[*pos] == b',' {
                    *pos += 1;
                }
            }
        }
        b't' if b[*pos..].starts_with(b"true") => {
            *pos += 4;
            Some(JsonVal::Bool(true))
        }
        b'f' if b[*pos..].starts_with(b"false") => {
            *pos += 5;
            Some(JsonVal::Bool(false))
        }
        b'n' if b[*pos..].starts_with(b"null") => {
            *pos += 4;
            Some(JsonVal::Null)
        }
        c if c == b'-' || c.is_ascii_digit() => {
            let start = *pos;
            *pos += 1;
            while *pos < b.len()
                && (b[*pos].is_ascii_digit()
                    || matches!(b[*pos], b'.' | b'e' | b'E' | b'+' | b'-'))
            {
                *pos += 1;
            }
            let s = core::str::from_utf8(&b[start..*pos]).ok()?;
            s.parse::<f64>().ok().map(JsonVal::Num)
        }
        _ => None,
    }
}

// --- Custom Widget Protocol Models ---

#[derive(Debug, Clone, Default)]
pub struct WidgetPermissions {
    pub system_stats: bool,
    pub clipboard_read: bool,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct WidgetNode {
    pub node_type: String,
    pub name: String,
    pub text: String,
    pub placeholder: String,
    pub submit_text: String,
    pub bind: String,
    pub label: String,
    pub unit: String,
    pub center_text: String,
    pub bind_center: String,
    pub action: String,
    pub payload: String,
    pub variant: String,
    pub align: String,
    pub weight: String,
    pub color: String,
    pub accent: String,
    pub bg: String,
    pub border: String,
    pub empty_text: String,
    pub size: f32,
    pub thickness: f32,
    pub value: f64,
    pub spacing: f32,
    pub padding: f32,
    pub radius: f32,
    pub height: f32,
    pub fill_opacity: f32,
    pub columns: usize,
    pub max_items: usize,
    pub values: Vec<f64>,
    pub child: Option<Box<WidgetNode>>,
    pub children: Vec<WidgetNode>,
}

impl WidgetNode {
    fn from_json(v: &JsonVal) -> Option<Self> {
        let str_f = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let num_f = |k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
        let raw_type = str_f("type").trim().to_ascii_lowercase();
        if raw_type.is_empty() {
            return None;
        }
        let node_type = match raw_type.as_str() {
            "column" | "col" | "vbox" | "stack" => "vstack",
            "row" | "hbox" => "hstack",
            "box" | "container" | "panel" | "section" => "card",
            "label" | "heading" | "title" | "paragraph" => "text",
            "tag" | "chip" | "pill" => "badge",
            "btn" => "button",
            "separator" | "line" | "hr" => "divider",
            "textbox" | "textinput" | "textfield" | "search" => "input",
            "editor" | "multiline" | "memo" | "note" => "textarea",
            other => other,
        }
        .to_string();
        let values = v
            .get("values")
            .and_then(|a| match a {
                JsonVal::Arr(arr) => Some(arr.iter().filter_map(|x| x.as_f64()).collect()),
                _ => None,
            })
            .unwrap_or_default();
        let child = v
            .get("child")
            .and_then(WidgetNode::from_json)
            .map(Box::new);
        let children = v
            .get("children")
            .and_then(|a| match a {
                JsonVal::Arr(arr) => Some(arr.iter().filter_map(WidgetNode::from_json).collect()),
                _ => None,
            })
            .unwrap_or_default();

        Some(Self {
            node_type,
            name: str_f("name"),
            text: str_f("text"),
            placeholder: str_f("placeholder"),
            submit_text: str_f("submitText"),
            bind: str_f("bind"),
            label: str_f("label"),
            unit: str_f("unit"),
            center_text: str_f("centerText"),
            bind_center: str_f("bindCenter"),
            action: str_f("action"),
            payload: str_f("payload"),
            variant: str_f("variant"),
            align: str_f("align"),
            weight: str_f("weight"),
            color: str_f("color"),
            accent: str_f("accent"),
            bg: str_f("bg"),
            border: str_f("border"),
            empty_text: str_f("emptyText"),
            size: num_f("size") as f32,
            thickness: num_f("thickness") as f32,
            value: num_f("value"),
            spacing: num_f("spacing") as f32,
            padding: num_f("padding") as f32,
            radius: num_f("radius") as f32,
            height: num_f("height") as f32,
            fill_opacity: num_f("fillOpacity") as f32,
            columns: (num_f("columns") as usize).clamp(1, 6),
            max_items: num_f("maxItems") as usize,
            values,
            child,
            children,
        })
    }
}

#[derive(Debug, Clone)]
pub struct CustomWidgetManifest {
    pub id: String,
    pub name: String,
    pub width: f64,
    pub height: f64,
    pub corner_radius: f64,
    pub refresh_seconds: i32,
    pub permissions: WidgetPermissions,
    pub layout: WidgetNode,
}

#[derive(Debug, Clone)]
pub struct CustomWidgetUserMeta {
    pub enabled: bool,
    pub pos_x: f64,
    pub pos_y: f64,
    pub grant_network: bool,
    pub grant_system_stats: bool,
    pub grant_clipboard_read: bool,
    pub storage_json: String,
    pub override_width: Option<u32>,
    pub override_height: Option<u32>,
}

impl Default for CustomWidgetUserMeta {
    fn default() -> Self {
        Self {
            enabled: false,
            pos_x: -1.0,
            pos_y: -1.0,
            grant_network: false,
            grant_system_stats: false,
            grant_clipboard_read: false,
            storage_json: "{}".to_string(),
            override_width: None,
            override_height: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CustomWidgetPackage {
    pub manifest: CustomWidgetManifest,
    pub logic_js: String,
    pub meta: CustomWidgetUserMeta,
    pub folder_path: PathBuf,
}

const RETIRED_IDS: &[&str] = &[
    "tpl_focus_pulse",
    "tpl_system_radar",
    "tpl_year_milestone",
    "tpl_habit_tracker",
    "tpl_zen_quote",
];

pub fn parse_manifest_json(json: &str) -> Option<CustomWidgetManifest> {
    let v = parse_json_val(json)?;
    let id = v.get("id")?.as_str()?.trim().to_string();
    if id.is_empty() || RETIRED_IDS.iter().any(|r| r.eq_ignore_ascii_case(&id)) {
        return None;
    }
    let name = v
        .get("name")
        .and_then(|x| x.as_str())
        .unwrap_or("AI 桌面工具")
        .to_string();
    let width = v
        .get("width")
        .and_then(|x| x.as_f64())
        .unwrap_or(280.0)
        .clamp(140.0, 680.0);
    let height = v
        .get("height")
        .and_then(|x| x.as_f64())
        .unwrap_or(160.0)
        .clamp(80.0, 560.0);
    let corner_radius = v
        .get("cornerRadius")
        .and_then(|x| x.as_f64())
        .unwrap_or(22.0)
        .clamp(8.0, 32.0);
    let refresh_seconds = v
        .get("refreshSeconds")
        .and_then(|x| x.as_f64())
        .unwrap_or(5.0)
        .clamp(0.0, 3600.0) as i32;
    let perms = v
        .get("permissions")
        .map(|p| WidgetPermissions {
            system_stats: p.get("systemStats").and_then(|x| x.as_bool()).unwrap_or(false),
            clipboard_read: p
                .get("clipboardRead")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
        })
        .unwrap_or_default();
    let layout = WidgetNode::from_json(v.get("layout")?)?;
    Some(CustomWidgetManifest {
        id,
        name,
        width,
        height,
        corner_radius,
        refresh_seconds,
        permissions: perms,
        layout,
    })
}

pub fn parse_user_meta_json(json: &str) -> CustomWidgetUserMeta {
    let mut meta = CustomWidgetUserMeta::default();
    let Some(v) = parse_json_val(json) else {
        return meta;
    };
    if let Some(b) = v.get("Enabled").and_then(|x| x.as_bool()) {
        meta.enabled = b;
    }
    if let Some(n) = v.get("PosX").and_then(|x| x.as_f64()) {
        meta.pos_x = n;
    }
    if let Some(n) = v.get("PosY").and_then(|x| x.as_f64()) {
        meta.pos_y = n;
    }
    if let Some(b) = v.get("GrantNetwork").and_then(|x| x.as_bool()) {
        meta.grant_network = b;
    }
    if let Some(b) = v.get("GrantSystemStats").and_then(|x| x.as_bool()) {
        meta.grant_system_stats = b;
    }
    if let Some(b) = v.get("GrantClipboardRead").and_then(|x| x.as_bool()) {
        meta.grant_clipboard_read = b;
    }
    if let Some(s) = v.get("StorageJson").and_then(|x| x.as_str()) {
        if !s.trim().is_empty() {
            meta.storage_json = s.to_string();
        }
    }
    if let Some(n) = v
        .get("OverrideWidth")
        .or_else(|| v.get("override_width"))
        .and_then(|x| x.as_f64())
    {
        if n.is_finite() && n > 0.0 {
            meta.override_width = Some((n.round() as u32).clamp(120, 720));
        }
    }
    if let Some(n) = v
        .get("OverrideHeight")
        .or_else(|| v.get("override_height"))
        .and_then(|x| x.as_f64())
    {
        if n.is_finite() && n > 0.0 {
            meta.override_height = Some((n.round() as u32).clamp(72, 600));
        }
    }
    meta
}

pub fn serialize_custom_widget_meta_json(meta: &CustomWidgetUserMeta) -> String {
    let mut out = format!(
        "{{\n  \"Enabled\": {},\n  \"PosX\": {:.0},\n  \"PosY\": {:.0},\n  \"GrantNetwork\": {},\n  \"GrantSystemStats\": {},\n  \"GrantClipboardRead\": {},\n  \"StorageJson\": \"{}\"",
        if meta.enabled { "true" } else { "false" },
        meta.pos_x,
        meta.pos_y,
        if meta.grant_network { "true" } else { "false" },
        if meta.grant_system_stats { "true" } else { "false" },
        if meta.grant_clipboard_read { "true" } else { "false" },
        escape_json_str(&meta.storage_json),
    );
    if let Some(w) = meta.override_width.filter(|&v| v > 0) {
        out.push_str(&format!(",\n  \"OverrideWidth\": {}", w.clamp(120, 720)));
    }
    if let Some(h) = meta.override_height.filter(|&v| v > 0) {
        out.push_str(&format!(",\n  \"OverrideHeight\": {}", h.clamp(72, 600)));
    }
    out.push_str("\n}");
    out
}

pub fn save_custom_widget_meta(pkg: &CustomWidgetPackage) -> bool {
    let meta_path = pkg.folder_path.join("meta.json");
    let json = serialize_custom_widget_meta_json(&pkg.meta);
    fs::write(meta_path, json).is_ok()
}

pub fn resolve_custom_widget_roots(explicit_root: Option<&Path>) -> Vec<PathBuf> {
    if let Some(p) = explicit_root {
        return vec![p.to_path_buf()];
    }
    let mut roots = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        let trimmed = appdata.trim();
        if !trimmed.is_empty() {
            let base = PathBuf::from(trimmed).join("DeskPilot");
            // Canonical folder shared by host, C#, BeautyView & Widget Studio.
            roots.push(base.join("custom-widgets"));
            // Legacy folder retained for backward compatibility.
            roots.push(base.join("data").join("custom-widgets"));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.join("data").join("custom-widgets"));
        }
    }
    roots
}

pub fn load_custom_widget_packages(explicit_root: Option<&Path>) -> Vec<CustomWidgetPackage> {
    let mut out = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for root in resolve_custom_widget_roots(explicit_root) {
        if !root.is_dir() {
            continue;
        }
        let Ok(rd) = fs::read_dir(&root) else {
            continue;
        };
        for ent in rd.flatten() {
            let dir = ent.path();
            if !dir.is_dir() {
                continue;
            }
            let man_path = dir.join("manifest.json");
            let Ok(man_raw) = fs::read_to_string(&man_path) else {
                continue;
            };
            let Some(manifest) = parse_manifest_json(&man_raw) else {
                continue;
            };
            if !seen_ids.insert(manifest.id.to_ascii_lowercase()) {
                continue;
            }
            let js_path = dir.join("logic.js");
            let logic_js = fs::read_to_string(js_path)
                .unwrap_or_else(|_| "function render(ctx){return {};}".to_string());
            let meta_path = dir.join("meta.json");
            let meta = fs::read_to_string(meta_path)
                .map(|m| parse_user_meta_json(&m))
                .unwrap_or_default();
            out.push(CustomWidgetPackage {
                manifest,
                logic_js,
                meta,
                folder_path: dir,
            });
        }
    }
    out
}

pub fn resolve_path<'a>(state: &'a JsonVal, path: &str) -> Option<&'a JsonVal> {
    if path.trim().is_empty() {
        return None;
    }
    let mut cur = state;
    for seg in path.trim().split('.') {
        cur = cur.get(seg)?;
    }
    Some(cur)
}

pub fn resolve_template(template: &str, state: &JsonVal) -> String {
    if !template.contains("{{") {
        return template.to_string();
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        if let Some(close) = after.find("}}") {
            let key = after[..close].trim();
            if let Some(v) = resolve_path(state, key) {
                out.push_str(&v.to_display_string());
            }
            rest = &after[close + 2..];
        } else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

pub fn build_context_json(manifest: &CustomWidgetManifest, meta: &CustomWidgetUserMeta) -> String {
    let mut st: SYSTEMTIME = unsafe { core::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    let unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let iso = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    );
    let storage = if meta.storage_json.trim().is_empty() {
        "{}"
    } else {
        meta.storage_json.trim()
    };

    let mut sys_part = String::new();
    if manifest.permissions.system_stats && meta.grant_system_stats {
        let snap = sample_telemetry_now();
        sys_part = format!(
            ",\"system\":{{\"cpu\":{},\"gpu\":{},\"mem\":{},\"netDownKbps\":{:.1},\"netUpKbps\":{:.1}}}",
            snap.cpu_percent, snap.gpu_percent, snap.mem_percent, snap.down_kbps, snap.up_kbps
        );
    }
    let mut clip_part = String::new();
    if manifest.permissions.clipboard_read && meta.grant_clipboard_read {
        let raw = read_system_clipboard_text().unwrap_or_default();
        let safe = if is_sensitive_text(&raw) {
            String::new()
        } else {
            raw.chars().take(240).collect()
        };
        clip_part = format!(",\"clipboard\":\"{}\"", escape_json_str(&safe));
    }

    format!(
        "{{\"now\":{{\"iso\":\"{}\",\"unix\":{},\"year\":{},\"month\":{},\"day\":{},\"hour\":{},\"minute\":{},\"second\":{},\"weekday\":{}}},\"widget\":{{\"id\":\"{}\",\"name\":\"{}\"}},\"storage\":{}{}{}}}",
        iso,
        unix,
        st.wYear,
        st.wMonth,
        st.wDay,
        st.wHour,
        st.wMinute,
        st.wSecond,
        st.wDayOfWeek,
        escape_json_str(&manifest.id),
        escape_json_str(&manifest.name),
        storage,
        sys_part,
        clip_part
    )
}

pub struct QjsWidgetRuntime {
    sandbox: QjsSandbox,
    loaded: bool,
    loaded_len: usize,
}

impl QjsWidgetRuntime {
    pub fn create() -> Option<Self> {
        let sandbox = QjsSandbox::create(6u32 << 20, 512u32 << 10)?;
        Some(Self {
            sandbox,
            loaded: false,
            loaded_len: 0,
        })
    }

    fn ensure_loaded(&mut self, logic_js: &str) -> Result<(), String> {
        let src = if logic_js.trim().is_empty() {
            "function render(ctx){return {};}"
        } else {
            logic_js
        };
        if self.loaded && self.loaded_len == src.len() {
            return Ok(());
        }
        let script = format!(
            "(function(){{ try {{ delete globalThis.eval; }} catch(e){{}} }})();\n{}",
            src
        );
        self.sandbox.eval(&script, 80)?;
        self.loaded = true;
        self.loaded_len = src.len();
        Ok(())
    }

    pub fn invoke_render(&mut self, logic_js: &str, ctx_json: &str) -> Result<String, String> {
        self.ensure_loaded(logic_js)?;
        let call = format!(
            "(function(){{ var __c = {}; if (typeof render === 'function') return render(__c); if (typeof onTick === 'function') return onTick(__c); return {{}}; }})()",
            if ctx_json.trim().is_empty() { "{}" } else { ctx_json }
        );
        let raw = self.sandbox.eval(&call, 80)?;
        Ok(if raw.trim().is_empty() || raw == "null" {
            "{}".to_string()
        } else {
            raw
        })
    }

    pub fn invoke_action(
        &mut self,
        logic_js: &str,
        action: &str,
        payload: &str,
        ctx_json: &str,
    ) -> Result<String, String> {
        self.ensure_loaded(logic_js)?;
        let call = format!(
            "(function(){{ var __c = {}; if (typeof onAction === 'function') return onAction(\"{}\", \"{}\", __c); if (typeof render === 'function') return {{ state: render(__c) }}; return {{}}; }})()",
            if ctx_json.trim().is_empty() { "{}" } else { ctx_json },
            escape_json_str(action),
            escape_json_str(payload)
        );
        let raw = self.sandbox.eval(&call, 80)?;
        Ok(if raw.trim().is_empty() || raw == "null" {
            "{}".to_string()
        } else {
            raw
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_widget_meta_legacy_parse_and_override_size_roundtrip() {
        let legacy_json = r#"{
            "Enabled": true,
            "PosX": 120,
            "PosY": 240,
            "GrantNetwork": false,
            "GrantSystemStats": true,
            "GrantClipboardRead": false,
            "StorageJson": "{\"count\":3}"
        }"#;
        let legacy = parse_user_meta_json(legacy_json);
        assert!(legacy.enabled);
        assert_eq!(legacy.pos_x, 120.0);
        assert_eq!(legacy.pos_y, 240.0);
        assert!(legacy.grant_system_stats);
        assert_eq!(legacy.storage_json, "{\"count\":3}");
        assert_eq!(legacy.override_width, None);
        assert_eq!(legacy.override_height, None);

        let legacy_out = serialize_custom_widget_meta_json(&legacy);
        assert!(!legacy_out.contains("OverrideWidth"));
        assert!(!legacy_out.contains("OverrideHeight"));

        let mut resized = legacy.clone();
        resized.override_width = Some(432);
        resized.override_height = Some(264);
        let serialized = serialize_custom_widget_meta_json(&resized);
        assert!(serialized.contains("\"OverrideWidth\": 432"));
        assert!(serialized.contains("\"OverrideHeight\": 264"));

        let reparsed = parse_user_meta_json(&serialized);
        assert_eq!(reparsed.override_width, Some(432));
        assert_eq!(reparsed.override_height, Some(264));
        assert_eq!(reparsed.pos_x, 120.0);
        assert_eq!(reparsed.storage_json, "{\"count\":3}");

        // Out-of-range values clamp cleanly; non-positive values are ignored
        let clamped = parse_user_meta_json(r#"{"OverrideWidth": 50, "OverrideHeight": 9999}"#);
        assert_eq!(clamped.override_width, Some(120));
        assert_eq!(clamped.override_height, Some(600));

        let ignored = parse_user_meta_json(r#"{"OverrideWidth": 0, "OverrideHeight": -12}"#);
        assert_eq!(ignored.override_width, None);
        assert_eq!(ignored.override_height, None);
    }
}
