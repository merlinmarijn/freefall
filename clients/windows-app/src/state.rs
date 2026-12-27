//! What the window shows. The engine writes it, the UI only reads it.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use freefall_app_overlay::BuddyState;
use freefall_client_core::lines::{self, Line};

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Connection {
    #[default]
    Off,
    Starting,
    Ready,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub cmd_id: String,
    pub text: String,
    /// None while it runs.
    pub ok: Option<bool>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Running,
    Done,
    Stopped,
    Failed,
}

#[derive(Debug, Clone)]
pub struct Task {
    pub title: String,
    pub started: Instant,
    pub seconds: Option<u64>,
    pub steps: Vec<Step>,
    pub replies: Vec<String>,
    pub outcome: Outcome,
    /// Dry-run: the steps were planned, not done.
    pub planned_only: bool,
}

/// A question only the user may answer. The brain takes a timeout as a no.
#[derive(Debug, Clone, PartialEq)]
pub struct Confirm {
    pub id: String,
    pub summary: String,
    pub until: Instant,
    pub seconds: f64,
}

#[derive(Debug, Clone, Default)]
pub struct State {
    pub connection: Connection,
    pub buddy: BuddyState,
    /// The running task, else the last one.
    pub task: Option<Task>,
    pub history: VecDeque<Task>,
    pub confirm: Option<Confirm>,
    /// Who would receive the screen, while the engine waits for a first yes.
    /// Empty: everything stays on this computer.
    pub consent: Option<Vec<String>>,
    /// The hosted services the connected brain reported.
    pub recipients: Vec<String>,
    pub missing_key: Option<String>,
    pub notice: Option<String>,
    /// Drive acts now: the window keeps out of its way.
    pub driving: bool,
    /// Counts the recordings the engine gave up on: the window lets go of
    /// the microphone when it changes.
    pub talk_ended: u64,
    /// Local notes for the Details view and bug reports; typed text is
    /// already replaced by its length (`typed::without_typed_text`).
    pub log: VecDeque<String>,
}

pub const KEEP_HISTORY: usize = 30;
const KEEP_LOG: usize = 200;

impl State {
    pub fn running(&self) -> bool {
        self.task.as_ref().is_some_and(|t| t.outcome == Outcome::Running)
    }

    pub fn note(&mut self, line: String) {
        self.log.push_back(line);
        while self.log.len() > KEEP_LOG {
            self.log.pop_front();
        }
    }

    pub fn begin(&mut self, title: &str) {
        if let Some(last) = self.task.take() {
            self.history.push_front(last);
            self.history.truncate(KEEP_HISTORY);
        }
        self.notice = None;
        self.task = Some(Task {
            title: title.to_string(),
            started: Instant::now(),
            seconds: None,
            steps: Vec::new(),
            replies: Vec::new(),
            outcome: Outcome::Running,
            planned_only: false,
        });
    }

    pub fn end(&mut self, outcome: Outcome) {
        self.confirm = None;
        self.driving = false;
        self.buddy = match outcome {
            Outcome::Done => BuddyState::Done,
            Outcome::Failed => BuddyState::Error,
            _ => BuddyState::Idle,
        };
        if let Some(t) = &mut self.task
            && t.outcome == Outcome::Running
        {
            t.outcome = outcome;
            t.seconds = Some(t.started.elapsed().as_secs());
            for s in t.steps.iter_mut().filter(|s| s.ok.is_none()) {
                s.ok = Some(false);
            }
        }
    }
}

/// The state shared with the UI, and how to wake it.
#[derive(Clone)]
pub struct Shared {
    state: Arc<Mutex<State>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Shared {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Shared {
            state: Default::default(),
            wake,
        }
    }
    pub fn update<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let r = f(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()));
        (self.wake)();
        r
    }
    pub fn get(&self) -> State {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// The companion's state for a protocol label (`BuddyState.init(label:)`).
/// "Listening" is the brain's resting label: the app listens only while its
/// microphone is open, so it shows as idle here.
pub fn buddy(label: &str) -> BuddyState {
    match label {
        "Thinking" => BuddyState::Thinking,
        "Working" => BuddyState::Working,
        "Paused" => BuddyState::Paused,
        "Waiting for you" => BuddyState::Waiting,
        _ => BuddyState::Idle,
    }
}

/// One command line in plain words, or None for a line that is no step
/// (say, done, notes). `hidden`: the text may be a password.
pub fn describe(line: &str, hidden: bool) -> Option<String> {
    let clip = |t: &str| {
        let t = t.replace(['\n', '\r'], " ");
        match t.char_indices().nth(60) {
            Some((i, _)) => format!("{}...", &t[..i]),
            None => t,
        }
    };
    let typed = |t: &str| {
        if hidden {
            "Type hidden text".to_string()
        } else {
            format!("Type \"{}\"", clip(t))
        }
    };
    let Ok(parsed) = lines::parse(line) else {
        // Drawing lines have their own grammar; the verb says enough.
        let verb = line.split_whitespace().next()?.to_ascii_lowercase();
        return (!matches!(verb.as_str(), "clear" | "erase")).then(|| "Draw on the screen".into());
    };
    Some(match parsed {
        Line::Move { .. } => "Move the pointer".into(),
        Line::Click { count: 2, .. } | Line::Double { .. } => "Double-click".into(),
        Line::Click { .. } | Line::PressElement { .. } => "Click".into(),
        Line::Drag { .. } => "Drag".into(),
        Line::Scroll { .. } => "Scroll".into(),
        Line::Type { text } | Line::TypeElement { text, .. } => typed(&text),
        Line::Press { keys } => format!("Press {}", keys.join("+").replace("control", "ctrl")),
        Line::Hold { key } => format!("Hold {key}"),
        Line::Release { key } => format!("Release {key}"),
        Line::Wait { .. } => "Wait".into(),
        Line::FocusElement { .. } => "Focus a field".into(),
        Line::Open { target } => format!("Open {}", clip(&target)),
        Line::NoInput { verb } if verb == "point" => "Point at the screen".into(),
        Line::NoInput { .. } => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_read_as_plain_words_and_hide_a_confirmed_secret() {
        assert_eq!(describe("click 10 20", false).unwrap(), "Click");
        assert_eq!(describe("type \"Jev\"", false).unwrap(), "Type \"Jev\"");
        assert_eq!(describe("type \"hunter2\"", true).unwrap(), "Type hidden text");
        assert_eq!(describe("press ctrl+s", false).unwrap(), "Press ctrl+s");
        assert_eq!(describe("say \"hi\"", false), None);
        assert_eq!(describe("clear", false), None);
        assert_eq!(describe("box 1 2 3 4", false).unwrap(), "Draw on the screen");
        let long = format!("type \"{}\"", "é".repeat(100));
        assert!(describe(&long, false).unwrap().ends_with("...\""));
    }

    #[test]
    fn a_finished_task_moves_to_history_when_the_next_begins() {
        let mut s = State::default();
        s.begin("one");
        assert!(s.running());
        s.task.as_mut().unwrap().steps.push(Step {
            cmd_id: "c".into(),
            text: "Click".into(),
            ok: None,
            error: None,
        });
        s.end(Outcome::Stopped);
        s.end(Outcome::Done);
        assert_eq!(
            s.task.as_ref().unwrap().outcome,
            Outcome::Stopped,
            "the first end counts"
        );
        assert_eq!(s.task.as_ref().unwrap().steps[0].ok, Some(false));
        s.begin("two");
        assert_eq!(s.history[0].title, "one");
    }
}
