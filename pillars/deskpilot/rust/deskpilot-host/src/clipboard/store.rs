//! Clipboard history data model, secret redaction, DPAPI encryption & TSV persistence.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardKind {
    Text,
    Image,
    Files,
}

#[derive(Debug, Clone)]
pub struct ClipboardEntry {
    pub kind: ClipboardKind,
    pub text: String,
    pub preview: String,
    pub hash: u64,
    pub pinned: bool,
    pub thumb_w: u32,
    pub thumb_h: u32,
    pub thumb_pbgra: Vec<u8>,
    pub raw_dib: Vec<u8>,
}

/// Exact 1:1 Rust port of `ClipboardHistoryService.cs` credential/secret filter.
pub fn is_sensitive_text(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains("-----BEGIN ") && trimmed.contains("PRIVATE KEY-----") {
        return true;
    }
    for token in trimmed.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';')) {
        let t = token.trim();
        if t.len() >= 21 && t.starts_with("sk-") && is_token_chars(&t[3..]) {
            return true;
        }
        if t.len() >= 24 && t.starts_with("ghp_") && t[4..].bytes().all(|b| b.is_ascii_alphanumeric()) {
            return true;
        }
        if t.len() >= 31 && t.starts_with("github_pat_") && is_token_chars(&t[11..]) {
            return true;
        }
        if t.len() == 20 && t.starts_with("AKIA") && t[4..].bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
            return true;
        }
        if t.len() >= 34 && t.starts_with("AIza") && is_token_chars(&t[4..]) {
            return true;
        }
        if t.len() >= 15 && t.starts_with("xox") && t.as_bytes().get(4) == Some(&b'-') {
            return true;
        }
        if t.starts_with("eyJ") {
            let parts: Vec<&str> = t.split('.').collect();
            if parts.len() == 3 && parts[0].len() >= 10 && parts[1].starts_with("eyJ") && parts[2].len() >= 10 {
                return true;
            }
        }
    }

    let lower = trimmed.to_ascii_lowercase();
    if let Some(pos) = lower.find("bearer ") {
        let rest = trimmed[pos + 7..].trim_start();
        let tok_len = rest
            .bytes()
            .take_while(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+' | b'/' | b'='))
            .count();
        if tok_len >= 20 {
            return true;
        }
    }

    const KEYS: &[&str] = &[
        "password",
        "passwd",
        "pwd",
        "secret",
        "api_key",
        "api-key",
        "apikey",
        "access_token",
        "access-token",
        "private_key",
        "private-key",
        "client_secret",
        "client-secret",
    ];
    for key in KEYS {
        let mut search_from = 0;
        while let Some(idx) = lower[search_from..].find(key) {
            let abs = search_from + idx;
            let after = &trimmed[abs + key.len()..].trim_start();
            if let Some(val) = after.strip_prefix(':').or_else(|| after.strip_prefix('=')) {
                let v = val.trim_start();
                let v_len = v
                    .bytes()
                    .take_while(|&b| !b.is_ascii_whitespace() && b != b'"' && b != b'\'')
                    .count();
                if v_len >= 4 {
                    return true;
                }
            }
            search_from = abs + key.len();
        }
    }
    false
}

fn is_token_chars(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn fnv1a_hash_bytes(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn fnv1a_hash(s: &str) -> u64 {
    fnv1a_hash_bytes(s.as_bytes())
}

pub fn dpapi_protect(plain: &[u8]) -> Option<Vec<u8>> {
    if plain.is_empty() {
        return Some(Vec::new());
    }
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            null(),
            &entropy,
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pbData.is_null() {
        return None;
    }
    let result = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec() };
    unsafe { LocalFree(out_blob.pbData as *mut _) };
    Some(result)
}

pub fn dpapi_unprotect(cipher: &[u8]) -> Option<Vec<u8>> {
    if cipher.is_empty() {
        return Some(Vec::new());
    }
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            null_mut(),
            &entropy,
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pbData.is_null() {
        return None;
    }
    let result = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec() };
    unsafe { LocalFree(out_blob.pbData as *mut _) };
    Some(result)
}

pub struct ClipboardStore {
    pub entries: Vec<ClipboardEntry>,
    pub max_items: usize,
    pub max_image_memory_bytes: usize,
    pub filter_sensitive: bool,
    pub persist_history: bool,
    pub storage_path: Option<PathBuf>,
}

impl ClipboardStore {
    pub fn new(cfg: &ClipboardHistoryConfig, storage_override: Option<PathBuf>) -> Self {
        let (_, max_image_memory_bytes) = resolve_clipboard_prefs();
        Self::new_with_image_budget(cfg, storage_override, max_image_memory_bytes)
    }

    pub fn new_with_image_budget(
        cfg: &ClipboardHistoryConfig,
        storage_override: Option<PathBuf>,
        max_image_memory_bytes: usize,
    ) -> Self {
        let storage_path = storage_override.or_else(|| {
            std::env::var("APPDATA")
                .ok()
                .map(|a| PathBuf::from(a).join("DeskPilot").join("clipboard_rust.dpapi"))
        });
        let mut store = Self {
            entries: Vec::new(),
            max_items: cfg.max_items.clamp(10, 300),
            max_image_memory_bytes: max_image_memory_bytes.max(64 * 1024),
            filter_sensitive: cfg.filter_sensitive,
            persist_history: cfg.persist_history,
            storage_path,
        };
        if store.persist_history {
            store.load_encrypted();
        }
        store
    }

    pub fn push_text(&mut self, text: &str) -> bool {
        if text.trim().is_empty() || text.len() > 262_144 {
            return false;
        }
        if self.filter_sensitive && is_sensitive_text(text) {
            return false;
        }
        let hash = fnv1a_hash(text);
        if let Some(pos) = self.entries.iter().position(|e| e.kind == ClipboardKind::Text && e.hash == hash) {
            let entry = self.entries.remove(pos);
            self.entries.insert(0, entry);
            if self.persist_history {
                self.save_encrypted();
            }
            return true;
        }
        let preview = make_text_preview(text);
        self.entries.insert(
            0,
            ClipboardEntry {
                kind: ClipboardKind::Text,
                text: text.to_string(),
                preview,
                hash,
                pinned: false,
                thumb_w: 0,
                thumb_h: 0,
                thumb_pbgra: Vec::new(),
                raw_dib: Vec::new(),
            },
        );
        self.trim_cap();
        if self.persist_history {
            self.save_encrypted();
        }
        true
    }

    pub fn push_files(&mut self, paths: &[String]) -> bool {
        let cleaned: Vec<String> = paths
            .iter()
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect();
        if cleaned.is_empty() {
            return false;
        }
        let joined = cleaned.join("\n");
        let hash = fnv1a_hash(&joined);
        if let Some(pos) = self.entries.iter().position(|e| e.kind == ClipboardKind::Files && e.hash == hash) {
            let entry = self.entries.remove(pos);
            self.entries.insert(0, entry);
            if self.persist_history {
                self.save_encrypted();
            }
            return true;
        }
        let preview = make_files_preview(&cleaned);
        self.entries.insert(
            0,
            ClipboardEntry {
                kind: ClipboardKind::Files,
                text: joined,
                preview,
                hash,
                pinned: false,
                thumb_w: 0,
                thumb_h: 0,
                thumb_pbgra: Vec::new(),
                raw_dib: Vec::new(),
            },
        );
        self.trim_cap();
        if self.persist_history {
            self.save_encrypted();
        }
        true
    }

    pub fn push_image(
        &mut self,
        img_w: i32,
        img_h: i32,
        thumb_w: u32,
        thumb_h: u32,
        thumb_pbgra: Vec<u8>,
        raw_dib: Vec<u8>,
    ) -> bool {
        if raw_dib.is_empty() || thumb_pbgra.is_empty() {
            return false;
        }
        let hash = fnv1a_hash_bytes(&thumb_pbgra);
        if let Some(pos) = self.entries.iter().position(|e| e.kind == ClipboardKind::Image && e.hash == hash) {
            let entry = self.entries.remove(pos);
            self.entries.insert(0, entry);
            if self.persist_history {
                self.save_encrypted();
            }
            return true;
        }
        self.entries.insert(
            0,
            ClipboardEntry {
                kind: ClipboardKind::Image,
                text: format!("[图片 {} × {}]", img_w, img_h),
                preview: format!("剪贴板截图 {} × {} px", img_w, img_h),
                hash,
                pinned: false,
                thumb_w,
                thumb_h,
                thumb_pbgra,
                raw_dib,
            },
        );
        self.enforce_image_memory_cap();
        let kept = self
            .entries
            .first()
            .is_some_and(|e| e.kind == ClipboardKind::Image && e.hash == hash);
        self.trim_cap();
        if self.persist_history {
            self.save_encrypted();
        }
        kept
    }

    pub(super) fn enforce_image_memory_cap(&mut self) {
        let mut total_bytes: usize = self
            .entries
            .iter()
            .filter(|e| e.kind == ClipboardKind::Image)
            .map(|e| e.raw_dib.len() + e.thumb_pbgra.len())
            .sum();
        let mut img_count = self
            .entries
            .iter()
            .filter(|e| e.kind == ClipboardKind::Image)
            .count();

        // Keep at least the newest image (index 0 if image) while evicting oldest unpinned,
        // then oldest pinned (excluding index 0) to stay within `max_image_memory_bytes` & 16 items.
        for allow_pinned in [false, true] {
            while total_bytes > self.max_image_memory_bytes || img_count > 16 {
                let victim = self
                    .entries
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(idx, e)| {
                        *idx > 0
                            && e.kind == ClipboardKind::Image
                            && (allow_pinned || !e.pinned)
                    })
                    .map(|(idx, _)| idx);
                let Some(idx) = victim else {
                    break;
                };
                let removed = self.entries.remove(idx);
                total_bytes = total_bytes
                    .saturating_sub(removed.raw_dib.len() + removed.thumb_pbgra.len());
                img_count = img_count.saturating_sub(1);
            }
        }

        // Strict upper bound: if a single oversized image (e.g. a 33-48 MiB 4K screenshot at index 0)
        // STILL exceeds `max_image_memory_bytes`, downscale its DIB to fit the budget (preserving
        // native CF_DIB paste-back), or evict it if it cannot be fitted.
        if total_bytes > self.max_image_memory_bytes {
            if let Some(idx) = self.entries.iter().position(|e| e.kind == ClipboardKind::Image) {
                let thumb_len = self.entries[idx].thumb_pbgra.len();
                let dib_budget = self.max_image_memory_bytes.saturating_sub(thumb_len);
                if self.entries[idx].raw_dib.len() > dib_budget {
                    if let Some(shrunk) =
                        win32_io::downscale_dib_to_budget(&self.entries[idx].raw_dib, dib_budget)
                    {
                        if shrunk.len().saturating_add(thumb_len) <= self.max_image_memory_bytes {
                            self.entries[idx].raw_dib = shrunk;
                        } else {
                            self.entries.remove(idx);
                        }
                    } else {
                        self.entries.remove(idx);
                    }
                }
            }
        }
    }

    pub fn toggle_pin(&mut self, idx: usize) {
        if let Some(e) = self.entries.get_mut(idx) {
            e.pinned = !e.pinned;
            if self.persist_history {
                self.save_encrypted();
            }
        }
    }

    pub fn remove_at(&mut self, idx: usize) {
        if idx < self.entries.len() {
            self.entries.remove(idx);
            if self.persist_history {
                self.save_encrypted();
            }
        }
    }

    pub fn clear_unpinned(&mut self) {
        self.entries.retain(|e| e.pinned);
        if self.persist_history {
            self.save_encrypted();
        }
    }

    fn trim_cap(&mut self) {
        while self.entries.len() > self.max_items {
            if let Some(idx) = self.entries.iter().rposition(|e| !e.pinned) {
                self.entries.remove(idx);
            } else {
                break;
            }
        }
    }

    pub fn save_encrypted(&self) -> bool {
        let Some(path) = self.storage_path.as_deref() else {
            return false;
        };
        let payload = serialize_entries_tsv(
            &self.entries,
            self.filter_sensitive,
            self.max_image_memory_bytes,
        );
        let Some(cipher) = dpapi_protect(payload.as_bytes()) else {
            return false;
        };
        if let Some(parent) = Path::new(path).parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("dpapi.tmp");
        if fs::write(&tmp, &cipher).is_ok() {
            if fs::rename(&tmp, path).is_ok() {
                return true;
            }
            let _ = fs::remove_file(&tmp);
        }
        fs::write(path, cipher).is_ok()
    }

    pub fn load_encrypted(&mut self) -> bool {
        let Some(path) = self.storage_path.as_deref() else {
            return false;
        };
        let Ok(cipher) = fs::read(path) else {
            return false;
        };
        let Some(plain) = dpapi_unprotect(&cipher) else {
            return false;
        };
        let text = String::from_utf8_lossy(&plain);
        self.entries = deserialize_entries_tsv(
            &text,
            self.max_items,
            self.filter_sensitive,
            self.max_image_memory_bytes,
        );
        true
    }
}

fn make_text_preview(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(2)
        .collect::<Vec<_>>()
        .join(" · ")
        .chars()
        .take(120)
        .collect()
}

fn make_files_preview(paths: &[String]) -> String {
    if paths.is_empty() {
        return String::new();
    }
    let first_name = Path::new(&paths[0])
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| paths[0].clone());
    if paths.len() == 1 {
        format!("{}  ({})", first_name, paths[0])
    } else {
        format!("{} 等 {} 个文件", first_name, paths.len())
    }
}

fn escape_tsv(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

fn unescape_tsv(body: &str) -> String {
    let mut text = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => text.push('\n'),
                Some('r') => text.push('\r'),
                Some('t') => text.push('\t'),
                Some(other) => text.push(other),
                None => break,
            }
        } else {
            text.push(ch);
        }
    }
    text
}

fn b64_encode(data: &[u8]) -> String {
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TBL[((n >> 18) & 63) as usize] as char);
        out.push(TBL[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TBL[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TBL[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return Some(Vec::new());
    }
    if bytes.len() % 4 != 0 {
        return None;
    }
    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.chunks_exact(4) {
        let v0 = val(chunk[0])?;
        let v1 = val(chunk[1])?;
        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';
        let v2 = if pad2 { 0 } else { val(chunk[2])? };
        let v3 = if pad3 { 0 } else { val(chunk[3])? };
        let n = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push(((n >> 16) & 0xFF) as u8);
        if !pad2 {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if !pad3 {
            out.push((n & 0xFF) as u8);
        }
    }
    Some(out)
}

fn serialize_entries_tsv(
    entries: &[ClipboardEntry],
    filter_sensitive: bool,
    max_image_bytes: usize,
) -> String {
    let mut out = String::new();
    let mut persisted_img_bytes = 0usize;
    for e in entries {
        let pin = if e.pinned { "1" } else { "0" };
        match e.kind {
            ClipboardKind::Text => {
                if filter_sensitive && is_sensitive_text(&e.text) {
                    continue;
                }
                out.push_str("T\t");
                out.push_str(pin);
                out.push('\t');
                out.push_str(&escape_tsv(&e.text));
                out.push('\n');
            }
            ClipboardKind::Files => {
                if e.text.trim().is_empty() {
                    continue;
                }
                out.push_str("F\t");
                out.push_str(pin);
                out.push('\t');
                out.push_str(&escape_tsv(&e.text));
                out.push('\n');
            }
            ClipboardKind::Image => {
                let entry_bytes = e.thumb_pbgra.len() + e.raw_dib.len();
                if e.thumb_pbgra.is_empty()
                    || e.raw_dib.is_empty()
                    || persisted_img_bytes.saturating_add(entry_bytes) > max_image_bytes
                {
                    continue;
                }
                persisted_img_bytes = persisted_img_bytes.saturating_add(entry_bytes);
                out.push_str("I\t");
                out.push_str(pin);
                out.push('\t');
                out.push_str(&escape_tsv(&e.text));
                out.push('\t');
                out.push_str(&escape_tsv(&e.preview));
                out.push('\t');
                out.push_str(&format!("{}x{}", e.thumb_w, e.thumb_h));
                out.push('\t');
                out.push_str(&b64_encode(&e.thumb_pbgra));
                out.push('\t');
                out.push_str(&b64_encode(&e.raw_dib));
                out.push('\n');
            }
        }
    }
    out
}

pub(super) fn deserialize_entries_tsv(
    raw: &str,
    cap: usize,
    filter_sensitive: bool,
    max_image_bytes: usize,
) -> Vec<ClipboardEntry> {
    let mut out = Vec::new();
    let mut loaded_img_bytes = 0usize;
    for line in raw.lines() {
        if out.len() >= cap {
            break;
        }
        let Some((tag, rest)) = line.split_once('\t') else {
            continue;
        };
        match tag {
            // Legacy V1 format: "0\t<escaped>" or "1\t<escaped>"
            "0" | "1" => {
                let text = unescape_tsv(rest);
                if text.trim().is_empty() || (filter_sensitive && is_sensitive_text(&text)) {
                    continue;
                }
                let preview = make_text_preview(&text);
                let hash = fnv1a_hash(&text);
                out.push(ClipboardEntry {
                    kind: ClipboardKind::Text,
                    text,
                    preview,
                    hash,
                    pinned: tag == "1",
                    thumb_w: 0,
                    thumb_h: 0,
                    thumb_pbgra: Vec::new(),
                    raw_dib: Vec::new(),
                });
            }
            "T" => {
                let Some((pin_s, body)) = rest.split_once('\t') else {
                    continue;
                };
                let text = unescape_tsv(body);
                if text.trim().is_empty() || (filter_sensitive && is_sensitive_text(&text)) {
                    continue;
                }
                let preview = make_text_preview(&text);
                let hash = fnv1a_hash(&text);
                out.push(ClipboardEntry {
                    kind: ClipboardKind::Text,
                    text,
                    preview,
                    hash,
                    pinned: pin_s == "1",
                    thumb_w: 0,
                    thumb_h: 0,
                    thumb_pbgra: Vec::new(),
                    raw_dib: Vec::new(),
                });
            }
            "F" => {
                let Some((pin_s, body)) = rest.split_once('\t') else {
                    continue;
                };
                let joined = unescape_tsv(body);
                let paths: Vec<String> = joined
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                if paths.is_empty() {
                    continue;
                }
                let clean_joined = paths.join("\n");
                let preview = make_files_preview(&paths);
                let hash = fnv1a_hash(&clean_joined);
                out.push(ClipboardEntry {
                    kind: ClipboardKind::Files,
                    text: clean_joined,
                    preview,
                    hash,
                    pinned: pin_s == "1",
                    thumb_w: 0,
                    thumb_h: 0,
                    thumb_pbgra: Vec::new(),
                    raw_dib: Vec::new(),
                });
            }
            "I" => {
                let cols: Vec<&str> = rest.split('\t').collect();
                if cols.len() < 6 {
                    continue;
                }
                let pin_s = cols[0];
                let text = unescape_tsv(cols[1]);
                let preview = unescape_tsv(cols[2]);
                let Some((tw_s, th_s)) = cols[3].split_once('x') else {
                    continue;
                };
                let (Ok(tw), Ok(th)) = (tw_s.parse::<u32>(), th_s.parse::<u32>()) else {
                    continue;
                };
                if tw == 0 || th == 0 || tw > 256 || th > 256 {
                    continue;
                }
                let (Some(thumb_pbgra), Some(raw_dib)) = (b64_decode(cols[4]), b64_decode(cols[5]))
                else {
                    continue;
                };
                if thumb_pbgra.len() != (tw as usize) * (th as usize) * 4 || raw_dib.is_empty() {
                    continue;
                }
                let entry_bytes = thumb_pbgra.len() + raw_dib.len();
                if loaded_img_bytes.saturating_add(entry_bytes) > max_image_bytes {
                    continue;
                }
                loaded_img_bytes = loaded_img_bytes.saturating_add(entry_bytes);
                let hash = fnv1a_hash_bytes(&thumb_pbgra);
                out.push(ClipboardEntry {
                    kind: ClipboardKind::Image,
                    text,
                    preview,
                    hash,
                    pinned: pin_s == "1",
                    thumb_w: tw,
                    thumb_h: th,
                    thumb_pbgra,
                    raw_dib,
                });
            }
            _ => {}
        }
    }
    out
}
