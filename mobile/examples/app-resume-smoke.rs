//! Opens apps from the original Home screen, leaves them with Home and checks that the last one
//! comes back where it was. Input goes through the same inbox as on a phone.

mod common;

use common::{shows_home, shows_settings, Device, SETTINGS};
use portquarry_mobile::ScreenFrame;
use portquarry_runtime::TouchPhase;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

const NOTES: (f32, f32) = (46.0, 238.0);

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = args.as_slice() else {
        return Err(io::Error::other("usage: app-resume-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY"));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked(Path::new(root), output, scratch.path())?;

    device.tap(SETTINGS)?;
    let launch = device.wait("Settings", 30, shows_settings)?;
    device.run(Duration::from_secs(3))?;
    device.drag((160.0, 400.0), (160.0, 200.0), 30)?;
    device.run(Duration::from_millis(600))?;
    device.touch(TouchPhase::Up, (160.0, 200.0));
    device.run(Duration::from_secs(2))?;
    let scrolled = device.frame.clone().unwrap();
    device.save("scrolled")?;

    // Leave and come back several times. A fresh launch would show the top of the list.
    for round in 1..=5 {
        device.home()?;
        device.tap(SETTINGS)?;
        let resume = device.wait("the scrolled Settings list", 5, |frame| same(frame, &scrolled))?;
        println!("round {round}: Settings came back in {} ms (first launch {} ms)", resume.as_millis(), launch.as_millis());
        device.run(Duration::from_millis(800))?;
    }
    device.save("resumed")?;
    // The resumed app still takes touches.
    device.drag((160.0, 200.0), (160.0, 400.0), 30)?;
    device.run(Duration::from_millis(600))?;
    device.touch(TouchPhase::Up, (160.0, 400.0));
    device.wait("the top of the list after a drag", 8, shows_settings)?;
    println!("PASS: Settings resumed with its scroll position and kept taking touches");

    // Leaving with the finger down must not leave the app with a stuck touch.
    device.drag((160.0, 300.0), (160.0, 250.0), 10)?;
    device.home()?;
    device.touch(TouchPhase::Up, (160.0, 250.0));
    device.run(Duration::from_millis(300))?;
    device.tap(SETTINGS)?;
    device.wait("Settings after an interrupted drag", 5, |frame| !shows_home(frame))?;
    device.run(Duration::from_secs(2))?;
    device.tap((118.0, 363.0))?;
    let settings = device.frame.clone().unwrap();
    device.wait("a row opened by a tap", 8, |frame| !same(frame, &settings))?;
    println!("PASS: an interrupted drag ended with the app");

    // Another app replaces it. Both still open.
    device.home()?;
    device.tap(NOTES)?;
    device.wait("Notes", 30, |frame| !shows_home(frame))?;
    device.run(Duration::from_secs(4))?;
    let notes = device.frame.clone().unwrap();
    device.save("notes")?;
    device.home()?;
    device.tap(SETTINGS)?;
    device.wait("Settings after Notes", 30, |frame| !shows_home(frame) && !same(frame, &notes))?;
    device.run(Duration::from_secs(4))?;
    device.save("settings-after-notes")?;
    device.home()?;
    // Without the suspended process SpringBoard's record of it must not block a fresh launch.
    device.session.release_suspended();
    device.tap(SETTINGS)?;
    device.wait("Settings after releasing memory", 30, |frame| !shows_home(frame))?;
    device.run(Duration::from_secs(3))?;
    device.save("settings-after-release")?;
    device.home()?;
    println!("PASS: other apps and a released app opened afresh");
    Ok(())
}

fn same(frame: &ScreenFrame, other: &ScreenFrame) -> bool {
    let mut changed = 0;
    for y in (130..950).step_by(5) {
        for x in (10..630).step_by(5) {
            let (a, b) = (frame.rgb_pixel(x, y), other.rgb_pixel(x, y));
            changed += usize::from(a.iter().zip(b).any(|(&a, b)| a.abs_diff(b) > 24));
        }
    }
    changed < 160
}
