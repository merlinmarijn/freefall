//! The on-device speech model, through the brain's own command
//! (`freefall speech-model`): it downloads pinned files and checks them.

use std::io::{BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

const MODEL: &str = "parakeet:v3";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Installed,
    Busy(String),
    /// Not downloaded; why the last try failed.
    Missing(Option<String>),
}

enum Update {
    Line(String),
    End(bool),
}

pub struct SpeechModel {
    python: PathBuf,
    status: Option<Status>,
    running: Option<(Receiver<Update>, bool)>,
    finished: bool,
}

impl SpeechModel {
    pub fn new(python: PathBuf) -> Self {
        SpeechModel {
            python,
            status: None,
            running: None,
            finished: false,
        }
    }

    pub fn status(&self) -> Status {
        self.status.clone().unwrap_or(Status::Busy("Checking".into()))
    }

    /// True once after a download succeeded.
    pub fn take_finished(&mut self) -> bool {
        std::mem::take(&mut self.finished)
    }

    pub fn install(&mut self) {
        self.run("install");
    }

    fn run(&mut self, action: &str) {
        let installing = action == "install";
        self.status = Some(Status::Busy(
            if installing {
                "Starting the download"
            } else {
                "Checking"
            }
            .into(),
        ));
        let child = Command::new(&self.python)
            .args(["-I", "-B", "-u", "-m", "freefall.cli", "speech-model", action, MODEL])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                self.status = Some(Status::Missing(Some(format!("Cannot start: {e}"))));
                return;
            }
        };
        let (tx, rx) = channel();
        let streams: [Option<Box<dyn Read + Send>>; 2] = [
            child.stdout.take().map(|s| Box::new(s) as _),
            child.stderr.take().map(|s| Box::new(s) as _),
        ];
        let readers: Vec<_> = streams
            .into_iter()
            .flatten()
            .map(|s| {
                let tx = tx.clone();
                std::thread::spawn(move || {
                    // Progress may rewrite one line with \r, so split on both.
                    let mut line = Vec::new();
                    for b in BufReader::new(s).bytes().map_while(Result::ok) {
                        if b != b'\n' && b != b'\r' {
                            line.push(b);
                        } else if !line.is_empty() {
                            let _ = tx.send(Update::Line(String::from_utf8_lossy(&line).trim().into()));
                            line.clear();
                        }
                    }
                })
            })
            .collect();
        std::thread::spawn(move || {
            for r in readers {
                let _ = r.join();
            }
            let _ = tx.send(Update::End(child.wait().is_ok_and(|s| s.success())));
        });
        self.running = Some((rx, installing));
    }

    pub fn poll(&mut self) {
        if self.status.is_none() {
            self.run("status");
        }
        let Some((rx, installing)) = self.running.take() else {
            return;
        };
        for u in rx.try_iter() {
            match u {
                Update::Line(l) => {
                    if let Some(s) = read(&l) {
                        self.status = Some(s);
                    }
                }
                Update::End(ok) => {
                    self.finished = ok && installing;
                    self.status = Some(match self.status.take() {
                        _ if self.finished => Status::Installed,
                        Some(Status::Busy(_)) | None => {
                            Status::Missing(installing.then(|| "The download did not finish.".into()))
                        }
                        Some(s) => s,
                    });
                    return;
                }
            }
        }
        self.running = Some((rx, installing));
    }
}

/// One output line of the command (`cmd_speech_model`), as a status.
fn read(line: &str) -> Option<Status> {
    if let Some(p) = line.strip_prefix("progress ").and_then(|p| p.parse::<f32>().ok()) {
        return Some(Status::Busy(format!("Downloading, {:.0}%", p * 100.0)));
    }
    if let Some(why) = line.strip_prefix("error ") {
        return Some(Status::Missing(Some(why.into())));
    }
    match line {
        "needs-runtime" | "unavailable" => Some(Status::Missing(Some(
            "This copy of Freefall has no speech engine for on-device voice.".into(),
        ))),
        "ready" => Some(Status::Installed),
        _ => match line.strip_prefix(MODEL)?.trim() {
            "ready" => Some(Status::Installed),
            // Keeps a reason said before it.
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commands_lines_become_a_status() {
        assert_eq!(read("progress 0.42"), Some(Status::Busy("Downloading, 42%".into())));
        assert_eq!(read("parakeet:v3 ready"), Some(Status::Installed));
        assert_eq!(read("parakeet:v3 missing"), None);
        assert_eq!(read("whisper:small ready"), None, "another model");
        assert_eq!(read("error no space"), Some(Status::Missing(Some("no space".into()))));
        assert!(matches!(read("needs-runtime"), Some(Status::Missing(Some(_)))));
    }
}
