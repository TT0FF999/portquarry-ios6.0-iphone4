//! Plays input into InputProbe and checks the calls UIKit makes in the app.
use portquarry_runtime::{Firmware, Process, TouchPhase};
use std::env;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [root, bundle] = args.as_slice() else {
        return Err(io::Error::other("usage: input-probe-smoke FIRMWARE_ROOT InputProbe.app"));
    };
    let mut probe = Probe::launch(Path::new(root), Path::new(bundle))?;
    // Four fingers land and lift in different orders. A finger that stays down must stay one
    // UITouch: it never ends, or begins again, because another finger came or went.
    use TouchPhase::{Down, Move, Up};
    let steps = [
        (1, Down, 60.0, 400.0, "began 1 of 1"),
        (2, Down, 200.0, 200.0, "began 1 of 2"),
        (2, Move, 220.0, 200.0, "moved 1 of 2"),
        (2, Up, 220.0, 200.0, "ended 1 of 2"),
        (1, Move, 62.0, 400.0, "moved 1 of 1"),
        (3, Down, 100.0, 100.0, "began 1 of 2"),
        (1, Up, 62.0, 400.0, "ended 1 of 2"),
        (3, Move, 110.0, 100.0, "moved 1 of 1"),
        (4, Down, 150.0, 300.0, "began 1 of 2"),
        (2, Down, 250.0, 50.0, "began 1 of 3"),
        (4, Move, 160.0, 300.0, "moved 1 of 3"),
        (3, Up, 110.0, 100.0, "ended 1 of 3"),
        (2, Up, 250.0, 50.0, "ended 1 of 2"),
        (4, Move, 170.0, 300.0, "moved 1 of 1"),
        (4, Up, 170.0, 300.0, "ended 1 of 1"),
    ];
    for (finger, phase, x, y, expected) in steps {
        if !probe.guest.queue_finger_touch(finger, phase, x, y) {
            return Err(io::Error::other(format!("could not queue {phase:?} of finger {finger}")));
        }
        let seen = probe.settle()?;
        if seen != [expected] {
            return Err(io::Error::other(format!(
                "{phase:?} of finger {finger}: expected [{expected}], UIKit called {seen:?}"
            )));
        }
    }
    println!("PASS: {} touches of four fingers gave UIKit's expected calls", steps.len());

    // Turning the phone: UIDevice posts its notification with the new orientation.
    for orientation in [3, 1, 4] {
        probe.guest.set_orientation(orientation);
        let seen = probe.settle()?;
        let expected = format!("orientation {orientation}");
        if seen != [expected.clone()] {
            return Err(io::Error::other(format!("expected [{expected}], the app saw {seen:?}")));
        }
    }
    println!("PASS: UIDevice reported each new orientation once");

    // The app asked UIAccelerometer, and Core Motion for both sensors, for 30 readings a second.
    let near_30_hz = |interval: Option<Duration>| {
        interval.is_some_and(|interval| interval <= Duration::from_secs_f64(1.0 / 30.0) + Duration::from_micros(10))
    };
    if !near_30_hz(probe.guest.accelerometer_interval()) {
        return Err(io::Error::other(format!(
            "the app's accelerometer interval is {:?}",
            probe.guest.accelerometer_interval()
        )));
    }
    if !near_30_hz(probe.guest.gyro_interval()) {
        return Err(io::Error::other(format!("the app's gyroscope interval is {:?}", probe.guest.gyro_interval())));
    }
    probe.guest.set_acceleration([0.5, -0.25, -0.75]);
    let started = Instant::now();
    let seen = probe.settle()?;
    let seconds = started.elapsed().as_secs_f64();
    // The app reads Core Motion twice a second; the rest come from UIAccelerometer.
    let (motion, uikit): (Vec<_>, Vec<_>) = seen.iter().partition(|line| line.starts_with("motion "));
    let readings = uikit.iter().filter(|line| **line == "acceleration 0.50 -0.25 -0.75").count();
    if readings == 0 || readings != uikit.len() || readings as f64 > seconds * 30.0 + 2.0 {
        return Err(io::Error::other(format!("in {seconds:.2} s the app saw {seen:?}")));
    }
    println!("PASS: UIAccelerometer delivered {readings} readings in {seconds:.2} s");
    if !motion.iter().any(|line| *line == "motion acceleration 0.50 -0.25 -0.75")
        || motion.iter().any(|line| line.starts_with("motion acceleration") && *line != "motion acceleration 0.50 -0.25 -0.75")
    {
        return Err(io::Error::other(format!("Core Motion's accelerometer gave {motion:?}")));
    }
    println!("PASS: Core Motion read the accelerometer");

    // The gyroscope turns counterclockwise about each axis in turn.
    for rotation in [[1.5, 0.0, 0.0], [0.0, -0.75, 0.0], [0.0, 0.0, 2.25]] {
        probe.guest.set_rotation(rotation);
        let expected = format!("motion rotation {:.2} {:.2} {:.2}", rotation[0], rotation[1], rotation[2]);
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.extend(probe.settle()?);
            if seen.contains(&expected) {
                break;
            }
        }
        if !seen.contains(&expected) {
            return Err(io::Error::other(format!("expected {expected}, the app saw {seen:?}")));
        }
    }
    println!("PASS: Core Motion read the gyroscope");

    // Held still, device motion settles on gravity along the accelerometer's reading.
    probe.guest.set_rotation([0.0; 3]);
    probe.guest.set_magnetic_field([20.0, -5.0, -40.0]);
    let mut seen = Vec::new();
    for _ in 0..6 {
        seen.extend(probe.settle()?);
    }
    if !seen.iter().any(|line| line == "motion field 20.0 -5.0 -40.0") {
        return Err(io::Error::other(format!("Core Motion's magnetometer gave {seen:?}")));
    }
    println!("PASS: Core Motion read the magnetometer");
    let gravity = seen
        .iter()
        .rev()
        .find_map(|line| line.strip_prefix("motion gravity "))
        .map(|axes| axes.split(' ').filter_map(|axis| axis.parse::<f32>().ok()).collect::<Vec<_>>());
    let length = (0.5f32 * 0.5 + 0.25 * 0.25 + 0.75 * 0.75).sqrt();
    let expected = [0.5 / length, -0.25 / length, -0.75 / length];
    if !gravity.as_ref().is_some_and(|gravity| {
        gravity.len() == 3 && gravity.iter().zip(expected).all(|(axis, want)| (axis - want).abs() < 0.1)
    }) {
        return Err(io::Error::other(format!("device motion's gravity was {gravity:?}, expected about {expected:?}")));
    }
    println!("PASS: Core Motion's device motion found gravity");
    Ok(())
}

struct Probe {
    guest: Process,
    log: Vec<u8>,
}

impl Probe {
    fn launch(root: &Path, bundle: &Path) -> io::Result<Self> {
        let mut firmware = Firmware::read(root)?;
        let path = firmware.mount_application(bundle)?;
        let executable = firmware.executable(&path)?;
        let args: &[&[u8]] = &[path.as_os_str().as_encoded_bytes(), b"-RegisterForSystemEvents", b"YES"];
        let guest = Process::load_from_firmware(firmware, &executable, args, &[])?;
        let entry = executable.entry.ok_or_else(|| io::Error::other("InputProbe has no Mach-O entry"))?;
        let mut probe = Self { guest, log: Vec::new() };
        probe.guest.start_ios6_window_server(entry, 120_000_000, &mut io::sink(), &mut probe.log, false)?;
        probe.guest.run_to_display_frame(600_000_000, Duration::from_secs(30), &mut io::sink(), &mut probe.log, false)?;
        if !probe.lines().iter().any(|line| line == "ready") {
            return Err(io::Error::other(format!("InputProbe did not start\n{}", String::from_utf8_lossy(&probe.log))));
        }
        probe.log.clear();
        Ok(probe)
    }

    /// Runs the guest until it has had time to handle what was queued, and returns its new lines.
    fn settle(&mut self) -> io::Result<Vec<String>> {
        for _ in 0..6 {
            match self.guest.run_to_display_frame(30_000_000, Duration::from_millis(150), &mut io::sink(), &mut self.log, false) {
                Err(error) if error.kind() != io::ErrorKind::TimedOut => return Err(error),
                _ => (),
            }
        }
        let lines = self.lines();
        self.log.clear();
        Ok(lines)
    }

    fn lines(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.log)
            .lines()
            .filter_map(|line| line.split_once("probe: ").map(|(_, rest)| rest.to_string()))
            .collect()
    }
}
