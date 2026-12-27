//! Freefall for Windows: the desktop app. The engine (`engine.rs`) runs the
//! brain and the session on its own thread; this thread shows the window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg(windows)]

mod app;
mod engine;
mod guard;
mod look;
mod native;
mod plan;
mod providers;
mod speech;
mod state;

use std::sync::{Arc, OnceLock};

use eframe::egui;
use freefall_app_overlay::Overlay;
use freefall_app_platform::instance;
use freefall_app_platform::settings::Settings;

use crate::app::{App, Event, Parts};
use crate::engine::{Engine, Options};
use crate::state::Shared;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    // Development only: the fake desktop, default settings kept in memory, no
    // tray, no shortcuts and no saved keys.
    let isolated = cfg!(debug_assertions) && has("--isolated");
    if let Err(e) = run(isolated, has("--background")) {
        fail(&e);
    }
}

fn run(isolated: bool, background: bool) -> Result<(), String> {
    let slot: Arc<OnceLock<egui::Context>> = Default::default();
    let wake = app::wake(&slot);
    let events = app::events();
    let _instance = if isolated {
        None
    } else {
        let (tx, w) = (events.0.clone(), wake.clone());
        let show = Box::new(move || {
            let _ = tx.send(Event::Show);
            w();
        });
        match instance::claim(show)? {
            Some(i) => Some(i),
            None => return Ok(()), // the other one shows its window
        }
    };
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let python = engine::find_python(&exe)
        .ok_or("Freefall's brain is missing next to this program. Reinstall Freefall to put it back.")?;
    let settings = if isolated {
        Settings {
            onboarded: std::env::var_os("FREEFALL_ONBOARDED").is_some(),
            ..Settings::default()
        }
    } else {
        Settings::load()
    };
    let shared = Shared::new(wake);
    let overlay = Overlay::start();
    if let Err(e) = &overlay {
        shared.update(|s| s.note(format!("no companion: {e}")));
    }
    let overlay = overlay.ok();
    let options = Options {
        python: python.clone(),
        fake: isolated,
        brain_env: Vec::new(),
        consent_file: if isolated { None } else { engine::default_consent_file() },
    };
    let engine = Engine::start(options, shared.clone(), overlay.clone());
    let hidden = background && settings.onboarded;
    let parts = Parts {
        settings,
        shared,
        engine,
        overlay,
        python,
        events,
        hidden,
        isolated,
    };
    let icon = egui::IconData {
        rgba: look::icon_rgba(64),
        width: 64,
        height: 64,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Freefall")
            .with_inner_size([460.0, 640.0])
            .with_min_inner_size([400.0, 480.0])
            .with_icon(icon)
            .with_visible(!hidden),
        ..Default::default()
    };
    eframe::run_native(
        "Freefall",
        options,
        Box::new(move |cc| {
            let _ = slot.set(cc.egui_ctx.clone());
            Ok(Box::new(App::new(cc, parts)))
        }),
    )
    .map_err(|e| format!("Freefall cannot open its window: {e}"))
}

/// There is no console to print to.
fn fail(why: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::{HSTRING, w};
    eprintln!("{why}");
    // SAFETY: two NUL-terminated strings that outlive the call.
    unsafe { MessageBoxW(None, &HSTRING::from(why), w!("Freefall"), MB_OK | MB_ICONERROR) };
}
