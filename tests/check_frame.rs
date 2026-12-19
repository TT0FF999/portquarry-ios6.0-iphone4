//! Verify the image produced by the original iOS CoreGraphics.

use std::process::ExitCode;

const WIDTH: usize = 320;
const HEIGHT: usize = 192;
const HEADER: &[u8] = b"P6\n320 192\n255\n";

fn main() -> ExitCode {
    match check() {
        Ok(message) => {
            println!("PASS: {message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn check() -> Result<&'static str, String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (filename, settings) = match args.as_slice() {
        [filename] => (filename, false),
        [option, filename] if option == "--settings-tap" => (filename, true),
        _ => return Err("usage: check-frame [--settings-tap] FRAME.ppm".into()),
    };
    let data = std::fs::read(filename).map_err(|error| error.to_string())?;
    if settings {
        return check_settings(&data);
    }
    let pixels = data
        .strip_prefix(HEADER)
        .filter(|pixels| pixels.len() == WIDTH * HEIGHT * 3)
        .ok_or("Expected a complete 320 x 192 RGB frame")?;
    for (x, y, expected) in [
        (10, 10, [13, 26, 38]),
        (88, 129, [56, 179, 184]),
        (232, 61, [227, 120, 74]),
        (160, 95, [237, 197, 120]),
    ] {
        let offset = (y * WIDTH + x) * 3;
        let pixel = &pixels[offset..offset + 3];
        if pixel
            .iter()
            .zip(expected)
            .any(|(&actual, reference)| actual.abs_diff(reference) > 2)
        {
            return Err(format!(
                "Unexpected pixel at ({x}, {y}): expected {expected:?}, found {pixel:?}"
            ));
        }
    }
    Ok("firmware CoreGraphics rendered the expected pixels")
}

fn check_settings(data: &[u8]) -> Result<&'static str, String> {
    let pixels = data
        .strip_prefix(b"P6\n640 960\n255\n")
        .filter(|pixels| pixels.len() == 640 * 960 * 3)
        .ok_or("expected a complete 640 x 960 RGB frame")?;
    let pixel = |x: usize, y: usize| {
        let start = (y * 640 + x) * 3;
        &pixels[start..start + 3]
    };
    let title = pixel(278, 86);
    let label = pixel(118, 193);
    if title.iter().any(|&value| value < 220) || label.iter().any(|&value| value > 50) {
        return Err(format!(
            "Settings title or Airplane Mode label is missing: {title:?}, {label:?}"
        ));
    }
    for y in [700, 738] {
        let selected = pixel(330, y);
        if selected[0] >= 40 || !(80..=180).contains(&selected[1]) || selected[2] <= 200 {
            return Err(format!(
                "General did not draw its selected row at y={y}: {selected:?}"
            ));
        }
    }
    Ok("firmware Settings drew its labels and highlighted General after a guest touch")
}
