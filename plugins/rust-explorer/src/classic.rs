//! rust-explorer --desktop: Explorer's own folder windows, which apps and scripts that start `explorer.exe /select,<file>`
//! themselves still get (#342: rust-explorer only answers `SHOpenFolderAndSelectItems`), come here instead. Such a window is hidden as soon as it shows, its folder and selected file are
//! read through `IShellWindows`, it is closed, and a window of ours opens on the same folder with the same file selected.
//! Namespace folders (This PC, Control Panel, Recycle Bin, ZIP files...) have no file system folder: those stay in Explorer,
//! where rust-explorer itself sends them (the "explore" verb).
use std::{cell::RefCell, os::windows::process::CommandExt, path::PathBuf, sync::atomic::{AtomicIsize, Ordering::Relaxed}, time::{Duration, Instant}};
use windows::Win32::{System::{Com::*, Variant::VARIANT}, UI::Shell::*};
use windows_core::Interface;
use windows_sys::Win32::{Foundation::HWND, Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute}, UI::{Accessibility::{HWINEVENTHOOK, SetWinEventHook}, WindowsAndMessaging::*}};

/// The desktop window's timer that follows the hidden windows.
pub const TIMER: usize = 14;
static OWNER: AtomicIsize = AtomicIsize::new(0);
thread_local! {
    static PENDING: RefCell<Vec<(isize, Instant)>> = const { RefCell::new(Vec::new()) };
    static KEPT: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) }; // given back: showing them again is not a new window
    static CLOAKED: RefCell<Vec<(isize, bool)>> = const { RefCell::new(Vec::new()) }; // (hwnd, was_layered_before)
}

/// Explorer selects the `/select` file a moment after its window shows: a window still without a selection then is a plain folder.
const SELECT_WAIT: Duration = Duration::from_millis(400);
/// A window whose folder never shows (hung, or no folder window after all) is given back.
const GIVE_UP: Duration = Duration::from_secs(5);
/// How long the Explorer window has to go after WM_CLOSE before its process is left alone.
const CLOSE_WAIT: Duration = Duration::from_secs(3);

const INTERCEPT_CLASS: &str = "RxClassicIntercept";

/// Starts watching (the desktop/intercept process, on its UI thread: the hook calls back through its message loop).
/// Hooks both CREATE and SHOW so native `CabinetWClass` windows are cloaked at alpha=0 before their first DWM frame.
pub fn start(owner: HWND) {
    if winrust_common::replacement_file_manager().is_none() {
        return;
    }
    OWNER.store(owner as isize, Relaxed);
    unsafe { SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, std::ptr::null_mut(), Some(shown), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS) };
}

unsafe fn cloak_native(hwnd: HWND) {
    let h = hwnd as isize;
    let disable: i32 = 1;
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED as u32, &disable as *const _ as *const _, 4);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let was_layered = (ex & WS_EX_LAYERED as isize) != 0;
        if !was_layered { SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED as isize); }
        SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
        CLOAKED.with_borrow_mut(|c| { c.retain(|&(w, _)| IsWindow(w as HWND) != 0); if !c.iter().any(|&(w, _)| w == h) { c.push((h, was_layered)); } });
    }
}

unsafe fn uncloak_native(hwnd: HWND) {
    let h = hwnd as isize;
    let was_layered = CLOAKED.with_borrow_mut(|c| c.iter().position(|&(w, _)| w == h).map(|i| c.remove(i).1));
    let enable: i32 = 0;
    unsafe {
        SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
        if was_layered == Some(false) {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_LAYERED as isize));
        }
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED as u32, &enable as *const _ as *const _, 4);
    }
}

unsafe extern "system" fn shown(_: HWINEVENTHOOK, event: u32, hwnd: HWND, obj: i32, child: i32, _: u32, _: u32) {
    if !matches!(event, EVENT_OBJECT_CREATE | EVENT_OBJECT_SHOW) || obj != OBJID_WINDOW || child != 0 || !is_explorer_window(hwnd) {
        return;
    }
    let h = hwnd as isize;
    if KEPT.with_borrow_mut(|k| { k.retain(|&w| unsafe { IsWindow(w as HWND) } != 0); k.contains(&h) }) {
        return;
    }
    unsafe {
        cloak_native(hwnd);
        if event == EVENT_OBJECT_SHOW { ShowWindow(hwnd, SW_HIDE); }
        PENDING.with_borrow_mut(|p| if !p.iter().any(|&(w, _)| w == h) { p.push((h, Instant::now())) });
        SetTimer(OWNER.load(Relaxed) as HWND, TIMER, 15, None);
    }
}

fn is_explorer_window(hwnd: HWND) -> bool {
    let mut c = [0u16; 32];
    let n = unsafe { GetClassNameW(hwnd, c.as_mut_ptr(), c.len() as i32) } as usize;
    String::from_utf16_lossy(&c[..n]) == "CabinetWClass"
}

/// What a hidden window shows so far.
enum Seen {
    NotYet,
    Namespace,
    ThisPc,
    RecycleBin,
    Folder(PathBuf, Option<PathBuf>),
}

fn classify_namespace(path: &str) -> Seen {
    let up = path.trim().to_ascii_uppercase();
    if up.contains("{20D04FE0-3AEA-1069-A2D8-08002B30309D}")
        || up.contains("{679F85CB-0220-4080-B29B-5540CC05AAB6}")
        || up.contains("{F874310E-B6B7-47DC-BC84-B9E6B38F5903}")
    {
        Seen::ThisPc
    } else if up.contains("{645FF040-5081-101B-9F08-00AA002F954E}") {
        Seen::RecycleBin
    } else {
        Seen::Namespace
    }
}

fn look(h: isize) -> Seen {
    let text = |b: windows_core::Result<windows_core::BSTR>| b.ok().map(|s| PathBuf::from(s.to_string()));
    unsafe {
        let Ok(sw) = CoCreateInstance::<_, IShellWindows>(&ShellWindows, None, CLSCTX_ALL) else { return Seen::NotYet };
        for i in 0..sw.Count().unwrap_or(0) {
            let Some(b) = sw.Item(&VARIANT::from(i)).ok().and_then(|d| d.cast::<IWebBrowser2>().ok()) else { continue };
            if b.HWND().map(|x| x.0).ok() != Some(h) {
                continue;
            }
            let Some(view) = b.Document().ok().and_then(|d| d.cast::<IShellFolderViewDual>().ok()) else { return Seen::NotYet };
            let Some(dir) = text(view.Folder().and_then(|f| f.cast::<Folder2>()).and_then(|f| f.Self_()).and_then(|s| s.Path())) else { return Seen::NotYet };
            if !dir.is_dir() {
                return classify_namespace(&dir.to_string_lossy());
            }
            let picked = view.SelectedItems().ok().filter(|s| s.Count().unwrap_or(0) > 0).and_then(|s| text(s.Item(&VARIANT::from(0)).and_then(|it| it.Path())));
            return Seen::Folder(dir, picked);
        }
    }
    Seen::NotYet
}

/// The command line that opens `dir` here, `file` selected: what rust-explorer's start understands.
pub(crate) fn open_args(dir: &std::path::Path, file: Option<&std::path::Path>) -> String {
    match file {
        Some(f) => format!("/select,\"{}\"", f.display()),
        // "C:\" quoted would end in \" (an escaped quote): the backslash is doubled before the closing quote
        None => {
            let d = dir.display().to_string();
            format!("\"{d}{}\"", if d.ends_with('\\') { "\\" } else { "" })
        }
    }
}

fn give_back(h: isize) {
    KEPT.with_borrow_mut(|k| k.push(h));
    unsafe {
        uncloak_native(h as HWND);
        ShowWindow(h as HWND, SW_SHOW);
    }
}

fn close_native(h: isize) {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(h as HWND, &mut pid);
        PostMessageW(h as HWND, WM_CLOSE, 0, 0);
    }
    end_host(h, pid);
}

fn hand_over(h: isize, dir: PathBuf, file: Option<PathBuf>) {
    let started = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).raw_arg(open_args(&dir, file.as_deref())).spawn());
    match started {
        Ok(_) => close_native(h),
        Err(_) => give_back(h),
    }
}

fn hand_over_special(h: isize, arg: Option<&str>) {
    let started = std::env::current_exe().and_then(|exe| {
        let mut cmd = std::process::Command::new(exe);
        if let Some(a) = arg { cmd.arg(a); }
        cmd.spawn()
    });
    match started {
        Ok(_) => close_native(h),
        Err(_) => give_back(h),
    }
}

/// The window's process is not the shell but a folder host: Windows starts one explorer.exe per folder command the shell
/// does not handle (`explorer.exe <path>`, `/e,`, `/select,`, the COM host `/factory,{...} -Embedding`), and it stays as a
/// windowless process after its window is closed from outside (#1957). Once the window is gone, end it unless it shows
/// another one.
fn end_host(h: isize, pid: u32) {
    if pid == 0 || pid == std::process::id() || !winrust_common::proc::is_folder_host(pid) {
        return;
    }
    std::thread::spawn(move || {
        let deadline = Instant::now() + CLOSE_WAIT;
        loop {
            if unsafe { IsWindow(h as HWND) } == 0 {
                if !shows_a_window(pid) {
                    winrust_common::proc::kill_folder_host(pid);
                }
                return;
            }
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
}

/// Whether the process owns a visible top-level window or another pending Explorer folder window.
fn shows_a_window(pid: u32) -> bool {
    unsafe extern "system" fn visit(h: HWND, pid: isize) -> i32 {
        let mut owner = 0u32;
        unsafe {
            GetWindowThreadProcessId(h, &mut owner);
            if owner == pid as u32 && (IsWindowVisible(h) != 0 || is_explorer_window(h)) {
                return 0;
            }
        }
        1
    }
    unsafe { EnumWindows(Some(visit), pid as isize) == 0 }
}

/// One timer tick: hands over or gives back what is ready. False = nothing left to follow (the timer can stop).
pub fn tick() -> bool {
    let now = Instant::now();
    let mut left = Vec::new();
    for (h, since) in PENDING.take() {
        if unsafe { IsWindow(h as HWND) } == 0 {
            continue;
        }
        let waited = now.duration_since(since);
        match look(h) {
            Seen::Folder(dir, file) if file.is_some() || waited >= SELECT_WAIT => hand_over(h, dir, file),
            Seen::ThisPc => hand_over_special(h, None),
            Seen::RecycleBin => hand_over_special(h, Some("--bin")),
            Seen::Namespace => give_back(h),
            _ if waited >= GIVE_UP => give_back(h),
            _ => left.push((h, since)),
        }
    }
    let more = !left.is_empty();
    PENDING.with_borrow_mut(|p| p.extend(left));
    more
}

/// Headless background agent (`rust-explorer --intercept`) for NativeDesktop=1 mode (DeskPilot compatibility):
/// creates no desktop surface (leaves Progman/WorkerW untouched) while still intercepting every native Explorer
/// folder window (`CabinetWClass`) and answering `SHOpenFolderAndSelectItems` via `IShellWindows`.
pub fn run_intercept() {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    let cls: Vec<u16> = INTERCEPT_CLASS.encode_utf16().chain([0]).collect();
    unsafe {
        if !FindWindowExW(HWND_MESSAGE, std::ptr::null_mut(), cls.as_ptr(), std::ptr::null()).is_null() {
            return;
        }
        crate::sh::init();
        let inst = GetModuleHandleW(std::ptr::null());
        unsafe extern "system" fn intercept_proc(h: HWND, msg: u32, wp: usize, lp: isize) -> isize {
            if msg == WM_TIMER && wp == TIMER {
                if !tick() {
                    unsafe { KillTimer(h, TIMER) };
                }
                return 0;
            }
            if msg == WM_DESTROY {
                unsafe { PostQuitMessage(0) };
                return 0;
            }
            unsafe { DefWindowProcW(h, msg, wp, lp) }
        }
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(intercept_proc),
            hInstance: inst,
            lpszClassName: cls.as_ptr(),
            ..std::mem::zeroed()
        });
        let hwnd = CreateWindowExW(0, cls.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), inst, std::ptr::null());
        if hwnd.is_null() {
            return;
        }
        let dirs: Vec<PathBuf> = crate::pins::known_folders().into_iter().map(|k| k.path).collect();
        crate::shellwin::register_resident(&dirs);
        start(hwnd);
        let mut msg: MSG = std::mem::zeroed();
        while winrust_common::msg::next(&mut msg) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        crate::shellwin::revoke();
    }
}

#[cfg(test)]
mod tests {
    use super::{classify_namespace, open_args, Seen};
    use std::path::Path;

    #[test]
    fn hand_over_command_lines() {
        assert_eq!(open_args(Path::new(r"C:\Windows\System32\drivers\etc"), Some(Path::new(r"C:\Windows\System32\drivers\etc\services"))), r#"/select,"C:\Windows\System32\drivers\etc\services""#);
        assert_eq!(open_args(Path::new(r"D:\Mes jeux"), None), r#""D:\Mes jeux""#);
        assert_eq!(open_args(Path::new(r"C:\"), None), r#""C:\\""#); // read back as C:\ , not C:"
    }

    #[test]
    fn classifies_this_pc_and_recycle_bin_namespaces() {
        assert!(matches!(classify_namespace("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"), Seen::ThisPc));
        assert!(matches!(classify_namespace("::{679f85cb-0220-4080-b29b-5540cc05aab6}"), Seen::ThisPc));
        assert!(matches!(classify_namespace("::{645FF040-5081-101B-9F08-00AA002F954E}"), Seen::RecycleBin));
        assert!(matches!(classify_namespace("::{26EE0668-A00A-44D7-9371-BEB064C98683}"), Seen::Namespace));
    }
}
