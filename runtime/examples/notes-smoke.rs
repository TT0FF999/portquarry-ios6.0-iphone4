//! Type a note on the original iOS 6 keyboard and reopen its persistent store.

#[path = "common/notes_screen.rs"]
mod notes_screen;

use portquarry_runtime::{DisplayFrame, Firmware, Process, TouchPhase};
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const NOTES: &str = "/Applications/MobileNotes.app/MobileNotes";

fn main() -> io::Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = arguments.as_slice() else {
        return Err(io::Error::other("usage: notes-smoke FIRMWARE_ROOT OUTPUT"));
    };
    let (root, output) = (Path::new(root), Path::new(output));
    fs::create_dir_all(output)?;
    let temporary = tempfile::tempdir_in(output)?;
    let data = temporary.path().join("device");
    let database = data.join("mobile/Library/Notes/notes.sqlite");
    let mut app = open(root, &data)?;
    let first = next_frame(&mut app, Duration::from_secs(45))?;
    save_frame(output, "notes-list", &first)?;
    render_for(&mut app, Duration::from_secs(6))?;

    tap(&mut app, 300.0, 41.0)?;
    let keyboard = expect_frame(&mut app, Duration::from_secs(30), shows_keyboard)?;
    save_frame(output, "notes-keyboard", &keyboard)?;
    tap(&mut app, 192.0, 349.0)?;
    render_for(&mut app, Duration::from_secs(3))?;
    tap(&mut app, 240.0, 295.0)?;
    let typed = expect_frame(&mut app, Duration::from_secs(35), has_text)?;
    save_frame(output, "notes-typed", &typed)?;
    tap(&mut app, 290.0, 41.0)?;
    let saved = expect_frame(&mut app, Duration::from_secs(35), |frame| {
        has_text(frame) && !shows_keyboard(frame)
    })?;
    save_frame(output, "notes-saved", &saved)?;

    let deadline = Instant::now() + Duration::from_secs(15);
    while !saved_note(&database)? {
        if Instant::now() >= deadline {
            return Err(io::Error::other(
                "Notes did not persist the new title and body",
            ));
        }
        render(&mut app)?;
    }
    drop(app);
    let mut app = open(root, &data)?;
    let reopened = next_frame(&mut app, Duration::from_secs(45))?;
    save_frame(output, "notes-reopened", &reopened)?;
    if !saved_note(&database)? {
        return Err(io::Error::other(
            "the note disappeared after restarting Notes",
        ));
    }
    println!("PASS: the original Notes saved Hi in its database and reopened the device data");
    Ok(())
}

fn open(root: &Path, data: &Path) -> io::Result<Process> {
    let mut firmware = Firmware::read(root)?;
    firmware.mount_user_data(data)?;
    let image = firmware.executable(Path::new(NOTES))?;
    let entry = image
        .entry
        .ok_or_else(|| io::Error::other("Notes has no entry point"))?;
    let mut app = Process::load_from_firmware(
        firmware,
        &image,
        &[NOTES.as_bytes(), b"-RegisterForSystemEvents", b"YES"],
        &[],
    )?;
    app.start_ios6_window_server(
        entry,
        120_000_000,
        &mut io::sink(),
        &mut io::stderr(),
        false,
    )?;
    Ok(app)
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

fn next_frame(app: &mut Process, timeout: Duration) -> io::Result<DisplayFrame> {
    expect_frame(app, timeout, |_| true)
}

fn expect_frame(
    app: &mut Process,
    timeout: Duration,
    expected: impl Fn(&DisplayFrame) -> bool,
) -> io::Result<DisplayFrame> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(frame) = render(app)?.filter(&expected) {
            return Ok(frame);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "Notes did not draw the expected frame",
    ))
}

fn render_for(app: &mut Process, duration: Duration) -> io::Result<()> {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        render(app)?;
    }
    Ok(())
}

fn tap(app: &mut Process, x: f32, y: f32) -> io::Result<()> {
    if !app.queue_touch(TouchPhase::Down, x, y) {
        return Err(io::Error::other("Notes did not accept touch down"));
    }
    render_for(app, Duration::from_millis(500))?;
    if !app.queue_touch(TouchPhase::Up, x, y) {
        return Err(io::Error::other("Notes did not accept touch up"));
    }
    Ok(())
}

fn shows_keyboard(frame: &DisplayFrame) -> bool {
    notes_screen::keyboard_visible(|x, y| rgb(frame, x, y))
}

fn has_text(frame: &DisplayFrame) -> bool {
    notes_screen::note_ink(|x, y| rgb(frame, x, y)) > 180
}

fn rgb(frame: &DisplayFrame, x: usize, y: usize) -> [u8; 3] {
    frame.rgb_pixel(x, y)
}

fn save_frame(output: &Path, name: &str, frame: &DisplayFrame) -> io::Result<()> {
    let mut file = fs::File::create(output.join(format!("{name}.ppm")))?;
    write!(file, "P6\n{} {}\n255\n", frame.width, frame.height)?;
    file.write_all(&frame.rgb_bytes())
}

fn saved_note(database: &Path) -> io::Result<bool> {
    if !database.is_file() {
        return Ok(false);
    }
    let result = Command::new("sqlite3")
        .arg("-readonly")
        .arg(database)
        .arg(concat!(
            "SELECT (SELECT count(*) FROM ZNOTE WHERE ZTITLE = 'Hi'), ",
            "(SELECT count(*) FROM ZNOTEBODY WHERE ZCONTENT LIKE '%Hi%');"
        ))
        .output()?;
    Ok(result.status.success() && result.stdout == b"1|1\n")
}
