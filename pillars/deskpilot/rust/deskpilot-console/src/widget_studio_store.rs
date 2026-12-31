//! Widget Studio Backend: Data Models, AI Prompt & 4-Stage Bundle Parser, Strict Manifest
//! Normalization & Validation, Real QuickJS Sandbox Dry-Run (`deskpilot-core::QjsSandbox`),
//! 1-Shot AI Self-Repair, Pure-Rust `.dpwidget` ZIP Import/Export (`flate2`), Lossless Disk CRUD,
//! and Resident Host IPC Sync.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::net::IpAddr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use deskpilot_core::QjsSandbox;
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::core::PCWSTR;

use crate::ai_store::{self, AiConfigSnapshot};
use crate::ipc_client;

// ============================================================================
// 1. Constants & Allowlists
// ============================================================================

pub const DEFAULT_FALLBACK_LOGIC_JS: &str = "function render(ctx) { return {}; }";

pub const ALLOWED_NODE_TYPES: &[&str] = &[
    "vstack",
    "hstack",
    "grid",
    "card",
    "spacer",
    "divider",
    "text",
    "metric",
    "badge",
    "progress",
    "ring",
    "sparkline",
    "button",
    "list",
    "input",
    "textarea",
];

pub const RETIRED_CUSTOM_WIDGET_IDS: [&str; 5] = [
    "tpl_focus_pulse",
    "tpl_system_radar",
    "tpl_year_milestone",
    "tpl_habit_tracker",
    "tpl_zen_quote",
];

const MAX_LAYOUT_NODES: usize = 120;
const MAX_LAYOUT_DEPTH: usize = 10;
const MAX_WIDGET_NAME_CHARS: usize = 40;
const MAX_WIDGET_ID_LEN: usize = 48;

const QJS_HEAP_BYTES: u32 = 6 << 20; // 6 MiB
const QJS_STACK_BYTES: u32 = 512 << 10; // 512 KiB
const QJS_TIMEOUT_MS: i32 = 80;

const AI_WIDGET_TIMEOUT_MS: u32 = 60_000;
const AI_WIDGET_TEMPERATURE: f64 = 0.25;
const AI_WIDGET_MAX_TOKENS: u32 = 4096;

const MAX_ZIP_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 32;
const MAX_ZIP_ENTRY_BYTES: usize = 512 * 1024;

// ============================================================================
// 2. Lenient Deserializers & Data Models
// ============================================================================

fn default_schema_version() -> u32 {
    1
}

fn default_widget_version() -> String {
    "1.0.0".to_string()
}

fn default_widget_width() -> f64 {
    280.0
}

fn default_widget_height() -> f64 {
    160.0
}

fn default_corner_radius() -> f64 {
    22.0
}

fn default_refresh_seconds() -> i32 {
    5
}

fn de_opt_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(deserializer)?;
    Ok(match val {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        Some(_) => None,
    })
}

fn parse_lenient_f64(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => {
            let trimmed = s.trim().trim_end_matches("px").trim();
            trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
        }
        Value::Array(arr) => arr.first().and_then(parse_lenient_f64),
        _ => None,
    }
}

fn de_opt_f64<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(deserializer)?;
    Ok(val.as_ref().and_then(parse_lenient_f64))
}

fn de_opt_u32<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(parse_lenient_f64)
        .filter(|&v| v >= 0.0 && v <= u32::MAX as f64)
        .map(|v| v.round() as u32))
}

fn de_opt_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(deserializer)?;
    Ok(match val {
        Some(Value::Bool(b)) => Some(b),
        Some(Value::Number(n)) => n.as_i64().map(|v| v != 0),
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "bold" => Some(true),
            "false" | "0" | "no" | "normal" => Some(false),
            _ => None,
        },
        _ => None,
    })
}

fn de_f64_or_default<'de, D>(deserializer: D, default: f64) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(parse_lenient_f64)
        .unwrap_or(default))
}

fn de_width<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    de_f64_or_default(deserializer, default_widget_width())
}

fn de_height<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    de_f64_or_default(deserializer, default_widget_height())
}

fn de_corner_radius<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    de_f64_or_default(deserializer, default_corner_radius())
}

fn de_refresh_seconds<'de, D>(deserializer: D) -> Result<i32, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(parse_lenient_f64)
        .map(|v| v.round() as i32)
        .unwrap_or_else(default_refresh_seconds))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WidgetPermissions {
    pub network: bool,
    pub allowed_domains: Vec<String>,
    pub system_stats: bool,
    pub clipboard_read: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WidgetNode {
    #[serde(rename = "type", default)]
    pub node_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub bind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub bg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub accent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_f64")]
    pub size: Option<f64>,
    #[serde(
        rename = "fontSize",
        alias = "font_size",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_f64"
    )]
    pub font_size: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_bool")]
    pub bold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub weight: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub align: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_f64")]
    pub gap: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_f64")]
    pub padding: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_f64")]
    pub radius: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_u32")]
    pub columns: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_f64")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_f64")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub payload: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_string")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child: Option<Box<WidgetNode>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<WidgetNode>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_f64")]
    pub flex: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_f64")]
    pub width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_f64")]
    pub height: Option<f64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetManifest {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default = "default_widget_version")]
    pub version: String,
    #[serde(default = "default_widget_width", deserialize_with = "de_width")]
    pub width: f64,
    #[serde(default = "default_widget_height", deserialize_with = "de_height")]
    pub height: f64,
    #[serde(default = "default_corner_radius", deserialize_with = "de_corner_radius")]
    pub corner_radius: f64,
    #[serde(
        default = "default_refresh_seconds",
        deserialize_with = "de_refresh_seconds"
    )]
    pub refresh_seconds: i32,
    #[serde(default)]
    pub permissions: WidgetPermissions,
    pub layout: WidgetNode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct WidgetMeta {
    pub enabled: bool,
    pub pos_x: f64,
    pub pos_y: f64,
    pub grant_network: bool,
    pub grant_system_stats: bool,
    pub grant_clipboard_read: bool,
    pub storage_json: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub override_width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub override_height: Option<u32>,
}

impl Default for WidgetMeta {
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

#[derive(Debug, Clone, PartialEq)]
pub struct CustomWidgetPackage {
    pub id: String,
    pub dir: PathBuf,
    pub manifest: WidgetManifest,
    pub manifest_json: String,
    pub logic_js: String,
    pub meta: WidgetMeta,
    pub modified_unix: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DryRunPreviewResult {
    pub manifest: WidgetManifest,
    pub normalized_manifest_json: String,
    pub logic_js: String,
    pub state: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AiWidgetGenerateResult {
    pub preview: DryRunPreviewResult,
    pub self_repaired: bool,
}

// ============================================================================
// 3. AI Prompt & 4-Stage Bundle Parser
// ============================================================================

pub fn build_ai_system_prompt() -> String {
    r#"你是 DeskPilot 原生液态玻璃桌面组件（Liquid Glass Custom Widget）生成器。
所有桌面组件均在纯原生 Direct2D 液态玻璃画布中渲染，逻辑运行于隔离的 QuickJS ES2020 沙箱中。

【严格输出格式】
优先直接输出单个合法 JSON 对象（不要额外废话，也可用 markdown 代码块包裹）：
{
  "manifest": {
    "schemaVersion": 1,
    "id": "my_widget_id",
    "name": "组件显示名称",
    "description": "简短中文说明",
    "author": "AI Studio",
    "version": "1.0.0",
    "width": 300,
    "height": 180,
    "cornerRadius": 22,
    "refreshSeconds": 5,
    "permissions": {
      "network": false,
      "allowedDomains": [],
      "systemStats": false,
      "clipboardRead": false
    },
    "layout": { "type": "vstack", "gap": 8, "padding": 14, "children": [] }
  },
  "logicJs": "function render(ctx) { return { title: 'Hello' }; }"
}

【唯一允许的 16 种声明式节点类型】
容器类：vstack, hstack, grid, card, spacer, divider
展示类：text, metric, badge, progress, ring, sparkline, list
交互类：button, input, textarea

【数据绑定与输入交互协议】
1. 文本插值使用 {{key}} 或 {{nested.key}}，数值/数组绑定使用 "bind": "key"。
2. input / textarea 节点必须提供唯一 "name"（如 "note"、"task"）。
3. button 节点通过 "action" 触发回调，通过 "payload": "@<name>"（或 "@input" 引用首个输入框）携带用户输入值，发送给 onAction(action, payload, ctx)。
4. 视觉风格适配深色半透明液态玻璃：文字以高对比浅色为主（#FFFFFF / #D0D8E8），卡片背景使用微透明黑/白（rgba(255,255,255,0.06)）。

【QuickJS ES2020 沙箱红线】
1. 严禁使用浏览器或 Node API：无 DOM、无 window、无 document、无 fetch、无 XMLHttpRequest、无 require、无 import、无 eval、无 Function、无 setTimeout。
2. 必须定义 function render(ctx) 返回纯 JSON 对象（作为 UI state）。
3. 如含按钮/输入框交互，定义 function onAction(action, payload, ctx) 并返回 { state: {...}, storage: {...} } 以持久化状态。
4. ctx 结构：{ now: { iso, unix, year, month, day, hour, minute, second, weekday }, widget: { id, name }, storage: {...}, system?: { cpu, gpu, mem, netDownKbps, netUpKbps }, clipboard?: "" }。

【尺寸与安全约束】
- id 匹配 ^[a-z0-9][a-z0-9_-]{1,47}$，name 不超过 40 字。
- width ∈ [140, 680]，height ∈ [80, 560]，cornerRadius ∈ [8, 32]，refreshSeconds ∈ [0, 3600]。
- 布局节点总数 ≤ 120，嵌套深度 ≤ 10。
- 非必要不申请权限；若 permissions.network 为 false，allowedDomains 必须为空数组；严禁填写 localhost、*.local、*.internal 或 IP 地址。"#
        .to_string()
}

pub fn build_web_ai_user_prompt(idea: &str) -> String {
    let clean_idea = idea.trim();
    format!(
        "{sys}\n\n---\n请根据以下需求生成一个可直接导入 DeskPilot Widget Studio 的原生液态玻璃组件（完整输出包含 manifest 与 logicJs 的 JSON，或分别输出 ```json 和 ```javascript 代码块）：\n\n用户需求：{idea}",
        sys = build_ai_system_prompt(),
        idea = if clean_idea.is_empty() {
            "一个简洁高质感的深色液态玻璃番茄钟与待办卡片"
        } else {
            clean_idea
        }
    )
}

fn strip_reasoning_tags(raw: &str) -> String {
    let mut s = raw.trim_start_matches('\u{FEFF}').to_string();
    loop {
        let lower = s.to_ascii_lowercase();
        let Some(start) = lower.find("<think>") else {
            break;
        };
        if let Some(rel_end) = lower[start + 7..].find("</think>") {
            let end = start + 7 + rel_end + 8;
            s.replace_range(start..end, "");
        } else {
            s.truncate(start);
            break;
        }
    }
    s.trim().to_string()
}

fn try_extract_combined_wrapper(val: &Value) -> Option<(String, String)> {
    let obj = val.as_object()?;
    let manifest_val = obj
        .get("manifest")
        .or_else(|| obj.get("Manifest"))
        .or_else(|| obj.get("manifestJson"))
        .or_else(|| obj.get("manifest_json"))?;

    let manifest_json = match manifest_val {
        Value::Object(_) => serde_json::to_string_pretty(manifest_val).ok()?,
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.to_string()
        }
        _ => return None,
    };

    let logic_js = obj
        .get("logicJs")
        .or_else(|| obj.get("logic_js"))
        .or_else(|| obj.get("LogicJs"))
        .or_else(|| obj.get("logic"))
        .or_else(|| obj.get("js"))
        .or_else(|| obj.get("script"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_FALLBACK_LOGIC_JS)
        .to_string();

    Some((manifest_json, logic_js))
}

#[derive(Debug, Clone)]
struct CodeFence {
    lang: String,
    body: String,
}

fn extract_markdown_fences(text: &str) -> Vec<CodeFence> {
    let mut fences = Vec::new();
    let mut in_fence = false;
    let mut current_lang = String::new();
    let mut current_lines: Vec<&str> = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if !in_fence {
            if let Some(rest) = trimmed.strip_prefix("```") {
                in_fence = true;
                current_lang = rest
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                current_lines.clear();
            }
        } else if trimmed.starts_with("```") {
            let body = current_lines.join("\n").trim().to_string();
            if !body.is_empty() {
                fences.push(CodeFence {
                    lang: current_lang.clone(),
                    body,
                });
            }
            in_fence = false;
            current_lang.clear();
            current_lines.clear();
        } else {
            current_lines.push(line);
        }
    }

    if in_fence && !current_lines.is_empty() {
        let body = current_lines.join("\n").trim().to_string();
        if !body.is_empty() {
            fences.push(CodeFence {
                lang: current_lang,
                body,
            });
        }
    }

    fences
}

fn extract_balanced_json_objects(text: &str) -> Vec<(usize, usize, String)> {
    let bytes = text.as_bytes();
    let mut results = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        let start = i;
        let mut depth = 0i32;
        let mut in_str = false;
        let mut escape = false;
        let mut j = i;
        let mut matched_end = None;

        while j < bytes.len() {
            let b = bytes[j];
            if in_str {
                if escape {
                    escape = false;
                } else if b == b'\\' {
                    escape = true;
                } else if b == b'"' {
                    in_str = false;
                }
            } else {
                match b {
                    b'"' => in_str = true,
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            matched_end = Some(j + 1);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            j += 1;
        }

        if let Some(end) = matched_end {
            let slice = &text[start..end];
            if serde_json::from_str::<Value>(slice).is_ok() {
                results.push((start, end, slice.to_string()));
                i = end;
                continue;
            }
        }
        i += 1;
    }

    results
}

fn extract_unfenced_js(text: &str) -> Option<String> {
    let markers = [
        "function render",
        "function onAction",
        "function onTick",
        "const render =",
        "let render =",
        "var render =",
    ];
    let earliest = markers
        .iter()
        .filter_map(|m| text.find(m))
        .min()?;

    let candidate = &text[earliest..];
    // Trim off any trailing markdown fence or prose separator if present.
    let end = candidate
        .find("\n```")
        .unwrap_or(candidate.len());
    let cleaned = candidate[..end].trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_string())
    }
}

fn looks_like_js_code(body: &str) -> bool {
    body.contains("function render")
        || body.contains("function onTick")
        || body.contains("function onAction")
        || body.contains("render(")
        || body.contains("onAction(")
}

/// Parses raw AI output into `(manifest_json, logic_js)` through 4 progressive stages:
/// 1. Combined JSON wrapper (`{"manifest": ..., "logicJs": ...}`)
/// 2. Markdown fenced code blocks (`json` + `javascript`/`js`)
/// 3. Balanced-brace JSON object containing `"layout"`
/// 4. Unfenced `function render(...)` extraction, with safe fallback `"function render(ctx) { return {}; }"`.
pub fn try_parse_ai_generated_bundle(raw: &str) -> Result<(String, String), String> {
    let cleaned = strip_reasoning_tags(raw);
    if cleaned.is_empty() {
        return Err("AI 返回内容为空，未能解析出组件配置。".to_string());
    }

    // Stage 1: Direct combined JSON wrapper
    if let Ok(val) = serde_json::from_str::<Value>(&cleaned) {
        if let Some(pair) = try_extract_combined_wrapper(&val) {
            return Ok(pair);
        }
        if val.as_object().is_some_and(|m| m.contains_key("layout")) {
            let manifest_json = serde_json::to_string_pretty(&val)
                .map_err(|e| format!("序列化 manifest 失败: {e}"))?;
            return Ok((manifest_json, DEFAULT_FALLBACK_LOGIC_JS.to_string()));
        }
    }

    // Stage 2: Markdown fenced code blocks
    let fences = extract_markdown_fences(&cleaned);
    let mut fenced_manifest: Option<String> = None;
    let mut fenced_js: Option<String> = None;

    for fence in &fences {
        let is_json_lang = matches!(fence.lang.as_str(), "json" | "jsonc" | "manifest" | "");
        let is_js_lang = matches!(
            fence.lang.as_str(),
            "js" | "javascript" | "es2020" | "mjs" | "ts" | "logic"
        );

        if is_json_lang && fence.body.trim_start().starts_with('{') {
            if let Ok(val) = serde_json::from_str::<Value>(&fence.body) {
                if let Some(pair) = try_extract_combined_wrapper(&val) {
                    return Ok(pair);
                }
                if fenced_manifest.is_none()
                    && val.as_object().is_some_and(|m| m.contains_key("layout"))
                {
                    fenced_manifest = Some(fence.body.clone());
                    continue;
                }
            }
        }

        if fenced_js.is_none() && (is_js_lang || (fence.lang.is_empty() && looks_like_js_code(&fence.body))) {
            fenced_js = Some(fence.body.clone());
        }
    }

    if let Some(manifest_json) = fenced_manifest {
        let js = fenced_js
            .or_else(|| extract_unfenced_js(&cleaned))
            .unwrap_or_else(|| DEFAULT_FALLBACK_LOGIC_JS.to_string());
        return Ok((manifest_json, js));
    }

    // Stage 3: Balanced-brace JSON containing "manifest" wrapper or "layout"
    let json_objects = extract_balanced_json_objects(&cleaned);
    for (_, _, candidate) in &json_objects {
        if let Ok(val) = serde_json::from_str::<Value>(candidate) {
            if let Some(pair) = try_extract_combined_wrapper(&val) {
                return Ok(pair);
            }
        }
    }

    for (start, end, candidate) in &json_objects {
        if let Ok(val) = serde_json::from_str::<Value>(candidate) {
            if val.as_object().is_some_and(|m| m.contains_key("layout")) {
                // Stage 4: Unfenced JS outside the manifest JSON, or fenced JS, or fallback
                let mut rest = String::with_capacity(cleaned.len());
                rest.push_str(&cleaned[..*start]);
                rest.push('\n');
                rest.push_str(&cleaned[*end..]);
                let js = fenced_js
                    .or_else(|| extract_unfenced_js(&rest))
                    .unwrap_or_else(|| DEFAULT_FALLBACK_LOGIC_JS.to_string());
                return Ok((candidate.clone(), js));
            }
        }
    }

    Err("未能从文本中解析出包含 \"layout\" 的有效 manifest.json。".to_string())
}

// ============================================================================
// 4. Normalization & Strict Safety Validation
// ============================================================================

#[inline]
pub fn is_retired_widget_id(id: &str) -> bool {
    let trimmed = id.trim();
    RETIRED_CUSTOM_WIDGET_IDS
        .iter()
        .any(|retired| trimmed.eq_ignore_ascii_case(retired))
}

/// Validates widget ID strictly matches `^[a-z0-9][a-z0-9_-]{1,47}$` and is not retired.
pub fn is_valid_widget_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() < 2 || bytes.len() > MAX_WIDGET_ID_LEN {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    if !bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return false;
    }
    !is_retired_widget_id(id)
}

fn normalize_widget_id(raw: &str, fallback_name: &str) -> Result<String, String> {
    let seed = if raw.trim().is_empty() {
        fallback_name.trim()
    } else {
        raw.trim()
    };

    let mut out = String::with_capacity(seed.len().min(MAX_WIDGET_ID_LEN));
    for ch in seed.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            out.push(lower);
        } else if matches!(ch, '_' | '-' | ' ' | '.') {
            if !out.is_empty() && !out.ends_with('_') && !out.ends_with('-') {
                out.push(if ch == '-' { '-' } else { '_' });
            }
        }
        if out.len() >= MAX_WIDGET_ID_LEN {
            break;
        }
    }

    let trimmed = out.trim_matches(|c| c == '_' || c == '-').to_string();
    let mut normalized = if trimmed.is_empty() {
        "custom_widget".to_string()
    } else if trimmed.len() == 1 {
        format!("{trimmed}_w")
    } else {
        trimmed
    };

    if normalized.len() > MAX_WIDGET_ID_LEN {
        normalized.truncate(MAX_WIDGET_ID_LEN);
    }

    if is_retired_widget_id(&normalized) {
        normalized = format!("{normalized}_custom");
        if normalized.len() > MAX_WIDGET_ID_LEN {
            normalized.truncate(MAX_WIDGET_ID_LEN);
        }
    }

    if !is_valid_widget_id(&normalized) {
        return Err(format!("无效的组件 ID: '{raw}'"));
    }
    Ok(normalized)
}

fn map_node_type_alias(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "column" | "col" | "vbox" | "stack" => "vstack".to_string(),
        "row" | "hbox" => "hstack".to_string(),
        "box" | "container" | "panel" | "section" => "card".to_string(),
        "label" | "heading" | "title" | "paragraph" => "text".to_string(),
        "tag" | "chip" | "pill" => "badge".to_string(),
        "btn" => "button".to_string(),
        "separator" | "line" | "hr" => "divider".to_string(),
        "textbox" | "textinput" | "textfield" | "search" => "input".to_string(),
        "editor" | "multiline" | "memo" | "note" => "textarea".to_string(),
        other => other.to_string(),
    }
}

fn normalize_and_validate_node(
    node: &mut WidgetNode,
    depth: usize,
    node_count: &mut usize,
) -> Result<(), String> {
    if depth > MAX_LAYOUT_DEPTH {
        return Err(format!(
            "布局树嵌套深度超出安全上限（最大 {MAX_LAYOUT_DEPTH} 层）。"
        ));
    }
    *node_count += 1;
    if *node_count > MAX_LAYOUT_NODES {
        return Err(format!(
            "布局节点数量超出安全上限（最多 {MAX_LAYOUT_NODES} 个节点）。"
        ));
    }

    let mapped = map_node_type_alias(&node.node_type);
    if !ALLOWED_NODE_TYPES.contains(&mapped.as_str()) {
        return Err(format!("不支持的组件节点类型: '{}'", node.node_type));
    }
    node.node_type = mapped;

    if let Some(cols) = node.columns {
        node.columns = Some(cols.clamp(1, 6));
    }

    if let Some(child) = node.child.as_deref_mut() {
        normalize_and_validate_node(child, depth + 1, node_count)?;
    }
    for child in &mut node.children {
        normalize_and_validate_node(child, depth + 1, node_count)?;
    }

    Ok(())
}

/// Validates an external HTTPS allowlist domain strictly.
/// Rejects `localhost`, `*.local`, `*.internal`, raw IP literals, paths (`/`), ports (`:`),
/// and domains missing `.`.
pub fn is_safe_allowed_domain(raw: &str) -> bool {
    let d = raw.trim().to_ascii_lowercase();
    if d.is_empty() || d.len() > 253 {
        return false;
    }
    if d.contains('/')
        || d.contains('\\')
        || d.contains(':')
        || d.contains('@')
        || d.contains('?')
        || d.contains('#')
        || d.chars().any(char::is_whitespace)
    {
        return false;
    }
    if !d.contains('.') || d.starts_with('.') || d.ends_with('.') || d.contains("..") {
        return false;
    }
    if d == "localhost"
        || d.ends_with(".localhost")
        || d.ends_with(".local")
        || d.ends_with(".internal")
        || d.ends_with(".lan")
        || d.ends_with(".home.arpa")
    {
        return false;
    }
    let unbracketed = d.trim_start_matches('[').trim_end_matches(']');
    if unbracketed.parse::<IpAddr>().is_ok() {
        return false;
    }
    // Reject all-numeric / hex-encoded IPv4 literals (e.g., 127.1 or 0x7f.0.0.1)
    let labels: Vec<&str> = d.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    if labels
        .iter()
        .all(|lbl| lbl.chars().all(|c| c.is_ascii_digit()))
    {
        return false;
    }
    for label in &labels {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return false;
        }
    }
    // Top-level label cannot be pure digits
    if let Some(tld) = labels.last() {
        if tld.len() < 2 || tld.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    true
}

pub fn normalize_and_validate_manifest(
    manifest_json: &str,
) -> Result<(WidgetManifest, String), String> {
    let trimmed = manifest_json.trim_start_matches('\u{FEFF}').trim();
    if trimmed.is_empty() {
        return Err("manifest.json 内容为空。".to_string());
    }

    let raw_val: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("manifest.json 解析失败: {e}"))?;
    let Some(root_obj) = raw_val.as_object() else {
        return Err("manifest.json 根节点必须是 JSON 对象。".to_string());
    };
    if !root_obj.contains_key("layout") {
        return Err("manifest.json 缺少必需字段 \"layout\"。".to_string());
    }

    let mut manifest: WidgetManifest = serde_json::from_value(raw_val)
        .map_err(|e| format!("manifest.json 结构无效: {e}"))?;

    if manifest.schema_version == 0 {
        manifest.schema_version = 1;
    }
    if manifest.version.trim().is_empty() {
        manifest.version = default_widget_version();
    } else {
        manifest.version = manifest.version.trim().to_string();
    }

    manifest.id = normalize_widget_id(&manifest.id, &manifest.name)?;

    let raw_name = manifest.name.trim();
    manifest.name = if raw_name.is_empty() {
        manifest.id.clone()
    } else {
        raw_name.chars().take(MAX_WIDGET_NAME_CHARS).collect()
    };
    manifest.description = manifest.description.trim().to_string();
    manifest.author = manifest.author.trim().to_string();

    manifest.width = if manifest.width.is_finite() {
        manifest.width.clamp(140.0, 680.0)
    } else {
        default_widget_width()
    };
    manifest.height = if manifest.height.is_finite() {
        manifest.height.clamp(80.0, 560.0)
    } else {
        default_widget_height()
    };
    manifest.corner_radius = if manifest.corner_radius.is_finite() {
        manifest.corner_radius.clamp(8.0, 32.0)
    } else {
        default_corner_radius()
    };
    manifest.refresh_seconds = manifest.refresh_seconds.clamp(0, 3600);

    if !manifest.permissions.network {
        manifest.permissions.allowed_domains.clear();
    } else {
        let mut clean_domains = Vec::new();
        let mut seen = HashSet::new();
        for raw_domain in &manifest.permissions.allowed_domains {
            let d = raw_domain.trim().to_ascii_lowercase();
            if !is_safe_allowed_domain(&d) {
                return Err(format!(
                    "不允许的网络白名单域名: '{}'（禁止 localhost、内网后缀、IP、路径或端口）",
                    raw_domain.trim()
                ));
            }
            if seen.insert(d.clone()) {
                clean_domains.push(d);
            }
        }
        manifest.permissions.allowed_domains = clean_domains;
    }

    let mut node_count = 0usize;
    normalize_and_validate_node(&mut manifest.layout, 1, &mut node_count)?;

    let normalized_json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("序列化规范化 manifest.json 失败: {e}"))?;
    Ok((manifest, normalized_json))
}

// ============================================================================
// 5. Real QuickJS Sandbox Dry-Run (`deskpilot-core::QjsSandbox`)
// ============================================================================

fn build_mock_ctx_json(manifest: &WidgetManifest, storage: &Value) -> String {
    let st = unsafe { GetLocalTime() };
    let unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let iso = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    );

    let mut root = Map::new();
    root.insert(
        "now".to_string(),
        json!({
            "iso": iso,
            "unix": unix,
            "year": st.wYear,
            "month": st.wMonth,
            "day": st.wDay,
            "hour": st.wHour,
            "minute": st.wMinute,
            "second": st.wSecond,
            "weekday": st.wDayOfWeek,
        }),
    );
    root.insert(
        "widget".to_string(),
        json!({
            "id": manifest.id,
            "name": manifest.name,
        }),
    );
    root.insert(
        "storage".to_string(),
        if storage.is_object() {
            storage.clone()
        } else {
            json!({})
        },
    );
    if manifest.permissions.system_stats {
        root.insert(
            "system".to_string(),
            json!({
                "cpu": 24,
                "gpu": 18,
                "mem": 46,
                "netDownKbps": 128.4,
                "netUpKbps": 32.6,
            }),
        );
    }
    if manifest.permissions.clipboard_read {
        root.insert(
            "clipboard".to_string(),
            Value::String("DeskPilot Preview".to_string()),
        );
    }

    Value::Object(root).to_string()
}

fn create_hardened_sandbox(logic_js: &str) -> Result<QjsSandbox, String> {
    let sandbox = QjsSandbox::create(QJS_HEAP_BYTES, QJS_STACK_BYTES)
        .ok_or_else(|| "初始化 QuickJS 沙箱失败。".to_string())?;
    let src = if logic_js.trim().is_empty() {
        DEFAULT_FALLBACK_LOGIC_JS
    } else {
        logic_js
    };
    let bootstrap = format!(
        "(function(){{ try {{ delete globalThis.eval; }} catch(e){{}} }})();\n{src}"
    );
    sandbox
        .eval(&bootstrap, QJS_TIMEOUT_MS)
        .map_err(|e| format!("logic.js 沙箱加载失败: {e}"))?;
    Ok(sandbox)
}

fn parse_qjs_object_result(raw: &str, context_label: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" || trimmed == "undefined" {
        return Ok(Value::Object(Map::new()));
    }
    let val: Value = serde_json::from_str(trimmed)
        .map_err(|e| format!("{context_label} 返回值不是合法 JSON: {e}"))?;
    if val.is_object() {
        Ok(val)
    } else {
        Err(format!("{context_label} 必须返回 JSON 对象。"))
    }
}

/// Validates and normalizes `manifest_json`, then executes `logic_js` inside a real
/// `deskpilot-core::QjsSandbox` (6 MiB heap, 512 KiB stack, 80ms timeout, `eval` deleted)
/// and invokes `render(mockCtx)` (fallback `onTick(mockCtx)`).
pub fn validate_and_dry_run(
    manifest_json: &str,
    logic_js: &str,
) -> Result<DryRunPreviewResult, String> {
    let (manifest, normalized_manifest_json) = normalize_and_validate_manifest(manifest_json)?;
    let normalized_js = if logic_js.trim().is_empty() {
        DEFAULT_FALLBACK_LOGIC_JS.to_string()
    } else {
        logic_js.trim().to_string()
    };

    let sandbox = create_hardened_sandbox(&normalized_js)?;
    let ctx_json = build_mock_ctx_json(&manifest, &json!({}));
    let invoke = format!(
        "(function(){{ var __c = {ctx_json}; if (typeof render === 'function') return render(__c); if (typeof onTick === 'function') return onTick(__c); return {{}}; }})()"
    );
    let raw_state = sandbox
        .eval(&invoke, QJS_TIMEOUT_MS)
        .map_err(|e| format!("render(ctx) 沙箱预演失败: {e}"))?;
    sandbox.run_gc();

    let state = parse_qjs_object_result(&raw_state, "render(ctx)")?;
    Ok(DryRunPreviewResult {
        manifest,
        normalized_manifest_json,
        logic_js: normalized_js,
        state,
    })
}

/// Executes `onAction(action, payload, ctx)` inside a real QuickJS sandbox so interactive
/// preview buttons and inputs work live inside Widget Studio.
pub fn dry_run_action(
    manifest: &WidgetManifest,
    logic_js: &str,
    storage: &mut Value,
    action: &str,
    payload: &str,
) -> Result<Value, String> {
    let sandbox = create_hardened_sandbox(logic_js)?;
    let ctx_json = build_mock_ctx_json(manifest, storage);
    let action_json =
        serde_json::to_string(action).map_err(|e| format!("序列化 action 失败: {e}"))?;
    let payload_json =
        serde_json::to_string(payload).map_err(|e| format!("序列化 payload 失败: {e}"))?;

    let invoke = format!(
        "(function(){{ var __c = {ctx_json}; if (typeof onAction === 'function') return onAction({action_json}, {payload_json}, __c); if (typeof render === 'function') return {{ state: render(__c) }}; if (typeof onTick === 'function') return {{ state: onTick(__c) }}; return {{}}; }})()"
    );
    let raw = sandbox
        .eval(&invoke, QJS_TIMEOUT_MS)
        .map_err(|e| format!("onAction 沙箱执行失败: {e}"))?;

    let parsed = parse_qjs_object_result(&raw, "onAction")?;
    let mut storage_updated = false;
    if let Some(next_storage) = parsed.get("storage") {
        if next_storage.is_object() {
            *storage = next_storage.clone();
            storage_updated = true;
        }
    }

    let final_state = if let Some(state_val) = parsed.get("state") {
        if state_val.is_object() {
            state_val.clone()
        } else {
            return Err("onAction 返回的 state 字段必须是 JSON 对象。".to_string());
        }
    } else if storage_updated
        && parsed
            .as_object()
            .is_some_and(|m| m.len() == 1 && m.contains_key("storage"))
    {
        // Storage-only return: re-run render(ctx) with the updated storage.
        let next_ctx_json = build_mock_ctx_json(manifest, storage);
        let rerender = format!(
            "(function(){{ var __c = {next_ctx_json}; if (typeof render === 'function') return render(__c); if (typeof onTick === 'function') return onTick(__c); return {{}}; }})()"
        );
        let raw_next = sandbox
            .eval(&rerender, QJS_TIMEOUT_MS)
            .map_err(|e| format!("动作后重新渲染失败: {e}"))?;
        parse_qjs_object_result(&raw_next, "render(ctx)")?
    } else {
        parsed
    };

    sandbox.run_gc();
    Ok(final_state)
}

// ============================================================================
// 6. AI Generation with 1-Shot Automatic Self-Repair
// ============================================================================

fn extract_chat_completion_content(resp_body: &str) -> Result<String, String> {
    let parsed: Value = serde_json::from_str(resp_body)
        .map_err(|e| format!("解析 AI 接口响应 JSON 失败: {e}"))?;
    let content = parsed
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if content.is_empty() {
        return Err("AI 未返回有效内容。".to_string());
    }
    Ok(content)
}

fn call_ai_widget_completion(
    ai: &AiConfigSnapshot,
    messages: Value,
    cancel: &AtomicBool,
) -> Result<String, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("已取消 AI 生成。".to_string());
    }
    let url = ai_store::resolve_chat_completions_url(&ai.base_url);
    let model = if ai.model.trim().is_empty() {
        ai_store::DEFAULT_AI_MODEL
    } else {
        ai.model.trim()
    };
    let bearer = if ai.api_key_plain.trim().is_empty() {
        None
    } else {
        Some(ai.api_key_plain.trim())
    };
    let body = json!({
        "model": model,
        "messages": messages,
        "temperature": AI_WIDGET_TEMPERATURE,
        "max_tokens": AI_WIDGET_MAX_TOKENS,
        "stream": false,
    })
    .to_string();

    let resp = ai_store::http_post_json(&url, bearer, &body, AI_WIDGET_TIMEOUT_MS, Some(cancel))?;
    extract_chat_completion_content(&resp)
}

/// Generates a custom widget via the configured AI endpoint, runs strict manifest validation +
/// real QuickJS dry-run, and performs 1 automatic self-repair round if Stage 1 fails.
pub fn generate_widget_with_ai(
    ai: &AiConfigSnapshot,
    prompt: &str,
    cancel: &AtomicBool,
) -> Result<AiWidgetGenerateResult, String> {
    let user_prompt = prompt.trim();
    if user_prompt.is_empty() {
        return Err("请输入组件创意描述。".to_string());
    }
    if cancel.load(Ordering::Acquire) {
        return Err("已取消 AI 生成。".to_string());
    }
    if ai_store::requires_api_key(&ai.base_url) && ai.api_key_plain.trim().is_empty() {
        return Err("尚未配置 AI API Key，请先在设置页填写后重试。".to_string());
    }

    let sys_prompt = build_ai_system_prompt();

    // Stage 1: Initial generation
    let raw_stage1 = call_ai_widget_completion(
        ai,
        json!([
            { "role": "system", "content": &sys_prompt },
            { "role": "user", "content": user_prompt }
        ]),
        cancel,
    )?;

    let stage1_err = match try_parse_ai_generated_bundle(&raw_stage1)
        .and_then(|(man, js)| validate_and_dry_run(&man, &js))
    {
        Ok(preview) => {
            return Ok(AiWidgetGenerateResult {
                preview,
                self_repaired: false,
            });
        }
        Err(err) => err,
    };

    if cancel.load(Ordering::Acquire) {
        return Err("已取消 AI 生成。".to_string());
    }

    // Stage 2: 1-shot automatic self-repair
    let truncated_raw: String = raw_stage1.chars().take(6000).collect();
    let repair_prompt = format!(
        "你刚才生成的 DeskPilot 组件在严格校验或 QuickJS 沙箱预演时失败。\n\
         【错误信息】\n{stage1_err}\n\n\
         【你的上次输出】\n{truncated_raw}\n\n\
         请严格修复上述错误，仅输出单个合法 JSON 对象 {{\"manifest\": {{...}}, \"logicJs\": \"...\"}}。\
         确保所有 layout 节点均在 16 种允许类型内，无 eval/DOM/window/fetch，且 render(ctx) 在 80ms 内返回纯 JSON 对象。"
    );

    let raw_stage2 = call_ai_widget_completion(
        ai,
        json!([
            { "role": "system", "content": &sys_prompt },
            { "role": "user", "content": user_prompt },
            { "role": "assistant", "content": truncated_raw },
            { "role": "user", "content": repair_prompt }
        ]),
        cancel,
    )?;

    let (man2, js2) = try_parse_ai_generated_bundle(&raw_stage2)
        .map_err(|e| format!("AI 自动修复后仍无法解析组件包：{e}"))?;
    let preview = validate_and_dry_run(&man2, &js2)
        .map_err(|e| format!("AI 自动修复后沙箱校验仍未通过：{e}"))?;

    Ok(AiWidgetGenerateResult {
        preview,
        self_repaired: true,
    })
}

// ============================================================================
// 7. Pure-Rust `.dpwidget` ZIP Import / Export (`flate2`)
// ============================================================================

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn write_u16_le(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn write_u32_le(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let slice = bytes.get(off..off + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn build_zip_bytes(entries: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    struct CdRecord {
        name: Vec<u8>,
        method: u16,
        crc: u32,
        comp_len: u32,
        uncomp_len: u32,
        local_off: u32,
    }

    let mut out = Vec::new();
    let mut cd_records = Vec::with_capacity(entries.len());

    for &(name, raw_data) in entries {
        let name_bytes = name.as_bytes();
        let uncomp_len = u32::try_from(raw_data.len())
            .map_err(|_| format!("ZIP 条目过大: {name}"))?;
        let crc = crc32_ieee(raw_data);

        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(raw_data)
            .map_err(|e| format!("压缩 {name} 失败: {e}"))?;
        let deflated = encoder
            .finish()
            .map_err(|e| format!("完成压缩 {name} 失败: {e}"))?;

        let (method, payload): (u16, &[u8]) = if deflated.len() < raw_data.len() {
            (8, &deflated)
        } else {
            (0, raw_data)
        };
        let comp_len = u32::try_from(payload.len())
            .map_err(|_| format!("ZIP 压缩条目过大: {name}"))?;
        let local_off = u32::try_from(out.len())
            .map_err(|_| "ZIP 偏移超出 32 位上限".to_string())?;

        // Local File Header (PK\x03\x04)
        write_u32_le(&mut out, 0x0403_4B50);
        write_u16_le(&mut out, 20); // version needed 2.0
        write_u16_le(&mut out, 0x0800); // UTF-8 filename flag
        write_u16_le(&mut out, method);
        write_u16_le(&mut out, 0); // mod time
        write_u16_le(&mut out, 0x0021); // mod date (1980-01-01)
        write_u32_le(&mut out, crc);
        write_u32_le(&mut out, comp_len);
        write_u32_le(&mut out, uncomp_len);
        write_u16_le(&mut out, name_bytes.len() as u16);
        write_u16_le(&mut out, 0); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(payload);

        cd_records.push(CdRecord {
            name: name_bytes.to_vec(),
            method,
            crc,
            comp_len,
            uncomp_len,
            local_off,
        });
    }

    let cd_offset = u32::try_from(out.len())
        .map_err(|_| "ZIP 中央目录偏移超出上限".to_string())?;

    for rec in &cd_records {
        // Central Directory Header (PK\x01\x02)
        write_u32_le(&mut out, 0x0201_4B50);
        write_u16_le(&mut out, 20); // version made by
        write_u16_le(&mut out, 20); // version needed
        write_u16_le(&mut out, 0x0800); // UTF-8 flag
        write_u16_le(&mut out, rec.method);
        write_u16_le(&mut out, 0);
        write_u16_le(&mut out, 0x0021);
        write_u32_le(&mut out, rec.crc);
        write_u32_le(&mut out, rec.comp_len);
        write_u32_le(&mut out, rec.uncomp_len);
        write_u16_le(&mut out, rec.name.len() as u16);
        write_u16_le(&mut out, 0); // extra
        write_u16_le(&mut out, 0); // comment
        write_u16_le(&mut out, 0); // disk start
        write_u16_le(&mut out, 0); // internal attrs
        write_u32_le(&mut out, 0); // external attrs
        write_u32_le(&mut out, rec.local_off);
        out.extend_from_slice(&rec.name);
    }

    let cd_size = u32::try_from(out.len() - cd_offset as usize)
        .map_err(|_| "ZIP 中央目录体积超出上限".to_string())?;

    // End of Central Directory Record (PK\x05\x06)
    write_u32_le(&mut out, 0x0605_4B50);
    write_u16_le(&mut out, 0); // disk number
    write_u16_le(&mut out, 0); // cd start disk
    write_u16_le(&mut out, cd_records.len() as u16);
    write_u16_le(&mut out, cd_records.len() as u16);
    write_u32_le(&mut out, cd_size);
    write_u32_le(&mut out, cd_offset);
    write_u16_le(&mut out, 0); // comment len

    Ok(out)
}

fn is_safe_zip_entry_name(name: &str) -> bool {
    if name.is_empty()
        || name.contains('\0')
        || name.contains(':')
        || name.starts_with('/')
        || name.starts_with('\\')
    {
        return false;
    }
    for seg in name.split(['/', '\\']) {
        if seg == ".." {
            return false;
        }
    }
    true
}

fn find_zip_eocd(data: &[u8]) -> Option<usize> {
    if data.len() < 22 {
        return None;
    }
    let min_pos = data.len().saturating_sub(22 + 65_535);
    let mut pos = data.len() - 22;
    loop {
        if read_u32_le(data, pos) == Some(0x0605_4B50) {
            let comment_len = read_u16_le(data, pos + 20)? as usize;
            if pos + 22 + comment_len == data.len() {
                return Some(pos);
            }
        }
        if pos == min_pos {
            break;
        }
        pos -= 1;
    }
    None
}

/// Exports `pkg` (`manifest.json` + `logic.js`) to a standard `.dpwidget` ZIP archive using `flate2`.
pub fn export_dpwidget_zip(pkg: &CustomWidgetPackage, dest_zip: &Path) -> Result<(), String> {
    let manifest_bytes = if pkg.manifest_json.trim().is_empty() {
        serde_json::to_string_pretty(&pkg.manifest)
            .map_err(|e| format!("序列化 manifest.json 失败: {e}"))?
    } else {
        pkg.manifest_json.clone()
    };
    let logic_bytes = if pkg.logic_js.trim().is_empty() {
        DEFAULT_FALLBACK_LOGIC_JS
    } else {
        pkg.logic_js.as_str()
    };

    let zip_bytes = build_zip_bytes(&[
        ("manifest.json", manifest_bytes.as_bytes()),
        ("logic.js", logic_bytes.as_bytes()),
    ])?;

    if let Some(parent) = dest_zip.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建导出目录失败 {}: {e}", parent.display()))?;
        }
    }

    atomic_write_bytes(dest_zip, &zip_bytes)
}

/// Imports and safely validates a `.dpwidget` ZIP archive (max 32 entries, rejects Zip-Slip `..`,
/// max 512 KiB per entry, verifies CRC-32, validates manifest & runs QuickJS dry-run).
/// Never enables the widget or grants permissions automatically.
pub fn import_dpwidget_zip(src_zip: &Path) -> Result<DryRunPreviewResult, String> {
    let meta = fs::metadata(src_zip)
        .map_err(|e| format!("无法读取压缩包 {}: {e}", src_zip.display()))?;
    if meta.len() > MAX_ZIP_FILE_BYTES {
        return Err(format!(
            "压缩包体积超出上限（最大 {} MiB）。",
            MAX_ZIP_FILE_BYTES / (1024 * 1024)
        ));
    }

    let data = fs::read(src_zip)
        .map_err(|e| format!("读取 .dpwidget 文件失败 {}: {e}", src_zip.display()))?;
    let eocd_pos = find_zip_eocd(&data)
        .ok_or_else(|| "无效的 .dpwidget 压缩包：未找到 ZIP 结束目录记录。".to_string())?;

    let entry_count = read_u16_le(&data, eocd_pos + 10)
        .ok_or_else(|| "ZIP 目录计数无效。".to_string())? as usize;
    if entry_count == 0 {
        return Err("无效的 .dpwidget 压缩包：不包含任何文件。".to_string());
    }
    if entry_count > MAX_ZIP_ENTRIES {
        return Err(format!(
            "安全拒绝：.dpwidget 条目数 ({entry_count}) 超过上限 ({MAX_ZIP_ENTRIES})。"
        ));
    }

    let cd_size = read_u32_le(&data, eocd_pos + 12)
        .ok_or_else(|| "ZIP 中央目录大小无效。".to_string())? as usize;
    let cd_offset = read_u32_le(&data, eocd_pos + 16)
        .ok_or_else(|| "ZIP 中央目录偏移无效。".to_string())? as usize;
    let cd_end = cd_offset
        .checked_add(cd_size)
        .filter(|&end| end <= eocd_pos)
        .ok_or_else(|| "ZIP 中央目录越界。".to_string())?;

    let mut manifest_json: Option<String> = None;
    let mut manifest_is_root = false;
    let mut logic_js: Option<String> = None;
    let mut logic_is_root = false;

    let mut cursor = cd_offset;
    for _ in 0..entry_count {
        if cursor + 46 > cd_end || read_u32_le(&data, cursor) != Some(0x0201_4B50) {
            return Err("ZIP 中央目录头损坏。".to_string());
        }
        let method = read_u16_le(&data, cursor + 10).unwrap_or(u16::MAX);
        let expected_crc = read_u32_le(&data, cursor + 16).unwrap_or(0);
        let comp_size = read_u32_le(&data, cursor + 20).unwrap_or(0) as usize;
        let uncomp_size = read_u32_le(&data, cursor + 24).unwrap_or(0) as usize;
        let name_len = read_u16_le(&data, cursor + 28).unwrap_or(0) as usize;
        let extra_len = read_u16_le(&data, cursor + 30).unwrap_or(0) as usize;
        let comment_len = read_u16_le(&data, cursor + 32).unwrap_or(0) as usize;
        let local_off = read_u32_le(&data, cursor + 42).unwrap_or(0) as usize;

        let name_start = cursor + 46;
        let name_end = name_start + name_len;
        let next_cursor = name_end + extra_len + comment_len;
        if next_cursor > cd_end {
            return Err("ZIP 条目元数据越界。".to_string());
        }
        let entry_name = std::str::from_utf8(&data[name_start..name_end])
            .map_err(|_| "ZIP 条目文件名不是有效 UTF-8。".to_string())?;
        if !is_safe_zip_entry_name(entry_name) {
            return Err(format!(
                "安全拒绝：检测到非法路径条目（Zip-Slip 风险）'{entry_name}'。"
            ));
        }

        cursor = next_cursor;

        // Skip directory entries
        if entry_name.ends_with('/') || entry_name.ends_with('\\') {
            continue;
        }

        if uncomp_size > MAX_ZIP_ENTRY_BYTES {
            return Err(format!(
                "安全拒绝：条目 '{entry_name}' 解压体积超出 512 KiB 上限。"
            ));
        }

        let norm_name = entry_name.replace('\\', "/");
        let file_name = norm_name.rsplit('/').next().unwrap_or(&norm_name);
        let is_root = !norm_name.contains('/');
        let is_manifest = file_name.eq_ignore_ascii_case("manifest.json");
        let is_logic = file_name.eq_ignore_ascii_case("logic.js");
        if !is_manifest && !is_logic {
            continue;
        }

        if local_off + 30 > data.len() || read_u32_le(&data, local_off) != Some(0x0403_4B50) {
            return Err(format!("ZIP 本地文件头损坏: '{entry_name}'。"));
        }
        let lfh_name_len = read_u16_le(&data, local_off + 26).unwrap_or(0) as usize;
        let lfh_extra_len = read_u16_le(&data, local_off + 28).unwrap_or(0) as usize;
        let payload_start = local_off + 30 + lfh_name_len + lfh_extra_len;
        let payload_end = payload_start
            .checked_add(comp_size)
            .filter(|&e| e <= data.len())
            .ok_or_else(|| format!("ZIP 压缩载荷越界: '{entry_name}'。"))?;
        let compressed = &data[payload_start..payload_end];

        let decoded: Vec<u8> = match method {
            0 => {
                if compressed.len() > MAX_ZIP_ENTRY_BYTES {
                    return Err(format!(
                        "安全拒绝：条目 '{entry_name}' 体积超出 512 KiB 上限。"
                    ));
                }
                compressed.to_vec()
            }
            8 => {
                let mut decoder = DeflateDecoder::new(compressed).take(MAX_ZIP_ENTRY_BYTES as u64 + 1);
                let mut buf = Vec::with_capacity(uncomp_size.min(MAX_ZIP_ENTRY_BYTES));
                decoder
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("解压条目 '{entry_name}' 失败: {e}"))?;
                if buf.len() > MAX_ZIP_ENTRY_BYTES {
                    return Err(format!(
                        "安全拒绝：条目 '{entry_name}' 实际解压体积超出 512 KiB 上限。"
                    ));
                }
                buf
            }
            other => {
                return Err(format!(
                    "不支持的 ZIP 压缩算法 ({other})，仅支持 Store/Deflate。"
                ));
            }
        };

        let actual_crc = crc32_ieee(&decoded);
        if actual_crc != expected_crc {
            return Err(format!("ZIP 条目 '{entry_name}' CRC-32 校验失败。"));
        }

        let text = String::from_utf8(decoded)
            .map_err(|_| format!("条目 '{entry_name}' 不是有效的 UTF-8 文本。"))?;

        if is_manifest && (manifest_json.is_none() || (is_root && !manifest_is_root)) {
            manifest_json = Some(text);
            manifest_is_root = is_root;
        } else if is_logic && (logic_js.is_none() || (is_root && !logic_is_root)) {
            logic_js = Some(text);
            logic_is_root = is_root;
        }
    }

    let man_raw = manifest_json
        .ok_or_else(|| "无效的 .dpwidget 压缩包：缺少 manifest.json。".to_string())?;
    let js_raw = logic_js
        .ok_or_else(|| "无效的 .dpwidget 压缩包：缺少 logic.js。".to_string())?;

    validate_and_dry_run(&man_raw, &js_raw)
}

// ============================================================================
// 8. Package Disk CRUD & Resident Host IPC Sync
// ============================================================================

/// Canonical custom widgets directory shared across `deskpilot-host`, `BeautyView`, and
/// Widget Studio: `%APPDATA%\DeskPilot\custom-widgets`.
pub fn custom_widgets_root() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let trimmed = appdata.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join("DeskPilot")
                .join("custom-widgets");
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            return exe_dir.join("data").join("custom-widgets");
        }
    }
    PathBuf::from("data").join("custom-widgets")
}

fn read_json_object(path: &Path) -> Option<Map<String, Value>> {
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

fn parse_widget_meta_from_map(map: &Map<String, Value>) -> WidgetMeta {
    let mut meta = WidgetMeta::default();
    if let Some(b) = map
        .get("Enabled")
        .or_else(|| map.get("enabled"))
        .and_then(Value::as_bool)
    {
        meta.enabled = b;
    }
    if let Some(n) = map
        .get("PosX")
        .or_else(|| map.get("posX"))
        .and_then(parse_lenient_f64)
    {
        meta.pos_x = n;
    }
    if let Some(n) = map
        .get("PosY")
        .or_else(|| map.get("posY"))
        .and_then(parse_lenient_f64)
    {
        meta.pos_y = n;
    }
    if let Some(b) = map
        .get("GrantNetwork")
        .or_else(|| map.get("grantNetwork"))
        .and_then(Value::as_bool)
    {
        meta.grant_network = b;
    }
    if let Some(b) = map
        .get("GrantSystemStats")
        .or_else(|| map.get("grantSystemStats"))
        .and_then(Value::as_bool)
    {
        meta.grant_system_stats = b;
    }
    if let Some(b) = map
        .get("GrantClipboardRead")
        .or_else(|| map.get("grantClipboardRead"))
        .and_then(Value::as_bool)
    {
        meta.grant_clipboard_read = b;
    }
    if let Some(s) = map
        .get("StorageJson")
        .or_else(|| map.get("storageJson"))
        .and_then(Value::as_str)
    {
        if !s.trim().is_empty() {
            meta.storage_json = s.to_string();
        }
    }
    if let Some(n) = map
        .get("OverrideWidth")
        .or_else(|| map.get("override_width"))
        .and_then(parse_lenient_f64)
    {
        if n > 0.0 {
            meta.override_width = Some((n.round() as u32).clamp(120, 720));
        }
    }
    if let Some(n) = map
        .get("OverrideHeight")
        .or_else(|| map.get("override_height"))
        .and_then(parse_lenient_f64)
    {
        if n > 0.0 {
            meta.override_height = Some((n.round() as u32).clamp(72, 600));
        }
    }
    meta
}

fn file_mtime_unix(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Scans `root` for custom widget packages (`manifest.json` + `logic.js`), skipping retired
/// `tpl_*` IDs and sorting by modification time descending, then `id` ascending.
pub fn scan_packages_in(root: &Path) -> Vec<CustomWidgetPackage> {
    let Ok(rd) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut packages = Vec::new();
    let mut seen_ids = HashSet::new();

    for entry in rd.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let folder_name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .trim();
        if folder_name.is_empty() || is_retired_widget_id(folder_name) {
            continue;
        }

        let manifest_path = dir.join("manifest.json");
        let logic_path = dir.join("logic.js");
        if !manifest_path.is_file() || !logic_path.is_file() {
            continue;
        }

        let Ok(manifest_raw) = fs::read_to_string(&manifest_path) else {
            continue;
        };
        let Ok(logic_js) = fs::read_to_string(&logic_path) else {
            continue;
        };
        let Ok((manifest, normalized_json)) = normalize_and_validate_manifest(&manifest_raw) else {
            continue;
        };
        if is_retired_widget_id(&manifest.id) || !seen_ids.insert(manifest.id.to_ascii_lowercase())
        {
            continue;
        }

        let meta_path = dir.join("meta.json");
        let meta = read_json_object(&meta_path)
            .map(|m| parse_widget_meta_from_map(&m))
            .unwrap_or_default();

        let modified_unix = file_mtime_unix(&manifest_path).max(file_mtime_unix(&logic_path));
        packages.push(CustomWidgetPackage {
            id: manifest.id.clone(),
            dir,
            manifest,
            manifest_json: normalized_json,
            logic_js,
            meta,
            modified_unix,
        });
    }

    packages.sort_by(|a, b| {
        b.modified_unix
            .cmp(&a.modified_unix)
            .then_with(|| a.id.cmp(&b.id))
    });
    packages
}

pub fn scan_packages() -> Vec<CustomWidgetPackage> {
    let primary = custom_widgets_root();
    let mut pkgs = scan_packages_in(&primary);
    if pkgs.is_empty() {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(exe_dir) = exe.parent() {
                let fallback = exe_dir.join("data").join("custom-widgets");
                if fallback != primary && fallback.is_dir() {
                    pkgs = scan_packages_in(&fallback);
                }
            }
        }
    }
    pkgs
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
    .map_err(|e| format!("MoveFileExW 失败: {e}"))
}

fn atomic_write_bytes(dst: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp_path = append_path_suffix(dst, ".tmp");
    fs::write(&tmp_path, bytes)
        .map_err(|e| format!("写入临时文件 {} 失败: {e}", tmp_path.display()))?;

    if let Err(win_err) = atomic_replace_windows(&tmp_path, dst) {
        if let Err(copy_err) = fs::copy(&tmp_path, dst) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "替换 {} 失败: {win_err}; 回退复制失败: {copy_err}",
                dst.display()
            ));
        }
        let _ = fs::remove_file(&tmp_path);
    }
    Ok(())
}

/// Atomically saves `manifest.json`, `logic.js`, and losslessly-patched `meta.json` under `root/<id>`.
/// Preserves existing `PosX`, `PosY`, `OverrideWidth`, `OverrideHeight`, `StorageJson`, and unknown
/// fields in `meta.json` when `meta_patch` leaves them at default sentinel values.
pub fn save_package_in(
    root: &Path,
    manifest_json: &str,
    logic_js: &str,
    meta_patch: &WidgetMeta,
) -> Result<CustomWidgetPackage, String> {
    let (manifest, normalized_manifest_json) = normalize_and_validate_manifest(manifest_json)?;
    let clean_js = if logic_js.trim().is_empty() {
        DEFAULT_FALLBACK_LOGIC_JS.to_string()
    } else {
        logic_js.to_string()
    };

    let dir = root.join(&manifest.id);
    fs::create_dir_all(&dir)
        .map_err(|e| format!("无法创建组件目录 {}: {e}", dir.display()))?;

    let manifest_path = dir.join("manifest.json");
    let logic_path = dir.join("logic.js");
    let meta_path = dir.join("meta.json");

    atomic_write_bytes(&manifest_path, normalized_manifest_json.as_bytes())?;
    atomic_write_bytes(&logic_path, clean_js.as_bytes())?;

    // Lossless patch over existing meta.json
    let existing = read_json_object(&meta_path);
    let mut map = existing.clone().unwrap_or_default();

    map.insert("Enabled".to_string(), Value::Bool(meta_patch.enabled));
    map.insert(
        "GrantNetwork".to_string(),
        Value::Bool(meta_patch.grant_network),
    );
    map.insert(
        "GrantSystemStats".to_string(),
        Value::Bool(meta_patch.grant_system_stats),
    );
    map.insert(
        "GrantClipboardRead".to_string(),
        Value::Bool(meta_patch.grant_clipboard_read),
    );

    // Preserve PosX / PosY unless explicitly provided (>= 0) or absent
    if meta_patch.pos_x >= 0.0 || !map.contains_key("PosX") {
        let px = if meta_patch.pos_x.is_finite() {
            meta_patch.pos_x.round()
        } else {
            -1.0
        };
        map.insert("PosX".to_string(), json!(px as i64));
    }
    if meta_patch.pos_y >= 0.0 || !map.contains_key("PosY") {
        let py = if meta_patch.pos_y.is_finite() {
            meta_patch.pos_y.round()
        } else {
            -1.0
        };
        map.insert("PosY".to_string(), json!(py as i64));
    }

    // Preserve OverrideWidth / OverrideHeight unless explicitly supplied (> 0)
    if let Some(w) = meta_patch.override_width.filter(|&v| v > 0) {
        map.insert("OverrideWidth".to_string(), json!(w.clamp(120, 720)));
    }
    if let Some(h) = meta_patch.override_height.filter(|&v| v > 0) {
        map.insert("OverrideHeight".to_string(), json!(h.clamp(72, 600)));
    }

    // Preserve non-empty existing StorageJson if patch carries default "{}"
    let patch_storage = meta_patch.storage_json.trim();
    let existing_storage = map
        .get("StorageJson")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let should_preserve_existing_storage = !existing_storage.is_empty()
        && existing_storage != "{}"
        && (patch_storage.is_empty() || patch_storage == "{}");
    if !should_preserve_existing_storage {
        let next_storage = if patch_storage.is_empty() {
            "{}"
        } else {
            patch_storage
        };
        map.insert(
            "StorageJson".to_string(),
            Value::String(next_storage.to_string()),
        );
    }

    let meta_payload = serde_json::to_string_pretty(&Value::Object(map.clone()))
        .map_err(|e| format!("序列化 meta.json 失败: {e}"))?;
    atomic_write_bytes(&meta_path, meta_payload.as_bytes())?;

    let merged_meta = parse_widget_meta_from_map(&map);
    let modified_unix = file_mtime_unix(&manifest_path).max(file_mtime_unix(&logic_path));

    Ok(CustomWidgetPackage {
        id: manifest.id.clone(),
        dir,
        manifest,
        manifest_json: normalized_manifest_json,
        logic_js: clean_js,
        meta: merged_meta,
        modified_unix,
    })
}

pub fn save_package(
    manifest_json: &str,
    logic_js: &str,
    meta_patch: &WidgetMeta,
) -> Result<CustomWidgetPackage, String> {
    let root = custom_widgets_root();
    save_package_in(&root, manifest_json, logic_js, meta_patch)
}

pub fn delete_package_in(root: &Path, id: &str) -> Result<(), String> {
    if !is_valid_widget_id(id) {
        return Err(format!("拒绝删除非法组件 ID: '{id}'"));
    }
    let dir = root.join(id);
    if !dir.is_dir() {
        return Err(format!("组件目录不存在: {}", dir.display()));
    }
    fs::remove_dir_all(&dir).map_err(|e| format!("删除组件目录失败 {}: {e}", dir.display()))
}

pub fn delete_package(id: &str) -> Result<(), String> {
    let root = custom_widgets_root();
    delete_package_in(&root, id)
}

/// Notifies resident `deskpilot-host` to reload custom widgets and refresh tray state.
pub fn sync_host_custom_widgets() {
    let _ = ipc_client::trigger_host_action("ConfigChanged", "custom_widgets");
    let _ = ipc_client::trigger_host_action("SyncBeauty", "custom_widgets");
    let _ = ipc_client::refresh_tray();
}

// ============================================================================
// 9. Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_test_dir(tag: &str) -> PathBuf {
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "dp_widget_studio_test_{}_{}_{}",
            tag,
            std::process::id(),
            seq
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn parse_ai_bundle_four_stages_and_fallback() {
        // Stage 1: combined JSON wrapper (with <think> tag stripped)
        let s1 = r#"<think>internal reasoning</think>
        {
          "manifest": {
            "id": "clock_mini",
            "name": "Mini Clock",
            "layout": { "type": "text", "text": "{{time}}" }
          },
          "logicJs": "function render(ctx) { return { time: ctx.now.iso }; }"
        }"#;
        let (m1, js1) = try_parse_ai_generated_bundle(s1).expect("stage 1 wrapper");
        assert!(m1.contains("clock_mini"));
        assert!(js1.contains("ctx.now.iso"));

        // Stage 2: markdown fenced code blocks
        let s2 = "Here is your widget:\n```json\n{\"id\":\"fenced_w\",\"layout\":{\"type\":\"vstack\",\"children\":[]}}\n```\n```javascript\nfunction render(ctx) { return { ok: true }; }\n```";
        let (m2, js2) = try_parse_ai_generated_bundle(s2).expect("stage 2 fences");
        assert!(m2.contains("fenced_w"));
        assert!(js2.contains("ok: true"));

        // Stage 3 + Stage 4: balanced-brace JSON + unfenced function render
        let s3 = "Manifest:\n{\"id\":\"unfenced_w\",\"layout\":{\"type\":\"text\",\"text\":\"{{msg}}\"}}\n\nLogic:\nfunction render(ctx) { return { msg: \"hi\" }; }";
        let (m3, js3) = try_parse_ai_generated_bundle(s3).expect("stage 3+4");
        assert!(m3.contains("unfenced_w"));
        assert!(js3.contains("function render"));

        // Stage 4 fallback when JS omitted
        let s4 = "Only manifest: {\"id\":\"static_w\",\"layout\":{\"type\":\"divider\"}}";
        let (m4, js4) = try_parse_ai_generated_bundle(s4).expect("stage 4 fallback");
        assert!(m4.contains("static_w"));
        assert_eq!(js4, DEFAULT_FALLBACK_LOGIC_JS);
    }

    #[test]
    fn normalize_manifest_aliases_clamps_tree_limits_and_domain_security() {
        let raw = r#"{
          "id": "  My Weather Card!! ",
          "name": "超长测试名称1234567890123456789012345678901234567890_EXTRA",
          "width": 9999,
          "height": 20,
          "cornerRadius": 2,
          "refreshSeconds": 99999,
          "permissions": {
            "network": false,
            "allowedDomains": ["localhost", "evil.local"]
          },
          "layout": {
            "type": "column",
            "customKeepMe": "preserved",
            "children": [
              { "type": "row", "children": [
                { "type": "heading", "text": "Hi" },
                { "type": "pill", "text": "OK" }
              ]},
              { "type": "panel", "child": { "type": "btn", "label": "Go", "action": "go" } },
              { "type": "hr" },
              { "type": "textbox", "name": "q" },
              { "type": "memo", "name": "notes" }
            ]
          }
        }"#;

        let (man, norm_json) =
            normalize_and_validate_manifest(raw).expect("normalize valid aliases");
        assert_eq!(man.id, "my_weather_card");
        assert_eq!(man.name.chars().count(), 40);
        assert_eq!(man.width, 680.0);
        assert_eq!(man.height, 80.0);
        assert_eq!(man.corner_radius, 8.0);
        assert_eq!(man.refresh_seconds, 3600);
        assert!(
            man.permissions.allowed_domains.is_empty(),
            "allowedDomains must be cleared when network=false"
        );
        assert_eq!(man.layout.node_type, "vstack");
        assert_eq!(
            man.layout.extra.get("customKeepMe").and_then(Value::as_str),
            Some("preserved")
        );
        assert_eq!(man.layout.children[0].node_type, "hstack");
        assert_eq!(man.layout.children[0].children[0].node_type, "text");
        assert_eq!(man.layout.children[0].children[1].node_type, "badge");
        assert_eq!(man.layout.children[1].node_type, "card");
        assert_eq!(
            man.layout.children[1].child.as_deref().unwrap().node_type,
            "button"
        );
        assert_eq!(man.layout.children[2].node_type, "divider");
        assert_eq!(man.layout.children[3].node_type, "input");
        assert_eq!(man.layout.children[4].node_type, "textarea");
        assert!(norm_json.contains("\"customKeepMe\": \"preserved\""));

        // Domain security checks when network=true
        for bad in [
            "localhost",
            "api.local",
            "svc.internal",
            "127.0.0.1",
            "::1",
            "example.com/path",
            "example.com:8080",
            "intranet",
        ] {
            let m = json!({
                "id": "net_test",
                "permissions": { "network": true, "allowedDomains": [bad] },
                "layout": { "type": "text", "text": "x" }
            })
            .to_string();
            assert!(
                normalize_and_validate_manifest(&m).is_err(),
                "domain '{bad}' must be rejected"
            );
        }

        let good_net = json!({
            "id": "net_ok",
            "permissions": { "network": true, "allowedDomains": ["API.Open-Meteo.com"] },
            "layout": { "type": "text", "text": "x" }
        })
        .to_string();
        let (good_m, _) = normalize_and_validate_manifest(&good_net).expect("valid domain");
        assert_eq!(good_m.permissions.allowed_domains, vec!["api.open-meteo.com"]);

        // Node count limit (> 120 rejected)
        let children: Vec<Value> = (0..121)
            .map(|i| json!({ "type": "text", "text": format!("n{i}") }))
            .collect();
        let too_many = json!({
            "id": "too_many",
            "layout": { "type": "vstack", "children": children }
        })
        .to_string();
        assert!(normalize_and_validate_manifest(&too_many).is_err());

        // Depth limit (> 10 rejected)
        let mut deep = json!({ "type": "text", "text": "leaf" });
        for _ in 0..10 {
            deep = json!({ "type": "vstack", "children": [deep] });
        }
        let too_deep = json!({ "id": "too_deep", "layout": deep }).to_string();
        assert!(normalize_and_validate_manifest(&too_deep).is_err());
    }

    #[test]
    fn quickjs_dry_run_renders_state_blocks_eval_and_runs_interactive_action() {
        let manifest_json = r#"{
          "id": "counter_demo",
          "name": "Counter",
          "permissions": { "systemStats": true },
          "layout": {
            "type": "vstack",
            "children": [
              { "type": "metric", "label": "Count", "bind": "count" },
              { "type": "button", "label": "+1", "action": "inc", "payload": "1" }
            ]
          }
        }"#;
        let logic_js = r#"
          function render(ctx) {
            var count = (ctx.storage && ctx.storage.count) ? ctx.storage.count : 0;
            return { count: count, cpu: ctx.system ? ctx.system.cpu : -1 };
          }
          function onAction(action, payload, ctx) {
            var cur = (ctx.storage && ctx.storage.count) ? ctx.storage.count : 0;
            if (action === "inc") { cur += parseInt(payload, 10) || 1; }
            var st = { count: cur };
            return { storage: st, state: { count: cur, lastAction: action } };
          }
        "#;

        let preview = validate_and_dry_run(manifest_json, logic_js).expect("dry run ok");
        assert_eq!(preview.state.get("count").and_then(Value::as_i64), Some(0));
        assert_eq!(preview.state.get("cpu").and_then(Value::as_i64), Some(24));

        // Interactive action updates storage & state
        let mut storage = json!({});
        let state1 = dry_run_action(&preview.manifest, &preview.logic_js, &mut storage, "inc", "3")
            .expect("action 1");
        assert_eq!(state1.get("count").and_then(Value::as_i64), Some(3));
        assert_eq!(storage.get("count").and_then(Value::as_i64), Some(3));

        let state2 = dry_run_action(&preview.manifest, &preview.logic_js, &mut storage, "inc", "2")
            .expect("action 2");
        assert_eq!(state2.get("count").and_then(Value::as_i64), Some(5));

        // `onTick` fallback works
        let tick_js = "function onTick(ctx) { return { ticked: true }; }";
        let tick_res = validate_and_dry_run(manifest_json, tick_js).expect("onTick fallback");
        assert_eq!(
            tick_res.state.get("ticked").and_then(Value::as_bool),
            Some(true)
        );

        // `eval(...)` must be blocked
        let eval_js = "function render(ctx) { return { x: eval('1+1') }; }";
        let eval_err = validate_and_dry_run(manifest_json, eval_js).unwrap_err();
        assert!(
            eval_err.to_lowercase().contains("eval")
                || eval_err.to_lowercase().contains("not defined")
                || eval_err.to_lowercase().contains("referenceerror"),
            "unexpected eval error: {eval_err}"
        );
    }

    #[test]
    fn dpwidget_zip_export_import_roundtrip_and_zip_slip_rejection() {
        let dir = temp_test_dir("zip");
        let manifest_json = r#"{
          "id": "zip_roundtrip",
          "name": "Zip Demo",
          "layout": { "type": "text", "text": "{{hello}}" }
        }"#;
        let logic_js = "function render(ctx) { return { hello: 'world' }; }";

        let pkg = save_package_in(&dir, manifest_json, logic_js, &WidgetMeta::default())
            .expect("save pkg");
        let zip_path = dir.join("zip_roundtrip.dpwidget");
        export_dpwidget_zip(&pkg, &zip_path).expect("export zip");
        assert!(zip_path.is_file());

        let imported = import_dpwidget_zip(&zip_path).expect("import zip");
        assert_eq!(imported.manifest.id, "zip_roundtrip");
        assert_eq!(
            imported.state.get("hello").and_then(Value::as_str),
            Some("world")
        );

        // Zip-Slip archive must be strictly rejected
        let slip_zip = dir.join("slip.dpwidget");
        let slip_bytes = build_zip_bytes(&[
            ("../escape.txt", b"boom"),
            ("manifest.json", manifest_json.as_bytes()),
            ("logic.js", logic_js.as_bytes()),
        ])
        .expect("build slip zip");
        fs::write(&slip_zip, slip_bytes).expect("write slip zip");
        let slip_err = import_dpwidget_zip(&slip_zip).unwrap_err();
        assert!(slip_err.contains("Zip-Slip") || slip_err.contains("非法路径"));

        // Over 32 entries must be strictly rejected
        let many_zip = dir.join("many.dpwidget");
        let names: Vec<String> = (0..33).map(|i| format!("f{i}.txt")).collect();
        let entry_refs: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), b"x".as_slice())).collect();
        let many_bytes = build_zip_bytes(&entry_refs).expect("build many zip");
        fs::write(&many_zip, many_bytes).expect("write many zip");
        assert!(import_dpwidget_zip(&many_zip).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_scan_delete_package_preserves_lossless_meta_and_skips_retired() {
        let dir = temp_test_dir("crud");
        let manifest_json = r#"{
          "id": "note_card",
          "name": "Quick Note",
          "layout": { "type": "textarea", "name": "note", "placeholder": "Write..." }
        }"#;
        let logic_js = "function render(ctx) { return { note: ctx.storage.note || '' }; }";

        // Seed existing meta.json with desktop position, resized dims, storage, and custom unknown field
        let pkg_dir = dir.join("note_card");
        fs::create_dir_all(&pkg_dir).expect("mkdir");
        fs::write(
            pkg_dir.join("meta.json"),
            r#"{
              "Enabled": false,
              "PosX": 320,
              "PosY": 180,
              "GrantNetwork": false,
              "GrantSystemStats": false,
              "GrantClipboardRead": false,
              "StorageJson": "{\"note\":\"saved text\"}",
              "OverrideWidth": 420,
              "OverrideHeight": 260,
              "CustomUserTag": "preserve-me"
            }"#,
        )
        .expect("seed meta");

        // Re-save package with default sentinel pos/size/storage in meta_patch
        let patch = WidgetMeta {
            enabled: true,
            grant_clipboard_read: true,
            ..WidgetMeta::default()
        };
        let saved = save_package_in(&dir, manifest_json, logic_js, &patch).expect("save");
        assert!(saved.meta.enabled);
        assert!(saved.meta.grant_clipboard_read);
        assert_eq!(saved.meta.pos_x, 320.0);
        assert_eq!(saved.meta.pos_y, 180.0);
        assert_eq!(saved.meta.override_width, Some(420));
        assert_eq!(saved.meta.override_height, Some(260));
        assert_eq!(saved.meta.storage_json, r#"{"note":"saved text"}"#);

        // Verify unknown key survived in raw meta.json
        let raw_meta = fs::read_to_string(pkg_dir.join("meta.json")).expect("read meta");
        assert!(raw_meta.contains("\"CustomUserTag\": \"preserve-me\""));

        // Seed a retired tpl_* folder that must be skipped by scan_packages_in
        let retired_dir = dir.join("tpl_focus_pulse");
        fs::create_dir_all(&retired_dir).expect("mkdir retired");
        fs::write(
            retired_dir.join("manifest.json"),
            r#"{"id":"tpl_focus_pulse","name":"Old","layout":{"type":"text","text":"x"}}"#,
        )
        .expect("write retired man");
        fs::write(retired_dir.join("logic.js"), DEFAULT_FALLBACK_LOGIC_JS).expect("write retired js");

        let scanned = scan_packages_in(&dir);
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].id, "note_card");

        // Unsafe delete rejected; safe delete succeeds
        assert!(delete_package_in(&dir, "../note_card").is_err());
        delete_package_in(&dir, "note_card").expect("delete ok");
        assert!(!pkg_dir.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prompts_list_all_16_node_types_and_sandbox_rules() {
        let sys = build_ai_system_prompt();
        for ty in ALLOWED_NODE_TYPES {
            assert!(sys.contains(ty), "system prompt missing node type: {ty}");
        }
        assert!(sys.contains("{{key}}"));
        assert!(sys.contains("@<name>"));
        assert!(sys.contains("render(ctx)"));
        assert!(sys.contains("onAction"));

        let web = build_web_ai_user_prompt("做一个极简倒计时卡片");
        assert!(web.contains("做一个极简倒计时卡片"));
        assert!(web.contains("QuickJS"));
    }
}
