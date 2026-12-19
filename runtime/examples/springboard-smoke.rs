use portquarry_runtime::{prepare_launch_services, DisplayFrame, Firmware, Process, TouchPhase};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const EXECUTABLE: &str = "/System/Library/CoreServices/SpringBoard.app/SpringBoard";
const WIDTH: usize = 640;
const HEIGHT: usize = 960;
const FIRST_FRAME_BUDGET: u64 = 4_000_000_000;

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = args.as_slice() else {
        return Err(io::Error::other(
            "usage: springboard-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY",
        ));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new()
        .prefix("device-")
        .tempdir_in(output)?;
    let mut firmware = Firmware::read(Path::new(root))?;
    firmware.mount_user_data(&scratch.path().join("data"))?;
    let firmware = prepare_launch_services(firmware, false)?;
    let image = firmware.executable(Path::new(EXECUTABLE))?;
    let entry = image
        .entry
        .ok_or_else(|| io::Error::other("SpringBoard has no Mach-O entry"))?;
    let mut guest = Process::load_from_firmware(firmware, &image, &[EXECUTABLE.as_bytes()], &[])?;
    guest.start_ios6_window_server(
        entry,
        120_000_000,
        &mut io::sink(),
        &mut io::stderr(),
        false,
    )?;

    let lock_deadline = Instant::now() + Duration::from_secs(90);
    let lock = loop {
        let remaining = lock_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::other(
                "SpringBoard did not draw the stock clock and unlock slider",
            ));
        }
        let frame = capture(&mut guest, remaining, true)?;
        if shows_lock(&frame) {
            break frame;
        }
    };
    save(&output.join("lock.ppm"), &lock)?;

    touch(&mut guest, TouchPhase::Down, 50.0)?;
    let drag_start = Instant::now();
    let duration = Duration::from_millis(350);
    let interval = Duration::from_millis(16);
    let mut next_move = interval;
    while drag_start.elapsed() < duration {
        match capture(&mut guest, interval, true) {
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => (),
            Err(error) => return Err(error),
        }
        let elapsed = drag_start.elapsed();
        if elapsed >= next_move {
            let progress = (elapsed.as_secs_f32() / duration.as_secs_f32()).min(1.0);
            touch(&mut guest, TouchPhase::Move, 50.0 + progress * 195.0)?;
            next_move = elapsed + interval;
        }
    }
    touch(&mut guest, TouchPhase::Up, 245.0)?;
    let deadline = Instant::now() + Duration::from_secs(25);
    let mut last = None;
    while Instant::now() < deadline {
        match capture(&mut guest, Duration::from_secs(3), true) {
            Ok(frame) if shows_home(&frame) => {
                save(&output.join("home.ppm"), &frame)?;
                let settled = Instant::now() + Duration::from_secs(5);
                while Instant::now() < settled {
                    match capture(
                        &mut guest,
                        settled.saturating_duration_since(Instant::now()),
                        true,
                    ) {
                        Ok(_) => (),
                        Err(error) if error.kind() == io::ErrorKind::TimedOut => break,
                        Err(error) => return Err(error),
                    }
                }
                println!("PASS: original SpringBoard unlocked and drew the stock Home icons");
                open_settings(&mut guest, output)?;
                return Ok(());
            }
            Ok(frame) => last = Some(frame),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => (),
            Err(error) => return Err(error),
        }
    }
    if let Some(frame) = last {
        save(&output.join("last.ppm"), &frame)?;
    }
    Err(io::Error::other(
        "SpringBoard did not draw its stock Home icons after unlocking",
    ))
}

fn open_settings(guest: &mut Process, output: &Path) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    if !guest.queue_touch(TouchPhase::Down, 274.0, 326.0)
        || !guest.queue_touch(TouchPhase::Up, 274.0, 326.0)
    {
        return Err(io::Error::other(
            "could not tap the SpringBoard Settings icon",
        ));
    }
    while Instant::now() < deadline {
        match capture(guest, Duration::from_secs(1), true) {
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => (),
            Err(error) => return Err(error),
        }
        if let Some(mut app) = guest.open_workspace_application(&mut io::stderr())? {
            let settings = capture(&mut app, Duration::from_secs(20), false)?;
            save(&output.join("settings.ppm"), &settings)?;
            if pixel(&settings, 278, 86).iter().any(|&value| value < 220)
                || pixel(&settings, 118, 193).iter().any(|&value| value > 50)
            {
                return Err(io::Error::other(
                    "the workspace application did not show the Settings title and Airplane Mode row",
                ));
            }
            guest.finish_workspace_launch(&mut app, true)?;
            let settled = Instant::now() + Duration::from_secs(3);
            while Instant::now() < settled {
                match capture(
                    guest,
                    settled.saturating_duration_since(Instant::now()),
                    true,
                ) {
                    Ok(_) => (),
                    Err(error) if error.kind() == io::ErrorKind::TimedOut => break,
                    Err(error) => return Err(error),
                }
            }
            guest.press_home_button(Some(settings));
            let deadline = Instant::now() + Duration::from_secs(12);
            while Instant::now() < deadline {
                match capture(guest, Duration::from_secs(2), true) {
                    Ok(home) => {
                        save(&output.join("home-after-settings.ppm"), &home)?;
                        if !guest.workspace_application_active() && shows_home(&home) {
                            println!("PASS: tapped Settings on SpringBoard and returned to the original Home");
                            return Ok(());
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::TimedOut => (),
                    Err(error) => return Err(error),
                }
            }
            return Err(io::Error::other("SpringBoard did not return to Home"));
        }
    }
    Err(io::Error::other(
        "SpringBoard did not launch Settings from its icon",
    ))
}

fn pixel(frame: &DisplayFrame, x: usize, y: usize) -> [u8; 3] {
    frame.rgb_pixel(x, y)
}

fn capture(guest: &mut Process, timeout: Duration, springboard: bool) -> io::Result<DisplayFrame> {
    let draw = if springboard {
        Process::run_to_display_frame
    } else {
        Process::run_to_uikit_frame
    };
    let frame = draw(
        guest,
        FIRST_FRAME_BUDGET,
        timeout,
        &mut io::sink(),
        &mut io::stderr(),
        false,
    )?;
    if (frame.width, frame.height, frame.argb.len())
        != (WIDTH as u32, HEIGHT as u32, WIDTH * HEIGHT)
    {
        return Err(io::Error::other(
            "SpringBoard returned an invalid Retina frame",
        ));
    }
    Ok(frame)
}

fn touch(guest: &mut Process, phase: TouchPhase, x: f32) -> io::Result<()> {
    if !guest.queue_touch_with_age(phase, x, 430.0, Duration::ZERO) {
        return Err(io::Error::other(
            "SpringBoard could not queue the unlock drag",
        ));
    }
    Ok(())
}

fn shows_lock(frame: &DisplayFrame) -> bool {
    let white = |[red, green, blue]: [u8; 3]| {
        let low = red.min(green).min(blue);
        let high = red.max(green).max(blue);
        low > 188 && high - low < 14
    };
    matching_pixels(frame, [170, 60, 475, 177], white) >= 800
        && matching_pixels(frame, [56, 830, 145, 898], white) >= 2200
        && matching_pixels(frame, [544, 853, 591, 879], white) >= 350
}

fn shows_home(frame: &DisplayFrame) -> bool {
    // Use distinctive colors in six stock icons to distinguish the home grid from placeholders.
    matching_pixels(frame, [34, 75, 148, 175], |[r, g, b]| {
        g > r.saturating_add(55) && g > b.saturating_add(55)
    }) >= 2000
        && matching_pixels(frame, [344, 74, 448, 170], |[r, g, b]| {
            r > 160 && g > 105 && r > g.saturating_add(10) && g > b.saturating_add(45)
        }) >= 2000
        && matching_pixels(frame, [517, 93, 581, 151], |[r, g, b]| {
            b > 25 && b < 160 && b > r.saturating_add(20) && b > g.saturating_add(10)
        }) >= 400
        && matching_pixels(frame, [34, 428, 148, 525], |[r, g, b]| {
            r > 160 && g > 140 && r.min(g) > b.saturating_add(30)
        }) >= 2000
        && matching_pixels(frame, [340, 603, 453, 700], |[r, g, b]| {
            b > r.saturating_add(45) && g > r.saturating_add(10)
        }) >= 2000
        && matching_pixels(frame, [490, 809, 602, 915], |[r, g, b]| {
            r > 140 && r > g.saturating_add(30) && g > b.saturating_add(20)
        }) >= 2000
}

fn matching_pixels(
    frame: &DisplayFrame,
    [x0, y0, x1, y1]: [usize; 4],
    accept: impl Fn([u8; 3]) -> bool,
) -> usize {
    (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
        .filter(|&(x, y)| accept(frame.rgb_pixel(x, y)))
        .count()
}

fn save(path: &Path, frame: &DisplayFrame) -> io::Result<()> {
    let mut file = BufWriter::new(File::create(path)?);
    writeln!(file, "P6\n{} {}\n255", frame.width, frame.height)?;
    file.write_all(&frame.rgb_bytes())?;
    file.flush()
}
