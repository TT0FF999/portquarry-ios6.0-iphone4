use super::{
    memory_entry::MemoryEntry, xpc, Mach, HEADER_SIZE, SEND_INVALID_DATA, SEND_INVALID_DEST,
    SEND_TIMED_OUT, TASK_PORT,
};
use crate::macho::word;
use crate::vm::Vm;
use pqcpu::mem::Memory;
use std::collections::{HashMap, VecDeque};

pub(crate) const GATEKEEPER: &[u8] = b"com.apple.PersistentURLTranslator.Gatekeeper";
const MAX_INLINE: usize = 16 * 1024;
const MAX_OUT_OF_LINE: usize = 32 * 1024 * 1024;
const MAX_PENDING_BYTES: usize = 64 * 1024 * 1024;
const MAX_CHANNELS: usize = 16;
const MAX_MESSAGES: usize = 64;
const INVALID_REPLY: u32 = 0x10000009;
const SEND_ONCE_DIED: u32 = 71;

enum Request {
    Connect(u32),
    Message {
        channel: u32,
        reply: Option<u32>,
        payload: Payload,
    },
}

enum Payload {
    Inline(Vec<u8>),
    OutOfLine(Vec<u8>),
    WithEntries(Vec<u8>, Vec<MemoryEntry>),
}

impl Payload {
    fn bytes(&self) -> usize {
        match self {
            Self::Inline(body) | Self::OutOfLine(body) => body.len(),
            Self::WithEntries(body, entries) => {
                body.len()
                    + entries
                        .iter()
                        .map(|entry| entry.size as usize)
                        .sum::<usize>()
            }
        }
    }
}

impl Request {
    fn channel(&self) -> u32 {
        match self {
            Self::Connect(channel) | Self::Message { channel, .. } => *channel,
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Self::Connect(_) => 0,
            Self::Message { payload, .. } => payload.bytes(),
        }
    }
}

pub(super) struct PhotoProxy {
    service: u32,
    channels: HashMap<u32, u32>,
    pending: VecDeque<Request>,
    replies_in_flight: usize,
}

impl PhotoProxy {
    pub(super) fn owns(&self, name: u32) -> bool {
        name == self.service || self.channels.contains_key(&name)
    }

    pub(super) fn remove_port(&mut self, name: u32) {
        self.channels
            .retain(|outgoing, incoming| *outgoing != name && *incoming != name);
    }
}

#[derive(Default)]
pub(crate) struct PhotoRelay {
    channels: HashMap<u32, (u32, u32)>,
    replies: HashMap<u32, u32>,
}

impl Mach {
    pub(crate) fn has_photo_requests(&self) -> bool {
        self.photo_proxy
            .as_ref()
            .is_some_and(|proxy| !proxy.pending.is_empty())
    }

    pub(crate) fn install_photo_proxy(&mut self) -> Option<()> {
        let service = self.allocate_name()?;
        self.services.insert(GATEKEEPER.to_vec(), service);
        self.photo_proxy = Some(PhotoProxy {
            service,
            channels: HashMap::new(),
            pending: VecDeque::new(),
            replies_in_flight: 0,
        });
        Some(())
    }

    pub(super) fn photo_proxy_message(
        &mut self,
        destination: u32,
        request: &[u8],
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<(), u32> {
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        if word(request, 16) != 0 {
            return Err(SEND_INVALID_DATA);
        }
        let proxy = self.photo_proxy.as_ref().unwrap();
        if proxy.pending.len() + proxy.replies_in_flight >= MAX_MESSAGES {
            return Err(SEND_TIMED_OUT);
        }
        let (bits, local, message) = (word(request, 0), word(request, 12), word(request, 20));
        let data = &request[HEADER_SIZE..];
        if destination == proxy.service {
            if (bits, local, message) != (0x80000013, 0, xpc::CONNECT) {
                return Err(SEND_INVALID_DATA);
            }
            if proxy.channels.len() >= MAX_CHANNELS {
                return Err(SEND_TIMED_OUT);
            }
            let (outgoing, incoming) = self.open_xpc_channel(data)?;
            let proxy = self.photo_proxy.as_mut().unwrap();
            proxy.channels.insert(outgoing, incoming);
            proxy.pending.push_back(Request::Connect(outgoing));
            return Ok(());
        }
        if message != xpc::MESSAGE || !matches!(bits & 0x7fffffff, 0x13 | 0x1513) {
            return Err(SEND_INVALID_DATA);
        }
        let reply = match (bits & 0x7fffffff, local) {
            (0x13, 0) => None,
            (0x1513, port) if self.replies.contains_key(&port) => Some(port),
            _ => return Err(INVALID_REPLY),
        };
        let queued = proxy.pending.iter().map(Request::bytes).sum::<usize>();
        let payload = if bits & 0x80000000 == 0 {
            if queued + data.len() > MAX_PENDING_BYTES || !dictionary(data, MAX_INLINE, true) {
                return Err(SEND_INVALID_DATA);
            }
            Payload::Inline(data.to_vec())
        } else if data.len() == 16 && data[15] == 1 {
            if word(data, 0) != 1 || data[15] != 1 || data[12] > 1 || data[13] > 1 {
                return Err(SEND_INVALID_DATA);
            }
            let size = word(data, 8) as usize;
            if !(20..=MAX_OUT_OF_LINE).contains(&size)
                || !size.is_multiple_of(4)
                || queued + size > MAX_PENDING_BYTES
            {
                return Err(SEND_INVALID_DATA);
            }
            let address = word(data, 4);
            let mut body = vec![0; size];
            if !memory.read_raw(address, &mut body) || !dictionary(&body, MAX_OUT_OF_LINE, false) {
                return Err(SEND_INVALID_DATA);
            }
            body.truncate(16 + word(&body, 12) as usize);
            if data[12] == 1 {
                vm.mach_deallocate(memory, u64::from(address), size as u64);
            }
            Payload::OutOfLine(body)
        } else {
            self.photo_memory_payload(data, queued)?
        };
        self.photo_proxy
            .as_mut()
            .unwrap()
            .pending
            .push_back(Request::Message {
                channel: destination,
                reply,
                payload,
            });
        Ok(())
    }

    fn photo_memory_payload(&mut self, data: &[u8], queued: usize) -> Result<Payload, u32> {
        if data.len() < 4 {
            return Err(SEND_INVALID_DATA);
        }
        let count = word(data, 0) as usize;
        if !(1..=8).contains(&count) || data.len() < 4 + 12 * count {
            return Err(SEND_INVALID_DATA);
        }
        let (descriptors, body) = data[4..].split_at(12 * count);
        if !dictionary(body, MAX_INLINE, true) {
            return Err(SEND_INVALID_DATA);
        }
        let mut names = Vec::with_capacity(count);
        let mut entries = Vec::with_capacity(count);
        let mut total = queued + body.len();
        for descriptor in descriptors.as_chunks::<12>().0 {
            let name = word(descriptor, 0);
            if descriptor[10..12] != [17, 0] || names.contains(&name) {
                return Err(SEND_INVALID_DATA);
            }
            let entry = self.memory_entry(name).ok_or(SEND_INVALID_DATA)?;
            total += entry.size as usize;
            if total > MAX_PENDING_BYTES {
                return Err(SEND_TIMED_OUT);
            }
            names.push(name);
            entries.push(entry.clone());
        }
        for name in names {
            self.deallocate_send(TASK_PORT, name);
        }
        Ok(Payload::WithEntries(body.to_vec(), entries))
    }

    fn room_for_photo_message(&self, name: u32) -> bool {
        self.replies
            .get(&name)
            .is_some_and(|port| port.messages.len() < port.queue_limit)
    }

    fn stamp_photo_message(&mut self, name: u32, from: u32) {
        if let Some(message) = self
            .replies
            .get_mut(&name)
            .and_then(|port| port.messages.back_mut())
        {
            message.sender_pid = Some(from);
        }
    }
}

impl PhotoRelay {
    pub(crate) fn exchange(
        &mut self,
        client: &mut Mach,
        daemon: &mut Mach,
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<(), u32> {
        let Some(listener) = daemon
            .services
            .get(GATEKEEPER)
            .copied()
            .filter(|port| daemon.replies.contains_key(port))
        else {
            return Err(SEND_INVALID_DEST);
        };
        let retired: Vec<_> = self
            .channels
            .keys()
            .copied()
            .filter(|channel| {
                !client
                    .photo_proxy
                    .as_ref()
                    .unwrap()
                    .channels
                    .contains_key(channel)
            })
            .collect();
        for channel in retired {
            if let Some((request, callback)) = self.channels.remove(&channel) {
                daemon.destroy_port(request, false);
                daemon.destroy_port(callback, false);
            }
        }

        while let Some(item) = client.photo_proxy.as_ref().unwrap().pending.front() {
            let channel = item.channel();
            let destination = match item {
                Request::Connect(_) => Some(listener),
                Request::Message { .. } => self.channels.get(&channel).map(|ports| ports.0),
            };
            if destination.is_some_and(|name| {
                !daemon.room_for_photo_message(name) && daemon.replies.contains_key(&name)
            }) {
                break;
            }
            let item = client
                .photo_proxy
                .as_mut()
                .unwrap()
                .pending
                .pop_front()
                .unwrap();
            match item {
                Request::Connect(_)
                    if client
                        .photo_proxy
                        .as_ref()
                        .unwrap()
                        .channels
                        .contains_key(&channel) =>
                {
                    let ports = daemon
                        .connect_guest_xpc(GATEKEEPER, memory, vm)?
                        .ok_or(SEND_INVALID_DEST)?;
                    daemon.stamp_photo_message(listener, client.pid);
                    self.channels.insert(channel, ports);
                }
                Request::Connect(_) => (),
                Request::Message { reply, payload, .. } => {
                    if let Some(reply) = reply {
                        if !client.replies.contains_key(&reply) {
                            continue;
                        }
                    }
                    if let Some(destination) =
                        destination.filter(|name| daemon.replies.contains_key(name))
                    {
                        let remote_reply = if reply.is_some() {
                            daemon.allocate_receive().ok_or(SEND_TIMED_OUT)?
                        } else {
                            0
                        };
                        match forward(daemon, memory, vm, destination, remote_reply, payload) {
                            Ok(()) => {
                                daemon.stamp_photo_message(destination, client.pid);
                                if let Some(reply) = reply {
                                    self.replies.insert(remote_reply, reply);
                                }
                            }
                            Err(_) => {
                                if let Some(reply) =
                                    reply.filter(|port| client.room_for_photo_message(*port))
                                {
                                    client.enqueue(
                                        reply,
                                        xpc::packet(reply, SEND_ONCE_DIED, 18, false, &[]),
                                    );
                                }
                                if remote_reply != 0 {
                                    daemon.destroy_port(remote_reply, false);
                                }
                            }
                        }
                    } else if let Some(reply) =
                        reply.filter(|port| client.room_for_photo_message(*port))
                    {
                        client.enqueue(reply, xpc::packet(reply, SEND_ONCE_DIED, 18, false, &[]));
                    }
                }
            }
        }

        let replies: Vec<_> = self.replies.iter().map(|(&from, &to)| (from, to)).collect();
        for (from, to) in replies {
            if !client.replies.contains_key(&to) {
                daemon.destroy_port(from, false);
                self.replies.remove(&from);
            } else if client.room_for_photo_message(to) {
                if let Some(packet) = daemon.take_service_reply(from) {
                    let data = &packet[HEADER_SIZE..];
                    if word(&packet, 0) == 0x1200
                        && word(&packet, 20) == xpc::REPLY
                        && dictionary(data, MAX_INLINE, true)
                    {
                        client.enqueue_guest(to, xpc::packet(to, xpc::REPLY, 18, false, data));
                        client.stamp_photo_message(to, daemon.pid);
                    } else {
                        client.enqueue(to, xpc::packet(to, SEND_ONCE_DIED, 18, false, &[]));
                    }
                    self.replies.remove(&from);
                }
            }
        }
        for (&channel, &(_, callback)) in &self.channels {
            let Some(&incoming) = client.photo_proxy.as_ref().unwrap().channels.get(&channel)
            else {
                continue;
            };
            while client.room_for_photo_message(incoming) {
                let Some(message) = daemon.replies.get_mut(&callback).and_then(|port| {
                    let message = port.messages.pop_front()?;
                    port.sequence = port.sequence.wrapping_add(1);
                    Some(message)
                }) else {
                    break;
                };
                daemon.notify_send_possible(callback);
                let packet = message.bytes;
                let data = &packet[HEADER_SIZE..];
                if word(&packet, 0) == 0x1100
                    && word(&packet, 20) == xpc::MESSAGE
                    && dictionary(data, MAX_INLINE, true)
                {
                    client.enqueue_guest(
                        incoming,
                        xpc::packet(incoming, xpc::MESSAGE, 17, false, data),
                    );
                    client.stamp_photo_message(incoming, daemon.pid);
                }
            }
        }
        client.photo_proxy.as_mut().unwrap().replies_in_flight = self.replies.len();
        Ok(())
    }
}

fn dictionary(body: &[u8], maximum: usize, exact: bool) -> bool {
    if !(20..=maximum).contains(&body.len()) || !body.len().is_multiple_of(4) {
        return false;
    }
    let declared = word(body, 12) as usize;
    word(body, 0) == xpc::MAGIC
        && word(body, 4) == xpc::VERSION
        && word(body, 8) == xpc::DICTIONARY
        && (4..=body.len() - 16).contains(&declared)
        && (!exact || declared == body.len() - 16)
        && word(body, 16) as usize <= (declared - 4) / 8
}

fn forward(
    daemon: &mut Mach,
    memory: &mut Memory,
    vm: &mut Vm,
    destination: u32,
    reply: u32,
    payload: Payload,
) -> Result<(), u32> {
    let mut mapped = None;
    let mut names = Vec::new();
    let (complex, payload) = match payload {
        Payload::Inline(body) => (0, body),
        Payload::OutOfLine(body) => {
            let size = body.len() as u32;
            let address = vm.allocate(memory, size, 3)?;
            if !memory.write_raw(address, &body) {
                let _ = vm.deallocate(memory, address, size);
                return Err(SEND_INVALID_DATA);
            }
            let transfer: Vec<_> = [1, address, size, 0x01000101]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            mapped = Some((address, size));
            (0x80000000, transfer)
        }
        Payload::WithEntries(body, entries) => {
            let mut transfer = Vec::from((entries.len() as u32).to_le_bytes());
            for entry in entries {
                let name = match daemon.register_memory_entry(entry) {
                    Ok(name) => name,
                    Err(error) => {
                        for name in names {
                            daemon.deallocate_send(TASK_PORT, name);
                        }
                        return Err(error);
                    }
                };
                names.push(name);
                transfer.extend(name.to_le_bytes());
                transfer.extend([0, 0, 0, 0, 0, 0, 17, 0]);
            }
            transfer.extend(body);
            (0x80000000, transfer)
        }
    };
    let bits = if reply == 0 { 0x13 } else { 0x1513 };
    let mut packet: Vec<_> = [
        bits | complex,
        (HEADER_SIZE + payload.len()) as u32,
        destination,
        reply,
        0,
        xpc::MESSAGE,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();
    packet.extend(payload);
    let sent = daemon.send_local(&packet, memory, vm);
    if sent.is_err() {
        if let Some((address, size)) = mapped {
            let _ = vm.deallocate(memory, address, size);
        }
        for name in names {
            daemon.deallocate_send(TASK_PORT, name);
        }
    }
    sent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn photo_memory_entries_move_to_the_daemon_and_outlive_the_clients_mapping() {
        let source = 0x4000u32;
        let mut memory = Memory::new();
        assert!(memory.map(source, 4096, 3));
        assert!(memory.write_raw(source + 32, b"image-data"));
        let mut client = Mach::new(true);
        let mut request = Vec::new();
        super::super::append_port(&mut request, 0, 19);
        request.extend(super::super::NDR);
        request.extend(10u64.to_le_bytes());
        request.extend(u64::from(source + 32).to_le_bytes());
        request.extend(1u32.to_le_bytes());
        let (port, size) = client
            .make_memory_entry(&request, &memory)
            .unwrap()
            .unwrap();
        assert_eq!(size, 4096);
        assert!(memory.unmap(source, 4096));

        let dictionary = xpc::message(&[]);
        let payload = |ports: &[u32]| {
            let mut message = Vec::from((ports.len() as u32).to_le_bytes());
            for port in ports {
                message.extend(port.to_le_bytes());
                message.extend([0, 0, 0, 0, 0, 0, 17, 0]);
            }
            message.extend(&dictionary);
            message
        };
        assert!(matches!(
            client.photo_memory_payload(&payload(&[port, port]), 0),
            Err(SEND_INVALID_DATA)
        ));
        assert!(client.memory_entry(port).is_some());
        let transfer = client.photo_memory_payload(&payload(&[port]), 0).unwrap();
        assert!(client.memory_entry(port).is_none());

        let mut daemon = Mach::new(true);
        let destination = daemon.allocate_receive().unwrap();
        daemon.issue_send(destination);
        let mut memory = Memory::new();
        let mut vm = Vm::default();
        forward(&mut daemon, &mut memory, &mut vm, destination, 0, transfer).unwrap();
        let packet = &daemon.replies[&destination].messages[0].bytes;
        assert_eq!(word(packet, 0), 0x80001100);
        assert_eq!(word(packet, 24), 1);
        assert_eq!(&packet[40..], &dictionary);
        let received = word(packet, 28);
        let entry = daemon.memory_entry(received).unwrap();
        let shared = entry
            .map(&mut memory, &mut vm, [0, size, 0], [1, 3, 3], 0, false)
            .unwrap();
        let copy = entry
            .map(&mut memory, &mut vm, [0, size, 0], [1, 1, 1], 0, true)
            .unwrap();
        assert_eq!(daemon.deallocate_send(TASK_PORT, received), 0);
        assert!(daemon.memory_entry(received).is_none());
        assert!(memory.write_raw(shared + 32, b"new"));
        let mut bytes = [0; 10];
        assert!(memory.read_raw(copy + 32, &mut bytes));
        assert_eq!(&bytes, b"image-data");
    }
}
