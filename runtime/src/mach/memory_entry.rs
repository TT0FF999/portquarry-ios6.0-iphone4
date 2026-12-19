use super::{Mach, KERN_INVALID_ARGUMENT, NDR};
use crate::macho::word;
use crate::shared_memory::Backing;
use crate::vm::{Vm, MEMORY_SIZE};
use pqcpu::mem::{Memory, PAGE_SIZE};
use std::cell::Cell;
use std::rc::Rc;

const NAMED_CREATE: u32 = 0x20000;
const PURGEABLE: u32 = 0x40000;
const PROTECTION_IS_MASK: u32 = 0x40;
const PAGE: u64 = PAGE_SIZE as u64;

#[derive(Clone)]
pub(super) struct MemoryEntry {
    backing: Rc<Backing>,
    pub(super) size: u64,
    protection: u32,
    purge_state: Option<Rc<Cell<u32>>>,
}

impl Mach {
    pub(super) fn make_memory_entry(
        &mut self,
        body: &[u8],
        memory: &Memory,
    ) -> Option<Result<(u32, u64), u32>> {
        if body.len() != 44
            || word(body, 0) != 1
            || body[15] != 0
            || !matches!(body[14], 17 | 19)
            || body[16..24] != NDR
        {
            return None;
        }
        let [size, offset] =
            [24, 32].map(|index| u64::from_le_bytes(body[index..index + 8].try_into().unwrap()));
        Some(self.create_memory_entry(word(body, 4), size, offset, word(body, 40), memory))
    }

    fn create_memory_entry(
        &mut self,
        parent: u32,
        size: u64,
        offset: u64,
        permission: u32,
        memory: &Memory,
    ) -> Result<(u32, u64), u32> {
        if parent != 0 {
            return Err(KERN_INVALID_ARGUMENT);
        }
        let named = permission & NAMED_CREATE != 0;
        let protection = permission & 7;
        let first = offset & !(PAGE - 1);
        if named {
            if offset != 0
                || permission & !(NAMED_CREATE | PURGEABLE | 7) != 0
                || permission & PURGEABLE != 0 && protection & 2 == 0
            {
                return Err(KERN_INVALID_ARGUMENT);
            }
            if size == 0 {
                return Ok((0, 0));
            }
        } else if size == 0 || protection == 0 {
            return Err(KERN_INVALID_ARGUMENT);
        }
        let end = offset
            .checked_add(size)
            .and_then(|end| end.checked_next_multiple_of(PAGE))
            .ok_or(3u32)?;
        if end > 1 << 32 {
            return Err(3);
        }
        let size = end - first;
        if size > self.memory_entry_available() {
            return Err(3);
        }
        let (backing, protection) = if named {
            (Backing::zeroed(size).map_err(|_| 3u32)?, protection)
        } else {
            // An XPC memory entry keeps the contents available after its source mapping is gone.
            (Backing::from_guest(memory, first as u32, size)?, 3)
        };
        let name = self.register_memory_entry(MemoryEntry {
            backing,
            size,
            protection,
            purge_state: (named && permission & PURGEABLE != 0).then(|| Rc::new(Cell::new(0))),
        })?;
        Ok((name, size))
    }

    pub(super) fn register_memory_entry(&mut self, entry: MemoryEntry) -> Result<u32, u32> {
        if entry.size > self.memory_entry_available() {
            return Err(3);
        }
        let name = self.allocate_name().ok_or(3u32)?;
        self.memory_entries.insert(name, entry);
        Ok(self.issue_send(name))
    }

    fn memory_entry_available(&self) -> u64 {
        u64::from(MEMORY_SIZE)
            .saturating_sub(self.memory_entries.values().map(|entry| entry.size).sum())
    }

    pub(super) fn memory_entry(&self, name: u32) -> Option<&MemoryEntry> {
        self.memory_entries.get(&name).filter(|_| self.has_send(name))
    }
}

impl MemoryEntry {
    /// A read-write entry holding `bytes`, as a daemon hands out shared memory.
    pub(super) fn with_contents(bytes: &[u8]) -> Result<Self, u32> {
        let size = (bytes.len() as u64).max(1).next_multiple_of(PAGE);
        let mut contents = bytes.to_vec();
        contents.resize(size as usize, 0);
        Ok(Self {
            backing: crate::shared_memory::Backing::new_with_contents(&contents)?,
            size,
            protection: 3,
            purge_state: None,
        })
    }

    /// A zeroed read-write entry, and its pages for the runtime to write into.
    pub(super) fn shared(size: u64) -> Result<(Self, Rc<Backing>), u32> {
        let size = size.max(1).next_multiple_of(PAGE);
        let backing = Backing::zeroed(size)?;
        let entry = Self {
            backing: backing.clone(),
            size,
            protection: 3,
            purge_state: None,
        };
        Ok((entry, backing))
    }

    pub(super) fn map(
        &self,
        memory: &mut Memory,
        vm: &mut Vm,
        request: [u64; 3],
        options: [u32; 3],
        offset: u64,
        copy: bool,
    ) -> Result<u32, u32> {
        let length = request[1]
            .checked_next_multiple_of(PAGE)
            .ok_or(KERN_INVALID_ARGUMENT)?;
        if length == 0
            || !offset.is_multiple_of(PAGE)
            || offset.checked_add(length).is_none_or(|end| end > self.size)
        {
            return Err(KERN_INVALID_ARGUMENT);
        }
        let [flags, mut protection, mut maximum] = options;
        if protection & PROTECTION_IS_MASK != 0 {
            protection &= self.protection;
            maximum &= self.protection;
        }
        if (protection | maximum) & !self.protection != 0 {
            return Err(2);
        }
        let address = vm.mach_map_backing(
            memory,
            request,
            [flags, protection, maximum],
            self.backing.clone(),
            offset,
            copy,
        )?;
        if let Some(state) = self.purge_state.as_ref().filter(|_| !copy) {
            vm.track_purgeable_entry(address, length, self.backing.clone(), state.clone());
        }
        Ok(address)
    }
}
