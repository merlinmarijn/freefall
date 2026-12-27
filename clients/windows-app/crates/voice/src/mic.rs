//! The microphone. Windows is asked for sound on a thread of our own, and
//! cpal's audio callback only hands samples over to it: converting and
//! delivering them there could make Windows drop sound.

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, Sample, SampleFormat, SizedSample};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::core::{HSTRING, w};

use crate::audio::{Chunker, Resampler, level, little_endian, to_pcm16};

type Sink = Box<dyn FnMut(Vec<u8>) + Send>;

const NO_MICROPHONE: &str = "No microphone found. Connect one, or enable it in Windows Settings > System > Sound.";
const PRIVACY: &str = "Windows blocks the microphone. In Settings > Privacy & security > Microphone, turn on \
                       \"Microphone access\" and \"Let desktop apps access your microphone\".";
const UNPLUGGED: &str = "The microphone was disconnected. Connect it again, or choose another one.";
const STALLED: &str = "The microphone sends no sound. Check its connection, or choose another one.";
const SWITCHED: &str = "Windows switched to another microphone during the recording. Start again to use it.";
const LOST: &str = "Part of the recording was lost because this PC was too busy.";
const STOPPED: &str = "The microphone stopped unexpectedly.";

/// How long the driver may take to open the microphone.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// How long `start` waits for the first sound, so that a refusal by Windows
/// is its result. A slow (Bluetooth) microphone goes on starting after it.
const FIRST_SOUND: Duration = Duration::from_millis(500);
/// Without any samples for this long the user is told, as on the Mac. Silence
/// does not count: a quiet microphone still sends samples.
const STALL: Duration = Duration::from_secs(2);

/// A running microphone recording; dropping it stops the capture.
///
/// Dropping waits for the last call of the sink, so the sink must not wait
/// for the thread that drops it.
pub struct Mic {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    /// An f32 as bits.
    level: AtomicU32,
    error: Mutex<Option<String>>,
}

impl Shared {
    fn set_error(&self, error: Option<&str>) {
        *self.error.lock().unwrap_or_else(PoisonError::into_inner) = error.map(str::to_string);
    }
}

impl Mic {
    /// `device`: a name from [`microphones`], None for the default one.
    /// `sink` gets PCM16 little-endian mono at 24 kHz in chunks of about 50 ms.
    ///
    /// A named microphone that is not there is an error: recording with
    /// another one than the user chose could surprise them.
    pub fn start(device: Option<&str>, sink: Box<dyn FnMut(Vec<u8>) + Send>) -> Result<Mic, String> {
        let device = device.map(str::to_string);
        Mic::run(move || open(device.as_deref()), sink)
    }

    fn run(open: impl FnOnce() -> Result<Source, String> + Send + 'static, sink: Sink) -> Result<Mic, String> {
        let shared = Arc::new(Shared::default());
        let (ready, opened) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("freefall-mic".into())
            .spawn({
                let shared = shared.clone();
                move || record(open, sink, &shared, &ready)
            })
            .map_err(|e| format!("The microphone could not be opened: {e}"))?;
        match opened.recv_timeout(OPEN_TIMEOUT) {
            Ok(Ok(())) => Ok(Mic {
                shared,
                thread: Some(thread),
            }),
            Ok(Err(message)) => Err(message),
            Err(RecvTimeoutError::Disconnected) => Err(STOPPED.into()),
            Err(RecvTimeoutError::Timeout) => {
                // The driver hangs. Its thread cannot be ended from here, but
                // once it gets on it sees this and closes the microphone.
                shared.stop.store(true, Ordering::Release);
                Err("The microphone does not respond. Connect it again, or choose another one.".into())
            }
        }
    }

    /// Loudness of the last chunk, 0..1, for the level meter.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.shared.level.load(Ordering::Relaxed))
    }

    /// What is wrong with the running recording, for example that the
    /// microphone was unplugged; None while all is well. A microphone that
    /// only paused clears it again.
    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            // A sink that drops the recording runs on this very thread, which
            // cannot wait for itself.
            if thread.thread().id() != thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

pub fn microphones() -> Vec<String> {
    // On a thread of its own: cpal sets up COM on the thread that calls it,
    // and that is not ours to decide for the caller's.
    let list = || {
        let devices = cpal::default_host()
            .input_devices()
            .map(Vec::from_iter)
            .unwrap_or_default();
        devices.iter().filter_map(name).collect()
    };
    thread::spawn(list).join().unwrap_or_default()
}

fn name(device: &cpal::Device) -> Option<String> {
    Some(device.description().ok()?.name().to_string())
}

/// Frames a buffer holds; Windows sends about 10 ms at a time, which is less.
const BLOCK_FRAMES: usize = 1_024;
/// About 2.5 seconds, for a sink that is slow for a moment.
const BLOCKS: usize = 256;

/// The audio callback's end: mixes to mono into buffers made beforehand, and
/// never waits or allocates.
struct Feeder {
    channels: usize,
    free: Receiver<Vec<f32>>,
    filled: SyncSender<Vec<f32>>,
    lost: Arc<AtomicBool>,
}

impl Feeder {
    fn push<T: Sample>(&mut self, data: &[T])
    where
        f32: FromSample<T>,
    {
        for block in data.chunks(BLOCK_FRAMES * self.channels) {
            let Ok(mut buffer) = self.free.try_recv() else {
                self.lost.store(true, Ordering::Relaxed);
                return;
            };
            buffer.clear();
            buffer.extend(block.chunks_exact(self.channels).map(mix));
            // Cannot be full: it has room for every buffer there is.
            let _ = self.filled.try_send(buffer);
        }
    }
}

/// The average of all channels.
fn mix<T: Sample>(frame: &[T]) -> f32
where
    f32: FromSample<T>,
{
    let mixed = frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / frame.len() as f32;
    // One broken sample must not spoil all the ones it is filtered with.
    if mixed.is_finite() { mixed } else { 0.0 }
}

/// The recording thread's end of the same buffers.
struct Buffers {
    filled: Receiver<Vec<f32>>,
    free: SyncSender<Vec<f32>>,
    lost: Arc<AtomicBool>,
}

struct Source {
    rate: u32,
    buffers: Buffers,
    faults: Receiver<cpal::Error>,
    /// The running stream: dropping it closes the microphone.
    stream: Box<dyn Any>,
}

fn buffers(channels: u16) -> (Feeder, Buffers) {
    let (free_in, free) = mpsc::sync_channel(BLOCKS);
    let (filled, filled_out) = mpsc::sync_channel(BLOCKS);
    for _ in 0..BLOCKS {
        let _ = free_in.try_send(Vec::with_capacity(BLOCK_FRAMES));
    }
    let lost = Arc::new(AtomicBool::new(false));
    let feeder = Feeder {
        channels: usize::from(channels.max(1)),
        free,
        filled,
        lost: lost.clone(),
    };
    (
        feeder,
        Buffers {
            filled: filled_out,
            free: free_in,
            lost,
        },
    )
}

fn open(device: Option<&str>) -> Result<Source, String> {
    if privacy_blocked() {
        return Err(PRIVACY.into());
    }
    let host = cpal::default_host();
    let device = match device {
        Some(wanted) => host
            .input_devices()
            .map_err(|e| describe_open(&e))?
            .find(|d| name(d).as_deref() == Some(wanted))
            .ok_or_else(|| {
                format!("The microphone \"{wanted}\" is not connected. Connect it, or choose another one.")
            })?,
        None => {
            let device = host.default_input_device().ok_or(NO_MICROPHONE)?;
            // cpal's default device is a placeholder that exists without any
            // microphone; only looking it up shows whether there is one.
            device.description().map_err(|e| describe_open(&e))?;
            device
        }
    };
    let config = device.default_input_config().map_err(|e| describe_open(&e))?;
    let (feeder, buffers) = buffers(config.channels());
    let (fault, faults) = mpsc::channel();
    let format = config.sample_format();
    let config = config.config();
    let stream = match format {
        SampleFormat::I8 => build::<i8>(&device, config, feeder, fault),
        SampleFormat::I16 => build::<i16>(&device, config, feeder, fault),
        SampleFormat::I24 => build::<cpal::I24>(&device, config, feeder, fault),
        SampleFormat::I32 => build::<i32>(&device, config, feeder, fault),
        SampleFormat::I64 => build::<i64>(&device, config, feeder, fault),
        SampleFormat::U8 => build::<u8>(&device, config, feeder, fault),
        SampleFormat::U16 => build::<u16>(&device, config, feeder, fault),
        SampleFormat::U24 => build::<cpal::U24>(&device, config, feeder, fault),
        SampleFormat::U32 => build::<u32>(&device, config, feeder, fault),
        SampleFormat::U64 => build::<u64>(&device, config, feeder, fault),
        SampleFormat::F32 => build::<f32>(&device, config, feeder, fault),
        SampleFormat::F64 => build::<f64>(&device, config, feeder, fault),
        other => return Err(format!("The microphone's sound format ({other}) is not supported.")),
    }
    .map_err(|e| describe_open(&e))?;
    stream.play().map_err(|e| describe_open(&e))?;
    Ok(Source {
        rate: config.sample_rate,
        buffers,
        faults,
        stream: Box::new(stream),
    })
}

fn build<T: SizedSample + Send + 'static>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut feeder: Feeder,
    fault: mpsc::Sender<cpal::Error>,
) -> Result<cpal::Stream, cpal::Error>
where
    f32: FromSample<T>,
{
    device.build_input_stream::<T, _, _>(
        config,
        move |data, _| feeder.push(data),
        move |error| {
            let _ = fault.send(error);
        },
        Some(OPEN_TIMEOUT),
    )
}

/// Turns raw samples into chunks for the sink.
struct Pump<'a> {
    resampler: Resampler,
    chunker: Chunker,
    converted: Vec<f32>,
    sink: Sink,
    level: &'a AtomicU32,
}

impl Pump<'_> {
    fn feed(&mut self, samples: &[f32]) {
        self.converted.clear();
        self.resampler.push(samples, &mut self.converted);
        self.deliver();
    }

    fn deliver(&mut self) {
        let (sink, meter) = (&mut self.sink, self.level);
        self.chunker.push(self.converted.iter().map(|&s| to_pcm16(s)), |chunk| {
            meter.store(level(chunk).to_bits(), Ordering::Relaxed);
            sink(little_endian(chunk));
        });
    }

    fn finish(mut self) {
        self.converted.clear();
        self.resampler.finish(&mut self.converted);
        self.deliver();
        let rest = self.chunker.flush();
        if !rest.is_empty() {
            (self.sink)(little_endian(&rest));
        }
        self.level.store(0, Ordering::Relaxed);
    }
}

/// The recording thread, from opening the microphone to the last chunk.
fn record(
    open: impl FnOnce() -> Result<Source, String>,
    sink: Sink,
    shared: &Shared,
    ready: &SyncSender<Result<(), String>>,
) {
    let source = match open() {
        Ok(source) => source,
        Err(message) => {
            let _ = ready.send(Err(message));
            return;
        }
    };
    let mut pump = Pump {
        resampler: Resampler::new(source.rate),
        chunker: Chunker::default(),
        converted: Vec::new(),
        sink,
        level: &shared.level,
    };
    let opened = Instant::now();
    let mut last_sound = opened;
    let mut started = false;
    let mut switched = false;
    let mut shown = None;
    while !shared.stop.load(Ordering::Acquire) {
        let received = source.buffers.filled.recv_timeout(Duration::from_millis(20));
        let mut fatal = None;
        for error in source.faults.try_iter() {
            match judge(&error) {
                Fault::Harmless => {}
                Fault::Switched => switched = true,
                Fault::Fatal(message) => fatal = Some(message),
            }
        }
        match received {
            Ok(samples) => {
                if !started {
                    started = true;
                    let _ = ready.send(Ok(()));
                }
                last_sound = Instant::now();
                pump.feed(&samples);
                let _ = source.buffers.free.try_send(samples);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => fatal = fatal.or(Some(STOPPED.into())),
        }
        if let Some(message) = fatal {
            shared.set_error(Some(&message));
            if !started {
                let _ = ready.send(Err(message));
            }
            break;
        }
        if !started && opened.elapsed() >= FIRST_SOUND {
            started = true;
            let _ = ready.send(Ok(()));
        }
        let problem = trouble(
            source.buffers.lost.load(Ordering::Relaxed),
            last_sound.elapsed(),
            switched,
        );
        if problem != shown {
            shared.set_error(problem);
            shown = problem;
        }
    }
    // Closing the microphone first means that what is waiting now is all there is.
    drop(source.stream);
    if !started {
        // `start` failed or gave up, so its caller expects no sound.
        return;
    }
    for samples in source.buffers.filled.try_iter() {
        pump.feed(&samples);
    }
    pump.finish();
}

/// What to tell the user about a recording that goes on.
fn trouble(lost: bool, quiet_for: Duration, switched: bool) -> Option<&'static str> {
    match (lost, quiet_for >= STALL) {
        (true, _) => Some(LOST),
        (_, true) => Some(if switched { SWITCHED } else { STALLED }),
        _ => None,
    }
}

#[derive(Debug, PartialEq)]
enum Fault {
    Harmless,
    /// Windows has another default microphone. The old one goes on sending
    /// sound unless it is gone, so this only explains a silence.
    Switched,
    Fatal(String),
}

fn judge(error: &cpal::Error) -> Fault {
    match error.kind() {
        ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged => Fault::Harmless,
        ErrorKind::StreamInvalidated => Fault::Switched,
        ErrorKind::DeviceNotAvailable => Fault::Fatal(UNPLUGGED.into()),
        _ => Fault::Fatal(describe_open(error)),
    }
}

fn describe_open(error: &cpal::Error) -> String {
    let text = error.to_string();
    // cpal passes "access denied" on as an unclassified error whose text is in
    // the language of Windows; only the number at its end is always the same.
    let numbered = |code: i32| text.contains(&format!("(os error {code})"));
    const ACCESS_DENIED: i32 = 0x8007_0005_u32 as i32;
    const NOT_FOUND: i32 = 0x8007_0490_u32 as i32;
    match error.kind() {
        ErrorKind::PermissionDenied => PRIVACY.into(),
        _ if numbered(ACCESS_DENIED) => PRIVACY.into(),
        ErrorKind::DeviceNotAvailable => NO_MICROPHONE.into(),
        _ if numbered(NOT_FOUND) => NO_MICROPHONE.into(),
        ErrorKind::DeviceBusy => {
            "Another program uses the microphone and does not share it. Close it and try again.".into()
        }
        ErrorKind::HostUnavailable => "The Windows Audio service is not running.".into(),
        _ => format!("The microphone could not be opened: {text}"),
    }
}

const STORE: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";

/// The microphone switches in Windows' privacy settings: for the whole PC, for
/// this user, and for desktop programs. Read before opening because some
/// versions of Windows send silence instead of refusing.
fn privacy_blocked() -> bool {
    let desktop = format!(r"{STORE}\NonPackaged");
    [
        (HKEY_LOCAL_MACHINE, STORE),
        (HKEY_CURRENT_USER, STORE),
        (HKEY_CURRENT_USER, &desktop),
    ]
    .into_iter()
    .any(|(root, key)| consent(root, key).is_some_and(|v| v.eq_ignore_ascii_case("Deny")))
}

fn consent(root: HKEY, key: &str) -> Option<String> {
    let mut value = [0u16; 32];
    let mut bytes = size_of_val(&value) as u32;
    // SAFETY: `value` is writable for the `bytes` given, both outlive the
    // call, and the names are NUL-terminated.
    let result = unsafe {
        RegGetValueW(
            root,
            &HSTRING::from(key),
            w!("Value"),
            RRF_RT_REG_SZ,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    // Not there: nothing was ever switched off.
    result.ok().ok()?;
    let end = value.iter().position(|&c| c == 0).unwrap_or(value.len());
    Some(String::from_utf16_lossy(&value[..end]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::tests::tone;

    /// Stands in for cpal's stream: dropping it ends the "audio thread" first.
    struct FakeStream(Arc<AtomicBool>, Option<JoinHandle<()>>);

    impl Drop for FakeStream {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
            let _ = self.1.take().unwrap().join();
        }
    }

    /// Sends `sound` in packets of 10 ms, then `fault`, then waits.
    fn fake(sound: Vec<f32>, channels: u16, fault: Option<ErrorKind>) -> Source {
        let (mut feeder, buffers) = buffers(channels);
        let (fault_in, faults) = mpsc::channel();
        let closed = Arc::new(AtomicBool::new(false));
        let audio = thread::spawn({
            let closed = closed.clone();
            move || {
                for packet in sound.chunks(480 * usize::from(channels)) {
                    feeder.push(packet);
                }
                if let Some(kind) = fault {
                    let _ = fault_in.send(kind.into());
                }
                while !closed.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(1));
                }
            }
        });
        Source {
            rate: 48_000,
            buffers,
            faults,
            stream: Box::new(FakeStream(closed, Some(audio))),
        }
    }

    fn collect() -> (Arc<Mutex<Vec<Vec<u8>>>>, Sink) {
        let chunks = Arc::new(Mutex::new(Vec::new()));
        (chunks.clone(), Box::new(move |c| chunks.lock().unwrap().push(c)))
    }

    #[test]
    fn dropping_delivers_everything_and_then_nothing() {
        let (chunks, sink) = collect();
        // 1.01 seconds: 20 whole chunks and a fifth of one.
        let mic = Mic::run(|| Ok(fake(tone(48_000, 1_000.0, 0.5, 48_480), 1, None)), sink).unwrap();
        thread::sleep(Duration::from_millis(200));
        assert!((mic.level() - 0.82).abs() < 0.01, "{}", mic.level());
        assert_eq!(mic.error(), None);
        drop(mic);
        let sizes: Vec<usize> = chunks.lock().unwrap().iter().map(Vec::len).collect();
        assert_eq!((sizes.len(), sizes[0], sizes[19], sizes[20]), (21, 2_400, 2_400, 480));
        thread::sleep(Duration::from_millis(50));
        assert_eq!(chunks.lock().unwrap().len(), 21);
        // The sink is gone, so nothing can call it any more.
        assert_eq!(Arc::strong_count(&chunks), 1);
    }

    #[test]
    fn an_unplugged_microphone_is_reported_and_its_sound_kept() {
        let (chunks, sink) = collect();
        let source = || Ok(fake(vec![0.1; 4_800], 1, Some(ErrorKind::DeviceNotAvailable)));
        let mic = Mic::run(source, sink).unwrap();
        thread::sleep(Duration::from_millis(200));
        assert_eq!(mic.error().as_deref(), Some(UNPLUGGED));
        assert_eq!(mic.level(), 0.0);
        assert_eq!(chunks.lock().unwrap().iter().map(Vec::len).sum::<usize>(), 4_800);
        drop(mic);
        assert_eq!(Arc::strong_count(&chunks), 1);
    }

    #[test]
    fn a_microphone_that_cannot_open_is_an_error() {
        let error = |r: Result<Mic, String>| r.err().unwrap();
        assert_eq!(error(Mic::run(|| Err(PRIVACY.into()), collect().1)), PRIVACY);
        assert_eq!(error(Mic::run(|| panic!("driver"), collect().1)), STOPPED);
        let refused = || Ok(fake(Vec::new(), 1, Some(ErrorKind::PermissionDenied)));
        assert_eq!(error(Mic::run(refused, collect().1)), PRIVACY);
    }

    #[test]
    fn a_microphone_that_opens_too_late_records_nothing() {
        let (chunks, sink) = collect();
        let shared = Shared::default();
        shared.stop.store(true, Ordering::Release);
        let (ready, _) = mpsc::sync_channel(1);
        record(|| Ok(fake(vec![0.1; 48_000], 1, None)), sink, &shared, &ready);
        assert!(chunks.lock().unwrap().is_empty());
    }

    #[test]
    fn the_privacy_switches_can_be_read() {
        // Only that a missing switch is no refusal; what is set is the user's.
        assert_eq!(consent(HKEY_CURRENT_USER, r"Software\Freefall no such key"), None);
        println!(
            "consent: {:?} blocked: {}",
            consent(HKEY_LOCAL_MACHINE, STORE),
            privacy_blocked()
        );
    }

    #[test]
    fn all_channels_are_mixed() {
        let (chunks, sink) = collect();
        let stereo = [0.5, -0.25].repeat(4_800);
        drop(Mic::run(move || Ok(fake(stereo, 2, None)), sink).unwrap());
        let bytes = chunks.lock().unwrap().concat();
        assert_eq!(i16::from_le_bytes([bytes[2_400], bytes[2_401]]), 4_096);
        assert_eq!(mix(&[i16::MIN]), -1.0);
        assert_eq!(mix(&[128u8]), 0.0);
        assert_eq!(mix(&[cpal::I24::new(4_194_304).unwrap()]), 0.5);
        assert_eq!(mix(&[f32::NAN, 0.5]), 0.0);
    }

    #[test]
    fn a_callback_without_free_buffers_drops_sound_and_says_so() {
        let (
            mut feeder,
            Buffers {
                filled,
                free: _free,
                lost,
            },
        ) = buffers(1);
        feeder.push(&vec![0.0f32; BLOCK_FRAMES * BLOCKS]);
        assert!(!lost.load(Ordering::Relaxed));
        feeder.push(&[0.0f32]);
        assert!(lost.load(Ordering::Relaxed));
        assert_eq!(filled.try_iter().map(|b| b.len()).sum::<usize>(), BLOCK_FRAMES * BLOCKS);
    }

    #[test]
    fn a_stall_is_told_and_a_switch_explains_it() {
        let second = Duration::from_secs(1);
        assert_eq!(trouble(false, second, true), None);
        assert_eq!(trouble(false, 2 * second, false), Some(STALLED));
        assert_eq!(trouble(false, 2 * second, true), Some(SWITCHED));
        assert_eq!(trouble(true, second, false), Some(LOST));
    }

    #[test]
    fn errors_say_what_to_do() {
        let backend = |text: &str| cpal::Error::with_message(ErrorKind::BackendError, text.to_string());
        // In the form cpal gives them, and in another language.
        assert_eq!(
            describe_open(&backend("Toegang geweigerd. (os error -2147024891)")),
            PRIVACY
        );
        assert_eq!(
            describe_open(&backend("Element not found. (os error -2147023728)")),
            NO_MICROPHONE
        );
        let refused = windows::core::Error::from(windows::Win32::Foundation::E_ACCESSDENIED);
        assert_eq!(describe_open(&refused.into()), PRIVACY);
        assert_eq!(describe_open(&ErrorKind::DeviceNotAvailable.into()), NO_MICROPHONE);
        assert!(describe_open(&backend("Odd (os error -1)")).ends_with("Odd (os error -1)"));
        assert_eq!(
            judge(&ErrorKind::DeviceNotAvailable.into()),
            Fault::Fatal(UNPLUGGED.into())
        );
        assert_eq!(judge(&ErrorKind::Xrun.into()), Fault::Harmless);
        assert_eq!(judge(&ErrorKind::StreamInvalidated.into()), Fault::Switched);
    }

    #[test]
    fn a_name_that_is_not_connected_is_an_error() {
        // Only looks the name up; no microphone is opened.
        let error = Mic::start(Some("no such microphone"), Box::new(|_| {})).err().unwrap();
        assert!(error.contains("no such microphone") || error == PRIVACY, "{error}");
    }

    #[test]
    fn microphones_can_be_listed() {
        // A PC without one gives an empty list, so only that it works counts.
        assert!(microphones().iter().all(|name| !name.is_empty()));
    }

    #[test]
    #[ignore = "records two seconds from the real microphone"]
    fn live_recording() {
        let (chunks, sink) = collect();
        let mic = Mic::start(None, sink).unwrap();
        thread::sleep(Duration::from_secs(2));
        println!("level {}, error {:?}", mic.level(), mic.error());
        drop(mic);
        let bytes: usize = chunks.lock().unwrap().iter().map(Vec::len).sum();
        assert!((80_000..110_000).contains(&bytes), "{bytes} bytes");
    }
}
