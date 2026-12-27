//! Painting, checked on bitmaps, and the real windows. The ignored tests
//! write PNG files or show the overlay for a few seconds; they send no input:
//! `cargo test -p freefall-app-overlay -- --ignored --nocapture --test-threads 1`

use std::path::PathBuf;
use std::time::Duration;

use tiny_skia::{Color, Pixmap};
use windows::Win32::Foundation::{FILETIME, HWND, LPARAM};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, GetProcessTimes};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetClassNameW, GetForegroundWindow, GetWindowDisplayAffinity, GetWindowLongPtrW,
    GetWindowThreadProcessId, IsWindowVisible, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};
use windows::core::BOOL;

use super::*;
use crate::geometry::rect;
use crate::render::Canvas;
use crate::theme::{Palette, Rgba, palette};

const MAP: Mapping = Mapping {
    region: [0.0, 0.0, 1200.0, 800.0],
    frame: [1200, 800],
};

fn one_screen(scale: f64) -> Vec<Screen> {
    vec![Screen {
        bounds: rect(0.0, 0.0, 1200.0 * scale, 800.0 * scale),
        work: rect(0.0, 0.0, 1200.0 * scale, 760.0 * scale),
        scale,
    }]
}

fn picture(w: u32, h: u32, back: Option<Rgba>, text: &gdi::Text, paint: impl FnOnce(&mut Canvas)) -> Pixmap {
    let mut p = Pixmap::new(w, h).unwrap();
    if let Some(c) = back {
        p.fill(Color::from_rgba(c.r, c.g, c.b, 1.0).unwrap());
    }
    paint(&mut Canvas {
        pixels: p.as_mut(),
        origin: Pt::default(),
        blue_first: false,
        text,
    });
    p
}

fn lay_out(line: &str, scale: f64, text: &gdi::Text) -> draw::Item {
    let map = Mapping {
        region: MAP.region.map(|v| v * scale),
        ..MAP
    };
    let screens = one_screen(scale);
    let element = line.contains('#').then_some([700.0, 420.0, 120.0, 30.0]);
    let Line::Draw(spec) = draw::read(line, &map, element, &screens).unwrap() else {
        panic!("{line}")
    };
    draw::layout(*spec, &screens, pt(5.0, 5.0), text, 1)
}

/// `paint` says how large a drawing's window is: nothing may fall outside.
#[test]
fn a_drawing_is_painted_inside_its_window() {
    let text = gdi::Text::new();
    for line in [
        "box 300 300 100 60 \"Save\"",
        "arrow 300 300 500 400 \"This\" width=24",
        "circle 400 400 50 width=24",
        "pen 300 300 50 -50 50 50 width=24",
        "step 88 400 400 \"Open\"",
        "text 400 400 \"Some words\"",
        "card 400 400 \"A note\"",
        "answer 400 200 \"# Title\\n- one\\n```\\ncode\\n```\"",
    ] {
        for scale in [1.0, 1.5] {
            let i = lay_out(line, scale, &text);
            let (w, h) = ((1200.0 * scale) as u32, (800.0 * scale) as u32);
            let p = picture(w, h, None, &text, |c| c.drawing(&i, 100.0, false, palette(false)));
            let mut inked = 0;
            for (n, px) in p.pixels().iter().enumerate() {
                if px.alpha() > 0 {
                    inked += 1;
                    let at = pt((n as u32 % w) as f64, (n as u32 / w) as f64);
                    assert!(i.paint.contains(at), "{line} at {scale}: {at:?} outside {:?}", i.paint);
                }
            }
            assert!(inked > 100, "{line}");
        }
    }
}

#[test]
fn the_window_shows_the_same_colours_blue_first() {
    let text = gdi::Text::new();
    let i = lay_out("box 300 300 100 60 \"Save\" red", 1.0, &text);
    let a = picture(1200, 800, None, &text, |c| c.drawing(&i, 100.0, false, palette(false)));
    let b = picture(1200, 800, None, &text, |c| {
        c.blue_first = true;
        c.drawing(&i, 100.0, false, palette(false));
    });
    for (p, q) in a.data().chunks_exact(4).zip(b.data().chunks_exact(4)) {
        let same = [(0, 2), (1, 1), (2, 0), (3, 3)];
        assert!(same.iter().all(|(m, n)| p[*m].abs_diff(q[*n]) <= 1), "{p:?} {q:?}");
        // Premultiplied, as UpdateLayeredWindow needs it.
        assert!(q[..3].iter().all(|v| *v <= q[3]), "{q:?}");
    }
}

/// Every state, flight, pill, bubble and drawing, light and dark, as PNGs.
#[test]
#[ignore = "writes PNG files to the temp folder, to look at"]
fn write_pictures() {
    let dir: PathBuf = std::env::temp_dir().join("freefall-overlay");
    std::fs::create_dir_all(&dir).unwrap();
    let text = gdi::Text::new();
    let looks: [(&str, Rgba, &Palette, f64); 2] = [
        ("light", theme::hex(0xDDE2EA), palette(false), 2.0),
        ("dark", theme::hex(0x2A2D36), palette(true), 1.0),
    ];
    for (name, back, p, scale) in looks {
        let screens = one_screen(scale);
        let size = |w: f64, h: f64| ((w * scale) as u32, (h * scale) as u32);

        let states = [
            BuddyState::Idle,
            BuddyState::Listening,
            BuddyState::Thinking,
            BuddyState::Working,
            BuddyState::Waiting,
            BuddyState::Paused,
            BuddyState::Error,
            BuddyState::Done,
        ];
        let (w, h) = size(840.0, 480.0);
        let sheet = picture(w, h, Some(back), &text, |c| {
            let mut show = |b: &Buddy, t: f64| {
                c.buddy(b, t, scale, p);
                if let Some(l) = b.pill(t, &screens, &text) {
                    c.pill(&l, p);
                }
                if let Some(l) = b.bubble(t, &screens, &text) {
                    c.bubble(&l, p);
                }
            };
            for (n, s) in states.into_iter().enumerate() {
                let mut b = Buddy::new(pt((50.0 + 100.0 * n as f64) * scale, 40.0 * scale), 0.0, false);
                b.set_state(s, 0.0);
                show(&b, 0.55);
            }
            let mut b = Buddy::new(pt(60.0 * scale, 180.0 * scale), 0.0, false);
            b.say("Hello! Click the blue button — それを押す 👍 مرحبا", 0.0);
            show(&b, 2.0);
            b.pose.tip = pt(700.0 * scale, 180.0 * scale);
            b.say("Half typed words appear", 0.0);
            show(&b, 0.25);
            // One flight, at five moments.
            for k in 1..=5 {
                let mut b = Buddy::new(pt(60.0 * scale, 420.0 * scale), 0.0, false);
                b.fly_to(pt(700.0 * scale, 400.0 * scale), "Over here", &screens, 0.0);
                let t = 0.1785 * k as f64;
                b.step(t, Pt::default(), &screens);
                c.buddy(&b, t, scale, p);
                if k == 5 {
                    c.pill(&b.pill(t, &screens, &text).unwrap(), p);
                }
            }
        });
        sheet.save_png(dir.join(format!("companion-{name}.png"))).unwrap();

        let lines = [
            "box 40 40 200 60 \"Save\"",
            "highlight 40 130 120 40 yellow",
            "circle 400 80 40 \"Round\" blue",
            "ellipse 560 40 160 70 \"Oval\" green",
            "line 40 200 300 230 purple width=6",
            "arrow 200 330 350 220 \"Press this\" red",
            "arrow 420 330 560 220 straight teal",
            "stroke 40 400 90 340 140 400 190 340 240 400 indigo",
            "step 1 60 460 \"Open the menu\"",
            "step 12 330 460 \"White\" white",
            "label 160 500 \"A label on its own\" pink",
            "text 40 560 \"Text on anything\" yellow",
            "marker 40 620 220 0 yellow",
            "pen 300 600 30 -50 30 50 30 -50 30 50 30 -50 cyan",
            "card 420 400 \"A short note.\\nWith a second line that is long enough to wrap.\" orange",
            "box #7 \"An element\" color=#FF008080",
            "arrow #7",
            "answer 850 60 \"# How to save\\nPress **Ctrl+S**, or use the menu. Lines wrap when they are long.\\n\\n1. Open *File*\\n2. Choose `Save`\\n\\n- A bullet\\n- Another one\\n---\\n```\\ncargo test\\n```\"",
            "label 5 780 \"In the corner\" black",
        ];
        let (w, h) = size(1200.0, 800.0);
        for (part, t) in [("half", 0.2), ("done", 100.0)] {
            let sheet = picture(w, h, Some(back), &text, |c| {
                for l in lines {
                    c.drawing(&lay_out(l, scale, &text), t, false, p);
                }
            });
            sheet.save_png(dir.join(format!("drawings-{part}-{name}.png"))).unwrap();
        }
    }
    println!("{}", dir.display());
}

/// This process's overlay windows, and whether each is visible.
fn windows_of_ours() -> Vec<(HWND, bool)> {
    unsafe extern "system" fn add(h: HWND, out: LPARAM) -> BOOL {
        let mut name = [0u16; 64];
        let mut pid = 0;
        // SAFETY: `out` is the Vec below, alive for the whole enumeration.
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut pid));
            let n = GetClassNameW(h, &mut name) as usize;
            if pid == GetCurrentProcessId() && String::from_utf16_lossy(&name[..n]) == "FreefallOverlay" {
                (*(out.0 as *mut Vec<(HWND, bool)>)).push((h, IsWindowVisible(h).as_bool()));
            }
        }
        true.into()
    }
    let mut out = vec![];
    // SAFETY: the callback only runs during the call.
    unsafe { EnumWindows(Some(add), LPARAM(&raw mut out as isize)) }.unwrap();
    out
}

/// Processor time this process has used.
fn cpu() -> Duration {
    let mut t = [FILETIME::default(); 4];
    let [a, b, kernel, user] = &mut t;
    // SAFETY: four locals that outlive the call.
    unsafe { GetProcessTimes(GetCurrentProcess(), a, b, kernel, user) }.unwrap();
    let ticks = |f: &FILETIME| ((f.dwHighDateTime as u64) << 32) + f.dwLowDateTime as u64;
    Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
}

fn wait(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

#[test]
#[ignore = "shows the overlay on this desktop for about half a minute"]
fn the_real_windows_behave() {
    // SAFETY: a plain call.
    let front = || unsafe { GetForegroundWindow() };
    let before = front();
    let overlay = Overlay::start().unwrap();
    overlay.say("Testing the overlay for a moment.");
    let first = one_screen(1.0)[0].bounds;
    let map = Mapping {
        region: [first.x, first.y, first.w, first.h],
        frame: [1200, 800],
    };
    let run = |l: &str| overlay.run_line(l, &map, None, &[]);
    run("box 100 100 200 100 \"Kept\" keep @a").unwrap();
    run("arrow 200 500 400 400 \"Fades\"").unwrap();
    wait(1000);
    let windows = windows_of_ours();
    assert_eq!(windows.len(), 5, "drop, pill, bubble and two drawings");
    assert_eq!(windows.iter().filter(|(_, v)| *v).count(), 4, "all but the pill");
    let wanted = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    for (h, _) in &windows {
        let mut affinity = 0;
        // SAFETY: windows of this process that still exist.
        let style = unsafe {
            GetWindowDisplayAffinity(*h, &mut affinity).unwrap();
            WINDOW_EX_STYLE(GetWindowLongPtrW(*h, GWL_EXSTYLE) as u32)
        };
        assert_eq!(style & wanted, wanted);
        assert_eq!(affinity, WDA_EXCLUDEFROMCAPTURE.0, "left out of screen capture");
    }
    // The person here may switch windows meanwhile; ours is never in front.
    let now = front();
    assert!(windows.iter().all(|(h, _)| *h != now));
    println!("the front window stayed the same: {}", now == before);

    let secure = [[600.0, 600.0, 50.0, 20.0]];
    let refused = overlay.run_line("box 590 590 100 50", &map, None, &secure);
    assert!(refused.unwrap_err().starts_with("draw_secure_field"));

    // The bubble and the arrow go, the breathing ends, the kept box stays.
    wait(15_000);
    assert_eq!(windows_of_ours().len(), 4);
    let (used, from) = (cpu(), Instant::now());
    wait(5000);
    let share = (cpu() - used).as_secs_f64() / from.elapsed().as_secs_f64() * 100.0;
    println!("idle with a kept drawing: {share:.2} % of one core");

    let (used, from) = (cpu(), Instant::now());
    for (x, y) in [(900.0, 600.0), (100.0, 100.0), (600.0, 300.0)] {
        overlay.fly_to(x, y, Some("Flying"));
        wait(1200);
    }
    let share = (cpu() - used).as_secs_f64() / from.elapsed().as_secs_f64() * 100.0;
    println!("flying: {share:.2} % of one core");

    overlay.show_companion(false);
    wait(200);
    assert_eq!(windows_of_ours().iter().filter(|(_, v)| *v).count(), 1);
    assert!(overlay.clear());
    assert!(!overlay.clear());
    let other = overlay.clone();
    drop(overlay);
    wait(200);
    assert_eq!(windows_of_ours().len(), 3, "a handle is left");
    drop(other);
    wait(300);
    assert!(windows_of_ours().is_empty(), "the last handle ends it");
}
