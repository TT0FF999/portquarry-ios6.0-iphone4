//! Runs scripted iOS cases on a connected device and verifies fresh guest evidence.

#[path = "common/notes_screen.rs"]
mod notes_screen;

use png::{ColorType, Decoder, Transformations};
use serde_json::{Map, Value};
use std::env;
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DEFAULT_BUNDLE: &str = "dev.portquarry.ios";
const DIAGNOSTICS: &str = "Documents/Diagnostics";
const IO_TIMEOUT: &str = "15";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Scenario {
    name: &'static str,
    autorun: &'static str,
    phase: &'static str,
    steps: &'static str,
    evidence: Evidence,
}

#[derive(Clone, Copy)]
enum Evidence {
    Startup,
    Touch,
    Keyboard,
    Calculator,
    Notes,
    Home,
    SettingsHandoff,
    ShortcutHandoff,
    Resume,
    Camera,
    Game { autoplay: bool },
}

const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "settings",
        autorun: "settings",
        phase: "Settings",
        steps: "wait:5;capture:before;tap:118,363,800;wait:12;capture:after",
        evidence: Evidence::Touch,
    },
    Scenario {
        name: "settings-scroll",
        autorun: "settings",
        phase: "Settings",
        steps: "wait:5;capture:before;swipe:160,399,160,122;wait:10;capture:after",
        evidence: Evidence::Touch,
    },
    Scenario {
        name: "keyboard",
        autorun: "settings",
        phase: "Settings",
        steps: concat!(
            "wait:5;tap:118,363,800;wait:12;tap:160,97,800;wait:16;",
            "capture:before;tap:160,97,800;wait:16;capture:after"
        ),
        evidence: Evidence::Keyboard,
    },
    Scenario {
        name: "calculator",
        autorun: "system:com.apple.calculator",
        phase: "com.apple.calculator",
        steps: concat!(
            "wait:2;capture:before;tap:43,264,350;wait:2;tap:277,325,350;wait:2;",
            "tap:120,264,350;wait:2;tap:277,420,350;wait:3;capture:after"
        ),
        evidence: Evidence::Calculator,
    },
    Scenario {
        name: "notes",
        autorun: "system:com.apple.mobilenotes",
        phase: "com.apple.mobilenotes",
        steps: concat!(
            "wait:3;capture:before;tap:300,41,500;wait:5;capture:keyboard;",
            "tap:192,349,350;wait:4;tap:240,295,350;wait:5;tap:290,41,800;wait:13;capture:after"
        ),
        evidence: Evidence::Notes,
    },
    Scenario {
        name: "contacts",
        autorun: "system:com.apple.MobileAddressBook",
        phase: "com.apple.MobileAddressBook",
        steps: "wait:3;capture:before;tap:300,41,500;wait:5;capture:after",
        evidence: Evidence::Touch,
    },
    Scenario {
        name: "mail",
        autorun: "system:com.apple.mobilemail",
        phase: "com.apple.mobilemail",
        steps: "wait:12;tap:160,380,350;wait:5",
        evidence: Evidence::Startup,
    },
    Scenario {
        name: "camera",
        autorun: "system:com.apple.camera",
        phase: "com.apple.camera",
        steps: "wait:10;tap:160,455,650;wait:18",
        evidence: Evidence::Camera,
    },
    Scenario {
        name: "photos",
        autorun: "photos",
        phase: "Photos",
        steps: "wait:8",
        evidence: Evidence::Startup,
    },
    Scenario {
        name: "safari",
        autorun: "safari",
        phase: "Safari",
        steps: "wait:8",
        evidence: Evidence::Startup,
    },
    Scenario {
        name: "home",
        autorun: "home",
        phase: "iOS 6",
        steps: concat!(
            "wait:4;capture:lock;swipe:50,430,245,430,350;wait:9;capture:home;",
            "tap:274,327,100;wait:15;capture:app;home;wait:10;capture:return"
        ),
        evidence: Evidence::Home,
    },
    Scenario {
        name: "shortcut-handoff",
        autorun: "home",
        phase: "iOS 6",
        steps: concat!(
            "wait:4;swipe:50,430,245,430,400;",
            "wait-colors:initial-home,20,85,120,e1eaf2,24,378,127,c8810e,35,435,104,f6e35e,35;",
            "tap:274,326,100;wait-colors:settings,20,278,86,ffffff,12,118,193,000000,28,425,370,f7f7f7,12;",
            "capture:settings;wait:1;shortcut:com.apple.mobileslideshow;wait:14;capture:photos;",
            "mark;home;wait-colors:home-from-photos,12,85,120,e1eaf2,24,378,127,c8810e,35,435,104,f6e35e,35;",
            "capture:return;tap:274,326,100;",
            "wait-colors:next-settings,20,278,86,ffffff,12,118,193,000000,28,425,370,f7f7f7,12;capture:next"
        ),
        evidence: Evidence::ShortcutHandoff,
    },
    Scenario {
        name: "settings-home",
        autorun: "home",
        phase: "iOS 6",
        steps: concat!(
            "wait-frame:25;wait:4;swipe:50,430,245,430,400;",
            "wait-colors:initial-home,20,85,120,e1eaf2,24,378,127,c8810e,35,435,104,f6e35e,35;",
            "mark;tap:274,326,100;wait-colors:settings,20,278,86,ffffff,12,118,193,000000,28,425,370,f7f7f7,12;",
            // Settings can restore General after a previous pass saved its navigation state.
            "tap:39,42,100;wait:1;capture:settings;tap:180,361,100;",
            "wait-colors:general,20,109,203,000000,35,59,374,000000,35,279,596,000000,35;",
            "capture:general;mark;home;wait-colors:home,12,85,120,e1eaf2,24,378,127,c8810e,35,435,104,f6e35e,35;",
            "capture:home;tap:274,326,100;wait-colors:reopen,20,278,86,ffffff,12,118,193,000000,28,425,370,f7f7f7,12;capture:next"
        ),
        evidence: Evidence::SettingsHandoff,
    },
    Scenario {
        name: "app-resume",
        autorun: "home",
        phase: "iOS 6",
        steps: concat!(
            "wait-frame:25;wait:4;swipe:50,430,245,430,400;",
            "wait-colors:initial-home,20,85,120,e1eaf2,24,378,127,c8810e,35,435,104,f6e35e,35;wait:2;",
            "tap:274,326,100;wait-colors:settings,20,278,86,ffffff,12,118,193,000000,28,425,370,f7f7f7,12;wait:3;",
            "swipe:160,399,160,222;wait:3;capture:before;",
            "home;wait-colors:home,12,85,120,e1eaf2,24,378,127,c8810e,35,435,104,f6e35e,35;wait:2;",
            "tap:274,326,100;wait:2;capture:resumed;away;wait:3;back;wait:2;",
            "swipe:160,222,160,399;wait:3;capture:after"
        ),
        evidence: Evidence::Resume,
    },
    Scenario {
        name: "game",
        autorun: "app",
        phase: "",
        steps: "wait:8;tap:160,240,350;wait:10",
        evidence: Evidence::Game { autoplay: false },
    },
    Scenario {
        name: "buzzbee",
        autorun: "buzzbee",
        phase: "BuzzBee",
        steps: "wait:24",
        evidence: Evidence::Game { autoplay: true },
    },
];

#[derive(Clone, Copy)]
enum Target {
    Device,
    Simulator,
}

struct Control {
    target: Target,
    identifier: String,
    bundle: String,
}

impl Control {
    fn launch(&self, environment: &Map<String, Value>, output: &Path) -> Result<()> {
        let mut command = Command::new("xcrun");
        match self.target {
            Target::Device => {
                command.args([
                    "devicectl",
                    "device",
                    "process",
                    "launch",
                    "--timeout",
                    IO_TIMEOUT,
                    "--device",
                    &self.identifier,
                    "--terminate-existing",
                    "--environment-variables",
                    &serde_json::to_string(environment)?,
                    &self.bundle,
                ]);
            }
            Target::Simulator => {
                command.args([
                    "simctl",
                    "launch",
                    "--terminate-running-process",
                    &self.identifier,
                    &self.bundle,
                ]);
                for (key, value) in environment {
                    command.env(format!("SIMCTL_CHILD_{key}"), value.as_str().unwrap());
                }
            }
        }
        let result = command.output()?;
        let mut log = result.stdout;
        log.extend(result.stderr);
        fs::write(output.join("launch.log"), log)?;
        require(
            result.status.success(),
            "could not launch the installed app (see launch.log)",
        )?;
        Ok(())
    }

    fn copy(&self, name: &str, path: &Path) -> Result<()> {
        let source = format!("{DIAGNOSTICS}/{name}");
        match self.target {
            Target::Device => {
                let result = Command::new("xcrun")
                    .args([
                        "devicectl",
                        "device",
                        "copy",
                        "from",
                        "--timeout",
                        IO_TIMEOUT,
                        "--device",
                        &self.identifier,
                        "--domain-type",
                        "appDataContainer",
                        "--domain-identifier",
                        &self.bundle,
                        "--source",
                        &source,
                        "--destination",
                    ])
                    .arg(path)
                    .output()?;
                if !result.status.success() {
                    return Err(io::Error::other(format!(
                        "could not copy {name}: {}",
                        String::from_utf8_lossy(&result.stderr).trim()
                    ))
                    .into());
                }
            }
            Target::Simulator => {
                let result = Command::new("xcrun")
                    .args([
                        "simctl",
                        "get_app_container",
                        &self.identifier,
                        &self.bundle,
                        "data",
                    ])
                    .output()?;
                require(
                    result.status.success(),
                    "could not find the simulator data container",
                )?;
                let container = String::from_utf8(result.stdout)?;
                fs::copy(Path::new(container.trim()).join(source), path)?;
            }
        }
        Ok(())
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("iOS checks: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<bool> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [operation, device, rest @ ..] = args.as_slice() else {
        return Err(usage().into());
    };
    let control = Control {
        target: if env::var_os("IOS_QA_SIMULATOR").is_some() {
            Target::Simulator
        } else {
            Target::Device
        },
        identifier: device.clone(),
        bundle: env::var("IOS_BUNDLE_ID").unwrap_or_else(|_| DEFAULT_BUNDLE.to_owned()),
    };
    match (operation.as_str(), rest) {
        ("check", [output, selected @ ..]) => check(&control, Path::new(output), selected),
        ("record", [seconds, output, assignments @ ..]) => {
            record(&control, Path::new(output), seconds.parse()?, assignments)?;
            Ok(true)
        }
        _ => Err(usage().into()),
    }
}

fn usage() -> io::Error {
    io::Error::other(concat!(
        "usage: device-check check DEVICE OUTPUT [SCENARIO ...] or ",
        "device-check record DEVICE SECONDS OUTPUT [NAME=VALUE ...]"
    ))
}

fn environment() -> Result<(String, Map<String, Value>)> {
    let token = format!(
        "{}-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
        std::process::id()
    );
    Ok((
        token.clone(),
        [
            ("PQ_CAPTURE".to_owned(), Value::from("1")),
            ("PQ_CAPTURE_TOKEN".to_owned(), Value::from(token)),
        ]
        .into_iter()
        .collect(),
    ))
}

fn check(control: &Control, output: &Path, selected: &[String]) -> Result<bool> {
    for name in selected {
        require(
            SCENARIOS.iter().any(|scenario| scenario.name == name),
            &format!("unknown scenario {name}"),
        )?;
    }
    let mut passed = true;
    for scenario in SCENARIOS
        .iter()
        .filter(|scenario| selected.is_empty() || selected.iter().any(|name| name == scenario.name))
    {
        let folder = output.join(scenario.name);
        println!("Running {}…", scenario.name);
        match run_scenario(control, &folder, scenario) {
            Ok(()) => println!("PASS: {}", scenario.name),
            Err(error) => {
                passed = false;
                eprintln!("FAIL: {}: {error} ({})", scenario.name, folder.display());
            }
        }
    }
    println!("Diagnostics: {}", output.display());
    Ok(passed)
}

fn run_scenario(control: &Control, output: &Path, scenario: &Scenario) -> Result<()> {
    let (token, mut environment) = environment()?;
    environment.insert("PQ_AUTORUN".into(), Value::from(scenario.autorun));
    environment.insert(
        "PQ_SCRIPT".into(),
        Value::from(format!("wait-frame:60;{}", scenario.steps)),
    );
    if let Evidence::Game { autoplay: true } = scenario.evidence {
        environment.insert("PQ_AUTOPLAY".into(), Value::from("buzzbee"));
    }
    if matches!(scenario.evidence, Evidence::Camera) {
        environment.insert("PQ_CAMERA".into(), Value::from("torch"));
    }
    fs::create_dir_all(output)?;
    control.launch(&environment, output)?;
    let timeout = Duration::from_secs(145);
    let status = wait_for_status(control, output, &token, timeout, |status| {
        status["script_done"] == true
            && (!matches!(scenario.evidence, Evidence::Camera)
                || status["new_jpegs"].as_u64().unwrap_or(0) != 0)
    })?;
    let phase = status["phase"].as_str().unwrap_or("");
    let expected = format!("running {}", scenario.phase);
    require(
        if scenario.phase.is_empty() {
            phase.starts_with("running ")
        } else {
            phase == expected
        },
        &format!("expected {expected}, got {phase}"),
    )?;
    require(status["rust"] == true, "the guest did not run on Rust")?;
    require(
        status["frames"].as_u64().unwrap_or(0) > 0 && status["frame_saved"] == true,
        "the guest did not present a frame",
    )?;
    copy_once(control, output, "frame.png")?;
    let log = copy_once(control, output, "guest.log")?;
    let log = String::from_utf8_lossy(&fs::read(log)?).into_owned();
    require(
        !log.contains("unimplemented BSD syscall") && !log.contains("guest fault at"),
        "guest runtime errors are recorded in guest.log",
    )?;
    verify_scenario(control, output, scenario.evidence, &status, &log)
}

fn record(control: &Control, output: &Path, seconds: u64, assignments: &[String]) -> Result<()> {
    let (token, mut environment) = environment()?;
    for assignment in assignments {
        let (name, value) = assignment.split_once('=').ok_or_else(usage)?;
        require(
            !name.is_empty() && !matches!(name, "PQ_CAPTURE" | "PQ_CAPTURE_TOKEN"),
            "invalid diagnostic environment variable",
        )?;
        environment.insert(name.to_owned(), Value::from(value));
    }
    fs::create_dir_all(output)?;
    control.launch(&environment, output)?;
    thread::sleep(Duration::from_secs(seconds));
    let status = wait_for_status(control, output, &token, Duration::from_secs(15), |_| true)?;
    println!("{status}");
    if status["frame_saved"] == true {
        copy_once(control, output, "frame.png")?;
    }
    if status["rust"] == true {
        copy_once(control, output, "guest.log")?;
    }
    Ok(())
}

fn wait_for_status(
    control: &Control,
    output: &Path,
    token: &str,
    timeout: Duration,
    ready: impl Fn(&Value) -> bool,
) -> Result<Value> {
    let deadline = Instant::now() + timeout;
    let staging = tempfile::tempdir_in(output)?;
    let mut last_error = "no status from this launch".to_owned();
    while Instant::now() < deadline {
        let file = staging.path().join("status.json");
        let probe = control.copy("status.json", &file).and_then(|()| {
            let status: Value = serde_json::from_reader(File::open(&file)?)?;
            Ok(status)
        });
        if let Ok(status) = probe {
            if status["token"] == token {
                fs::rename(&file, output.join("status.json"))?;
                let error = status["script_error"].as_str().unwrap_or("");
                if !error.is_empty() {
                    return Err(io::Error::other(error).into());
                }
                let phase = status["phase"].as_str().unwrap_or("");
                if phase.starts_with("failed ") {
                    return Err(io::Error::other(phase).into());
                }
                if ready(&status) {
                    return Ok(status);
                }
                last_error = format!("last status: {status}");
            }
        } else if let Err(error) = probe {
            last_error = error.to_string();
        }
        if file.is_file() {
            fs::remove_file(file)?;
        }
        thread::sleep(Duration::from_secs(2));
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, last_error).into())
}

fn copy_once(control: &Control, output: &Path, name: &str) -> Result<PathBuf> {
    let staging = tempfile::tempdir_in(output)?;
    let local = staging.path().join(name);
    let path = output.join(name);
    control.copy(name, &local)?;
    fs::rename(local, &path)?;
    Ok(path)
}

fn verify_scenario(
    control: &Control,
    output: &Path,
    evidence: Evidence,
    status: &Value,
    log: &str,
) -> Result<()> {
    let take =
        |label: &str| Frame::read(&copy_once(control, output, &format!("step-{label}.png"))?);
    match evidence {
        Evidence::Startup => {
            let frame = Frame::read(&output.join("frame.png"))?;
            require(frame.has_content(), "guest frame is blank")?;
        }
        Evidence::Touch => {
            require(
                take("before")?.difference(&take("after")?, 55..920) > 0.018,
                "the guest screen did not change after input",
            )?;
        }
        Evidence::Keyboard => {
            let before = take("before")?;
            let keyboard = take("after")?;
            require(
                before.difference(&keyboard, 510..950) > 0.15 && keyboard.has_keyboard(),
                "the original keyboard did not appear",
            )?;
        }
        Evidence::Calculator => {
            let before = take("before")?;
            let after = take("after")?;
            require(
                !before.calculator_has_fifteen() && after.calculator_has_fifteen(),
                "the original calculator did not display 15",
            )?;
        }
        Evidence::Notes => {
            let before = take("before")?;
            let keyboard = take("keyboard")?;
            let after = take("after")?;
            require(
                before.difference(&keyboard, 510..950) > 0.15 && keyboard.has_keyboard(),
                "the original Notes keyboard did not appear",
            )?;
            require(
                !after.has_keyboard() && after.note_ink() > 180 && keyboard.note_ink() < 150,
                "the note editor did not preserve the typed text after closing its keyboard",
            )?;
        }
        Evidence::Home => {
            let lock = take("lock")?;
            let home = take("home")?;
            let app = take("app")?;
            let returned = take("return")?;
            require(
                !lock.has_springboard() && home.has_springboard(),
                "unlock did not change the screen",
            )?;
            require(
                !app.has_springboard() && home.difference(&app, 60..920) > 0.15,
                "the app did not open from the Home screen",
            )?;
            require(
                returned.has_springboard() && home.difference(&returned, 60..920) < 0.12,
                "Home did not return to SpringBoard",
            )?;
        }
        Evidence::SettingsHandoff => {
            let settings = take("settings")?;
            let general = take("general")?;
            let home = take("home")?;
            let next = take("next")?;
            require(
                settings.difference(&general, 60..920) > 0.12,
                "the first tap did not open General",
            )?;
            require(home.has_springboard(), "Home did not restore SpringBoard")?;
            require(
                !next.has_springboard()
                    && (settings.difference(&next, 60..920) < 0.12
                        || general.difference(&next, 60..920) < 0.12),
                "the first tap after Home did not reopen Settings",
            )?;
        }
        Evidence::ShortcutHandoff => {
            let settings = take("settings")?;
            let photos = take("photos")?;
            let returned = take("return")?;
            let next = take("next")?;
            require(
                photos.has_content() && photos.difference(&settings, 60..920) > 0.1,
                "the Photos shortcut did not replace the workspace app",
            )?;
            require(returned.has_springboard(), "Home did not restore SpringBoard")?;
            require(
                !next.has_springboard() && settings.difference(&next, 60..920) < 0.12,
                "the first tap after Home did not reopen Settings",
            )?;
        }
        Evidence::Resume => {
            let before = take("before")?;
            let resumed = take("resumed")?;
            require(
                !resumed.has_springboard() && before.difference(&resumed, 130..950) < 0.02,
                "Settings did not come back at its scroll position",
            )?;
            require(
                resumed.difference(&take("after")?, 130..950) > 0.018,
                "the resumed app did not take touches",
            )?;
        }
        Evidence::Camera => {
            require(
                status["camera_frames"].as_u64().unwrap_or(0) > 0,
                "guest did not receive a host camera frame",
            )?;
            require(
                status["new_jpegs"].as_u64().unwrap_or(0) > 0,
                "guest shutter did not save a complete JPEG",
            )?;
        }
        Evidence::Game { autoplay } => {
            require(
                status["fps"].as_u64().unwrap_or(0) >= 30,
                "game did not reach 30 FPS",
            )?;
            if autoplay {
                require(
                    log.contains("BuzzBee: score 5"),
                    "BuzzBee did not fly through five pillars",
                )?;
            }
        }
    }
    Ok(())
}

fn require(condition: bool, reason: &str) -> io::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(io::Error::other(reason))
    }
}

struct Frame {
    pixels: Vec<u8>,
    channels: usize,
}

impl Frame {
    const WIDTH: usize = 640;
    const HEIGHT: usize = 960;

    fn read(path: &Path) -> Result<Self> {
        let mut decoder = Decoder::new(BufReader::new(File::open(path)?));
        decoder.set_transformations(Transformations::normalize_to_color8());
        let mut reader = decoder.read_info()?;
        let image = reader.info();
        require(
            (image.width as usize, image.height as usize) == (Self::WIDTH, Self::HEIGHT),
            "expected a 640 × 960 guest frame",
        )?;
        let mut pixels = vec![0; reader.output_buffer_size().ok_or_else(usage)?];
        let info = reader.next_frame(&mut pixels)?;
        let channels = match info.color_type {
            ColorType::Rgb => 3,
            ColorType::Rgba => 4,
            _ => return Err(io::Error::other("expected an RGB guest frame").into()),
        };
        pixels.truncate(info.buffer_size());
        Ok(Self { pixels, channels })
    }

    fn rgb(&self, x: usize, y: usize) -> &[u8] {
        let start = (y * Self::WIDTH + x) * self.channels;
        &self.pixels[start..start + 3]
    }

    fn difference(&self, next: &Self, rows: std::ops::Range<usize>) -> f64 {
        let mut changed = 0;
        let mut samples = 0;
        for y in rows.step_by(5) {
            for x in (10..Self::WIDTH - 10).step_by(5) {
                changed += usize::from(
                    self.rgb(x, y)
                        .iter()
                        .zip(next.rgb(x, y))
                        .any(|(&a, &b)| a.abs_diff(b) > 24),
                );
                samples += 1;
            }
        }
        changed as f64 / samples as f64
    }

    fn has_content(&self) -> bool {
        self.pixels
            .chunks_exact(self.channels)
            .step_by(100)
            .any(|p| p[..3].iter().any(|&channel| channel > 60))
    }

    fn has_keyboard(&self) -> bool {
        notes_screen::keyboard_visible(|x, y| self.rgb(x, y).try_into().unwrap())
    }

    fn note_ink(&self) -> usize {
        notes_screen::note_ink(|x, y| self.rgb(x, y).try_into().unwrap())
    }

    fn calculator_has_fifteen(&self) -> bool {
        let ink = |x, y| self.rgb(x, y).iter().all(|&channel| channel < 75);
        // The portrait display is right-aligned. Check both digits and the gap.
        ink(505, 140) && ink(570, 76) && ink(585, 169) && !ink(524, 133) && !ink(554, 155)
    }

    fn has_springboard(&self) -> bool {
        // Messages and Photos provide distinct icon colours on the stock first page.
        let count = |columns: std::ops::Range<usize>, matches: fn(&[u8]) -> bool| {
            columns
                .flat_map(|x| (85..162).step_by(4).map(move |y| (x, y)))
                .filter(|&(x, y)| matches(self.rgb(x, y)))
                .count()
        };
        count(48..123, |p| {
            p[1] > 145 && p[1] > p[0].saturating_add(20) && p[1] > p[2].saturating_add(25)
        }) > 350
            && count(348..440, |p| p[0] > 170 && p[1] > 135 && p[2] < 135) > 250
    }
}
