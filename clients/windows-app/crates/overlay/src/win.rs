//! The Win32 part: the thread, its windows, the displays and the pointer.

use std::cell::Cell;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::{Arc, Once, mpsc};
use std::time::Duration;

use tiny_skia::PixmapMut;
use windows::Win32::Foundation::{COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_LOCATIONCHANGE, GetCursorPos,
    HTTRANSPARENT, HWND_TOPMOST, MA_NOACTIVATE, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, OBJID_CURSOR,
    PM_REMOVE, PeekMessageW, QS_ALLINPUT, RegisterClassExW, SPI_GETCLIENTAREAANIMATION, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSENDCHANGING, SWP_NOSIZE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, SystemParametersInfoW, ULW_ALPHA, UpdateLayeredWindow,
    WDA_EXCLUDEFROMCAPTURE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_CLOSE, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WM_SETTINGCHANGE, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::Shared;
use crate::buddy::Next;
use crate::gdi::{Surface, Text};
use crate::geometry::{Pt, Rect, Screen, desktop, pt, rect, screen_at};
use crate::render::{Canvas, buddy_bounds, with_shadow};
use crate::theme;

const CLASS: PCWSTR = w!("FreefallOverlay");
/// The fastest it paints. Displays above 100 Hz show some frames twice.
const FRAME: Duration = Duration::from_millis(9);
/// How often it looks for the pointer when Windows does not say it moved.
const POLL: f64 = 0.25;

/// An auto-reset event: any thread sets it, the overlay's thread waits on it.
pub struct Signal(OwnedHandle);

impl Signal {
    pub fn new() -> Result<Signal, String> {
        // SAFETY: a new, unnamed event; OwnedHandle closes it, once.
        unsafe {
            let h = CreateEventW(None, false, false, None).map_err(|e| format!("overlay: no event: {e}"))?;
            Ok(Signal(OwnedHandle::from_raw_handle(h.0)))
        }
    }
    fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }
    pub fn set(&self) {
        // SAFETY: the handle is open as long as `self`.
        let _ = unsafe { SetEvent(self.handle()) };
    }
}

/// Physical pixels on this thread until dropped, whatever the process or
/// the thread that calls in uses.
struct RealPixels(DPI_AWARENESS_CONTEXT);

impl RealPixels {
    fn new() -> RealPixels {
        // SAFETY: only changes this thread; `drop` puts it back.
        RealPixels(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for RealPixels {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: the context this thread had before.
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

/// None while another desktop has it (the lock screen, a UAC prompt).
pub fn pointer() -> Option<Pt> {
    let _real = RealPixels::new();
    let mut p = POINT::default();
    // SAFETY: `p` outlives the call.
    unsafe { GetCursorPos(&mut p) }.ok()?;
    Some(pt(p.x as f64, p.y as f64))
}

pub fn screens() -> Vec<Screen> {
    unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mut dpi, mut dpi_y) = (96u32, 96u32);
        // SAFETY: `out` is the Vec below, which outlives the enumeration
        // and is used by nothing else meanwhile; the rest is local.
        unsafe {
            let out = &mut *(out.0 as *mut Vec<Screen>);
            if GetMonitorInfoW(m, &mut info).as_bool() {
                let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
                let area = |r: RECT| {
                    rect(
                        r.left as f64,
                        r.top as f64,
                        (r.right - r.left) as f64,
                        (r.bottom - r.top) as f64,
                    )
                };
                out.push(Screen {
                    bounds: area(info.rcMonitor),
                    work: area(info.rcWork),
                    scale: dpi.max(96) as f64 / 96.0,
                });
            }
        }
        true.into()
    }
    let _real = RealPixels::new();
    let mut out: Vec<Screen> = vec![];
    // SAFETY: the callback only runs during this call, on this thread.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut out as isize));
    }
    out
}

/// Settings > Accessibility > Visual effects > Animation effects is off.
pub fn animation_off() -> bool {
    let mut on = BOOL(1);
    // SAFETY: this action writes one BOOL.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut on).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && !on.as_bool()
}

/// Apps are set to dark.
fn dark() -> bool {
    let (mut light, mut size) = (1u32, 4u32);
    // SAFETY: a DWORD value into a u32; `size` says how large it is.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut light).cast()),
            Some(&mut size),
        )
    };
    read.is_ok() && light == 0
}

thread_local! {
    /// Set by the callbacks below, which Windows runs on the overlay's own
    /// thread while it reads messages.
    static POINTER_MOVED: Cell<bool> = const { Cell::new(false) };
    static SETTINGS_CHANGED: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // These windows end with the thread, not on request; and they place
        // themselves in physical pixels, so no DPI resize either.
        WM_CLOSE => LRESULT(0),
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_DPICHANGED => {
            SETTINGS_CHANGED.set(true);
            LRESULT(0)
        }
        // SAFETY: the arguments Windows passed in.
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, _: u32, _: HWND, object: i32, _: i32, _: u32, _: u32) {
    if object == OBJID_CURSOR.0 {
        POINTER_MOVED.set(true);
    }
}

/// Tells when the pointer moved, without a poll and without sitting in the
/// way of the user's input as a mouse hook would.
struct PointerWatch(HWINEVENTHOOK);

impl PointerWatch {
    fn new() -> Option<PointerWatch> {
        // SAFETY: an out-of-context hook: the callback runs on this thread,
        // which reads messages until after the hook is removed in `drop`.
        let h = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(on_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        (!h.is_invalid()).then_some(PointerWatch(h))
    }
}

impl Drop for PointerWatch {
    fn drop(&mut self) {
        // SAFETY: our hook, removed once, on the thread that set it.
        let _ = unsafe { UnhookWinEvent(self.0) };
    }
}

/// One layered window, hidden until it has something to show.
struct Window {
    hwnd: HWND,
    shown: bool,
    rect: Rect,
    alpha: u8,
    /// Names what is on the bitmap; None: it is different every frame.
    key: Option<u64>,
    /// The painted bitmap. Windows keeps its own copy, so this is dropped
    /// once a drawing stands still: a full-screen box would hold 8 to 33 MB.
    surface: Option<Surface>,
}

/// Said once: every window of ours would fail the same way.
static CAPTURED: Once = Once::new();

impl Window {
    fn new(instance: HINSTANCE) -> Result<Window, String> {
        // SAFETY: the class is registered; the window belongs to this
        // thread and is destroyed in `drop`, on it.
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                w!("Freefall overlay"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )
            .map_err(|e| format!("overlay: no window: {e}"))?;
            if let Err(e) = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
                CAPTURED.call_once(|| {
                    eprintln!("overlay: cannot be left out of screen capture, so screenshots show it: {e}");
                });
            }
            Ok(Window {
                hwnd,
                shown: false,
                rect: Rect::default(),
                alpha: 0,
                key: None,
                surface: None,
            })
        }
    }

    fn hide(&mut self) {
        if self.shown {
            // SAFETY: our window.
            let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        }
        self.shown = false;
        self.surface = None;
        self.key = None;
    }

    /// On top of the other topmost windows, without taking the focus.
    fn raise(&self) {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOSENDCHANGING;
        // SAFETY: our window.
        let _ = unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags) };
    }

    /// Show `r` (whole pixels) of the desktop, painted by `paint` unless the
    /// bitmap already has `key` on it. `still`: nothing here will change soon.
    /// True when the window was hidden before.
    fn show(
        &mut self,
        r: Rect,
        alpha: f64,
        key: Option<u64>,
        still: bool,
        paint: &mut dyn FnMut(&mut Canvas),
        text: &Text,
    ) -> bool {
        let alpha = (alpha * 255.0).round() as u8;
        if alpha == 0 {
            self.hide();
            return false;
        }
        let same = key.is_some() && key == self.key && (r.w, r.h) == (self.rect.w, self.rect.h);
        if self.shown && same && r == self.rect && alpha == self.alpha {
            if still {
                self.surface = None;
            }
            return false;
        }
        if !same || self.surface.is_none() {
            let (w, h) = (r.w as i32, r.h as i32);
            self.surface = Surface::new(w, h);
            let Some(s) = self.surface.as_mut() else {
                return false; // out of memory: leave what is there
            };
            if let Some(pixels) = PixmapMut::from_bytes(s.pixels(), w as u32, h as u32) {
                paint(&mut Canvas {
                    pixels,
                    origin: pt(r.x, r.y),
                    blue_first: true,
                    text,
                });
            }
        }
        let Some(s) = &self.surface else { return false };
        let at = POINT {
            x: r.x as i32,
            y: r.y as i32,
        };
        let size = SIZE {
            cx: s.width,
            cy: s.height,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: every pointer is to a local that outlives the call, and
        // the bitmap is premultiplied BGRA of exactly `size`.
        let updated = unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&at),
                Some(&size),
                Some(s.dc()),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        };
        if updated.is_err() {
            // Not now (a locked session): paint it again next time.
            self.key = None;
            return false;
        }
        (self.rect, self.alpha, self.key) = (r, alpha, key);
        if still {
            self.surface = None;
        }
        let new = !self.shown;
        if new {
            self.shown = true;
            // SAFETY: our window; shown without activating it.
            let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
        }
        new
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: made by this thread and destroyed once.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

fn register() -> Result<HINSTANCE, String> {
    static ONCE: Once = Once::new();
    // SAFETY: the class name and the procedure are static; the module is this
    // program's own and stays loaded.
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None).map_err(|e| format!("overlay: {e}"))?.into();
        ONCE.call_once(|| {
            // A failure shows when the first window is made.
            RegisterClassExW(&WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: CLASS,
                ..Default::default()
            });
        });
        Ok(instance)
    }
}

/// The companion's windows (always there, hidden or not) and one per drawing.
struct Windows {
    instance: HINSTANCE,
    drop: Window,
    pill: Window,
    bubble: Window,
    drawings: Vec<(u64, Window)>,
    text: Text,
    dark: bool,
    raised: u64,
}

/// Start the thread; Err when it cannot make its windows.
pub fn spawn(shared: Arc<Shared>) -> Result<(), String> {
    let (ready, started) = mpsc::channel();
    std::thread::Builder::new()
        .name("freefall-overlay".into())
        .spawn(move || {
            let _real = RealPixels::new();
            match Windows::new() {
                Ok(mut w) => {
                    let _ = ready.send(Ok(()));
                    w.run(&shared);
                }
                Err(e) => {
                    let _ = ready.send(Err(e));
                }
            }
        })
        .map_err(|e| format!("overlay: no thread: {e}"))?;
    started
        .recv()
        .unwrap_or_else(|_| Err("overlay: its thread ended".into()))
}

impl Windows {
    fn new() -> Result<Windows, String> {
        let instance = register()?;
        Ok(Windows {
            instance,
            drop: Window::new(instance)?,
            pill: Window::new(instance)?,
            bubble: Window::new(instance)?,
            drawings: vec![],
            text: Text::new(),
            dark: dark(),
            raised: 0,
        })
    }

    fn run(&mut self, shared: &Shared) {
        let mut watch: Option<PointerWatch> = None;
        let mut last = Pt::default();
        loop {
            if SETTINGS_CHANGED.take() {
                self.settings(shared);
            }
            POINTER_MOVED.set(false);
            let pointer = pointer().unwrap_or(last);
            last = pointer;
            let now = shared.now();
            // Decide under the lock, paint after it.
            let (buddy, items, screens, mut next) = {
                let mut stage = shared.stage();
                let s = &mut *stage;
                if s.quit {
                    return;
                }
                s.buddy.step(now, pointer, &s.screens);
                s.board.expire(now);
                let mut next = s.buddy.next(now);
                for t in s.board.items().iter().filter_map(|i| i.next_change(now)) {
                    next = next.sooner(if t <= now { Next::Frame } else { Next::At(t) });
                }
                (s.buddy.clone(), s.board.items().to_vec(), s.screens.clone(), next)
            };
            if !buddy.visible {
                watch = None;
            } else if watch.is_none() {
                watch = PointerWatch::new();
                if watch.is_none() {
                    next = next.sooner(Next::At(now + POLL));
                }
            }
            self.show(&buddy, &items, &screens, now);
            if !self.wait(shared, next, buddy.follows(now)) {
                return;
            }
        }
    }

    /// The displays, the theme or the animation setting changed.
    fn settings(&mut self, shared: &Shared) {
        let (screens, still) = (screens(), animation_off());
        self.dark = dark();
        let mut s = shared.stage();
        s.buddy.still = still;
        // None for a moment while displays are switched: keep the old ones.
        if !screens.is_empty() && screens != s.screens {
            s.board.keep_on(&screens);
            s.screens = screens;
        }
    }

    fn show(&mut self, buddy: &crate::buddy::Buddy, items: &[Arc<crate::draw::Item>], screens: &[Screen], now: f64) {
        let palette = theme::palette(self.dark);
        let all = desktop(screens);
        let text = &self.text;
        let mut raise = buddy.raised != self.raised;
        self.raised = buddy.raised;

        self.drawings.retain(|(key, _)| items.iter().any(|i| i.key == *key));
        for i in items {
            let n = match self.drawings.iter().position(|(key, _)| *key == i.key) {
                Some(n) => n,
                None => match Window::new(self.instance) {
                    Ok(w) => {
                        self.drawings.push((i.key, w));
                        self.drawings.len() - 1
                    }
                    Err(_) => continue,
                },
            };
            let window = &mut self.drawings[n].1;
            let Some(r) = i.paint.intersection(&all) else {
                window.hide();
                continue;
            };
            let still = i.next_change(now) != Some(now);
            // Drawn: one picture until the end, fading included.
            let done = buddy.still || i.progress(now, false) >= 1.0;
            let key = done.then_some(u64::from(self.dark));
            raise |= window.show(
                r,
                i.opacity(now, buddy.still),
                key,
                still,
                &mut |c| c.drawing(i, now, buddy.still, palette),
                text,
            );
        }

        let s = screen_at(screens, buddy.pose.tip).scale;
        match buddy_bounds(buddy, now, s).intersection(&all).filter(|_| buddy.visible) {
            Some(r) => {
                raise |= self
                    .drop
                    .show(r, 1.0, None, false, &mut |c| c.buddy(buddy, now, s, palette), text);
            }
            None => self.drop.hide(),
        }
        match buddy.pill(now, screens, text) {
            Some(l) => {
                let r = with_shadow(&l.rect, l.scale);
                // Moving along with the Drop is the same picture elsewhere.
                let live = l.shimmer.is_some() || l.dot < 1.0;
                let at = pt(r.x, r.y);
                let key = (!live).then(|| hash(&(&l.text, l.state as u8, l.font, self.dark)));
                raise |= self.pill.show(
                    r,
                    1.0,
                    key,
                    false,
                    &mut |c| {
                        c.origin = at;
                        c.pill(&l, palette)
                    },
                    text,
                );
            }
            None => self.pill.hide(),
        }
        match buddy.bubble(now, screens, text) {
            Some(l) => {
                let r = with_shadow(&l.rect, l.scale);
                let shown = l.shown.min(l.lines.iter().map(|l| l.chars().count()).sum());
                let key = hash(&(&l.lines, shown, l.tail_left, l.tail_y.round() as i64, l.font, self.dark));
                raise |= self
                    .bubble
                    .show(r, l.opacity, Some(key), false, &mut |c| c.bubble(&l, palette), text);
            }
            None => self.bubble.hide(),
        }
        if raise {
            // Drawings below, in the order they were made; then the companion.
            let companion = [&self.pill, &self.bubble, &self.drop];
            for w in self.drawings.iter().map(|(_, w)| w).chain(companion) {
                if w.shown {
                    w.raise();
                }
            }
        }
    }

    /// Wait until there is something to do. False: the wait itself failed.
    fn wait(&self, shared: &Shared, next: Next, follows: bool) -> bool {
        if next == Next::Frame {
            // The compositor's own clock: one new picture for each it shows.
            let begun = std::time::Instant::now();
            while begun.elapsed() < FRAME {
                // SAFETY: a plain call.
                let flushed = unsafe { DwmFlush() };
                // Without a display to wait for (asleep, a locked session)
                // it returns at once, or fails.
                if flushed.is_err() || begun.elapsed() < Duration::from_millis(2) {
                    std::thread::sleep(FRAME);
                }
            }
            read_messages();
            return true;
        }
        loop {
            let ms = match next {
                Next::At(t) => ((t - shared.now()).max(0.0) * 1000.0).ceil().min(3.6e6) as u32,
                _ => u32::MAX, // INFINITE
            };
            // SAFETY: the event is open as long as `shared`.
            let woke = unsafe {
                MsgWaitForMultipleObjectsEx(Some(&[shared.wake.handle()]), ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
            };
            read_messages();
            match woke.0 {
                // A message. Windows of every program report that they moved;
                // only the pointer moving (and only while it is followed) and
                // changed settings are of interest here.
                1 => {
                    if SETTINGS_CHANGED.get() || (follows && POINTER_MOVED.get()) {
                        return true;
                    }
                }
                u32::MAX => return false, // WAIT_FAILED
                _ => return true,         // the event, or it is time
            }
        }
    }
}

fn read_messages() {
    let mut m = MSG::default();
    // SAFETY: `m` outlives both calls; messages go to this thread's windows
    // and to the pointer watch's callback.
    unsafe {
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&m);
        }
    }
}

fn hash(v: &impl std::hash::Hash) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only watches the pointer; it proves something when the person at this
    /// desktop happens to move it.
    #[test]
    #[ignore = "watches the pointer for 40 seconds"]
    fn windows_says_when_the_pointer_moves() {
        let _watch = PointerWatch::new().expect("no hook");
        let (mut last, mut moved, mut told) = (pointer(), 0, 0);
        for _ in 0..400 {
            std::thread::sleep(Duration::from_millis(100));
            read_messages();
            let (now, said) = (pointer(), POINTER_MOVED.take());
            moved += i32::from(now != last);
            told += i32::from(now != last && said);
            last = now;
        }
        println!("the pointer moved in {moved} of 400 looks; Windows said so in {told}");
        // One may fall between the message and the look.
        assert!(told >= moved - 2);
    }
}
