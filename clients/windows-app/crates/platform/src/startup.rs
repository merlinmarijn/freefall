//! Start at sign-in: the HKCU Run entry of this user.

pub fn enabled() -> bool {
    false
}
pub fn set(_on: bool) -> Result<(), String> {
    Ok(())
}
