//! `deskpilot-core` — Pure-Rust replacement for C++20 `DeskPilot.NativeCore.dll`.
//!
//! Provides both zero-FFI static Rust APIs (for `deskpilot-host`) and 100% C-ABI compatible
//! `dp_core_*` DLL exports (for `.NET 8 DeskPilot.exe`):
//! - Asynchronous 2-thread Raw Input (`WM_INPUT + RIDEV_INPUTSINK`) mouse watcher
//! - Cross-process batched `SysListView32` desktop icon reader & hit-tester
//! - Native Windows WinRT SMTC (`GlobalSystemMediaTransportControlsSessionManager`) snapshot & watcher
//! - Isolated QuickJS-NG script sandbox (`rquickjs`) with strict memory, stack & timeout caps

pub mod c_abi;
pub mod icons;
pub mod mouse;
#[cfg(feature = "qjs")]
pub mod qjs;
pub mod smtc;

pub const DP_CORE_ABI_VERSION: u32 = 0x0001_0000;

pub use icons::{
    DesktopIconPos, DpNativeIconEntry, hittest_desktop_icon, move_desktop_icons, read_desktop_icons,
    read_desktop_icons_raw,
};
pub use mouse::{
    MouseDoubleClickCallback, MouseInputCallback, mouse_hook_is_active, mouse_hook_set_notify_move,
    mouse_hook_start, mouse_hook_stop,
};
#[cfg(feature = "qjs")]
pub use qjs::QjsSandbox;
pub use smtc::{
    DpSmtcSnapshot, SMTC_CMD_NEXT, SMTC_CMD_PLAY_PAUSE, SMTC_CMD_PREV, SmtcAlbumArt,
    SmtcChangedCallback, SmtcSnapshot, smtc_is_available, smtc_query_album_art,
    smtc_query_snapshot, smtc_query_snapshot_raw, smtc_send_command, smtc_set_suspended,
    smtc_start_watcher, smtc_stop_watcher,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_version_matches_expected_major() {
        assert_eq!(c_abi::dp_core_get_version(), DP_CORE_ABI_VERSION);
    }

    #[test]
    fn mouse_hook_start_stop_is_idempotent() {
        unsafe extern "system" fn dummy_dbl(_x: i32, _y: i32) {}
        unsafe extern "system" fn dummy_wake() {}

        mouse_hook_stop();
        assert!(!mouse_hook_is_active());
        assert_eq!(mouse::mouse_hook_has_callbacks_for_test(), (false, false));

        assert!(mouse_hook_start(Some(dummy_dbl), Some(dummy_wake), 120));
        assert!(mouse_hook_is_active());
        assert_eq!(
            mouse::mouse_hook_has_callbacks_for_test(),
            (true, true),
            "mouse_hook_start must preserve callbacks after cleaning up prior state"
        );
        mouse_hook_set_notify_move(true);
        mouse_hook_set_notify_move(false);
        mouse_hook_stop();
        assert!(!mouse_hook_is_active());
        assert_eq!(mouse::mouse_hook_has_callbacks_for_test(), (false, false));
        mouse_hook_stop();
    }

    #[test]
    fn smtc_watcher_preserves_callback_across_start() {
        unsafe extern "system" fn dummy_smtc() {}

        smtc_stop_watcher();
        assert!(!smtc::smtc_has_callback_for_test());
        if smtc_start_watcher(Some(dummy_smtc)) {
            assert!(
                smtc::smtc_has_callback_for_test(),
                "smtc_start_watcher must preserve on_changed callback after cleaning up prior state"
            );
            smtc_stop_watcher();
            assert!(!smtc::smtc_has_callback_for_test());
        }
    }

    #[test]
    fn icons_reject_null_hwnd_safely() {
        let mut buf = vec![DpNativeIconEntry::default(); 8];
        assert_eq!(read_desktop_icons_raw(core::ptr::null_mut(), &mut buf), 0);
        assert_eq!(hittest_desktop_icon(core::ptr::null_mut(), 10, 10), -1);
        assert_eq!(move_desktop_icons(core::ptr::null_mut(), &[(0, 20, 40)]), 0);
    }

    #[test]
    fn smtc_available_and_queries_cleanly() {
        assert!(smtc_is_available());
        let _ = smtc_query_snapshot();
    }

    #[cfg(feature = "qjs")]
    #[test]
    fn qjs_sandbox_evals_json_and_enforces_timeout() {
        let sb = QjsSandbox::create(4 << 20, 512 << 10).expect("qjs create");
        let ok = sb.eval("({ a: 1 + 2, b: 'ok' })", 200).expect("eval");
        assert!(ok.contains("\"a\":3") && ok.contains("\"b\":\"ok\""));

        let s = sb.eval("'hello'", 200).expect("eval string");
        assert_eq!(s, "hello");

        let n = sb.eval("undefined", 200).expect("eval undef");
        assert_eq!(n, "null");

        let err = sb.eval("while (true) {}", 60).unwrap_err();
        assert!(err.to_lowercase().contains("timed out") || err.to_lowercase().contains("interrupt"));
        sb.run_gc();
    }
}
