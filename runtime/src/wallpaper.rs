use crate::Firmware;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

pub(crate) const CHANGED: &[u8] = b"com.apple.springboard.wallpaperchanged";
const DIRECTORY: &str = "/var/mobile/Library/SpringBoard";
const FILES: [&str; 4] = [
    "LockBackground.cpbitmap",
    "HomeBackground.cpbitmap",
    "LockBackgroundThumbnail.jpg",
    "HomeBackgroundThumbnail.jpg",
];

type Snapshot = [Option<(SystemTime, u64)>; FILES.len()];

pub(crate) struct WallpaperUpdates {
    observed: Snapshot,
    delivered: Snapshot,
    changed_at: Instant,
    next_poll: Instant,
}

impl WallpaperUpdates {
    pub(crate) fn new(firmware: &Firmware) -> Self {
        let now = Instant::now();
        let snapshot = Self::snapshot(firmware);
        Self {
            observed: snapshot,
            delivered: snapshot,
            changed_at: now,
            next_poll: now,
        }
    }

    pub(crate) fn poll(&mut self, firmware: &Firmware, now: Instant) -> bool {
        if now < self.next_poll {
            return false;
        }
        self.next_poll = now + Duration::from_millis(100);
        let current = Self::snapshot(firmware);
        if current != self.observed {
            self.observed = current;
            self.changed_at = now;
        }
        // Settings may write the thumbnails and full-size images in several steps.
        if self.observed != self.delivered && now - self.changed_at >= Duration::from_millis(300) {
            self.delivered = self.observed;
            return true;
        }
        false
    }

    fn snapshot(firmware: &Firmware) -> Snapshot {
        FILES.map(|file| {
            let path = firmware.resolve(&Path::new(DIRECTORY).join(file)).ok()?;
            let metadata = path.metadata().ok()?;
            Some((metadata.modified().ok()?, metadata.len()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    #[test]
    fn springboard_receives_one_wallpaper_update_after_the_files_settle() -> io::Result<()> {
        let workspace = tempfile::tempdir()?;
        let root = workspace.path().join("firmware");
        let version = root.join("System/Library/CoreServices");
        fs::create_dir_all(&version)?;
        fs::write(
            version.join("SystemVersion.plist"),
            "<plist><dict><key>ProductVersion</key><string>6.0</string><key>ProductBuildVersion</key><string>10A403</string></dict></plist>",
        )?;
        let data = workspace.path().join("data");
        let wallpapers = data.join("mobile/Library/SpringBoard");
        fs::create_dir_all(&wallpapers)?;
        let mut firmware = Firmware::read(&root)?;
        firmware.mount_data(&data)?;
        let mut updates = WallpaperUpdates::new(&firmware);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert!(!updates.poll(&firmware, at(0)));
        fs::write(wallpapers.join("HomeBackground.cpbitmap"), b"image data")?;
        assert!(!updates.poll(&firmware, at(100)));
        fs::write(wallpapers.join("HomeBackgroundThumbnail.jpg"), b"thumbnail data")?;
        assert!(!updates.poll(&firmware, at(200)));
        assert!(!updates.poll(&firmware, at(400)));
        assert!(updates.poll(&firmware, at(500)));
        assert!(!updates.poll(&firmware, at(600)));
        Ok(())
    }
}
