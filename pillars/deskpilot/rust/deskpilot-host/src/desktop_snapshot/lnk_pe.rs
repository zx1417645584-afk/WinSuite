use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::desktop::to_wide_z;

use super::{LnkMetadata, PeVersionInfo, normalize_ext};

// ============================================================================
// Pure-Rust MS-SHLLINK (`.lnk`) Binary Metadata Parser (zero COM risk)
// ============================================================================

fn read_le_u16(bytes: &[u8], off: usize) -> Option<u16> {
    let slice = bytes.get(off..off + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_le_u32(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_cstr_ascii_or_utf8(bytes: &[u8], start: usize) -> String {
    let Some(slice) = bytes.get(start..) else {
        return String::new();
    };
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).trim().to_string()
}

fn read_utf16le_nul(bytes: &[u8], start: usize) -> String {
    let Some(slice) = bytes.get(start..) else {
        return String::new();
    };
    let mut u16s = Vec::new();
    for chunk in slice.chunks_exact(2) {
        let v = u16::from_le_bytes([chunk[0], chunk[1]]);
        if v == 0 {
            break;
        }
        u16s.push(v);
    }
    String::from_utf16_lossy(&u16s).trim().to_string()
}

fn expand_windows_env_vars(raw: &str) -> String {
    if !raw.contains('%') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(p1) = rest.find('%') {
        out.push_str(&rest[..p1]);
        let after = &rest[p1 + 1..];
        if let Some(p2) = after.find('%') {
            let var_name = &after[..p2];
            if !var_name.is_empty() {
                if let Ok(val) = std::env::var(var_name) {
                    out.push_str(&val);
                    rest = &after[p2 + 1..];
                    continue;
                }
            }
            out.push('%');
            out.push_str(var_name);
            out.push('%');
            rest = &after[p2 + 1..];
        } else {
            out.push_str(&rest[p1..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Parses MS-SHLLINK `.lnk` bytes in pure Rust (thread-safe, zero COM) to extract
/// `target_path` (LinkInfo Unicode/ANSI -> EnvironmentVariableDataBlock -> RelativePath/IconLocation)
/// and `comment` (`HasName` StringData).
pub fn parse_lnk_metadata_bytes(bytes: &[u8], lnk_parent_dir: Option<&Path>) -> LnkMetadata {
    let mut meta = LnkMetadata::default();
    if bytes.len() < 76 {
        return meta;
    }
    // HeaderSize must be 0x4C (76)
    if read_le_u32(bytes, 0) != Some(0x4C) {
        return meta;
    }
    let flags = match read_le_u32(bytes, 20) {
        Some(f) => f,
        None => return meta,
    };

    const HAS_LINK_TARGET_ID_LIST: u32 = 0x0001;
    const HAS_LINK_INFO: u32 = 0x0002;
    const HAS_NAME: u32 = 0x0004;
    const HAS_RELATIVE_PATH: u32 = 0x0008;
    const HAS_WORKING_DIR: u32 = 0x0010;
    const HAS_ARGUMENTS: u32 = 0x0020;
    const HAS_ICON_LOCATION: u32 = 0x0040;
    const IS_UNICODE: u32 = 0x0080;

    let mut pos = 76usize;

    // 1. LinkTargetIDList
    if (flags & HAS_LINK_TARGET_ID_LIST) != 0 {
        let Some(id_size) = read_le_u16(bytes, pos) else {
            return meta;
        };
        pos = pos.saturating_add(2).saturating_add(id_size as usize);
        if pos > bytes.len() {
            return meta;
        }
    }

    // 2. LinkInfo
    if (flags & HAS_LINK_INFO) != 0 && pos + 28 <= bytes.len() {
        let li_start = pos;
        let li_size = read_le_u32(bytes, li_start).unwrap_or(0) as usize;
        let li_hdr_size = read_le_u32(bytes, li_start + 4).unwrap_or(0) as usize;
        let li_end = li_start.saturating_add(li_size).min(bytes.len());
        let li_slice = &bytes[li_start..li_end];

        let mut local_base = String::new();
        let mut common_suffix = String::new();

        if li_hdr_size >= 0x24 && li_slice.len() >= 0x24 {
            let uni_base_off = read_le_u32(li_slice, 28).unwrap_or(0) as usize;
            let uni_suf_off = read_le_u32(li_slice, 32).unwrap_or(0) as usize;
            if uni_base_off > 0 && uni_base_off < li_slice.len() {
                local_base = read_utf16le_nul(li_slice, uni_base_off);
            }
            if uni_suf_off > 0 && uni_suf_off < li_slice.len() {
                common_suffix = read_utf16le_nul(li_slice, uni_suf_off);
            }
        }
        if local_base.is_empty() && li_slice.len() >= 28 {
            let ansi_base_off = read_le_u32(li_slice, 16).unwrap_or(0) as usize;
            let ansi_suf_off = read_le_u32(li_slice, 24).unwrap_or(0) as usize;
            if ansi_base_off > 0 && ansi_base_off < li_slice.len() {
                local_base = read_cstr_ascii_or_utf8(li_slice, ansi_base_off);
            }
            if ansi_suf_off > 0 && ansi_suf_off < li_slice.len() {
                common_suffix = read_cstr_ascii_or_utf8(li_slice, ansi_suf_off);
            }
        }

        if !local_base.is_empty() {
            if !common_suffix.is_empty() {
                let sep = if local_base.ends_with('\\') || common_suffix.starts_with('\\') {
                    ""
                } else {
                    "\\"
                };
                meta.target_path = format!("{}{}{}", local_base, sep, common_suffix);
            } else {
                meta.target_path = local_base;
            }
        }

        pos = li_end;
    }

    // 3. StringData
    let is_unicode = (flags & IS_UNICODE) != 0;
    let read_string_data = |cur: &mut usize| -> Option<String> {
        let count = read_le_u16(bytes, *cur)? as usize;
        *cur = cur.saturating_add(2);
        if is_unicode {
            let byte_len = count.saturating_mul(2);
            let slice = bytes.get(*cur..cur.saturating_add(byte_len))?;
            *cur = cur.saturating_add(byte_len);
            let u16s: Vec<u16> = slice
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            Some(String::from_utf16_lossy(&u16s).trim().to_string())
        } else {
            let slice = bytes.get(*cur..cur.saturating_add(count))?;
            *cur = cur.saturating_add(count);
            Some(String::from_utf8_lossy(slice).trim().to_string())
        }
    };

    let mut rel_path = String::new();
    let mut working_dir = String::new();
    let mut icon_loc = String::new();

    if (flags & HAS_NAME) != 0 {
        if let Some(s) = read_string_data(&mut pos) {
            meta.comment = s;
        }
    }
    if (flags & HAS_RELATIVE_PATH) != 0 {
        if let Some(s) = read_string_data(&mut pos) {
            rel_path = s;
        }
    }
    if (flags & HAS_WORKING_DIR) != 0 {
        if let Some(s) = read_string_data(&mut pos) {
            working_dir = s;
        }
    }
    if (flags & HAS_ARGUMENTS) != 0 {
        let _ = read_string_data(&mut pos);
    }
    if (flags & HAS_ICON_LOCATION) != 0 {
        if let Some(s) = read_string_data(&mut pos) {
            icon_loc = s;
        }
    }

    // 4. ExtraData blocks (EnvironmentVariableDataBlock 0xA0000001)
    while pos + 4 <= bytes.len() {
        let block_size = read_le_u32(bytes, pos).unwrap_or(0) as usize;
        if block_size < 4 || pos + block_size > bytes.len() {
            break;
        }
        if block_size >= 8 {
            let sig = read_le_u32(bytes, pos + 4).unwrap_or(0);
            if sig == 0xA000_0001 && block_size >= 8 + 260 + 520 {
                let mut env_target = read_utf16le_nul(bytes, pos + 8 + 260);
                if env_target.is_empty() {
                    env_target = read_cstr_ascii_or_utf8(bytes, pos + 8);
                }
                if !env_target.is_empty() {
                    let expanded = expand_windows_env_vars(&env_target);
                    if meta.target_path.is_empty() || !Path::new(&meta.target_path).exists() {
                        meta.target_path = expanded;
                    }
                }
            }
        }
        pos += block_size;
    }

    if meta.target_path.is_empty() && !rel_path.is_empty() {
        let resolved = if let Some(parent) = lnk_parent_dir {
            parent.join(&rel_path).to_string_lossy().into_owned()
        } else if !working_dir.is_empty() {
            Path::new(&working_dir)
                .join(&rel_path)
                .to_string_lossy()
                .into_owned()
        } else {
            rel_path
        };
        meta.target_path = expand_windows_env_vars(&resolved);
    } else if meta.target_path.is_empty() && !icon_loc.is_empty() {
        meta.target_path = expand_windows_env_vars(&icon_loc);
    }

    meta
}

/// Reads and parses a `.lnk` file on disk (capped at 256 KB for safety).
pub fn read_lnk_metadata(lnk_path: &Path) -> LnkMetadata {
    let Ok(mut f) = File::open(lnk_path) else {
        return LnkMetadata::default();
    };
    let mut buf = Vec::new();
    let _ = f.by_ref().take(256 * 1024).read_to_end(&mut buf);
    parse_lnk_metadata_bytes(&buf, lnk_path.parent())
}

// ============================================================================
// Win32 PE `FileVersionInfo` Reader via `version.dll` (cached, zero Cargo churn)
// ============================================================================

struct VersionDllApi {
    get_size: unsafe extern "system" fn(*const u16, *mut u32) -> u32,
    get_info: unsafe extern "system" fn(*const u16, u32, u32, *mut c_void) -> i32,
    ver_query: unsafe extern "system" fn(*const c_void, *const u16, *mut *mut c_void, *mut u32) -> i32,
}

fn load_version_dll() -> Option<&'static VersionDllApi> {
    static API: OnceLock<Option<VersionDllApi>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let w = to_wide_z("version.dll");
        let hmod = LoadLibraryW(w.as_ptr());
        if hmod.is_null() {
            return None;
        }
        let p_size = GetProcAddress(hmod, b"GetFileVersionInfoSizeW\0".as_ptr())?;
        let p_info = GetProcAddress(hmod, b"GetFileVersionInfoW\0".as_ptr())?;
        let p_query = GetProcAddress(hmod, b"VerQueryValueW\0".as_ptr())?;
        Some(VersionDllApi {
            get_size: core::mem::transmute(p_size),
            get_info: core::mem::transmute(p_info),
            ver_query: core::mem::transmute(p_query),
        })
    })
    .as_ref()
}

fn query_ver_string(api: &VersionDllApi, buf: &[u8], subblock: &str) -> String {
    let sub_w = to_wide_z(subblock);
    let mut ptr: *mut c_void = null_mut();
    let mut len: u32 = 0;
    let ok = unsafe {
        (api.ver_query)(
            buf.as_ptr() as *const c_void,
            sub_w.as_ptr(),
            &mut ptr,
            &mut len,
        )
    };
    if ok == 0 || ptr.is_null() || len == 0 {
        return String::new();
    }
    let slice = unsafe { core::slice::from_raw_parts(ptr as *const u16, len as usize) };
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..end]).trim().to_string()
}

/// Reads Windows PE `CompanyName` / `ProductName` / `FileDescription` from an executable or DLL.
/// Results are cached in-memory to keep repeated desktop scans sub-millisecond.
pub fn read_pe_version_info(exe_path: &Path) -> PeVersionInfo {
    if !exe_path.is_file() {
        return PeVersionInfo::default();
    }
    let ext = exe_path
        .extension()
        .and_then(|s| s.to_str())
        .map(normalize_ext)
        .unwrap_or_default();
    if !matches!(ext.as_str(), "exe" | "dll" | "scr" | "cpl") {
        return PeVersionInfo::default();
    }

    static PE_CACHE: OnceLock<Mutex<HashMap<String, PeVersionInfo>>> = OnceLock::new();
    let cache = PE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = exe_path
        .to_string_lossy()
        .trim()
        .replace('/', "\\")
        .to_lowercase();

    if let Ok(g) = cache.lock() {
        if let Some(hit) = g.get(&key) {
            return hit.clone();
        }
    }

    let mut info = PeVersionInfo::default();
    if let Some(api) = load_version_dll() {
        let wide = to_wide_z(&exe_path.to_string_lossy());
        let mut dummy_handle: u32 = 0;
        let sz = unsafe { (api.get_size)(wide.as_ptr(), &mut dummy_handle) };
        if sz > 0 && sz <= 4 * 1024 * 1024 {
            let mut buf = vec![0u8; sz as usize];
            let ok = unsafe { (api.get_info)(wide.as_ptr(), 0, sz, buf.as_mut_ptr() as *mut c_void) };
            if ok != 0 {
                let mut codepages: Vec<String> = Vec::new();
                let trans_w = to_wide_z(r"\VarFileInfo\Translation");
                let mut t_ptr: *mut c_void = null_mut();
                let mut t_len: u32 = 0;
                if unsafe {
                    (api.ver_query)(
                        buf.as_ptr() as *const c_void,
                        trans_w.as_ptr(),
                        &mut t_ptr,
                        &mut t_len,
                    )
                } != 0
                    && !t_ptr.is_null()
                    && t_len >= 4
                {
                    let pairs = (t_len as usize) / 4;
                    let words =
                        unsafe { core::slice::from_raw_parts(t_ptr as *const u16, pairs * 2) };
                    for i in 0..pairs.min(6) {
                        let lang = words[i * 2];
                        let cp = words[i * 2 + 1];
                        let tag = format!("{:04X}{:04X}", lang, cp);
                        if !codepages.contains(&tag) {
                            codepages.push(tag);
                        }
                    }
                }
                for fallback in ["040904B0", "080404B0", "040904E4", "000004B0"] {
                    if !codepages.iter().any(|s| s.eq_ignore_ascii_case(fallback)) {
                        codepages.push(fallback.to_string());
                    }
                }

                for cp in &codepages {
                    if info.company.is_empty() {
                        info.company =
                            query_ver_string(api, &buf, &format!(r"\StringFileInfo\{}\CompanyName", cp));
                    }
                    if info.product.is_empty() {
                        info.product =
                            query_ver_string(api, &buf, &format!(r"\StringFileInfo\{}\ProductName", cp));
                    }
                    if info.description.is_empty() {
                        info.description = query_ver_string(
                            api,
                            &buf,
                            &format!(r"\StringFileInfo\{}\FileDescription", cp),
                        );
                    }
                    if !info.company.is_empty()
                        && !info.product.is_empty()
                        && !info.description.is_empty()
                    {
                        break;
                    }
                }
            }
        }
    }

    if let Ok(mut g) = cache.lock() {
        if g.len() >= 512 {
            g.clear();
        }
        g.insert(key, info.clone());
    }
    info
}
