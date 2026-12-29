//! Screen and window discovery for SideNote's recording worker.
//! Listing reads metadata only: no pictures, previews or sound.

pub mod windows {
    pub mod targets;
}

/// Physical pixels on the whole desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

/// One screen or window ready to send to the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: u64,
    pub window: bool,
    pub label: String,
    /// Always set for a display.
    pub bounds: Option<Bounds>,
}

/// The most displays and windows listed. Windows furthest behind are left out first.
pub const MAX_TARGETS: usize = 256;
/// The longest label, in characters.
pub const MAX_LABEL: usize = 200;

/// Shown when recording is requested on a platform that does not support it yet.
pub const NOT_HERE: &str = "Screen recording isn't available on Linux yet.";

/// Lists available displays and ordinary visible windows, omitting `app_pid`.
pub fn list(app_pid: u32) -> Result<Vec<Target>, String> {
    windows::targets::list(app_pid)
}
