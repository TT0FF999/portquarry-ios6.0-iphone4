//! Type into the original iOS 6 Mail account form: the keyboard comes up and the text lands.

#[path = "common/notes_screen.rs"]
#[allow(dead_code)]
mod notes_screen;

use portquarry_runtime::{DisplayFrame, Firmware, Process, TouchPhase};
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const MAIL: &str = "/Applications/MobileMail.app/MobileMail";

fn main() -> io::Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = arguments.as_slice() else {
        return Err(io::Error::other("usage: mail-smoke FIRMWARE_ROOT OUTPUT"));
    };
    let (root, output) = (Path::new(root), Path::new(output));
    fs::create_dir_all(output)?;
    let temporary = tempfile::tempdir_in(output)?;
    let mut firmware = Firmware::read(root)?;
    firmware.mount_user_data(&temporary.path().join("device"))?;
    let image = firmware.executable(Path::new(MAIL))?;
    let entry = image
        .entry
        .ok_or_else(|| io::Error::other("Mail has no entry point"))?;
    let mut app = Process::load_from_firmware(
        firmware,
        &image,
        &[MAIL.as_bytes(), b"-RegisterForSystemEvents", b"YES"],
        &[],
    )?;
    app.start_ios6_window_server(
        entry,
        120_000_000,
        &mut io::sink(),
        &mut io::stderr(),
        false,
    )?;

    let welcome = expect_frame(&mut app, Duration::from_secs(60), |frame| {
        // The Gmail row's red M.
        count(frame, [250, 450, 390, 530], |[r, g, b]| {
            r > 170 && g < 80 && b < 80
        }) > 300
    })?;
    save_frame(output, "mail-welcome", &welcome)?;
    render_for(&mut app, Duration::from_secs(2))?;
    tap(&mut app, 160.0, 240.0)?;
    render_for(&mut app, Duration::from_secs(4))?;
    tap(&mut app, 200.0, 100.0)?;
    let keyboard = expect_frame(&mut app, Duration::from_secs(30), shows_keyboard)?;
    save_frame(output, "mail-keyboard", &keyboard)?;
    println!("PASS: tapping the Mail account form's Name field brought up the keyboard");
    render_for(&mut app, Duration::from_secs(2))?;
    tap(&mut app, 192.0, 349.0)?;
    render_for(&mut app, Duration::from_secs(1))?;
    tap(&mut app, 240.0, 295.0)?;
    let typed = expect_frame(&mut app, Duration::from_secs(30), |frame| {
        // The typed name is drawn in blue where the grey placeholder was.
        count(frame, [250, 170, 330, 215], |[r, _, b]| {
            b > r.saturating_add(50) && b < 200
        }) > 150
    })?;
    save_frame(output, "mail-typed", &typed)?;
    println!("PASS: typed Hi into the Mail account form");
    Ok(())
}

fn count(
    frame: &DisplayFrame,
    [x0, y0, x1, y1]: [usize; 4],
    accept: impl Fn([u8; 3]) -> bool,
) -> usize {
    (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
        .filter(|&(x, y)| accept(frame.rgb_pixel(x, y)))
        .count()
}

fn render(app: &mut Process) -> io::Result<Option<DisplayFrame>> {
    match app.run_to_uikit_frame(
        4_000_000_000,
        Duration::from_millis(500),
        &mut io::sink(),
        &mut io::stderr(),
        false,
    ) {
        Ok(frame) => Ok(Some(frame)),
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(None),
        Err(error) => Err(error),
    }
}

fn render_for(app: &mut Process, duration: Duration) -> io::Result<()> {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        render(app)?;
    }
    Ok(())
}

fn expect_frame(
    app: &mut Process,
    timeout: Duration,
    expected: impl Fn(&DisplayFrame) -> bool,
) -> io::Result<DisplayFrame> {
    let deadline = Instant::now() + timeout;
    let mut last = None;
    while Instant::now() < deadline {
        if let Some(frame) = render(app)? {
            if expected(&frame) {
                return Ok(frame);
            }
            last = Some(frame);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!(
            "Mail did not draw the expected frame (last frame: {})",
            last.is_some()
        ),
    ))
}

fn tap(app: &mut Process, x: f32, y: f32) -> io::Result<()> {
    if !app.queue_touch(TouchPhase::Down, x, y) {
        return Err(io::Error::other("Mail did not accept touch down"));
    }
    render_for(app, Duration::from_millis(150))?;
    if !app.queue_touch(TouchPhase::Up, x, y) {
        return Err(io::Error::other("Mail did not accept touch up"));
    }
    Ok(())
}

fn shows_keyboard(frame: &DisplayFrame) -> bool {
    notes_screen::keyboard_visible(|x, y| frame.rgb_pixel(x, y))
}

fn save_frame(output: &Path, name: &str, frame: &DisplayFrame) -> io::Result<()> {
    let mut file = fs::File::create(output.join(format!("{name}.ppm")))?;
    write!(file, "P6\n{} {}\n255\n", frame.width, frame.height)?;
    file.write_all(&frame.rgb_bytes())
}
