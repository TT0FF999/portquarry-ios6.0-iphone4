use super::{
    Mach, HEADER_SIZE, KERN_INVALID_ARGUMENT, KERN_INVALID_NAME, KERN_RESOURCE_SHORTAGE, NDR,
    SEND_INVALID_DATA,
};
use crate::macho::word;
use std::collections::HashMap;

const INVALID_RIGHT: u32 = 17;
const PORT_DELETED: u32 = 65;
const SEND_POSSIBLE: u32 = 66;
const NO_SENDERS: u32 = 70;
const DEAD_NAME: u32 = 72;

#[derive(Default)]
pub(super) struct Requests(HashMap<(u32, u32), (u32, u32)>);

impl Mach {
    pub(super) fn request_port_notification(
        &mut self,
        data: &[u8],
    ) -> Result<Result<u32, u32>, u32> {
        if data.len() != 36 || word(data, 0) != 1 || data[15] != 0 || data[16..24] != NDR {
            return Err(SEND_INVALID_DATA);
        }
        let (name, kind, sync) = (word(data, 24), word(data, 28), word(data, 32));
        if !matches!(kind, SEND_POSSIBLE | NO_SENDERS | DEAD_NAME) {
            return Ok(Err(KERN_INVALID_ARGUMENT));
        }
        if kind == NO_SENDERS && !self.replies.contains_key(&name) {
            return Ok(Err(INVALID_RIGHT));
        }
        if !self.replies.contains_key(&name)
            && !self.send_rights.contains_key(&name)
            && !self.dead_names.contains_key(&name)
        {
            return Ok(Err(KERN_INVALID_NAME));
        }
        let right = word(data, 4);
        let recipient = match (data[14], right) {
            (18, 0) => 0,
            (18, right) => match self.send_once.get(&right) {
                Some(&receiver) => receiver,
                None => return Ok(Err(INVALID_RIGHT)),
            },
            (21, name) => name,
            _ => return Ok(Err(KERN_INVALID_ARGUMENT)),
        };
        if recipient != 0 && !self.replies.contains_key(&recipient) {
            return Ok(Err(INVALID_RIGHT));
        }
        let previous = if let Some(&(previous, _)) = self.port_notifications.0.get(&(name, kind)) {
            let Some(alias) = self.allocate_name() else {
                return Ok(Err(KERN_RESOURCE_SHORTAGE));
            };
            self.send_once.insert(alias, previous);
            alias
        } else {
            0
        };
        if data[14] == 18 && right != 0 {
            self.send_once.remove(&right);
        }

        self.port_notifications.0.remove(&(name, kind));
        if recipient == 0 {
            return Ok(Ok(previous));
        }
        if sync != 0 && self.dead_names.contains_key(&name) {
            self.post_dead_name(recipient, name);
        } else {
            self.port_notifications
                .0
                .insert((name, kind), (recipient, sync));
            match kind {
                NO_SENDERS => self.notify_no_senders(name),
                SEND_POSSIBLE if sync != 0 => self.notify_send_possible(name),
                _ => (),
            }
        }
        Ok(Ok(previous))
    }

    pub(super) fn notify_no_senders(&mut self, name: u32) {
        let Some((recipient, sync)) = self.port_notifications.0.get(&(name, NO_SENDERS)).copied()
        else {
            return;
        };
        if let Some(port) = self.replies.get(&name) {
            let count = port.made_sends;
            if !self.send_rights.contains_key(&name) && count >= sync {
                self.port_notifications.0.remove(&(name, NO_SENDERS));
                self.post_port_notification(recipient, NO_SENDERS, count);
            }
        }
    }

    pub(super) fn notify_send_possible(&mut self, name: u32) {
        let available = self
            .replies
            .get(&name)
            .is_none_or(|port| port.messages.len() < port.queue_limit);
        if available {
            if let Some((recipient, _)) = self.port_notifications.0.remove(&(name, SEND_POSSIBLE)) {
                self.post_port_notification(recipient, SEND_POSSIBLE, name);
            }
        }
    }

    pub(super) fn port_notifications_retire(&mut self, name: u32, keep_refs: bool) {
        for kind in [SEND_POSSIBLE, DEAD_NAME] {
            if let Some((recipient, _)) = self.port_notifications.0.remove(&(name, kind)) {
                if keep_refs && self.dead_names.contains_key(&name) {
                    self.post_dead_name(recipient, name);
                } else {
                    self.post_port_notification(recipient, PORT_DELETED, name);
                }
            }
        }
        self.port_notifications.0.remove(&(name, NO_SENDERS));
        self.port_notifications
            .0
            .retain(|_, (receiver, _)| *receiver != name);
    }

    fn post_dead_name(&mut self, recipient: u32, name: u32) {
        if !self.replies.contains_key(&recipient) {
            return;
        }
        if let Some(rights) = self.dead_names.get_mut(&name) {
            *rights = rights.saturating_add(1);
        }
        self.post_port_notification(recipient, DEAD_NAME, name);
    }

    fn post_port_notification(&mut self, recipient: u32, kind: u32, value: u32) {
        if !self.replies.contains_key(&recipient) {
            return;
        }
        let mut packet: Vec<_> = [18u32 << 8, (HEADER_SIZE + 12) as u32, 0, recipient, 0, kind]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        packet.extend(NDR);
        packet.extend(value.to_le_bytes());
        self.enqueue(recipient, packet);
    }
}
