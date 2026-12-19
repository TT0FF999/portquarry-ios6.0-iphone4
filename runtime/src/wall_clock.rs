use std::cell::Cell;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const FILE: &str = ".portquarry-clock-offset";
const MICROS_PER_SECOND: i64 = 1_000_000;
pub(crate) const CHANGED: &[u8] = b"com.apple.system.clock_set";

/// The virtual device's calendar clock. All processes share it, including SpringBoard.
/// Monotonic time and host I/O continue to use the host's clocks directly.
#[derive(Default)]
pub(crate) struct WallClock {
    path: Option<PathBuf>,
    settings: Cell<Settings>,
    generation: Cell<u64>,
    timezone: Cell<[u8; 8]>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Settings {
    offset_micros: i64,
    automatic_time: bool,
    automatic_zone: bool,
}

/// Like a new phone: the time and zone are set automatically until the person changes them.
impl Default for Settings {
    fn default() -> Self {
        Self {
            offset_micros: 0,
            automatic_time: true,
            automatic_zone: true,
        }
    }
}

impl WallClock {
    pub(crate) fn mount(volume: &Path) -> io::Result<Self> {
        let path = volume.join(FILE);
        let settings = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
        {
            Ok(file) if file.metadata()?.is_file() => {
                let mut bytes = Vec::new();
                file.take(64).read_to_end(&mut bytes)?;
                let mut fields = std::str::from_utf8(&bytes)
                    .unwrap_or_default()
                    .split_whitespace();
                Settings {
                    offset_micros: fields
                        .next()
                        .and_then(|text| text.parse().ok())
                        .unwrap_or(0),
                    automatic_time: fields.next() == Some("true"),
                    automatic_zone: fields.next() == Some("true"),
                }
            }
            Ok(_) => Settings::default(),
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(libc::ELOOP) =>
            {
                Settings::default()
            }
            Err(error) => return Err(error),
        };
        Ok(Self {
            path: Some(path),
            settings: Cell::new(settings),
            ..Self::default()
        })
    }

    pub(crate) fn now(&self) -> Duration {
        Duration::from_micros(
            host_micros()
                .saturating_add(self.settings.get().offset_micros)
                .max(0) as u64,
        )
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.get()
    }

    // This is the legacy BSD timezone structure, separate from the user's zoneinfo selection.
    pub(crate) fn timezone(&self) -> [u8; 8] {
        self.timezone.get()
    }

    pub(crate) fn set_timezone(&self, timezone: [u8; 8]) {
        self.timezone.set(timezone);
    }

    pub(crate) fn set(&self, seconds: i32, micros: i32) -> Result<(), u32> {
        // Darwin normalizes out-of-range microseconds before checking for a pre-epoch time.
        let target = i64::from(seconds) * MICROS_PER_SECOND + i64::from(micros);
        if target < 0 {
            return Err(crate::bsd::EPERM);
        }
        self.save(Settings {
            offset_micros: target - host_micros(),
            ..self.settings.get()
        })
        .map_err(crate::bsd::errno)
    }

    pub(crate) fn automatic_time(&self) -> bool {
        self.settings.get().automatic_time
    }

    pub(crate) fn automatic_zone(&self) -> bool {
        self.settings.get().automatic_zone
    }

    pub(crate) fn set_automatic_time(&self, automatic_time: bool) -> io::Result<()> {
        let current = self.settings.get();
        let offset_micros = if automatic_time {
            0
        } else {
            current.offset_micros
        };
        self.save(Settings {
            automatic_time,
            offset_micros,
            ..current
        })
    }

    pub(crate) fn set_automatic_zone(&self, automatic_zone: bool) -> io::Result<()> {
        self.save(Settings {
            automatic_zone,
            ..self.settings.get()
        })
    }

    fn save(&self, settings: Settings) -> io::Result<()> {
        let previous = self.settings.get();
        if settings == previous {
            return Ok(());
        }
        if let Some(path) = &self.path {
            let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            writeln!(
                staged,
                "{} {} {}",
                settings.offset_micros, settings.automatic_time, settings.automatic_zone
            )?;
            staged.persist(path)?;
        }
        self.settings.set(settings);
        if settings.offset_micros != previous.offset_micros {
            self.generation.set(self.generation.get().wrapping_add(1));
        }
        Ok(())
    }
}

fn host_micros() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clock_is_isolated_and_persists_on_its_volume() {
        let volume = tempfile::tempdir().unwrap();
        let clock = WallClock::mount(volume.path()).unwrap();
        let target = Duration::new(1_370_000_000, 321_000_000);
        clock.set(1_370_000_001, -679_000).unwrap();
        assert_eq!(clock.generation(), 1);
        for now in [clock.now(), WallClock::mount(volume.path()).unwrap().now()] {
            assert!((target..target + Duration::from_secs(5)).contains(&now));
        }
        assert!(WallClock::default().now() > target + Duration::from_secs(5));
        assert_eq!(clock.set(0, -1), Err(crate::bsd::EPERM));
        assert_eq!(clock.generation(), 1);
    }

    #[test]
    fn a_new_device_sets_its_time_automatically() {
        let volume = tempfile::tempdir().unwrap();
        let clock = WallClock::mount(volume.path()).unwrap();
        assert!(clock.automatic_time() && clock.automatic_zone());
    }

    #[test]
    fn automatic_time_clears_the_manual_offset() {
        let volume = tempfile::tempdir().unwrap();
        let clock = WallClock::mount(volume.path()).unwrap();
        clock.set(1_370_000_000, 0).unwrap();
        clock.set_automatic_time(true).unwrap();
        clock.set_automatic_zone(true).unwrap();
        assert_eq!(clock.generation(), 2);
        let saved = WallClock::mount(volume.path()).unwrap();
        assert!(saved.automatic_time() && saved.automatic_zone());
        assert_eq!(saved.settings.get().offset_micros, 0);
    }
}
