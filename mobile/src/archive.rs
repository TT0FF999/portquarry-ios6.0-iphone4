use portquarry_runtime::Firmware;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, FileTimes, OpenOptions, Permissions};
use std::io::{self, BufReader, Cursor, Read};
use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

const MAX_EXPANDED: u64 = 4 * 1024 * 1024 * 1024;
const MAX_ENTRIES: usize = 150_000;

/// Imports an archive into a new firmware generation. The caller may select the resulting directory
/// only after this succeeds, so interrupted imports never disturb a previously installed firmware.
pub fn install_firmware(source: impl Read, destination: &Path) -> io::Result<()> {
    if destination.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "firmware generation already exists",
        ));
    }
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = tempfile::Builder::new()
        .prefix(".firmware-")
        .tempdir_in(parent)?;
    let mut source = BufReader::with_capacity(128 * 1024, source);
    let mut prefix = [0; 6];
    source.read_exact(&mut prefix)?;
    let source = Cursor::new(prefix).chain(source);
    if prefix.starts_with(b"\x28\xb5\x2f\xfd") {
        let decoder = ruzstd::decoding::StreamingDecoder::new(source).map_err(io::Error::other)?;
        extract(decoder, staging.path())?;
    } else if prefix.starts_with(b"\x1f\x8b") {
        extract(flate2::read::MultiGzDecoder::new(source), staging.path())?;
    } else if prefix.starts_with(b"\xfd7zXZ\x00") {
        let decoder = lzma_rust2::XzReader::new(source, true);
        extract(decoder, staging.path())?;
    } else {
        extract(source, staging.path())?;
    }
    validate_firmware(staging.path())?;
    fs::rename(staging.path(), destination)
}

pub(crate) fn validate_firmware(root: &Path) -> io::Result<()> {
    let firmware = Firmware::read(root)?;
    firmware.executable(Path::new("/Applications/Preferences.app/Preferences"))?;
    firmware.validate_ios6_window_server_cache()
}

fn extract(source: impl Read, root: &Path) -> io::Result<()> {
    let mut archive = tar::Archive::new(source);
    let mut directories = HashSet::new();
    let mut directory_attributes = Vec::new();
    let mut files = HashSet::new();
    let mut hard_links: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
    let mut soft_links = Vec::new();
    let mut expanded = 0u64;
    for (index, entry) in archive.entries()?.enumerate() {
        if index == MAX_ENTRIES {
            return Err(invalid("firmware archive has too many entries"));
        }
        let mut entry = entry?;
        let name = archive_path(&entry.path()?)?;
        let kind = entry.header().entry_type();
        if name.as_os_str().is_empty() && kind.is_dir() {
            continue;
        }
        if name.as_os_str().is_empty() {
            return Err(invalid("firmware archive entry has no name"));
        }
        if kind.is_dir() {
            if files.contains(&name) {
                return Err(invalid("duplicate firmware archive path"));
            }
            if directories.insert(name.clone()) {
                fs::create_dir_all(root.join(&name))?;
                directory_attributes.push((name, entry.header().mode()?, entry.header().mtime()?));
            }
            continue;
        }
        if !(kind.is_file() || kind.is_symlink() || kind.is_hard_link()) {
            continue; // Devices, FIFOs and sockets belong to the virtual kernel.
        }
        if !files.insert(name.clone()) || directories.contains(&name) {
            return Err(invalid("duplicate firmware archive path"));
        }
        fs::create_dir_all(root.join(name.parent().unwrap_or(Path::new(""))))?;
        if kind.is_file() {
            expanded = expanded
                .checked_add(entry.size())
                .filter(|size| *size <= MAX_EXPANDED)
                .ok_or_else(|| invalid("expanded firmware exceeds the supported size"))?;
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(root.join(&name))?;
            if io::copy(&mut entry, &mut output)? != entry.size() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated firmware archive entry",
                ));
            }
            apply_attributes(
                &output,
                entry.header().mode()? | 0o600,
                entry.header().mtime()?,
            )?;
        } else {
            let target = entry
                .link_name()?
                .ok_or_else(|| invalid("firmware link has no target"))?;
            if kind.is_symlink() {
                let link = link_inside_root(&name, &target)?;
                soft_links.push((name, link));
            } else {
                hard_links
                    .entry(archive_path(&target)?)
                    .or_default()
                    .push(name);
            }
        }
    }
    // No symbolic link is placed on disk until after all writes and hard links have completed.
    // This keeps extraction inside the private staging directory even for malformed archives.
    let mut resolved: Vec<_> = hard_links
        .keys()
        .filter(|path| root.join(path).is_file())
        .cloned()
        .collect();
    while let Some(target) = resolved.pop() {
        if let Some(names) = hard_links.remove(&target) {
            for name in names {
                fs::hard_link(root.join(&target), root.join(&name))?;
                resolved.push(name);
            }
        }
    }
    if !hard_links.is_empty() {
        return Err(invalid(
            "firmware hard link points to a missing file or a link cycle",
        ));
    }
    for (name, target) in soft_links {
        symlink(target, root.join(name))?;
    }
    // Restore directory metadata last because installing a child changes the directory's mtime.
    for (name, mode, modified) in directory_attributes {
        apply_attributes(&File::open(root.join(name))?, mode | 0o700, modified)?;
    }
    Ok(())
}

fn apply_attributes(file: &File, mode: u32, modified: u64) -> io::Result<()> {
    let time = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(modified))
        .ok_or_else(|| invalid("firmware archive timestamp is out of range"))?;
    file.set_permissions(Permissions::from_mode(mode & 0o777))?;
    file.set_times(FileTimes::new().set_modified(time))
}

fn archive_path(path: &Path) -> io::Result<PathBuf> {
    let mut relative = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => relative.push(name),
            Component::CurDir => (),
            _ => return Err(invalid("firmware archive contains a path outside its root")),
        }
    }
    Ok(relative)
}

pub(crate) fn link_inside_root(link: &Path, target: &Path) -> io::Result<PathBuf> {
    if target.as_os_str().is_empty() {
        return Err(invalid("firmware link has an empty target"));
    }
    let parent = link.parent().unwrap_or(Path::new(""));
    let mut resolved = if target.is_absolute() {
        PathBuf::new()
    } else {
        parent.to_path_buf()
    };
    for component in target.components() {
        match component {
            Component::Normal(name) => resolved.push(name),
            Component::ParentDir if !resolved.pop() => {
                return Err(invalid("firmware link escapes its root"))
            }
            Component::RootDir | Component::CurDir | Component::ParentDir => (),
            _ => return Err(invalid("invalid firmware link target")),
        }
    }
    let mut relative = PathBuf::new();
    let shared = parent
        .components()
        .zip(resolved.components())
        .take_while(|(left, right)| left == right)
        .count();
    for _ in parent.components().skip(shared) {
        relative.push("..");
    }
    for component in resolved.components().skip(shared) {
        relative.push(component.as_os_str());
    }
    if relative.as_os_str().is_empty() {
        relative.push(".");
    }
    Ok(relative)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tar::{Builder, EntryType, Header};

    #[test]
    fn extracts_forward_hard_links_and_keeps_absolute_links_in_the_firmware() {
        let mut archive = Builder::new(Vec::new());
        let mut link = Header::new_gnu();
        link.set_entry_type(EntryType::Link);
        link.set_size(0);
        archive.append_link(&mut link, "copy", "first").unwrap();
        archive
            .append_link(&mut link, "first", "private/data")
            .unwrap();
        link.set_entry_type(EntryType::Symlink);
        archive.append_link(&mut link, "var", "/private").unwrap();
        let data = b"firmware";
        let mut file = Header::new_gnu();
        file.set_mode(0o644);
        file.set_mtime(1_346_400_000);
        file.set_size(data.len() as u64);
        archive
            .append_data(&mut file, "private/data", &data[..])
            .unwrap();

        let root = tempfile::tempdir().unwrap();
        let tar = archive.into_inner().unwrap();
        extract(tar.as_slice(), root.path()).unwrap();
        assert_eq!(fs::read(root.path().join("copy")).unwrap(), data);
        let info = fs::metadata(root.path().join("copy")).unwrap();
        assert_eq!(info.permissions().mode() & 0o777, 0o644);
        assert_eq!(
            info.modified().unwrap(),
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_346_400_000)
        );
        assert_eq!(fs::read(root.path().join("var/data")).unwrap(), data);
        assert_eq!(
            fs::read_link(root.path().join("var")).unwrap(),
            Path::new("private")
        );
    }

    #[test]
    fn rejects_escaping_links_without_selecting_a_firmware_generation() {
        let parent = tempfile::tempdir().unwrap();
        let mut archive = Builder::new(Vec::new());
        let mut link = Header::new_gnu();
        link.set_entry_type(EntryType::Symlink);
        link.set_size(0);
        archive
            .append_link(&mut link, "private/var", "../../outside")
            .unwrap();
        let tar = archive.into_inner().unwrap();
        let destination = parent.path().join("firmware");
        let error = install_firmware(tar.as_slice(), &destination).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }
}
