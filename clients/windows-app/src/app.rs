//! The window, the tray icon and what connects them to the engine.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Key, RichText, ScrollArea, TextEdit, Ui, ViewportBuilder, ViewportCommand, ViewportId, vec2};
use freefall_app_overlay::{BuddyState, Overlay};
use freefall_app_platform::settings::Settings;
use freefall_app_platform::{secrets, startup};
use freefall_app_voice::{HotkeyConfig, HotkeyEvent, Hotkeys, Mic, Speaker, check_shortcut, microphones};
use freefall_client_core::protocol::Mode;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::engine::{Cmd, Config, Engine};
use crate::look::{self, card, palette, primary, segments, small, strong};
use crate::native;
use crate::plan::{CodexPlan, Plan};
use crate::providers::{self, PROVIDERS};
use crate::speech::SpeechModel;
use crate::state::{Confirm, Connection, Outcome, Shared, State, Task};

/// What other threads ask of the window.
pub enum Event {
    Show,
    Hotkey(HotkeyEvent),
    Menu(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Setup(u8),
    Home,
    Settings,
    Activity,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Model,
    Voice,
    General,
    Privacy,
}

pub struct Parts {
    pub settings: Settings,
    pub shared: Shared,
    pub engine: Engine,
    pub overlay: Option<Overlay>,
    pub python: std::path::PathBuf,
    pub events: (Sender<Event>, Receiver<Event>),
    pub hidden: bool,
    /// Development: never touch the tray, shortcuts or saved settings.
    pub isolated: bool,
}

pub struct App {
    settings: Settings,
    shared: Shared,
    overlay: Option<Overlay>,
    engine: Engine,
    events: Receiver<Event>,
    tx: Sender<Event>,
    view: View,
    page: Page,
    input: String,
    focus_input: bool,
    key_drafts: BTreeMap<&'static str, String>,
    saved_keys: BTreeMap<&'static str, bool>,
    error: Option<String>,
    ask_drive: bool,
    apps: Vec<native::AppWindow>,
    mics: Vec<String>,
    mic: Option<Mic>,
    speaker: Option<Speaker>,
    /// The task whose replies were read aloud, and how many.
    spoken: (Option<Instant>, usize),
    talk_ended: u64,
    /// Frames drawn so far.
    frames: u32,
    speech: SpeechModel,
    codex: CodexPlan,
    hotkeys: Option<Hotkeys>,
    hotkey_notes: Vec<String>,
    shortcut_drafts: [String; 2],
    startup: bool,
    tray: Option<TrayIcon>,
    visible: bool,
    /// Hidden by this app while Drive acts.
    hidden_for_drive: bool,
    quitting: bool,
    isolated: bool,
    #[cfg(debug_assertions)]
    shots: Shots,
}

const MODES: [(Mode, &str, &str); 4] = [
    (
        Mode::DryRun,
        "Dry-run",
        "Plans and points. Nothing is clicked, typed or opened.",
    ),
    (
        Mode::Guide,
        "Guide",
        "Explains, points and draws. It never acts for you.",
    ),
    (
        Mode::Background,
        "Background",
        "Works inside the app you choose. Your pointer stays put.",
    ),
    (
        Mode::Drive,
        "Drive",
        "Uses your real mouse and keyboard. Move the mouse to take over, press Esc twice to stop.",
    ),
];

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, parts: Parts) -> App {
        look::install(&cc.egui_ctx);
        if parts.hidden {
            native::cloak(true);
        }
        let (tx, events) = parts.events;
        let mut app = App {
            view: if parts.settings.onboarded {
                View::Home
            } else {
                View::Setup(0)
            },
            shortcut_drafts: [
                parts.settings.open_shortcut.clone().unwrap_or_default(),
                parts.settings.talk_shortcut.clone().unwrap_or_default(),
            ],
            settings: parts.settings,
            shared: parts.shared,
            overlay: parts.overlay,
            engine: parts.engine,
            events,
            tx,
            page: Page::Model,
            input: String::new(),
            focus_input: true,
            key_drafts: BTreeMap::new(),
            saved_keys: BTreeMap::new(),
            error: None,
            ask_drive: false,
            apps: Vec::new(),
            mics: Vec::new(),
            mic: None,
            speaker: None,
            spoken: (None, 0),
            talk_ended: 0,
            frames: 0,
            codex: CodexPlan::new(parts.python.clone()),
            speech: SpeechModel::new(parts.python),
            hotkeys: None,
            hotkey_notes: Vec::new(),
            startup: startup::enabled(),
            tray: None,
            visible: !parts.hidden,
            hidden_for_drive: false,
            quitting: false,
            isolated: parts.isolated,
            #[cfg(debug_assertions)]
            shots: Shots::default(),
        };
        app.read_saved_keys();
        app.apply_theme(&cc.egui_ctx);
        if !app.isolated {
            app.install_tray(&cc.egui_ctx);
            app.install_hotkeys(&cc.egui_ctx);
        }
        if let Some(o) = &app.overlay {
            o.show_companion(app.settings.companion);
        }
        if app.settings.onboarded {
            app.configure();
        }
        app
    }

    // ------------------------------------------------------------ wiring

    fn install_tray(&mut self, ctx: &egui::Context) {
        let menu = Menu::new();
        let items = [("open", "Open Freefall"), ("stop", "Stop"), ("settings", "Settings")];
        for (id, text) in items {
            let _ = menu.append(&MenuItem::with_id(id, text, true, None));
        }
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&MenuItem::with_id("quit", "Quit Freefall", true, None));
        let icon = tray_icon::Icon::from_rgba(look::icon_rgba(32), 32, 32);
        let tray = icon.map_err(|e| e.to_string()).and_then(|icon| {
            TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_tooltip("Freefall")
                .with_icon(icon)
                .build()
                .map_err(|e| e.to_string())
        });
        match tray {
            Ok(t) => self.tray = Some(t),
            Err(e) => self.error = Some(format!("No tray icon: {e}. Closing the window quits Freefall.")),
        }
        let (tx, c) = (self.tx.clone(), ctx.clone());
        TrayIconEvent::set_event_handler(Some(move |e| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                let _ = tx.send(Event::Show);
                c.request_repaint();
            }
        }));
        let (tx, c) = (self.tx.clone(), ctx.clone());
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let id = ["open", "stop", "settings", "quit"].into_iter().find(|i| e.id == *i);
            if let Some(id) = id {
                let _ = tx.send(Event::Menu(id));
                c.request_repaint();
            }
        })));
    }

    fn install_hotkeys(&mut self, ctx: &egui::Context) {
        self.hotkeys = None; // unregisters the old ones first
        let config = HotkeyConfig {
            open: self.settings.open_shortcut.clone(),
            talk: self.settings.talk_shortcut.clone(),
        };
        let (tx, c) = (self.tx.clone(), ctx.clone());
        let started = Hotkeys::start(
            &config,
            Box::new(move |e| {
                let _ = tx.send(Event::Hotkey(e));
                c.request_repaint();
            }),
        );
        match started {
            Ok((h, notes)) => {
                self.hotkeys = Some(h);
                self.hotkey_notes = notes;
            }
            Err(e) => self.hotkey_notes = vec![e],
        }
    }

    fn apply_theme(&self, ctx: &egui::Context) {
        ctx.set_theme(match self.settings.theme.as_str() {
            "light" => egui::ThemePreference::Light,
            "dark" => egui::ThemePreference::Dark,
            _ => egui::ThemePreference::System,
        });
    }

    fn send(&self, c: Cmd) {
        let _ = self.engine.tx.send(c);
    }

    fn save(&mut self) {
        if !self.isolated
            && let Err(e) = self.settings.save()
        {
            self.error = Some(e);
        }
    }

    fn read_saved_keys(&mut self) {
        for account in PROVIDERS.iter().filter_map(|p| p.key) {
            let saved = !self.isolated && matches!(secrets::get(account), Ok(Some(_)));
            self.saved_keys.insert(account, saved);
        }
    }

    fn mode(&self) -> Mode {
        Mode::parse(&self.settings.mode).unwrap_or(Mode::DryRun)
    }

    /// Hand the current settings to the engine.
    fn configure(&mut self) {
        let p = providers::by_vendor(&self.settings.provider);
        let mut keys = BTreeMap::new();
        if !self.isolated {
            for account in providers::accounts(p, &self.settings.voice) {
                match secrets::get(account) {
                    Ok(Some(k)) => {
                        keys.insert(account.to_string(), k);
                    }
                    Ok(None) => {}
                    Err(e) => self.error = Some(e),
                }
            }
        }
        let mode = self.mode();
        let config = Config {
            provider: p.spec(self.settings.models.get(p.vendor).map(String::as_str)),
            scripted: p.scripted(),
            keys,
            stt: providers::stt_spec(&self.settings.voice).into(),
            mode: Some(mode),
            target: (mode == Mode::Background)
                .then(|| self.settings.target_app.clone())
                .flatten(),
            drive_consent: self.settings.drive_consent,
        };
        self.send(Cmd::Configure(Box::new(config)));
    }

    fn changed(&mut self) {
        self.save();
        self.configure();
    }

    fn ask(&mut self) {
        let text = self.input.trim().to_string();
        if !text.is_empty() {
            self.input.clear();
            self.send(Cmd::Ask(text));
        }
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        self.visible = true;
        self.hidden_for_drive = false;
        self.focus_input = true;
        native::cloak(false);
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    fn hide_window(&mut self, ctx: &egui::Context) {
        self.visible = false;
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    fn talk(&mut self, down: bool) {
        if !down {
            // Dropping the recording hands over its last words first.
            if self.mic.take().is_some() {
                self.send(Cmd::TalkEnd);
            }
            return;
        }
        if self.mic.is_some() {
            return;
        }
        self.send(Cmd::TalkStart);
        if self.settings.voice == "off" {
            return;
        }
        if let Some(s) = &self.speaker {
            s.stop();
        }
        let tx = self.engine.tx.clone();
        let sink = Box::new(move |pcm| {
            let _ = tx.send(Cmd::Audio(pcm));
        });
        match Mic::start(self.settings.microphone.as_deref(), sink) {
            Ok(m) => self.mic = Some(m),
            Err(e) => {
                self.error = Some(e);
                self.send(Cmd::Stop);
            }
        }
    }

    fn event(&mut self, ctx: &egui::Context, e: Event) {
        match e {
            Event::Show | Event::Hotkey(HotkeyEvent::Open) | Event::Menu("open") => self.show_window(ctx),
            // Keys the agent sends reach the shortcuts too: in Drive it could
            // open the microphone by itself.
            Event::Hotkey(HotkeyEvent::TalkDown) if self.shared.get().driving => {}
            Event::Hotkey(HotkeyEvent::TalkDown) => self.talk(true),
            Event::Hotkey(HotkeyEvent::TalkUp) => self.talk(false),
            Event::Menu("stop") => self.stop(),
            Event::Menu("settings") => {
                self.open_settings();
                self.show_window(ctx);
            }
            Event::Menu("quit") => {
                self.quitting = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            Event::Menu(_) => {}
        }
    }

    fn stop(&mut self) {
        self.mic = None;
        if let Some(s) = &self.speaker {
            s.stop();
        }
        self.send(Cmd::Stop);
    }

    fn open_settings(&mut self) {
        if self.settings.onboarded {
            self.view = View::Settings;
            self.mics = microphones();
        }
    }

    /// Read new replies aloud, once each, when the user turned that on.
    fn speak(&mut self, s: &State) {
        let Some(task) = &s.task else { return };
        let read = if self.spoken.0 == Some(task.started) {
            self.spoken.1
        } else {
            0
        };
        let fresh = &task.replies[read.min(task.replies.len())..];
        if self.settings.speak_replies && !fresh.is_empty() && self.mic.is_none() {
            if self.speaker.is_none() {
                self.speaker = Speaker::start().map_err(|e| self.error = Some(e)).ok();
            }
            if let Some(sp) = &self.speaker {
                sp.say(&fresh.join("\n"));
            }
        }
        self.spoken = (Some(task.started), task.replies.len());
    }

    // ------------------------------------------------------------- views

    fn setup(&mut self, ui: &mut Ui, step: u8) {
        let p = palette(ui);
        ui.horizontal(|ui| {
            for i in 0..3 {
                let (r, _) = ui.allocate_exact_size(vec2(24.0, 4.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(r, 2.0, if i <= step { p.canopy } else { p.hairline });
            }
            ui.label(small(ui, format!("Step {} of 3", step + 1)));
        });
        ui.add_space(10.0);
        match step {
            0 => {
                look::logo(ui, 56.0);
                ui.heading("Ask your PC to do things");
                ui.label(
                    "Freefall looks at your screen, plans the steps, and shows or does them. You pick the AI model \
                     and how much it may do.",
                );
                ui.add_space(6.0);
                card(ui, |ui| {
                    ui.label(strong("You stay in control", 14.0));
                    ui.label("Press Esc twice to stop everything, in any app.");
                    ui.label("It starts in Dry-run, which never clicks or types.");
                    ui.label("Risky steps, such as sending, deleting or paying, ask you first.");
                });
                ui.add_space(6.0);
                if primary(ui, "Get started").clicked() {
                    self.view = View::Setup(1);
                }
            }
            1 => {
                ui.heading("Pick a model");
                ui.label("Demo is the quickest first look. You can change this later.");
                self.model_form(ui);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Back").clicked() {
                        self.view = View::Setup(0);
                    }
                    let ready = self.model_ready();
                    let next = ui.add_enabled_ui(ready, |ui| primary(ui, "Continue")).inner;
                    if next.clicked() {
                        self.view = View::Setup(2);
                    }
                    if !ready {
                        ui.label(small(
                            ui,
                            if self.settings.provider == providers::PLAN {
                                "Sign in first."
                            } else {
                                "Save a key first."
                            },
                        ));
                    }
                });
            }
            _ => {
                ui.heading("How much may it do?");
                for (mode, name, text) in MODES {
                    card(ui, |ui| {
                        ui.label(strong(name, 14.0));
                        ui.label(small(ui, text));
                        if mode == Mode::DryRun {
                            ui.label(small(ui, "This is where you start."));
                        }
                    });
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Back").clicked() {
                        self.view = View::Setup(1);
                    }
                    if primary(ui, "Start using Freefall").clicked() {
                        self.settings.onboarded = true;
                        self.view = View::Home;
                        self.focus_input = true;
                        self.changed();
                    }
                });
            }
        }
    }

    fn model_ready(&self) -> bool {
        let p = providers::by_vendor(&self.settings.provider);
        if p.vendor == providers::PLAN {
            return self.codex.plan() == Some(Plan::SignedIn);
        }
        p.key.is_none_or(|k| self.saved_keys.get(k) == Some(&true))
    }

    /// Provider, model and key. The setup and the settings share it.
    fn model_form(&mut self, ui: &mut Ui) {
        let p = providers::by_vendor(&self.settings.provider);
        let mut pick = p.vendor;
        ui.label(strong("Provider", 13.0));
        egui::ComboBox::from_id_salt("provider")
            .selected_text(p.name)
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                for o in &PROVIDERS {
                    ui.selectable_value(&mut pick, o.vendor, o.name);
                }
            });
        if pick != p.vendor {
            self.settings.provider = pick.into();
            self.edited();
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(small(ui, p.hint));
            if let Some(url) = p.url {
                ui.hyperlink_to(
                    look::link(
                        ui,
                        match p.vendor {
                            providers::PLAN => "About Codex",
                            "ollama" => "Get Ollama",
                            _ => "Get a key",
                        },
                    ),
                    url,
                );
            }
        });
        if p.scripted() {
            return;
        }
        if p.vendor == providers::PLAN {
            self.plan_form(ui);
        }
        let label = ui.label(strong("Model", 13.0));
        let mut model = self.settings.models.get(p.vendor).cloned().unwrap_or_default();
        let field = TextEdit::singleline(&mut model)
            .hint_text(p.model)
            .margin(vec2(10.0, 8.0))
            .desired_width(f32::INFINITY);
        let r = ui.add(field).labelled_by(label.id);
        if r.changed() {
            if model.trim().is_empty() {
                self.settings.models.remove(p.vendor);
            } else {
                self.settings.models.insert(p.vendor.into(), model);
            }
        }
        if r.lost_focus() {
            self.edited();
        }
        let Some(account) = p.key else { return };
        self.key_field(ui, p.name, account);
    }

    /// Whether the Codex CLI is there and signed in, and how to get there.
    fn plan_form(&mut self, ui: &mut Ui) {
        self.codex.poll();
        card(ui, |ui| {
            if self.codex.busy() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if self.codex.signing_in {
                        "Finish signing in to ChatGPT in your browser."
                    } else {
                        "Looking for the Codex CLI"
                    });
                });
                ui.ctx().request_repaint_after(Duration::from_millis(200));
                return;
            }
            let (text, sign_in) = match self.codex.plan() {
                Some(Plan::SignedIn) => ("Signed in with ChatGPT. Ready to use.", false),
                Some(Plan::SignedOut) => ("The Codex CLI is installed, but not signed in.", true),
                Some(Plan::ApiKey) => ("Codex is signed in with an API key, not with a ChatGPT plan.", true),
                Some(Plan::Missing) => (
                    "The Codex CLI was not found. Install it from OpenAI, then check again.",
                    false,
                ),
                _ => ("The Codex CLI did not answer.", false),
            };
            ui.label(text);
            if self.codex.plan() == Some(Plan::SignedIn) {
                return;
            }
            ui.horizontal(|ui| {
                if sign_in && primary(ui, "Sign in with ChatGPT").clicked() {
                    self.codex.sign_in();
                }
                if ui.button("Check again").clicked() {
                    self.codex.check();
                }
            });
        });
        ui.label(small(
            ui,
            "Tasks count toward your plan's limits. The sign-in stays with Codex; Freefall never sees it.",
        ));
    }

    fn key_field(&mut self, ui: &mut Ui, name: &str, account: &'static str) {
        let label = ui.label(strong(format!("{name} API key"), 13.0));
        let saved = self.saved_keys.get(account) == Some(&true);
        ui.horizontal(|ui| {
            let draft = self.key_drafts.entry(account).or_default();
            let field = TextEdit::singleline(draft)
                .password(true)
                .hint_text(if saved {
                    "Saved. Paste a new one to replace it."
                } else {
                    "Paste your key"
                })
                .margin(vec2(10.0, 8.0))
                .desired_width(ui.available_width() - 62.0);
            let r = ui.add(field).labelled_by(label.id);
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let can = !draft.trim().is_empty();
            if ui.add_enabled(can, egui::Button::new("Save")).clicked() || (enter && can) {
                let key = std::mem::take(draft);
                match if self.isolated {
                    Ok(())
                } else {
                    secrets::set(account, &key)
                } {
                    Ok(()) => {
                        self.saved_keys.insert(account, true);
                        self.error = None;
                        self.edited();
                    }
                    Err(e) => self.error = Some(e),
                }
            }
        });
        let where_to = "Kept in Windows Credential Manager and given only to Freefall's own brain on this PC.";
        ui.label(small(ui, where_to));
    }

    /// A setting changed: saved now, used once the setup is done.
    fn edited(&mut self) {
        self.save();
        if self.settings.onboarded {
            self.configure();
        }
    }

    fn header(&mut self, ui: &mut Ui, s: &State) {
        let p = palette(ui);
        ui.horizontal(|ui| {
            look::logo(ui, 22.0);
            ui.label(strong("Freefall", 17.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Settings").clicked() {
                    self.open_settings();
                }
                let (dot, text) = match (&s.connection, s.buddy) {
                    (Connection::Failed(_), _) => (p.cutaway, "Not connected"),
                    (Connection::Starting, _) => (p.hold, "Starting"),
                    (_, BuddyState::Listening) => (p.canopy, "Listening"),
                    (_, BuddyState::Thinking) => (p.canopy, "Thinking"),
                    (_, BuddyState::Working) => (p.canopy, "Working"),
                    (_, BuddyState::Waiting) => (p.hold, "Waiting for you"),
                    (_, BuddyState::Error) => (p.cutaway, "Stopped on an error"),
                    (Connection::Off, _) => (p.ink3, "Off"),
                    _ => (p.landed, "Ready"),
                };
                ui.label(small(ui, text));
                let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 4.0, dot);
            });
        });
    }

    fn home(&mut self, ui: &mut Ui, s: &State) {
        self.header(ui, s);
        ui.add_space(4.0);
        let running = s.running();
        // The request field.
        ui.horizontal(|ui| {
            let field = TextEdit::singleline(&mut self.input)
                .id_salt("request")
                .hint_text("Ask Freefall to do something")
                .font(egui::FontId::proportional(15.0))
                .margin(vec2(12.0, 10.0))
                .desired_width(ui.available_width() - 54.0);
            let r = ui.add(field);
            ui.ctx()
                .accesskit_node_builder(r.id, |n| n.set_label("Ask Freefall to do something"));
            if std::mem::take(&mut self.focus_input) {
                r.request_focus();
            }
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let can = !self.input.trim().is_empty() && !running;
            let send = ui.add_enabled_ui(can, |ui| primary(ui, "Ask")).inner;
            if (send.clicked() || enter) && can {
                self.ask();
            }
        });
        self.talk_row(ui, s);

        let mode = self.mode();
        let options: Vec<(Mode, &str)> = MODES.iter().map(|(m, n, _)| (*m, *n)).collect();
        if let Some(m) = ui.add_enabled_ui(!running, |ui| segments(ui, mode, &options)).inner {
            if m == Mode::Drive && !self.settings.drive_consent {
                self.ask_drive = true;
            } else {
                self.ask_drive = false;
                self.settings.mode = m.as_str().into();
                if m == Mode::Background {
                    self.apps = native::app_windows();
                }
                self.changed();
            }
        }
        let text = MODES.iter().find(|(m, ..)| *m == mode).map_or("", |(_, _, t)| t);
        ui.label(small(ui, text));
        let scripted = providers::by_vendor(&self.settings.provider).scripted();
        if scripted && !matches!(mode, Mode::DryRun | Mode::Guide) {
            ui.label(small(ui, "The Demo model never acts: this runs as a dry run."));
        }
        if self.ask_drive {
            self.drive_card(ui);
        }
        if mode == Mode::Background {
            self.app_picker(ui, running);
        }
        ui.separator();

        if let Some(to) = &s.consent {
            self.consent_card(ui, to);
        }
        if let Some(c) = &s.confirm
            && let Some(yes) = card(ui, |ui| question(ui, c, 120.0))
        {
            self.send(Cmd::Confirm { id: c.id.clone(), yes });
        }
        self.problems(ui, s);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            match &s.task {
                Some(t) => self.task_card(ui, t),
                None => self.examples(ui),
            }
            if !s.history.is_empty() {
                ui.add_space(6.0);
                ui.label(small(ui, "Earlier, until you quit"));
                for t in &s.history {
                    ui.horizontal(|ui| {
                        let again = ui.add_enabled(!running, egui::Button::new("Again"));
                        if again.on_hover_text("Put this request in the box").clicked() {
                            self.input = t.title.clone();
                            self.focus_input = true;
                        }
                        ui.add(egui::Label::new(&t.title).truncate());
                    });
                }
            }
        });
    }

    fn talk_row(&mut self, ui: &mut Ui, s: &State) {
        let p = palette(ui);
        if let Some(m) = &self.mic {
            let level = m.level();
            ui.horizontal(|ui| {
                ui.label(RichText::new("Listening. Let go to send.").color(p.ink));
                let (r, _) = ui.allocate_exact_size(vec2(120.0, 8.0), egui::Sense::hover());
                ui.painter().rect_filled(r, 4.0, p.hairline);
                let mut fill = r;
                fill.set_width(r.width() * level.clamp(0.0, 1.0));
                ui.painter().rect_filled(fill, 4.0, p.canopy);
            });
            ui.ctx().request_repaint_after(Duration::from_millis(60));
            return;
        }
        if s.running() {
            return;
        }
        let voice = match (self.settings.voice.as_str(), &self.settings.talk_shortcut) {
            ("off", _) => "To talk instead of typing, turn on Voice in Settings.".to_string(),
            (_, Some(k)) => format!("Or hold {k} in any app and talk."),
            (_, None) => "Set a talk shortcut in Settings to use your voice.".into(),
        };
        ui.label(small(ui, voice));
    }

    fn drive_card(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            ui.label(strong("Let Freefall use your mouse and keyboard?", 14.5));
            ui.label(
                "In Drive it clicks and types in any app, as if it were you. This window hides while it works. \
                 It can make mistakes, so save your work and watch it.",
            );
            ui.label("Move the mouse to interrupt. Press Esc twice to stop. Risky steps still ask first.");
            ui.horizontal(|ui| {
                if ui.button("Not now").clicked() {
                    self.ask_drive = false;
                }
                if primary(ui, "Allow Drive").clicked() {
                    self.ask_drive = false;
                    self.settings.drive_consent = true;
                    self.settings.mode = Mode::Drive.as_str().into();
                    self.changed();
                }
            });
        });
    }

    fn app_picker(&mut self, ui: &mut Ui, running: bool) {
        let current = self.settings.target_app.clone();
        let mut pick = current.clone();
        ui.add_enabled_ui(!running, |ui| {
            let combo = egui::ComboBox::from_id_salt("target")
                .selected_text(current.as_deref().unwrap_or("Choose an app"))
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    if self.apps.is_empty() {
                        ui.label("Open the app first, then choose it here.");
                    }
                    for a in &self.apps {
                        ui.selectable_value(&mut pick, Some(a.name.clone()), format!("{}: {}", a.name, a.title));
                    }
                });
            if combo.response.clicked() {
                self.apps = native::app_windows();
            }
        });
        if pick != current {
            self.settings.target_app = pick;
            self.changed();
        }
        ui.label(small(ui, "Only this app's windows are shared and used."));
    }

    fn consent_card(&self, ui: &mut Ui, to: &[String]) {
        card(ui, |ui| {
            ui.label(strong("Share your screen for this?", 14.5));
            let whom = if to.is_empty() {
                "Everything stays on this PC: the model you chose runs here.".to_string()
            } else {
                format!(
                    "While a task runs, your screen, what you ask and the text of the app in use go to {}.",
                    to.join(", ")
                )
            };
            ui.label(whom);
            ui.label("Password manager windows are blacked out. You are asked again if this changes.");
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    self.send(Cmd::Consent(false));
                }
                if primary(ui, "Allow").clicked() {
                    self.send(Cmd::Consent(true));
                }
            });
        });
    }

    fn problems(&mut self, ui: &mut Ui, s: &State) {
        let p = palette(ui);
        let mut lines: Vec<String> = Vec::new();
        if let Connection::Failed(e) = &s.connection {
            lines.push(e.clone());
        }
        if let Some(var) = &s.missing_key {
            lines.push(format!(
                "This model needs a key ({var}). Add it in Settings, under Model."
            ));
        }
        lines.extend(s.notice.clone());
        lines.extend(self.error.clone());
        lines.dedup();
        for l in lines {
            let l: String = l.chars().take(600).collect();
            ui.add(egui::Label::new(RichText::new(l).color(p.cutaway)).wrap());
        }
        if matches!(s.connection, Connection::Failed(_)) && ui.button("Try again").clicked() {
            self.configure();
        }
    }

    fn examples(&mut self, ui: &mut Ui) {
        ui.label(small(ui, "Try one"));
        for e in [
            "Show me where to turn on dark mode",
            "Open Calculator and work out 18% of 240",
            "What is on my screen right now?",
        ] {
            if ui.button(e).clicked() {
                self.input = e.into();
                self.focus_input = true;
            }
        }
    }

    fn task_card(&mut self, ui: &mut Ui, t: &Task) {
        let p = palette(ui);
        card(ui, |ui| {
            ui.horizontal(|ui| {
                let running = t.outcome == Outcome::Running;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if running && ui.button("Stop").on_hover_text("Or press Esc twice").clicked() {
                        self.stop();
                    }
                    let secs = t.seconds.unwrap_or_else(|| t.started.elapsed().as_secs());
                    ui.label(small(ui, format!("{}:{:02}", secs / 60, secs % 60)));
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(strong(&t.title, 14.5)).wrap());
                    });
                });
            });
            ui.spacing_mut().interact_size.y = 20.0;
            for s in &t.steps {
                ui.horizontal_wrapped(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), egui::Sense::hover());
                    let c = r.center();
                    let painter = ui.painter();
                    match s.ok {
                        Some(true) => {
                            painter.circle_filled(c, 7.5, p.canopy_soft);
                            let tick = [c + vec2(-3.0, 0.2), c + vec2(-0.8, 2.6), c + vec2(3.4, -2.6)];
                            painter.line(tick.to_vec(), egui::Stroke::new(1.6, p.canopy));
                        }
                        Some(false) => {
                            let st = egui::Stroke::new(1.6, p.cutaway);
                            painter.line_segment([c + vec2(-3.0, -3.0), c + vec2(3.0, 3.0)], st);
                            painter.line_segment([c + vec2(3.0, -3.0), c + vec2(-3.0, 3.0)], st);
                        }
                        None => {
                            painter.circle_stroke(c, 6.0, egui::Stroke::new(2.0, p.hold));
                        }
                    }
                    let state = match s.ok {
                        Some(true) => "Done",
                        Some(false) => "Did not work",
                        None => "Now",
                    };
                    let r = ui.label(&s.text);
                    ui.ctx()
                        .accesskit_node_builder(r.id, |n| n.set_label(format!("{state}: {}", s.text)));
                    if let Some(e) = &s.error {
                        ui.label(small(ui, plain_error(e)));
                    }
                });
            }
            for r in &t.replies {
                ui.add(egui::Label::new(r).wrap().selectable(true));
            }
            let end = match t.outcome {
                Outcome::Running => return,
                Outcome::Done if t.planned_only => "Done. A dry run: nothing was clicked, typed or opened.",
                Outcome::Done => "Done",
                Outcome::Stopped => "Stopped",
                Outcome::Failed => "Did not finish",
            };
            ui.label(small(ui, end));
        });
    }

    fn settings_view(&mut self, ui: &mut Ui, s: &State) {
        ui.horizontal(|ui| {
            if ui.button("Back").clicked() {
                self.view = View::Home;
                self.focus_input = true;
                self.error = None;
            }
            ui.label(strong("Settings", 17.0));
        });
        let pages = [
            (Page::Model, "Model"),
            (Page::Voice, "Voice"),
            (Page::General, "General"),
            (Page::Privacy, "Privacy"),
        ];
        if let Some(p) = segments(ui, self.page, &pages) {
            self.page = p;
        }
        ui.add_space(4.0);
        if let Some(e) = self.error.clone() {
            let c = palette(ui).cutaway;
            ui.label(RichText::new(e).color(c));
        }
        ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| match self.page {
                Page::Model => self.model_form(ui),
                Page::Voice => self.voice_page(ui),
                Page::General => self.general_page(ui),
                Page::Privacy => self.privacy_page(ui, s),
            });
    }

    fn voice_page(&mut self, ui: &mut Ui) {
        ui.label(strong("Turn speech into text", 13.0));
        let mut voice = self.settings.voice.clone();
        ui.radio_value(&mut voice, "off".into(), "Off");
        ui.radio_value(&mut voice, "parakeet:v3".into(), "On this PC (your voice stays here)");
        if voice == "parakeet:v3" {
            self.speech.poll();
            ui.indent("model", |ui| {
                ui.label(small(ui, "NVIDIA Parakeet, 25 European languages, a 670 MB download."));
                match self.speech.status() {
                    crate::speech::Status::Installed => {
                        ui.label("Downloaded and ready.");
                    }
                    crate::speech::Status::Busy(line) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(line);
                        });
                        ui.ctx().request_repaint_after(Duration::from_millis(300));
                    }
                    crate::speech::Status::Missing(why) => {
                        if let Some(w) = why {
                            ui.label(w);
                        }
                        if ui.button("Download the speech model (670 MB)").clicked() {
                            self.speech.install();
                        }
                    }
                }
            });
        }
        ui.radio_value(&mut voice, "openai".into(), "OpenAI (your voice goes to OpenAI)");
        if voice != self.settings.voice {
            self.settings.voice = voice;
            self.changed();
        }
        if self.speech.take_finished() {
            self.configure(); // the brain loads the model at its start
        }
        if self.settings.voice == "openai" {
            self.key_field(ui, "OpenAI", "OPENAI_API_KEY");
        }
        ui.separator();
        ui.label(strong("Microphone", 13.0));
        let mut mic = self.settings.microphone.clone();
        egui::ComboBox::from_id_salt("mic")
            .selected_text(mic.as_deref().unwrap_or("Windows default"))
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut mic, None, "Windows default");
                for m in &self.mics {
                    ui.selectable_value(&mut mic, Some(m.clone()), m);
                }
            });
        if mic != self.settings.microphone {
            self.settings.microphone = mic;
            self.save();
        }
        ui.label(small(ui, "It records only while you hold the talk shortcut."));
        ui.separator();
        if ui
            .checkbox(
                &mut self.settings.speak_replies,
                "Read replies aloud with a Windows voice",
            )
            .changed()
        {
            self.save();
        }
    }

    fn general_page(&mut self, ui: &mut Ui) {
        ui.label(strong("Shortcuts", 13.0));
        let mut commit = false;
        for (i, name) in ["Open Freefall", "Hold to talk"].into_iter().enumerate() {
            ui.horizontal(|ui| {
                let label = ui.label(name);
                let field = TextEdit::singleline(&mut self.shortcut_drafts[i])
                    .hint_text("None")
                    .margin(vec2(10.0, 8.0))
                    .desired_width(190.0);
                commit |= ui.add(field).labelled_by(label.id).lost_focus();
            });
        }
        if commit {
            self.save_shortcuts(ui.ctx());
        }
        ui.label(small(
            ui,
            "Type it out, for example Ctrl+Shift+Space. Leave it empty for none.",
        ));
        for n in &self.hotkey_notes {
            let c = palette(ui).cutaway;
            ui.label(RichText::new(n).color(c));
        }
        ui.separator();
        if ui
            .checkbox(
                &mut self.settings.companion,
                "Show the companion while Freefall works or listens",
            )
            .changed()
        {
            if let Some(o) = &self.overlay {
                o.show_companion(self.settings.companion);
            }
            self.save();
        }
        let mut on = self.startup;
        if ui.checkbox(&mut on, "Start Freefall when I sign in").changed() && !self.isolated {
            match startup::set(on) {
                Ok(()) => self.startup = on,
                Err(e) => self.error = Some(e),
            }
        }
        ui.separator();
        ui.label(strong("Appearance", 13.0));
        let current = self.settings.theme.clone();
        let themes = [("system", "System"), ("light", "Light"), ("dark", "Dark")];
        if let Some(t) = segments(ui, current.as_str(), &themes) {
            let t = t.to_string();
            self.settings.theme = t;
            self.save();
            self.apply_theme(ui.ctx());
        }
        ui.separator();
        let version = concat!("Freefall for Windows ", env!("CARGO_PKG_VERSION"), ", preview");
        ui.label(small(ui, version));
        ui.hyperlink_to(
            look::link(ui, "Source and issues"),
            "https://github.com/merlinmarijn/freefall",
        );
    }

    fn save_shortcuts(&mut self, ctx: &egui::Context) {
        let mut out = [None, None];
        for (draft, slot) in self.shortcut_drafts.iter_mut().zip(&mut out) {
            if draft.trim().is_empty() {
                continue;
            }
            match check_shortcut(draft) {
                Ok(s) => {
                    *draft = s.clone();
                    *slot = Some(s);
                }
                Err(e) => {
                    self.hotkey_notes = vec![e];
                    return;
                }
            }
        }
        let [open, talk] = out;
        if open.is_some() && open == talk {
            self.hotkey_notes = vec!["Use two different shortcuts.".into()];
            return;
        }
        if (&open, &talk) == (&self.settings.open_shortcut, &self.settings.talk_shortcut) {
            return;
        }
        self.settings.open_shortcut = open;
        self.settings.talk_shortcut = talk;
        self.save();
        if !self.isolated {
            self.install_hotkeys(ctx);
        }
    }

    fn privacy_page(&mut self, ui: &mut Ui, s: &State) {
        ui.label(strong("Where your screen goes", 13.0));
        let to = if s.recipients.is_empty() {
            "With the current settings nothing leaves this PC.".to_string()
        } else {
            format!("While a task runs: {}.", s.recipients.join(", "))
        };
        ui.label(to);
        ui.label(small(
            ui,
            "Frames are sent only while a task runs, and Windows shows a yellow border then. Known password \
             manager apps are blacked out. A browser extension's popup is not.",
        ));
        ui.separator();
        ui.label(strong("Drive", 13.0));
        let mut drive = self.settings.drive_consent;
        if ui
            .checkbox(&mut drive, "Freefall may use my mouse and keyboard in Drive mode")
            .changed()
        {
            self.settings.drive_consent = drive;
            if !drive && self.mode() == Mode::Drive {
                self.settings.mode = Mode::DryRun.as_str().into();
            }
            self.changed();
        }
        ui.separator();
        ui.label(strong("Saved keys", 13.0));
        let saved: Vec<&'static str> = self.saved_keys.iter().filter(|(_, s)| **s).map(|(k, _)| *k).collect();
        if saved.is_empty() {
            ui.label(small(ui, "None."));
        }
        for account in saved {
            ui.horizontal(|ui| {
                ui.label(account);
                if ui.button("Remove").clicked() {
                    match if self.isolated {
                        Ok(())
                    } else {
                        secrets::delete(account)
                    } {
                        Ok(()) => {
                            self.saved_keys.insert(account, false);
                            self.edited();
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
            });
        }
        ui.separator();
        if ui.button("Show the activity log").clicked() {
            self.view = View::Activity;
        }
    }

    fn activity(&mut self, ui: &mut Ui, s: &State) {
        ui.horizontal(|ui| {
            if ui.button("Back").clicked() {
                self.view = View::Settings;
            }
            ui.label(strong("Activity log", 17.0));
            if ui.button("Copy").clicked() {
                let all: Vec<&str> = s.log.iter().map(String::as_str).collect();
                ui.ctx().copy_text(all.join("\n"));
            }
        });
        ui.label(small(ui, "Kept in memory until you quit. Read it before you share it."));
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for l in &s.log {
                ui.add(egui::Label::new(RichText::new(l).monospace()).wrap());
            }
        });
    }

    /// The question before a risky step, in a small window that never takes
    /// the focus: the app being driven stays in front.
    fn confirm_window(&mut self, ctx: &egui::Context, s: &State) {
        let Some(c) = &s.confirm else { return };
        let now = Instant::now();
        if now >= c.until {
            self.send(Cmd::Confirm {
                id: c.id.clone(),
                yes: false,
            });
            return;
        }
        const SIZE: egui::Vec2 = vec2(440.0, 190.0);
        const TITLE: &str = "Freefall asks"; // not the main window's title
        let builder = ViewportBuilder::default()
            .with_visible(false) // `show_question` shows it
            .with_title(TITLE)
            .with_inner_size(SIZE)
            .with_decorations(false)
            .with_resizable(false)
            .with_taskbar(false)
            .with_active(false)
            .with_always_on_top();
        let hint = match &self.settings.open_shortcut {
            Some(k) if !self.visible => format!("With the keyboard: {k}, then answer in the window."),
            _ => String::new(),
        };
        let mut answer = None;
        ctx.show_viewport_immediate(ViewportId::from_hash_of("confirm"), builder, |ui, _| {
            native::show_question(TITLE, SIZE.x, SIZE.y);
            let p = palette(ui);
            egui::Frame::new()
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0, p.hold))
                .inner_margin(16.0)
                .show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    answer = question(ui, c, 72.0);
                    ui.label(small(ui, hint.as_str()));
                });
        });
        if let Some(yes) = answer {
            self.send(Cmd::Confirm { id: c.id.clone(), yes });
        }
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

/// The question before a risky step and its answer. All of the text can be
/// read: a long one scrolls. The buttons wait a moment, so the second click
/// of a double-click never answers the next question.
fn question(ui: &mut Ui, c: &Confirm, height: f32) -> Option<bool> {
    let mut answer = None;
    ui.label(strong("Freefall wants to do this:", 13.0));
    ScrollArea::vertical()
        .id_salt(("question", &c.id))
        .max_height(height)
        .show(ui, |ui| {
            ui.add(egui::Label::new(&c.summary).wrap());
        });
    let left = c.until.saturating_duration_since(Instant::now());
    let settled = c.seconds - left.as_secs_f64() > 0.6;
    ui.horizontal(|ui| {
        ui.add_enabled_ui(settled, |ui| {
            if ui.button("No").clicked() {
                answer = Some(false);
            }
            if primary(ui, "Yes, do it").clicked() {
                answer = Some(true);
            }
        });
        ui.label(small(ui, format!("Counts as no in {} s", left.as_secs() + 1)));
    });
    answer
}

/// The client errors a person may see, in plain words.
fn plain_error(e: &str) -> String {
    let code = e.split(':').next().unwrap_or(e);
    match code {
        "stale_target" => "the screen changed first",
        "off_target_window" | "off_target_element" | "off_target_app" => "it was outside the chosen app",
        "covered_by_window" => "Freefall's own window was in the way",
        "element_disabled" => "it is disabled",
        "secure_field" => "a password field needs your yes",
        "background_focus" => "Background cannot take the focus",
        "no_target_app" => "no app was chosen",
        "draw_limit" => "too many drawings at once",
        "draw_secure_field" => "it would cover a password field",
        _ => return e.trim_start_matches("bad_command: ").to_string(),
    }
    .into()
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        // eframe shows the window after its first frame, also when it was
        // asked to start hidden: hide it once that frame is out.
        if self.frames == 1 && !self.visible {
            self.hide_window(ctx);
        } else if self.frames == 0 {
            ctx.request_repaint();
        }
        // Before the events, and only while the window shows: a hidden window keeps the
        // input of its last frame, the close request too, and acting on that
        // again would repaint forever and hide the window as it comes back.
        let closing = self.visible && ctx.input(|i| i.viewport().close_requested());
        if closing && !self.quitting && self.tray.is_some() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.hide_window(ctx);
        }
        while let Ok(e) = self.events.try_recv() {
            self.event(ctx, e);
        }
        if let Some(why) = self.mic.as_ref().and_then(|m| m.error()) {
            self.error = Some(why);
            self.talk(false);
        }
        let s = self.shared.get();
        if s.talk_ended != self.talk_ended {
            self.talk_ended = s.talk_ended;
            self.mic = None;
        }
        self.speak(&s);
        // A question before the first frame needs the window.
        if s.consent.is_some() && !self.visible {
            self.view = View::Home;
            self.show_window(ctx);
        }
        // Out of the way of Drive's clicks and keys; back only when it had no
        // other way to show how it ended.
        // A question may be answered in the window too, with the keyboard.
        if s.driving && self.visible && s.confirm.is_none() {
            self.hide_window(ctx);
            self.hidden_for_drive = true;
        } else if !s.driving && self.hidden_for_drive {
            self.hidden_for_drive = false;
            if s.notice.is_some() || !self.settings.companion || self.tray.is_none() {
                self.show_window(ctx);
            }
        }
        if s.confirm.is_some() && !self.visible {
            ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
        }
        if s.running() && self.visible {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        if !cfg!(debug_assertions) || !std::env::args().any(|a| a == "--hold-question") {
            native::leave_out_of_capture();
        }
        native::end_with_windows(&self.engine.tx);
        self.frames = self.frames.saturating_add(1);
        #[cfg(debug_assertions)]
        self.shoot(ui.ctx());
        let s = self.shared.get();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette(ui).surface).inner_margin(18.0))
            .show(ui, |ui| {
                // A maximized or tiled window keeps lines short enough to read.
                let side = ((ui.available_width() - 620.0) / 2.0).max(0.0);
                let area = ui.max_rect().shrink2(vec2(side, 0.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| self.view(ui, &s));
            });
        self.confirm_window(&ui.ctx().clone(), &s);
    }
}

impl App {
    fn view(&mut self, ui: &mut Ui, s: &State) {
        match self.view {
            View::Setup(step) => {
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    self.setup(ui, step);
                    if let Some(e) = self.error.clone() {
                        let c = palette(ui).cutaway;
                        ui.label(RichText::new(e).color(c));
                    }
                });
            }
            View::Home => self.home(ui, s),
            View::Settings => self.settings_view(ui, s),
            View::Activity => self.activity(ui, s),
        }
    }
}

#[cfg(debug_assertions)]
fn save_ppm(img: &egui::ColorImage, file: &std::path::Path) {
    let mut out = format!("P6 {} {} 255\n", img.width(), img.height()).into_bytes();
    out.extend(img.pixels().iter().flat_map(|p| [p.r(), p.g(), p.b()]));
    let _ = std::fs::write(file, out);
}

/// Development: `--isolated --shots DIR` writes every view, light and dark,
/// as PPM files from made-up state, then quits. Nothing else is captured.
#[cfg(debug_assertions)]
#[derive(Default)]
pub struct Shots {
    dir: Option<std::path::PathBuf>,
    at: usize,
    wait: u8,
    image: Arc<std::sync::Mutex<Option<Arc<egui::ColorImage>>>>,
}

#[cfg(debug_assertions)]
impl App {
    fn shoot(&mut self, ctx: &egui::Context) {
        use crate::state::Step;
        if self.shots.dir.is_none() {
            let args: Vec<String> = std::env::args().collect();
            let Some(i) = args.iter().position(|a| a == "--shots") else {
                return;
            };
            self.shots.dir = args.get(i + 1).map(Into::into);
        }
        let Some(dir) = self.shots.dir.clone().filter(|_| self.isolated) else {
            return;
        };
        const NAMES: [&str; 13] = [
            "setup1", "setup2", "setup3", "home", "consent", "running", "failed", "drive", "model", "voice", "plan",
            "general", "ask",
        ];
        let image = self.shots.image.lock().unwrap().take();
        if let Some(img) = image {
            let theme = if self.shots.at < NAMES.len() { "light" } else { "dark" };
            let name = NAMES[self.shots.at % NAMES.len()];
            save_ppm(&img, &dir.join(format!("{name}-{theme}.ppm")));
            self.shots.at += 1;
            self.shots.wait = 0;
        }
        if self.shots.at == 2 * NAMES.len() {
            self.quitting = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        let dark = self.shots.at >= NAMES.len();
        self.settings.theme = if dark { "dark" } else { "light" }.into();
        self.apply_theme(ctx);
        let name = NAMES[self.shots.at % NAMES.len()];
        let mut s = State {
            connection: Connection::Ready,
            ..State::default()
        };
        self.ask_drive = name == "drive";
        self.settings.provider = if name == "setup2" || name == "model" {
            "openrouter"
        } else if name == "plan" {
            providers::PLAN
        } else {
            "fake"
        }
        .into();
        self.settings.voice = if name == "voice" { "openai" } else { "off" }.into();
        self.settings.mode = if name == "running" { "background" } else { "dry-run" }.into();
        self.settings.target_app = Some("Notepad".into());
        self.view = match name {
            "setup1" => View::Setup(0),
            "setup2" => View::Setup(1),
            "setup3" => View::Setup(2),
            "model" | "voice" | "general" | "plan" => View::Settings,
            _ => View::Home,
        };
        self.page = match name {
            "voice" => Page::Voice,
            "general" => Page::General,
            _ => Page::Model,
        };
        if matches!(name, "consent" | "running" | "failed") {
            s.begin("Write a short note about the meeting on Thursday and save it");
        }
        let step = |text: &str, ok, error: Option<&str>| Step {
            cmd_id: String::new(),
            text: text.into(),
            ok,
            error: error.map(Into::into),
        };
        match name {
            "ask" => {
                s.begin("Send the note to Sam");
                s.confirm = Some(Confirm {
                    id: "k".into(),
                    summary: "press return (the focused element is field \"Message\", where Return may send)".into(),
                    until: Instant::now() + Duration::from_secs(50),
                    seconds: 60.0,
                });
            }
            "consent" => s.consent = Some(vec!["OpenRouter (Anthropic model)".into()]),
            "running" | "failed" => {
                let t = s.task.as_mut().expect("begun above");
                t.steps.push(step("Click", Some(true), None));
                t.steps
                    .push(step("Type \"Meeting on Thursday at 10\"", Some(true), None));
                if name == "running" {
                    t.steps.push(step("Press ctrl+s", None, None));
                    s.buddy = BuddyState::Working;
                } else {
                    t.steps.push(step("Click", Some(false), Some("stale_target")));
                    t.replies.push("I could not find the Save button.".into());
                    s.end(Outcome::Failed);
                    s.notice = Some("The model did not answer in time.".into());
                    s.begin("Open Calculator");
                    s.end(Outcome::Done);
                }
            }
            _ => {}
        }
        self.shared.update(|now| *now = s);
        if std::env::args().any(|a| a == "--hold-question") {
            self.shots.at = NAMES.len() - 1;
            self.shots.wait = 0;
        }
        // The real status of this computer's Codex takes a moment.
        let settling = name == "plan" && (self.codex.plan().is_none() || self.codex.busy());
        self.shots.wait += !settling as u8;
        if self.shots.wait == 4 {
            let slot = self.shots.image.clone();
            ctx.request_screenshot(move |i| *slot.lock().unwrap() = Some(i));
        }
        ctx.request_repaint();
    }
}

pub fn wake(slot: &Arc<std::sync::OnceLock<egui::Context>>) -> Arc<dyn Fn() + Send + Sync> {
    let slot = slot.clone();
    Arc::new(move || {
        if let Some(ctx) = slot.get() {
            ctx.request_repaint();
        }
    })
}

pub fn events() -> (Sender<Event>, Receiver<Event>) {
    channel()
}
