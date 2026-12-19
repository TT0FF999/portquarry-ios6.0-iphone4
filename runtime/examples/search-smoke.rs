//! Search for Notes on the original iOS 6 SpringBoard search page and open it from the result.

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
            "usage: search-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY",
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
                search(&mut guest, output)?;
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

fn search(guest: &mut Process, output: &Path) -> io::Result<()> {
    // Swipe right from the first Home page to the search page.
    guest.queue_touch(TouchPhase::Down, 40.0, 240.0);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(400) {
        let progress = start.elapsed().as_secs_f32() / 0.4;
        guest.queue_touch(TouchPhase::Move, 40.0 + progress * 240.0, 240.0);
        settle(guest, Duration::from_millis(16))?;
    }
    guest.queue_touch(TouchPhase::Up, 280.0, 240.0);
    settle(guest, Duration::from_secs(6))?;
    // Type "no" on the keyboard the search field brings up.
    for (x, y) in [(224.0, 403.0), (272.0, 295.0)] {
        tap(guest, x, y)?;
        settle(guest, Duration::from_millis(1500))?;
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    let results = loop {
        let frame = capture(guest, Duration::from_secs(2), true);
        match frame {
            Ok(frame) if shows_notes_result(&frame) => break frame,
            Ok(frame) if Instant::now() >= deadline => {
                save(&output.join("search-last.ppm"), &frame)?;
                return Err(io::Error::other(
                    "the search page did not list Notes with its icon",
                ));
            }
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::TimedOut && Instant::now() < deadline => {
                ()
            }
            Err(error) => return Err(error),
        }
    };
    save(&output.join("search.ppm"), &results)?;
    println!("PASS: searching for \"no\" listed Notes with its icon");
    tap(guest, 160.0, 86.0)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        match capture(guest, Duration::from_millis(500), true) {
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => (),
            Err(error) => return Err(error),
        }
        if let Some(mut app) = guest.open_workspace_application(&mut io::stderr())? {
            let notes = capture(&mut app, Duration::from_secs(30), false)?;
            save(&output.join("notes.ppm"), &notes)?;
            if matching_pixels(&notes, [40, 300, 600, 900], yellow) < 100_000 {
                return Err(io::Error::other("the search result did not open Notes"));
            }
            println!("PASS: the Notes result opened Notes");
            return Ok(());
        }
    }
    Err(io::Error::other(
        "tapping the Notes result opened no application",
    ))
}

fn tap(guest: &mut Process, x: f32, y: f32) -> io::Result<()> {
    if !guest.queue_touch(TouchPhase::Down, x, y) {
        return Err(io::Error::other("SpringBoard did not accept a touch"));
    }
    settle(guest, Duration::from_millis(150))?;
    if !guest.queue_touch(TouchPhase::Up, x, y) {
        return Err(io::Error::other("SpringBoard did not accept a touch"));
    }
    Ok(())
}

fn settle(guest: &mut Process, duration: Duration) -> io::Result<()> {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        match capture(
            guest,
            deadline.saturating_duration_since(Instant::now()),
            true,
        ) {
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => break,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn yellow([red, green, blue]: [u8; 3]) -> bool {
    red > 200 && green > 190 && blue < 170 && red.min(green) > blue.saturating_add(50)
}

/// The first result row: the Notes icon in the left column and dark title text beside it.
fn shows_notes_result(frame: &DisplayFrame) -> bool {
    matching_pixels(frame, [24, 140, 86, 202], yellow) >= 1200
        && matching_pixels(frame, [106, 155, 210, 195], |[r, g, b]| {
            r.max(g).max(b) < 60
        }) >= 300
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
