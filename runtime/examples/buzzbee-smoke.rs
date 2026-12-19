use portquarry_runtime::{DisplayFrame, Firmware, Process, TouchPhase};
use std::env;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::time::{Duration, Instant};

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [root, bundle, output] = args.as_slice() else {
        return Err(io::Error::other(
            "usage: buzzbee-smoke FIRMWARE_ROOT BuzzBee.app OUTPUT_DIRECTORY",
        ));
    };
    let (root, bundle, output) = (Path::new(root), Path::new(bundle), Path::new(output));
    fs::create_dir_all(output)?;
    let autoplay = observe(root, bundle, true)?;
    if (autoplay.width, autoplay.height) != (640, 960) || autoplay.argb.len() != 640 * 960 {
        return Err(io::Error::other("BuzzBee produced an invalid Retina frame"));
    }
    let [red, green, blue] = autoplay.rgb_pixel(300, 820);
    if !(green > 150
        && u16::from(green) > u16::from(red) + 40
        && u16::from(green) > u16::from(blue) + 60)
    {
        return Err(io::Error::other(format!(
            "BuzzBee did not draw the meadow: {red}, {green}, {blue}"
        )));
    }
    write_frame(output.join("autoplay.ppm").as_path(), &autoplay)?;
    println!("PASS: BuzzBee passed ten pillars and rendered the meadow");
    let over = observe(root, bundle, false)?;
    write_frame(output.join("over.ppm").as_path(), &over)?;
    println!("PASS: three host taps started BuzzBee, and the falling bee ended the game");
    Ok(())
}

fn observe(root: &Path, bundle: &Path, autoplay: bool) -> io::Result<DisplayFrame> {
    let mut firmware = Firmware::read(root)?;
    let path = firmware.mount_application(bundle)?;
    let executable = firmware.executable(&path)?;
    let args: &[&[u8]] = &[
        path.as_os_str().as_encoded_bytes(),
        b"-RegisterForSystemEvents",
        b"YES",
    ];
    let environment: &[&[u8]] = if autoplay {
        &[b"BUZZBEE_AUTOPLAY=1"]
    } else {
        &[]
    };
    let mut guest = Process::load_from_firmware(firmware, &executable, args, environment)?;
    let mut stdout = io::sink();
    let mut log = Vec::new();
    let entry = executable
        .entry
        .ok_or_else(|| io::Error::other("BuzzBee has no Mach-O entry"))?;
    guest.start_ios6_window_server(entry, 120_000_000, &mut stdout, &mut log, false)?;
    let mut frame = guest.run_to_display_frame(
        600_000_000,
        Duration::from_secs(30),
        &mut stdout,
        &mut log,
        false,
    )?;
    let start = Instant::now();
    let expected = if autoplay {
        "BuzzBee: score 10"
    } else {
        "BuzzBee: game over with 0"
    };
    let mut transitions = 0;
    let mut observed = false;
    let mut interval = Duration::from_millis(250);
    let mut frames = 0;
    let mut ended = None;
    while start.elapsed() < Duration::from_secs(if autoplay { 45 } else { 12 }) {
        if !autoplay && transitions < 6 && start.elapsed() >= interval {
            let down = transitions % 2 == 0;
            let phase = if down {
                TouchPhase::Down
            } else {
                TouchPhase::Up
            };
            if !guest.queue_touch(phase, 160.0, 240.0) {
                return Err(io::Error::other(
                    "BuzzBee could not queue the scripted touch",
                ));
            }
            transitions += 1;
            interval += Duration::from_millis(if down { 100 } else { 350 });
        }
        let captured = guest.run_to_display_frame(
            50_000_000,
            Duration::from_millis(250),
            &mut stdout,
            &mut log,
            false,
        );
        observed |= String::from_utf8_lossy(&log)
            .lines()
            .any(|line| line.ends_with(expected));
        if observed && ended.is_none() {
            ended = Some(Instant::now());
        }
        match captured {
            Ok(new) => {
                frame = new;
                frames += 1;
            }
            Err(error) if error.kind() == io::ErrorKind::TimedOut => (),
            Err(error) => {
                return Err(io::Error::other(format!(
                    "{error}\n{}",
                    String::from_utf8_lossy(&log)
                )))
            }
        }
        if observed
            && (autoplay || transitions == 6)
            && ended.is_some_and(|end| end.elapsed() >= Duration::from_millis(200))
        {
            println!(
                "{frames} frames in {:.1} seconds",
                start.elapsed().as_secs_f64()
            );
            return Ok(frame);
        }
    }
    Err(io::Error::other(format!(
        "did not see {expected}\n{}",
        String::from_utf8_lossy(&log)
    )))
}

fn write_frame(path: &Path, frame: &DisplayFrame) -> io::Result<()> {
    let mut output = BufWriter::new(File::create(path)?);
    writeln!(output, "P6\n{} {}\n255", frame.width, frame.height)?;
    output.write_all(&frame.rgb_bytes())?;
    output.flush()
}
