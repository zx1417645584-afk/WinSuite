//! Pure-Rust 1:1 port of `DetachedProcessLauncher.cs`:
//! Launches user applications, shortcuts, folders, and shell URIs detached from `deskpilot-host`'s
//! process tree without PPID spoofing:
//! - Tier 1 (Universal): Out-of-process Explorer COM `IShellDispatch2::ShellExecute` (runs inside
//!   `explorer.exe`, honoring native `.lnk` Start in, Arguments, AppUserModelID, ShowCmd, UAC & shims)
//! - Tier 2 (Fallback): Win32 `ShellExecuteW` with default shell verb (for environments without
//!   Explorer COM such as WinRust `rs-shell.exe`)
//! Zero resident overhead, zero background threads/timers.

use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, INVALID_HANDLE_VALUE, RPC_E_CHANGED_MODE,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, GetShellWindow, GetWindowThreadProcessId, SW_SHOWNORMAL,
};

use crate::desktop::to_wide_z;
use crate::icons;

struct StaComGuard {
    should_uninit: bool,
}

impl Drop for StaComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

fn is_lnk_path(path: &str) -> bool {
    let clean = path.trim().trim_matches('"');
    clean.len() > 4 && clean.to_ascii_lowercase().ends_with(".lnk")
}

/// Merges shortcut arguments and caller-provided arguments cleanly.
pub fn merge_launch_arguments(shortcut_args: &str, caller_args: Option<&str>) -> Option<String> {
    let a = shortcut_args.trim();
    let b = caller_args.map(str::trim).unwrap_or("");
    match (a.is_empty(), b.is_empty()) {
        (true, true) => None,
        (false, true) => Some(a.to_string()),
        (true, false) => Some(b.to_string()),
        (false, false) => Some(format!("{} {}", a, b)),
    }
}

/// Resolves the effective working directory for launching `target`:
/// - Explicit caller-provided `working_dir` (when non-empty and an existing directory) is preserved.
/// - Otherwise, ONLY direct local `.exe` targets default to their parent directory.
/// - Shortcuts (`.lnk`), folders, documents, and shell URIs return `None` so native shortcut
///   `Start in` / shell defaults are never overwritten (e.g. with Desktop directory).
pub fn resolve_effective_working_dir(target: &str, working_dir: Option<&str>) -> Option<String> {
    if let Some(dir) = working_dir
        .map(str::trim)
        .filter(|d| !d.is_empty() && Path::new(d).is_dir())
    {
        return Some(dir.to_string());
    }

    let unquoted = target.trim().trim_matches('"');
    if is_direct_executable_path(unquoted) {
        return Path::new(unquoted)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_string_lossy().into_owned());
    }

    None
}

fn try_launch_via_explorer_shell_inner(
    unquoted: &str,
    arguments: Option<&str>,
    working_dir: Option<&str>,
) -> bool {
    use windows::Win32::System::Com::{
        CLSCTX_LOCAL_SERVER, CoCreateInstance, IDispatch, IServiceProvider,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{
        IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellView, IShellWindows,
        SID_STopLevelBrowser, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
    };
    use windows::core::{BSTR, Interface};

    unsafe {
        let shell_windows: IShellWindows =
            match CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER) {
                Ok(sw) => sw,
                Err(_) => return false,
            };

        let empty_loc = VARIANT::default();
        let empty_opt = VARIANT::default();
        let mut hwnd_out: i32 = 0;
        let desktop_disp: IDispatch = match shell_windows.FindWindowSW(
            &empty_loc,
            &empty_opt,
            SWC_DESKTOP,
            &mut hwnd_out,
            SWFO_NEEDDISPATCH,
        ) {
            Ok(d) => d,
            Err(_) => return false,
        };

        let sp: IServiceProvider = match desktop_disp.cast() {
            Ok(s) => s,
            Err(_) => return false,
        };
        let browser: IShellBrowser = match sp.QueryService(&SID_STopLevelBrowser) {
            Ok(b) => b,
            Err(_) => return false,
        };
        let view: IShellView = match browser.QueryActiveShellView() {
            Ok(v) => v,
            Err(_) => return false,
        };
        let bg_disp: IDispatch = match view.GetItemObject(SVGIO_BACKGROUND) {
            Ok(d) => d,
            Err(_) => return false,
        };
        let folder_view: IShellFolderViewDual = match bg_disp.cast() {
            Ok(f) => f,
            Err(_) => return false,
        };
        let app_disp: IDispatch = match folder_view.Application() {
            Ok(a) => a,
            Err(_) => return false,
        };
        let shell_disp2: IShellDispatch2 = match app_disp.cast() {
            Ok(sd) => sd,
            Err(_) => return false,
        };

        let resolved_dir = resolve_effective_working_dir(unquoted, working_dir);
        let file_bstr = BSTR::from(unquoted);
        let args_var = match arguments.map(str::trim).filter(|a| !a.is_empty()) {
            Some(a) => VARIANT::from(a),
            None => VARIANT::default(),
        };
        let dir_var = match resolved_dir.as_deref() {
            Some(d) => VARIANT::from(d),
            None => VARIANT::default(),
        };
        let op_var = VARIANT::default();
        let show_var = if is_lnk_path(unquoted) {
            VARIANT::default()
        } else {
            VARIANT::from(SW_SHOWNORMAL)
        };

        shell_disp2
            .ShellExecute(&file_bstr, &args_var, &dir_var, &op_var, &show_var)
            .is_ok()
    }
}

fn try_launch_via_explorer_shell_on_sta_thread(
    unquoted: &str,
    arguments: Option<&str>,
    working_dir: Option<&str>,
) -> bool {
    let hr = unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32) };
    let _guard = StaComGuard {
        should_uninit: hr == 0 || hr == 1,
    };
    if hr < 0 {
        return false;
    }
    try_launch_via_explorer_shell_inner(unquoted, arguments, working_dir)
}

/// Executes any file, `.lnk` shortcut, folder, `shell:`/`ms-settings:` URI, or `.exe`
/// out-of-process inside `explorer.exe` via `IShellDispatch2::ShellExecute` so spawned apps
/// (e.g. Chrome, QQ, KuGou, VS Code) run natively under Explorer without PPID spoofing.
pub fn try_launch_via_explorer_shell(
    target: &str,
    arguments: Option<&str>,
    working_dir: Option<&str>,
) -> bool {
    let unquoted = target.trim().trim_matches('"');
    if unquoted.is_empty() {
        return false;
    }

    unsafe {
        AllowSetForegroundWindow(u32::MAX);
    }

    let hr = unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32) };
    if hr == RPC_E_CHANGED_MODE {
        let target_owned = unquoted.to_string();
        let args_owned = arguments.map(str::to_string);
        let dir_owned = working_dir.map(str::to_string);
        return std::thread::spawn(move || {
            try_launch_via_explorer_shell_on_sta_thread(
                &target_owned,
                args_owned.as_deref(),
                dir_owned.as_deref(),
            )
        })
        .join()
        .unwrap_or(false);
    }

    let _guard = StaComGuard {
        should_uninit: hr == 0 || hr == 1,
    };
    if hr < 0 {
        return false;
    }

    try_launch_via_explorer_shell_inner(unquoted, arguments, working_dir)
}

/// Builds a safely quoted Windows command line.
#[cfg_attr(not(test), allow(dead_code))]
pub fn build_command_line(executable_path: &str, arguments: Option<&str>) -> String {
    let clean = executable_path.trim().trim_matches('"');
    let quoted = format!("\"{}\"", clean);
    match arguments.map(str::trim).filter(|a| !a.is_empty()) {
        Some(args) => format!("{} {}", quoted, args),
        None => quoted,
    }
}

/// Determines whether a target string points directly to an existing local `.exe` binary.
pub fn is_direct_executable_path(target: &str) -> bool {
    let clean = target.trim().trim_matches('"');
    if clean.len() < 5 {
        return false;
    }
    let lower = clean.to_ascii_lowercase();
    lower.ends_with(".exe") && Path::new(clean).is_file()
}

fn find_pid_by_exe_names(names: &[&str], self_pid: u32) -> u32 {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return 0;
        }
        let mut entry: PROCESSENTRY32W = core::mem::zeroed();
        entry.dwSize = core::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = 0u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let pid = entry.th32ProcessID;
                if pid != 0 && pid != self_pid {
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let exe = String::from_utf16_lossy(&entry.szExeFile[..end]);
                    if names.iter().any(|n| exe.eq_ignore_ascii_case(n)) {
                        found = pid;
                        break;
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found
    }
}

/// Resolves a suitable shell parent process PID (Explorer desktop shell first, then running
/// `explorer.exe` or WinRust `rs-shell.exe`). Never returns `deskpilot-host`'s own PID.
pub fn try_find_shell_parent_pid() -> u32 {
    let self_pid = std::process::id();
    unsafe {
        let shell_wnd = GetShellWindow();
        if !shell_wnd.is_null() {
            let mut shell_pid = 0u32;
            GetWindowThreadProcessId(shell_wnd, &mut shell_pid);
            if shell_pid != 0 && shell_pid != self_pid {
                return shell_pid;
            }
        }
    }
    find_pid_by_exe_names(&["explorer.exe", "rs-shell.exe"], self_pid)
}

fn try_launch_via_shell_execute(
    target: &str,
    arguments: Option<&str>,
    working_dir: Option<&str>,
) -> bool {
    let unquoted = target.trim().trim_matches('"');
    if unquoted.is_empty() {
        return false;
    }

    unsafe {
        AllowSetForegroundWindow(u32::MAX);
    }

    let _com = icons::ComGuard::init_sta();
    let target_w = to_wide_z(unquoted);
    let args_w = arguments
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(to_wide_z);
    let dir_w = resolve_effective_working_dir(unquoted, working_dir).map(|d| to_wide_z(&d));

    let res = unsafe {
        ShellExecuteW(
            null_mut(),
            null(),
            target_w.as_ptr(),
            args_w.as_ref().map_or(null(), |v| v.as_ptr()),
            dir_w.as_ref().map_or(null(), |v| v.as_ptr()),
            SW_SHOWNORMAL,
        )
    };
    (res as isize) > 32
}

/// Launches any target (`.exe`, `.lnk`, folder, document, `shell:`, `ms-settings:`) detached from `deskpilot-host`.
/// 2-tier safe launch pipeline (zero PPID spoofing):
/// - Tier 1: Out-of-process Explorer COM `IShellDispatch2::ShellExecute` (detached inside `explorer.exe`)
/// - Tier 2: Universal `ShellExecuteW` fallback with default shell verb (e.g. WinRust `rs-shell.exe`)
pub fn launch_detached(target: &str, arguments: Option<&str>, working_dir: Option<&str>) -> bool {
    let trimmed = target.trim().trim_matches('"');
    if trimmed.is_empty() {
        return false;
    }

    let has_extra_args = arguments.map(str::trim).is_some_and(|a| !a.is_empty());

    // Special `.lnk` + caller-supplied extra arguments case:
    // Resolve via IShellLinkW, merge shortcut arguments with extra arguments, and launch target
    // through Tier 1 Explorer COM -> Tier 2 ShellExecuteW.
    if is_lnk_path(trimmed) && has_extra_args && Path::new(trimmed).is_file() {
        if let Some(details) = icons::resolve_shortcut_details(trimmed) {
            let resolved_target = details.target.trim().trim_matches('"');
            if !resolved_target.is_empty() {
                let merged_args = merge_launch_arguments(&details.arguments, arguments);
                let effective_dir = working_dir
                    .map(str::trim)
                    .filter(|d| !d.is_empty() && Path::new(d).is_dir())
                    .map(str::to_string)
                    .or_else(|| {
                        let d = details.working_dir.trim();
                        (!d.is_empty() && Path::new(d).is_dir()).then(|| d.to_string())
                    })
                    .or_else(|| {
                        Path::new(resolved_target)
                            .parent()
                            .filter(|p| p.is_dir())
                            .map(|p| p.to_string_lossy().into_owned())
                    });

                if try_launch_via_explorer_shell(
                    resolved_target,
                    merged_args.as_deref(),
                    effective_dir.as_deref(),
                ) {
                    return true;
                }
                return try_launch_via_shell_execute(
                    resolved_target,
                    merged_args.as_deref(),
                    effective_dir.as_deref(),
                );
            }
        }
    }

    let effective_args = if is_lnk_path(trimmed) && !has_extra_args {
        None
    } else {
        arguments
    };

    // Tier 1: Out-of-process Explorer COM IShellDispatch2::ShellExecute
    if try_launch_via_explorer_shell(trimmed, effective_args, working_dir) {
        return true;
    }

    // Tier 2: Universal ShellExecuteW fallback
    try_launch_via_shell_execute(trimmed, effective_args, working_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_quotes_executable_and_appends_args() {
        assert_eq!(
            build_command_line(r#" "C:\Program Files\App\app.exe" "#, Some("--flag 1")),
            r#""C:\Program Files\App\app.exe" --flag 1"#
        );
        assert_eq!(
            build_command_line(r"C:\App\app.exe", Some("   ")),
            r#""C:\App\app.exe""#
        );
    }

    #[test]
    fn merge_launch_arguments_combines_cleanly() {
        assert_eq!(merge_launch_arguments("", None), None);
        assert_eq!(
            merge_launch_arguments("--profile=a", None),
            Some("--profile=a".to_string())
        );
        assert_eq!(
            merge_launch_arguments("", Some("--new")),
            Some("--new".to_string())
        );
        assert_eq!(
            merge_launch_arguments("--profile=a", Some("--new")),
            Some("--profile=a --new".to_string())
        );
    }

    #[test]
    fn resolve_effective_working_dir_never_overrides_lnk_and_preserves_explicit() {
        let tmp_dir = std::env::temp_dir();
        let fake_lnk = tmp_dir.join(format!("deskpilot_launcher_test_{}.lnk", std::process::id()));
        let _ = std::fs::write(&fake_lnk, b"");
        let fake_lnk_str = fake_lnk.to_string_lossy().into_owned();

        // `.lnk` must return None (never temp_dir / Desktop dir) when no explicit working_dir is given.
        assert_eq!(resolve_effective_working_dir(&fake_lnk_str, None), None);
        assert_eq!(resolve_effective_working_dir(&fake_lnk_str, Some("   ")), None);

        // Explicit existing working_dir is preserved even for `.lnk`.
        let tmp_dir_str = tmp_dir.to_string_lossy().into_owned();
        assert_eq!(
            resolve_effective_working_dir(&fake_lnk_str, Some(&tmp_dir_str)),
            Some(tmp_dir_str.clone())
        );

        let _ = std::fs::remove_file(&fake_lnk);

        // Direct existing `.exe` defaults to its parent directory.
        let sys32 = icons::system32_dir();
        let cmd_exe = sys32.join("cmd.exe");
        let cmd_exe_str = cmd_exe.to_string_lossy().into_owned();
        let expected_parent = sys32.to_string_lossy().into_owned();
        assert_eq!(
            resolve_effective_working_dir(&cmd_exe_str, None),
            Some(expected_parent)
        );

        // Explicit working_dir takes precedence over `.exe` parent directory.
        assert_eq!(
            resolve_effective_working_dir(&cmd_exe_str, Some(&tmp_dir_str)),
            Some(tmp_dir_str)
        );
    }

    #[test]
    fn system_dirs_never_empty() {
        assert!(!icons::system32_dir().as_os_str().is_empty());
        assert!(!icons::windows_dir().as_os_str().is_empty());
    }
}
