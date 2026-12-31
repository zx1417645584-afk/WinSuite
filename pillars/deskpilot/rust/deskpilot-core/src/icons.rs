//! Cross-process batched `SysListView32` desktop icon reader & hit-tester.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
};
use windows::Win32::UI::Controls::{
    LVHITTESTINFO, LVITEMW, LVM_GETITEMCOUNT, LVM_GETITEMPOSITION, LVM_GETITEMTEXTW, LVM_HITTEST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetWindowLongW, GetWindowThreadProcessId, IsWindow, SMTO_ABORTIFHUNG, SMTO_NORMAL,
    SendMessageTimeoutW, SetWindowLongW,
};
use windows::core::PWSTR;

const SEND_TIMEOUT_MS: u32 = 500;
const HITTEST_TIMEOUT_MS: u32 = 120;

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct DpNativeIconEntry {
    pub index: i32,
    pub x: i32,
    pub y: i32,
    pub label_chars: u16,
    pub reserved: u16,
    pub label: [u16; 260],
}

impl Default for DpNativeIconEntry {
    fn default() -> Self {
        Self {
            index: 0,
            x: 0,
            y: 0,
            label_chars: 0,
            reserved: 0,
            label: [0u16; 260],
        }
    }
}

#[derive(Debug, Clone)]
pub struct DesktopIconPos {
    pub index: i32,
    pub x: i32,
    pub y: i32,
    pub label: String,
}

struct HandleGuard(HANDLE);
impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct RemoteMemGuard {
    proc: HANDLE,
    ptr: *mut c_void,
}
impl Drop for RemoteMemGuard {
    fn drop(&mut self) {
        if !self.proc.is_invalid() && !self.ptr.is_null() {
            unsafe {
                let _ = VirtualFreeEx(self.proc, self.ptr, 0, MEM_RELEASE);
            }
        }
    }
}

fn send_msg_safe(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, timeout_ms: u32) -> Option<isize> {
    let mut res: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            msg,
            wp,
            lp,
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            timeout_ms,
            Some(&mut res),
        )
    };
    if ok.0 == 0 {
        None
    } else {
        Some(res as isize)
    }
}

/// Reads live `SysListView32` desktop icons into `out_entries`.
/// Returns number of icons written, `0` on invalid/empty args, or `-1` on IPC/process error.
pub fn read_desktop_icons_raw(
    list_view_hwnd: *mut c_void,
    out_entries: &mut [DpNativeIconEntry],
) -> i32 {
    if list_view_hwnd.is_null() || out_entries.is_empty() {
        return 0;
    }
    let lv = HWND(list_view_hwnd);
    if unsafe { !IsWindow(Some(lv)).as_bool() } {
        return 0;
    }

    let Some(count_res) = send_msg_safe(lv, LVM_GETITEMCOUNT, WPARAM(0), LPARAM(0), SEND_TIMEOUT_MS)
    else {
        return -1;
    };
    let count = count_res as i32;
    if count <= 0 {
        return 0;
    }

    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(lv, Some(&mut pid));
    }
    if pid == 0 {
        return -1;
    }

    let Ok(proc_h) = (unsafe {
        OpenProcess(PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE, false, pid)
    }) else {
        return -1;
    };
    let proc_guard = HandleGuard(proc_h);

    let lv_item_size = core::mem::size_of::<LVITEMW>();
    const TEXT_CHARS: usize = 256;
    let text_bytes = (TEXT_CHARS + 4) * core::mem::size_of::<u16>();
    let pt_size = core::mem::size_of::<POINT>();
    let total_alloc = lv_item_size + text_bytes + pt_size;

    let remote_ptr = unsafe {
        VirtualAllocEx(
            proc_guard.0,
            None,
            total_alloc,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if remote_ptr.is_null() {
        return -1;
    }
    let remote = RemoteMemGuard {
        proc: proc_guard.0,
        ptr: remote_ptr,
    };

    let remote_base = remote.ptr as *mut u8;
    let remote_text_ptr = unsafe { remote_base.add(lv_item_size) as *mut c_void };
    let remote_pt_ptr = unsafe { remote_base.add(lv_item_size + text_bytes) as *mut c_void };

    let mut lv_item: LVITEMW = unsafe { core::mem::zeroed() };
    lv_item.iSubItem = 0;
    lv_item.pszText = PWSTR(remote_text_ptr as *mut u16);
    lv_item.cchTextMax = TEXT_CHARS as i32;

    let mut written = 0usize;
    if unsafe {
        WriteProcessMemory(
            proc_guard.0,
            remote.ptr,
            &lv_item as *const LVITEMW as *const c_void,
            lv_item_size,
            Some(&mut written),
        )
    }
    .is_err()
    {
        return -1;
    }

    let mut emitted = 0usize;
    let mut local_text = [0u16; 260];
    for i in 0..count {
        if emitted >= out_entries.len() {
            break;
        }
        let Some(chars_res) = send_msg_safe(
            lv,
            LVM_GETITEMTEXTW,
            WPARAM(i as usize),
            LPARAM(remote.ptr as isize),
            SEND_TIMEOUT_MS,
        ) else {
            return -1;
        };
        let mut chars = chars_res as i32;
        if chars <= 0 {
            continue;
        }
        if chars > TEXT_CHARS as i32 {
            chars = TEXT_CHARS as i32;
        }

        let mut bytes_read = 0usize;
        if unsafe {
            ReadProcessMemory(
                proc_guard.0,
                remote_text_ptr,
                local_text.as_mut_ptr() as *mut c_void,
                (chars as usize) * core::mem::size_of::<u16>(),
                Some(&mut bytes_read),
            )
        }
        .is_err()
        {
            continue;
        }

        let mut actual_chars = bytes_read / core::mem::size_of::<u16>();
        while actual_chars > 0 && local_text[actual_chars - 1] == 0 {
            actual_chars -= 1;
        }
        if actual_chars == 0 {
            continue;
        }
        local_text[actual_chars] = 0;

        let mut pt = POINT { x: 0, y: 0 };
        let Some(pos_res) = send_msg_safe(
            lv,
            LVM_GETITEMPOSITION,
            WPARAM(i as usize),
            LPARAM(remote_pt_ptr as isize),
            SEND_TIMEOUT_MS,
        ) else {
            return -1;
        };
        if pos_res != 0 {
            let mut pt_read = 0usize;
            let _ = unsafe {
                ReadProcessMemory(
                    proc_guard.0,
                    remote_pt_ptr,
                    &mut pt as *mut POINT as *mut c_void,
                    pt_size,
                    Some(&mut pt_read),
                )
            };
        }

        let entry = &mut out_entries[emitted];
        entry.index = i;
        entry.x = pt.x;
        entry.y = pt.y;
        entry.label_chars = actual_chars as u16;
        entry.reserved = 0;
        entry.label[..=actual_chars].copy_from_slice(&local_text[..=actual_chars]);
        emitted += 1;
    }

    emitted as i32
}

/// High-level Rust helper returning all desktop icons with coordinates & labels.
pub fn read_desktop_icons(list_view_hwnd: *mut c_void) -> Vec<DesktopIconPos> {
    if list_view_hwnd.is_null() {
        return Vec::new();
    }
    let lv = HWND(list_view_hwnd);
    let cap = send_msg_safe(lv, LVM_GETITEMCOUNT, WPARAM(0), LPARAM(0), SEND_TIMEOUT_MS)
        .map(|c| (c.max(1) as usize).min(4096))
        .unwrap_or(512);
    let mut raw = vec![DpNativeIconEntry::default(); cap];
    let n = read_desktop_icons_raw(list_view_hwnd, &mut raw);
    if n <= 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(n as usize);
    for item in raw.iter().take(n as usize) {
        let len = (item.label_chars as usize).min(259);
        if len > 0 {
            let lbl_arr = item.label;
            let label = String::from_utf16_lossy(&lbl_arr[..len]);
            out.push(DesktopIconPos {
                index: item.index,
                x: item.x,
                y: item.y,
                label,
            });
        }
    }
    out
}

/// Hit-tests `SysListView32` at client coordinates `(client_x, client_y)`.
/// Returns item index `>= 0` on hit, or `-1` on miss / invalid handle.
pub fn hittest_desktop_icon(list_view_hwnd: *mut c_void, client_x: i32, client_y: i32) -> i32 {
    if list_view_hwnd.is_null() {
        return -1;
    }
    let lv = HWND(list_view_hwnd);
    if unsafe { !IsWindow(Some(lv)).as_bool() } {
        return -1;
    }

    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(lv, Some(&mut pid));
    }
    if pid == 0 {
        return -1;
    }

    let Ok(proc_h) = (unsafe { OpenProcess(PROCESS_VM_OPERATION | PROCESS_VM_WRITE, false, pid) })
    else {
        return -1;
    };
    let proc_guard = HandleGuard(proc_h);

    let hti_size = core::mem::size_of::<LVHITTESTINFO>();
    let remote_ptr = unsafe {
        VirtualAllocEx(
            proc_guard.0,
            None,
            hti_size,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if remote_ptr.is_null() {
        return -1;
    }
    let remote = RemoteMemGuard {
        proc: proc_guard.0,
        ptr: remote_ptr,
    };

    let mut hti: LVHITTESTINFO = unsafe { core::mem::zeroed() };
    hti.pt = POINT {
        x: client_x,
        y: client_y,
    };
    let mut written = 0usize;
    if unsafe {
        WriteProcessMemory(
            proc_guard.0,
            remote.ptr,
            &hti as *const LVHITTESTINFO as *const c_void,
            hti_size,
            Some(&mut written),
        )
    }
    .is_err()
    {
        return -1;
    }

    match send_msg_safe(
        lv,
        LVM_HITTEST,
        WPARAM(0),
        LPARAM(remote.ptr as isize),
        HITTEST_TIMEOUT_MS,
    ) {
        Some(res) => res as i32,
        None => -1,
    }
}

const LVM_SETITEMPOSITION_MSG: u32 = 0x100F;
const LVM_SETEXTENDEDLISTVIEWSTYLE_MSG: u32 = 0x1036;
const LVM_GETEXTENDEDLISTVIEWSTYLE_MSG: u32 = 0x1037;
const LVS_EX_SNAPTOGRID_FLAG: usize = 0x0008_0000;
const LVS_AUTOARRANGE_FLAG: i32 = 0x0100;

struct SnapGridGuard {
    lv: HWND,
    active: bool,
}

impl SnapGridGuard {
    fn restore_now(&mut self) {
        if self.active {
            let _ = send_msg_safe(
                self.lv,
                LVM_SETEXTENDEDLISTVIEWSTYLE_MSG,
                WPARAM(LVS_EX_SNAPTOGRID_FLAG),
                LPARAM(LVS_EX_SNAPTOGRID_FLAG as isize),
                SEND_TIMEOUT_MS,
            );
            self.active = false;
        }
    }
}

impl Drop for SnapGridGuard {
    fn drop(&mut self) {
        self.restore_now();
    }
}

fn read_item_label_remote(
    lv: HWND,
    h_proc: HANDLE,
    remote_item_ptr: *const c_void,
    remote_text_ptr: *const c_void,
    idx: i32,
) -> Option<String> {
    if idx < 0 {
        return None;
    }
    let chars_res = send_msg_safe(
        lv,
        LVM_GETITEMTEXTW,
        WPARAM(idx as usize),
        LPARAM(remote_item_ptr as isize),
        SEND_TIMEOUT_MS,
    )?;
    let chars = (chars_res as i32).clamp(0, 256) as usize;
    if chars == 0 {
        return None;
    }
    let mut local_text = [0u16; 260];
    let mut bytes_read = 0usize;
    unsafe {
        if ReadProcessMemory(
            h_proc,
            remote_text_ptr,
            local_text.as_mut_ptr() as *mut c_void,
            chars * core::mem::size_of::<u16>(),
            Some(&mut bytes_read),
        )
        .is_err()
        {
            return None;
        }
    }
    let mut actual = bytes_read / core::mem::size_of::<u16>();
    while actual > 0 && local_text[actual - 1] == 0 {
        actual -= 1;
    }
    if actual == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&local_text[..actual]))
}

#[allow(clippy::too_many_arguments)]
fn find_live_index_fast(
    lv: HWND,
    h_proc: HANDLE,
    remote_item_ptr: *const c_void,
    remote_text_ptr: *const c_void,
    total_count: i32,
    target_label: &str,
    hint_idx: i32,
    excluded: &HashSet<i32>,
    live_map: &mut Option<HashMap<String, Vec<i32>>>,
) -> i32 {
    if hint_idx >= 0 && hint_idx < total_count && !excluded.contains(&hint_idx) {
        if let Some(lbl) = read_item_label_remote(lv, h_proc, remote_item_ptr, remote_text_ptr, hint_idx) {
            if lbl.eq_ignore_ascii_case(target_label) {
                return hint_idx;
            }
        }
    }
    let map = live_map.get_or_insert_with(|| {
        let mut m: HashMap<String, Vec<i32>> = HashMap::new();
        for i in 0..total_count {
            if let Some(lbl) = read_item_label_remote(lv, h_proc, remote_item_ptr, remote_text_ptr, i) {
                m.entry(lbl.to_ascii_lowercase()).or_default().push(i);
            }
        }
        m
    });
    if let Some(cands) = map.get(&target_label.to_ascii_lowercase()) {
        for &idx in cands {
            if !excluded.contains(&idx) {
                return idx;
            }
        }
    }
    -1
}

fn set_item_pos_safe(lv: HWND, item_idx: i32, x: i32, y: i32) -> bool {
    let lp = ((y as u32) << 16) | ((x as u16) as u32);
    send_msg_safe(
        lv,
        LVM_SETITEMPOSITION_MSG,
        WPARAM(item_idx as usize),
        LPARAM(lp as i32 as isize),
        SEND_TIMEOUT_MS,
    )
    .is_some()
}

struct MovePlanItem {
    label: String,
    hint_idx: i32,
    tx: i32,
    ty: i32,
    needs_move: bool,
}

/// Moves desktop `SysListView32` icons specified by `(index, target_x, target_y)` with
/// live `FindLiveIndexFast` index verification, collision-free staging, `LVS_AUTOARRANGE`
/// & `LVS_EX_SNAPTOGRID` guards, and 4-phase drift verification matching `Win32Desktop.Icons.cs`.
pub fn move_desktop_icons(list_view_hwnd: *mut c_void, moves: &[(i32, i32, i32)]) -> usize {
    if list_view_hwnd.is_null() || moves.is_empty() {
        return 0;
    }
    let lv = HWND(list_view_hwnd);
    if unsafe { !IsWindow(Some(lv)).as_bool() } {
        return 0;
    }

    let current = read_desktop_icons(list_view_hwnd);
    let mut by_idx: HashMap<i32, DesktopIconPos> = HashMap::with_capacity(current.len());
    for ic in current {
        by_idx.insert(ic.index, ic);
    }

    let mut plan: Vec<MovePlanItem> = Vec::with_capacity(moves.len());
    let mut need_move_count = 0usize;
    for &(item_idx, raw_tx, raw_ty) in moves {
        if item_idx < 0 {
            continue;
        }
        let tx = raw_tx.max(0);
        let ty = raw_ty.max(0);
        if let Some(ic) = by_idx.get(&item_idx) {
            let needs_move = (ic.x - tx).abs() > 4 || (ic.y - ty).abs() > 4;
            if needs_move {
                need_move_count += 1;
            }
            plan.push(MovePlanItem {
                label: ic.label.clone(),
                hint_idx: item_idx,
                tx,
                ty,
                needs_move,
            });
        }
    }
    if plan.is_empty() {
        return 0;
    }
    if need_move_count == 0 {
        return plan.len();
    }

    // Disable LVS_AUTOARRANGE if active so Explorer doesn't immediately snap icons back
    let style = unsafe { GetWindowLongW(lv, GWL_STYLE) };
    if (style & LVS_AUTOARRANGE_FLAG) != 0 {
        unsafe {
            let _ = SetWindowLongW(lv, GWL_STYLE, style & !LVS_AUTOARRANGE_FLAG);
        }
    }

    let ex_style = send_msg_safe(lv, LVM_GETEXTENDEDLISTVIEWSTYLE_MSG, WPARAM(0), LPARAM(0), SEND_TIMEOUT_MS)
        .unwrap_or(0) as usize;
    let had_snap = (ex_style & LVS_EX_SNAPTOGRID_FLAG) != 0;
    if had_snap {
        let _ = send_msg_safe(
            lv,
            LVM_SETEXTENDEDLISTVIEWSTYLE_MSG,
            WPARAM(LVS_EX_SNAPTOGRID_FLAG),
            LPARAM(0),
            SEND_TIMEOUT_MS,
        );
    }
    let mut snap_guard = SnapGridGuard { lv, active: had_snap };

    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(lv, Some(&mut pid));
    }
    if pid == 0 {
        return 0;
    }
    let Ok(proc_h) = (unsafe {
        OpenProcess(PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE, false, pid)
    }) else {
        return 0;
    };
    let proc_guard = HandleGuard(proc_h);

    let lv_item_size = core::mem::size_of::<LVITEMW>();
    const TEXT_CHARS: usize = 256;
    let text_bytes = (TEXT_CHARS + 4) * core::mem::size_of::<u16>();
    let remote_ptr = unsafe {
        VirtualAllocEx(
            proc_guard.0,
            None,
            lv_item_size + text_bytes,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if remote_ptr.is_null() {
        return 0;
    }
    let remote = RemoteMemGuard {
        proc: proc_guard.0,
        ptr: remote_ptr,
    };
    let remote_text_ptr = unsafe { (remote.ptr as *mut u8).add(lv_item_size) as *const c_void };

    let mut lv_item: LVITEMW = unsafe { core::mem::zeroed() };
    lv_item.iSubItem = 0;
    lv_item.pszText = PWSTR(remote_text_ptr as *mut u16);
    lv_item.cchTextMax = TEXT_CHARS as i32;
    let mut written = 0usize;
    if unsafe {
        WriteProcessMemory(
            proc_guard.0,
            remote.ptr,
            &lv_item as *const LVITEMW as *const c_void,
            lv_item_size,
            Some(&mut written),
        )
    }
    .is_err()
    {
        return 0;
    }

    let total_count = send_msg_safe(lv, LVM_GETITEMCOUNT, WPARAM(0), LPARAM(0), SEND_TIMEOUT_MS)
        .unwrap_or(0) as i32;
    let mut live_map: Option<HashMap<String, Vec<i32>>> = None;

    // Phase 1: Stage ONLY icons that actually need moving
    let mut staged_indices = HashSet::new();
    let mut moved_flags = vec![false; plan.len()];
    let mut stage_idx = 0i32;
    for (i, p) in plan.iter().enumerate() {
        if !p.needs_move {
            continue;
        }
        moved_flags[i] = true;
        let live_idx = find_live_index_fast(
            lv,
            proc_guard.0,
            remote.ptr,
            remote_text_ptr,
            total_count,
            &p.label,
            p.hint_idx,
            &staged_indices,
            &mut live_map,
        );
        if live_idx < 0 {
            continue;
        }
        staged_indices.insert(live_idx);
        let st_x = 12000 + (stage_idx % 16) * 120;
        let st_y = 12000 + (stage_idx / 16) * 120;
        stage_idx += 1;
        let _ = set_item_pos_safe(lv, live_idx, st_x, st_y);
    }

    // Phase 2: Place onto exact target coordinates using live index verification
    let mut moved = 0usize;
    if stage_idx > 0 {
        live_map = None;
        let mut placed_indices = HashSet::new();
        for (i, p) in plan.iter().enumerate() {
            if !moved_flags[i] {
                moved += 1;
                continue;
            }
            let live_idx = find_live_index_fast(
                lv,
                proc_guard.0,
                remote.ptr,
                remote_text_ptr,
                total_count,
                &p.label,
                p.hint_idx,
                &placed_indices,
                &mut live_map,
            );
            if live_idx < 0 {
                continue;
            }
            placed_indices.insert(live_idx);
            if set_item_pos_safe(lv, live_idx, p.tx, p.ty) {
                moved += 1;
            }
        }

        // Phase 3: Verification pass against dynamic SysListView32 index re-sorting
        let after = read_desktop_icons(list_view_hwnd);
        let mut after_by_label: HashMap<String, Vec<&DesktopIconPos>> = HashMap::new();
        for ic in &after {
            after_by_label
                .entry(ic.label.to_ascii_lowercase())
                .or_default()
                .push(ic);
        }
        let cur_total = send_msg_safe(lv, LVM_GETITEMCOUNT, WPARAM(0), LPARAM(0), SEND_TIMEOUT_MS)
            .unwrap_or(total_count as isize) as i32;
        let mut matched_after = HashSet::new();
        let mut unsatisfied: Vec<(&str, i32, i32)> = Vec::new();
        for p in &plan {
            let key = p.label.to_ascii_lowercase();
            let hit = after_by_label.get(&key).and_then(|grp| {
                grp.iter().copied().find(|cand| {
                    !matched_after.contains(&cand.index)
                        && (cand.x - p.tx).abs() <= 4
                        && (cand.y - p.ty).abs() <= 4
                })
            });
            if let Some(h) = hit {
                matched_after.insert(h.index);
            } else {
                unsatisfied.push((&p.label, p.tx, p.ty));
            }
        }
        if !unsatisfied.is_empty() {
            live_map = None;
            for (lbl, tx, ty) in unsatisfied {
                let key = lbl.to_ascii_lowercase();
                let stray = after_by_label
                    .get(&key)
                    .and_then(|grp| grp.iter().copied().find(|c| !matched_after.contains(&c.index)));
                if let Some(s) = stray {
                    matched_after.insert(s.index);
                    let live_idx = find_live_index_fast(
                        lv,
                        proc_guard.0,
                        remote.ptr,
                        remote_text_ptr,
                        cur_total,
                        lbl,
                        s.index,
                        &HashSet::new(),
                        &mut live_map,
                    );
                    if live_idx >= 0 {
                        let _ = set_item_pos_safe(lv, live_idx, tx, ty);
                    }
                }
            }
        }
    } else {
        moved = plan.len();
    }

    // Phase 4: Restore Snap-To-Grid and re-verify 25ms later against Explorer snap drift
    if had_snap {
        snap_guard.restore_now();
        std::thread::sleep(Duration::from_millis(25));
        let post_snap = read_desktop_icons(list_view_hwnd);
        let mut post_by_label: HashMap<String, Vec<&DesktopIconPos>> = HashMap::new();
        for ic in &post_snap {
            post_by_label
                .entry(ic.label.to_ascii_lowercase())
                .or_default()
                .push(ic);
        }
        let mut matched_post = HashSet::new();
        let mut missing_targets: Vec<(&str, i32, i32)> = Vec::new();
        for p in &plan {
            let key = p.label.to_ascii_lowercase();
            let hit = post_by_label.get(&key).and_then(|grp| {
                grp.iter().copied().find(|cand| {
                    !matched_post.contains(&cand.index)
                        && (cand.x - p.tx).abs() <= 6
                        && (cand.y - p.ty).abs() <= 6
                })
            });
            if let Some(h) = hit {
                matched_post.insert(h.index);
            } else {
                missing_targets.push((&p.label, p.tx, p.ty));
            }
        }
        let mut drifted: Vec<(&str, i32, i32, i32)> = Vec::new();
        for (lbl, tx, ty) in missing_targets {
            let key = lbl.to_ascii_lowercase();
            if let Some(cand) = post_by_label
                .get(&key)
                .and_then(|grp| grp.iter().copied().find(|c| !matched_post.contains(&c.index)))
            {
                matched_post.insert(cand.index);
                drifted.push((lbl, cand.index, tx, ty));
            }
        }
        if !drifted.is_empty() {
            let _ = send_msg_safe(
                lv,
                LVM_SETEXTENDEDLISTVIEWSTYLE_MSG,
                WPARAM(LVS_EX_SNAPTOGRID_FLAG),
                LPARAM(0),
                SEND_TIMEOUT_MS,
            );
            snap_guard.active = true;
            let cur_total = send_msg_safe(lv, LVM_GETITEMCOUNT, WPARAM(0), LPARAM(0), SEND_TIMEOUT_MS)
                .unwrap_or(total_count as isize) as i32;
            let mut d_staged = HashSet::new();
            live_map = None;
            for (d, &(lbl, hint_idx, _, _)) in drifted.iter().enumerate() {
                let live_idx = find_live_index_fast(
                    lv,
                    proc_guard.0,
                    remote.ptr,
                    remote_text_ptr,
                    cur_total,
                    lbl,
                    hint_idx,
                    &d_staged,
                    &mut live_map,
                );
                if live_idx >= 0 {
                    d_staged.insert(live_idx);
                    let _ = set_item_pos_safe(
                        lv,
                        live_idx,
                        12000 + ((d as i32) % 16) * 120,
                        12000 + ((d as i32) / 16) * 120,
                    );
                }
            }
            let mut d_placed = HashSet::new();
            live_map = None;
            for &(lbl, hint_idx, tx, ty) in &drifted {
                let live_idx = find_live_index_fast(
                    lv,
                    proc_guard.0,
                    remote.ptr,
                    remote_text_ptr,
                    cur_total,
                    lbl,
                    hint_idx,
                    &d_placed,
                    &mut live_map,
                );
                if live_idx >= 0 {
                    d_placed.insert(live_idx);
                    let _ = set_item_pos_safe(lv, live_idx, tx, ty);
                }
            }
            snap_guard.restore_now();
        }
    }

    if stage_idx > 0 {
        unsafe {
            let _ = InvalidateRect(Some(lv), None, true);
        }
    }
    moved
}
