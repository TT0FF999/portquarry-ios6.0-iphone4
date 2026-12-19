use portquarry_runtime::{DisplayFrame, Firmware, Process, TouchPhase};
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

const APP: &str = "/Applications/MobileSlideShow.app/MobileSlideShow";
const INSTRUCTIONS: u64 = 4_000_000_000;

fn main() -> io::Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = arguments.as_slice() else {
        return Err(io::Error::other("usage: photos-smoke FIRMWARE_ROOT OUTPUT"));
    };
    let (root, output) = (Path::new(root), Path::new(output));
    fs::create_dir_all(output)?;
    let scratch = tempfile::tempdir_in(output)?;
    let data = scratch.path().join("device");

    let mut photos = open(root, &data)?;
    expect(&mut photos, output, "empty-albums", |frame| {
        count(frame, [235, 57, 405, 102], white) >= 1_000
            && count(frame, [12, 55, 75, 112], white) >= 180
            && count(frame, [61, 350, 240, 545], |[r, g, b]| {
                (186..220).contains(&r) && b.saturating_sub(g) > 4 && g.saturating_add(4) > r
            }) >= 8_000
    })?;
    settle(&mut photos, 3_000)?;
    tap(&mut photos, 23.0, 42.0)?;
    expect(&mut photos, output, "new-album", |frame| {
        let field = (30..125).find(|&x| pixel(frame, x, 292).iter().all(|&v| v >= 235));
        field.is_some_and(|x| (58..=62).contains(&x))
            && count(frame, [35, 160, 605, 253], |[r, g, b]| {
                r < 30 && g < 45 && b.saturating_sub(g) > 20
            }) >= 12_000
            && count(frame, [12, 565, 53, 620], white) >= 1_000
    })?;
    settle(&mut photos, 2_400)?;
    tap(&mut photos, 32.0, 349.0)?;
    expect(&mut photos, output, "typed-title", |frame| {
        count(frame, [80, 280, 110, 309], dark) >= 40
            && count(frame, [70, 270, 560, 317], white) >= 18_000
    })?;
    settle(&mut photos, 1_200)?;
    tap(&mut photos, 225.0, 196.0)?;
    expect(&mut photos, output, "saved-album", |frame| {
        album_row(frame)
            && count(frame, [540, 117, 612, 170], |[r, g, b]| {
                r < 85 && b.saturating_sub(g) > 35
            }) >= 900
    })?;
    let metadata = data.join("mobile/Media/PhotoData/AlbumsMetadata");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !album_metadata_saved(&metadata) && Instant::now() < deadline {
        render(&mut photos)?;
    }
    if !album_metadata_saved(&metadata) {
        return Err(io::Error::other("assetsd did not save the album metadata"));
    }
    drop(photos);

    let mut photos = open(root, &data)?;
    expect(&mut photos, output, "reopened-list", |frame| {
        album_row(frame) && count(frame, [126, 265, 161, 320], dark) >= 100
    })?;
    settle(&mut photos, 2_000)?;
    tap(&mut photos, 90.0, 147.0)?;
    expect(&mut photos, output, "reopened-album", |frame| {
        !album_row(frame)
            && count(frame, [0, 42, 120, 128], dark) >= 250
            && count(frame, [290, 65, 350, 105], white) >= 160
    })?;
    println!("PASS: original Photos created the A album and opened it again after a restart");
    Ok(())
}

fn album_metadata_saved(directory: &Path) -> bool {
    directory.join("0.albumlistmetadata").is_file()
        && fs::read_dir(directory).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "albummetadata")
                    && entry
                        .metadata()
                        .is_ok_and(|info| info.is_file() && info.len() > 0)
            })
        })
}

fn open(root: &Path, data: &Path) -> io::Result<Process> {
    let mut firmware = Firmware::read(root)?;
    firmware.mount_user_data(data)?;
    let image = firmware.executable(Path::new(APP))?;
    let entry = image
        .entry
        .ok_or_else(|| io::Error::other("Photos has no entry"))?;
    let mut process = Process::load_from_firmware(
        firmware,
        &image,
        &[APP.as_bytes(), b"-RegisterForSystemEvents", b"YES"],
        &[],
    )?;
    process.start_ios6_window_server(
        entry,
        120_000_000,
        &mut io::sink(),
        &mut io::stderr(),
        false,
    )?;
    Ok(process)
}

fn render(photos: &mut Process) -> io::Result<Option<DisplayFrame>> {
    match photos.run_to_uikit_frame(
        INSTRUCTIONS,
        Duration::from_millis(500),
        &mut io::sink(),
        &mut io::stderr(),
        false,
    ) {
        Ok(frame) if (frame.width, frame.height) == (640, 960) => Ok(Some(frame)),
        Ok(_) => Err(io::Error::other("unexpected Photos frame size")),
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(None),
        Err(error) => Err(error),
    }
}

fn settle(photos: &mut Process, millis: u64) -> io::Result<()> {
    let end = Instant::now() + Duration::from_millis(millis);
    while Instant::now() < end {
        render(photos)?;
    }
    Ok(())
}

fn tap(photos: &mut Process, x: f32, y: f32) -> io::Result<()> {
    photos.queue_touch(TouchPhase::Down, x, y);
    settle(photos, 330)?;
    photos.queue_touch(TouchPhase::Up, x, y);
    Ok(())
}

fn expect(
    photos: &mut Process,
    output: &Path,
    name: &str,
    shows_state: impl Fn(&DisplayFrame) -> bool,
) -> io::Result<()> {
    let end = Instant::now() + Duration::from_secs(90);
    let mut last = None;
    while Instant::now() < end {
        if let Some(frame) = render(photos)? {
            if shows_state(&frame) {
                save(&output.join(format!("{name}.ppm")), &frame)?;
                return Ok(());
            }
            last = Some(frame);
        }
    }
    if let Some(frame) = last {
        save(&output.join(format!("last-{name}.ppm")), &frame)?;
    }
    Err(io::Error::other(format!("Photos did not display {name}")))
}

fn save(output: &Path, frame: &DisplayFrame) -> io::Result<()> {
    let mut bytes = format!("P6\n{} {}\n255\n", frame.width, frame.height).into_bytes();
    bytes.extend_from_slice(&frame.rgb_bytes());
    fs::write(output, bytes)
}

fn pixel(frame: &DisplayFrame, x: usize, y: usize) -> [u8; 3] {
    frame.rgb_pixel(x, y)
}

fn count(
    frame: &DisplayFrame,
    [left, top, right, bottom]: [usize; 4],
    test: impl Fn([u8; 3]) -> bool,
) -> usize {
    (top..bottom)
        .flat_map(|y| (left..right).map(move |x| (x, y)))
        .filter(|&(x, y)| test(pixel(frame, x, y)))
        .count()
}

fn album_row(frame: &DisplayFrame) -> bool {
    count(frame, [122, 171, 365, 263], dark) >= 1_000
        && count(frame, [120, 325, 330, 345], white) >= 3_900
}

fn white(pixel: [u8; 3]) -> bool {
    pixel.iter().all(|&value| value > 220)
}

fn dark(pixel: [u8; 3]) -> bool {
    pixel.iter().all(|&value| value < 80)
}
