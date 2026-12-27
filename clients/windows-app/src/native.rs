//! The few Win32 calls the window needs.

use freefall_windows::win::probe;
use windows::Win32::Foundation::{HWND, LPARAM, POINT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, GWL_EXSTYLE, GetCursorPos, GetWindowDisplayAffinity, GetWindowLongPtrW, IsWindowVisible,
    SetWindowDisplayAffinity, SetWindowLongPtrW, WDA_EXCLUDEFROMCAPTURE, WS_EX_NOACTIVATE,
};
use windows::core::BOOL;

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

/// Clicking the window called `title` leaves the focus where it is.
pub fn never_activate(title: &str) {
    for h in mine() {
        if probe::title(h.0 as isize) == title {
            // SAFETY: a window of this thread.
            unsafe {
                let style = GetWindowLongPtrW(h, GWL_EXSTYLE);
                let want = style | WS_EX_NOACTIVATE.0 as isize;
                if style != want {
                    SetWindowLongPtrW(h, GWL_EXSTYLE, want);
                }
            }
        }
    }
}

/// Where a window of this size (points) sits at the bottom centre of the
/// monitor with the pointer, in points.
pub fn bottom_center(w: f32, h: f32, scale: f32) -> Option<(f32, f32)> {
    let mut p = POINT::default();
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain reads into locals of the right size.
    unsafe {
        GetCursorPos(&mut p).ok()?;
        GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut info)
            .ok()
            .ok()?;
    }
    let r = info.rcWork;
    let x = (r.left + r.right) as f32 / 2.0 / scale - w / 2.0;
    Some((x, r.bottom as f32 / scale - h - 24.0))
}
