//! The icon names the window uses, in one list so a test can check each one is in the
//! bundled set (a missing name would draw nothing).

pub const BOARD: &str = "layout-dashboard";
pub const PROJECTS: &str = "folder";
pub const BOTS: &str = "bot";
pub const NODS: &str = "thumbs-up";
pub const MEMORY: &str = "book-open";
pub const CALLS: &str = "scroll-text";
pub const SETTINGS: &str = "settings";
pub const REFRESH: &str = "refresh-cw";
pub const CLOSE: &str = "x";
pub const ALERT: &str = "circle-alert";
pub const INFO: &str = "info";
pub const CHECK: &str = "check";
pub const SPARKLES: &str = "sparkles";
pub const EDIT: &str = "pencil";
pub const OFFLINE: &str = "unplug";

pub const ALL: &[&str] = &[
    BOARD, PROJECTS, BOTS, NODS, MEMORY, CALLS, SETTINGS, REFRESH, CLOSE, ALERT, INFO, CHECK,
    SPARKLES, EDIT, OFFLINE,
];
