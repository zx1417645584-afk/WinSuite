//! DeepSeek / OpenAI-compatible AI configuration (DPAPI-protected), WinHTTP JSON POST &
//! real-time SSE streaming translation, and Tab 6 AI desktop zone suggestions.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde_json::{Value, json};
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_DECOMPRESSION_FLAG_DEFLATE, WINHTTP_DECOMPRESSION_FLAG_GZIP, WINHTTP_FLAG_SECURE,
    WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_DECOMPRESSION, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::core::{PCWSTR, w};

use crate::config_store::{ConfigStore, ZoneModel};
use crate::desktop_scan::CleanupDesktopItem;
use crate::dpapi;

/// Type alias matching DeskPilot's desktop zone configuration model.
pub type ZoneConfig = ZoneModel;

pub const DEFAULT_AI_BASE_URL: &str = "https://api.deepseek.com/v1";
pub const DEFAULT_AI_MODEL: &str = "deepseek-chat";
pub const DEFAULT_REASONER_MODEL: &str = "deepseek-reasoner";

const USER_AGENT: &str = "DeskPilot-Translate/1.0";
const MAX_JSON_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ERR_BODY_BYTES: usize = 64 * 1024;
const READ_CHUNK_BYTES: usize = 16 * 1024;
const STANDARD_TRANSLATE_TIMEOUT_MS: u32 = 45_000;
const REASONER_TRANSLATE_TIMEOUT_MS: u32 = 90_000;
const AI_SUGGEST_TIMEOUT_MS: u32 = 35_000;
const MAX_AI_SUGGEST_ITEMS: usize = 25;

pub const SOURCE_LANGUAGES: &[(&str, &str)] = &[
    ("auto", "自动检测"),
    ("tl", "菲律宾语 (Tagalog)"),
    ("en", "英语"),
    ("zh", "简体中文"),
    ("zh-tw", "繁体中文"),
    ("ms", "马来语"),
    ("id", "印尼语"),
    ("th", "泰语"),
    ("vi", "越南语"),
    ("ja", "日语"),
    ("ko", "韩语"),
    ("es", "西班牙语"),
    ("pt", "葡萄牙语"),
    ("fr", "法语"),
    ("de", "德语"),
    ("ru", "俄语"),
    ("it", "意大利语"),
    ("ar", "阿拉伯语"),
    ("hi", "印地语"),
    ("tr", "土耳其语"),
    ("nl", "荷兰语"),
    ("pl", "波兰语"),
    ("my", "缅甸语"),
    ("km", "高棉语"),
];

pub const TARGET_LANGUAGES: &[(&str, &str)] = &[
    ("zh", "简体中文"),
    ("tl", "菲律宾语 (Tagalog)"),
    ("en", "英语"),
    ("auto", "智能中英互译"),
    ("zh-tw", "繁体中文"),
    ("ms", "马来语"),
    ("id", "印尼语"),
    ("th", "泰语"),
    ("vi", "越南语"),
    ("ja", "日语"),
    ("ko", "韩语"),
    ("es", "西班牙语"),
    ("pt", "葡萄牙语"),
    ("fr", "法语"),
    ("de", "德语"),
    ("ru", "俄语"),
    ("it", "意大利语"),
    ("ar", "阿拉伯语"),
    ("hi", "印地语"),
    ("tr", "土耳其语"),
    ("nl", "荷兰语"),
    ("pl", "波兰语"),
    ("my", "缅甸语"),
    ("km", "高棉语"),
];

pub const TRANSLATE_SCENES: &[(&str, &str)] = &[
    ("general", "通用场景"),
    ("tech", "编程技术"),
    ("academic", "学术论文"),
    ("business", "商务办公"),
    ("gaming", "游戏娱乐"),
    ("ecommerce", "跨境电商"),
];

pub const SCREENSHOT_HOTKEY_PRESETS: &[&str] = &[
    "Alt+Q",
    "Ctrl+Alt+D",
    "Alt+S",
    "Ctrl+Alt+A",
    "Ctrl+Shift+T",
    "F2",
    "F4",
];

// ============================================================================
// 1. Config Snapshots & DPAPI Persistence
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiConfigSnapshot {
    pub enabled: bool,
    pub base_url: String,
    pub api_key_plain: String,
    pub model: String,
}

impl Default for AiConfigSnapshot {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: DEFAULT_AI_BASE_URL.to_string(),
            api_key_plain: String::new(),
            model: DEFAULT_AI_MODEL.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslateConfigSnapshot {
    pub source_lang: String,
    pub target_lang: String,
    pub scene: String,
    pub model_tier: String,
    pub auto_translate_on_input: bool,
    pub global_hotkey_enabled: bool,
    pub screenshot_hotkey: String,
    pub default_overlay_mode: bool,
}

impl Default for TranslateConfigSnapshot {
    fn default() -> Self {
        Self {
            source_lang: "auto".to_string(),
            target_lang: "zh".to_string(),
            scene: "general".to_string(),
            model_tier: "standard".to_string(),
            auto_translate_on_input: true,
            global_hotkey_enabled: true,
            screenshot_hotkey: "Alt+Q".to_string(),
            default_overlay_mode: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoWatchConfigSnapshot {
    pub enabled: bool,
    pub auto_position_new_icons: bool,
    pub auto_folder_loose_files: bool,
    pub cooldown_seconds: i32,
}

impl Default for AutoWatchConfigSnapshot {
    fn default() -> Self {
        Self {
            enabled: false,
            auto_position_new_icons: true,
            auto_folder_loose_files: true,
            cooldown_seconds: 30,
        }
    }
}

fn non_empty_or(raw: String, fallback: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn load_ai_config(store: &ConfigStore) -> AiConfigSnapshot {
    let enabled = store.get_bool(("Ai", "Enabled"), false);
    let base_url = non_empty_or(
        store.get_str(("Ai", "BaseUrl"), DEFAULT_AI_BASE_URL),
        DEFAULT_AI_BASE_URL,
    );
    let stored_key = store.get_str(("Ai", "ApiKey"), "");
    let api_key_plain = dpapi::unprotect_secret(&stored_key).unwrap_or_default();
    let model = non_empty_or(
        store.get_str(("Ai", "Model"), DEFAULT_AI_MODEL),
        DEFAULT_AI_MODEL,
    );
    AiConfigSnapshot {
        enabled,
        base_url,
        api_key_plain,
        model,
    }
}

/// Persists `Ai` section into `store`, encrypting `api_key_plain` via Windows DPAPI
/// (`CurrentUser`, `"dpapi:<base64>"`). Plaintext keys are never written to `ConfigStore`.
pub fn save_ai_config(store: &mut ConfigStore, snap: &AiConfigSnapshot) -> Result<(), String> {
    let base_url = non_empty_or(snap.base_url.clone(), DEFAULT_AI_BASE_URL);
    let model = non_empty_or(snap.model.clone(), DEFAULT_AI_MODEL);
    let protected_key = dpapi::protect_secret(&snap.api_key_plain)?;

    store.set_bool(("Ai", "Enabled"), snap.enabled);
    store.set_str(("Ai", "BaseUrl"), &base_url);
    store.set_str(("Ai", "ApiKey"), &protected_key);
    store.set_str(("Ai", "Model"), &model);
    Ok(())
}

pub fn load_translate_config(store: &ConfigStore) -> TranslateConfigSnapshot {
    TranslateConfigSnapshot {
        source_lang: non_empty_or(store.get_str(("Translate", "SourceLang"), "auto"), "auto"),
        target_lang: non_empty_or(store.get_str(("Translate", "TargetLang"), "zh"), "zh"),
        scene: non_empty_or(store.get_str(("Translate", "Scene"), "general"), "general"),
        model_tier: non_empty_or(
            store.get_str(("Translate", "ModelTier"), "standard"),
            "standard",
        ),
        auto_translate_on_input: store.get_bool(("Translate", "AutoTranslateOnInput"), true),
        global_hotkey_enabled: store.get_bool(("Translate", "GlobalHotkeyEnabled"), true),
        screenshot_hotkey: non_empty_or(
            store.get_str(("Translate", "ScreenshotHotkey"), "Alt+Q"),
            "Alt+Q",
        ),
        default_overlay_mode: store.get_bool(("Translate", "DefaultOverlayMode"), true),
    }
}

pub fn save_translate_config(store: &mut ConfigStore, snap: &TranslateConfigSnapshot) {
    store.set_str(
        ("Translate", "SourceLang"),
        &non_empty_or(snap.source_lang.clone(), "auto"),
    );
    store.set_str(
        ("Translate", "TargetLang"),
        &non_empty_or(snap.target_lang.clone(), "zh"),
    );
    store.set_str(
        ("Translate", "Scene"),
        &non_empty_or(snap.scene.clone(), "general"),
    );
    store.set_str(
        ("Translate", "ModelTier"),
        &non_empty_or(snap.model_tier.clone(), "standard"),
    );
    store.set_bool(
        ("Translate", "AutoTranslateOnInput"),
        snap.auto_translate_on_input,
    );
    store.set_bool(
        ("Translate", "GlobalHotkeyEnabled"),
        snap.global_hotkey_enabled,
    );
    store.set_str(
        ("Translate", "ScreenshotHotkey"),
        &non_empty_or(snap.screenshot_hotkey.clone(), "Alt+Q"),
    );
    store.set_bool(
        ("Translate", "DefaultOverlayMode"),
        snap.default_overlay_mode,
    );
}

pub fn load_autowatch_config(store: &ConfigStore) -> AutoWatchConfigSnapshot {
    AutoWatchConfigSnapshot {
        enabled: store.get_bool(("AutoWatch", "Enabled"), false),
        auto_position_new_icons: store.get_bool(("AutoWatch", "AutoPositionNewIcons"), true),
        auto_folder_loose_files: store.get_bool(("AutoWatch", "AutoFolderLooseFiles"), true),
        cooldown_seconds: store
            .get_i32(("AutoWatch", "CooldownSeconds"), 30)
            .clamp(3, 3600),
    }
}

pub fn save_autowatch_config(store: &mut ConfigStore, snap: &AutoWatchConfigSnapshot) {
    store.set_bool(("AutoWatch", "Enabled"), snap.enabled);
    store.set_bool(
        ("AutoWatch", "AutoPositionNewIcons"),
        snap.auto_position_new_icons,
    );
    store.set_bool(
        ("AutoWatch", "AutoFolderLooseFiles"),
        snap.auto_folder_loose_files,
    );
    store.set_i32(
        ("AutoWatch", "CooldownSeconds"),
        snap.cooldown_seconds.clamp(3, 3600),
    );
}

// ============================================================================
// 2. Endpoint, Model, Language Auto-Flip & Prompt Logic
// ============================================================================

pub fn language_label(code: &str) -> &str {
    let c = code.trim();
    if c.is_empty() {
        return "简体中文";
    }
    for &(k, label) in TARGET_LANGUAGES {
        if k.eq_ignore_ascii_case(c) {
            return label;
        }
    }
    for &(k, label) in SOURCE_LANGUAGES {
        if k.eq_ignore_ascii_case(c) {
            return label;
        }
    }
    c
}

pub fn scene_label(code: &str) -> &str {
    let c = code.trim();
    for &(k, label) in TRANSLATE_SCENES {
        if k.eq_ignore_ascii_case(c) {
            return label;
        }
    }
    "通用场景"
}

pub fn resolve_chat_completions_url(base_url: &str) -> String {
    let trimmed = base_url.trim();
    let base = if trimmed.is_empty() {
        DEFAULT_AI_BASE_URL
    } else {
        trimmed
    };
    let clean = base.trim_end_matches('/');
    let suffix = "/chat/completions";
    if clean.len() >= suffix.len()
        && clean[clean.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
    {
        clean.to_string()
    } else {
        format!("{clean}{suffix}")
    }
}

pub fn resolve_translate_model(ai: &AiConfigSnapshot, tier: &str) -> String {
    let base_url = if ai.base_url.trim().is_empty() {
        DEFAULT_AI_BASE_URL
    } else {
        ai.base_url.trim()
    };
    let is_deepseek_official = base_url.to_ascii_lowercase().contains("deepseek.com");
    let is_advanced = tier.trim().eq_ignore_ascii_case("advanced");

    if is_deepseek_official {
        return if is_advanced {
            DEFAULT_REASONER_MODEL.to_string()
        } else {
            DEFAULT_AI_MODEL.to_string()
        };
    }

    let custom = ai.model.trim();
    if !custom.is_empty() {
        return custom.to_string();
    }

    if is_advanced {
        DEFAULT_REASONER_MODEL.to_string()
    } else {
        DEFAULT_AI_MODEL.to_string()
    }
}

pub fn is_localhost_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("localhost") || lower.contains("127.0.0.1")
}

pub fn requires_api_key(base_url: &str) -> bool {
    !is_localhost_url(base_url)
}

fn has_translatable_foreign_text(text: &str) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    let mut latin_run = 0usize;
    for ch in text.chars() {
        // Japanese Hiragana / Katakana
        if ('\u{3040}'..='\u{309F}').contains(&ch) || ('\u{30A0}'..='\u{30FF}').contains(&ch) {
            return true;
        }
        // Korean Hangul
        if ('\u{AC00}'..='\u{D7AF}').contains(&ch) || ('\u{1100}'..='\u{11FF}').contains(&ch) {
            return true;
        }
        // Cyrillic, Greek, Arabic, Hebrew, Devanagari, Thai, Myanmar, Khmer
        if ('\u{0400}'..='\u{04FF}').contains(&ch)
            || ('\u{0370}'..='\u{03FF}').contains(&ch)
            || ('\u{0600}'..='\u{06FF}').contains(&ch)
            || ('\u{0590}'..='\u{05FF}').contains(&ch)
            || ('\u{0900}'..='\u{097F}').contains(&ch)
            || ('\u{0E00}'..='\u{0E7F}').contains(&ch)
            || ('\u{1000}'..='\u{109F}').contains(&ch)
            || ('\u{1780}'..='\u{17FF}').contains(&ch)
        {
            return true;
        }
        // Latin, European accented, and Vietnamese extended Latin letters
        if ch.is_ascii_alphabetic()
            || ('\u{00C0}'..='\u{024F}').contains(&ch)
            || ('\u{1E00}'..='\u{1EFF}').contains(&ch)
        {
            latin_run += 1;
            if latin_run >= 2 {
                return true;
            }
        } else {
            latin_run = 0;
        }
    }
    false
}

fn has_cjk_or_non_latin_script(text: &str) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    text.chars().any(|ch| {
        ('\u{4E00}'..='\u{9FFF}').contains(&ch)
            || ('\u{3040}'..='\u{30FF}').contains(&ch)
            || ('\u{AC00}'..='\u{D7AF}').contains(&ch)
            || ('\u{0400}'..='\u{04FF}').contains(&ch)
            || ('\u{0600}'..='\u{06FF}').contains(&ch)
            || ('\u{0900}'..='\u{097F}').contains(&ch)
            || ('\u{0E00}'..='\u{0E7F}').contains(&ch)
            || ('\u{1000}'..='\u{109F}').contains(&ch)
            || ('\u{1780}'..='\u{17FF}').contains(&ch)
    })
}

fn has_mostly_ascii_latin(text: &str) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    let mut latin = 0usize;
    let mut other_letters = 0usize;
    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            latin += 1;
        } else if ch.is_alphabetic() {
            other_letters += 1;
        }
    }
    latin >= 3 && other_letters == 0
}

/// Smart CJK/foreign auto-flip matching `DeepSeekTranslateService.ResolveEffectiveTargetLang`.
/// Mixed Chinese + foreign text never gets flipped away from Chinese.
pub fn resolve_effective_target_lang(source_lang: &str, target_lang: &str, text: &str) -> String {
    let src = if source_lang.trim().is_empty() {
        "auto".to_string()
    } else {
        source_lang.trim().to_ascii_lowercase()
    };
    let dst = if target_lang.trim().is_empty() {
        "zh".to_string()
    } else {
        target_lang.trim().to_ascii_lowercase()
    };

    let has_foreign = has_translatable_foreign_text(text);
    let has_cjk = has_cjk_or_non_latin_script(text);

    if dst == "auto" {
        return if has_foreign {
            "zh".to_string()
        } else if has_cjk {
            "en".to_string()
        } else {
            "zh".to_string()
        };
    }

    if src == "auto" {
        if dst == "zh" && has_cjk && !has_foreign {
            return "en".to_string();
        }
        if dst == "en" && !has_cjk && has_mostly_ascii_latin(text) {
            return "zh".to_string();
        }
    }

    dst
}

fn build_scene_instruction(scene: &str) -> &'static str {
    match scene.trim().to_ascii_lowercase().as_str() {
        "tech" => {
            "领域：软件工程与编程技术。保留代码片段、命令行、路径、变量名、API 名称与业内通用英文缩写，专业术语准确规范。"
        }
        "academic" => {
            "领域：学术论文与科研文献。译文需严谨客观、逻辑严密，使用规范的学术书面表达。"
        }
        "business" => {
            "领域：商务邮件与职场办公。译文需得体、清晰、简洁、符合专业商务沟通礼仪。"
        }
        "gaming" => {
            "领域：游戏界面、技能描述与剧情台词。译文需自然传神、简练贴合中文/英文玩家习惯。"
        }
        "ecommerce" => {
            "领域：跨境电商（商品标题、详情页、客服沟通、运营后台）。译文需地道自然、符合电商平台表达习惯。"
        }
        _ => "领域：通用日常与专业混合场景。追求信达雅，语序自然流畅，避免生硬机翻味。",
    }
}

pub fn build_text_system_prompt(source_lang: &str, effective_target: &str, scene: &str) -> String {
    let target_code = effective_target.trim().to_ascii_lowercase();
    let target_name = language_label(&target_code);
    let source_hint = if source_lang.trim().is_empty() || source_lang.trim().eq_ignore_ascii_case("auto")
    {
        "自动识别原文语言".to_string()
    } else {
        format!("原文语言为{}", language_label(source_lang))
    };

    let rule4 = if target_code == "zh" {
        "4. 【中外交杂强制规则】原文中可能同时混杂中文和任意其他语言（包括菲律宾语/Tagalog、菲英混杂 Taglish、英语、马来语、印尼语、泰语、越南语、日语、韩语、俄语、法语、德语、西班牙语等）。无论原本的中文占比多少，你都必须把其中所有非中文的外语部分完整、精准地翻译为简体中文，并与原本的中文内容自然无缝拼接、完整保留一起输出！严禁因为原文含有中文就跳过翻译、照抄外语或删掉原本的中文。".to_string()
    } else if target_code == "tl" {
        "4. 【菲律宾语地道表达规则】请翻译为自然地道的现代菲律宾语（Filipino / Tagalog），贴合菲律宾本地日常与客服/电商交流习惯（适度使用礼貌词 po）；若原文混杂多种语言，请将所有非菲律宾语部分统一译为菲律宾语并自然衔接完整输出。".to_string()
    } else {
        format!(
            "4. 【多语混排强制规则】若原文中同时混杂【{target_name}】与其他语言，请完整保留原本已是【{target_name}】的部分，并将剩余所有其他语言部分精准翻译为【{target_name}】后自然拼接一起输出，不得遗漏。"
        )
    };

    format!(
        "你是一位精通多国语言的专业高级翻译专家。\n\
任务：{source_hint}，并将用户输入完整、准确地翻译为【{target_name}】。\n\
{}\n\
严格要求：\n\
1. 只输出最终译文，严禁添加任何解释、前缀、引号或诸如“译文如下：”的多余文字。\n\
2. 严格保留原文的段落换行、列表结构、数字、链接与 Markdown 格式。\n\
3. 对习语、专业术语、长难句按语境意译，确保准确度与可读性显著高于传统词典机翻。\n\
{rule4}",
        build_scene_instruction(scene)
    )
}

// ============================================================================
// 3. WinHTTP RAII POST & SSE Streaming
// ============================================================================

/// Deterministic RAII guard for WinHTTP `HINTERNET` handles (`*mut c_void`).
struct HInternetGuard(*mut c_void);

impl HInternetGuard {
    fn new(handle: *mut c_void) -> Option<Self> {
        if handle.is_null() {
            None
        } else {
            Some(Self(handle))
        }
    }

    #[inline]
    fn raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for HInternetGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

/// Active WinHTTP POST connection bundle; field declaration order ensures strict LIFO drop
/// (`req` -> `conn` -> `session`).
struct WinHttpPostHandle {
    req: HInternetGuard,
    _conn: HInternetGuard,
    _session: HInternetGuard,
    status_code: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    secure: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn sanitize_error(msg: &str, secret: Option<&str>) -> String {
    let Some(raw_key) = secret else {
        return msg.to_string();
    };
    let key = raw_key.trim();
    if key.is_empty() {
        return msg.to_string();
    }
    msg.replace(key, "[REDACTED]")
}

fn parse_http_url(url: &str) -> Result<ParsedUrl, String> {
    let trimmed = url.trim();
    let (secure, default_port, rest) = if trimmed.len() >= 8
        && trimmed[..8].eq_ignore_ascii_case("https://")
    {
        (true, 443u16, &trimmed[8..])
    } else if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        (false, 80u16, &trimmed[7..])
    } else {
        return Err("仅支持 http:// 或 https:// 接口地址。".to_string());
    };

    let without_frag = rest.split('#').next().unwrap_or(rest);
    let auth_end = without_frag
        .find(['/', '?'])
        .unwrap_or(without_frag.len());
    let authority = &without_frag[..auth_end];
    if authority.is_empty() {
        return Err("接口地址缺少主机名。".to_string());
    }

    let path_and_query = if auth_end >= without_frag.len() {
        "/".to_string()
    } else if without_frag.as_bytes()[auth_end] == b'?' {
        format!("/{}", &without_frag[auth_end..])
    } else {
        without_frag[auth_end..].to_string()
    };

    let (host, port) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let close = after_bracket
            .find(']')
            .ok_or_else(|| "接口 IPv6 主机格式无效。".to_string())?;
        let ipv6_host = &after_bracket[..close];
        let tail = &after_bracket[close + 1..];
        let port = if let Some(port_str) = tail.strip_prefix(':') {
            port_str
                .parse::<u16>()
                .map_err(|_| "接口端口号无效。".to_string())?
        } else if tail.is_empty() {
            default_port
        } else {
            return Err("接口主机端口格式无效。".to_string());
        };
        (ipv6_host.to_string(), port)
    } else if let Some(colon) = authority.rfind(':') {
        let h = &authority[..colon];
        let port = authority[colon + 1..]
            .parse::<u16>()
            .map_err(|_| "接口端口号无效。".to_string())?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), default_port)
    };

    if host.trim().is_empty() {
        return Err("接口主机名为空。".to_string());
    }

    Ok(ParsedUrl {
        secure,
        host,
        port,
        path_and_query,
    })
}

fn format_friendly_http_error(status: u32, response_body: &str, secret: Option<&str>) -> String {
    let raw = match status {
        401 => "DeepSeek API Key 无效或已过期（HTTP 401），请点击「⚙ DeepSeek 配置」检查密钥。"
            .to_string(),
        402 => "DeepSeek 账户余额不足（HTTP 402），请前往 platform.deepseek.com 充值后重试。"
            .to_string(),
        429 => "DeepSeek 接口请求频率超限（HTTP 429），请稍候 2 秒再试。".to_string(),
        404 => "接口地址或模型名称不正确（HTTP 404），请确认 Base URL 为 https://api.deepseek.com/v1。"
            .to_string(),
        500..=599 => format!("DeepSeek 服务器暂时繁忙（HTTP {status}），请稍后重试。"),
        _ => {
            let detail = serde_json::from_str::<Value>(response_body)
                .ok()
                .and_then(|v| {
                    v.get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                });
            if let Some(d) = detail {
                let clipped = if d.chars().count() > 160 {
                    format!("{}...", d.chars().take(160).collect::<String>())
                } else {
                    d
                };
                format!("请求失败 (HTTP {status})：{clipped}")
            } else {
                format!("DeepSeek 接口请求失败 (HTTP {status})")
            }
        }
    };
    sanitize_error(&raw, secret)
}

fn open_post_request(
    url: &str,
    bearer_key: Option<&str>,
    accept_header: &str,
    body_json: &str,
    timeout_ms: u32,
    cancel: Option<&AtomicBool>,
) -> Result<WinHttpPostHandle, String> {
    if is_cancelled(cancel) {
        return Err("已取消网络请求。".to_string());
    }

    let parsed = parse_http_url(url)?;
    let timeout_i32 = i32::try_from(timeout_ms.max(1_000)).unwrap_or(i32::MAX);
    let ua_w = to_wide_null(USER_AGENT);

    let session = unsafe {
        let h = WinHttpOpen(
            PCWSTR(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if !h.is_null() {
            HInternetGuard::new(h)
        } else {
            let fallback = WinHttpOpen(
                PCWSTR(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
            HInternetGuard::new(fallback)
        }
    }
    .ok_or_else(|| "初始化 WinHTTP 会话失败。".to_string())?;

    unsafe {
        let _ = WinHttpSetTimeouts(
            session.raw(),
            timeout_i32,
            timeout_i32,
            timeout_i32,
            timeout_i32,
        );
        let decomp_flags: u32 = WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE;
        let decomp_bytes = decomp_flags.to_ne_bytes();
        let _ = WinHttpSetOption(
            Some(session.raw().cast_const()),
            WINHTTP_OPTION_DECOMPRESSION,
            Some(&decomp_bytes),
        );
    }

    if is_cancelled(cancel) {
        return Err("已取消网络请求。".to_string());
    }

    let host_w = to_wide_null(&parsed.host);
    let conn = unsafe {
        HInternetGuard::new(WinHttpConnect(
            session.raw(),
            PCWSTR(host_w.as_ptr()),
            parsed.port,
            0,
        ))
    }
    .ok_or_else(|| format!("连接主机 {} 失败。", parsed.host))?;

    let path_w = to_wide_null(&parsed.path_and_query);
    let flags = if parsed.secure {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    let req = unsafe {
        HInternetGuard::new(WinHttpOpenRequest(
            conn.raw(),
            w!("POST"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        ))
    }
    .ok_or_else(|| "创建 HTTP POST 请求失败。".to_string())?;

    unsafe {
        let decomp_flags: u32 = WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE;
        let decomp_bytes = decomp_flags.to_ne_bytes();
        let _ = WinHttpSetOption(
            Some(req.raw().cast_const()),
            WINHTTP_OPTION_DECOMPRESSION,
            Some(&decomp_bytes),
        );
    }

    let mut headers = format!("Content-Type: application/json\r\nAccept: {accept_header}\r\n");
    if let Some(key) = bearer_key.map(str::trim).filter(|k| !k.is_empty()) {
        headers.push_str("Authorization: Bearer ");
        headers.push_str(key);
        headers.push_str("\r\n");
    }
    let headers_w: Vec<u16> = headers.encode_utf16().collect();
    let body_bytes = body_json.as_bytes();
    let body_len = u32::try_from(body_bytes.len())
        .map_err(|_| "请求体过大，超出 WinHTTP 长度限制。".to_string())?;

    unsafe {
        WinHttpSendRequest(
            req.raw(),
            Some(&headers_w),
            if body_bytes.is_empty() {
                None
            } else {
                Some(body_bytes.as_ptr().cast())
            },
            body_len,
            body_len,
            0,
        )
        .map_err(|e| sanitize_error(&format!("发送 AI 请求失败：{e}"), bearer_key))?;

        if is_cancelled(cancel) {
            return Err("已取消网络请求。".to_string());
        }

        WinHttpReceiveResponse(req.raw(), std::ptr::null_mut())
            .map_err(|e| sanitize_error(&format!("接收 AI 响应失败：{e}"), bearer_key))?;
    }

    if is_cancelled(cancel) {
        return Err("已取消网络请求。".to_string());
    }

    let mut status_code: u32 = 0;
    let mut status_len = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            req.raw(),
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status_code as *mut u32).cast()),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| sanitize_error(&format!("读取 HTTP 状态码失败：{e}"), bearer_key))?;
    }

    Ok(WinHttpPostHandle {
        req,
        _conn: conn,
        _session: session,
        status_code,
    })
}

fn read_response_body_bounded(
    req: &HInternetGuard,
    max_bytes: usize,
    bearer_key: Option<&str>,
    cancel: Option<&AtomicBool>,
) -> Result<String, String> {
    let mut out = Vec::new();
    let mut chunk = vec![0u8; READ_CHUNK_BYTES];
    loop {
        if is_cancelled(cancel) {
            return Err("已取消网络请求。".to_string());
        }
        let mut avail: u32 = 0;
        unsafe {
            WinHttpQueryDataAvailable(req.raw(), &mut avail)
                .map_err(|e| sanitize_error(&format!("查询响应数据失败：{e}"), bearer_key))?;
        }
        if avail == 0 {
            break;
        }
        let to_read = (avail as usize).min(chunk.len());
        let mut read_bytes: u32 = 0;
        unsafe {
            WinHttpReadData(
                req.raw(),
                chunk.as_mut_ptr().cast(),
                to_read as u32,
                &mut read_bytes,
            )
            .map_err(|e| sanitize_error(&format!("读取响应数据失败：{e}"), bearer_key))?;
        }
        if read_bytes == 0 {
            break;
        }
        let n = read_bytes as usize;
        if out.len().saturating_add(n) > max_bytes {
            return Err(format!("响应体超过最大允许大小（{max_bytes} B）。"));
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Reusable synchronous WinHTTP JSON `POST` helper with automatic proxy, gzip/deflate
/// decompression, cooperative cancellation, friendly HTTP errors, and secret sanitization.
pub fn http_post_json(
    url: &str,
    bearer_key: Option<&str>,
    body_json: &str,
    timeout_ms: u32,
    cancel: Option<&AtomicBool>,
) -> Result<String, String> {
    let handle = open_post_request(
        url,
        bearer_key,
        "application/json",
        body_json,
        timeout_ms,
        cancel,
    )?;

    if !(200..=299).contains(&handle.status_code) {
        let err_body =
            read_response_body_bounded(&handle.req, MAX_ERR_BODY_BYTES, bearer_key, cancel)
                .unwrap_or_default();
        return Err(format_friendly_http_error(
            handle.status_code,
            &err_body,
            bearer_key,
        ));
    }

    read_response_body_bounded(&handle.req, MAX_JSON_RESPONSE_BYTES, bearer_key, cancel)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranslateStreamEvent {
    Reasoning,
    Delta(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseLineAction {
    Skip,
    Done,
    Reasoning,
    Delta(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TranslateResult {
    pub text: String,
    pub model: String,
    pub effective_target: String,
    pub elapsed_secs: f64,
}

pub fn parse_sse_data_line(line: &str) -> SseLineAction {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with(':') {
        return SseLineAction::Skip;
    }
    let Some(rest) = trimmed.strip_prefix("data:") else {
        return SseLineAction::Skip;
    };
    let data = rest.trim();
    if data.is_empty() {
        return SseLineAction::Skip;
    }
    if data == "[DONE]" {
        return SseLineAction::Done;
    }

    let Ok(val) = serde_json::from_str::<Value>(data) else {
        return SseLineAction::Skip;
    };
    let Some(delta) = val
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|c| c.get("delta"))
    else {
        return SseLineAction::Skip;
    };

    if let Some(content) = delta.get("content").and_then(Value::as_str) {
        if !content.is_empty() {
            return SseLineAction::Delta(content.to_string());
        }
    }
    if let Some(reasoning) = delta.get("reasoning_content").and_then(Value::as_str) {
        if !reasoning.is_empty() {
            return SseLineAction::Reasoning;
        }
    }
    SseLineAction::Skip
}

pub fn stream_translate_text(
    ai: &AiConfigSnapshot,
    tcfg: &TranslateConfigSnapshot,
    text: &str,
    cancel: &AtomicBool,
    on_event: &mut dyn FnMut(TranslateStreamEvent),
) -> Result<TranslateResult, String> {
    let start = Instant::now();
    let effective_target = resolve_effective_target_lang(&tcfg.source_lang, &tcfg.target_lang, text);
    let model = resolve_translate_model(ai, &tcfg.model_tier);

    if text.trim().is_empty() {
        return Ok(TranslateResult {
            text: String::new(),
            model,
            effective_target,
            elapsed_secs: 0.0,
        });
    }

    let bearer = ai.api_key_plain.trim();
    if requires_api_key(&ai.base_url) && bearer.is_empty() {
        return Err("请先点击右上角「⚙ DeepSeek 配置」填写 DeepSeek API Key。".to_string());
    }

    let endpoint = resolve_chat_completions_url(&ai.base_url);
    let sys_prompt = build_text_system_prompt(&tcfg.source_lang, &effective_target, &tcfg.scene);
    let is_reasoner = model.to_ascii_lowercase().contains("reasoner");
    let timeout_ms = if is_reasoner {
        REASONER_TRANSLATE_TIMEOUT_MS
    } else {
        STANDARD_TRANSLATE_TIMEOUT_MS
    };

    let mut payload = json!({
        "model": model,
        "stream": true,
        "messages": [
            { "role": "system", "content": sys_prompt },
            { "role": "user", "content": text }
        ]
    });
    if !is_reasoner {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("temperature".to_string(), json!(0.2));
        }
    }

    let body_json = serde_json::to_string(&payload)
        .map_err(|e| format!("序列化翻译请求失败：{e}"))?;
    let bearer_opt = if bearer.is_empty() {
        None
    } else {
        Some(bearer)
    };

    let handle = open_post_request(
        &endpoint,
        bearer_opt,
        "text/event-stream",
        &body_json,
        timeout_ms,
        Some(cancel),
    )?;

    if !(200..=299).contains(&handle.status_code) {
        let err_body =
            read_response_body_bounded(&handle.req, MAX_ERR_BODY_BYTES, bearer_opt, Some(cancel))
                .unwrap_or_default();
        return Err(format_friendly_http_error(
            handle.status_code,
            &err_body,
            bearer_opt,
        ));
    }

    let mut pending_bytes: Vec<u8> = Vec::with_capacity(4096);
    let mut chunk = vec![0u8; READ_CHUNK_BYTES];
    let mut accumulated = String::new();
    let mut notified_reasoning = false;
    let mut got_content = false;
    let mut stream_done = false;

    let mut dispatch_line = |line: &str| -> bool {
        match parse_sse_data_line(line) {
            SseLineAction::Skip => false,
            SseLineAction::Done => true,
            SseLineAction::Reasoning => {
                if !notified_reasoning && !got_content {
                    notified_reasoning = true;
                    on_event(TranslateStreamEvent::Reasoning);
                }
                false
            }
            SseLineAction::Delta(delta) => {
                got_content = true;
                accumulated.push_str(&delta);
                on_event(TranslateStreamEvent::Delta(delta));
                false
            }
        }
    };

    while !stream_done {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消翻译。".to_string());
        }

        let mut avail: u32 = 0;
        unsafe {
            WinHttpQueryDataAvailable(handle.req.raw(), &mut avail)
                .map_err(|e| sanitize_error(&format!("查询翻译流数据失败：{e}"), bearer_opt))?;
        }
        if avail == 0 {
            break;
        }

        let to_read = (avail as usize).min(chunk.len());
        let mut read_bytes: u32 = 0;
        unsafe {
            WinHttpReadData(
                handle.req.raw(),
                chunk.as_mut_ptr().cast(),
                to_read as u32,
                &mut read_bytes,
            )
            .map_err(|e| sanitize_error(&format!("读取翻译流数据失败：{e}"), bearer_opt))?;
        }
        if read_bytes == 0 {
            break;
        }

        pending_bytes.extend_from_slice(&chunk[..read_bytes as usize]);
        let mut consumed = 0usize;
        for (idx, &b) in pending_bytes.iter().enumerate() {
            if b == b'\n' {
                let raw_line = &pending_bytes[consumed..idx];
                consumed = idx + 1;
                let line = String::from_utf8_lossy(raw_line);
                if dispatch_line(line.trim_end_matches('\r')) {
                    stream_done = true;
                    break;
                }
            }
        }
        if consumed > 0 {
            pending_bytes.drain(..consumed);
        }
    }

    if !stream_done && !pending_bytes.is_empty() {
        let tail = String::from_utf8_lossy(&pending_bytes);
        let _ = dispatch_line(tail.trim_end_matches('\r'));
    }

    if cancel.load(Ordering::Relaxed) {
        return Err("已取消翻译。".to_string());
    }

    Ok(TranslateResult {
        text: accumulated.trim().to_string(),
        model,
        effective_target,
        elapsed_secs: start.elapsed().as_secs_f64(),
    })
}

pub fn test_deepseek_connection(
    ai: &AiConfigSnapshot,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let tcfg = TranslateConfigSnapshot {
        source_lang: "en".to_string(),
        target_lang: "zh".to_string(),
        scene: "general".to_string(),
        model_tier: "standard".to_string(),
        ..Default::default()
    };
    let res = stream_translate_text(ai, &tcfg, "Hello, DeepSeek!", cancel, &mut |_| {})?;
    let ms = (res.elapsed_secs * 1000.0).round() as u64;
    Ok(format!(
        "连接成功！（模型 {} · 耗时 {} ms · 测试返回：{}）",
        res.model, ms, res.text
    ))
}

// ============================================================================
// 4. AI Desktop Smart Classification (Tab 6) & Diagnostic Log Path
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiZoneSuggestion {
    pub item_id: String,
    pub item_name: String,
    pub full_path: String,
    pub suggested_zone_id: String,
    pub suggested_zone_name: String,
    pub reason: String,
}

fn strip_markdown_code_fences(raw: &str) -> &str {
    let mut s = raw.trim();
    if let Some(after) = s.strip_prefix("```") {
        let after = after.trim_start();
        let after = if after.len() >= 4 && after[..4].eq_ignore_ascii_case("json") {
            &after[4..]
        } else {
            after
        };
        s = after.trim_start();
    }
    if let Some(before) = s.strip_suffix("```") {
        s = before.trim_end();
    }
    s.trim()
}

pub fn parse_ai_suggestions_json(
    raw: &str,
    items: &[CleanupDesktopItem],
    zones: &[ZoneConfig],
) -> Result<Vec<AiZoneSuggestion>, String> {
    let cleaned = strip_markdown_code_fences(raw);
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }

    let arr: Vec<Value> = serde_json::from_str(cleaned)
        .map_err(|e| format!("解析 AI 分区建议 JSON 失败：{e}"))?;

    let item_by_id: HashMap<&str, &CleanupDesktopItem> =
        items.iter().map(|it| (it.id.as_str(), it)).collect();
    let zone_by_lower: HashMap<String, &ZoneConfig> = zones
        .iter()
        .map(|z| (z.id.trim().to_ascii_lowercase(), z))
        .collect();

    let mut out = Vec::new();
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let item_id = obj
            .get("itemId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let zone_id = obj
            .get("suggestedZoneId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();

        let Some(&item) = item_by_id.get(item_id) else {
            continue;
        };
        let Some(&zone) = zone_by_lower.get(&zone_id.to_ascii_lowercase()) else {
            continue;
        };

        let reason = obj
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("AI 建议")
            .to_string();

        out.push(AiZoneSuggestion {
            item_id: item.id.clone(),
            item_name: item.name.clone(),
            full_path: item.full_path.clone(),
            suggested_zone_id: zone.id.clone(),
            suggested_zone_name: zone.name.clone(),
            reason,
        });
    }

    Ok(out)
}

/// Sends at most 25 non-self desktop metadata entries (NEVER file contents) to the configured
/// OpenAI-compatible chat endpoint and returns validated zone suggestions.
pub fn request_ai_desktop_suggestions(
    ai: &AiConfigSnapshot,
    items: &[CleanupDesktopItem],
    zones: &[ZoneConfig],
    cancel: &AtomicBool,
) -> Result<Vec<AiZoneSuggestion>, String> {
    if !ai.enabled || ai.base_url.trim().is_empty() || ai.model.trim().is_empty() {
        return Err("请先勾选启用 AI 并填写接口地址与模型名。".to_string());
    }
    let bearer = ai.api_key_plain.trim();
    if requires_api_key(&ai.base_url) && bearer.is_empty() {
        return Err("请先填写 AI API Key（或改用本地 Ollama 地址）。".to_string());
    }
    if zones.is_empty() {
        return Err("当前未配置任何桌面分区。".to_string());
    }

    let zone_meta: Vec<Value> = zones
        .iter()
        .map(|z| json!({ "id": z.id, "name": z.name }))
        .collect();
    let item_meta: Vec<Value> = items
        .iter()
        .filter(|it| !it.is_self_project)
        .take(MAX_AI_SUGGEST_ITEMS)
        .map(|it| {
            let children: Vec<&str> = it.top_children.iter().take(4).map(String::as_str).collect();
            json!({
                "id": it.id,
                "name": it.name,
                "kind": it.kind,
                "ext": it.extension,
                "zone": it.zone_id,
                "children": children,
            })
        })
        .collect();

    if item_meta.is_empty() {
        return Ok(Vec::new());
    }

    let zones_json = serde_json::to_string(&zone_meta).unwrap_or_else(|_| "[]".to_string());
    let items_json = serde_json::to_string(&item_meta).unwrap_or_else(|_| "[]".to_string());
    let prompt = format!(
        "你是桌面整理助手。请根据以下桌面文件元信息（不含文件内容），针对命名混乱或分区不够准确的条目，输出 JSON 数组：[{{\"itemId\":\"...\",\"suggestedZoneId\":\"...\",\"suggestedName\":\"可选\",\"reason\":\"简短中文理由\"}}]，不要输出 Markdown 代码块。\n分区：{zones_json}\n文件：{items_json}"
    );

    let payload = json!({
        "model": ai.model.trim(),
        "temperature": 0.2,
        "messages": [
            { "role": "system", "content": "你只输出合法的 JSON 数组。" },
            { "role": "user", "content": prompt }
        ]
    });
    let body_json = serde_json::to_string(&payload)
        .map_err(|e| format!("序列化 AI 诊断请求失败：{e}"))?;
    let endpoint = resolve_chat_completions_url(&ai.base_url);
    let bearer_opt = if bearer.is_empty() {
        None
    } else {
        Some(bearer)
    };

    let resp_body = http_post_json(
        &endpoint,
        bearer_opt,
        &body_json,
        AI_SUGGEST_TIMEOUT_MS,
        Some(cancel),
    )?;

    let root: Value = serde_json::from_str(&resp_body)
        .map_err(|e| format!("解析 AI 接口响应 JSON 失败：{e}"))?;
    let content = root
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("[]");

    parse_ai_suggestions_json(content, items, zones)
}

/// Returns `%APPDATA%\DeskPilot\logs`, falling back gracefully if `APPDATA` is unset.
pub fn diag_log_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let trimmed = appdata.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("DeskPilot").join("logs");
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("logs");
        }
    }
    PathBuf::from("logs")
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_desktop_item(id: &str, name: &str, path: &str) -> CleanupDesktopItem {
        CleanupDesktopItem {
            id: id.to_string(),
            name: name.to_string(),
            display_name: name.to_string(),
            full_path: path.to_string(),
            source: "user".to_string(),
            kind: "file".to_string(),
            is_dir: false,
            extension: ".pdf".to_string(),
            size_bytes: 1024,
            size_approx: false,
            file_count: 1,
            modified_secs: 0,
            days_since_modified: 1,
            is_protected: false,
            is_self_project: false,
            is_pinned_tile: false,
            shortcut_target: None,
            is_broken_shortcut: false,
            is_empty: false,
            is_loose_file: true,
            zone_id: "misc".to_string(),
            file_type_group: "文档".to_string(),
            top_children: Vec::new(),
        }
    }

    fn sample_zone(id: &str, name: &str) -> ZoneConfig {
        ZoneConfig {
            id: id.to_string(),
            name: name.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn config_snapshots_and_dpapi_roundtrip() {
        let dummy_path = std::env::temp_dir().join(format!(
            "deskpilot_ai_store_unit_test_{}.json",
            std::process::id()
        ));
        let mut store = ConfigStore::load_from(dummy_path);
        assert_eq!(load_ai_config(&store), AiConfigSnapshot::default());
        assert_eq!(
            load_translate_config(&store),
            TranslateConfigSnapshot::default()
        );
        assert_eq!(
            load_autowatch_config(&store),
            AutoWatchConfigSnapshot::default()
        );

        let ai = AiConfigSnapshot {
            enabled: true,
            base_url: "https://api.deepseek.com/v1/".to_string(),
            api_key_plain: "sk-unit-test-secret-987654".to_string(),
            model: "deepseek-reasoner".to_string(),
        };
        save_ai_config(&mut store, &ai).expect("save ai");

        let stored_raw = store.get_str(("Ai", "ApiKey"), "");
        assert!(stored_raw.starts_with(dpapi::DPAPI_PREFIX));
        assert!(!stored_raw.contains("sk-unit-test-secret-987654"));
        assert_eq!(load_ai_config(&store), ai);

        let tcfg = TranslateConfigSnapshot {
            source_lang: "tl".to_string(),
            target_lang: "zh".to_string(),
            scene: "ecommerce".to_string(),
            model_tier: "advanced".to_string(),
            auto_translate_on_input: false,
            global_hotkey_enabled: false,
            screenshot_hotkey: "Ctrl+Alt+D".to_string(),
            default_overlay_mode: false,
        };
        save_translate_config(&mut store, &tcfg);
        assert_eq!(load_translate_config(&store), tcfg);

        let watch = AutoWatchConfigSnapshot {
            enabled: true,
            auto_position_new_icons: false,
            auto_folder_loose_files: true,
            cooldown_seconds: 99999,
        };
        save_autowatch_config(&mut store, &watch);
        let loaded_watch = load_autowatch_config(&store);
        assert!(loaded_watch.enabled);
        assert!(!loaded_watch.auto_position_new_icons);
        assert_eq!(loaded_watch.cooldown_seconds, 3600);
        assert_eq!(SOURCE_LANGUAGES.len(), 24);
        assert_eq!(TARGET_LANGUAGES.len(), 24);
        assert_eq!(TRANSLATE_SCENES.len(), 6);
    }

    #[test]
    fn endpoint_model_and_localhost_resolution() {
        assert_eq!(
            resolve_chat_completions_url(""),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            resolve_chat_completions_url("https://api.deepseek.com/v1///"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            resolve_chat_completions_url("https://example.com/v1/chat/completions"),
            "https://example.com/v1/chat/completions"
        );

        let ds = AiConfigSnapshot::default();
        assert_eq!(resolve_translate_model(&ds, "standard"), "deepseek-chat");
        assert_eq!(resolve_translate_model(&ds, "advanced"), "deepseek-reasoner");

        let ollama = AiConfigSnapshot {
            enabled: true,
            base_url: "http://127.0.0.1:11434/v1".to_string(),
            api_key_plain: String::new(),
            model: "qwen2.5:14b".to_string(),
        };
        assert_eq!(resolve_translate_model(&ollama, "advanced"), "qwen2.5:14b");
        assert!(is_localhost_url(&ollama.base_url));
        assert!(is_localhost_url("http://LOCALHOST:8000/v1"));
        assert!(!requires_api_key(&ollama.base_url));
        assert!(requires_api_key(DEFAULT_AI_BASE_URL));
    }

    #[test]
    fn smart_target_lang_auto_flip_and_prompt_rules() {
        // Pure Chinese -> flips to English
        assert_eq!(
            resolve_effective_target_lang("auto", "zh", "你好世界，今天天气真好"),
            "en"
        );
        assert_eq!(resolve_effective_target_lang("auto", "auto", "纯中文句子"), "en");

        // Pure English -> flips to Chinese
        assert_eq!(
            resolve_effective_target_lang("auto", "en", "Hello DeepSeek world"),
            "zh"
        );
        assert_eq!(
            resolve_effective_target_lang("auto", "auto", "Hello DeepSeek world"),
            "zh"
        );

        // Mixed Chinese + foreign -> MUST stay Chinese (never flip away)
        assert_eq!(
            resolve_effective_target_lang("auto", "zh", "订单状态 Magandang umaga po"),
            "zh"
        );
        assert_eq!(
            resolve_effective_target_lang("auto", "auto", "这个 API timeout 了"),
            "zh"
        );

        // Explicit source language disables auto-flip
        assert_eq!(resolve_effective_target_lang("zh", "zh", "你好世界"), "zh");

        let prompt_zh = build_text_system_prompt("auto", "zh", "tech");
        assert!(prompt_zh.contains("软件工程与编程技术"));
        assert!(prompt_zh.contains("中外交杂强制规则"));

        let prompt_tl = build_text_system_prompt("zh", "tl", "ecommerce");
        assert!(prompt_tl.contains("跨境电商"));
        assert!(prompt_tl.contains("菲律宾语地道表达规则"));
    }

    #[test]
    fn sse_line_parser_handles_deltas_reasoning_done_and_comments() {
        assert_eq!(parse_sse_data_line(""), SseLineAction::Skip);
        assert_eq!(parse_sse_data_line(": keep-alive"), SseLineAction::Skip);
        assert_eq!(parse_sse_data_line("data: [DONE]"), SseLineAction::Done);
        assert_eq!(
            parse_sse_data_line(r#"data: {"choices":[{"delta":{"reasoning_content":"step 1"}}]}"#),
            SseLineAction::Reasoning
        );
        assert_eq!(
            parse_sse_data_line(r#"data: {"choices":[{"delta":{"content":"你好"}}]}"#),
            SseLineAction::Delta("你好".to_string())
        );
        assert_eq!(
            parse_sse_data_line("data: {malformed json"),
            SseLineAction::Skip
        );
    }

    #[test]
    fn parse_ai_suggestions_json_strips_fences_and_filters_invalid_entries() {
        let items = vec![
            sample_desktop_item("it_1", "季度汇报.pdf", r"C:\Users\Demo\Desktop\季度汇报.pdf"),
            sample_desktop_item("it_2", "vscode.lnk", r"C:\Users\Demo\Desktop\vscode.lnk"),
        ];
        let zones = vec![sample_zone("docs", "办公文档"), sample_zone("dev", "开发工具")];

        let fenced = "```json\n[\
            {\"itemId\":\"it_1\",\"suggestedZoneId\":\"DOCS\",\"reason\":\"属于办公汇报文档\"},\
            {\"itemId\":\"it_2\",\"suggestedZoneId\":\"nonexistent\",\"reason\":\"无效分区应过滤\"},\
            {\"itemId\":\"missing_id\",\"suggestedZoneId\":\"dev\",\"reason\":\"无效条目应过滤\"},\
            {\"itemId\":\"it_2\",\"suggestedZoneId\":\"dev\",\"reason\":\"\"}\
        ]\n```";

        let parsed = parse_ai_suggestions_json(fenced, &items, &zones).expect("parse suggestions");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].item_id, "it_1");
        assert_eq!(parsed[0].suggested_zone_id, "docs");
        assert_eq!(parsed[0].suggested_zone_name, "办公文档");
        assert_eq!(parsed[0].reason, "属于办公汇报文档");
        assert_eq!(parsed[1].item_id, "it_2");
        assert_eq!(parsed[1].suggested_zone_id, "dev");
        assert_eq!(parsed[1].reason, "AI 建议");
    }

    #[test]
    fn friendly_http_error_redacts_api_key_and_diag_log_dir_valid() {
        let key = "sk-live-super-secret-001";
        assert!(format_friendly_http_error(401, "", Some(key)).contains("HTTP 401"));
        assert!(format_friendly_http_error(402, "", Some(key)).contains("HTTP 402"));
        assert!(format_friendly_http_error(429, "", Some(key)).contains("HTTP 429"));
        assert!(format_friendly_http_error(404, "", Some(key)).contains("HTTP 404"));
        assert!(format_friendly_http_error(503, "", Some(key)).contains("HTTP 503"));

        let body = format!(r#"{{"error":{{"message":"Bad request with {key}"}}}}"#);
        let msg = format_friendly_http_error(400, &body, Some(key));
        assert!(!msg.contains(key));
        assert!(msg.contains("[REDACTED]"));

        let log_dir = diag_log_dir();
        assert!(log_dir.ends_with("logs"));
    }
}
