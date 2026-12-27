//! One Freefall per user session.
//!
//! A named mutex says that a Freefall runs; a named event asks it to show its
//! window. Both are in the `Local\` namespace, so two people signed in to the
//! same PC each have their own Freefall.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_EVENT, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{CreateEventW, CreateMutexW, INFINITE, SetEvent, WaitForMultipleObjects};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::{HRESULT, HSTRING, PCWSTR};

const NAME: &str = r"Local\Freefall.App";

/// Keep it for as long as the app runs: dropping it lets the next launch be the first.
#[must_use = "dropping it lets another Freefall start"]
pub struct Instance {
    mutex: Option<OwnedHandle>,
    stop: OwnedHandle,
    waiter: Option<JoinHandle<()>>,
}

/// None: another Freefall already runs, and it was asked to show its window.
/// `on_show` runs, on another thread, when a later launch asks this one to.
pub fn claim(on_show: Box<dyn Fn() + Send>) -> Result<Option<Instance>, String> {
    claim_named(NAME, on_show)
}

fn claim_named(name: &str, on_show: Box<dyn Fn() + Send>) -> Result<Option<Instance>, String> {
    // The event before the mutex: once the mutex says a Freefall runs, there
    // is always an event to signal, and a signal waits there until it is read.
    let show = event(Some(&format!("{name}.Show")))?;
    // SAFETY: the name outlives the call. The last error is read right after
    // it, before anything else can change it.
    let (mutex, existed) = unsafe {
        let m = CreateMutexW(None, false, &HSTRING::from(format!("{name}.Running")));
        (m, GetLastError() == ERROR_ALREADY_EXISTS)
    };
    let mutex = own(mutex.map_err(failed)?);
    if existed {
        // Windows lets only the program the user just started come to the
        // front. Hand that on, or the first Freefall could only flash its button.
        // SAFETY: no pointers; `show` is an open event.
        return unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            SetEvent(handle(&show))
        }
        .map(|()| None)
        .map_err(failed);
    }
    let stop = event(None)?;
    let stopped = stop.try_clone().map_err(|e| format!("cannot start Freefall: {e}"))?;
    let waiter = std::thread::Builder::new()
        .name("freefall-show".into())
        .spawn(move || {
            const SHOW: WAIT_EVENT = WAIT_EVENT(WAIT_OBJECT_0.0 + 1);
            // SAFETY: this thread owns both handles for as long as it waits.
            while unsafe { WaitForMultipleObjects(&[handle(&stopped), handle(&show)], false, INFINITE) } == SHOW {
                on_show();
            }
        })
        .map_err(|e| format!("cannot start Freefall: {e}"))?;
    Ok(Some(Instance {
        mutex: Some(mutex),
        stop,
        waiter: Some(waiter),
    }))
}

impl Drop for Instance {
    fn drop(&mut self) {
        // The mutex first: a launch from here on is a first launch.
        self.mutex = None;
        // SAFETY: an open event.
        let told = unsafe { SetEvent(handle(&self.stop)) };
        // Dropped from inside `on_show`, the thread cannot wait for itself; it
        // ends when `on_show` returns.
        if let Some(w) = self
            .waiter
            .take()
            .filter(|w| told.is_ok() && w.thread().id() != std::thread::current().id())
        {
            let _ = w.join();
        }
    }
}

/// An event that one waiter's wake-up resets.
fn event(name: Option<&str>) -> Result<OwnedHandle, String> {
    let name = name.map(HSTRING::from);
    let name = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
    // SAFETY: `name` is null or a zero-terminated string that outlives the call.
    unsafe { CreateEventW(None, false, false, name) }
        .map(own)
        .map_err(failed)
}

fn failed(e: windows::core::Error) -> String {
    if e.code() == HRESULT::from(ERROR_ACCESS_DENIED) {
        // A Freefall started as administrator: Windows keeps this one out.
        "another Freefall is running as administrator: close it first".into()
    } else {
        format!("cannot start Freefall: {e}")
    }
}

fn own(h: HANDLE) -> OwnedHandle {
    // SAFETY: a handle Windows just created for us, closed nowhere else.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}

fn handle(h: &OwnedHandle) -> HANDLE {
    HANDLE(h.as_raw_handle())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::time::Duration;

    #[test]
    fn a_second_launch_asks_the_first_to_show_and_gets_none() {
        let name = format!(r"Local\Freefall.Test.{}", crate::test_util::unique());
        let never = || Box::new(|| panic!("only the first launch shows"));
        let (tx, rx) = channel();
        let first = claim_named(&name, Box::new(move || tx.send(()).unwrap()))
            .unwrap()
            .expect("nobody runs");
        for _ in 0..2 {
            assert!(claim_named(&name, never()).unwrap().is_none());
            rx.recv_timeout(Duration::from_secs(10))
                .expect("the first launch is told");
        }
        drop(first);
        // The thread is gone (it owned the sender), and so is the claim.
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)),
            Err(RecvTimeoutError::Disconnected)
        );
        assert!(claim_named(&name, never()).unwrap().is_some());
    }

    #[test]
    fn it_can_be_dropped_from_inside_on_show() {
        use std::sync::{Arc, Mutex};
        let name = format!(r"Local\Freefall.Test.{}", crate::test_util::unique());
        let slot: Arc<Mutex<Option<Instance>>> = Default::default();
        let (tx, rx) = channel();
        let inner = slot.clone();
        let quit = move || {
            drop(inner.lock().unwrap().take());
            tx.send(()).unwrap();
        };
        *slot.lock().unwrap() = claim_named(&name, Box::new(quit)).unwrap();
        assert!(claim_named(&name, Box::new(|| {})).unwrap().is_none());
        rx.recv_timeout(Duration::from_secs(10)).expect("no deadlock");
        assert!(slot.lock().unwrap().is_none());
    }
}
