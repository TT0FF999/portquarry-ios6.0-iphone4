//! Carries Mach messages between two guest processes, such as an app and the daemon it uses.
//!
//! Each process gets stand-in receive ports for the ports of the other one. The bridge drains
//! the stand-ins and delivers every message to the real port on the other side. Reply ports
//! and port rights in the message get stand-ins of their own, and out-of-line memory is copied.

use super::{Mach, HEADER_SIZE, SEND_INVALID_DATA, SEND_INVALID_DEST, SEND_TIMED_OUT};
use crate::macho::word;
use crate::vm::Vm;
use pqcpu::mem::Memory;
use std::collections::HashMap;

const COMPLEX: u32 = 0x8000_0000;
const DESCRIPTOR_SIZE: usize = 12;
const MAX_DESCRIPTORS: usize = 64;
const MAX_OUT_OF_LINE: usize = 64 * 1024 * 1024;
const MAX_STAND_INS: usize = 4096;

#[derive(Clone, Copy)]
struct StandIn {
    target: u32,
    once: bool,
}

/// The stand-ins in one process, keyed by their port name there.
#[derive(Default)]
struct Side {
    stand_ins: HashMap<u32, StandIn>,
    reusable: HashMap<u32, u32>,
}

impl Side {
    fn insert(&mut self, port: u32, target: u32, once: bool) {
        self.stand_ins.insert(port, StandIn { target, once });
        if !once {
            self.reusable.insert(target, port);
        }
    }

    fn remove(&mut self, port: u32) {
        if let Some(stand_in) = self.stand_ins.remove(&port) {
            if self.reusable.get(&stand_in.target) == Some(&port) {
                self.reusable.remove(&stand_in.target);
            }
        }
    }
}

pub(crate) struct Bridge {
    service: Vec<u8>,
    /// The client's stand-in for the service, linked once the daemon checks in.
    service_port: u32,
    client: Side,
    daemon: Side,
}

pub(crate) struct Process<'a> {
    pub(crate) mach: &'a mut Mach,
    pub(crate) memory: &'a mut Memory,
    pub(crate) vm: &'a mut Vm,
}

impl Mach {
    /// Registers a stand-in for a daemon's service, so that lookups succeed before it runs.
    pub(crate) fn install_bridged_service(&mut self, service: &[u8]) -> Option<Bridge> {
        let port = self.allocate_receive()?;
        self.services.insert(service.to_vec(), port);
        Some(Bridge {
            service: service.to_vec(),
            service_port: port,
            client: Side::default(),
            daemon: Side::default(),
        })
    }

    fn take_message(&mut self, port: u32) -> Option<Vec<u8>> {
        let queue = self.replies.get_mut(&port)?;
        let message = queue.messages.pop_front()?;
        queue.sequence = queue.sequence.wrapping_add(1);
        self.notify_send_possible(port);
        Some(message.bytes)
    }

    fn has_room(&self, port: u32) -> bool {
        self.replies
            .get(&port)
            .is_some_and(|queue| queue.messages.len() < queue.queue_limit)
    }
}

impl Bridge {
    /// Whether the client has sent the daemon anything yet.
    pub(crate) fn client_waiting(&self, client: &Mach) -> bool {
        client
            .replies
            .get(&self.service_port)
            .is_some_and(|queue| !queue.messages.is_empty())
            || self.client.stand_ins.keys().any(|port| {
                client
                    .replies
                    .get(port)
                    .is_some_and(|queue| !queue.messages.is_empty())
            })
    }

    /// Moves every waiting message across. Returns whether any message moved.
    pub(crate) fn exchange(&mut self, client: Process<'_>, daemon: Process<'_>) -> bool {
        if !self.client.stand_ins.contains_key(&self.service_port) {
            let Some(&listener) = daemon.mach.services.get(&self.service) else {
                return false;
            };
            if !daemon.mach.replies.contains_key(&listener) {
                return false;
            }
            self.client.insert(self.service_port, listener, false);
        }
        let (mut client, mut daemon) = (client, daemon);
        let up = pass(&mut client, &mut self.client, &mut daemon, &mut self.daemon);
        let down = pass(&mut daemon, &mut self.daemon, &mut client, &mut self.client);
        up || down
    }
}

fn pass(
    from: &mut Process<'_>,
    from_side: &mut Side,
    to: &mut Process<'_>,
    to_side: &mut Side,
) -> bool {
    let mut moved = false;
    let ports: Vec<_> = from_side.stand_ins.keys().copied().collect();
    for port in ports {
        loop {
            let Some(stand_in) = from_side.stand_ins.get(&port).copied() else {
                break;
            };
            if !from.mach.replies.contains_key(&port) {
                from_side.remove(port);
                break;
            }
            if !to.mach.replies.contains_key(&stand_in.target) {
                // The real port is gone. Drop what was sent to its stand-in.
                while let Some(message) = from.mach.take_message(port) {
                    release(from, &message);
                }
                from.mach.destroy_port(port, false);
                from_side.remove(port);
                break;
            }
            if !to.mach.has_room(stand_in.target) {
                break;
            }
            let Some(message) = from.mach.take_message(port) else {
                break;
            };
            moved = true;
            if deliver(from, from_side, to, to_side, stand_in.target, &message).is_err() {
                release(from, &message);
            }
            if stand_in.once {
                from.mach.destroy_port(port, false);
                from_side.remove(port);
                break;
            }
        }
    }
    moved
}

/// Delivers one message, received on a stand-in in `from`, to `target` in `to`.
fn deliver(
    from: &mut Process<'_>,
    from_side: &mut Side,
    to: &mut Process<'_>,
    to_side: &mut Side,
    target: u32,
    message: &[u8],
) -> Result<(), u32> {
    if message.len() < HEADER_SIZE {
        return Err(SEND_INVALID_DATA);
    }
    let bits = word(message, 0);
    let complex = bits & COMPLEX;
    let reply = word(message, 8);
    let reply_right = bits as u8;
    let mut packet = message.to_vec();
    let mut staged = Vec::new();
    let result = (|| {
        let local = if reply == 0 {
            0
        } else {
            let (real, once) =
                taken_right(from.mach, reply, reply_right).ok_or(SEND_INVALID_DATA)?;
            right_in(to, to_side, from_side, real, once)?
        };
        if complex != 0 {
            let body = &mut packet[HEADER_SIZE..];
            let count = body.get(..4).map_or(0, |count| word(count, 0) as usize);
            if count > MAX_DESCRIPTORS || 4 + count * DESCRIPTOR_SIZE > body.len() {
                return Err(SEND_INVALID_DATA);
            }
            let mut total = 0;
            for slot in body[4..4 + count * DESCRIPTOR_SIZE]
                .as_chunks_mut::<DESCRIPTOR_SIZE>()
                .0
            {
                let name = word(slot, 0);
                if slot[11] == 0 {
                    let disposition = slot[10];
                    let moved = if name == 0 || disposition == 16 {
                        // Receive rights stay in the process that holds them.
                        0
                    } else {
                        let (real, once) =
                            taken_right(from.mach, name, disposition).ok_or(SEND_INVALID_DATA)?;
                        right_in(to, to_side, from_side, real, once)?
                    };
                    slot.fill(0);
                    slot[..4].copy_from_slice(&moved.to_le_bytes());
                    slot[10] = if moved == 0 || disposition == 18 {
                        21
                    } else {
                        20
                    };
                } else {
                    let length = word(slot, 4) as usize;
                    total += length;
                    if total > MAX_OUT_OF_LINE {
                        return Err(SEND_INVALID_DATA);
                    }
                    let mut bytes = vec![0; length];
                    if length != 0 && !from.memory.read_raw(name, &mut bytes) {
                        return Err(SEND_INVALID_DATA);
                    }
                    let copy = if length == 0 {
                        0
                    } else {
                        let address = to.vm.allocate(to.memory, length as u32, 3)?;
                        staged.push((address, length as u32));
                        if !to.memory.write_raw(address, &bytes) {
                            return Err(SEND_INVALID_DATA);
                        }
                        address
                    };
                    slot[..4].copy_from_slice(&copy.to_le_bytes());
                    // The receiver's copy is freed from the staging area as it's sent.
                    slot[8] = u8::from(length != 0);
                }
            }
        }
        to.mach.issue_send(target);
        let header = [
            complex | if local == 0 { 0 } else { 21 << 8 } | 17,
            packet.len() as u32,
            target,
            local,
            0,
            word(message, 20),
        ];
        for (field, slot) in header.into_iter().zip(packet.as_chunks_mut::<4>().0) {
            *slot = field.to_le_bytes();
        }
        let sent = to.mach.send_local(&packet, to.memory, to.vm);
        if sent.is_err() {
            to.mach.deallocate_send(super::TASK_PORT, target);
        } else if let Some(queued) = to
            .mach
            .replies
            .get_mut(&target)
            .and_then(|queue| queue.messages.back_mut())
        {
            queued.sender_pid = Some(from.mach.pid);
        }
        sent
    })();
    if result.is_err() {
        for (address, length) in staged {
            let _ = to.vm.deallocate(to.memory, address, length);
        }
    } else {
        release_memory(from, message);
    }
    result
}

/// The port a received right refers to, consuming a send-once name.
fn taken_right(mach: &mut Mach, name: u32, disposition: u8) -> Option<(u32, bool)> {
    match disposition {
        18 => mach
            .send_once
            .remove(&name)
            .map(|receiver| (receiver, true)),
        17 => mach.send_rights.contains_key(&name).then(|| {
            mach.deallocate_send(super::TASK_PORT, name);
            (name, false)
        }),
        _ => None,
    }
}

/// A port in `to` that reaches `real` in the other process.
fn right_in(
    to: &mut Process<'_>,
    to_side: &mut Side,
    from_side: &Side,
    real: u32,
    once: bool,
) -> Result<u32, u32> {
    // A stand-in going back home becomes the real port again.
    if let Some(stand_in) = from_side.stand_ins.get(&real) {
        return if to.mach.replies.contains_key(&stand_in.target) {
            Ok(stand_in.target)
        } else {
            Err(SEND_INVALID_DEST)
        };
    }
    if !once {
        if let Some(&port) = to_side.reusable.get(&real) {
            if to.mach.replies.contains_key(&port) {
                return Ok(port);
            }
        }
    }
    if to_side.stand_ins.len() >= MAX_STAND_INS {
        return Err(SEND_TIMED_OUT);
    }
    let port = to.mach.allocate_receive().ok_or(SEND_TIMED_OUT)?;
    to_side.insert(port, real, once);
    Ok(port)
}

/// Frees what an undeliverable message carried.
fn release(from: &mut Process<'_>, message: &[u8]) {
    if message.len() >= HEADER_SIZE {
        let reply = word(message, 8);
        if reply != 0 && message[0] == 18 {
            from.mach.send_once.remove(&reply);
        }
    }
    release_memory(from, message);
}

fn release_memory(from: &mut Process<'_>, message: &[u8]) {
    if message.len() < HEADER_SIZE + 4 || word(message, 0) & COMPLEX == 0 {
        return;
    }
    let body = &message[HEADER_SIZE..];
    let count = (word(body, 0) as usize).min((body.len() - 4) / DESCRIPTOR_SIZE);
    for slot in body[4..4 + count * DESCRIPTOR_SIZE]
        .as_chunks::<DESCRIPTOR_SIZE>()
        .0
    {
        let (address, length) = (word(slot, 0), word(slot, 4));
        if slot[11] != 0 && length != 0 {
            from.vm
                .mach_deallocate(from.memory, u64::from(address), u64::from(length));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(fields: &[u32]) -> Vec<u8> {
        fields.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    #[test]
    fn a_request_reaches_the_daemon_and_its_reply_comes_back() {
        let (mut app, mut app_memory, mut app_vm) = (Mach::new(true), Memory::new(), Vm::default());
        let (mut daemon, mut daemon_memory, mut daemon_vm) =
            (Mach::new(true), Memory::new(), Vm::default());
        let mut bridge = app.install_bridged_service(b"com.example.service").unwrap();
        let listener = daemon.allocate_receive().unwrap();
        daemon
            .services
            .insert(b"com.example.service".to_vec(), listener);

        // The app sends a request with a reply port and a callback port.
        let service = bridge.service_port;
        app.issue_send(service);
        let reply = app.allocate_receive().unwrap();
        let callback = app.allocate_receive().unwrap();
        let address = 0x1000;
        assert!(app_memory.map(address, 0x1000, 3));
        assert!(app_memory.write_raw(address, b"query"));
        let request = packet(&[
            COMPLEX | 0x1513,
            52,
            service,
            reply,
            0,
            500,
            2,
            callback,
            0,
            0x0014_0000,
            address,
            5,
            0x0100_0001,
        ]);
        app.send(&request, &mut app_memory, &mut app_vm, |_| None)
            .unwrap();
        assert!(bridge.client_waiting(&app));
        let moved = bridge.exchange(
            Process {
                mach: &mut app,
                memory: &mut app_memory,
                vm: &mut app_vm,
            },
            Process {
                mach: &mut daemon,
                memory: &mut daemon_memory,
                vm: &mut daemon_vm,
            },
        );
        assert!(moved);

        let received = daemon.take_message(listener).unwrap();
        assert_eq!(word(&received, 20), 500);
        assert_eq!(word(&received, 0), COMPLEX | 0x1112);
        let daemon_reply = word(&received, 8);
        let daemon_callback = word(&received, 28);
        let mut query = [0; 5];
        assert!(daemon_memory.read_raw(word(&received, 40), &mut query));
        assert_eq!(&query, b"query");

        // The daemon answers on the reply port and later writes to the callback port.
        let answer = packet(&[0x12, 28, daemon_reply, 0, 0, 600, 7]);
        daemon
            .send(&answer, &mut daemon_memory, &mut daemon_vm, |_| None)
            .unwrap();
        let notice = packet(&[0x13, 24, daemon_callback, 0, 0, 700]);
        daemon
            .send(&notice, &mut daemon_memory, &mut daemon_vm, |_| None)
            .unwrap();
        bridge.exchange(
            Process {
                mach: &mut app,
                memory: &mut app_memory,
                vm: &mut app_vm,
            },
            Process {
                mach: &mut daemon,
                memory: &mut daemon_memory,
                vm: &mut daemon_vm,
            },
        );
        let answer = app.take_message(reply).unwrap();
        assert_eq!(word(&answer, 20), 600);
        assert_eq!(word(&answer, 24), 7);
        assert_eq!(word(&app.take_message(callback).unwrap(), 20), 700);
        // The reply stand-in was used once and is gone.
        assert!(!daemon.replies.contains_key(&daemon_reply));
        assert!(daemon.replies.contains_key(&daemon_callback));
    }
}
