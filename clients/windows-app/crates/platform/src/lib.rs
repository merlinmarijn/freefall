//! Settings, API keys, start at sign-in, opening apps, single instance.
#![cfg(windows)]

pub mod instance;
pub mod opener;
pub mod secrets;
pub mod settings;
pub mod startup;

#[cfg(test)]
mod test_util {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Different for every call, test run and process.
    pub fn unique() -> String {
        static N: AtomicU32 = AtomicU32::new(0);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!("{}_{now}_{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))
    }

    /// An empty folder, deleted with everything in it when dropped.
    pub struct TempDir(PathBuf);

    impl TempDir {
        pub fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("freefall-test-{}", unique()));
            std::fs::create_dir(&dir).unwrap();
            TempDir(dir)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
