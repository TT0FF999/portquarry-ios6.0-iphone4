//! Shows the host's battery in the status bar of the original Notes app, then on SpringBoard's
//! lock screen, which hears of the change through IOKit as on an iPhone.
use portquarry_runtime::{prepare_launch_services, BatteryState, DisplayFrame, Firmware, HostBattery, Process};
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const NOTES: &str = "/Applications/MobileNotes.app/MobileNotes";

fn main() -> io::Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = arguments.as_slice() else {
        return Err(io::Error::other("usage: battery-smoke FIRMWARE_ROOT OUTPUT"));
    };
    let (root, output) = (Path::new(root), Path::new(output));
    fs::create_dir_all(output)?;
    let temporary = tempfile::tempdir_in(output)?;
    let mut app = open(root, &temporary.path().join("device"))?;
    let mut last = None;
    let deadline = Instant::now() + Duration::from_secs(45);
    while last.is_none() && Instant::now() < deadline {
        last = render(&mut app)?;
    }
    if last.is_none() {
        return Err(io::Error::other("Notes drew nothing"));
    }
    settle(&mut app, &mut last)?;
    save(output, "battery-default", last.as_ref().unwrap())?;
    let mut seen = vec![battery_area(last.as_ref().unwrap())];
    for (level, state, name) in [
        (37, BatteryState::Charging, "charging"),
        (100, BatteryState::Full, "full"),
        (12, BatteryState::Unplugged, "unplugged"),
    ] {
        app.set_battery(HostBattery::new(level, state));
        settle(&mut app, &mut last)?;
        let frame = last.as_ref().unwrap();
        save(output, &format!("battery-{name}"), frame)?;
        let area = battery_area(frame);
        if seen.contains(&area) {
            return Err(io::Error::other(format!("the status bar did not change for {level}% {name}")));
        }
        // Only a low battery is drawn in red.
        if (red_pixels(frame) > 20) != (level <= 20) {
            return Err(io::Error::other(format!("the battery at {level}% {name} has the wrong color")));
        }
        seen.push(area);
    }
    println!("PASS: the Notes status bar showed each battery level and state");
    drop(app);
    springboard(root, &temporary.path().join("springboard"), output)?;
    Ok(())
}

const SPRINGBOARD: &str = "/System/Library/CoreServices/SpringBoard.app/SpringBoard";

fn springboard(root: &Path, data: &Path, output: &Path) -> io::Result<()> {
    let mut firmware = Firmware::read(root)?;
    firmware.mount_user_data(data)?;
    let firmware = prepare_launch_services(firmware, false)?;
    let image = firmware.executable(Path::new(SPRINGBOARD))?;
    let entry = image.entry.ok_or_else(|| io::Error::other("SpringBoard has no entry point"))?;
    let mut guest = Process::load_from_firmware(firmware, &image, &[SPRINGBOARD.as_bytes()], &[])?;
    guest.start_ios6_window_server(entry, 120_000_000, &mut io::sink(), &mut io::stderr(), false)?;
    let mut last = None;
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Some(frame) = draw(&mut guest)? {
            last = Some(frame);
        }
    }
    save(output, "springboard-default", last.as_ref().ok_or_else(|| io::Error::other("SpringBoard drew nothing"))?)?;
    for (level, state, name) in [(37, BatteryState::Charging, "charging"), (12, BatteryState::Unplugged, "unplugged")] {
        guest.set_battery(HostBattery::new(level, state));
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let Some(frame) = draw(&mut guest)? {
                last = Some(frame);
            }
        }
        let frame = last.as_ref().unwrap();
        save(output, &format!("springboard-{name}"), frame)?;
        // On external power, the lock screen shows the large green battery.
        let green = (400..580)
            .flat_map(|y| (120..520).map(move |x| (x, y)))
            .filter(|&(x, y)| matches!(frame.rgb_pixel(x, y), [r, g, b] if g > 150 && r < 120 && b < 120))
            .count();
        if (green > 2000) != (state == BatteryState::Charging) || (red_pixels(frame) > 20) != (level <= 20) {
            return Err(io::Error::other(format!("SpringBoard did not show the battery at {level}% {name}")));
        }
    }
    println!("PASS: SpringBoard showed the charging battery on the lock screen, then the low battery");
    Ok(())
}

fn draw(guest: &mut Process) -> io::Result<Option<DisplayFrame>> {
    match guest.run_to_display_frame(4_000_000_000, Duration::from_millis(500), &mut io::sink(), &mut io::stderr(), false) {
        Ok(frame) => Ok(Some(frame)),
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(None),
        Err(error) => Err(error),
    }
}

fn open(root: &Path, data: &Path) -> io::Result<Process> {
    let mut firmware = Firmware::read(root)?;
    firmware.mount_user_data(data)?;
    let image = firmware.executable(Path::new(NOTES))?;
    let entry = image.entry.ok_or_else(|| io::Error::other("Notes has no entry point"))?;
    let mut app = Process::load_from_firmware(firmware, &image, &[NOTES.as_bytes(), b"-RegisterForSystemEvents", b"YES"], &[])?;
    app.start_ios6_window_server(entry, 120_000_000, &mut io::sink(), &mut io::stderr(), false)?;
    Ok(app)
}

fn render(app: &mut Process) -> io::Result<Option<DisplayFrame>> {
    match app.run_to_uikit_frame(4_000_000_000, Duration::from_millis(500), &mut io::sink(), &mut io::stderr(), false) {
        Ok(frame) => Ok(Some(frame)),
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(None),
        Err(error) => Err(error),
    }
}

/// Keeps rendering for a few seconds, holding on to the latest frame.
fn settle(app: &mut Process, last: &mut Option<DisplayFrame>) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        if let Some(frame) = render(app)? {
            *last = Some(frame);
        }
    }
    Ok(())
}

/// The right end of the status bar, with the percentage and the battery icon.
fn battery_area(frame: &DisplayFrame) -> Vec<[u8; 3]> {
    (0..40).flat_map(|y| (520..640).map(move |x| (x, y))).map(|(x, y)| frame.rgb_pixel(x, y)).collect()
}

fn red_pixels(frame: &DisplayFrame) -> usize {
    battery_area(frame).into_iter().filter(|&[r, g, b]| r > 170 && g < 90 && b < 90).count()
}

fn save(output: &Path, name: &str, frame: &DisplayFrame) -> io::Result<()> {
    let mut file = fs::File::create(output.join(format!("{name}.ppm")))?;
    write!(file, "P6\n{} {}\n255\n", frame.width, frame.height)?;
    file.write_all(&frame.rgb_bytes())
}
