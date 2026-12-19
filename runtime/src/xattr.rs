use crate::bsd::{errno, EFAULT, EINVAL, EIO, ENOTSUP, MAX_IO};
use pqcpu::mem::Memory;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;

const E2BIG: u32 = 7;
const EEXIST: u32 = 17;
const ERANGE: u32 = 34;
const ENAMETOOLONG: u32 = 63;
const ENOATTR: u32 = 93;
const CREATE: u32 = 2;
const REPLACE: u32 = 4;
const CREATE_AND_REPLACE: u32 = CREATE | REPLACE;
const MAX_NAME_LENGTH: usize = 127;
const PROTECTION_CLASS: &std::ffi::CStr = c"user.dev.portquarry.protection-class";
const DEFAULT_PROTECTION_CLASS: u32 = 4;

type Identity = (u64, u64);
type Values = BTreeMap<Vec<u8>, Vec<u8>>;

/// Guest attributes belong to an inode for the lifetime of its guest session. The disk image
/// already stores decompressed contents, so importing host attribute namespaces is unnecessary.
#[derive(Default)]
pub(crate) struct Attributes(HashMap<Identity, Values>);

impl Attributes {
    pub(crate) fn access(
        &mut self,
        memory: &mut Memory,
        file: Identity,
        syscall: u32,
        args: [u32; 6],
    ) -> Result<u32, u32> {
        if matches!(syscall, 240 | 241) {
            let mut names = Vec::new();
            for key in self.0.get(&file).into_iter().flat_map(BTreeMap::keys) {
                names.extend_from_slice(key);
                names.push(0);
            }
            return copy_out(memory, args[1], args[2], &names);
        }
        let name = attribute_name(memory, args[1])?;
        if matches!(syscall, 238 | 239) {
            let values = self.0.get_mut(&file).ok_or(ENOATTR)?;
            values.remove(&name).ok_or(ENOATTR)?;
            if values.is_empty() {
                self.0.remove(&file);
            }
            return Ok(0);
        }
        let [_, _, pointer, size, position, options] = args;
        if position != 0 {
            return Err(ENOTSUP);
        }
        let previous = self.0.get(&file).and_then(|values| values.get(&name));
        if matches!(syscall, 234 | 235) {
            return copy_out(memory, pointer, size, previous.ok_or(ENOATTR)?);
        }

        match options & CREATE_AND_REPLACE {
            CREATE if previous.is_some() => return Err(EEXIST),
            REPLACE if previous.is_none() => return Err(ENOATTR),
            CREATE_AND_REPLACE => return Err(EINVAL),
            _ => (),
        }
        if size > MAX_IO {
            return Err(E2BIG);
        }
        let mut value = vec![0; size as usize];
        if size != 0 && !memory.read_raw(pointer, &mut value) {
            return Err(EFAULT);
        }
        self.0.entry(file).or_default().insert(name, value);
        Ok(0)
    }
}

pub(crate) fn protection_class(file: &File) -> Result<u32, u32> {
    let fd = file.as_raw_fd();
    let name = PROTECTION_CLASS.as_ptr();
    let mut bytes = [0; 4];
    let value = bytes.as_mut_ptr().cast();
    #[cfg(target_vendor = "apple")]
    let length = unsafe { libc::fgetxattr(fd, name, value, bytes.len(), 0, 0) };
    #[cfg(not(target_vendor = "apple"))]
    let length = unsafe { libc::fgetxattr(fd, name, value, bytes.len()) };
    if length == bytes.len() as isize {
        let class = u32::from_le_bytes(bytes);
        return (1..=6).contains(&class).then_some(class).ok_or(EIO);
    }
    if length >= 0 {
        return Err(EIO);
    }
    let error = io::Error::last_os_error();
    #[cfg(target_vendor = "apple")]
    let missing = libc::ENOATTR;
    #[cfg(not(target_vendor = "apple"))]
    let missing = libc::ENODATA;
    if error.raw_os_error() == Some(missing) {
        Ok(DEFAULT_PROTECTION_CLASS)
    } else {
        Err(errno(error))
    }
}

pub(crate) fn set_protection_class(file: &File, class: u32) -> Result<u32, u32> {
    if !(1..=6).contains(&class) {
        return Err(EINVAL);
    }
    let fd = file.as_raw_fd();
    let name = PROTECTION_CLASS.as_ptr();
    let bytes = class.to_le_bytes();
    let value = bytes.as_ptr().cast();
    // This extended attribute stores the guest's class on the writable guest volume.
    #[cfg(target_vendor = "apple")]
    let result = unsafe { libc::fsetxattr(fd, name, value, bytes.len(), 0, 0) };
    #[cfg(not(target_vendor = "apple"))]
    let result = unsafe { libc::fsetxattr(fd, name, value, bytes.len(), 0) };
    if result == 0 {
        Ok(0)
    } else {
        Err(errno(io::Error::last_os_error()))
    }
}

fn copy_out(memory: &mut Memory, pointer: u32, size: u32, bytes: &[u8]) -> Result<u32, u32> {
    let length = u32::try_from(bytes.len()).map_err(|_| ERANGE)?;
    if pointer != 0 && size != 0 {
        if size < length {
            return Err(ERANGE);
        }
        if !bytes.is_empty() && !memory.write_raw(pointer, bytes) {
            return Err(EFAULT);
        }
    }
    Ok(length)
}

fn attribute_name(memory: &Memory, address: u32) -> Result<Vec<u8>, u32> {
    let mut bytes = Vec::new();
    for offset in 0..=MAX_NAME_LENGTH {
        let mut byte = [0];
        let pointer = address.checked_add(offset as u32).ok_or(EFAULT)?;
        if !memory.read_raw(pointer, &mut byte) {
            return Err(EFAULT);
        }
        if byte[0] == 0 {
            return if bytes.is_empty() {
                Err(EINVAL)
            } else {
                Ok(bytes)
            };
        }
        bytes.push(byte[0]);
    }
    Err(ENAMETOOLONG)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_guest_files_protection_class_survives_rename_and_reopen() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let staging = directory.path().join("staging");
        let saved = directory.path().join("saved");
        let file = File::create(&staging)?;
        assert_eq!(protection_class(&file), Ok(DEFAULT_PROTECTION_CLASS));
        assert_eq!(set_protection_class(&file, 3), Ok(0));
        assert_eq!(set_protection_class(&file, 99), Err(EINVAL));
        drop(file);
        fs::rename(&staging, &saved)?;
        assert_eq!(protection_class(&File::open(saved)?), Ok(3));
        Ok(())
    }
}
