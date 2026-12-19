use crate::bsd::{EINVAL, EIO, ENOENT};
use crate::Firmware;
use plist::{Dictionary, Value};
use std::io::Cursor;

const AF_LOCAL: u32 = 1;
const SOCK_STREAM: u32 = 1;
const SOCK_DGRAM: u32 = 2;
const EAFNOSUPPORT: u32 = 47;
const EPROTONOSUPPORT: u32 = 43;
const EISCONN: u32 = 56;
const ENOTCONN: u32 = 57;
const EAGAIN: u32 = 35;
const EPIPE: u32 = 32;
const EMSGSIZE: u32 = 40;
const ENOBUFS: u32 = 55;
const EPROTO: u32 = 100;
const MAX_MESSAGE: usize = 1024 * 1024;
const LOCKDOWN: &[u8] = b"/var/run/lockdown.sock";

pub(crate) struct Socket {
    kind: u32,
    lockdown: Option<Lockdown>,
    pub(crate) no_sigpipe: bool,
    read_shutdown: bool,
    write_shutdown: bool,
}

impl Socket {
    pub(crate) fn new(family: u32, kind: u32, protocol: u32) -> Result<Self, u32> {
        if family != AF_LOCAL {
            return Err(EAFNOSUPPORT);
        }
        if !matches!(kind, SOCK_STREAM | SOCK_DGRAM) || protocol != 0 {
            return Err(EPROTONOSUPPORT);
        }
        Ok(Self {
            kind,
            lockdown: None,
            no_sigpipe: false,
            read_shutdown: false,
            write_shutdown: false,
        })
    }

    pub(crate) fn readiness(&self) -> u8 {
        use crate::network::{READABLE, WRITABLE};
        let Some(service) = &self.lockdown else {
            return 0;
        };
        let readable = if self.read_shutdown || !service.replies.is_empty() {
            READABLE
        } else {
            0
        };
        readable | WRITABLE
    }

    pub(crate) fn accepts_dns(&self, address: &[u8]) -> bool {
        self.kind == SOCK_STREAM
            && self.lockdown.is_none()
            && u32::from(address[1]) == AF_LOCAL
            && address[2..].split(|&byte| byte == 0).next() == Some(crate::dns::SERVICE_PATH)
    }

    pub(crate) fn connect(
        &mut self,
        address: &[u8],
        firmware: Option<&Firmware>,
    ) -> Result<(), u32> {
        if self.lockdown.is_some() {
            return Err(EISCONN);
        }
        if u32::from(address[1]) != AF_LOCAL {
            return Err(EAFNOSUPPORT);
        }
        let path = address[2..].split(|&byte| byte == 0).next().unwrap();
        let firmware = firmware
            .filter(|_| self.kind == SOCK_STREAM && path == LOCKDOWN)
            .ok_or(ENOENT)?;
        self.lockdown = Some(Lockdown::new(firmware.commpage == 0xffff1000));
        Ok(())
    }

    pub(crate) fn available(&self, capacity: usize) -> Result<&[u8], u32> {
        let service = self.lockdown.as_ref().ok_or(ENOTCONN)?;
        if self.read_shutdown || capacity == 0 {
            return Ok(&[]);
        }
        if service.replies.is_empty() {
            return Err(EAGAIN);
        }
        Ok(&service.replies[..capacity.min(service.replies.len())])
    }

    pub(crate) fn consume(&mut self, count: usize) {
        if let Some(service) = self.lockdown.as_mut() {
            service.replies.drain(..count);
        }
    }

    pub(crate) fn write(&mut self, data: &[u8]) -> Result<u32, u32> {
        let service = self.lockdown.as_mut().ok_or(ENOTCONN)?;
        if self.write_shutdown {
            return Err(EPIPE);
        }
        service.send(data)?;
        Ok(data.len() as u32)
    }

    pub(crate) fn shutdown(&mut self, how: u32) -> Result<u32, u32> {
        if self.lockdown.is_none() {
            return Err(ENOTCONN);
        }
        match how {
            0 => self.read_shutdown = true,
            1 => self.write_shutdown = true,
            2 => {
                self.read_shutdown = true;
                self.write_shutdown = true;
            }
            _ => return Err(EINVAL),
        }
        Ok(0)
    }
}

struct Lockdown {
    identity: Dictionary,
    requests: Vec<u8>,
    replies: Vec<u8>,
}

impl Lockdown {
    fn new(ios6: bool) -> Self {
        let (version, build) = if ios6 {
            ("6.0", "10A403")
        } else {
            ("5.0", "9A334")
        };
        let mut identity = Dictionary::new();
        for (key, value) in [
            ("ProductType", "iPhone3,1"),
            ("HardwareModel", "N90AP"),
            ("DeviceClass", "iPhone"),
            ("ProductVersion", version),
            ("BuildVersion", build),
            ("ActivationState", "Activated"),
        ] {
            identity.insert(key.into(), value.into());
        }
        identity.insert("BrickState".into(), Value::Boolean(false));
        Self {
            identity,
            requests: Vec::new(),
            replies: Vec::new(),
        }
    }

    fn send(&mut self, data: &[u8]) -> Result<(), u32> {
        if data.len() > MAX_MESSAGE + 4 - self.requests.len() {
            return Err(EMSGSIZE);
        }
        self.requests.extend_from_slice(data);
        let mut consumed = 0;
        while let Some(header) = self.requests[consumed..].first_chunk::<4>() {
            let size = u32::from_be_bytes(*header) as usize;
            if !(1..=MAX_MESSAGE).contains(&size) {
                self.requests.clear();
                return Err(EPROTO);
            }
            let start = consumed + 4;
            let end = start + size;
            if end > self.requests.len() {
                break;
            }
            let mut reply = Vec::new();
            let request = Value::from_reader(Cursor::new(&self.requests[start..end])).ok();
            let Some(request) = request.as_ref().and_then(Value::as_dictionary) else {
                self.requests.drain(..end);
                return Err(EPROTO);
            };
            Value::Dictionary(self.reply(request))
                .to_writer_xml(&mut reply)
                .map_err(|_| EIO)?;
            if self.replies.len() + reply.len() + 4 > MAX_MESSAGE {
                self.requests.drain(..end);
                return Err(ENOBUFS);
            }
            self.replies
                .extend_from_slice(&(reply.len() as u32).to_be_bytes());
            self.replies.extend(reply);
            consumed = end;
        }
        self.requests.drain(..consumed);
        Ok(())
    }

    fn reply(&self, request: &Dictionary) -> Dictionary {
        let mut reply = Dictionary::new();
        let Some(operation) = request.get("Request").and_then(Value::as_string) else {
            reply.insert("Error".into(), "InvalidArgument".into());
            return reply;
        };
        reply.insert("Request".into(), operation.into());
        match operation {
            "QueryType" => {
                reply.insert("Type".into(), "com.apple.mobile.lockdown".into());
                reply.insert("Result".into(), "Success".into());
            }
            "GetValue" => {
                let value = match (request.get("Domain"), request.get("Key")) {
                    (None, None) => Some(Value::Dictionary(self.identity.clone())),
                    (None, Some(Value::String(key))) => self.identity.get(key).cloned(),
                    _ => None,
                };
                if let Some(value) = value {
                    reply.insert("Result".into(), "Success".into());
                    reply.insert("Value".into(), value);
                } else {
                    reply.insert("Error".into(), "MissingValue".into());
                }
            }
            _ => {
                reply.insert("Error".into(), "InvalidService".into());
            }
        }
        reply
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lockdown_reassembles_requests_and_preserves_reply_boundaries() {
        let mut service = Lockdown::new(true);
        let request = |fields: &[(&str, &str)]| {
            let values: Dictionary = fields
                .iter()
                .map(|&(key, value)| (key.to_owned(), Value::String(value.to_owned())))
                .collect();
            let mut wire = vec![0; 4];
            Value::Dictionary(values).to_writer_xml(&mut wire).unwrap();
            let length = (wire.len() - 4) as u32;
            wire[..4].copy_from_slice(&length.to_be_bytes());
            wire
        };
        let mut wire = request(&[("Request", "QueryType")]);
        wire.extend(request(&[("Request", "GetValue"), ("Key", "BuildVersion")]));
        wire.extend(request(&[("Request", "GetValue"), ("Key", "Missing")]));
        service.send(&wire[..2]).unwrap();
        assert!(service.replies.is_empty());
        service.send(&wire[2..]).unwrap();
        let mut remaining = service.replies.as_slice();
        for (key, expected) in [
            ("Type", "com.apple.mobile.lockdown"),
            ("Value", "10A403"),
            ("Error", "MissingValue"),
        ] {
            let (header, payload) = remaining.split_first_chunk::<4>().unwrap();
            let (reply, rest) = payload.split_at(u32::from_be_bytes(*header) as usize);
            remaining = rest;
            let value = Value::from_reader(Cursor::new(reply)).unwrap();
            assert_eq!(
                value.as_dictionary().unwrap()[key].as_string(),
                Some(expected)
            );
        }
        assert!(remaining.is_empty());
    }
}
