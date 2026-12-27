//! Spoken replies. The Windows voice lives on one thread that only takes
//! orders, so a slow audio device never holds up the window.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use windows::Win32::Media::Speech::{ISpVoice, SPF_ASYNC, SPF_IS_NOT_XML, SPF_PURGEBEFORESPEAK, SpVoice};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::core::{IUnknown, PCWSTR};

enum Order {
    Say(String),
    Stop,
    Quit,
}

/// Spoken replies with the Windows voices, on a thread of its own.
pub struct Speaker {
    orders: Sender<Order>,
    error: Arc<Mutex<Option<String>>>,
    thread: Option<JoinHandle<()>>,
}

impl Speaker {
    pub fn start() -> Result<Speaker, String> {
        Speaker::run(Voice::new)
    }

    fn run(voice: impl FnOnce() -> Result<Voice, String> + Send + 'static) -> Result<Speaker, String> {
        let (orders, inbox) = mpsc::channel();
        let (ready, started) = mpsc::sync_channel(1);
        let error = Arc::new(Mutex::new(None));
        let thread = thread::Builder::new()
            .name("freefall-speech".into())
            .spawn({
                let error = error.clone();
                move || {
                    let _com = match Com::start() {
                        Ok(com) => com,
                        Err(message) => return drop(ready.send(Err(message))),
                    };
                    match voice() {
                        Ok(mut voice) => {
                            let _ = ready.send(Ok(()));
                            obey(&mut voice, &inbox, &error);
                        }
                        Err(message) => drop(ready.send(Err(message))),
                    }
                }
            })
            .map_err(|e| format!("Windows speech could not start: {e}"))?;
        started
            .recv()
            .unwrap_or_else(|_| Err("Windows speech stopped unexpectedly.".into()))?;
        Ok(Speaker {
            orders,
            error,
            thread: Some(thread),
        })
    }

    /// Replaces what is being said.
    pub fn say(&self, text: &str) {
        let _ = self.orders.send(Order::Say(text.to_string()));
    }

    pub fn stop(&self) {
        let _ = self.orders.send(Order::Stop);
    }

    /// Why the last text could not be said, for example without any speakers.
    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        let _ = self.orders.send(Order::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn obey(voice: &mut Voice, inbox: &Receiver<Order>, error: &Mutex<Option<String>>) {
    while let Ok(first) = inbox.recv() {
        // Each order replaces the one before it, so only the newest counts.
        let result = match inbox.try_iter().last().unwrap_or(first) {
            Order::Say(text) => voice.say(&text),
            Order::Stop => voice.stop(),
            Order::Quit => break,
        };
        *error.lock().unwrap_or_else(PoisonError::into_inner) =
            result.err().map(|e| format!("Windows could not speak: {e}"));
    }
    let _ = voice.stop();
}

/// COM on the current thread, until dropped.
struct Com;

impl Com {
    fn start() -> Result<Com, String> {
        // Multithreaded, because this thread waits for orders and so cannot
        // handle the window messages the other kind needs.
        // SAFETY: takes no pointers; undone by `drop` on the same thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| format!("Windows speech could not start: {e}"))?;
        Ok(Com)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: pairs with the successful CoInitializeEx in `start`; every
        // COM object of this thread was dropped before it.
        unsafe { CoUninitialize() }
    }
}

struct Voice {
    voice: ISpVoice,
    /// Use the speakers that are the default when the text starts.
    follow_default: bool,
    /// What is being said, kept until it is over: it is read asynchronously.
    text: Vec<u16>,
}

impl Voice {
    fn new() -> Result<Voice, String> {
        // SAFETY: COM runs on this thread (`Com::start`), and SpVoice is the
        // class that implements ISpVoice.
        let voice: ISpVoice = unsafe { CoCreateInstance(&SpVoice, None, CLSCTX_ALL) }
            .map_err(|e| format!("Windows speech could not start: {e}"))?;
        // SAFETY: a call on a live COM object without pointers of ours.
        unsafe { voice.GetVoice() }.map_err(|_| {
            "Windows has no voice installed. Add one in Settings > Time & language > Speech.".to_string()
        })?;
        Ok(Voice {
            voice,
            follow_default: true,
            text: Vec::new(),
        })
    }

    fn say(&mut self, text: &str) -> windows::core::Result<()> {
        self.stop()?;
        if text.trim().is_empty() {
            return Ok(());
        }
        if self.follow_default {
            // SAFETY: a call on a live COM object; no output means the default one.
            unsafe { self.voice.SetOutput(None::<&IUnknown>, true) }?;
        }
        // A NUL would end the text early.
        self.text = text.encode_utf16().filter(|&c| c != 0).chain([0]).collect();
        // SPF_IS_NOT_XML: the text comes from a model that read web pages. As
        // markup it could play sound files or change the voice.
        let flags = SPF_ASYNC.0 | SPF_IS_NOT_XML.0;
        // SAFETY: `text` is NUL-terminated and stays until the next `stop`.
        unsafe { self.voice.Speak(PCWSTR(self.text.as_ptr()), flags as u32, None) }
    }

    fn stop(&mut self) -> windows::core::Result<()> {
        let flags = SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0 | SPF_IS_NOT_XML.0;
        // SAFETY: a null text with the purge flag only drops what is being said.
        unsafe { self.voice.Speak(PCWSTR::null(), flags as u32, None) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};
    use windows::Win32::Media::Audio::{WAVE_FORMAT_PCM, WAVEFORMATEX};
    use windows::Win32::Media::Speech::{ISpStream, SPF_IS_XML, SPFM_CREATE_ALWAYS, SpStream};
    use windows::core::{GUID, HSTRING};

    /// SPDFID_WaveFormatEx, which the `windows` crate does not have.
    const WAVE_FORMAT: GUID = GUID::from_u128(0xc31adbae_527f_4ff5_a230_f62bb61ff70c);
    const BYTES_PER_SECOND: u64 = 32_000;

    /// A file for speech that nobody hears; removed afterwards.
    struct Wave(PathBuf);

    impl Wave {
        fn new(name: &str) -> Wave {
            Wave(std::env::temp_dir().join(format!("freefall-voice-{}-{name}.wav", std::process::id())))
        }

        fn seconds(&self) -> f64 {
            std::fs::metadata(&self.0).unwrap().len() as f64 / BYTES_PER_SECOND as f64
        }
    }

    impl Drop for Wave {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// A voice that writes to `path` instead of playing. The file is complete
    /// once the voice and the stream are dropped.
    fn silent(path: &std::path::Path) -> Voice {
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: 16_000,
            nAvgBytesPerSec: BYTES_PER_SECOND as u32,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut voice = Voice::new().unwrap();
        voice.follow_default = false;
        // SAFETY: COM runs on this thread; the format and the path outlive the calls.
        unsafe {
            let stream: ISpStream = CoCreateInstance(&SpStream, None, CLSCTX_ALL).unwrap();
            stream
                .BindToFile(
                    &HSTRING::from(path),
                    SPFM_CREATE_ALWAYS,
                    Some(&WAVE_FORMAT),
                    Some(&format),
                    0,
                )
                .unwrap();
            voice.voice.SetOutput(&stream, false).unwrap();
        }
        voice
    }

    fn wait(voice: &Voice) {
        // SAFETY: a call on a live COM object without pointers.
        unsafe { voice.voice.WaitUntilDone(20_000) }.unwrap();
    }

    #[test]
    fn markup_is_read_out_and_never_obeyed() {
        let _com = Com::start().unwrap();
        let text = r#"Hello <silence msec="60000"/> there"#;
        let plain = Wave::new("plain");
        let mut voice = silent(&plain.0);
        voice.say(text).unwrap();
        wait(&voice);
        drop(voice);
        assert!((0.5..30.0).contains(&plain.seconds()), "{} s", plain.seconds());

        // The same text as markup does pause, so the check above means something.
        let markup = Wave::new("markup");
        let voice = silent(&markup.0);
        // SAFETY: the text outlives this synchronous call.
        unsafe { voice.voice.Speak(&HSTRING::from(text), SPF_IS_XML.0 as u32, None) }.unwrap();
        drop(voice);
        assert!(markup.seconds() > 60.0, "{} s", markup.seconds());
    }

    #[test]
    fn a_new_text_replaces_the_old_one() {
        let _com = Com::start().unwrap();
        let long = "This sentence goes on for quite a while. ".repeat(5_000);
        let wave = Wave::new("replace");
        let mut voice = silent(&wave.0);
        voice.say(&long).unwrap();
        voice.say("Done.").unwrap();
        wait(&voice);
        drop(voice);
        // All of it would take hours to hear.
        assert!((0.2..3_000.0).contains(&wave.seconds()), "{} s", wave.seconds());
    }

    #[test]
    fn the_thread_speaks_and_ends_quickly() {
        let wave = Wave::new("thread");
        let path = wave.0.clone();
        let speaker = Speaker::run(move || Ok(silent(&path))).unwrap();
        speaker.say("Hello there.");
        thread::sleep(Duration::from_secs(1));
        speaker.say(&"This sentence goes on for quite a while. ".repeat(5_000));
        speaker.stop();
        speaker.say(&"This sentence goes on for quite a while. ".repeat(5_000));
        assert_eq!(speaker.error(), None);
        let begin = Instant::now();
        drop(speaker);
        assert!(begin.elapsed() < Duration::from_secs(2), "{:?}", begin.elapsed());
        assert!(wave.seconds() > 0.3, "{} s", wave.seconds());
    }

    #[test]
    fn starting_and_stopping_makes_no_sound() {
        let speaker = Speaker::start().unwrap();
        speaker.stop();
        speaker.say(" \n");
        drop(speaker);
    }

    #[test]
    #[ignore = "speaks aloud"]
    fn live_speech() {
        let speaker = Speaker::start().unwrap();
        speaker.say("You should not hear the end of this sentence, because another one replaces it.");
        thread::sleep(Duration::from_secs(1));
        speaker.say("This one is cut off too.");
        thread::sleep(Duration::from_secs(1));
        assert_eq!(speaker.error(), None);
    }
}
