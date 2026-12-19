//! The original iOS 6 calendar daemon, calaccessd, serves Calendar and Reminders.

use crate::{Firmware, Process};
use std::io;
use std::path::Path;
use std::time::Duration;

pub(crate) const CALACCESSD: &str =
    "/System/Library/Frameworks/EventKit.framework/Support/calaccessd";
pub(crate) const SERVICE: &[u8] = b"com.apple.calaccessd";
const CLIENTS: &[&[u8]] = &[
    b"/Applications/MobileCal.app/MobileCal",
    b"/Applications/Reminders.app/Reminders",
];

pub(crate) fn is_client(program: &[u8]) -> bool {
    CLIENTS.contains(&program)
}

/// Starts calaccessd for the app with the given pid, once the app first asks for it.
pub(crate) fn start_calendar_daemon_as(
    firmware: Firmware,
    pid: u32,
    trace: bool,
) -> io::Result<Process> {
    let image = firmware.executable(Path::new(CALACCESSD))?;
    let mut daemon =
        Process::load_firmware_task(firmware, &image, &[CALACCESSD.as_bytes()], &[], pid)?;
    daemon.wait_for_services(&[SERVICE], Duration::from_secs(35), trace)?;
    Ok(daemon)
}
