//! DeskPilot.NativeScan.dll — High-throughput multi-threaded Win32 directory stats,
//! junk scanner, and local QuickSearch engine with zero GC allocation overhead.
//!
//! Uses `FindFirstFileExW` (`FindExInfoBasic | FIND_FIRST_EX_LARGE_FETCH`) to read
//! sizes and timestamps directly from directory entries without extra `stat` syscalls,
//! skips reparse points (symlinks/junctions) to guarantee loop safety, and enforces
//! strict file-count and wall-clock budgets.

use std::collections::HashSet;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH,
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    GetDiskFreeSpaceExW, GetVolumeInformationW, WIN32_FIND_DATAW,
};

const ABI_VERSION: u32 = 0x0001_0000;

#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
pub struct DpDirStats {
    pub total_bytes: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub latest_write_filetime: i64,
    pub truncated: u32,
    pub reserved: u32,
}

#[inline]
fn filetime_to_i64(ft: FILETIME) -> i64 {
    ((ft.dwHighDateTime as u64) << 32 | (ft.dwLowDateTime as u64)) as i64
}

unsafe fn utf16_ptr_to_string(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut len = 0usize;
    while len < 32768 && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    if len == 0 {
        return Some(String::new());
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    Some(OsString::from_wide(slice).to_string_lossy().into_owned())
}

unsafe fn utf16_multi_sz_to_vec(ptr: *const u16) -> Vec<String> {
    let mut out = Vec::new();
    if ptr.is_null() {
        return out;
    }
    let mut offset = 0usize;
    while offset < 65536 {
        let mut len = 0usize;
        while offset + len < 65536 && unsafe { *ptr.add(offset + len) } != 0 {
            len += 1;
        }
        if len == 0 {
            break;
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr.add(offset), len) };
        let s = OsString::from_wide(slice).to_string_lossy().into_owned();
        if !s.is_empty() {
            out.push(s);
        }
        offset += len + 1;
    }
    out
}

fn to_wide_pattern(dir: &str) -> Vec<u16> {
    let trimmed = dir.trim_end_matches(['\\', '/']);
    let mut s = String::with_capacity(trimmed.len() + 6);
    if !trimmed.starts_with(r"\\?\") && trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' {
        s.push_str(r"\\?\");
    }
    s.push_str(trimmed);
    s.push_str(r"\*");
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    wide.push(0);
    wide
}

fn c_filename_to_string(buf: &[u16; 260]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..len]).to_string_lossy().into_owned()
}

fn join_win_path(dir: &str, name: &str) -> String {
    let trimmed = dir.trim_end_matches(['\\', '/']);
    let mut out = String::with_capacity(trimmed.len() + 1 + name.len());
    out.push_str(trimmed);
    out.push('\\');
    out.push_str(name);
    out
}

fn update_max_atomic(slot: &AtomicI64, candidate: i64) {
    let mut cur = slot.load(Ordering::Relaxed);
    while candidate > cur {
        match slot.compare_exchange_weak(cur, candidate, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(actual) => cur = actual,
        }
    }
}

/// Parallel work-queue directory stat walker using Win32 `FindFirstFileExW`.
pub fn scan_dir_stats_impl(
    root: &str,
    max_depth: i32,
    max_files: u64,
    timeout_ms: u32,
) -> Option<DpDirStats> {
    let trimmed = root.trim();
    if trimmed.is_empty() || !std::path::Path::new(trimmed).is_dir() {
        return None;
    }

    let eff_max_depth = if max_depth < 0 { i32::MAX } else { max_depth };
    let eff_max_files = if max_files == 0 { u64::MAX } else { max_files };
    let deadline = if timeout_ms == 0 {
        None
    } else {
        Some(Instant::now() + Duration::from_millis(timeout_ms as u64))
    };

    let total_bytes = Arc::new(AtomicU64::new(0));
    let file_count = Arc::new(AtomicU64::new(0));
    let dir_count = Arc::new(AtomicU64::new(0));
    let latest_ft = Arc::new(AtomicI64::new(0));
    let truncated = Arc::new(AtomicBool::new(false));

    // Seed top-level directory and collect immediate subdirectories so multiple workers fan out cleanly.
    let mut initial_subdirs: Vec<(String, i32)> = Vec::new();
    scan_single_dir(
        trimmed,
        0,
        eff_max_depth,
        eff_max_files,
        deadline,
        &total_bytes,
        &file_count,
        &dir_count,
        &latest_ft,
        &truncated,
        &mut initial_subdirs,
    );

    if initial_subdirs.is_empty() || truncated.load(Ordering::Relaxed) {
        return Some(DpDirStats {
            total_bytes: total_bytes.load(Ordering::Relaxed),
            file_count: file_count.load(Ordering::Relaxed),
            dir_count: dir_count.load(Ordering::Relaxed),
            latest_write_filetime: latest_ft.load(Ordering::Relaxed),
            truncated: if truncated.load(Ordering::Relaxed) { 1 } else { 0 },
            reserved: 0,
        });
    }

    // Use up to 4 worker threads for large directory fan-outs (small trees stay inline to avoid thread overhead).
    let worker_count = if initial_subdirs.len() >= 3 && eff_max_depth > 0 {
        initial_subdirs.len().min(4)
    } else {
        1
    };

    if worker_count == 1 {
        let mut stack = initial_subdirs;
        while let Some((dir, depth)) = stack.pop() {
            if truncated.load(Ordering::Relaxed) {
                break;
            }
            scan_single_dir(
                &dir,
                depth,
                eff_max_depth,
                eff_max_files,
                deadline,
                &total_bytes,
                &file_count,
                &dir_count,
                &latest_ft,
                &truncated,
                &mut stack,
            );
        }
    } else {
        let queue = Arc::new(Mutex::new(initial_subdirs));
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let q = Arc::clone(&queue);
            let tb = Arc::clone(&total_bytes);
            let fc = Arc::clone(&file_count);
            let dc = Arc::clone(&dir_count);
            let lf = Arc::clone(&latest_ft);
            let tr = Arc::clone(&truncated);
            handles.push(thread::spawn(move || {
                let mut local_stack: Vec<(String, i32)> = Vec::with_capacity(32);
                loop {
                    if tr.load(Ordering::Relaxed) {
                        break;
                    }
                    let item = if let Some(x) = local_stack.pop() {
                        Some(x)
                    } else {
                        q.lock().ok().and_then(|mut guard| guard.pop())
                    };
                    let Some((dir, depth)) = item else {
                        break;
                    };
                    scan_single_dir(
                        &dir,
                        depth,
                        eff_max_depth,
                        eff_max_files,
                        deadline,
                        &tb,
                        &fc,
                        &dc,
                        &lf,
                        &tr,
                        &mut local_stack,
                    );
                    // Spill excess local subdirs back to shared queue so idle workers steal work.
                    if local_stack.len() > 16 {
                        if let Ok(mut guard) = q.lock() {
                            while local_stack.len() > 8 {
                                if let Some(spilled) = local_stack.pop() {
                                    guard.push(spilled);
                                }
                            }
                        }
                    }
                }
            }));
        }
        for h in handles {
            let _ = h.join();
        }
    }

    Some(DpDirStats {
        total_bytes: total_bytes.load(Ordering::Relaxed),
        file_count: file_count.load(Ordering::Relaxed),
        dir_count: dir_count.load(Ordering::Relaxed),
        latest_write_filetime: latest_ft.load(Ordering::Relaxed),
        truncated: if truncated.load(Ordering::Relaxed) { 1 } else { 0 },
        reserved: 0,
    })
}

#[allow(clippy::too_many_arguments)]
fn scan_single_dir(
    dir: &str,
    depth: i32,
    max_depth: i32,
    max_files: u64,
    deadline: Option<Instant>,
    total_bytes: &AtomicU64,
    file_count: &AtomicU64,
    dir_count: &AtomicU64,
    latest_ft: &AtomicI64,
    truncated: &AtomicBool,
    out_subdirs: &mut Vec<(String, i32)>,
) {
    if let Some(dl) = deadline {
        if Instant::now() >= dl {
            truncated.store(true, Ordering::Relaxed);
            return;
        }
    }

    let pattern = to_wide_pattern(dir);
    let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let handle = unsafe {
        FindFirstFileExW(
            pattern.as_ptr(),
            FindExInfoBasic,
            &mut data as *mut _ as *mut core::ffi::c_void,
            FindExSearchNameMatch,
            core::ptr::null(),
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return;
    }

    let mut local_bytes = 0u64;
    let mut local_files = 0u64;
    let mut local_dirs = 0u64;
    let mut local_latest = 0i64;
    let mut iter_check = 0u32;

    loop {
        let attrs = data.dwFileAttributes;
        // Skip symlinks / junctions strictly to prevent infinite cycles or crossing drive mounts.
        if (attrs & FILE_ATTRIBUTE_REPARSE_POINT) == 0 {
            let is_dot = data.cFileName[0] == b'.' as u16
                && (data.cFileName[1] == 0
                    || (data.cFileName[1] == b'.' as u16 && data.cFileName[2] == 0));
            if !is_dot {
                let ft = filetime_to_i64(data.ftLastWriteTime);
                if ft > local_latest {
                    local_latest = ft;
                }
                if (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0 {
                    local_dirs += 1;
                    if depth < max_depth {
                        let name = c_filename_to_string(&data.cFileName);
                        if !name.is_empty() {
                            out_subdirs.push((join_win_path(dir, &name), depth + 1));
                        }
                    }
                } else {
                    let sz = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                    local_bytes = local_bytes.saturating_add(sz);
                    local_files += 1;
                }
            }
        }

        iter_check = iter_check.wrapping_add(1);
        if (iter_check & 63) == 0 {
            if file_count.load(Ordering::Relaxed).saturating_add(local_files) >= max_files {
                truncated.store(true, Ordering::Relaxed);
                break;
            }
            if let Some(dl) = deadline {
                if Instant::now() >= dl {
                    truncated.store(true, Ordering::Relaxed);
                    break;
                }
            }
        }

        let ok = unsafe { FindNextFileW(handle, &mut data) };
        if ok == 0 {
            break;
        }
    }

    unsafe {
        FindClose(handle);
    }

    if local_bytes > 0 {
        total_bytes.fetch_add(local_bytes, Ordering::Relaxed);
    }
    if local_files > 0 {
        let prev = file_count.fetch_add(local_files, Ordering::Relaxed);
        if prev.saturating_add(local_files) >= max_files {
            truncated.store(true, Ordering::Relaxed);
        }
    }
    if local_dirs > 0 {
        dir_count.fetch_add(local_dirs, Ordering::Relaxed);
    }
    if local_latest > 0 {
        update_max_atomic(latest_ft, local_latest);
    }
}

#[derive(Debug, Clone)]
struct SearchHit {
    score: i32,
    is_folder: bool,
    category: &'static str,
    name: String,
    dir: String,
    full_path: String,
}

fn classify_category(is_folder: bool, ext_lower: &str) -> &'static str {
    if is_folder {
        return "folder";
    }
    match ext_lower {
        ".exe" | ".lnk" | ".url" | ".bat" | ".cmd" | ".msi" | ".appref-ms" => "app",
        ".txt" | ".md" | ".pdf" | ".doc" | ".docx" | ".xls" | ".xlsx" | ".ppt" | ".pptx"
        | ".csv" | ".json" | ".xml" | ".cs" | ".cpp" | ".h" | ".py" | ".js" | ".ts" | ".ps1"
        | ".rs" | ".toml" => "doc",
        ".png" | ".jpg" | ".jpeg" | ".webp" | ".gif" | ".bmp" | ".svg" | ".mp4" | ".mkv"
        | ".mov" | ".avi" | ".mp3" | ".flac" | ".wav" => "media",
        _ => "other",
    }
}

fn score_match(name_lower: &str, stem_lower: &str, full_lower: &str, tokens: &[String]) -> i32 {
    if tokens.is_empty() {
        return 0;
    }
    let mut total = 0i32;
    for tok in tokens {
        if let Some(idx) = name_lower.find(tok.as_str()) {
            total += if idx == 0 { 120 } else { 80 };
        } else if full_lower.contains(tok.as_str()) {
            total += 35;
        } else {
            return 0;
        }
    }
    if stem_lower == tokens[0] {
        total += 60;
    }
    total
}

fn sanitize_tsv(s: &str) -> String {
    s.replace(['\t', '\r', '\n'], " ")
}

/// Fast native Win32 local search matching EverythingIpcClient.SearchLocalFallback semantics.
pub fn search_local_impl(
    roots: &[String],
    query: &str,
    category_filter: &str,
    max_depth: i32,
    max_results: usize,
    timeout_ms: u32,
) -> String {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() || roots.is_empty() {
        return String::new();
    }

    let cat_filter = category_filter.trim().to_lowercase();
    let match_all_cats = cat_filter.is_empty() || cat_filter == "all";
    let cap = max_results.clamp(1, 200);
    let eff_depth = max_depth.clamp(0, 6);
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.clamp(20, 2000) as u64);

    let mut seen: HashSet<String> = HashSet::with_capacity(512);
    let mut hits: Vec<SearchHit> = Vec::with_capacity(64);
    let mut visited = 0usize;
    let max_visited = 12_000usize;

    let mut stack: Vec<(String, i32)> = roots
        .iter()
        .rev()
        .filter(|r| !r.is_empty() && std::path::Path::new(r).is_dir())
        .map(|r| (r.clone(), 0))
        .collect();

    while let Some((dir, depth)) = stack.pop() {
        if visited >= max_visited || Instant::now() >= deadline {
            break;
        }
        let pattern = to_wide_pattern(&dir);
        let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
        let handle = unsafe {
            FindFirstFileExW(
                pattern.as_ptr(),
                FindExInfoBasic,
                &mut data as *mut _ as *mut core::ffi::c_void,
                FindExSearchNameMatch,
                core::ptr::null(),
                FIND_FIRST_EX_LARGE_FETCH,
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            continue;
        }

        loop {
            visited += 1;
            if visited >= max_visited || ((visited & 63) == 0 && Instant::now() >= deadline) {
                break;
            }
            let attrs = data.dwFileAttributes;
            let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
            let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
            let name = c_filename_to_string(&data.cFileName);
            if !name.is_empty()
                && name != "."
                && name != ".."
                && !name.starts_with('.')
                && !name.eq_ignore_ascii_case("desktop.ini")
            {
                let full_path = join_win_path(&dir, &name);
                let full_lower = full_path.to_lowercase();
                if seen.insert(full_lower.clone()) {
                    let name_lower = name.to_lowercase();
                    let (stem_lower, ext_lower) = if is_dir {
                        (name_lower.as_str(), "")
                    } else if let Some(dot) = name_lower.rfind('.') {
                        (&name_lower[..dot], &name_lower[dot..])
                    } else {
                        (name_lower.as_str(), "")
                    };
                    let cat = classify_category(is_dir, ext_lower);
                    if match_all_cats || cat == cat_filter {
                        let base_score = score_match(&name_lower, stem_lower, &full_lower, &tokens);
                        if base_score > 0 {
                            let final_score = base_score + if cat == "app" { 25 } else { 0 };
                            hits.push(SearchHit {
                                score: final_score,
                                is_folder: is_dir,
                                category: cat,
                                name: name.clone(),
                                dir: dir.clone(),
                                full_path: full_path.clone(),
                            });
                        }
                    }
                    if is_dir && !is_reparse && depth < eff_depth {
                        stack.push((full_path, depth + 1));
                    }
                }
            }

            if unsafe { FindNextFileW(handle, &mut data) } == 0 {
                break;
            }
        }

        unsafe {
            FindClose(handle);
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.name.len().cmp(&b.name.len()))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    hits.truncate(cap);

    let mut out = String::with_capacity(hits.len() * 96);
    for h in hits {
        out.push_str(&h.score.to_string());
        out.push('\t');
        out.push(if h.is_folder { '1' } else { '0' });
        out.push('\t');
        out.push_str(h.category);
        out.push('\t');
        out.push_str(&sanitize_tsv(&h.name));
        out.push('\t');
        out.push_str(&sanitize_tsv(&h.dir));
        out.push('\t');
        out.push_str(&sanitize_tsv(&h.full_path));
        out.push('\n');
    }
    out
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_scan_abi_version() -> u32 {
    ABI_VERSION
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_scan_dir_stats(
    root_utf16: *const u16,
    max_depth: i32,
    max_files: u64,
    timeout_ms: u32,
    out_stats: *mut DpDirStats,
) -> i32 {
    if root_utf16.is_null() || out_stats.is_null() {
        return 0;
    }
    let Some(root) = (unsafe { utf16_ptr_to_string(root_utf16) }) else {
        return 0;
    };
    let Some(stats) = scan_dir_stats_impl(&root, max_depth, max_files, timeout_ms) else {
        return 0;
    };
    unsafe {
        *out_stats = stats;
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_scan_search_local(
    roots_multi_utf16: *const u16,
    query_utf16: *const u16,
    category_utf8: *const u8,
    max_depth: i32,
    max_results: i32,
    timeout_ms: u32,
    out_utf8: *mut u8,
    out_cap: i32,
    out_written: *mut i32,
) -> i32 {
    if !out_written.is_null() {
        unsafe { *out_written = 0 };
    }
    if roots_multi_utf16.is_null() || query_utf16.is_null() || out_utf8.is_null() || out_cap <= 1 {
        return 0;
    }
    let roots = unsafe { utf16_multi_sz_to_vec(roots_multi_utf16) };
    let Some(query) = (unsafe { utf16_ptr_to_string(query_utf16) }) else {
        return 0;
    };
    let cat = if category_utf8.is_null() {
        String::new()
    } else {
        let mut len = 0usize;
        while len < 64 && unsafe { *category_utf8.add(len) } != 0 {
            len += 1;
        }
        String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(category_utf8, len) }).into_owned()
    };

    let tsv = search_local_impl(
        &roots,
        &query,
        &cat,
        max_depth,
        max_results.max(1) as usize,
        timeout_ms,
    );
    let bytes = tsv.as_bytes();
    let copy_len = bytes.len().min((out_cap - 1) as usize);
    unsafe {
        if copy_len > 0 {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_utf8, copy_len);
        }
        *out_utf8.add(copy_len) = 0;
        if !out_written.is_null() {
            *out_written = copy_len as i32;
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_scan_volume_info(
    drive_letter: u16,
    out_is_ntfs: *mut i32,
    out_total_bytes: *mut u64,
    out_free_bytes: *mut u64,
) -> i32 {
    if out_is_ntfs.is_null() || out_total_bytes.is_null() || out_free_bytes.is_null() {
        return 0;
    }
    let root: [u16; 4] = [drive_letter, b':' as u16, b'\\' as u16, 0];
    let mut fs_name = [0u16; 32];
    let ok_vol = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            core::ptr::null_mut(),
            0,
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    };
    if ok_vol == 0 {
        return 0;
    }
    let fs_len = fs_name.iter().position(|&c| c == 0).unwrap_or(fs_name.len());
    let fs_str = OsString::from_wide(&fs_name[..fs_len]).to_string_lossy().into_owned();
    let is_ntfs = if fs_str.eq_ignore_ascii_case("NTFS") { 1 } else { 0 };

    let mut free_avail = 0u64;
    let mut total = 0u64;
    let mut free = 0u64;
    let ok_sp = unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut free_avail, &mut total, &mut free) };
    if ok_sp == 0 {
        return 0;
    }
    unsafe {
        *out_is_ntfs = is_ntfs;
        *out_total_bytes = total;
        *out_free_bytes = free_avail;
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn make_temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "deskpilot_scan_test_{}_{}",
            tag,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn dir_stats_counts_bytes_and_respects_depth() {
        let root = make_temp_dir("stats");
        fs::write(root.join("a.bin"), vec![1u8; 1024]).unwrap();
        fs::create_dir_all(root.join("sub1").join("sub2").join("sub3")).unwrap();
        fs::write(root.join("sub1").join("b.bin"), vec![2u8; 2048]).unwrap();
        fs::write(root.join("sub1").join("sub2").join("c.bin"), vec![3u8; 4096]).unwrap();
        fs::write(root.join("sub1").join("sub2").join("sub3").join("d.bin"), vec![4u8; 8192]).unwrap();

        let full = scan_dir_stats_impl(root.to_str().unwrap(), -1, 0, 5000).unwrap();
        assert_eq!(full.file_count, 4);
        assert_eq!(full.total_bytes, 1024 + 2048 + 4096 + 8192);
        assert!(full.latest_write_filetime > 0);
        assert_eq!(full.truncated, 0);

        let shallow = scan_dir_stats_impl(root.to_str().unwrap(), 1, 0, 5000).unwrap();
        assert_eq!(shallow.file_count, 2);
        assert_eq!(shallow.total_bytes, 1024 + 2048);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn search_local_finds_and_filters_accurately() {
        let root = make_temp_dir("search");
        fs::create_dir_all(root.join("DeskDocs")).unwrap();
        fs::write(root.join("DeskDocs").join("quarterly_report.pdf"), b"pdf").unwrap();
        fs::write(root.join("DeskLauncher.exe"), b"mz").unwrap();
        fs::write(root.join("wallpaper_preview.png"), b"png").unwrap();

        let roots = vec![root.to_str().unwrap().to_string()];
        let all = search_local_impl(&roots, "desk", "all", 2, 20, 500);
        assert!(all.contains("DeskLauncher.exe"));
        assert!(all.contains("DeskDocs"));

        let docs_only = search_local_impl(&roots, "report", "doc", 2, 20, 500);
        assert!(docs_only.contains("quarterly_report.pdf"));
        assert!(!docs_only.contains("DeskLauncher.exe"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn volume_info_reads_system_drive() {
        let mut is_ntfs = -1;
        let mut total = 0u64;
        let mut free = 0u64;
        let ok = unsafe { dp_scan_volume_info(b'C' as u16, &mut is_ntfs, &mut total, &mut free) };
        assert_eq!(ok, 1);
        assert!(total > 0);
    }
}
