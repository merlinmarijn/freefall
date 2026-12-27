//! The Codex CLI's sign-in, for the ChatGPT plan. The brain's own code finds
//! and checks the CLI and runs it (`providers/chatgpt.py`); this only asks it
//! for one word. The sign-in itself is Codex's, in the browser: no password,
//! token or account name passes through Freefall.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const STATUS: &str = "from freefall.providers import chatgpt as c
p = c.find_codex()
print(c.login_status(p) if p else 'missing')";

/// `codex login` opens the browser and waits for the user there.
const SIGN_IN: &str = "from freefall.providers import chatgpt as c
p = c.find_codex()
if p: c._run([p, 'login'], timeout=300)
print(c.login_status(p) if p else 'missing')";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    SignedIn,
    SignedOut,
    /// Codex is signed in with an API key: that is not a ChatGPT plan.
    ApiKey,
    Missing,
    Unknown,
}

fn read(output: &str) -> Plan {
    match output.lines().last().unwrap_or_default().trim() {
        "chatgpt" => Plan::SignedIn,
        "signed-out" => Plan::SignedOut,
        "api-key" => Plan::ApiKey,
        "missing" => Plan::Missing,
        _ => Plan::Unknown,
    }
}

pub struct CodexPlan {
    python: PathBuf,
    plan: Option<Plan>,
    running: Option<Receiver<Plan>>,
    pub signing_in: bool,
}

impl CodexPlan {
    pub fn new(python: PathBuf) -> Self {
        CodexPlan {
            python,
            plan: None,
            running: None,
            signing_in: false,
        }
    }

    /// The last answer; None while the first one is on its way.
    pub fn plan(&self) -> Option<Plan> {
        self.plan
    }

    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub fn check(&mut self) {
        self.run(STATUS);
    }

    pub fn sign_in(&mut self) {
        self.signing_in = true;
        self.run(SIGN_IN);
    }

    fn run(&mut self, code: &str) {
        let mut command = Command::new(&self.python);
        command
            .args(["-I", "-B", "-c", code])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let plan = match command.output() {
                Ok(o) => read(&String::from_utf8_lossy(&o.stdout)),
                Err(_) => Plan::Unknown,
            };
            let _ = tx.send(plan);
        });
        self.running = Some(rx);
    }

    /// Takes an answer that arrived. Asks the first time it is called.
    pub fn poll(&mut self) {
        if self.plan.is_none() && self.running.is_none() {
            self.check();
        }
        let Some(rx) = &self.running else { return };
        let plan = match rx.try_recv() {
            Ok(p) => p,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Plan::Unknown,
        };
        self.plan = Some(plan);
        self.running = None;
        self.signing_in = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_chatgpt_sign_in_counts_as_signed_in() {
        assert_eq!(read("chatgpt\r\n"), Plan::SignedIn);
        assert_eq!(read("api-key"), Plan::ApiKey);
        assert_eq!(read("signed-out"), Plan::SignedOut);
        assert_eq!(read("missing"), Plan::Missing);
        assert_eq!(read(""), Plan::Unknown);
    }
}
