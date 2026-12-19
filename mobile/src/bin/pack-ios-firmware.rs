use portquarry_runtime::Firmware;
use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use tar::{Builder, EntryType, Header};
use tempfile::NamedTempFile;

const EXCLUDED: &[&str] = &[".Trashes", ".fseventsd", ".Spotlight-V100"];

fn main() -> ExitCode {
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    let [root, archive] = arguments.as_slice() else {
        eprintln!("usage: pack-ios-firmware MOUNTED_FIRMWARE OUTPUT.tar");
        return ExitCode::FAILURE;
    };
    match pack(Path::new(root), Path::new(archive)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pack-ios-firmware: {error}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Default)]
struct Summary {
    entries: usize,
    bytes: u64,
    unreadable: Vec<PathBuf>,
    collisions: Vec<(PathBuf, PathBuf)>,
}

fn pack(root: &Path, output: &Path) -> io::Result<()> {
    let root = root.canonicalize()?;
    Firmware::read(&root)?;
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if parent.canonicalize()?.starts_with(&root) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "keep the archive outside the source firmware",
        ));
    }
    let mut temporary = NamedTempFile::new_in(parent)?;
    let summary = {
        let mut archive = Builder::new(BufWriter::new(temporary.as_file_mut()));
        let summary = append_tree(&root, &mut archive)?;
        archive
            .into_inner()?
            .into_inner()
            .map_err(|error| error.into_error())?;
        summary
    };
    temporary.as_file().sync_all()?;
    temporary.persist(output)?;
    println!(
        "{} entries, {:.0} MB → {}",
        summary.entries,
        summary.bytes as f64 / 1e6,
        output.display()
    );
    if let Some(path) = summary.unreadable.first() {
        eprintln!(
            "Stored {} unreadable entries empty, including {}",
            summary.unreadable.len(),
            path.display()
        );
    }
    if let Some((first, second)) = summary.collisions.first() {
        eprintln!(
            "{} paths differ only in case and require a case-sensitive volume, including {} and {}",
            summary.collisions.len(),
            first.display(),
            second.display()
        );
    }
    Ok(())
}

fn append_tree(root: &Path, archive: &mut Builder<impl io::Write>) -> io::Result<Summary> {
    let mut pending = children(root, Path::new(""))?;
    pending.retain(|name| !EXCLUDED.iter().any(|excluded| name == Path::new(excluded)));
    let mut summary = Summary::default();
    let mut names = HashMap::new();
    let mut inodes = HashMap::new();

    while let Some(relative) = pending.pop() {
        let source = root.join(&relative);
        let metadata = source.symlink_metadata()?;
        if !(metadata.is_dir() || metadata.is_file() || metadata.is_symlink()) {
            continue;
        }
        if let Some(other) =
            names.insert(relative.to_string_lossy().to_lowercase(), relative.clone())
        {
            summary.collisions.push((other, relative.clone()));
        }
        let mut header = Header::new_gnu();
        header.set_metadata(&metadata);
        header.set_uid(0);
        header.set_gid(0);
        summary.entries += 1;

        if metadata.is_dir() {
            archive.append_data(&mut header, &relative, io::empty())?;
            match children(root, &relative) {
                Ok(children) => pending.extend(children),
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    summary.unreadable.push(relative)
                }
                Err(error) => return Err(error),
            }
        } else if metadata.is_symlink() {
            archive.append_link(&mut header, &relative, fs::read_link(source)?)?;
        } else {
            let key = (metadata.dev(), metadata.ino());
            if let Some(first) = inodes.get(&key) {
                header.set_entry_type(EntryType::Link);
                header.set_size(0);
                archive.append_link(&mut header, &relative, first)?;
                continue;
            }
            match File::open(source) {
                Ok(file) => {
                    let mut input = file.take(metadata.len());
                    archive.append_data(&mut header, &relative, &mut input)?;
                    if input.limit() != 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "firmware file shrank during packing",
                        ));
                    }
                    summary.bytes += metadata.len();
                }
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    header.set_size(0);
                    archive.append_data(&mut header, &relative, io::empty())?;
                    summary.unreadable.push(relative.clone());
                }
                Err(error) => return Err(error),
            }
            if metadata.nlink() > 1 {
                inodes.insert(key, relative);
            }
        }
    }
    Ok(summary)
}

fn children(root: &Path, directory: &Path) -> io::Result<Vec<PathBuf>> {
    let mut entries = fs::read_dir(root.join(directory))?
        .map(|entry| entry.map(|entry| directory.join(entry.file_name())))
        .collect::<io::Result<Vec<_>>>()?;
    entries.sort_unstable_by(|left, right| right.cmp(left));
    Ok(entries)
}
