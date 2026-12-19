use crate::file_lock::Key;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub(crate) const READ: u16 = 1;
pub(crate) const UNLOCK: u16 = 2;
pub(crate) const WRITE: u16 = 3;
pub(crate) const END_OF_FILE: u64 = u64::MAX;

#[derive(Default)]
pub(crate) struct RecordLocks {
    next_owner: u64,
    files: HashMap<Key, Vec<Record>>,
}

#[derive(Clone, Copy)]
pub(crate) struct Record {
    owner: u64,
    pub(crate) pid: u32,
    pub(crate) start: u64,
    pub(crate) end: u64,
    pub(crate) mode: u16,
}

impl Record {
    fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}

pub(crate) struct RecordOwner {
    locks: Rc<RefCell<RecordLocks>>,
    id: u64,
    pid: u32,
}

impl RecordOwner {
    pub(crate) fn new(locks: Rc<RefCell<RecordLocks>>, pid: u32) -> Self {
        let id = {
            let mut volume = locks.borrow_mut();
            volume.next_owner += 1;
            volume.next_owner
        };
        Self { locks, id, pid }
    }

    pub(crate) fn request(&self, start: u64, end: u64, mode: u16) -> Record {
        Record {
            owner: self.id,
            pid: self.pid,
            start,
            end,
            mode,
        }
    }

    pub(crate) fn conflict(&self, key: Key, requested: Record) -> Option<Record> {
        if requested.mode == UNLOCK {
            return None;
        }
        self.locks
            .borrow()
            .files
            .get(&key)?
            .iter()
            .copied()
            .find(|held| {
                held.owner != self.id
                    && held.overlaps(requested)
                    && (held.mode == WRITE || requested.mode == WRITE)
            })
    }

    pub(crate) fn replace(&self, key: Key, requested: Record) {
        let mut locks = self.locks.borrow_mut();
        let records = locks.files.entry(key).or_default();
        let mut owned = Vec::new();
        records.retain(|held| {
            if held.owner != self.id {
                return true;
            }
            if !held.overlaps(requested) {
                owned.push(*held);
            } else {
                if held.start < requested.start {
                    owned.push(Record {
                        end: requested.start,
                        ..*held
                    });
                }
                if requested.end < held.end {
                    owned.push(Record {
                        start: requested.end,
                        ..*held
                    });
                }
            }
            false
        });
        if requested.mode != UNLOCK {
            owned.push(requested);
        }
        owned.sort_by_key(|record| record.start);
        for record in owned {
            let last = records.last_mut().filter(|held| held.owner == self.id);
            if let Some(last) =
                last.filter(|held| held.end == record.start && held.mode == record.mode)
            {
                last.end = record.end;
            } else {
                records.push(record);
            }
        }
        if records.is_empty() {
            locks.files.remove(&key);
        } else {
            records.sort_by_key(|record| record.start);
        }
    }

    pub(crate) fn volume_has_locks(&self) -> bool {
        !self.locks.borrow().files.is_empty()
    }

    pub(crate) fn close(&self, key: Key) {
        let mut locks = self.locks.borrow_mut();
        if let Some(records) = locks.files.get_mut(&key) {
            records.retain(|record| record.owner != self.id);
            if records.is_empty() {
                locks.files.remove(&key);
            }
        }
    }
}

impl Drop for RecordOwner {
    fn drop(&mut self) {
        self.locks.borrow_mut().files.retain(|_, records| {
            records.retain(|record| record.owner != self.id);
            !records.is_empty()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_processes_share_byte_locks_and_release_them_on_close() {
        let volume = Rc::new(RefCell::new(RecordLocks::default()));
        let settings = RecordOwner::new(volume.clone(), 43);
        let assetsd = RecordOwner::new(volume, 44);
        let key = Key::File { device: 1, inode: 2 };
        assetsd.replace(key, assetsd.request(0, 256, READ));
        assert!(settings.conflict(key, settings.request(0, 256, READ)).is_none());
        let write = settings.request(32, 160, WRITE);
        assert_eq!(settings.conflict(key, write).unwrap().pid, 44);
        assetsd.replace(key, assetsd.request(32, 160, UNLOCK));
        assert!(settings.conflict(key, write).is_none());
        assert!(settings.conflict(key, settings.request(160, 256, WRITE)).is_some());
        assetsd.close(key);
        assert!(!settings.volume_has_locks());
        settings.replace(key, write);
        assert!(assetsd.conflict(key, assetsd.request(0, 64, READ)).is_some());
        drop(settings);
        assert!(!assetsd.volume_has_locks());
    }
}
