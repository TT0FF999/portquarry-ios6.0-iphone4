//! The clock preferences served by iOS 6's timed over XPC.
//!
//! Automatic time uses the host as its reference clock. The guest's zone is seeded from
//! the host when its data volume is mounted.

use super::{xpc, Mach, HEADER_SIZE, SEND_INVALID_DATA, SEND_INVALID_DEST, SEND_TIMED_OUT};
use crate::macho::word;
use std::collections::HashMap;

const SERVICE: &[u8] = b"com.apple.timed.xpc";
const COMMAND: &[u8] = b"TMCommand";
const AUTOMATIC_TIME: &[u8] = b"TMAutomaticTimeEnabled";
const AUTOMATIC_ZONE: &[u8] = b"TMAutomaticTimeZoneEnabled";
const ZONE_CONFIRMED: &[u8] = b"TMTimeZoneConfirmed";

pub(super) struct Timed {
    service: u32,
    channels: HashMap<u32, u32>,
}

impl Timed {
    pub(super) fn owns(&self, port: u32) -> bool {
        port == self.service || self.channels.contains_key(&port)
    }

    pub(super) fn remove_port(&mut self, name: u32) {
        self.channels
            .retain(|server, client| *server != name && *client != name);
    }
}

impl Mach {
    pub(crate) fn install_timed(&mut self) -> Option<()> {
        let service = self.allocate_name()?;
        self.services.insert(SERVICE.to_vec(), service);
        self.timed = Some(Timed {
            service,
            channels: HashMap::new(),
        });
        Some(())
    }

    pub(super) fn timed_message(&mut self, destination: u32, request: &[u8]) -> Result<(), u32> {
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        let (bits, local, id) = (word(request, 0), word(request, 12), word(request, 20));
        let body = &request[HEADER_SIZE..];
        if destination == self.timed.as_ref().unwrap().service {
            if (bits, local, id) != (0x80000013, 0, xpc::CONNECT) {
                return Err(SEND_INVALID_DATA);
            }
            let (server, client) = self.open_xpc_channel(body)?;
            self.timed.as_mut().unwrap().channels.insert(server, client);
            return Ok(());
        }
        if id != xpc::MESSAGE || !matches!((bits, local), (0x13, 0) | (0x1513, 1..)) {
            return Err(SEND_INVALID_DATA);
        }
        if local != 0 {
            let queue = self.replies.get(&local).ok_or(SEND_INVALID_DATA)?;
            if queue.messages.len() >= queue.queue_limit {
                return Err(SEND_TIMED_OUT);
            }
        }
        let fields = xpc::Dictionary::from_message(body)?.fields();
        let command = xpc::text(fields.get(COMMAND).ok_or(SEND_INVALID_DATA)?)?;
        let boolean = |key| match fields.get(key) {
            Some(cell) if cell.len() == 8 && word(cell, 0) == xpc::BOOL => Ok(word(cell, 4) != 0),
            _ => Err(SEND_INVALID_DATA),
        };
        let clock = &self.wall_clock;
        let field = match command {
            b"TMSetAutomaticTimeEnabled" => {
                clock
                    .set_automatic_time(boolean(AUTOMATIC_TIME)?)
                    .map_err(|_| SEND_INVALID_DATA)?;
                None
            }
            b"TMSetAutomaticTimeZoneEnabled" => {
                clock
                    .set_automatic_zone(boolean(AUTOMATIC_ZONE)?)
                    .map_err(|_| SEND_INVALID_DATA)?;
                None
            }
            b"TMIsAutomaticTimeEnabled" => Some((AUTOMATIC_TIME, clock.automatic_time())),
            b"TMIsAutomaticTimeZoneEnabled" => Some((AUTOMATIC_ZONE, clock.automatic_zone())),
            b"TMIsTimeZoneConfirmed" => Some((ZONE_CONFIRMED, true)),
            _ => None,
        };
        if local != 0 {
            let reply = match field {
                Some((key, enabled)) => xpc::message(&[(key, &xpc::boolean(enabled))]),
                None => xpc::message(&[]),
            };
            self.enqueue_guest(local, xpc::packet(local, xpc::REPLY, 18, false, &reply));
        }
        Ok(())
    }
}
