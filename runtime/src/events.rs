use crate::bsd::{EBADF, EFAULT, EINVAL, ENOENT, ENOTSUP};
use crate::mach::{Mach, EVENT_RECEIVE_OPTIONS, RECEIVE};
use crate::macho::word;
use pqcpu::mem::Memory;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const ADD: u16 = 0x0001;
const DELETE: u16 = 0x0002;
const ENABLE: u16 = 0x0004;
const DISABLE: u16 = 0x0008;
const ONESHOT: u16 = 0x0010;
const CLEAR: u16 = 0x0020;
const RECEIPT: u16 = 0x0040;
const DISPATCH: u16 = 0x0080;
const ERROR: u16 = 0x4000;
const EOF: u16 = 0x8000;
const READ_FILTER: i16 = -1;
const WRITE_FILTER: i16 = -2;
const USER_FILTER: i16 = -10;
const MACH_FILTER: i16 = -8;
const NOTE_TRIGGER: u32 = 0x01000000;
const USER_FLAGS: u32 = 0x00ffffff;
const MAX_EVENTS: u32 = 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct EventWait {
    pub(crate) descriptor: u32,
    pub(crate) output: u32,
    pub(crate) count: u32,
    pub(crate) deadline: Option<Instant>,
    pub(crate) watches_descriptors: bool,
}

pub(crate) enum Outcome {
    Ready(u32),
    Wait(EventWait),
}

#[derive(Clone, Copy)]
struct Event {
    ident: u64,
    filter: i16,
    flags: u16,
    fflags: u32,
    data: i64,
    user: u64,
    extensions: [u64; 2],
}

impl Event {
    fn read(bytes: &[u8], wide: bool) -> Self {
        let long = |index| u64::from_le_bytes(bytes[index..index + 8].try_into().unwrap());
        let index = if wide { 8 } else { 4 };
        let control = word(bytes, index);
        Self {
            ident: if wide {
                long(0)
            } else {
                u64::from(word(bytes, 0))
            },
            filter: control as i16,
            flags: ((control >> 16) as u16) & 0x0fff,
            fflags: word(bytes, index + 4),
            data: if wide {
                long(16) as i64
            } else {
                i64::from(word(bytes, 12) as i32)
            },
            user: if wide {
                long(24)
            } else {
                u64::from(word(bytes, 16))
            },
            extensions: if wide { [long(32), long(40)] } else { [0; 2] },
        }
    }

    fn write(self, memory: &mut Memory, address: u32, index: u32, wide: bool) -> Result<(), u32> {
        let size = layout_size(wide) as u32;
        let pointer = address.checked_add(index * size).ok_or(EFAULT)?;
        let mut output = Vec::with_capacity(size as usize);
        output.extend(&self.ident.to_le_bytes()[..if wide { 8 } else { 4 }]);
        output.extend(self.filter.to_le_bytes());
        output.extend(self.flags.to_le_bytes());
        output.extend(self.fflags.to_le_bytes());
        output.extend(&self.data.to_le_bytes()[..if wide { 8 } else { 4 }]);
        output.extend(&self.user.to_le_bytes()[..if wide { 8 } else { 4 }]);
        if wide {
            for extension in self.extensions {
                output.extend(extension.to_le_bytes());
            }
        }
        if !memory.write_raw(pointer, &output) {
            return Err(EFAULT);
        }
        Ok(())
    }
}

struct UserEvent {
    registered: Event,
    enabled: bool,
    pending: bool,
}

struct MachEvent {
    registered: Event,
    enabled: bool,
    delivered: Option<u64>,
}

struct DescriptorEvent {
    registered: Event,
    enabled: bool,
    delivered: Option<(i64, bool)>,
}

type Inspection = Result<Option<(i64, bool)>, u32>;

#[derive(Default)]
pub(crate) struct Queue {
    wide: Option<bool>,
    users: BTreeMap<u64, UserEvent>,
    ports: BTreeMap<u32, MachEvent>,
    descriptors: BTreeMap<(u32, i16), DescriptorEvent>,
}

impl Queue {
    pub(crate) fn submit(
        &mut self,
        descriptor: u32,
        memory: &mut Memory,
        mach: &mut Mach,
        [changes, change_count, output, count, timeout]: [u32; 5],
        wide: bool,
        inspect: impl Fn(u32, bool) -> Inspection,
    ) -> Result<Outcome, u32> {
        if change_count > MAX_EVENTS
            || count > MAX_EVENTS
            || self.wide.is_some_and(|previous| previous != wide)
        {
            return Err(EINVAL);
        }
        if (change_count != 0 && changes == 0) || (count != 0 && output == 0) {
            return Err(EFAULT);
        }
        let duration = if timeout == 0 {
            None
        } else {
            let mut time = [0; 8];
            if !memory.read_raw(timeout, &mut time) {
                return Err(EFAULT);
            }
            let (seconds, nanos) = (word(&time, 0), word(&time, 4));
            if seconds > i32::MAX as u32 || nanos >= 1_000_000_000 {
                return Err(EINVAL);
            }
            Some(Duration::new(u64::from(seconds), nanos))
        };
        let deadline = duration
            .map(|duration| Instant::now().checked_add(duration).ok_or(EINVAL))
            .transpose()?;
        self.wide = Some(wide);
        let size = layout_size(wide);
        let mut input = vec![0; size * change_count as usize];
        if !memory.read_raw(changes, &mut input) {
            return Err(EFAULT);
        }
        let mut results = 0;
        for raw in input.chunks_exact(size) {
            let event = Event::read(raw, wide);
            let result = match event.filter {
                MACH_FILTER => self.change_port(mach, event, wide),
                READ_FILTER | WRITE_FILTER => self.change_descriptor(event, &inspect),
                _ => self.change(event),
            };
            if (result.is_err() || event.flags & RECEIPT != 0) && results < count {
                Event {
                    flags: ERROR,
                    data: i64::from(result.err().unwrap_or(0)),
                    ..event
                }
                .write(memory, output, results, wide)?;
                results += 1;
            } else {
                result?;
            }
        }
        if results != 0 || count == 0 {
            return Ok(Outcome::Ready(results));
        }
        let ready = self.poll(memory, mach, output, count, inspect)?;
        if ready != 0 || duration == Some(Duration::ZERO) {
            Ok(Outcome::Ready(ready))
        } else {
            Ok(Outcome::Wait(EventWait {
                descriptor,
                output,
                count,
                deadline,
                watches_descriptors: self.descriptors.values().any(|watch| watch.enabled),
            }))
        }
    }

    pub(crate) fn remove_descriptor(&mut self, descriptor: u32) {
        self.descriptors.remove(&(descriptor, READ_FILTER));
        self.descriptors.remove(&(descriptor, WRITE_FILTER));
    }

    fn change_descriptor(
        &mut self,
        mut event: Event,
        inspect: &impl Fn(u32, bool) -> Inspection,
    ) -> Result<(), u32> {
        let descriptor = u32::try_from(event.ident).map_err(|_| EBADF)?;
        let key = (descriptor, event.filter);
        if event.flags & DELETE != 0 {
            return self.descriptors.remove(&key).map(|_| ()).ok_or(ENOENT);
        }
        if event.fflags != 0 || event.extensions != [0; 2] {
            return Err(EINVAL);
        }
        if event.flags & ADD != 0 {
            inspect(descriptor, event.filter == READ_FILTER)?;
            let enabled = event.flags & DISABLE == 0;
            event.flags &= CLEAR | ONESHOT | DISPATCH;
            self.descriptors.insert(
                key,
                DescriptorEvent {
                    registered: event,
                    enabled,
                    delivered: None,
                },
            );
            return Ok(());
        }
        let watch = self.descriptors.get_mut(&key).ok_or(ENOENT)?;
        if event.flags & ENABLE != 0 {
            watch.enabled = true;
            watch.delivered = None;
        }
        if event.flags & DISABLE != 0 {
            watch.enabled = false;
        }
        Ok(())
    }

    fn change(&mut self, event: Event) -> Result<(), u32> {
        if event.filter != USER_FILTER {
            return Err(ENOTSUP);
        }
        if event.extensions != [0; 2] {
            return Err(EINVAL);
        }
        if event.flags & DELETE != 0 {
            return self.users.remove(&event.ident).map(|_| ()).ok_or(ENOENT);
        }
        if event.flags & ADD != 0 {
            self.users
                .entry(event.ident)
                .and_modify(|user| {
                    let fflags = user.registered.fflags;
                    user.registered = Event { fflags, ..event };
                })
                .or_insert(UserEvent {
                    registered: Event { fflags: 0, ..event },
                    enabled: true,
                    pending: false,
                });
        }
        let user = self.users.get_mut(&event.ident).ok_or(ENOENT)?;
        if event.flags & ENABLE != 0 {
            user.enabled = true;
        }
        if event.flags & DISABLE != 0 {
            user.enabled = false;
        }
        let flags = event.fflags & USER_FLAGS;
        match event.fflags & 0xc0000000 {
            0x40000000 => user.registered.fflags &= flags, // NOTE_FFAND.
            0x80000000 => user.registered.fflags |= flags, // NOTE_FFOR.
            0xc0000000 => user.registered.fflags = flags,  // NOTE_FFCOPY.
            _ => {}
        }
        user.pending |= event.fflags & NOTE_TRIGGER != 0;
        Ok(())
    }

    fn change_port(&mut self, mach: &Mach, mut event: Event, wide: bool) -> Result<(), u32> {
        let name = u32::try_from(event.ident).map_err(|_| ENOENT)?;
        if event.flags & DELETE != 0 {
            return self.ports.remove(&name).map(|_| ()).ok_or(ENOENT);
        }
        if event.flags & ADD != 0 {
            if !mach.has_port_set(name) {
                return Err(ENOENT);
            }
            if event.fflags == 0 {
                if event.extensions != [0; 2] {
                    return Err(EINVAL);
                }
            } else if !wide
                || event.fflags & !EVENT_RECEIVE_OPTIONS != 0
                || event.fflags & RECEIVE == 0
                || event
                    .extensions
                    .iter()
                    .any(|value| *value == 0 || *value > u64::from(u32::MAX))
            {
                return Err(EINVAL);
            }
            let flags = event.flags;
            event.flags &= CLEAR | ONESHOT | DISPATCH;
            self.ports.insert(
                name,
                MachEvent {
                    registered: event,
                    enabled: flags & DISABLE == 0,
                    delivered: None,
                },
            );
            return Ok(());
        }
        let port = self.ports.get_mut(&name).ok_or(ENOENT)?;
        if event.fflags != 0 || event.extensions != [0; 2] {
            return Err(EINVAL);
        }
        if event.flags & ENABLE != 0 {
            port.enabled = true;
        }
        if event.flags & DISABLE != 0 {
            port.enabled = false;
        }
        Ok(())
    }

    pub(crate) fn poll(
        &mut self,
        memory: &mut Memory,
        mach: &mut Mach,
        output: u32,
        count: u32,
        inspect: impl Fn(u32, bool) -> Inspection,
    ) -> Result<u32, u32> {
        let mut ready = 0;
        let wide = self.wide.unwrap_or(false);
        let users: Vec<_> = self
            .users
            .iter()
            .filter(|(_, user)| user.enabled && user.pending)
            .take(count as usize)
            .map(|(&id, user)| (id, user.registered))
            .collect();
        for (id, mut event) in users {
            event.flags &= !(ENABLE | DISABLE | RECEIPT);
            event.write(memory, output, ready, wide)?;
            ready += 1;
            if event.flags & ONESHOT != 0 {
                self.users.remove(&id);
            } else {
                let user = self.users.get_mut(&id).unwrap();
                if event.flags & CLEAR != 0 {
                    user.pending = false;
                }
                if event.flags & DISPATCH != 0 {
                    user.enabled = false;
                }
            }
        }
        let mut error = None;
        self.ports.retain(|&name, port| {
            if !mach.has_port_set(name) {
                return false;
            }
            if !port.enabled || ready == count || error.is_some() {
                return true;
            }
            let Some((arrival, member)) = mach.port_set_event(name) else {
                return true;
            };
            let mut event = port.registered;
            if event.flags & CLEAR != 0 && port.delivered == Some(arrival) {
                return true;
            }
            event.data = i64::from(member);
            if event.fflags != 0 {
                let [address, length] = event.extensions.map(|value| value as u32);
                let (status, size) =
                    mach.receive_event((name, member), (address, length), event.fflags, memory);
                event.fflags = status;
                event.data = 0;
                event.extensions[1] = u64::from(size);
            }
            if let Err(errno) = event.write(memory, output, ready, wide) {
                error = Some(errno);
                return true;
            }
            ready += 1;
            port.delivered = Some(arrival);
            if event.flags & DISPATCH != 0 {
                port.enabled = false;
            }
            event.flags & ONESHOT == 0
        });
        if let Some(error) = error {
            return Err(error);
        }
        self.descriptors.retain(|&(descriptor, filter), watch| {
            if !watch.enabled || ready == count || error.is_some() {
                return true;
            }
            let observation = match inspect(descriptor, filter == READ_FILTER) {
                Ok(observation) => observation,
                Err(EBADF) => return false,
                Err(errno) => {
                    error = Some(errno);
                    return true;
                }
            };
            let Some((size, eof)) = observation else {
                watch.delivered = None;
                return true;
            };
            let mut event = watch.registered;
            if event.flags & CLEAR != 0 && watch.delivered == observation {
                return true;
            }
            event.data = size;
            if eof {
                event.flags |= EOF;
            }
            if let Err(errno) = event.write(memory, output, ready, wide) {
                error = Some(errno);
                return true;
            }
            ready += 1;
            watch.delivered = observation;
            if event.flags & DISPATCH != 0 {
                watch.enabled = false;
            }
            event.flags & ONESHOT == 0
        });
        if let Some(error) = error {
            return Err(error);
        }
        Ok(ready)
    }
}

fn layout_size(wide: bool) -> usize {
    if wide {
        48
    } else {
        20
    }
}
