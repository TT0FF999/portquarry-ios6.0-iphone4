use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read};
use std::os::unix::fs::symlink;
use std::path::{Component, Path, PathBuf};
use tempfile::TempDir;
use zip::ZipArchive;

const MAX_ENTRIES: usize = 50_000;
const MAX_EXPANDED: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct Backup {
    archive: ZipArchive<BufReader<File>>,
    entries: Vec<(usize, PathBuf)>,
    expanded: u64,
}

impl Backup {
    // Keep the archive open only until registration. Home screen startup remounts
    // every IPA, but only a new container needs to decompress the backup.
    pub(crate) fn restore(mut self, home: &Path) -> io::Result<()> {
        for (index, relative) in self.entries {
            let mut entry = self.archive.by_index(index)?;
            extract(&mut entry, &home.join(relative), &mut self.expanded)?;
        }
        Ok(())
    }
}

#[cfg(any(test, target_os = "ios", target_os = "android"))]
pub(crate) fn details(package: &Path) -> io::Result<plist::Dictionary> {
    const MAX_PLIST: u64 = 4 * 1024 * 1024;
    let bytes = if package.is_dir() {
        let mut bytes = Vec::new();
        File::open(package.join("Info.plist"))?.take(MAX_PLIST + 1).read_to_end(&mut bytes)?;
        bytes
    } else {
        let mut archive = ZipArchive::new(BufReader::new(File::open(package)?))?;
        if archive.len() > MAX_ENTRIES {
            return Err(invalid("the IPA contains too many entries"));
        }
        let mut bundle = None;
        let mut info = None;
        for index in 0..archive.len() {
            let entry = archive.by_index_data(index)?;
            let path = checked_path(&entry)?;
            let Some((app, relative)) = payload_entry(&path) else { continue };
            if bundle.as_ref().is_some_and(|previous| previous != app) {
                return Err(invalid("the IPA contains more than one primary application"));
            }
            bundle.get_or_insert_with(|| app.to_owned());
            if relative == Path::new("Info.plist") && !entry.is_symlink() && !entry.is_dir() {
                if info.replace(index).is_some() {
                    return Err(invalid("the IPA contains more than one Info.plist"));
                }
            }
        }
        let mut bytes = Vec::new();
        archive.by_index(info.ok_or_else(|| invalid("the IPA has no Info.plist"))?)?
            .take(MAX_PLIST + 1).read_to_end(&mut bytes)?;
        bytes
    };
    if bytes.len() as u64 > MAX_PLIST {
        return Err(invalid("the Info.plist is too large"));
    }
    plist::Value::from_reader(io::Cursor::new(bytes)).map_err(io::Error::other)?
        .into_dictionary().ok_or_else(|| invalid("the Info.plist is not a dictionary"))
}

#[cfg(any(test, target_os = "ios", target_os = "android"))]
pub(crate) fn validate_ipa(package: &Path) -> io::Result<()> {
    let info = details(package)?;
    let executable = info.get("CFBundleExecutable").and_then(plist::Value::as_string)
        .ok_or_else(|| invalid("missing CFBundleExecutable"))?;
    let mut archive = ZipArchive::new(BufReader::new(File::open(package)?))?;
    for index in 0..archive.len() {
        let entry = archive.by_index_data(index)?;
        let path = checked_path(&entry)?;
        let Some((_, relative)) = payload_entry(&path) else { continue };
        if relative == Path::new(executable) && !entry.is_symlink() && !entry.is_dir() {
            if entry.size() > MAX_EXPANDED {
                return Err(invalid("the application executable is too large"));
            }
            let length = entry.size() as usize;
            return portquarry_runtime::macho::check_encryption(archive.by_index(index)?, length);
        }
    }
    Err(invalid("missing application executable"))
}

pub(crate) fn unpack(ipa: &Path, scratch: &Path) -> io::Result<(TempDir, PathBuf, Backup)> {
    unpack_file(File::open(ipa)?, scratch)
}

pub(crate) fn unpack_file(ipa: File, scratch: &Path) -> io::Result<(TempDir, PathBuf, Backup)> {
    let mut archive = ZipArchive::new(BufReader::new(ipa))?;
    if archive.len() > MAX_ENTRIES {
        return Err(invalid("the IPA contains too many entries"));
    }
    let directory = tempfile::Builder::new()
        .prefix("portquarry-app-")
        .tempdir_in(scratch)?;
    let mut bundle: Option<PathBuf> = None;
    let mut expanded = 0u64;
    let mut entries = Vec::new();
    let mut links = Vec::new();
    for index in 0..archive.len() {
        let entry = archive.by_index_data(index)?;
        let path = checked_path(&entry)?;
        if let Ok(relative) = path.strip_prefix("Container") {
            if !entry.is_symlink() && portquarry_runtime::is_application_backup_path(relative) {
                entries.push((index, relative.to_owned()));
            }
            continue;
        }
        let Some((app, _)) = payload_entry(&path) else { continue };
        let relative = path.strip_prefix("Payload").unwrap();
        if bundle.as_ref().is_some_and(|previous| previous != app) {
            return Err(invalid(
                "the IPA contains more than one primary application",
            ));
        }
        bundle.get_or_insert_with(|| app.to_owned());
        let mut entry = archive.by_index(index)?;
        let output = directory.path().join(relative);
        if entry.is_symlink() {
            // Older apps link CodeResources to _CodeSignature/CodeResources. Links are made
            // last, and only those that stay inside the bundle; the rest are left out.
            let mut target = String::new();
            entry.by_ref().take(1024).read_to_string(&mut target)?;
            let target = PathBuf::from(target);
            if stays_inside(relative, &target) {
                links.push((target, output));
            }
            continue;
        }
        extract(&mut entry, &output, &mut expanded)?;
    }
    let app = bundle.ok_or_else(|| invalid("the IPA has no application bundle"))?;
    for (target, link) in links {
        fs::create_dir_all(link.parent().unwrap())?;
        if link.symlink_metadata().is_err() {
            symlink(target, link)?;
        }
    }
    let app = directory.path().join(app);
    Ok((
        directory,
        app,
        Backup {
            archive,
            entries,
            expanded,
        },
    ))
}

fn checked_path(entry: &zip::read::ZipFileEntry<'_>) -> io::Result<PathBuf> {
    // enclosed_name normalizes ".." before we can check the top-level directory.
    if entry.name()?.split(['/', '\\']).any(|part| part == "..") {
        return Err(invalid("the IPA contains an unsafe path"));
    }
    entry.enclosed_name().ok_or_else(|| invalid("the IPA contains an unsafe path"))
}

fn payload_entry(path: &Path) -> Option<(&Path, &Path)> {
    let relative = path.strip_prefix("Payload").ok()?;
    let mut parts = relative.components();
    let Component::Normal(app) = parts.next()? else { return None };
    let app = Path::new(app);
    (app.extension().is_some_and(|extension| extension == "app")).then(|| (app, parts.as_path()))
}

fn extract(
    entry: &mut zip::read::ZipFile<'_, BufReader<File>>,
    output: &Path,
    expanded: &mut u64,
) -> io::Result<()> {
    if entry.is_dir() {
        fs::create_dir_all(output)?;
    } else {
        *expanded = expanded
            .checked_add(entry.size())
            .filter(|size| *size <= MAX_EXPANDED)
            .ok_or_else(|| invalid("the expanded IPA exceeds the 2 GiB limit"))?;
        fs::create_dir_all(output.parent().unwrap())?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output)?;
        let size = entry.size();
        if io::copy(&mut entry.by_ref().take(size + 1), &mut file)? != size {
            return Err(invalid("an IPA entry has an incorrect size"));
        }
    }
    Ok(())
}

/// Whether a relative link at `link` (APP.app/...) to `target` resolves within APP.app.
fn stays_inside(link: &Path, target: &Path) -> bool {
    // The depth below Payload; the bundle itself is at depth 1.
    let mut depth = link.components().count() - 1;
    for component in target.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => (),
            Component::ParentDir if depth > 1 => depth -= 1,
            _ => return false,
        }
    }
    depth > 1
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    #[test]
    fn import_checks_the_selected_executable_before_installing() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join(".partial");
        let binary = |cryptid: u32| {
            [0xfeedface, 12, 9, 2, 1, 20, 0, 0x21, 20, 0, 0, cryptid]
                .into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>()
        };
        let check = |bytes: &[u8]| -> io::Result<()> {
            let mut zip = ZipWriter::new(File::create(&source)?);
            zip.start_file("Payload/Game.app/Info.plist", SimpleFileOptions::default())?;
            zip.write_all(b"<plist><dict><key>CFBundleExecutable</key><string>Play</string></dict></plist>")?;
            zip.start_file("Payload/Game.app/Play", SimpleFileOptions::default())?;
            zip.write_all(bytes)?;
            zip.finish()?;
            validate_ipa(&source)
        };
        check(&binary(0))?;
        assert!(check(&binary(1)).unwrap_err().to_string().contains("IPA is encrypted"));
        assert!(!check(&binary(1)[..47]).unwrap_err().to_string().contains("encrypted"));
        let mut fat: Vec<_> = [0xcafebabe, 2, 12, 6, 48, 48, 0, 12, 9, 96, 48, 0]
            .into_iter().flat_map(u32::to_be_bytes).collect();
        fat.extend(binary(1));
        fat.extend(binary(0));
        check(&fat)?;
        fat[140] = 1;
        assert!(check(&fat).unwrap_err().to_string().contains("IPA is encrypted"));
        Ok(())
    }

    #[test]
    fn the_session_directory_contains_only_the_selected_app() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join("BuzzBee.ipa");
        let mut archive = ZipWriter::new(File::create(&source)?);
        archive.start_file("Payload/BuzzBee.app/BuzzBee", SimpleFileOptions::default())?;
        archive.write_all(b"game")?;
        archive.start_file("iTunesMetadata.plist", SimpleFileOptions::default())?;
        archive.write_all(b"store metadata")?;
        archive.finish()?;
        let (session, app, _) = unpack(&source, scratch.path())?;
        assert_eq!(fs::read(app.join("BuzzBee"))?, b"game");
        assert!(!session.path().join("iTunesMetadata.plist").exists());
        drop(session);
        assert!(!app.exists());
        Ok(())
    }

    #[test]
    fn links_inside_the_bundle_are_kept_and_others_left_out() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join("Old.ipa");
        let mut archive = ZipWriter::new(File::create(&source)?);
        let options = SimpleFileOptions::default();
        archive.add_symlink(
            "Payload/Old.app/CodeResources",
            "_CodeSignature/CodeResources",
            options,
        )?;
        archive.add_symlink("Payload/Old.app/Escape", "../../outside", options)?;
        archive.add_symlink("Payload/Old.app/Absolute", "/etc/passwd", options)?;
        archive.start_file("Payload/Old.app/_CodeSignature/CodeResources", options)?;
        archive.write_all(b"seal")?;
        archive.finish()?;
        let (_session, app, _) = unpack(&source, scratch.path())?;
        assert_eq!(fs::read(app.join("CodeResources"))?, b"seal");
        assert!(app.join("Escape").symlink_metadata().is_err());
        assert!(app.join("Absolute").symlink_metadata().is_err());
        Ok(())
    }

    #[test]
    fn the_app_archive_cannot_escape_its_bundle() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join("Bad.ipa");
        let mut archive = ZipWriter::new(File::create(&source)?);
        archive.start_file("Payload/Game.app/../outside", SimpleFileOptions::default())?;
        archive.write_all(b"outside")?;
        archive.finish()?;
        assert_eq!(
            unpack(&source, scratch.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read_dir(scratch.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn backup_restores_saves_and_offline_resources_without_links_or_tmp() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join("Offline.ipa");
        let mut archive = ZipWriter::new(File::create(&source)?);
        let options = SimpleFileOptions::default();
        for name in [
            "Container/Documents/save.dat",
            "Container/Library/Caches/bl/uc/zh-Hans.bllp",
            "Container/Library/Preferences/game.plist",
            "Container/Library/Preferences/.GlobalPreferences.plist",
            "Container/Library/Preferences/com.apple.PeoplePicker.plist",
            "Container/tmp/stale",
            "Container/other",
            "Payload/Game.app/Game",
        ] {
            archive.start_file(name, options)?;
            archive.write_all(name.as_bytes())?;
        }
        archive.add_symlink("Container/Documents/link", "../../outside", options)?;
        archive.finish()?;
        let (session, _, backup) = unpack(&source, scratch.path())?;
        assert_eq!(fs::read_dir(session.path())?.count(), 1);
        let home = tempfile::tempdir()?;
        backup.restore(home.path())?;
        for file in [
            "Documents/save.dat",
            "Library/Caches/bl/uc/zh-Hans.bllp",
            "Library/Preferences/game.plist",
        ] {
            assert_eq!(
                fs::read_to_string(home.path().join(file))?,
                format!("Container/{file}")
            );
        }
        for file in [
            "Documents/link",
            "Library/Preferences/.GlobalPreferences.plist",
            "Library/Preferences/com.apple.PeoplePicker.plist",
            "tmp",
            "other",
        ] {
            assert!(home.path().join(file).symlink_metadata().is_err());
        }
        Ok(())
    }

    #[test]
    fn container_entries_cannot_traverse_parents() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join("Bad.ipa");
        let mut archive = ZipWriter::new(File::create(&source)?);
        archive.start_file("Payload/Game.app/Game", SimpleFileOptions::default())?;
        archive.start_file(
            "Container/Documents/../../outside",
            SimpleFileOptions::default(),
        )?;
        archive.finish()?;
        assert_eq!(
            unpack(&source, scratch.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        Ok(())
    }
}
