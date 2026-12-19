//! Explicit host choice of the UIKit output path; never switches automatically.
use std::sync::atomic::{AtomicBool, Ordering};

static WINDOW_SERVER: AtomicBool = AtomicBool::new(false);

pub fn set_uikit_window_server(enabled: bool) { WINDOW_SERVER.store(enabled, Ordering::Relaxed); }
pub fn uikit_window_server_enabled() -> bool { WINDOW_SERVER.load(Ordering::Relaxed) }
