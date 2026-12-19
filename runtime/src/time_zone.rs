//! Sets the guest's time zone to the host's.
//!
//! CoreFoundation takes the zone's name from the target of `/var/db/timezone/localtime`, and libc
//! opens the same path for the zone's rules. The firmware ships the link with Cupertino's zone.

use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Component, Path, PathBuf};

const ZONES: &str = "/usr/share/zoneinfo";
const LINK: &str = "db/timezone/localtime";

/// Zones that were renamed after the firmware's 2012 database.
const RENAMED: [(&str, &str); 4] = [
    ("America/Nuuk", "America/Godthab"),
    ("Asia/Yangon", "Asia/Rangoon"),
    ("Europe/Kyiv", "Europe/Kiev"),
    ("Pacific/Kanton", "Pacific/Enderbury"),
];

/// Points the link on the guest's data volume at the host's zone. Leaves it alone when the host's
/// zone is unknown or the firmware has no match.
pub(crate) fn follow_host(firmware: &Path, volume: &Path) -> io::Result<()> {
    let seconds = unsafe { libc::time(std::ptr::null_mut()) };
    let Some(offset) = host_offset(seconds) else { return Ok(()) };
    let Some(zone) = guest_zone(&firmware.join(&ZONES[1..]), host_name().as_deref(), seconds, offset) else {
        return Ok(());
    };
    let link = volume.join(LINK);
    let directory = link.parent().unwrap();
    fs::create_dir_all(directory)?;
    // The guest owns the volume, so one of these directories may have become a link to elsewhere.
    if directory.canonicalize()? != volume.canonicalize()?.join("db/timezone") {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "invalid guest time zone directory"));
    }
    let target = Path::new(ZONES).join(zone);
    if fs::read_link(&link).is_ok_and(|current| current == target) {
        return Ok(());
    }
    let staging = tempfile::Builder::new().prefix(".portquarry-zone-").tempdir_in(directory)?;
    let new = staging.path().join("localtime");
    symlink(target, &new)?;
    fs::rename(new, link)
}

/// The firmware path behind the guest's zone link, whose target is a guest path.
pub(crate) fn link_target(volume: &Path, relative: &Path) -> Option<PathBuf> {
    if relative != Path::new(LINK) {
        return None;
    }
    let target = fs::read_link(volume.join(LINK)).ok()?;
    is_zone_link(relative, &target).then_some(target)
}

/// The zoneinfo directory lies on the firmware volume and its link on the data volume.
pub(crate) fn is_zone_link(relative: &Path, target: &Path) -> bool {
    relative == Path::new(LINK)
        && target.strip_prefix(ZONES).is_ok_and(|zone| {
            !zone.as_os_str().is_empty()
                && zone.components().all(|part| matches!(part, Component::Normal(_)))
        })
}

/// The firmware's zone for the host's, if both have the same offset now. Rules have changed since
/// 2012, so otherwise a fixed offset keeps the clock right.
fn guest_zone(zones: &Path, host: Option<&str>, seconds: i64, offset: i32) -> Option<String> {
    let host = host.filter(|name| Path::new(name).components().all(|part| matches!(part, Component::Normal(_))));
    let renamed = host.and_then(|name| RENAMED.iter().find(|(new, _)| *new == name)).map(|(_, old)| *old);
    // The database counts hours west of Greenwich.
    let fixed = (offset % 3600 == 0).then(|| match -offset / 3600 {
        0 => "Etc/GMT".to_string(),
        hours => format!("Etc/GMT{hours:+}"),
    });
    host.into_iter()
        .chain(renamed)
        .map(str::to_string)
        .chain(fixed)
        .find(|name| fs::read(zones.join(name)).is_ok_and(|data| zone_offset(&data, seconds) == Some(offset)))
}

/// The offset from UTC that a compiled zone (its version 1 data) gives for a moment.
fn zone_offset(data: &[u8], seconds: i64) -> Option<i32> {
    let word = |at: usize| Some(i32::from_be_bytes(data.get(at..at + 4)?.try_into().unwrap()));
    if data.get(..4)? != b"TZif" {
        return None;
    }
    let transitions = usize::try_from(word(32)?).ok()?;
    let types = usize::try_from(word(36)?).ok()?;
    let kinds = 44 + transitions.checked_mul(4)?;
    let offsets = kinds.checked_add(transitions)?;
    let mut kind = None;
    for index in 0..transitions {
        if i64::from(word(44 + index * 4)?) > seconds {
            break;
        }
        kind = Some(usize::from(*data.get(kinds + index)?));
    }
    let kind = match kind {
        Some(kind) => kind,
        // Before the first transition: the first standard time.
        None => (0..types).find(|index| data.get(offsets + index * 6 + 4) == Some(&0)).unwrap_or(0),
    };
    (kind < types).then(|| word(offsets + kind * 6))?
}

fn host_offset(seconds: libc::time_t) -> Option<i32> {
    let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
    let result = unsafe { libc::localtime_r(&seconds, local.as_mut_ptr()) };
    (!result.is_null()).then(|| unsafe { local.assume_init() }.tm_gmtoff as i32)
}

#[cfg(target_vendor = "apple")]
fn host_name() -> Option<String> {
    use std::ffi::{c_char, c_void, CStr};
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFTimeZoneCopySystem() -> *const c_void;
        fn CFTimeZoneGetName(zone: *const c_void) -> *const c_void;
        fn CFStringGetCString(string: *const c_void, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
        fn CFRelease(object: *const c_void);
    }
    const UTF8: u32 = 0x0800_0100;
    let mut name = [0; 128];
    unsafe {
        let zone = CFTimeZoneCopySystem();
        if zone.is_null() {
            return None;
        }
        let copied = CFStringGetCString(CFTimeZoneGetName(zone), name.as_mut_ptr(), name.len() as isize, UTF8);
        CFRelease(zone);
        (copied != 0).then(|| CStr::from_ptr(name.as_ptr()).to_str().ok().map(str::to_string))?
    }
}

#[cfg(target_os = "android")]
fn host_name() -> Option<String> {
    let mut value = [0u8; libc::PROP_VALUE_MAX as usize];
    let length = unsafe {
        libc::__system_property_get(c"persist.sys.timezone".as_ptr(), value.as_mut_ptr().cast())
    };
    let name = value.get(..usize::try_from(length).ok()?)?;
    (!name.is_empty()).then(|| std::str::from_utf8(name).ok().map(str::to_string))?
}

#[cfg(not(any(target_vendor = "apple", target_os = "android")))]
fn host_name() -> Option<String> {
    let target = fs::canonicalize("/etc/localtime").ok()?;
    Some(target.strip_prefix(ZONES).ok()?.to_str()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_790_000_000;

    /// A zone with one change of offset at `NOW - 1000`.
    fn zone(before: i32, after: i32) -> Vec<u8> {
        let mut data = b"TZif".to_vec();
        data.resize(20, 0);
        for count in [0, 0, 0, 1, 2, 4] {
            data.extend(i32::to_be_bytes(count));
        }
        data.extend((NOW as i32 - 1000).to_be_bytes());
        data.push(1);
        for offset in [before, after] {
            data.extend(offset.to_be_bytes());
            data.extend([0, 0]);
        }
        data.extend(b"ABC\0");
        data
    }

    #[test]
    fn reads_the_offset_of_a_zone() {
        let data = zone(3600, 7200);
        assert_eq!(zone_offset(&data, NOW), Some(7200));
        assert_eq!(zone_offset(&data, NOW - 2000), Some(3600));
        assert_eq!(zone_offset(&data[..50], NOW), None);
        assert_eq!(zone_offset(b"text", NOW), None);
    }

    #[test]
    fn matches_renamed_and_changed_zones() {
        let zones = tempfile::tempdir().unwrap();
        for (name, offset) in [("Asia/Shanghai", 28800), ("Europe/Kiev", 7200), ("Europe/Istanbul", 7200), ("Etc/GMT-3", 10800), ("Etc/GMT+8", -28800)] {
            let path = zones.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, zone(0, offset)).unwrap();
        }
        let find = |host, offset| guest_zone(zones.path(), host, NOW, offset);
        assert_eq!(find(Some("Asia/Shanghai"), 28800).as_deref(), Some("Asia/Shanghai"));
        assert_eq!(find(Some("Europe/Kyiv"), 7200).as_deref(), Some("Europe/Kiev"));
        // Turkey has stayed on UTC+3 since 2016.
        assert_eq!(find(Some("Europe/Istanbul"), 10800).as_deref(), Some("Etc/GMT-3"));
        assert_eq!(find(None, -28800).as_deref(), Some("Etc/GMT+8"));
        assert_eq!(find(Some("../Asia/Shanghai"), 28800), None);
        assert_eq!(find(Some("Asia/Kathmandu"), 20700), None);
    }

    #[test]
    fn replaces_the_firmware_link_inside_the_volume_only() {
        let root = tempfile::tempdir().unwrap();
        let (firmware, volume) = (root.path().join("firmware"), root.path().join("data"));
        let seconds = unsafe { libc::time(std::ptr::null_mut()) };
        let offset = host_offset(seconds).unwrap();
        let Some(name) = host_name() else { return };
        let path = firmware.join(&ZONES[1..]).join(&name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, zone(offset, offset)).unwrap();
        fs::create_dir_all(volume.join("db/timezone")).unwrap();
        symlink("../../../../usr/share/zoneinfo/US/Pacific", volume.join(LINK)).unwrap();
        follow_host(&firmware, &volume).unwrap();
        assert_eq!(link_target(&volume, Path::new(LINK)), Some(Path::new(ZONES).join(&name)));
        assert_eq!(link_target(&volume, Path::new("db/other")), None);

        let outside = root.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::remove_dir_all(volume.join("db/timezone")).unwrap();
        symlink(&outside, volume.join("db/timezone")).unwrap();
        assert!(follow_host(&firmware, &volume).is_err());
        assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    }
}
