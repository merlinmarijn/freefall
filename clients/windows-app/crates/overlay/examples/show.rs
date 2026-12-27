//! Shows the overlay on this desktop for about 25 seconds: every state, a
//! flight, a bubble and every drawing. It only draws; it sends no input.
//! `cargo run -p freefall-app-overlay --example show`

#[cfg(windows)]
fn main() -> Result<(), String> {
    use std::{thread::sleep, time::Duration};

    use freefall_app_overlay::{BuddyState, Overlay};
    use freefall_client_core::plan::Mapping;

    let wait = |ms| sleep(Duration::from_millis(ms));
    let overlay = Overlay::start()?;
    let mapping = Mapping {
        region: [0.0, 0.0, 1920.0, 1080.0],
        frame: [1920, 1080],
    };
    overlay.say("Hi, this is the companion on Windows.");
    wait(3000);
    for state in [
        BuddyState::Listening,
        BuddyState::Thinking,
        BuddyState::Working,
        BuddyState::Waiting,
        BuddyState::Paused,
        BuddyState::Error,
        BuddyState::Done,
        BuddyState::Idle,
    ] {
        overlay.set_state(state);
        wait(1200);
    }
    overlay.fly_to(900.0, 300.0, Some("Over here"));
    wait(1800);
    for line in [
        "box 200 200 300 80 \"Save\"",
        "circle 700 250 60 blue",
        "arrow 300 600 600 450 \"This one\" green",
        "step 1 200 700 \"Open the menu\" purple",
        "marker 200 850 400 0 yellow",
        "pen 700 700 40 -60 40 60 40 -60 40 60 red",
        "card 1000 600 \"A short note.\\nWith two lines.\"",
        "answer \"# Done\\nIt is **saved**.\\n1. First\\n2. Second\"",
    ] {
        overlay.run_line(line, &mapping, None, &[])?;
        wait(500);
    }
    wait(6000);
    println!("something to clear: {}", overlay.clear());
    wait(500);
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
