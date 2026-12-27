//! Global shortcuts. Windows tells about the press of a registered shortcut
//! but not about its release, so while talk is held its own keys are looked at
//! until one is up. No other key is ever read.

use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, HANDLE, LPARAM, WAIT_FAILED, WPARAM};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetThreadDesktop, GetUserObjectInformationW, HDESK,
    OpenInputDesktop, UOI_NAME,
};
use windows::Win32::System::Threading::{GetCurrentThreadId, INFINITE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    UnregisterHotKey, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_NOREMOVE, PM_REMOVE, PeekMessageW, PostThreadMessageW,
    QS_HOTKEY, QS_POSTMESSAGE, WM_HOTKEY, WM_QUIT,
};

use crate::shortcut::{Shortcut, parse};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// Open the command box.
    Open,
    TalkDown,
    TalkUp,
}

/// Shortcut text such as "Ctrl+Shift+Space".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyConfig {
    pub open: Option<String>,
    pub talk: Option<String>,
}

/// Registered global shortcuts; dropping it unregisters them.
///
/// Dropping while talk is held sends the TalkUp first, and waits for the sink,
/// so the sink must not wait for the thread that drops it.
pub struct Hotkeys {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

type Sink = Box<dyn Fn(HotkeyEvent) + Send>;
/// Whether the keys of a shortcut are still down; replaced in tests.
type Held = Box<dyn Fn(&Shortcut) -> bool + Send>;

const OPEN: i32 = 1;
const TALK: i32 = 2;
/// How often a held shortcut is looked at, in milliseconds.
const POLL: u32 = 10;

impl Hotkeys {
    /// Starts what can be registered; `.1` says which shortcut could not and why.
    pub fn start(
        config: &HotkeyConfig,
        sink: Box<dyn Fn(HotkeyEvent) + Send>,
    ) -> Result<(Hotkeys, Vec<String>), String> {
        Hotkeys::run(config, sink, Box::new(still_held))
    }

    fn run(config: &HotkeyConfig, sink: Sink, held: Held) -> Result<(Hotkeys, Vec<String>), String> {
        let (open, talk, mut problems) = plan(config);
        let (ready, started) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("freefall-hotkeys".into())
            .spawn(move || {
                let mut refused = Vec::new();
                // Shortcuts belong to the thread that registers them.
                let open = open.and_then(|s| Registered::new(OPEN, "open", s, &mut refused));
                let talk = talk.and_then(|s| Registered::new(TALK, "talk", s, &mut refused));
                let mut message = MSG::default();
                // SAFETY: `message` is writable. Looking for a message gives this
                // thread its queue, without which posting to it fails.
                let _ = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE) };
                // SAFETY: takes nothing and cannot fail.
                let id = unsafe { GetCurrentThreadId() };
                if ready.send((id, refused)).is_ok() {
                    listen(open.is_some(), talk.as_ref().map(|r| &r.shortcut), &sink, &held);
                }
            })
            .map_err(|e| format!("Shortcuts could not start: {e}"))?;
        let (thread_id, refused) = started.recv().map_err(|_| "Shortcuts could not start.".to_string())?;
        problems.extend(refused);
        Ok((
            Hotkeys {
                thread_id,
                thread: Some(thread),
            },
            problems,
        ))
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        let Some(thread) = self.thread.take() else { return };
        // The handle in `thread` keeps the id from being given to another thread.
        // SAFETY: posts a message without pointers.
        while unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_err()
            && !thread.is_finished()
        {
            // The queue is full; the thread is emptying it.
            thread::sleep(Duration::from_millis(5));
        }
        // A sink that drops the shortcuts runs on this very thread, which
        // cannot wait for itself.
        if thread.thread().id() != thread::current().id() {
            let _ = thread.join();
        }
    }
}

/// What to register, and what is wrong with the rest.
fn plan(config: &HotkeyConfig) -> (Option<Shortcut>, Option<Shortcut>, Vec<String>) {
    let mut problems = Vec::new();
    let mut read = |purpose: &str, text: &Option<String>| {
        parse(text.as_deref()?)
            .map_err(|why| problems.push(format!("The {purpose} shortcut is off. {why}")))
            .ok()
    };
    let open = read("open", &config.open);
    let mut talk = read("talk", &config.talk);
    if talk.is_some() && open == talk {
        problems.push("The talk shortcut is off. Talk and open need different shortcuts.".into());
        talk = None;
    }
    (open, talk, problems)
}

/// Whether talk is held. Every TalkDown gets exactly one TalkUp.
#[derive(Default)]
struct Talk {
    held: bool,
}

impl Talk {
    fn pressed(&mut self) -> Option<HotkeyEvent> {
        // A press while held means the release fell between two looks: the
        // recording simply goes on.
        (!std::mem::replace(&mut self.held, true)).then_some(HotkeyEvent::TalkDown)
    }

    fn released(&mut self) -> Option<HotkeyEvent> {
        std::mem::take(&mut self.held).then_some(HotkeyEvent::TalkUp)
    }
}

/// The shortcut thread, until it is told to quit.
fn listen(open: bool, talk_keys: Option<&Shortcut>, sink: &Sink, held: &Held) {
    let mut talk = Talk::default();
    let mut message = MSG::default();
    'running: loop {
        let wait = if talk.held { POLL } else { INFINITE };
        // SAFETY: waits for this thread's own messages, without any handles.
        let woken = unsafe { MsgWaitForMultipleObjectsEx(None, wait, QS_HOTKEY | QS_POSTMESSAGE, MWMO_INPUTAVAILABLE) };
        if woken == WAIT_FAILED {
            // Never seen; without this pause it would use a whole processor.
            thread::sleep(Duration::from_millis(u64::from(POLL)));
        }
        // SAFETY: `message` is writable, and only this thread's messages are taken.
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            match (message.message, message.wParam.0 as i32) {
                (WM_QUIT, _) => break 'running,
                (WM_HOTKEY, OPEN) if open => sink(HotkeyEvent::Open),
                (WM_HOTKEY, TALK) if talk_keys.is_some() => talk.pressed().into_iter().for_each(sink),
                _ => {}
            }
        }
        if talk.held && !talk_keys.is_some_and(held) {
            talk.released().into_iter().for_each(sink);
        }
    }
    talk.released().into_iter().for_each(sink);
}

/// A shortcut Windows reserved for this thread, until dropped.
struct Registered {
    id: i32,
    shortcut: Shortcut,
}

impl Registered {
    fn new(id: i32, purpose: &str, shortcut: Shortcut, refused: &mut Vec<String>) -> Option<Registered> {
        // MOD_NOREPEAT: holding the keys down is one press.
        // SAFETY: no window and no pointers; `drop` undoes it on this thread.
        match unsafe { RegisterHotKey(None, id, modifiers(&shortcut) | MOD_NOREPEAT, u32::from(shortcut.key)) } {
            Ok(()) => Some(Registered { id, shortcut }),
            Err(e) if e.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult() => {
                refused.push(format!(
                    "The {purpose} shortcut is off. Another program already uses {shortcut}: close it, or choose \
                     another shortcut."
                ));
                None
            }
            Err(e) => {
                refused.push(format!(
                    "The {purpose} shortcut is off. Windows refused {shortcut}: {e}"
                ));
                None
            }
        }
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        // SAFETY: undoes the registration `new` made on this thread.
        let _ = unsafe { UnregisterHotKey(None, self.id) };
    }
}

fn modifiers(shortcut: &Shortcut) -> HOT_KEY_MODIFIERS {
    [
        (shortcut.win, MOD_WIN),
        (shortcut.ctrl, MOD_CONTROL),
        (shortcut.alt, MOD_ALT),
        (shortcut.shift, MOD_SHIFT),
    ]
    .into_iter()
    .filter(|(held, _)| *held)
    .fold(HOT_KEY_MODIFIERS(0), |all, (_, one)| all | one)
}

fn still_held(shortcut: &Shortcut) -> bool {
    keys_down(shortcut, down) && desktop_is_ours()
}

/// Whether the key and all modifiers of the shortcut are down.
fn keys_down(shortcut: &Shortcut, down: impl Fn(u16) -> bool) -> bool {
    down(shortcut.key)
        && (!shortcut.win || down(VK_LWIN.0) || down(VK_RWIN.0))
        && (!shortcut.ctrl || down(VK_CONTROL.0))
        && (!shortcut.alt || down(VK_MENU.0))
        && (!shortcut.shift || down(VK_SHIFT.0))
}

fn down(key: u16) -> bool {
    // SAFETY: takes a key code only. The sign bit says the key is down now.
    unsafe { GetAsyncKeyState(i32::from(key)) < 0 }
}

/// False on the lock screen, the Ctrl+Alt+Del screen and an administrator
/// prompt: they have a desktop of their own, and a key released there is
/// never seen here.
fn desktop_is_ours() -> bool {
    // SAFETY: takes no pointers; the handle is closed below.
    let Ok(current) = (unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }) else {
        // Those desktops are closed to normal programs.
        return false;
    };
    // SAFETY: the calling thread always has a desktop; its handle is not to be closed.
    let own = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
    let same = own.is_ok_and(|own| desktop_name(own).is_some_and(|name| desktop_name(current) == Some(name)));
    // SAFETY: opened above and not used after this.
    let _ = unsafe { CloseDesktop(current) };
    same
}

fn desktop_name(desktop: HDESK) -> Option<Vec<u16>> {
    let mut name = [0u16; 256];
    // SAFETY: `name` is writable for the size given and the handle is open.
    unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            size_of_val(&name) as u32,
            None,
        )
    }
    .ok()?;
    Some(name.into_iter().take_while(|&c| c != 0).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use HotkeyEvent::{Open, TalkDown, TalkUp};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Receiver;

    fn config(open: &str, talk: &str) -> HotkeyConfig {
        let text = |s: &str| (!s.is_empty()).then(|| s.to_string());
        HotkeyConfig {
            open: text(open),
            talk: text(talk),
        }
    }

    fn sink() -> (Receiver<HotkeyEvent>, Sink) {
        let (events, seen) = mpsc::channel();
        (seen, Box::new(move |e| events.send(e).unwrap_or_default()))
    }

    /// The message Windows sends for a press, to our own thread only: no key
    /// is pressed for it.
    fn press(hotkeys: &Hotkeys, id: i32) {
        // SAFETY: posts a message without pointers.
        unsafe { PostThreadMessageW(hotkeys.thread_id, WM_HOTKEY, WPARAM(id as usize), LPARAM(0)) }.unwrap();
    }

    fn next(seen: &Receiver<HotkeyEvent>) -> Option<HotkeyEvent> {
        seen.recv_timeout(Duration::from_secs(2)).ok()
    }

    #[test]
    fn every_down_gets_one_up() {
        let mut talk = Talk::default();
        assert_eq!(talk.released(), None);
        assert_eq!(talk.pressed(), Some(TalkDown));
        assert_eq!(talk.pressed(), None);
        assert_eq!(talk.released(), Some(TalkUp));
        assert_eq!(talk.released(), None);
        assert_eq!(talk.pressed(), Some(TalkDown));
    }

    #[test]
    fn releasing_any_key_of_the_shortcut_ends_it() {
        let shortcut = parse("win+ctrl+alt+shift+k").unwrap();
        let all = [0x4B, VK_RWIN.0, VK_CONTROL.0, VK_MENU.0, VK_SHIFT.0];
        assert!(keys_down(&shortcut, |k| all.contains(&k)));
        for released in all {
            assert!(!keys_down(&shortcut, |k| k != released && all.contains(&k)));
        }
    }

    #[test]
    fn only_the_keys_of_the_shortcut_are_read() {
        let read = std::cell::RefCell::new(Vec::new());
        keys_down(&parse("ctrl+space").unwrap(), |k| {
            read.borrow_mut().push(k);
            true
        });
        assert_eq!(read.into_inner(), [0x20, VK_CONTROL.0]);
    }

    #[test]
    fn a_bad_shortcut_does_not_stop_the_other() {
        let (open, talk, problems) = plan(&config("esc", "ctrl+space"));
        assert_eq!((open, talk.unwrap().to_string()), (None, "Ctrl+Space".to_string()));
        assert!(problems[0].starts_with("The open shortcut is off. Esc"));
        let (open, talk, problems) = plan(&config("ctrl+f9", "Ctrl + F9"));
        assert!(open.is_some() && talk.is_none() && problems.len() == 1);
        assert_eq!(plan(&config("", "")), (None, None, Vec::new()));
    }

    #[test]
    fn presses_reach_the_sink_and_a_hold_ends_on_release() {
        let (seen, sink) = sink();
        let keys = Arc::new(AtomicBool::new(true));
        let held = Box::new({
            let keys = keys.clone();
            move |_: &Shortcut| keys.load(Ordering::SeqCst)
        });
        let config = config("win+ctrl+alt+shift+f19", "win+ctrl+alt+shift+f20");
        let (hotkeys, problems) = Hotkeys::run(&config, sink, held).unwrap();
        assert_eq!(problems, Vec::<String>::new());
        press(&hotkeys, OPEN);
        assert_eq!(next(&seen), Some(Open));
        press(&hotkeys, TALK);
        assert_eq!(next(&seen), Some(TalkDown));
        assert!(seen.recv_timeout(Duration::from_millis(100)).is_err(), "still held");
        keys.store(false, Ordering::SeqCst);
        assert_eq!(next(&seen), Some(TalkUp));

        keys.store(true, Ordering::SeqCst);
        press(&hotkeys, TALK);
        assert_eq!(next(&seen), Some(TalkDown));
        drop(hotkeys);
        assert_eq!(seen.iter().collect::<Vec<_>>(), [TalkUp], "dropped while held");
    }

    #[test]
    fn keys_that_are_not_down_end_a_hold_at_once() {
        let (seen, sink) = sink();
        let (hotkeys, _) = Hotkeys::start(&config("", "win+ctrl+alt+shift+f21"), sink).unwrap();
        press(&hotkeys, TALK);
        assert_eq!((next(&seen), next(&seen)), (Some(TalkDown), Some(TalkUp)));
        drop(hotkeys);
        assert_eq!(seen.iter().count(), 0);
    }

    #[test]
    fn a_shortcut_in_use_is_reported_and_free_again_after_dropping() {
        let taken = config("", "win+ctrl+alt+shift+f22");
        let (first, problems) = Hotkeys::start(&taken, sink().1).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        let both = config("win+ctrl+alt+shift+f23", "win+ctrl+alt+shift+f22");
        let (seen, second_sink) = sink();
        let (second, problems) = Hotkeys::start(&both, second_sink).unwrap();
        assert_eq!(problems.len(), 1);
        assert!(
            problems[0].contains("Another program already uses Win+Ctrl+Alt+Shift+F22"),
            "{problems:?}"
        );
        press(&second, OPEN);
        assert_eq!(next(&seen), Some(Open), "the other one works");
        drop((first, second));
        let (_again, problems) = Hotkeys::start(&taken, sink().1).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
    }

    #[test]
    #[ignore = "needs a person: hold and release Ctrl+Alt+Shift+F11 within ten seconds"]
    fn live_hold() {
        let (seen, sink) = sink();
        let (_hotkeys, problems) = Hotkeys::start(&config("", "ctrl+alt+shift+f11"), sink).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        let wait = Duration::from_secs(10);
        assert_eq!(seen.recv_timeout(wait), Ok(TalkDown));
        assert_eq!(seen.recv_timeout(wait), Ok(TalkUp));
    }
}
