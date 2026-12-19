mod disk;
mod hfs;

use aes::cipher::{block_padding::NoPadding, BlockDecryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use sha1::{Digest, Sha1};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, Write};
use std::path::Path;

const IPSW_SIZE: u64 = 930_637_985;
const WRONG_SIZE: DamagedDownload =
    DamagedDownload("expected the 930637985-byte iPhone3,1 (10A403) restore IPSW");
const IPSW_SHA1: [u8; 20] = [
    0x45, 0x53, 0x07, 0x7c, 0x61, 0xfd, 0x9c, 0x48, 0x7c, 0x90, 0x6e, 0xe4, 0x19, 0xd2, 0x15, 0x9f,
    0x80, 0x7a, 0x00, 0xfb,
];

#[derive(Clone, Copy)]
#[repr(u32)]
pub enum InstallStage {
    Verify,
    Decrypt,
    Unpack,
}

#[derive(Debug)]
pub(crate) struct DamagedDownload(&'static str);

impl fmt::Display for DamagedDownload {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str(self.0)
    }
}

impl std::error::Error for DamagedDownload {}

pub fn install_ipsw(
    source: &Path,
    root_key: &str,
    destination: &Path,
    scratch: &Path,
    full: bool,
    progress: impl FnMut(InstallStage, u64, u64),
) -> io::Result<()> {
    install_file(
        File::open(source)?,
        root_key,
        destination,
        scratch,
        full,
        progress,
    )
}

pub(crate) fn install_file(
    mut source: File,
    root_key: &str,
    destination: &Path,
    scratch: &Path,
    full: bool,
    mut progress: impl FnMut(InstallStage, u64, u64),
) -> io::Result<()> {
    let key = parse_key(root_key)?;
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if destination.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "firmware destination already exists",
        ));
    }
    if source.rewind().is_err() {
        // Document providers may supply a pipe instead of a seekable local file.
        let mut copy = tempfile::tempfile_in(scratch)?;
        let length = io::copy(&mut source.take(IPSW_SIZE + 1), &mut copy)?;
        if length != IPSW_SIZE {
            return Err(invalid(WRONG_SIZE));
        }
        copy.rewind()?;
        source = copy;
    }
    let mut source = BufReader::new(source);
    verify(&mut source, |done, total| {
        progress(InstallStage::Verify, done, total)
    })?;
    let staging = tempfile::Builder::new()
        .prefix(".portquarry-ipsw-")
        .tempdir_in(parent)?;
    let mut image = tempfile::tempfile_in(scratch)?;
    decrypt_zip(source.into_inner(), &key, &mut image, |done, total| {
        progress(InstallStage::Decrypt, done, total)
    })?;
    let mut volume = hfs::Volume::read(disk::Image::read(image)?)?;
    volume.extract(staging.path(), full, |done, total| {
        progress(InstallStage::Unpack, done, total)
    })?;
    crate::archive::validate_firmware(staging.path())?;
    fs::rename(staging.path(), destination)
}

fn verify(source: &mut BufReader<File>, mut progress: impl FnMut(u64, u64)) -> io::Result<()> {
    if source.get_ref().metadata()?.len() != IPSW_SIZE {
        return Err(invalid(WRONG_SIZE));
    }
    let mut digest = Sha1::new();
    let mut buffer = vec![0; 1024 * 1024];
    let mut done = 0;
    loop {
        let count = source.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
        done += count as u64;
        progress(done, IPSW_SIZE);
    }
    if digest.finalize()[..] != IPSW_SHA1 {
        return Err(invalid(DamagedDownload(
            "the IPSW does not match the published iPhone3,1 (10A403) checksum",
        )));
    }
    Ok(())
}

fn parse_key(text: &str) -> io::Result<[u8; 36]> {
    let mut key = [0; 36];
    let text = text.trim().as_bytes();
    if text.len() != key.len() * 2 {
        return Err(invalid(
            "the root file system key must contain 72 hexadecimal characters",
        ));
    }
    for (pair, byte) in text.chunks_exact(2).zip(&mut key) {
        let digit = |index: usize| {
            char::from(pair[index])
                .to_digit(16)
                .ok_or_else(|| invalid("invalid hexadecimal root file system key"))
        };
        *byte = ((digit(0)? << 4) | digit(1)?) as u8;
    }
    Ok(key)
}

fn decrypt_zip(
    source: File,
    key: &[u8; 36],
    mut image: impl Write,
    mut progress: impl FnMut(u64, u64),
) -> io::Result<()> {
    let mut archive = zip::ZipArchive::new(source).map_err(io::Error::other)?;
    let mut largest = (0, 0);
    for index in 0..archive.len() {
        let member = archive.by_index_raw(index).map_err(io::Error::other)?;
        if member.name().map_err(io::Error::other)?.ends_with(".dmg") && member.size() > largest.1 {
            largest = (index, member.size());
        }
    }
    if largest.1 == 0 {
        return Err(invalid("the restore IPSW has no disk image"));
    }
    let mut source = archive.by_index(largest.0).map_err(io::Error::other)?;
    let mut header = [0; 72];
    source.read_exact(&mut header)?;
    if &header[..8] != b"encrcdsa" || be32(&header, 8)? != 2 {
        return Err(invalid("expected an encrcdsa version 2 root image"));
    }
    let block = be32(&header, 52)? as u64;
    let size = be64(&header, 56)?;
    let start = be64(&header, 64)?;
    if !(512..=65536).contains(&block)
        || block % 16 != 0
        || size < 512
        || start < 72
        || start > largest.1
        || size > largest.1 - start
    {
        return Err(invalid("invalid encrypted root image block metadata"));
    }
    let skipped = io::copy(&mut (&mut source).take(start - 72), &mut io::sink())?;
    if skipped != start - 72 {
        return Err(invalid("truncated encrypted image header"));
    }
    let blocks = size.div_ceil(block);
    if blocks > u64::from(u32::MAX) || blocks * block > largest.1 - start {
        return Err(invalid("truncated encrypted root image"));
    }

    let mac = <Hmac<Sha1> as Mac>::new_from_slice(&key[16..]).map_err(io::Error::other)?;
    let mut buffer = vec![0; (1024 * 1024 / block * block) as usize];
    let mut tail = [0; 512];
    let mut written = 0;
    while written < size {
        let count = (size - written)
            .div_ceil(block)
            .min(buffer.len() as u64 / block)
            * block;
        let chunk = &mut buffer[..count as usize];
        source.read_exact(chunk)?;
        let first = written / block;
        for (index, bytes) in chunk.chunks_exact_mut(block as usize).enumerate() {
            let mut mac = mac.clone();
            let number = first as u32 + index as u32;
            mac.update(&number.to_be_bytes());
            let iv = mac.finalize().into_bytes();
            cbc::Decryptor::<aes::Aes128>::new_from_slices(&key[..16], &iv[..16])
                .map_err(io::Error::other)?
                .decrypt_padded_mut::<NoPadding>(bytes)
                .map_err(|_| invalid("invalid AES block length"))?;
        }
        let plain = &chunk[..count.min(size - written) as usize];
        if size - written <= count {
            let tail_bytes = plain.len().min(tail.len());
            let keep = tail.len() - tail_bytes;
            tail.copy_within(tail_bytes.., 0);
            tail[keep..].copy_from_slice(&plain[plain.len() - tail_bytes..]);
        } else {
            tail.copy_from_slice(&plain[plain.len() - 512..]);
        }
        image.write_all(plain)?;
        written += plain.len() as u64;
        progress(written, size);
    }
    if &tail[..4] != b"koly" {
        return Err(invalid("the root file system key does not match the IPSW"));
    }
    Ok(())
}

fn invalid(message: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn field(data: &[u8], offset: usize, length: usize) -> io::Result<&[u8]> {
    offset
        .checked_add(length)
        .and_then(|end| data.get(offset..end))
        .ok_or_else(|| invalid("truncated disk image structure"))
}

fn be16(data: &[u8], offset: usize) -> io::Result<u16> {
    Ok(u16::from_be_bytes(
        field(data, offset, 2)?.try_into().unwrap(),
    ))
}

fn be32(data: &[u8], offset: usize) -> io::Result<u32> {
    Ok(u32::from_be_bytes(
        field(data, offset, 4)?.try_into().unwrap(),
    ))
}

fn be64(data: &[u8], offset: usize) -> io::Result<u64> {
    Ok(u64::from_be_bytes(
        field(data, offset, 8)?.try_into().unwrap(),
    ))
}

fn le32(data: &[u8], offset: usize) -> io::Result<u32> {
    Ok(u32::from_le_bytes(
        field(data, offset, 4)?.try_into().unwrap(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_a_damaged_restore_without_creating_a_generation() {
        let directory = tempfile::tempdir().unwrap();
        let ipsw = directory.path().join("bad.ipsw");
        let previous = directory.path().join("current");
        let destination = directory.path().join("new");
        fs::write(&ipsw, b"truncated download").unwrap();
        fs::create_dir(&previous).unwrap();
        let error = install_ipsw(
            &ipsw,
            &"4a".repeat(36),
            &destination,
            directory.path(),
            false,
            |_, _, _| panic!("invalid download advanced to installation"),
        )
        .unwrap_err();
        assert!(error.get_ref().unwrap().is::<DamagedDownload>());
        assert!(!destination.exists());
        assert!(previous.is_dir());
    }
}
