use crate::bsd::{errno, EBUSY, EINVAL, ENOENT, ENOMEM};
use crate::file_lock::Key;
use crate::vm::MEMORY_SIZE;
use pqcpu::mem::{Memory, PAGE_SIZE};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::fs::{File, Metadata};
use std::os::fd::AsRawFd;
use std::ptr::{self, NonNull};
use std::rc::{Rc, Weak};

const EEXIST: u32 = 17;
const ENAMETOOLONG: u32 = 63;
const EFBIG: u32 = 27;
const O_RDWR: u32 = 2;
const O_CREAT: u32 = 0x200;
const O_TRUNC: u32 = 0x400;
const O_EXCL: u32 = 0x800;

/// Host storage for a Darwin object. All guest aliases use the same aligned pages.
pub(crate) struct Backing {
    address: NonNull<u8>,
    length: u32,
    capacity: usize,
    prefix: usize,
    file: Option<FileBacking>,
}

#[derive(Clone, Default)]
pub(crate) struct FileMappings(Rc<RefCell<HashMap<Key, Vec<Weak<FileView>>>>>);

pub(crate) struct FileView {
    pub(crate) end: Cell<u64>,
    identity: Key,
    mappings: FileMappings,
}

impl Drop for FileView {
    fn drop(&mut self) {
        let mut files = self.mappings.0.borrow_mut();
        let Some(views) = files.get_mut(&self.identity) else {
            return;
        };
        views.retain(|view| view.strong_count() != 0);
        if views.is_empty() {
            files.remove(&self.identity);
        }
    }
}

struct FileBacking {
    identity: Key,
    offset: u64,
    mappings: FileMappings,
}

impl FileMappings {
    fn track(&self, identity: Key, end: u64) -> Rc<FileView> {
        let view = Rc::new(FileView {
            end: Cell::new(end),
            identity,
            mappings: self.clone(),
        });
        self.0
            .borrow_mut()
            .entry(identity)
            .or_default()
            .push(Rc::downgrade(&view));
        view
    }

    pub(crate) fn check_resize(&self, identity: Key, length: u64) -> Result<(), u32> {
        if self.0.borrow().get(&identity).is_some_and(|views| {
            views
                .iter()
                .any(|view| view.upgrade().is_some_and(|view| view.end.get() > length))
        }) {
            // The host would raise SIGBUS on a subsequent access to a truncated page.
            return Err(EBUSY);
        }
        Ok(())
    }
}

impl Backing {
    pub(crate) fn zeroed(length: u64) -> Result<Rc<Self>, u32> {
        Self::allocate(length).map(Rc::new)
    }

    pub(crate) fn from_guest(memory: &Memory, address: u32, length: u64) -> Result<Rc<Self>, u32> {
        let backing = Self::allocate(length).map_err(|_| 3u32)?;
        // The new allocation has no aliases until it is registered with the guest VM.
        let contents = unsafe { std::slice::from_raw_parts_mut(backing.address.as_ptr(), length as usize) };
        if !memory.read_raw(address, contents) {
            return Err(1);
        }
        Ok(Rc::new(backing))
    }

    pub(crate) fn clear(&self) {
        // The VM clears anonymous purgeable backing while the guest CPUs are stopped.
        debug_assert!(self.file.is_none());
        unsafe { ptr::write_bytes(self.address.as_ptr(), 0, self.length as usize) };
    }

    fn allocate(length: u64) -> Result<Self, u32> {
        if length == 0 {
            return Err(EINVAL);
        }
        if length > u64::from(MEMORY_SIZE) {
            return Err(EFBIG);
        }
        let capacity = (length as usize).next_multiple_of(PAGE_SIZE as usize);
        let address = unsafe {
            libc::mmap(
                ptr::null_mut(),
                capacity,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_ANONYMOUS | libc::MAP_SHARED,
                -1,
                0,
            )
        };
        if address == libc::MAP_FAILED {
            return Err(errno(std::io::Error::last_os_error()));
        }
        let Some(address) = NonNull::new(address.cast()) else {
            unsafe { libc::munmap(address, capacity) };
            return Err(ENOMEM);
        };
        Ok(Self {
            address,
            length: length as u32,
            capacity,
            prefix: 0,
            file: None,
        })
    }

    pub(crate) fn map_file(
        mappings: &FileMappings,
        file: &File,
        info: &Metadata,
        offset: u64,
        size: u32,
    ) -> Result<Rc<Self>, u32> {
        let length = u64::from(size).next_multiple_of(u64::from(PAGE_SIZE));
        if length > u64::from(MEMORY_SIZE)
            || offset + length > info.len().next_multiple_of(u64::from(PAGE_SIZE))
        {
            return Err(EINVAL);
        }
        let host_page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if host_page <= 0 || !(host_page as u64).is_multiple_of(u64::from(PAGE_SIZE)) {
            return Err(EINVAL);
        }
        let prefix = (offset % host_page as u64) as usize;
        let capacity = length as usize;
        let mapping = unsafe {
            libc::mmap(
                ptr::null_mut(),
                prefix + capacity,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                (offset - prefix as u64) as libc::off_t,
            )
        };
        if mapping == libc::MAP_FAILED {
            return Err(errno(std::io::Error::last_os_error()));
        }
        let Some(address) = NonNull::new(mapping.cast()) else {
            unsafe { libc::munmap(mapping, prefix + capacity) };
            return Err(ENOMEM);
        };
        Ok(Rc::new(Self {
            address,
            length: size,
            capacity,
            prefix,
            file: Some(FileBacking {
                identity: Key::of_file(info),
                offset,
                mappings: mappings.clone(),
            }),
        }))
    }

    pub(crate) fn track_file_view(&self, backed_end: u64) -> Option<Rc<FileView>> {
        let file = self.file.as_ref()?;
        Some(file.mappings.track(file.identity, file.offset + backed_end))
    }

    pub(crate) fn sync(&self, asynchronous: bool) -> Result<(), u32> {
        if self.file.is_some() {
            let flags = if asynchronous {
                libc::MS_ASYNC
            } else {
                libc::MS_SYNC
            };
            let result = unsafe {
                libc::msync(
                    self.address.as_ptr().cast(),
                    self.prefix + self.capacity,
                    flags,
                )
            };
            if result != 0 {
                return Err(errno(std::io::Error::last_os_error()));
            }
        }
        Ok(())
    }

    pub(crate) fn new_with_contents(bytes: &[u8]) -> Result<Rc<Self>, u32> {
        let backing = Self::allocate(bytes.len() as u64)?;
        // A new allocation has no guest aliases yet.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), backing.address.as_ptr(), bytes.len()) };
        Ok(Rc::new(backing))
    }

    pub(crate) fn pointer_to_view(&self, offset: u64, rounded_size: u64) -> Result<*mut u8, u32> {
        let page = u64::from(PAGE_SIZE);
        if rounded_size == 0
            || !offset.is_multiple_of(page)
            || !rounded_size.is_multiple_of(page)
            || offset
                .checked_add(rounded_size)
                .is_none_or(|end| end > self.capacity as u64)
        {
            return Err(EINVAL);
        }
        // The VM retains an Rc until the last guest alias of this view is unmapped.
        Ok(unsafe { self.address.as_ptr().add(self.prefix + offset as usize) })
    }

    fn snapshot(&self) -> Vec<u8> {
        let mut bytes = vec![0; self.length as usize];
        // The runtime serves this on the guest's execution thread with the CPU stopped.
        unsafe { ptr::copy_nonoverlapping(self.address.as_ptr(), bytes.as_mut_ptr(), bytes.len()) };
        bytes
    }
}

impl Drop for Backing {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.address.as_ptr().cast(), self.prefix + self.capacity) };
    }
}

#[derive(Default)]
struct Object(OnceCell<Rc<Backing>>);

pub(crate) struct Descriptor {
    object: Rc<Object>,
    pub(crate) writable: bool,
}

impl Descriptor {
    pub(crate) fn identity(&self) -> usize {
        Rc::as_ptr(&self.object) as usize
    }

    pub(crate) fn truncate(&self, length: u64) -> Result<u32, u32> {
        if !self.writable || self.object.0.get().is_some() {
            return Err(EINVAL);
        }
        let backing = Rc::new(Backing::allocate(length)?);
        self.object.0.set(backing).map_err(|_| EINVAL)?;
        Ok(0)
    }

    pub(crate) fn backing(&self) -> Result<Rc<Backing>, u32> {
        self.object.0.get().cloned().ok_or(EINVAL)
    }

    pub(crate) fn length(&self) -> u32 {
        self.object.0.get().map_or(0, |backing| backing.length)
    }
}

#[derive(Default)]
pub(crate) struct SharedMemory {
    objects: BTreeMap<Vec<u8>, Rc<Object>>,
}

impl SharedMemory {
    pub(crate) fn open(&mut self, name: Vec<u8>, flags: u32) -> Result<Descriptor, u32> {
        check_name(&name)?;
        if flags & !(O_CREAT | O_TRUNC | O_EXCL | 3) != 0 || !matches!(flags & 3, 0 | O_RDWR) {
            return Err(EINVAL);
        }
        let object = match self.objects.entry(name) {
            std::collections::btree_map::Entry::Occupied(entry) => {
                if flags & (O_CREAT | O_EXCL) == (O_CREAT | O_EXCL) {
                    return Err(EEXIST);
                }
                if flags & O_TRUNC != 0 && entry.get().0.get().is_some() {
                    return Err(EINVAL);
                }
                Rc::clone(entry.get())
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                if flags & O_CREAT == 0 {
                    return Err(ENOENT);
                }
                Rc::clone(entry.insert(Rc::new(Object::default())))
            }
        };
        Ok(Descriptor {
            object,
            writable: flags & O_RDWR != 0,
        })
    }

    pub(crate) fn unlink(&mut self, name: &[u8]) -> Result<u32, u32> {
        check_name(name)?;
        self.objects.remove(name).map(|_| 0).ok_or(ENOENT)
    }

    pub(crate) fn seed(&mut self, name: &[u8], bytes: &[u8]) -> Result<(), u32> {
        check_name(name)?;
        match self.objects.entry(name.to_vec()) {
            std::collections::btree_map::Entry::Occupied(_) => Err(EEXIST),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let backing = Backing::new_with_contents(bytes)?;
                entry.insert(Rc::new(Object(OnceCell::from(backing))));
                Ok(())
            }
        }
    }

    pub(crate) fn snapshot(&self, name: &[u8]) -> Option<Vec<u8>> {
        Some(self.objects.get(name)?.0.get()?.snapshot())
    }
}

fn check_name(name: &[u8]) -> Result<(), u32> {
    if name.is_empty() || name.contains(&0) {
        return Err(EINVAL);
    }
    if name.len() > 31 {
        return Err(ENAMETOOLONG);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::Vm;
    use pqcpu::mem::Memory;

    #[test]
    fn aliases_survive_unlink_close_and_partial_unmap() {
        let mut objects = SharedMemory::default();
        let mut vm = Vm::default();
        let mut memory = Memory::new();
        let writer = objects
            .open(b"/status".to_vec(), O_CREAT | O_EXCL | O_RDWR)
            .unwrap();
        let reader = objects.open(b"/status".to_vec(), 0).unwrap();
        assert_eq!(reader.length(), 0);
        assert_eq!(reader.truncate(1), Err(EINVAL));
        let length = PAGE_SIZE * 3;
        writer.truncate(u64::from(length)).unwrap();
        assert_eq!(reader.length(), length);
        let write = vm
            .map_shared(&mut memory, writer.backing().unwrap(), 0, length, 3, 3)
            .unwrap();
        let read = vm
            .map_shared(&mut memory, reader.backing().unwrap(), 0, length, 1, 1)
            .unwrap();
        assert_eq!(vm.protect(&mut memory, read, PAGE_SIZE, 3), Err(13));
        assert!(memory.write_raw(write + 2 * PAGE_SIZE, b"abc"));
        assert_eq!(
            &objects.snapshot(b"/status").unwrap()[2 * PAGE_SIZE as usize..][..3],
            b"abc"
        );
        objects.unlink(b"/status").unwrap();
        drop(writer);
        drop(reader);
        assert!(matches!(objects.open(b"/status".to_vec(), 0), Err(ENOENT)));
        objects.seed(b"/status", b"new").unwrap();
        vm.deallocate(&mut memory, write, length).unwrap();
        vm.deallocate(&mut memory, read + PAGE_SIZE, PAGE_SIZE)
            .unwrap();
        let mut output = [0; 3];
        assert!(!memory.read_raw(read + PAGE_SIZE, &mut output));
        assert!(memory.read_raw(read + 2 * PAGE_SIZE, &mut output));
        assert_eq!(&output, b"abc");
        assert_eq!(objects.snapshot(b"/status").unwrap(), b"new");
        vm.deallocate(&mut memory, read, PAGE_SIZE).unwrap();
        vm.deallocate(&mut memory, read + 2 * PAGE_SIZE, PAGE_SIZE)
            .unwrap();
    }
}
