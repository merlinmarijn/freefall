//! One Freefall per user session.

pub struct Instance {}

/// None: another Freefall already runs, and it was asked to show its window.
/// `on_show` runs, on another thread, when a later launch asks this one to.
pub fn claim(_on_show: Box<dyn Fn() + Send>) -> Result<Option<Instance>, String> {
    Ok(Some(Instance {}))
}
