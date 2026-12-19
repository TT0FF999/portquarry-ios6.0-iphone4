//! The guest's 32-bit address space. These addresses are independent of the host page size.

use crate::bsd::{EINVAL, ENOMEM};
use crate::shared_memory::{Backing, FileView};
use pqcpu::mem::{Memory, PAGE_SIZE};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

const START: u32 = 0x50000000;
const END: u32 = 0x70000000;
const PAGE: u64 = PAGE_SIZE as u64;
pub(crate) const MEMORY_SIZE: u32 = 512 * 1024 * 1024;

pub(crate) struct Vm {
    next: u32,
    maximum: BTreeMap<u32, u32>,
    shared: Vec<SharedView>,
    purgeable: Vec<Purgeable>,
}

struct Purgeable {
    range: Range<u64>,
    state: PurgeableState,
}

#[derive(Clone)]
enum PurgeableState {
    Private(u32),
    Entry {
        backing: Rc<Backing>,
        state: Rc<Cell<u32>>,
    },
}

struct SharedView {
    range: Range<u64>,
    offset: u64,
    backing: Rc<Backing>,
    file_view: Option<Rc<FileView>>,
}

impl SharedView {
    fn new(range: Range<u64>, offset: u64, backing: Rc<Backing>) -> Self {
        let file_view = backing.track_file_view(offset + range.end - range.start);
        Self {
            range,
            offset,
            backing,
            file_view,
        }
    }

    fn trim_end(&mut self, end: u64) {
        if let Some(file_view) = &self.file_view {
            file_view
                .end
                .set(file_view.end.get() - (self.range.end - end));
        }
        self.range.end = end;
    }
}

impl Default for Vm {
    fn default() -> Self {
        Self {
            next: START,
            maximum: BTreeMap::new(),
            shared: Vec::new(),
            purgeable: Vec::new(),
        }
    }
}

impl Vm {
    pub(crate) fn region(&self, memory: &Memory, address: u32) -> Option<[u32; 4]> {
        let (first, last, protection) = memory
            .regions()
            .into_iter()
            .find(|&(_, last, _)| address <= last)?;
        let maximum = self.maximum.get(&first).copied().unwrap_or(7);
        let length = last.checked_sub(first)?.checked_add(1)?;
        Some([first, length, protection, maximum])
    }

    pub(crate) fn allocate(
        &mut self,
        memory: &mut Memory,
        size: u32,
        protection: u32,
    ) -> Result<u32, u32> {
        self.allocate_aligned(memory, size, protection, 0, PAGE)
    }

    fn allocate_aligned(
        &mut self,
        memory: &mut Memory,
        size: u32,
        protection: u32,
        minimum: u64,
        alignment: u64,
    ) -> Result<u32, u32> {
        let length = u64::from(size).next_multiple_of(PAGE);
        let address = self.available_address(memory, length, minimum, alignment)?;
        if !memory.map(address, length, protection) {
            return Err(ENOMEM);
        }
        self.next = address + length as u32;
        Ok(address)
    }

    fn available_address(
        &self,
        memory: &Memory,
        length: u64,
        minimum: u64,
        alignment: u64,
    ) -> Result<u32, u32> {
        if length == 0 {
            return Err(EINVAL);
        }
        let align = |address: u64| {
            address
                .checked_add(alignment - 1)
                .map(|address| address & !(alignment - 1))
                .ok_or(ENOMEM)
        };
        let mut start = align(u64::from(self.next).max(minimum))?;
        if start >= u64::from(END) {
            return Err(ENOMEM);
        }
        for (first, last, _) in memory.regions() {
            if start > u64::from(last) {
                continue;
            }
            if start + length <= u64::from(first) {
                break;
            }
            start = align(u64::from(last) + 1)?;
        }
        if start + length > u64::from(END) {
            return Err(ENOMEM);
        }
        Ok(start as u32)
    }

    pub(crate) fn map_shared(
        &mut self,
        memory: &mut Memory,
        backing: Rc<Backing>,
        offset: u64,
        size: u32,
        protection: u32,
        maximum: u32,
    ) -> Result<u32, u32> {
        if protection & !maximum != 0 || maximum & !7 != 0 {
            return Err(13); // EACCES.
        }
        let length = u64::from(size).next_multiple_of(PAGE);
        let pointer = backing.pointer_to_view(offset, length)?;
        let address = self.available_address(memory, length, 0, PAGE)?;
        if !memory.map_ptr(address, length, protection, pointer) {
            return Err(ENOMEM);
        }
        self.next = address + length as u32;
        let start = u64::from(address);
        self.shared
            .push(SharedView::new(start..start + length, offset, backing));
        self.set_maximum(start..start + length, maximum);
        Ok(address)
    }

    pub(crate) fn sync(
        &self,
        memory: &Memory,
        address: u32,
        length: u32,
        flags: u32,
    ) -> Result<u32, u32> {
        if length == 0 || !matches!(flags, 0 | 1 | 0x10) {
            return Err(EINVAL);
        }
        let end = checked_end(address, length)?;
        let start = u64::from(address);
        if !range_allows(memory, address, end - start, 0) {
            return Err(ENOMEM);
        }
        for view in &self.shared {
            if view.range.start < end && start < view.range.end {
                view.backing.sync(flags == 1)?;
            }
        }
        Ok(0)
    }

    pub(crate) fn mach_map(
        &mut self,
        memory: &mut Memory,
        [address, size, mask]: [u64; 3],
        [flags, protection, maximum]: [u32; 3],
    ) -> Result<u32, u32> {
        let flags = flags & 0x00ffffff;
        if size == 0
            || mask & mask.wrapping_add(1) != 0
            || flags & !1 != 0
            || maximum & !7 != 0
            || protection & !maximum != 0
        {
            return Err(4); // KERN_INVALID_ARGUMENT.
        }
        if size > u64::from(MEMORY_SIZE) {
            return Err(3); // KERN_NO_SPACE.
        }
        let length = size.next_multiple_of(PAGE);
        let mapped = if flags & 1 != 0 {
            let alignment = mask.checked_add(1).ok_or(3u32)?.max(PAGE);
            self.allocate_aligned(memory, size as u32, protection, address, alignment)
                .map_err(|_| 3u32)?
        } else {
            let start = address & !(PAGE - 1);
            if start < PAGE || start > (1u64 << 32) - length || start & mask != 0 {
                return Err(1); // KERN_INVALID_ADDRESS.
            }
            if !memory.map(start as u32, length, protection) {
                return Err(3);
            }
            start as u32
        };
        let start = u64::from(mapped);
        self.set_maximum(start..start + length, maximum);
        Ok(mapped)
    }

    pub(crate) fn map_anonymous(
        &mut self,
        memory: &mut Memory,
        address: u32,
        size: u32,
        protection: u32,
        fixed: bool,
    ) -> Result<u32, u32> {
        if protection & !7 != 0 || size == 0 {
            return Err(EINVAL);
        }
        if !fixed {
            return self.allocate(memory, size, protection);
        }
        let end = checked_end(address, size)?;
        if address < START || end > u64::from(END) {
            return Err(EINVAL);
        }
        let length = end - u64::from(address);
        if !range_allows(memory, address, length, 0) {
            return Err(ENOMEM);
        }
        self.deallocate(memory, address, size)?;
        if !memory.map(address, length, protection) {
            return Err(ENOMEM);
        }
        Ok(address)
    }

    pub(crate) fn mach_map_backing(
        &mut self,
        memory: &mut Memory,
        request: [u64; 3],
        options: [u32; 3],
        backing: Rc<Backing>,
        offset: u64,
        copy: bool,
    ) -> Result<u32, u32> {
        let length = request[1].checked_next_multiple_of(PAGE).ok_or(4u32)?;
        let source = backing.pointer_to_view(offset, length).map_err(|_| 4u32)?;
        let address = self.mach_map(memory, request, options)?;
        let result = if copy {
            // The destination is a fresh anonymous mapping and cannot alias the backing.
            let bytes = unsafe { std::slice::from_raw_parts(source, length as usize) };
            memory.write_raw(address, bytes).then_some(()).ok_or(1u32)
        } else {
            let start = u64::from(address);
            self.replace_with_view(
                memory,
                start..start + length,
                backing,
                offset,
                options[1],
            )
        };
        if let Err(error) = result {
            let _ = self.deallocate(memory, address, length as u32);
            return Err(error);
        }
        Ok(address)
    }

    pub(crate) fn deallocate(
        &mut self,
        memory: &mut Memory,
        address: u32,
        size: u32,
    ) -> Result<u32, u32> {
        if size == 0 {
            return Err(EINVAL);
        }
        let end = checked_end(address, size)?;
        self.deallocate_range(memory, address, end)?;
        Ok(0)
    }

    fn deallocate_range(&mut self, memory: &mut Memory, address: u32, end: u64) -> Result<(), u32> {
        for (first, last, _) in memory.regions() {
            let first = first.max(address);
            let stop = (u64::from(last) + 1).min(end);
            if u64::from(first) < stop {
                if !memory.unmap(first, stop - u64::from(first)) {
                    return Err(EINVAL);
                }
                if first < END && stop > u64::from(START) {
                    self.next = self.next.min(first.max(START));
                }
            }
        }
        self.maximum
            .retain(|&page, _| page < address || u64::from(page) >= end);
        self.unmap_shared(u64::from(address)..end);
        self.unmap_purgeable(u64::from(address)..end);
        Ok(())
    }

    fn unmap_purgeable(&mut self, removed: Range<u64>) {
        let mut tails = Vec::new();
        self.purgeable.retain_mut(|mapping| {
            let range = &mut mapping.range;
            if range.end <= removed.start || removed.end <= range.start {
                return true;
            }
            if removed.start <= range.start {
                range.start = removed.end;
                return !range.is_empty();
            }
            if removed.end < range.end {
                tails.push(Purgeable {
                    range: removed.end..range.end,
                    state: mapping.state.clone(),
                });
            }
            range.end = removed.start;
            true
        });
        self.purgeable.extend(tails);
    }

    fn unmap_shared(&mut self, range: Range<u64>) {
        let mut tails = Vec::new();
        self.shared.retain_mut(|view| {
            if range.end <= view.range.start || view.range.end <= range.start {
                return true;
            }
            if range.start <= view.range.start {
                if range.end >= view.range.end {
                    return false;
                }
                view.offset += range.end - view.range.start;
                view.range.start = range.end;
                return true;
            }
            if range.end < view.range.end {
                tails.push(SharedView::new(
                    range.end..view.range.end,
                    view.offset + range.end - view.range.start,
                    Rc::clone(&view.backing),
                ));
            }
            view.trim_end(range.start);
            true
        });
        self.shared.extend(tails);
    }

    pub(crate) fn restrict_mapping(&mut self, address: u32, size: u32, maximum: u32) {
        let start = u64::from(address);
        let length = u64::from(size).next_multiple_of(PAGE);
        self.set_maximum(start..start + length, maximum);
    }

    fn set_maximum(&mut self, range: Range<u64>, maximum: u32) {
        if maximum != 7 {
            for page in range.step_by(PAGE_SIZE as usize) {
                self.maximum.insert(page as u32, maximum);
            }
        }
    }

    pub(crate) fn protect(
        &mut self,
        memory: &mut Memory,
        address: u32,
        size: u32,
        protection: u32,
    ) -> Result<u32, u32> {
        if protection & !7 != 0 {
            return Err(EINVAL);
        }
        checked_end(address, size)?;
        match self.mach_protect(
            memory,
            u64::from(address),
            u64::from(size),
            false,
            protection,
        ) {
            0 => Ok(0),
            1 => Err(ENOMEM),
            2 => Err(13), // EACCES
            _ => Err(EINVAL),
        }
    }

    pub(crate) fn mach_allocate(
        &mut self,
        memory: &mut Memory,
        pointer: u32,
        length: u64,
        raw_flags: u32,
        wide: bool,
    ) -> u32 {
        let flags = raw_flags & 0x00ffffff;
        if flags & !0x13 != 0 {
            return 4; // KERN_INVALID_ARGUMENT
        }
        if length > u64::from(MEMORY_SIZE) {
            return 3; // KERN_NO_SPACE
        }
        let mut raw = [0; 8];
        let width = if wide { 8 } else { 4 };
        if !memory.read_raw(pointer, &mut raw[..width]) {
            return 1; // KERN_INVALID_ADDRESS
        }
        let (address, end) = if length == 0 {
            (0, 0)
        } else if flags & 1 != 0 {
            match self.allocate(memory, length as u32, 3) {
                Ok(address) => (address, u64::from(address) + length.next_multiple_of(PAGE)),
                Err(_) => return 3,
            }
        } else {
            let requested = u64::from_le_bytes(raw);
            let Some((start, end)) = mach_range(requested, length) else {
                return 1;
            };
            if start < PAGE_SIZE {
                return 1;
            }
            if !memory.map(start, end - u64::from(start), 3) {
                return 3;
            }
            (start, end)
        };
        memory.write_raw(pointer, &u64::from(address).to_le_bytes()[..width]);
        if flags & 2 != 0 && length != 0 {
            self.purgeable.push(Purgeable {
                range: u64::from(address)..end,
                state: PurgeableState::Private(0),
            });
        }
        0
    }

    pub(crate) fn purgeable_control(
        &mut self,
        memory: &mut Memory,
        address: u32,
        operation: u32,
        state: u32,
    ) -> Result<u32, u32> {
        if !matches!(operation, 0 | 1) {
            return Err(4); // KERN_INVALID_ARGUMENT
        }
        let mapping = self
            .purgeable
            .iter_mut()
            .find(|mapping| mapping.range.contains(&u64::from(address)))
            .ok_or(4u32)?;
        let old = match &mapping.state {
            PurgeableState::Private(state) => *state,
            PurgeableState::Entry { state, .. } => state.get(),
        };
        if operation == 0 {
            let state = state & 3;
            let empty = state == 2 && old != 2;
            match &mut mapping.state {
                PurgeableState::Private(current) => {
                    if empty {
                        let zero = [0; PAGE_SIZE as usize];
                        for page in mapping.range.clone().step_by(PAGE_SIZE as usize) {
                            if !memory.write_raw(page as u32, &zero) {
                                return Err(1); // KERN_INVALID_ADDRESS
                            }
                        }
                    }
                    *current = state;
                }
                PurgeableState::Entry {
                    backing,
                    state: current,
                } => {
                    if empty {
                        backing.clear();
                    }
                    current.set(state);
                }
            }
        }
        Ok(old)
    }

    pub(crate) fn track_purgeable_entry(
        &mut self,
        address: u32,
        length: u64,
        backing: Rc<Backing>,
        state: Rc<Cell<u32>>,
    ) {
        let start = u64::from(address);
        self.purgeable.push(Purgeable {
            range: start..start + length,
            state: PurgeableState::Entry { backing, state },
        });
    }

    pub(crate) fn remap(
        &mut self,
        memory: &mut Memory,
        request: [u64; 3],
        flags: u32,
        source: u64,
        copy: bool,
    ) -> Result<[u32; 3], u32> {
        let [_address, size, _mask] = request;
        if size > u64::from(MEMORY_SIZE) {
            return Err(3);
        }
        let length = size.next_multiple_of(PAGE);
        if length == 0
            || !source.is_multiple_of(PAGE)
            || source.checked_add(length).is_none_or(|end| end > 1 << 32)
        {
            return Err(1);
        }
        let end = source + length;
        let from = source as u32;
        // A contiguous image may span a borrowed file mapping and its owned
        // final page, or regions split by an earlier protection change. Region
        // boundaries alone do not make that source range invalid. Keep the
        // existing uniform-permission restriction and reject genuine holes.
        let mut next = source;
        let mut protection = None;
        let mut spans_regions = false;
        for (first, last, allowed) in memory.regions() {
            if u64::from(last) < next {
                continue;
            }
            if u64::from(first) > next || protection.is_some_and(|current| current != allowed) {
                return Err(1);
            }
            spans_regions |= protection.is_some();
            protection = Some(allowed);
            next = u64::from(last) + 1;
            if next >= end {
                break;
            }
        }
        if next < end {
            return Err(1);
        }
        let protection = protection.ok_or(1u32)?;
        let shared = if copy || protection & 4 != 0 {
            None
        } else {
            self.shared
                .iter()
                .find(|view| view.range.start <= source && end <= view.range.end)
                .map(|view| {
                    (
                        Rc::clone(&view.backing),
                        view.offset + source - view.range.start,
                    )
                })
        };
        let can_share_owned_pages = !copy
            && protection & 4 == 0
            && shared.is_none()
            && (source..end).step_by(PAGE_SIZE as usize).all(|page| {
                memory
                    .host_page(page as u32)
                    .is_some_and(|(_, owned)| owned)
            });
        // Reject a new writable mapping when it cannot share the entire source.
        // Read-only firmware images can combine independent file-backed pages
        // with parts of existing shared mappings.
        if spans_regions
            && !copy
            && protection != 1
            && shared.is_none()
            && !can_share_owned_pages
        {
            return Err(1);
        }
        let maximum = (source..end)
            .step_by(PAGE_SIZE as usize)
            .fold(7, |result, page| {
                result & self.maximum.get(&(page as u32)).copied().unwrap_or(7)
            });
        let target = self.mach_map(memory, request, [flags, protection, maximum])?;
        let target_start = u64::from(target);
        let result = if let Some((backing, offset)) = shared {
            self.replace_with_view(
                memory,
                target_start..target_start + length,
                backing,
                offset,
                protection,
            )
        } else {
            let mut bytes = vec![0; length as usize];
            if !memory.read_raw(from, &mut bytes) {
                Err(1)
            } else if can_share_owned_pages {
                Backing::new_with_contents(&bytes)
                    .map_err(|_| 3u32)
                    .and_then(|backing| {
                        self.replace_with_view(
                            memory,
                            target_start..target_start + length,
                            Rc::clone(&backing),
                            0,
                            protection,
                        )?;
                        self.replace_with_view(memory, source..end, backing, 0, protection)
                    })
            } else if !memory.write_raw(target, &bytes) {
                Err(1)
            } else if spans_regions && !copy && protection == 1 {
                // Preserve existing aliases in the copied range. They may
                // still be writable through a different virtual address.
                let sections: Vec<_> = self
                    .shared
                    .iter()
                    .filter_map(|view| {
                        let start = source.max(view.range.start);
                        let stop = end.min(view.range.end);
                        (start < stop).then(|| {
                            let target_page = target_start + start - source;
                            let offset = view.offset + start - view.range.start;
                            (target_page..target_page + stop - start, Rc::clone(&view.backing), offset)
                        })
                    })
                    .collect();
                sections.into_iter().try_for_each(|(range, backing, offset)| {
                    self.replace_with_view(memory, range, backing, offset, protection)
                })
            } else {
                Ok(())
            }
        };
        if let Err(error) = result {
            let _ = self.deallocate(memory, target, size as u32);
            return Err(error);
        }
        Ok([target, protection, maximum])
    }

    fn replace_with_view(
        &mut self,
        memory: &mut Memory,
        range: Range<u64>,
        backing: Rc<Backing>,
        offset: u64,
        protection: u32,
    ) -> Result<(), u32> {
        let length = range.end - range.start;
        let start = range.start as u32;
        let pointer = backing.pointer_to_view(offset, length).map_err(|_| 3u32)?;
        // The range is already mapped. The pointer and range were checked before replacing it.
        if !memory.unmap(start, length) || !memory.map_ptr(start, length, protection, pointer) {
            return Err(3);
        }
        self.shared.push(SharedView::new(range, offset, backing));
        Ok(())
    }

    pub(crate) fn copy(&self, memory: &mut Memory, source: u32, target: u32, length: u32) -> u32 {
        if length == 0 {
            return 0;
        }
        let extent = u64::from(length);
        if !range_allows(memory, source, extent, 0) || !range_allows(memory, target, extent, 0) {
            return 1; // KERN_INVALID_ADDRESS.
        }
        if !range_allows(memory, source, extent, 1) || !range_allows(memory, target, extent, 2) {
            return 2; // KERN_PROTECTION_FAILURE.
        }
        let overlaps = |view: &SharedView, address: u32| {
            let start = u64::from(address);
            view.range.start < start + extent && start < view.range.end
        };
        if self
            .shared
            .iter()
            .filter(|view| overlaps(view, source))
            .any(|read| {
                self.shared.iter().any(|write| {
                    overlaps(write, target) && Rc::ptr_eq(&read.backing, &write.backing)
                })
            })
        {
            // Two addresses can overlap in backing storage even when their virtual ranges differ.
            if length > MEMORY_SIZE {
                return 6; // KERN_RESOURCE_SHORTAGE.
            }
            let mut bytes = vec![0; length as usize];
            return if memory.read_raw(source, &mut bytes) && memory.write_raw(target, &bytes) {
                0
            } else {
                1
            };
        }
        let buffer_size = crate::bsd::MAX_IO.min(length);
        let mut bytes = vec![0; buffer_size as usize];
        let backward = source < target && target - source < length;
        let mut copied = 0;
        while copied < length {
            let count = buffer_size.min(length - copied);
            let offset = if backward {
                length - copied - count
            } else {
                copied
            };
            let chunk = &mut bytes[..count as usize];
            if !memory.read_raw(source + offset, chunk) || !memory.write_raw(target + offset, chunk)
            {
                return 1;
            }
            copied += count;
        }
        0
    }

    pub(crate) fn mach_deallocate(
        &mut self,
        memory: &mut Memory,
        address: u64,
        length: u64,
    ) -> u32 {
        let Some((start, end)) = mach_range(address, length) else {
            return 4;
        };
        if length != 0 && self.deallocate_range(memory, start, end).is_err() {
            1
        } else {
            0
        }
    }

    pub(crate) fn mach_protect(
        &mut self,
        memory: &mut Memory,
        address: u64,
        length: u64,
        maximum: bool,
        protection: u32,
    ) -> u32 {
        let Some((start, end)) = mach_range(address, length) else {
            return 4;
        };
        if protection & !7 != 0 {
            return 4;
        }
        if length == 0 {
            return 0;
        }
        if !range_allows(memory, start, end - u64::from(start), 0) {
            return 1;
        }
        if self
            .maximum
            .range(start..)
            .take_while(|(page, _)| u64::from(**page) < end)
            .any(|(_, allowed)| protection & !allowed != 0)
        {
            return 2; // KERN_PROTECTION_FAILURE
        }
        if !maximum {
            return if memory.protect(start, end - u64::from(start), protection) {
                0
            } else {
                1
            };
        }
        for (low, last, current) in memory.regions() {
            let low = low.max(start);
            let high = (u64::from(last) + 1).min(end);
            if u64::from(low) < high
                && !memory.protect(low, high - u64::from(low), current & protection)
            {
                return 1;
            }
        }
        for address in (u64::from(start)..end).step_by(PAGE_SIZE as usize) {
            self.maximum.insert(address as u32, protection);
        }
        0
    }
}

fn mach_range(address: u64, length: u64) -> Option<(u32, u64)> {
    let end = address.checked_add(length)?;
    if end > 1 << 32 || address >= 1 << 32 {
        return None;
    }
    Some(((address & !(PAGE - 1)) as u32, end.next_multiple_of(PAGE)))
}

fn checked_end(address: u32, size: u32) -> Result<u64, u32> {
    let end = u64::from(address) + u64::from(size).next_multiple_of(PAGE);
    if !address.is_multiple_of(PAGE_SIZE) || end > 1 << 32 {
        return Err(EINVAL);
    }
    Ok(end)
}

pub(crate) fn range_allows(memory: &Memory, address: u32, length: u64, protection: u32) -> bool {
    let mut next = u64::from(address);
    let end = next + length;
    for (first, last, allowed) in memory.regions() {
        if u64::from(last) < next {
            continue;
        }
        if u64::from(first) > next || protection & !allowed != 0 {
            break;
        }
        next = u64::from(last) + 1;
        if next >= end {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn purgeable_state_is_preserved_when_the_guest_unmaps_a_middle_page() {
        let mut vm = Vm::default();
        let mut memory = Memory::new();
        assert!(memory.map(PAGE_SIZE, PAGE, 3));
        assert_eq!(
            vm.mach_allocate(&mut memory, PAGE_SIZE, 3 * PAGE, 3, true),
            0
        );
        let address = memory.read32(PAGE_SIZE).unwrap();
        let last = address + 2 * PAGE_SIZE;
        assert!(memory.write_raw(last, b"cache"));
        assert_eq!(vm.purgeable_control(&mut memory, address, 0, 1), Ok(0));
        vm.deallocate(&mut memory, address + PAGE_SIZE, PAGE_SIZE)
            .unwrap();
        assert_eq!(
            vm.purgeable_control(&mut memory, address + PAGE_SIZE, 1, 0),
            Err(4)
        );
        assert_eq!(vm.purgeable_control(&mut memory, last, 0, 2), Ok(1));
        assert_eq!(vm.purgeable_control(&mut memory, address, 1, 0), Ok(1));
        let mut bytes = [1; 5];
        assert!(memory.read_raw(last, &mut bytes));
        assert_eq!(bytes, [0; 5]);
    }

    #[test]
    fn remap_reads_adjacent_readonly_borrowed_and_owned_regions() {
        // A file-backed image can end in an owned partial page. Its complete
        // backing store is contiguous even though Memory records two regions.
        let mut owner = Memory::new();
        assert!(owner.map(PAGE_SIZE, PAGE, 3));
        assert!(owner.write_raw(PAGE_SIZE, &vec![0x35; PAGE_SIZE as usize]));
        let borrowed = owner.host_page(PAGE_SIZE).unwrap().0 as *mut u8;
        let mut vm = Vm::default();
        let mut memory = Memory::new();
        let size = 2 * PAGE_SIZE;
        let source = vm.allocate(&mut memory, size, 3).unwrap();
        assert!(memory.write_raw(source + PAGE_SIZE, &vec![0xa7; PAGE_SIZE as usize]));
        assert!(memory.unmap(source, PAGE));
        // `owner` stays alive until after `memory` is dropped.
        assert!(memory.map_ptr(source, PAGE, 1, borrowed));
        assert!(memory.protect(source + PAGE_SIZE, PAGE, 1));
        assert!(!memory.host_page(source).unwrap().1);
        assert!(memory.host_page(source + PAGE_SIZE).unwrap().1);
        assert_eq!(memory.regions().iter().filter(|&&(first, last, _)|
            first <= source + PAGE_SIZE && last >= source).count(), 2);

        for copy in [false, true] {
            let [target, protection, _] = vm.remap(
                &mut memory, [0, u64::from(size), 0], 1, u64::from(source), copy,
            ).unwrap();
            assert_eq!(protection, 1);
            assert!(!range_allows(&memory, target, u64::from(size), 2));
            assert!(memory.write32(target, 0).is_err());
            let mut bytes = vec![0; size as usize];
            assert!(memory.read_raw(target, &mut bytes));
            assert_eq!(&bytes[..PAGE_SIZE as usize], &vec![0x35; PAGE_SIZE as usize]);
            assert_eq!(&bytes[PAGE_SIZE as usize..], &vec![0xa7; PAGE_SIZE as usize]);
        }
    }

    #[test]
    fn remap_preserves_sharing_across_same_permission_fragments() {
        let mut vm = Vm::default();
        let mut memory = Memory::new();
        let size = 3 * PAGE_SIZE;
        let source = vm.allocate(&mut memory, size, 3).unwrap();
        assert!(memory.protect(source + PAGE_SIZE, PAGE, 3));
        assert_eq!(memory.regions().len(), 3);
        let [alias, protection, _] = vm.remap(
            &mut memory, [0, u64::from(size), 0], 1, u64::from(source), false,
        ).unwrap();
        assert_eq!(protection, 3);
        for index in 0..3 {
            memory.write32(source + index * PAGE_SIZE, index + 17).unwrap();
            assert_eq!(memory.read32(alias + index * PAGE_SIZE).unwrap(), index + 17);
        }
        memory.write32(alias + PAGE_SIZE, 91).unwrap();
        assert_eq!(memory.read32(source + PAGE_SIZE).unwrap(), 91);
    }

    #[test]
    fn remap_rejects_noncopy_ranges_crossing_distinct_shared_views() {
        let mut vm = Vm::default();
        let mut memory = Memory::new();
        let source = vm.allocate(&mut memory, 2 * PAGE_SIZE, 3).unwrap();
        let [first_alias, _, _] = vm
            .remap(&mut memory, [0, PAGE, 0], 1, u64::from(source), false)
            .unwrap();
        let [second_alias, _, _] = vm
            .remap(
                &mut memory,
                [0, PAGE, 0],
                1,
                u64::from(source + PAGE_SIZE),
                false,
            )
            .unwrap();
        memory.write32(first_alias, 17).unwrap();
        memory.write32(second_alias, 29).unwrap();

        let regions = memory.regions();
        let request = [0, 2 * PAGE, 0];
        assert_eq!(
            vm.remap(&mut memory, request, 1, u64::from(source), false),
            Err(1)
        );
        assert_eq!(memory.regions(), regions);

        let [snapshot, _, _] = vm
            .remap(&mut memory, request, 1, u64::from(source), true)
            .unwrap();
        assert_eq!(memory.read32(snapshot).unwrap(), 17);
        assert_eq!(memory.read32(snapshot + PAGE_SIZE).unwrap(), 29);
        memory.write32(first_alias, 18).unwrap();
        assert_eq!(memory.read32(source).unwrap(), 18);
        assert_eq!(memory.read32(snapshot).unwrap(), 17);
    }

    #[test]
    fn remap_keeps_the_shared_section_of_a_readonly_image_range() {
        let mut vm = Vm::default();
        let mut memory = Memory::new();
        let source = vm.allocate(&mut memory, 3 * PAGE_SIZE, 3).unwrap();
        let [existing_alias, _, _] = vm
            .remap(&mut memory, [0, 2 * PAGE, 0], 1, u64::from(source), false)
            .unwrap();
        let shared_page = source + PAGE_SIZE;
        let image_tail = source + 2 * PAGE_SIZE;
        memory.write32(existing_alias + PAGE_SIZE, 17).unwrap();
        memory.write32(image_tail, 29).unwrap();
        assert!(memory.protect(shared_page, 2 * PAGE, 1));

        let [image, protection, _] = vm
            .remap(&mut memory, [0, 2 * PAGE, 0], 1, u64::from(shared_page), false)
            .unwrap();
        assert_eq!(protection, 1);
        assert_eq!(memory.read32(image).unwrap(), 17);
        assert_eq!(memory.read32(image + PAGE_SIZE).unwrap(), 29);
        assert!(memory.write32(image, 0).is_err());
        memory.write32(existing_alias + PAGE_SIZE, 18).unwrap();
        assert_eq!(memory.read32(image).unwrap(), 18);
    }

    #[test]
    fn remap_rejects_holes_and_mixed_permissions() {
        for hole in [false, true] {
            let mut vm = Vm::default();
            let mut memory = Memory::new();
            let size = 3 * PAGE_SIZE;
            let source = vm.allocate(&mut memory, size, 3).unwrap();
            if hole {
                vm.deallocate(&mut memory, source + PAGE_SIZE, PAGE_SIZE).unwrap();
            } else {
                assert!(memory.protect(source + PAGE_SIZE, PAGE, 1));
            }
            assert_eq!(vm.remap(
                &mut memory, [0, u64::from(size), 0], 1, u64::from(source), false,
            ), Err(1));
        }
    }

    #[test]
    fn remap_keeps_shared_pages_alive_and_honors_copy() {
        let mut vm = Vm::default();
        let mut memory = Memory::new();
        let size = 3 * PAGE_SIZE;
        let source = vm.allocate(&mut memory, size, 3).unwrap();
        let [alias, _, _] = vm
            .remap(
                &mut memory,
                [0, u64::from(size), 0],
                1,
                u64::from(source),
                false,
            )
            .unwrap();
        assert!(memory.write_raw(source + 2 * PAGE_SIZE, b"shared"));
        let mut bytes = [0; 6];
        assert!(memory.read_raw(alias + 2 * PAGE_SIZE, &mut bytes));
        assert_eq!(&bytes, b"shared");
        vm.deallocate(&mut memory, source + PAGE_SIZE, PAGE_SIZE)
            .unwrap();
        let page = source + 2 * PAGE_SIZE;
        let [new_alias, _, _] = vm
            .remap(
                &mut memory,
                [0, u64::from(PAGE_SIZE), 0],
                1,
                u64::from(page),
                false,
            )
            .unwrap();
        let [independent, _, _] = vm
            .remap(
                &mut memory,
                [0, u64::from(PAGE_SIZE), 0],
                1,
                u64::from(page),
                true,
            )
            .unwrap();
        vm.deallocate(&mut memory, page, PAGE_SIZE).unwrap();
        vm.deallocate(&mut memory, alias, size).unwrap();
        assert!(memory.read_raw(new_alias, &mut bytes));
        assert_eq!(&bytes, b"shared");
        assert!(memory.write_raw(new_alias, b"change"));
        assert!(memory.read_raw(independent, &mut bytes));
        assert_eq!(&bytes, b"shared");
    }

    #[test]
    fn copy_checks_permissions_and_preserves_overlapping_shared_bytes() {
        let mut vm = Vm::default();
        let mut memory = Memory::new();
        let length = crate::bsd::MAX_IO + PAGE_SIZE;
        let contents: Vec<_> = (0..length).map(|index| index as u8).collect();
        let backing = Backing::new_with_contents(&contents).unwrap();
        let source = vm
            .map_shared(&mut memory, Rc::clone(&backing), 0, length, 1, 1)
            .unwrap();
        let dest = vm
            .map_shared(&mut memory, backing, 0, length, 3, 3)
            .unwrap();
        assert_eq!(vm.copy(&mut memory, dest, source, 2), 2);
        assert_eq!(vm.copy(&mut memory, 0, dest, 2), 1);
        assert_eq!(vm.copy(&mut memory, source, dest + 1, length - 1), 0);
        let mut result = vec![0; length as usize - 1];
        assert!(memory.read_raw(dest + 1, &mut result));
        assert_eq!(result, contents[..contents.len() - 1]);
    }
}
