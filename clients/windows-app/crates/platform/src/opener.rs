//! `open "name"`: an installed Start menu app or a known folder, by name.
//! Never a path, URL, command line or arguments from the model.

/// The name of what was opened, or why nothing was (`bad_command: ...`).
pub fn open(_name: &str) -> Result<String, String> {
    Err("bad_command: not built yet".into())
}
