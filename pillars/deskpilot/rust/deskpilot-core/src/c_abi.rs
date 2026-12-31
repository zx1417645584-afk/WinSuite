//! 100% C-ABI compatible exports (`dp_core_*`) matching `NativeCore.h` and `NativeCoreInterop.cs`.

use std::ffi::c_void;

use crate::DP_CORE_ABI_VERSION;
use crate::icons::{DpNativeIconEntry, hittest_desktop_icon, read_desktop_icons_raw};
use crate::mouse::{
    MouseDoubleClickCallback, MouseInputCallback, mouse_hook_is_active, mouse_hook_set_notify_move,
    mouse_hook_start, mouse_hook_stop,
};
#[cfg(feature = "qjs")]
use crate::qjs::QjsSandbox;
use crate::smtc::{
    DpSmtcSnapshot, SmtcChangedCallback, smtc_is_available, smtc_query_snapshot_raw,
    smtc_send_command, smtc_set_suspended, smtc_start_watcher, smtc_stop_watcher,
};

#[cfg(feature = "qjs")]
fn copy_utf8_to_buf(src: &str, dst: *mut u8, cap: i32) {
    if dst.is_null() || cap <= 0 {
        return;
    }
    let max_copy = (cap as usize).saturating_sub(1);
    let mut copy_len = src.len().min(max_copy);
    while copy_len > 0 && !src.is_char_boundary(copy_len) {
        copy_len -= 1;
    }
    unsafe {
        if copy_len > 0 {
            core::ptr::copy_nonoverlapping(src.as_ptr(), dst, copy_len);
        }
        *dst.add(copy_len) = 0;
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_core_get_version() -> u32 {
    DP_CORE_ABI_VERSION
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_core_mouse_hook_start(
    on_double_click: Option<MouseDoubleClickCallback>,
    on_input_wake: Option<MouseInputCallback>,
    move_throttle_ms: i32,
) -> i32 {
    if mouse_hook_start(on_double_click, on_input_wake, move_throttle_ms) {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_core_mouse_hook_set_notify_move(enable_move_events: i32) {
    mouse_hook_set_notify_move(enable_move_events != 0);
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_core_mouse_hook_stop() {
    mouse_hook_stop();
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_core_mouse_hook_is_active() -> i32 {
    if mouse_hook_is_active() { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_core_read_desktop_icons(
    list_view_hwnd: *mut c_void,
    out_entries: *mut DpNativeIconEntry,
    max_entries: i32,
) -> i32 {
    if list_view_hwnd.is_null() || out_entries.is_null() || max_entries <= 0 {
        return 0;
    }
    let slice = unsafe { core::slice::from_raw_parts_mut(out_entries, max_entries as usize) };
    read_desktop_icons_raw(list_view_hwnd, slice)
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_core_hittest_desktop_icon(
    list_view_hwnd: *mut c_void,
    client_x: i32,
    client_y: i32,
) -> i32 {
    hittest_desktop_icon(list_view_hwnd, client_x, client_y)
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_core_smtc_is_available() -> i32 {
    if smtc_is_available() { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_core_smtc_query_snapshot(
    out_snapshot: *mut DpSmtcSnapshot,
) -> i32 {
    if out_snapshot.is_null() {
        return 0;
    }
    unsafe {
        *out_snapshot = DpSmtcSnapshot::default();
    }
    if let Some(raw) = smtc_query_snapshot_raw() {
        unsafe {
            *out_snapshot = raw;
        }
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_core_smtc_start_watcher(
    on_changed: Option<SmtcChangedCallback>,
) -> i32 {
    if smtc_start_watcher(on_changed) { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_core_smtc_stop_watcher() {
    smtc_stop_watcher();
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_core_smtc_set_suspended(suspended: i32) {
    smtc_set_suspended(suspended != 0);
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_core_smtc_send_command(command: i32) -> i32 {
    if smtc_send_command(command) { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_core_qjs_is_available() -> i32 {
    #[cfg(feature = "qjs")]
    {
        1
    }
    #[cfg(not(feature = "qjs"))]
    {
        0
    }
}

#[cfg(feature = "qjs")]
#[unsafe(no_mangle)]
pub extern "system" fn dp_core_qjs_create(
    max_memory_bytes: u32,
    max_stack_bytes: u32,
) -> *mut c_void {
    match QjsSandbox::create(max_memory_bytes, max_stack_bytes) {
        Some(sb) => Box::into_raw(Box::new(sb)) as *mut c_void,
        None => core::ptr::null_mut(),
    }
}

#[cfg(feature = "qjs")]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_core_qjs_destroy(sandbox_handle: *mut c_void) {
    if !sandbox_handle.is_null() {
        let _ = unsafe { Box::from_raw(sandbox_handle as *mut QjsSandbox) };
    }
}

#[cfg(feature = "qjs")]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_core_qjs_gc(sandbox_handle: *mut c_void) {
    if !sandbox_handle.is_null() {
        let sb = unsafe { &*(sandbox_handle as *const QjsSandbox) };
        sb.run_gc();
    }
}

#[cfg(feature = "qjs")]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_core_qjs_eval(
    sandbox_handle: *mut c_void,
    code_utf8: *const u8,
    code_len: i32,
    timeout_ms: i32,
    out_result_utf8: *mut u8,
    out_cap: i32,
    out_error_utf8: *mut u8,
    err_cap: i32,
) -> i32 {
    copy_utf8_to_buf("", out_result_utf8, out_cap);
    copy_utf8_to_buf("", out_error_utf8, err_cap);

    if sandbox_handle.is_null() || code_utf8.is_null() || code_len <= 0 {
        copy_utf8_to_buf("Invalid sandbox handle or empty script", out_error_utf8, err_cap);
        return 0;
    }

    let sb = unsafe { &*(sandbox_handle as *const QjsSandbox) };
    let code_bytes = unsafe { core::slice::from_raw_parts(code_utf8, code_len as usize) };
    let script = String::from_utf8_lossy(code_bytes);
    match sb.eval(&script, timeout_ms) {
        Ok(res) => {
            copy_utf8_to_buf(&res, out_result_utf8, out_cap);
            1
        }
        Err(err) => {
            copy_utf8_to_buf(&err, out_error_utf8, err_cap);
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "qjs")]
    #[test]
    fn copy_utf8_to_buf_never_splits_multibyte_chars() {
        let mut buf = [0u8; 8];
        // "你好世界" = 12 bytes (3 bytes per char); cap=8 -> max_copy=7 -> floors at 6 ("你好")
        copy_utf8_to_buf("你好世界", buf.as_mut_ptr(), 8);
        let nul_pos = buf.iter().position(|&b| b == 0).unwrap();
        let s = std::str::from_utf8(&buf[..nul_pos]).expect("must be valid utf-8");
        assert_eq!(s, "你好");
    }
}
