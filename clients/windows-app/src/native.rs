//! The few Win32 calls the window needs.

use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use freefall_windows::win::probe;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, GWL_EXSTYLE, GetCursorPos, GetWindowDisplayAffinity, GetWindowLongPtrW, HWND_TOPMOST,
    IsWindowVisible, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowDisplayAffinity, SetWindowLongPtrW,
    SetWindowPos, WDA_EXCLUDEFROMCAPTURE, WM_ENDSESSION, WM_QUERYENDSESSION, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
};
use windows::core::BOOL;

use crate::engine::Cmd;

#[derive(Debug, Clone, PartialEq)]
pub struct AppWindow {
    /// The executable's name without .exe: what `find_target` takes.
    pub name: String,
    pub title: String,
}

/// Apps with a window on screen, topmost first, one row per program.
pub fn app_windows() -> Vec<AppWindow> {
    let mut out: Vec<AppWindow> = Vec::new();
    for (hwnd, info) in probe::windows() {
        let title = probe::title(hwnd);
        if !info.on_screen || title.trim().is_empty() || info.owner.pid == std::process::id() {
            continue;
        }
        let Some(path) = probe::image_path(info.owner.pid) else {
            continue;
        };
        let name = path.rsplit(['\\', '/']).next().unwrap_or(&path);
        let name = name.strip_suffix(".exe").or(name.strip_suffix(".EXE")).unwrap_or(name);
        if usable(name, &probe::class_name(probe::hwnd(hwnd))) && !out.iter().any(|a| a.name == name) {
            out.push(AppWindow {
                name: name.into(),
                title,
            });
        }
    }
    out
}

/// Not the desktop itself, nor what `find_target` refuses.
fn usable(name: &str, class: &str) -> bool {
    !matches!(class, "Progman" | "WorkerW" | "Shell_TrayWnd")
        && !["ApplicationFrameHost", "WindowsTerminal", "TextInputHost"]
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name))
}

unsafe extern "system" fn collect(h: HWND, l: LPARAM) -> BOOL {
    // SAFETY: `l` is the Vec passed to EnumThreadWindows below, alive for the call.
    unsafe { &mut *(l.0 as *mut Vec<HWND>) }.push(h);
    BOOL(1)
}

/// The windows of the UI thread, this one.
fn mine() -> Vec<HWND> {
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: the callback only pushes into `all`, which outlives the call.
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(collect),
            LPARAM(&mut all as *mut Vec<HWND> as isize),
        );
    }
    all
}

/// Freefall's own windows never show in the frames it sends: the model would
/// read its own plan and buttons as part of the screen.
pub fn leave_out_of_capture() {
    for h in mine() {
        // SAFETY: windows of this thread; both calls only read or set a flag.
        unsafe {
            let mut now = 0u32;
            if IsWindowVisible(h).as_bool()
                && GetWindowDisplayAffinity(h, &mut now).is_ok()
                && now != WDA_EXCLUDEFROMCAPTURE.0
            {
                let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
            }
        }
    }
}

/// Keep the window off the screen while its first frame is drawn, or let it
/// show again. eframe shows it after that frame whatever it was asked; a
/// cloaked window does not flash, and a tiling window manager leaves it alone
/// instead of showing it again after it was hidden.
pub fn cloak(on: bool) {
    let value = BOOL::from(on);
    for h in mine() {
        if probe::title(h.0 as isize) == "Freefall" {
            // SAFETY: a window of this thread and a BOOL of the size given.
            unsafe {
                let _ = DwmSetWindowAttribute(h, DWMWA_CLOAK, (&raw const value).cast(), size_of::<BOOL>() as u32);
            }
        }
    }
}

/// Style, place and show the window called `title`, once; it is created
/// hidden. Clicking it leaves the focus where it is, and as a tool window it
/// stays out of Alt+Tab. Both are set before it shows, since a tiling window
/// manager decides then whether to resize it. `w` and `h` in points; it sits
/// at the bottom centre of the monitor with the pointer.
pub fn show_question(title: &str, w: f32, h: f32) {
    let quiet = (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize;
    for window in mine() {
        if probe::title(window.0 as isize) != title {
            continue;
        }
        // SAFETY: a window of this thread; the rest reads into locals of the
        // right size.
        unsafe {
            let style = GetWindowLongPtrW(window, GWL_EXSTYLE);
            if style & quiet == quiet {
                continue; // shown on an earlier frame
            }
            SetWindowLongPtrW(window, GWL_EXSTYLE, (style | quiet) & !(WS_EX_APPWINDOW.0 as isize));
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let monitor = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(monitor, &mut info);
            let (mut dpi, mut _y) = (96, 96);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut _y);
            let px = |v: f32| (v * dpi as f32 / 96.0).round() as i32;
            let r = info.rcWork;
            let _ = SetWindowPos(
                window,
                Some(HWND_TOPMOST),
                (r.left + r.right - px(w)) / 2,
                r.bottom - px(h + 24.0),
                px(w),
                px(h),
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            );
        }
    }
}

static ENGINE: OnceLock<Mutex<Sender<Cmd>>> = OnceLock::new();

/// Quit when Windows ends the session, or an installer that replaces this
/// program asks for it (Restart Manager sends the same messages). Closing the
/// window alone only hides it, and the installer would then end the program
/// by force, with a key perhaps still held down.
pub fn end_with_windows(engine: &Sender<Cmd>) {
    if ENGINE.set(Mutex::new(engine.clone())).is_err() {
        return; // done on an earlier frame
    }
    for h in mine() {
        if probe::title(h.0 as isize) == "Freefall" {
            // SAFETY: a window of this thread, and a procedure that lives as
            // long as the program.
            unsafe {
                let _ = SetWindowSubclass(h, Some(session_end), 1, 0);
            }
        }
    }
}

unsafe extern "system" fn session_end(h: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    match msg {
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION if w.0 != 0 => {
            if let Some(tx) = ENGINE.get().and_then(|m| m.lock().ok()) {
                let _ = tx.send(Cmd::Quit);
            }
            // Time to let go of held keys. The brain ends with this process.
            std::thread::sleep(Duration::from_millis(400));
            std::process::exit(0);
        }
        // SAFETY: passes the message on unchanged.
        _ => unsafe { DefSubclassProc(h, msg, w, l) },
    }
}
