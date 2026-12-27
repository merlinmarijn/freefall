//! The app's engine: one thread that owns the brain process and the session.
//! The UI sends it [`Cmd`]s and reads [`State`]; it never blocks on it.
//!
//! The rules of the headless client hold here too (`runner.rs`): no frame
//! before the user accepted who receives it, Dry-run by default, frames and
//! input hooks only while a task runs, Esc twice stops everything.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use freefall_app_overlay::{BuddyState, Overlay};
use freefall_app_platform::opener;
use freefall_client_core::backend::{Backends, Host};
use freefall_client_core::consent::{self, Gate};
use freefall_client_core::owner;
use freefall_client_core::plan::Mapping;
use freefall_client_core::privacy::{CaptureScope, TargetBinding, private_display};
use freefall_client_core::protocol::{BrainEvent, Mode};
use freefall_client_core::safety::ConfirmPolicy;
use freefall_client_core::transport::WsTransport;
use freefall_client_core::{Client, ClientConfig, disclosure};
use freefall_windows::brain::{self, StartedBrain};
use freefall_windows::win;

use crate::guard::{self, OwnWindowGuard};
use crate::providers;
use crate::state::{self, Confirm, Connection, Outcome, Shared, Step};

/// What a session needs. No `Debug`: it holds keys.
#[derive(Clone, PartialEq, Default)]
pub struct Config {
    /// The brain's model spec, `vendor:model`.
    pub provider: String,
    /// A scripted model never acts.
    pub scripted: bool,
    /// Environment variable name to key, only the ones this setup uses.
    pub keys: BTreeMap<String, String>,
    pub stt: String,
    pub mode: Option<Mode>,
    /// Share and act on this app only (its executable's name).
    pub target: Option<String>,
    pub drive_consent: bool,
}

impl Config {
    fn same_brain(&self, o: &Config) -> bool {
        (&self.provider, &self.keys, &self.stt) == (&o.provider, &o.keys, &o.stt)
    }

    /// The mode a session really gets: a scripted model never acts, and
    /// Drive needs the user's consent (`BrainLaunch.effectiveMode`).
    pub fn effective_mode(&self) -> Mode {
        match self.mode.unwrap_or(Mode::DryRun) {
            Mode::Guide => Mode::Guide,
            _ if self.scripted => Mode::DryRun,
            Mode::Drive if !self.drive_consent => Mode::DryRun,
            m => m,
        }
    }
}

pub enum Cmd {
    Configure(Box<Config>),
    Ask(String),
    TalkStart,
    Audio(Vec<u8>),
    TalkEnd,
    Confirm { id: String, yes: bool },
    Consent(bool),
    Stop,
    Quit,
}

pub struct Options {
    /// The Python that runs the brain.
    pub python: PathBuf,
    /// Tests: the fake desktop instead of this one.
    pub fake: bool,
    /// Where accepted recipients are kept.
    pub consent_file: Option<PathBuf>,
    /// Tests: more environment for the brain.
    pub brain_env: Vec<(String, String)>,
}

pub struct Engine {
    pub tx: Sender<Cmd>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(options: Options, shared: Shared, overlay: Option<Overlay>) -> Engine {
        let (tx, rx) = channel();
        let thread = std::thread::Builder::new()
            .name("freefall-engine".into())
            .spawn(move || {
                if !options.fake
                    && let Err(e) = win::init()
                {
                    shared.update(|s| s.connection = Connection::Failed(e));
                    return;
                }
                Worker {
                    options,
                    shared,
                    overlay,
                    inbox: Rc::new(RefCell::new(Inbox {
                        rx,
                        later: VecDeque::new(),
                    })),
                    cfg: Config::default(),
                    brain: None,
                    client: None,
                    binding: None,
                    run: None,
                    talking: false,
                }
                .work();
            })
            .expect("a thread starts");
        Engine {
            tx,
            thread: Some(thread),
        }
    }
}

impl Drop for Engine {
    /// Stops the task, lets go of held keys and ends the brain.
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Quit);
        // A brain that is still starting is not waited for: it ends by
        // itself when this process does (its stdin closes).
        let start = Instant::now();
        if let Some(t) = self.thread.take() {
            while !t.is_finished() && start.elapsed() < Duration::from_secs(8) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// The brain's Python: next to an installed app (`app\Freefall.exe`), or for
/// a development build the one FREEFALL_PYTHON names.
pub fn find_python(exe: &Path) -> Option<PathBuf> {
    if cfg!(debug_assertions)
        && let Some(p) = std::env::var_os("FREEFALL_PYTHON").map(PathBuf::from)
        && p.is_file()
    {
        return Some(p);
    }
    brain::bundled_python(exe)
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn brain_command(python: &Path, addr: SocketAddr, token: &str, cfg: &Config) -> Command {
    let mut c = brain::command(python, addr, token);
    c.args(["--app-provider", &cfg.provider, "--stt", &cfg.stt]);
    // The app names the companies whose key is saved in it, so a key from
    // the environment it was opened in never reaches its brain.
    for (name, _) in std::env::vars_os() {
        if providers::is_key_variable(&name.to_string_lossy()) {
            c.env_remove(name);
        }
    }
    c.envs(&cfg.keys)
        .env("FREEFALL_APP_KEYS", providers::key_names(&cfg.keys))
        .creation_flags(CREATE_NO_WINDOW);
    c
}

struct Inbox {
    rx: Receiver<Cmd>,
    /// Commands that came while a question was open.
    later: VecDeque<Cmd>,
}

impl Inbox {
    fn next(&mut self, wait: Duration) -> Option<Cmd> {
        if let Some(c) = self.later.pop_front() {
            return Some(c);
        }
        match self.rx.recv_timeout(wait) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Cmd::Quit),
        }
    }

    /// Whether the user already asked to stop or quit.
    fn stop_waits(&mut self) -> bool {
        self.later.extend(self.rx.try_iter());
        self.later.iter().any(|c| matches!(c, Cmd::Stop | Cmd::Quit))
    }
}

struct Brain {
    process: StartedBrain,
    url: String,
    token: String,
    port: u16,
}

impl Drop for Brain {
    /// The brain is ended, not asked to exit, so the file it keeps for its
    /// local control port (`control-<port>.json`) is removed here.
    fn drop(&mut self) {
        if let Some(dir) = consent::default_path().as_deref().and_then(Path::parent) {
            let _ = std::fs::remove_file(dir.join(format!("control-{}.json", self.port)));
        }
    }
}

/// A free loopback port away from the usual 8765, where a brain started by
/// hand may listen: only this app connects to this one. The same few ports
/// each time, so a crash leaves at most a few control files. A program that
/// takes the port in between cannot prove the token.
fn free_addr() -> Result<SocketAddr, String> {
    let usual = (18765..18785).chain([0]);
    let mut last = String::new();
    for port in usual {
        match std::net::TcpListener::bind(("127.0.0.1", port)).and_then(|l| l.local_addr()) {
            Ok(a) => return Ok(a),
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!("no free port for the brain: {last}"))
}

/// A running task: when the next frame is due and how it ends.
struct Run {
    /// Begun by push to talk: until the brain heard a request, a voice error
    /// or a spoken stop ends it.
    voice: bool,
    busy: bool,
    tasks: HashSet<String>,
    begun: Instant,
    regular: Instant,
    response: Option<Instant>,
    last_frame: Instant,
}

const REPAINT: Duration = Duration::from_millis(250);
const PERIOD: Duration = Duration::from_secs(1);
/// A request the brain answered with nothing at all for this long failed.
const SILENCE: Duration = Duration::from_secs(90);

struct Worker {
    options: Options,
    shared: Shared,
    overlay: Option<Overlay>,
    inbox: Rc<RefCell<Inbox>>,
    cfg: Config,
    // Dropped before the brain: the session lets go of held keys first.
    client: Option<Client<WsTransport>>,
    brain: Option<Brain>,
    binding: Option<TargetBinding>,
    run: Option<Run>,
    talking: bool,
}

impl Worker {
    fn work(mut self) {
        loop {
            // With a session open the socket is read between commands, which
            // also answers the brain's keepalive.
            let wait = match (&self.client, self.run.is_some() || self.talking) {
                (None, _) => Duration::from_secs(3600),
                (Some(_), true) => Duration::ZERO,
                (Some(_), false) => Duration::from_millis(100),
            };
            let cmd = self.inbox.borrow_mut().next(wait);
            match cmd {
                Some(Cmd::Quit) => break,
                Some(c) => self.command(c),
                None => {}
            }
            if self.client.is_some()
                && let Err(e) = self.turn()
            {
                self.lost(e);
            }
        }
        if let Some(c) = &mut self.client {
            if self.run.is_some() {
                let _ = c.stop_all();
            }
            c.release_input();
        }
    }

    fn command(&mut self, c: Cmd) {
        match c {
            Cmd::Configure(cfg) => self.configure(*cfg),
            Cmd::Ask(_) if self.run.is_some() => {
                let why = "A task is running. Stop it first.";
                self.shared.update(|s| s.notice = Some(why.into()));
            }
            Cmd::Ask(text) => {
                let planned_only = self.cfg.effective_mode() == Mode::DryRun;
                self.shared.update(|s| {
                    s.begin(&text);
                    s.task.as_mut().expect("just begun").planned_only = planned_only;
                });
                let sent = self.prepare().and_then(|go| {
                    if go {
                        self.send_frame()?;
                        self.client().send_text(&text)?;
                        self.start_run(false);
                    }
                    Ok(())
                });
                self.report(sent);
            }
            // While a task runs the session is ready: say "stop" or add to it.
            Cmd::TalkStart if self.run.is_some() && self.cfg.stt != "off" => {
                self.talking = true;
                self.show(BuddyState::Listening);
            }
            Cmd::TalkStart => {
                if self.cfg.stt == "off" {
                    let why = "Voice is off. Turn it on in Settings, under Voice.";
                    self.shared.update(|s| s.notice = Some(why.into()));
                    return;
                }
                let asked = Rc::new(Cell::new(false));
                match self.prepare_with(&asked) {
                    // What was said while the question was open was not kept.
                    Ok(true) if asked.get() => {
                        self.end_talk();
                        self.ended(Outcome::Stopped);
                        let next = "Ready. Hold the talk shortcut and say it again.";
                        self.shared.update(|s| s.notice = Some(next.into()));
                    }
                    Ok(true) => {
                        self.talking = true;
                        self.show(BuddyState::Listening);
                    }
                    Ok(false) => self.end_talk(),
                    Err(e) => {
                        self.end_talk();
                        self.report(Err(e));
                    }
                }
            }
            Cmd::Audio(pcm) => {
                if self.talking
                    && let Err(e) = self.client().send_audio(&pcm)
                {
                    self.lost(e);
                }
            }
            Cmd::TalkEnd => {
                if self.talking && self.run.is_some() {
                    self.talking = false;
                    self.show(BuddyState::Working);
                    if let Err(e) = self.client().end_audio() {
                        self.lost(e);
                    }
                } else if std::mem::take(&mut self.talking) {
                    self.show(BuddyState::Thinking);
                    let planned_only = self.cfg.effective_mode() == Mode::DryRun;
                    self.shared.update(|s| {
                        s.begin("Voice request");
                        s.task.as_mut().expect("just begun").planned_only = planned_only;
                    });
                    let sent = self.send_frame().and_then(|_| self.client().end_audio());
                    if sent.is_ok() {
                        self.start_run(true);
                    }
                    self.report(sent);
                }
            }
            Cmd::Confirm { id, yes } => {
                if yes && self.shared.get().driving {
                    // Answered in the main window: wait until that is out of
                    // the way, so the step reaches the app behind it.
                    let start = Instant::now();
                    while guard::in_front() && start.elapsed() < Duration::from_secs(1) {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                self.shared.update(|s| {
                    if s.confirm.as_ref().is_some_and(|c| c.id == id) {
                        s.confirm = None;
                    }
                });
                if let Some(c) = &mut self.client
                    && let Err(e) = c.answer_confirm(&id, yes)
                {
                    self.lost(e);
                }
            }
            Cmd::Consent(_) => {} // no question is open any more
            Cmd::Stop => {
                self.halt(Outcome::Stopped);
            }
            Cmd::Quit => {}
        }
    }

    fn client(&mut self) -> &mut Client<WsTransport> {
        self.client.as_mut().expect("prepare() opened a session")
    }

    fn report(&mut self, result: Result<(), String>) {
        if let Err(e) = result {
            self.shared.update(|s| s.notice = Some(e));
            self.halt(Outcome::Failed);
        }
    }

    fn show(&self, b: BuddyState) {
        if let Some(o) = &self.overlay {
            o.set_state(b);
        }
        self.shared.update(|s| s.buddy = b);
    }

    fn configure(&mut self, cfg: Config) {
        if cfg == self.cfg && self.client.is_some() {
            return;
        }
        if self.run.is_some() {
            self.command(Cmd::Stop);
        }
        self.talking = false;
        self.close();
        if !cfg.same_brain(&self.cfg) {
            self.brain = None;
        }
        self.cfg = cfg;
        if let Err(e) = self.start_brain() {
            self.shared.update(|s| s.connection = Connection::Failed(e));
        }
    }

    fn close(&mut self) {
        self.client = None;
        self.binding = None;
        self.shared.update(|s| {
            s.confirm = None;
            s.consent = None;
        });
    }

    /// The session or the brain ended. The next request starts again.
    fn lost(&mut self, error: String) {
        let why = self.brain.as_mut().and_then(|b| b.process.exited());
        if why.is_some() {
            self.brain = None;
        }
        self.talking = false;
        self.close();
        let text = why.map_or(error.clone(), |w| format!("{error}\n{w}"));
        self.shared.update(|s| {
            s.note(text.clone());
            s.connection = Connection::Failed(text);
            s.end(Outcome::Failed);
        });
        self.run = None;
        self.show(BuddyState::Error);
    }

    fn start_brain(&mut self) -> Result<(), String> {
        if let Some(b) = &mut self.brain {
            match b.process.exited() {
                None => {
                    self.shared.update(|s| s.connection = Connection::Ready);
                    return Ok(());
                }
                Some(why) => self.shared.update(|s| s.note(why)),
            }
            self.brain = None;
        }
        self.shared.update(|s| s.connection = Connection::Starting);
        // One at a time in this process: between finding a free port and the
        // brain listening on it, another start would find the same one.
        static STARTING: Mutex<()> = Mutex::new(());
        let _turn = STARTING.lock().unwrap_or_else(|e| e.into_inner());
        let addr = free_addr()?;
        let token = owner::random_hex()?;
        let mut command = brain_command(&self.options.python, addr, &token, &self.cfg);
        command.envs(self.options.brain_env.iter().cloned());
        let process = StartedBrain::start(command, addr, brain::START_WAIT)?;
        self.shared.update(|s| {
            for n in process.notes() {
                s.note(n);
            }
            s.connection = Connection::Ready;
        });
        self.brain = Some(Brain {
            process,
            url: owner::url(addr),
            token,
            port: addr.port(),
        });
        Ok(())
    }

    fn open_session(&mut self) -> Result<(), String> {
        let mode = self.cfg.effective_mode();
        let target = self.cfg.target.clone();
        if mode == Mode::Background && target.is_none() {
            return Err("Background works inside one app. Choose the app first.".into());
        }
        let binding = match &target {
            Some(_) if self.options.fake => Some(freefall_client_core::runner::FAKE_TARGET),
            Some(name) => Some(win::find_target(name)?),
            None => None,
        };
        // The app was closed or started again since: a new instance, a new session.
        if self.client.is_some() && self.binding == binding {
            return Ok(());
        }
        self.close();
        let backends = if self.options.fake {
            freefall_client_core::fakes::backends(binding).0
        } else {
            let b = win::backends(binding, mode == Mode::Background)?;
            Backends {
                input: Box::new(OwnWindowGuard(b.input)),
                ..b
            }
        };
        let brain = self.brain.as_ref().ok_or("the brain is not running")?;
        let mut cfg = ClientConfig::new(freefall_windows::CLIENT_NAME);
        cfg.mode = mode;
        cfg.confirm = ConfirmPolicy::Ask;
        cfg.drive_consent = mode == Mode::Drive;
        cfg.owner_token = Some(brain.token.clone());
        if let (Some(binding), Some(name)) = (binding, target) {
            let display = private_display(binding, &backends.capture.displays(), &backends.capture.windows())
                .ok_or_else(|| format!("{name} has no visible window. Open or restore it first."))?;
            cfg.scope = CaptureScope::Private { display, binding, name };
        }
        let t = WsTransport::connect(&brain.url, Duration::from_secs(5))?;
        let mut c = Client::new(cfg, t, backends);
        if let Some(o) = &self.overlay {
            c.set_host(Box::new(Desktop(o.clone())));
        }
        let created = c.start(Duration::from_secs(10))?;
        let recipients = disclosure::recipients(&created, &disclosure::env_base_url);
        self.shared.update(|s| {
            s.connection = Connection::Ready;
            s.recipients = recipients;
            s.missing_key = created.missing_key_env.clone();
        });
        self.client = Some(c);
        self.binding = binding;
        Ok(())
    }

    /// Everything a request needs: a brain, a session, the user's consent and
    /// the input hooks. Ok(false): the user said no or stopped meanwhile.
    fn prepare(&mut self) -> Result<bool, String> {
        self.prepare_with(&Default::default())
    }

    /// `asked`: set when the consent question was shown.
    fn prepare_with(&mut self, asked: &Rc<Cell<bool>>) -> Result<bool, String> {
        self.start_brain()?;
        self.open_session()?;
        let recipients = self.shared.get().recipients;
        let (shared, inbox) = (self.shared.clone(), self.inbox.clone());
        let names = recipients.clone();
        let asked = asked.clone();
        // The core's gate decides whether to ask and keeps the answer; the
        // window shows the question and this waits, reading the socket.
        let ask = move |_: &str, idle: &mut dyn FnMut()| -> Option<String> {
            asked.set(true);
            shared.update(|s| s.consent = Some(names.clone()));
            let answer = loop {
                let cmd = inbox.borrow().rx.recv_timeout(Duration::from_millis(30));
                match cmd {
                    Ok(Cmd::Consent(yes)) => break if yes { "y" } else { "n" },
                    Ok(Cmd::Audio(_)) => {} // spoken before the yes: never kept
                    Ok(c) => {
                        let ends = matches!(c, Cmd::Stop | Cmd::Quit | Cmd::Configure(_));
                        inbox.borrow_mut().later.push_back(c);
                        if ends {
                            break "n";
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => idle(),
                    Err(RecvTimeoutError::Disconnected) => break "n",
                }
            };
            shared.update(|s| s.consent = None);
            Some(answer.into())
        };
        let mut gate = Gate::new(self.options.consent_file.clone(), false, Box::new(ask));
        let c = self.client.as_mut().expect("open_session opened it");
        let accepted = gate.check(&recipients, &mut |_| {}, &mut || {
            c.keep_alive(Duration::from_millis(10))
        });
        if let Err(e) = &accepted
            && e.starts_with("cannot keep")
        {
            return Err(format!("Your answer could not be saved, so nothing was shared: {e}"));
        }
        if accepted.is_err() || self.inbox.borrow_mut().stop_waits() {
            self.halt(Outcome::Stopped);
            return Ok(false);
        }
        let fake = self.options.fake;
        let c = self.client();
        if !fake && !c.has_monitor() {
            let monitor = win::monitor::Monitor::start()?;
            c.set_user_monitor(Box::new(move || monitor.drain()));
        }
        if self.cfg.effective_mode() == Mode::Drive && !fake {
            self.shared.update(|s| s.driving = true);
            // The window hides itself for Drive; let the app behind it come forward.
            std::thread::sleep(Duration::from_millis(350));
        }
        self.client().resume();
        Ok(true)
    }

    fn send_frame(&mut self) -> Result<(), String> {
        let c = self.client();
        if !c.capture_once()? {
            c.log.push("no frame was sent".into());
        }
        Ok(())
    }

    fn start_run(&mut self, voice: bool) {
        let now = Instant::now();
        self.run = Some(Run {
            voice,
            busy: false,
            tasks: HashSet::new(),
            begun: now,
            regular: now + PERIOD,
            response: None,
            last_frame: now,
        });
    }

    /// The brain ended the task. The session stays for the next request, and
    /// refuses commands until then: with no task open the stop hooks are off.
    fn ended(&mut self, outcome: Outcome) {
        if let Some(c) = &mut self.client {
            c.hold();
        }
        self.finish(outcome);
    }

    /// This side ends the task: the user stopped it or it failed here. The
    /// brain is told, and the session closes, so nothing it sent before it
    /// heard can run later.
    fn halt(&mut self, outcome: Outcome) {
        if let Some(c) = &mut self.client {
            let _ = c.stop_all();
        }
        self.end_talk();
        if let Some(o) = &self.overlay {
            o.clear();
        }
        self.finish(outcome);
        self.close();
    }

    fn end_talk(&mut self) {
        self.talking = false;
        self.shared.update(|s| s.talk_ended += 1);
    }

    fn finish(&mut self, outcome: Outcome) {
        self.run = None;
        if let Some(c) = &mut self.client {
            c.idle();
        }
        self.shared.update(|s| s.end(outcome));
        if let Some(o) = &self.overlay {
            o.set_state(self.shared.get().buddy);
        }
    }

    /// One round of the session: read the brain, run what it asks, and send a
    /// frame when one is due (the cadence of `runner::wait_for_task`).
    fn turn(&mut self) -> Result<(), String> {
        let Some(c) = &mut self.client else { return Ok(()) };
        let wait = match &self.run {
            Some(_) => Duration::from_millis(50),
            None => Duration::from_millis(5),
        };
        let event = c.pump(wait)?;
        // Steps are listed first: the results of a batch come with it.
        if let Some(e) = event {
            self.event(e);
        }
        self.collect();
        let Some(c) = &mut self.client else { return Ok(()) };
        if self.run.is_none() && !self.talking {
            return Ok(());
        }
        c.poll_user()?;
        let took_over = c.take_takeover();
        if took_over {
            let why = "You used the mouse or keyboard, so Freefall stopped.";
            self.shared.update(|s| s.notice = Some(why.into()));
        }
        if c.stopped() || took_over {
            self.halt(Outcome::Stopped);
            return Ok(());
        }
        if self.run.is_none() {
            return Ok(());
        }
        let now = Instant::now();
        let run = self.run.as_mut().expect("checked above");
        if !run.busy && run.tasks.is_empty() && now - run.begun > SILENCE {
            self.report(Err("The brain did not answer. Try again.".into()));
            return Ok(());
        }
        let actions = c.take_background_actions();
        if actions != 0 {
            let burst = actions > 1 || run.response.is_some();
            run.response = Some(now + if burst { REPAINT * 2 } else { REPAINT });
        }
        let due = run
            .response
            .unwrap_or(run.regular)
            .min(run.regular + REPAINT)
            .max(run.last_frame + REPAINT);
        if now >= due {
            c.capture_once()?;
            run.response = run.response.filter(|at| *at > now);
            run.last_frame = Instant::now();
            if now >= run.regular {
                run.regular = run.last_frame + PERIOD;
            }
        }
        Ok(())
    }

    /// Results and notes the session gathered, for the window.
    fn collect(&mut self) {
        let Some(c) = &mut self.client else { return };
        if c.results.is_empty() && c.log.is_empty() {
            return;
        }
        let results = std::mem::take(&mut c.results);
        let log = std::mem::take(&mut c.log);
        self.shared.update(|s| {
            for l in log {
                s.note(l);
            }
            let Some(t) = &mut s.task else { return };
            for r in results {
                if let Some(step) = t.steps.iter_mut().find(|x| x.cmd_id == r.cmd_id) {
                    step.ok = Some(r.ok);
                    step.error = r.error;
                }
            }
        });
    }

    fn event(&mut self, e: BrainEvent) {
        match e {
            BrainEvent::Label(l) => {
                let rest = matches!(l.label.as_str(), "Listening" | "Paused");
                match &mut self.run {
                    Some(run) if !rest => run.busy = true,
                    // The brain rests again after it worked: the task is over.
                    Some(run) if run.busy => {
                        self.ended(if l.label == "Paused" {
                            Outcome::Stopped
                        } else {
                            Outcome::Done
                        });
                        return;
                    }
                    // "Stop", said with nothing else running.
                    Some(run) if run.voice && run.tasks.is_empty() && l.label == "Paused" => {
                        self.ended(Outcome::Stopped);
                        return;
                    }
                    _ => {}
                }
                if self.run.is_some() && !self.talking {
                    self.show(state::buddy(&l.label));
                }
            }
            BrainEvent::Commands(batch) => {
                self.shared.update(|s| {
                    let Some(t) = &mut s.task else { return };
                    for c in batch.cmds {
                        if let Some(text) = state::describe(&c.line, c.confirmed == Some(true)) {
                            t.steps.push(Step {
                                cmd_id: c.cmd_id,
                                text,
                                ok: None,
                                error: None,
                            });
                        }
                    }
                });
            }
            BrainEvent::Say(say) => {
                if let Some(o) = &self.overlay {
                    o.say(&say.text);
                }
                self.shared.update(|s| {
                    if let Some(t) = &mut s.task {
                        t.replies.push(say.text);
                    }
                });
            }
            BrainEvent::ConfirmRequest(r) => {
                self.show(BuddyState::Waiting);
                let seconds = r.countdown_s.clamp(1.0, 600.0);
                self.shared.update(|s| {
                    s.confirm = Some(Confirm {
                        id: r.confirm_id,
                        summary: r.summary,
                        until: Instant::now() + Duration::from_secs_f64(seconds),
                        seconds,
                    });
                });
            }
            BrainEvent::Error(e) => {
                self.shared.update(|s| s.notice = Some(e.message));
                let Some(run) = &self.run else { return };
                let idle = !run.busy && run.tasks.is_empty();
                // Refused before a task existed: none will ever end. A voice
                // error while a task runs is only about what was just said.
                let over = match e.code.as_str() {
                    "missing_key" | "dry_run_only" | "bad_config" => true,
                    "bad_event" => idle,
                    code => code.starts_with("audio") && run.voice && idle,
                };
                if over {
                    self.halt(Outcome::Failed);
                }
            }
            BrainEvent::TaskUpdated(t) => {
                let Some(run) = &mut self.run else { return };
                let id = t.task_id.to_string();
                let ended = matches!(t.state.as_str(), "done" | "stopped");
                if !ended {
                    run.tasks.insert(id);
                    if t.state == "active" {
                        self.shared.update(|s| {
                            if let Some(task) = &mut s.task {
                                task.title = t.title;
                            }
                        });
                    }
                } else if run.tasks.remove(&id) && run.tasks.is_empty() {
                    self.ended(if t.state == "done" {
                        Outcome::Done
                    } else {
                        Outcome::Stopped
                    });
                }
            }
            BrainEvent::SessionCreated(_) | BrainEvent::AxQuery(_) | BrainEvent::Other(_) => {}
        }
    }
}

/// The overlay and the Start menu, for the session.
struct Desktop(Overlay);

fn draw_verb(line: &str) -> String {
    let verb: String = line
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_alphabetic() || *c == '_')
        .collect();
    freefall_lines::draw::alias(&verb.to_ascii_lowercase())
}

impl Host for Desktop {
    fn draws(&self, line: &str) -> bool {
        let verb = draw_verb(line);
        verb == "point" || freefall_lines::draw::is_any_draw_verb(&verb)
    }
    fn draw(
        &mut self,
        line: &str,
        mapping: Option<Mapping>,
        element: Option<[f64; 4]>,
        secure: &[[f64; 4]],
    ) -> Result<(), String> {
        let placeless = matches!(draw_verb(line).as_str(), "clear" | "erase" | "answer");
        let mapping = match mapping {
            Some(m) => m,
            None if placeless => Mapping {
                region: [0.0, 0.0, 1.0, 1.0],
                frame: [1, 1],
            },
            None => return Err("no_frame_mapping".into()),
        };
        self.0.run_line(line, &mapping, element, secure)
    }
    fn acting_at(&mut self, x: f64, y: f64) {
        self.0.fly_to(x, y, None);
    }
    fn open(&mut self, name: &str) -> Result<String, String> {
        opener::open(name)
    }
}

pub fn default_consent_file() -> Option<PathBuf> {
    consent::default_path()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::State;
    use std::sync::Arc;

    #[test]
    fn a_scripted_model_never_acts_and_drive_needs_consent() {
        let mut c = Config {
            scripted: true,
            drive_consent: true,
            ..Config::default()
        };
        for (asked, gets) in [
            (Mode::Drive, Mode::DryRun),
            (Mode::Background, Mode::DryRun),
            (Mode::Guide, Mode::Guide),
        ] {
            c.mode = Some(asked);
            assert_eq!(c.effective_mode(), gets);
        }
        c.scripted = false;
        c.mode = Some(Mode::Drive);
        assert_eq!(c.effective_mode(), Mode::Drive);
        c.drive_consent = false;
        assert_eq!(c.effective_mode(), Mode::DryRun);
        assert_eq!(Config::default().effective_mode(), Mode::DryRun);
    }

    #[test]
    fn the_brain_gets_the_chosen_keys_by_environment_only() {
        let mut cfg = Config {
            provider: "openai:gpt-6-luna".into(),
            stt: "off".into(),
            ..Config::default()
        };
        cfg.keys.insert("OPENAI_API_KEY".into(), "sk-secret".into());
        let c = brain_command(Path::new("python"), "127.0.0.1:8765".parse().unwrap(), "tok", &cfg);
        let args: Vec<String> = c.get_args().map(|a| a.to_string_lossy().into()).collect();
        assert!(args.join(" ").ends_with("--app-provider openai:gpt-6-luna --stt off"));
        assert!(args.contains(&"--only-named-hosted".to_string()));
        assert!(!args.join(" ").contains("sk-secret") && !args.join(" ").contains("tok"));
        let env = |n: &str| {
            c.get_envs()
                .find(|(k, _)| *k == n)
                .and_then(|(_, v)| v.map(|v| v.to_owned()))
        };
        assert_eq!(env("OPENAI_API_KEY").unwrap(), "sk-secret");
        assert_eq!(env("FREEFALL_APP_KEYS").unwrap(), "OPENAI_API_KEY");
    }

    #[test]
    fn drawing_verbs_are_told_from_input() {
        assert_eq!(draw_verb("point 1 2 \"x\""), "point");
        assert!(freefall_lines::draw::is_any_draw_verb(&draw_verb("box #3")));
        for line in ["click 1 2", "type \"box 1 2 3 4\"", "press return", "say \"point\""] {
            let verb = draw_verb(line);
            assert!(
                verb != "point" && !freefall_lines::draw::is_any_draw_verb(&verb),
                "{line}"
            );
        }
    }

    struct Rig {
        engine: Engine,
        shared: Shared,
        dir: PathBuf,
    }

    /// The engine with the fake desktop and the real brain, when
    /// FREEFALL_PYTHON names a Python that has it.
    fn rig(name: &str, provider: &str, mode: Mode) -> Option<Rig> {
        rig_with(name, provider, mode, "fake:search", &[])
    }

    fn rig_with(name: &str, provider: &str, mode: Mode, stt: &str, env: &[(&str, &str)]) -> Option<Rig> {
        let Some(python) = std::env::var_os("FREEFALL_PYTHON").map(PathBuf::from) else {
            eprintln!("skipped: set FREEFALL_PYTHON to a Python with the brain installed");
            return None;
        };
        let dir = std::env::temp_dir().join(format!("freefall-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shared = Shared::new(Arc::new(|| {}));
        let options = Options {
            python,
            fake: true,
            consent_file: Some(dir.join("consent.json")),
            brain_env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        };
        let engine = Engine::start(options, shared.clone(), None);
        let cfg = Config {
            provider: provider.into(),
            scripted: provider == "fake:demo",
            stt: stt.into(),
            mode: Some(mode),
            target: (mode == Mode::Background).then(|| "FixtureApp".into()),
            drive_consent: true,
            ..Config::default()
        };
        engine.tx.send(Cmd::Configure(Box::new(cfg))).unwrap();
        Some(Rig { engine, shared, dir })
    }

    /// Seconds to wait for a step: long only when a real model takes part.
    fn limit() -> u64 {
        if std::env::var_os("FREEFALL_E2E_PROVIDER").is_some() {
            150
        } else {
            30
        }
    }

    impl Rig {
        fn send(&self, c: Cmd) {
            self.engine.tx.send(c).unwrap();
        }
        fn until(&self, what: &str, f: impl Fn(&State) -> bool) -> State {
            let start = Instant::now();
            loop {
                let s = self.shared.get();
                if f(&s) {
                    return s;
                }
                let (c, t, n) = (&s.connection, &s.task, &s.notice);
                assert!(
                    start.elapsed() < Duration::from_secs(limit()),
                    "no {what}: {c:?} {t:?} {n:?} {:?}",
                    s.log
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn ended(s: &State) -> bool {
        s.task.as_ref().is_some_and(|t| t.outcome != Outcome::Running)
    }

    #[test]
    fn a_demo_task_asks_once_then_runs_to_its_end() {
        let Some(r) = rig("demo", "fake:demo", Mode::DryRun) else {
            return;
        };
        r.send(Cmd::Ask("show me a dry run".into()));
        let s = r.until("consent question", |s| s.consent.is_some());
        assert_eq!(
            s.consent.unwrap(),
            Vec::<String>::new(),
            "the demo sends nothing anywhere"
        );
        assert!(s.task.unwrap().steps.is_empty(), "nothing runs before the yes");
        r.send(Cmd::Consent(true));
        let s = r.until("end", ended);
        let t = s.task.unwrap();
        assert_eq!(t.outcome, Outcome::Done, "{:?}", s.notice);
        assert!(!t.steps.is_empty());
        assert!(t.steps.iter().all(|x| x.ok == Some(true)), "{:?}", t.steps);
        // The yes is kept: the second request asks nothing.
        r.send(Cmd::Ask("show me a dry run".into()));
        let s = r.until("second end", |s| s.history.len() == 1 && ended(s));
        assert_eq!(s.task.unwrap().outcome, Outcome::Done);
        assert!(r.dir.join("consent.json").is_file());
    }

    #[test]
    fn a_no_shares_nothing_and_a_stop_ends_the_task() {
        let Some(r) = rig("stop", "fake:demo", Mode::DryRun) else {
            return;
        };
        r.send(Cmd::Ask("show me a dry run".into()));
        r.until("consent question", |s| s.consent.is_some());
        r.send(Cmd::Consent(false));
        let s = r.until("end", ended);
        assert_eq!(s.task.unwrap().outcome, Outcome::Stopped);
        assert!(!r.dir.join("consent.json").exists());

        r.send(Cmd::Ask("show me a dry run".into()));
        r.until("consent question", |s| s.consent.is_some());
        r.send(Cmd::Stop); // while the question is open
        let s = r.until("end", |s| s.history.len() == 1 && ended(s));
        assert_eq!(s.task.unwrap().outcome, Outcome::Stopped);

        r.send(Cmd::Ask("show me a dry run".into()));
        r.until("consent question", |s| s.consent.is_some());
        r.send(Cmd::Consent(true));
        r.send(Cmd::Stop); // right after the yes
        let s = r.until("stop", ended);
        assert_eq!(s.task.unwrap().outcome, Outcome::Stopped);
        // And it works again afterwards.
        r.send(Cmd::Ask("show me a dry run".into()));
        let s = r.until("end", |s| s.history.len() == 3 && ended(s));
        assert_eq!(s.task.unwrap().outcome, Outcome::Done, "{:?} {:?}", s.notice, s.log);
    }

    #[test]
    fn a_tap_on_the_talk_shortcut_leaves_a_running_task_alone() {
        // A slow script, so the tap falls inside the task.
        let env = [("FREEFALL_FAKE_CHUNK_MS", "80")];
        let Some(r) = rig_with("tap", "fake:demo", Mode::DryRun, "fake:search", &env) else {
            return;
        };
        r.send(Cmd::Ask("show me a dry run".into()));
        r.until("consent question", |s| s.consent.is_some());
        r.send(Cmd::Consent(true));
        r.until("first step", |s| s.task.as_ref().is_some_and(|t| !t.steps.is_empty()));
        r.send(Cmd::TalkStart);
        r.send(Cmd::TalkEnd);
        let s = r.until("voice error", |s| s.notice.is_some());
        assert!(s.running(), "the task goes on, with its stop hooks: {:?}", s.task);
        let s = r.until("end", ended);
        assert_eq!(s.task.unwrap().outcome, Outcome::Done);
    }

    #[test]
    fn a_stop_mid_task_ends_it_for_good() {
        let env = [("FREEFALL_FAKE_CHUNK_MS", "80")];
        let Some(r) = rig_with("midstop", "fake:demo", Mode::DryRun, "fake:search", &env) else {
            return;
        };
        r.send(Cmd::Ask("show me a dry run".into()));
        r.until("consent question", |s| s.consent.is_some());
        r.send(Cmd::Consent(true));
        r.until("first step", |s| s.task.as_ref().is_some_and(|t| !t.steps.is_empty()));
        r.send(Cmd::Stop);
        let steps = r.until("stop", ended).task.unwrap().steps.len();
        std::thread::sleep(Duration::from_secs(2));
        let t = r.shared.get().task.unwrap();
        assert_eq!((t.outcome, t.steps.len()), (Outcome::Stopped, steps));
    }

    #[test]
    fn a_spoken_stop_and_the_first_voice_request_end_cleanly() {
        let Some(r) = rig_with("voice", "fake:demo", Mode::DryRun, "fake:stop", &[]) else {
            return;
        };
        let second = || vec![1u8; 24_000 * 2];
        r.send(Cmd::TalkStart);
        r.until("consent question", |s| s.consent.is_some());
        r.send(Cmd::Audio(second()));
        r.send(Cmd::TalkEnd);
        r.send(Cmd::Consent(true));
        let s = r.until("hint", |s| s.notice.is_some());
        assert!(s.notice.unwrap().contains("say it again") && !r.shared.get().running());
        r.send(Cmd::TalkStart);
        r.send(Cmd::Audio(second()));
        r.send(Cmd::TalkEnd);
        let s = r.until("end", ended);
        assert_eq!(s.task.unwrap().outcome, Outcome::Stopped, "{:?}", s.notice);
    }

    #[test]
    fn an_answer_that_cannot_be_saved_says_so() {
        let Some(r) = rig("unsaved", "fake:demo", Mode::DryRun) else {
            return;
        };
        // A folder where the file goes: the write fails.
        std::fs::create_dir_all(r.dir.join("consent.json")).unwrap();
        r.send(Cmd::Ask("show me a dry run".into()));
        r.until("consent question", |s| s.consent.is_some());
        r.send(Cmd::Consent(true));
        let s = r.until("end", ended);
        assert!(s.notice.unwrap().contains("could not be saved"));
    }

    /// The real capture, UI Automation and hooks against upstream's fixture
    /// window: Background only, so the pointer and the keyboard are untouched.
    /// Needs FREEFALL_WINDOWS_E2E=1, FREEFALL_PYTHON and FREEFALL_FIXTURE
    /// (`freefall-fixture.exe` of `clients/windows`).
    #[test]
    fn background_works_in_the_fixture_window_and_asks_before_a_risky_step() {
        use std::io::{BufRead, BufReader};
        if std::env::var("FREEFALL_WINDOWS_E2E").as_deref() != Ok("1") {
            eprintln!("skipped: set FREEFALL_WINDOWS_E2E=1");
            return;
        }
        let dir = std::env::temp_dir().join(format!("freefall-app-real-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("script.txt");
        std::fs::write(
            &script,
            std::env::var("FREEFALL_E2E_SCRIPT")
                .unwrap_or("type #1 \"hello from freefall\"\npress #3\ndone \"ok\"\n".into()),
        )
        .unwrap();
        // SAFETY: only the brain this test starts reads it, after this line.
        unsafe { std::env::set_var("FREEFALL_FAKE_SCRIPT_FILE", &script) };
        let mut fixture = Command::new(std::env::var_os("FREEFALL_FIXTURE").expect("FREEFALL_FIXTURE"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(fixture.stdout.take().unwrap()).lines();
        assert!(out.next().unwrap().unwrap().starts_with("ready"));
        std::thread::sleep(Duration::from_millis(500));

        let shared = Shared::new(Arc::new(|| {}));
        let options = Options {
            python: std::env::var_os("FREEFALL_PYTHON").expect("FREEFALL_PYTHON").into(),
            fake: false,
            consent_file: Some(dir.join("consent.json")),
            brain_env: Vec::new(),
        };
        let r = Rig {
            engine: Engine::start(options, shared.clone(), None),
            shared,
            dir,
        };
        r.send(Cmd::Configure(Box::new(Config {
            // A real model instead of the script, for example "chatgpt:default":
            // it sees the fixture window and nothing else of this screen.
            provider: std::env::var("FREEFALL_E2E_PROVIDER").unwrap_or("fake:scripted".into()),
            stt: "off".into(),
            mode: Some(Mode::Background),
            target: Some("freefall-fixture".into()),
            ..Config::default()
        })));
        r.send(Cmd::Ask(
            "Type exactly: hello from freefall (in the Name field). Then press the button \"Press me\" once.".into(),
        ));
        r.until("consent question", |s| s.consent.is_some());
        r.send(Cmd::Consent(true));
        println!("shared with: {:?}", r.shared.get().recipients);
        let s = loop {
            let s = r.until("end or question", |s| ended(s) || s.confirm.is_some());
            let Some(c) = &s.confirm else { break s };
            println!("asked: {}", c.summary);
            r.send(Cmd::Confirm {
                id: c.id.clone(),
                yes: true,
            });
            r.until("the answer to be taken", |s| s.confirm.as_ref() != Some(c));
        };
        println!("{:?}\n{:?}\n{:?}", s.task, s.notice, s.log);
        let _ = fixture.kill();
        let pressed: Vec<String> = out.map_while(Result::ok).collect();
        let _ = fixture.wait();
        assert_eq!(pressed, ["pressed name=hello from freefall"]);
        assert_eq!(s.task.unwrap().outcome, Outcome::Done);
    }
}
