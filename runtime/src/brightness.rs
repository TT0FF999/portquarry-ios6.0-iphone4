use std::cell::Cell;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const FILE: &str = ".portquarry-brightness";

pub(crate) struct Brightness {
    path: Option<PathBuf>,
    level: Cell<f32>,
}

impl Default for Brightness {
    fn default() -> Self {
        Self {
            path: None,
            level: Cell::new(1.0),
        }
    }
}

impl Brightness {
    pub(crate) fn mount(volume: &Path) -> io::Result<Self> {
        Ok(Self {
            path: Some(volume.join(FILE)),
            level: Cell::new(Self::saved_level(volume)?.unwrap_or(1.0)),
        })
    }

    pub(crate) fn saved_level(volume: &Path) -> io::Result<Option<f32>> {
        match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(volume.join(FILE))
        {
            Ok(file) if file.metadata()?.is_file() => {
                let mut bytes = Vec::new();
                file.take(64).read_to_end(&mut bytes)?;
                Ok(std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(|text| text.trim().parse().ok())
                    .filter(|level| (0.0..=1.0).contains(level)))
            }
            Ok(_) => Ok(None),
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(libc::ELOOP) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn level(&self) -> f32 {
        self.level.get()
    }

    pub(crate) fn set_level(&self, level: f32) -> io::Result<()> {
        if !(0.0..=1.0).contains(&level) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid display brightness",
            ));
        }
        if level == self.level.get() {
            return Ok(());
        }
        if let Some(path) = &self.path {
            let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            writeln!(staged, "{level}")?;
            staged.persist(path)?;
        }
        self.level.set(level);
        Ok(())
    }
}
