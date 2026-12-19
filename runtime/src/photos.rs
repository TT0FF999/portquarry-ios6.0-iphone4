use crate::checkpoint::prepare_photo_device;
use crate::mach::ASSETSD;
use crate::{Firmware, Process};
use pqcpu::cpu::Cpu;
use sha2::{Digest, Sha256};
use std::io;
use std::path::Path;
use std::time::Duration;

const SERVICES: &[&[u8]] = &[
    b"com.apple.PersistentURLTranslator.Gatekeeper",
    b"com.apple.assetsd.changehub",
    b"com.apple.assetsd.keepDaemonAlive",
    b"com.apple.assetsd.messagingServer",
    b"com.apple.assetsd.notificationServer",
];

const PHOTOS: &[u8] = b"/Applications/MobileSlideShow.app/MobileSlideShow";
const PHOTOS_SHA256: &str = "0f8ee34d952491514437b7463a9d3410f065ece26ad954a831fb7dc5fc53db2f";
const SETTINGS: &[u8] = b"/Applications/Preferences.app/Preferences";
const SETTINGS_SHA256: &str = "099154cdbc65d7b7f590400fe451ae5652bb5fd036329351e87d9d0370156e06";

// assetsd has no window server display, so UIKit gives its main UIScreen a scale of 1.
// assetsd then builds the non-Retina thumbnail tables, while Photos reads the Retina
// ones, finds them missing and resets every table on launch, so photos show black.
// -[UIScreen _computeMetrics] stores 1.0 at this instruction for such a screen.
pub(crate) const SCREEN_SCALE_STORE: u32 = 0x34de_3086;
const SCREEN_SCALE_CODE_START: u32 = 0x34de_3076;
// movw r0; mov.w r1, #1.0; movt r0; add r0, pc; ldr r0, [r0]; str r1, [r4, r0]
const SCREEN_SCALE_CODE: [u8; 18] = [
    0x4c, 0xf2, 0xa2, 0x00, 0x4f, 0xf0, 0x7e, 0x51, 0xc0, 0xf2, 0x10, 0x50, 0x78, 0x44, 0x00, 0x68,
    0x21, 0x50,
];
const RETINA_SCALE: u32 = 0x4000_0000; // 2.0

pub(crate) fn install_screen_scale(cpu: &mut Cpu) {
    cpu.breaks.insert(SCREEN_SCALE_STORE);
    cpu.mark(SCREEN_SCALE_STORE);
}

// The dyld cache is mapped after the process loads, so the code is checked when it runs.
pub(crate) fn store_screen_scale(cpu: &mut Cpu) {
    let mut code = [0; SCREEN_SCALE_CODE.len()];
    if cpu.mem.read_raw(SCREEN_SCALE_CODE_START, &mut code) && code == SCREEN_SCALE_CODE {
        cpu.st.r[1] = RETINA_SCALE;
    }
    cpu.skip_break = true;
}

#[derive(Clone, Copy)]
pub(crate) enum Client {
    Photos,
    Camera,
    Settings,
}

pub(crate) fn client(program: &[u8], image: &[u8]) -> Option<Client> {
    let (client, expected) = match program {
        PHOTOS => (Client::Photos, PHOTOS_SHA256),
        b"/Applications/Camera.app/Camera" => (
            Client::Camera,
            "8c006a0c5fa70f72c1a50776a322115ed763c1fb7b0f0af38ef14cc767f45e8d",
        ),
        SETTINGS => (Client::Settings, SETTINGS_SHA256),
        _ => return None,
    };
    crate::hash::matches_hex(&Sha256::digest(image), expected).then_some(client)
}

pub fn start_photo_daemon(firmware: Firmware, trace: bool) -> io::Result<Process> {
    start_photo_daemon_as(firmware, crate::process::PID, trace)
}

pub(crate) fn start_photo_daemon_as(
    firmware: Firmware,
    pid: u32,
    trace: bool,
) -> io::Result<Process> {
    let firmware = prepare_photo_device(firmware, trace)?;
    let image = firmware.executable(Path::new(ASSETSD))?;
    let mut assetsd =
        Process::load_firmware_task(firmware, &image, &[ASSETSD.as_bytes()], &[], pid)?;
    assetsd.wait_for_services(SERVICES, Duration::from_secs(35), trace)?;
    Ok(assetsd)
}
