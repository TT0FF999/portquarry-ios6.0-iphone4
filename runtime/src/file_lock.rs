use crate::bsd::{EBADF, EINVAL};
use std::collections::{HashMap, VecDeque};
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub(crate) enum Key {
    File { device: u64, inode: u64 },
    Shared(usize),
}

impl Key {
    pub(crate) fn of_file(info: &Metadata) -> Self {
        Self::File {
            device: info.dev(),
            inode: info.ino(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Shared,
    Exclusive,
}

#[derive(Default)]
struct Lock {
    holders: HashMap<u32, Mode>,
    waiters: VecDeque<(u32, Mode, u64)>,
}

impl Lock {
    fn allows(&self, fd: u32, mode: Mode) -> bool {
        self.holders
            .iter()
            .all(|(&owner, &held)| owner == fd || mode == Mode::Shared && held == Mode::Shared)
    }

    fn grant_waiters(&mut self, completed: &mut HashMap<u64, Result<u32, u32>>) {
        while let Some(&(fd, mode, ticket)) = self.waiters.front() {
            if !self.allows(fd, mode) {
                break;
            }
            self.waiters.pop_front();
            self.holders.insert(fd, mode);
            completed.insert(ticket, Ok(0));
        }
    }

    fn empty(&self) -> bool {
        self.holders.is_empty() && self.waiters.is_empty()
    }
}

#[derive(Default)]
pub(crate) struct Locks {
    keys: HashMap<u32, Key>,
    locks: HashMap<Key, Lock>,
    completed: HashMap<u64, Result<u32, u32>>,
    next: u64,
}

impl Locks {
    pub(crate) fn flock(&mut self, fd: u32, key: Key, operation: u32) -> Result<Option<u64>, u32> {
        let nonblocking = operation & 4 != 0;
        if operation & !4 == 8 {
            if let Some(lock) = self.locks.get_mut(&key) {
                lock.holders.remove(&fd);
                lock.grant_waiters(&mut self.completed);
                if lock.empty() {
                    self.locks.remove(&key);
                }
            }
            return Ok(None);
        }
        let mode = match operation & !4 {
            1 => Mode::Shared,
            2 => Mode::Exclusive,
            _ => return Err(EINVAL),
        };
        let lock = self.locks.entry(key).or_default();
        if lock.allows(fd, mode) {
            self.keys.insert(fd, key);
            lock.holders.insert(fd, mode);
            lock.grant_waiters(&mut self.completed);
            return Ok(None);
        }
        if nonblocking {
            return Err(35); // EWOULDBLOCK.
        }
        self.keys.insert(fd, key);
        self.next += 1;
        lock.holders.remove(&fd);
        lock.waiters.push_back((fd, mode, self.next));
        lock.grant_waiters(&mut self.completed);
        Ok(Some(self.next))
    }

    pub(crate) fn close(&mut self, fd: u32) {
        let Some(key) = self.keys.remove(&fd) else {
            return;
        };
        if let Some(lock) = self.locks.get_mut(&key) {
            lock.holders.remove(&fd);
            lock.waiters.retain(|&(waiter, _, ticket)| {
                if fd == waiter {
                    self.completed.insert(ticket, Err(EBADF));
                }
                fd != waiter
            });
            lock.grant_waiters(&mut self.completed);
            if lock.empty() {
                self.locks.remove(&key);
            }
        }
    }

    pub(crate) fn result(&mut self, ticket: u64) -> Option<Result<u32, u32>> {
        self.completed.remove(&ticket)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_cancels_its_waiters_and_grants_the_next_lock() {
        let mut locks = Locks::default();
        let key = Key::Shared(1);
        assert_eq!(locks.flock(3, key, 1), Ok(None));
        assert_eq!(locks.flock(4, key, 2 | 4), Err(35));
        let cancelled = locks.flock(4, key, 2).unwrap().unwrap();
        let next = locks.flock(5, key, 2).unwrap().unwrap();
        assert_eq!(locks.result(next), None);
        locks.close(4);
        assert_eq!(locks.result(cancelled), Some(Err(EBADF)));
        locks.close(3);
        assert_eq!(locks.result(next), Some(Ok(0)));
        assert_eq!(locks.flock(6, key, 1 | 4), Err(35));
        assert_eq!(locks.flock(5, key, 8), Ok(None));
        assert_eq!(locks.flock(6, key, 1), Ok(None));
    }
}
