# Freefall for Windows: the desktop app

The Mac app's window, companion and push to talk, rebuilt for Windows on the
Rust client next door (`../core`, `../windows`). One program, `Freefall.exe`,
in Rust with egui; it starts the bundled Python brain itself.

| Part | Where |
|---|---|
| Window, setup, settings, tray icon, confirmations | `src/app.rs`, `src/look.rs`, `src/native.rs` |
| Brain process, session, consent, tasks | `src/engine.rs`, `src/state.rs` |
| Drive never clicks or types into Freefall itself | `src/guard.rs` |
| Companion and drawings: click-through windows, left out of capture | `crates/overlay` |
| Microphone, spoken replies, global shortcuts | `crates/voice` |
| Settings, keys (Credential Manager), sign-in start, opening apps, single instance | `crates/platform` |
| Icon and manifest | `packaging`, `build.rs` |

It has its own `Cargo.lock`: egui needs a newer compiler than the headless
clients (1.95), and its Linux crates pin another `zbus` than the Linux client.

## What it does

- **Modes.** Dry-run (the default), Guide, Background (one chosen app, through
  UI Automation and window messages) and Drive (the real mouse and keyboard,
  after an explicit yes). The Demo model never acts.
- **Consent.** Before the first frame it names every hosted service that would
  get the screen, and asks again when that changes. It shares the answers
  with the command line client (`~/.freefall/client-consent.json`).
- **Confirmations** show in a small window that never takes the focus, so the
  app being worked in stays in front. No answer in time is a no.
- **Stopping.** Esc twice in any app, the Stop button, or the tray menu. The
  hooks that see Esc are only installed while a task runs. Windows hides keys
  from Freefall while a window running as administrator has the focus.
- **Voice.** Off by default. On this PC (Parakeet, a 670 MB download the user
  starts) or OpenAI. It records only while the talk shortcut is held.
- **ChatGPT plan.** Instead of an API key: tasks go through the Codex CLI the
  user installed and signed in with. Freefall asks it only whether it is signed
  in. A Claude plan is not offered: Anthropic does not let other apps send
  requests through one.
- **The companion** shows only while a task runs, while it listens, and for the
  moments a reply or a pointed-at place is on screen.
- **Keys** live in Windows Credential Manager and reach only the brain this
  app starts, through its environment. Settings are in
  `%APPDATA%\Freefall\settings.json` and never hold a key.
- Freefall's own windows are left out of every screenshot.

## Not ported from the Mac app

Live mode, saved routines, memory, per-app notes, history across restarts, the in-app updater, drawings that follow a moving
window or close on a click, and Drive for a single step of a Background task.

## Build, run, test

```powershell
$env:CARGO_TARGET_DIR = "C:\ft-app"      # a short path: the linker stops at 260 characters
uv venv --python 3.13 C:\ft-brain
uv pip install --python C:\ft-brain\Scripts\python.exe -e .   # from the repository root
$env:FREEFALL_PYTHON = "C:\ft-brain\Scripts\python.exe"      # debug builds only

cd clients\windows-app
cargo run                          # the app
cargo run -- --isolated            # a made-up desktop: no capture, tray, shortcuts, saved keys or settings
cargo run -- --isolated --shots C:\some\folder   # every view, light and dark, as PPM files
cargo test --workspace             # with FREEFALL_PYTHON set, also runs tasks through the real brain
```

`FREEFALL_WINDOWS_E2E=1` with `FREEFALL_FIXTURE` set to a built
`freefall-fixture.exe` (`clients/windows`) also runs a Background task in that
test window: real capture and UI Automation, no pointer and no injected keys.

The installer: `../windows/packaging/build-msi.ps1`.
