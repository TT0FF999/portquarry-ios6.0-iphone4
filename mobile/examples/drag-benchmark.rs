//! Drags Home pages and the Settings list as a finger does and prints the CPU time per frame.
//! With `--features profile` it also writes which guest code ran.

mod common;

use common::{shows_home, Device, SETTINGS};
use portquarry_runtime::TouchPhase;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

type Point = (f32, f32);

fn cpu_time() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// Moves the finger at 60 Hz on fixed deadlines and counts the frames drawn meanwhile. Checking
/// the native routines takes seconds for a frame, so then the finger makes fewer, slower steps.
fn drag(device: &mut Device, from: Point, to: Point, frames: &mut u32) -> io::Result<Duration> {
    let (steps, interval) = match std::env::var_os("PQ_NATIVE_CHECK") {
        Some(_) => (10, Duration::from_secs(2)),
        None => (100, Duration::from_micros(16_667)),
    };
    let cpu = cpu_time();
    let start = Instant::now();
    device.touch(TouchPhase::Down, from);
    for step in 1..=steps {
        let next = start + interval * step;
        while Instant::now() < next {
            if let Some(frame) = device.session.render(next.saturating_duration_since(Instant::now()))? {
                device.frame = Some(frame);
                *frames += 1;
            }
        }
        let part = step as f32 / steps as f32;
        device.touch(TouchPhase::Move, (from.0 + (to.0 - from.0) * part, from.1 + (to.1 - from.1) * part));
    }
    let used = cpu_time() - cpu;
    device.run(Duration::from_millis(600))?;
    device.touch(TouchPhase::Up, to);
    device.run(Duration::from_millis(1500))?;
    Ok(used)
}

fn measure(device: &mut Device, name: &str, from: Point, to: Point) -> io::Result<()> {
    drag(device, from, to, &mut 0)?;
    drag(device, to, from, &mut 0)?;
    #[cfg(feature = "profile")]
    portquarry_runtime::profile::start();
    let (mut frames, mut used) = (0, Duration::ZERO);
    for _ in 0..3 {
        used += drag(device, from, to, &mut frames)?;
        used += drag(device, to, from, &mut frames)?;
    }
    #[cfg(feature = "profile")]
    portquarry_runtime::profile::finish(&mut io::BufWriter::new(fs::File::create(
        device.output.join(format!("{name}.profile")),
    )?))?;
    device.save(name)?;
    println!("{name}: {frames} frames, {:.2} ms CPU each", used.as_secs_f64() * 1e3 / f64::from(frames.max(1)));
    Ok(())
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = args.as_slice() else {
        return Err(io::Error::other("usage: drag-benchmark FIRMWARE_ROOT OUTPUT_DIRECTORY"));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked(Path::new(root), output, scratch.path())?;
    measure(&mut device, "home", (260.0, 200.0), (60.0, 200.0))?;
    device.tap(SETTINGS)?;
    device.wait("Settings", 30, |frame| !shows_home(frame))?;
    device.run(Duration::from_secs(6))?;
    measure(&mut device, "settings", (160.0, 399.0), (160.0, 122.0))
}
