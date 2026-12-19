use super::{append_port, Mach, HEADER_SIZE, IO_MASTER_PORT, NDR, SEND_INVALID_DATA, TASK_PORT};
use crate::battery::{BatteryState, HostBattery};
use crate::brightness::Brightness;
use crate::macho::word;
use crate::vm::Vm;
use pqcpu::mem::Memory;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

mod display;
mod surfaces;
use display::{Display, HEIGHT, WIDTH};
use surfaces::Surfaces;

const NO_MEMORY: u32 = 0xe00002bd;
const NO_DEVICE: u32 = 0xe00002c0;
const BAD_ARGUMENT: u32 = 0xe00002c2;
const NOT_SUPPORTED: u32 = 0xe00002c7;
const NOT_FOUND: u32 = 0xe00002f0;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Device {
    Root,
    Chosen,
    Power,
    Battery,
    Display,
    Surface,
    KeyStore,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Connection {
    Display,
    Surfaces,
    Surface(u32),
    Power,
    KeyStore,
}

#[derive(Clone, Copy)]
struct Interest {
    device: Device,
    destination: u32,
    reference: [u32; 4],
}

/// The message IOKit sends a client about a service it registered interest in.
const NOTIFICATION_MESSAGE: u32 = 53;
const SERVICE_MESSAGE_NOTIFICATION: u32 = 160;
/// kIOPMMessageBatteryStatusHasChanged.
const BATTERY_STATUS_CHANGED: u32 = 0xe002_4100;

#[derive(Default)]
pub(super) struct IoKit {
    registry: HashMap<Device, u32>,
    connections: HashMap<u32, Connection>,
    iterators: HashMap<u32, (u32, bool)>,
    /// Interest notifications by name: the device, the port to notify, and the caller's
    /// async reference, which goes back in every notification.
    interests: HashMap<u32, Interest>,
    display: Display,
    surfaces: Surfaces,
    backboard: Option<u32>,
    check_in: Option<u32>,
    hid: Option<u32>,
    brightness: Rc<Brightness>,
}

impl IoKit {
    pub(super) fn owns(&self, port: u32) -> bool {
        self.backboard == Some(port)
            || self.hid == Some(port)
            || self.registry.values().any(|&name| name == port)
            || self.connections.contains_key(&port)
            || self.iterators.contains_key(&port)
    }

    pub(super) fn expects_complex(&self, port: u32, id: u32) -> bool {
        match id {
            6000028 => self.hid == Some(port),
            2818 => self.connections.get(&port) == Some(&Connection::Display),
            2849 => port == IO_MASTER_PORT,
            2850 => {
                self.registry.get(&Device::Power) == Some(&port)
                    || self.registry.get(&Device::Battery) == Some(&port)
            }
            2862 => [
                Device::Power,
                Device::Battery,
                Device::Display,
                Device::Surface,
                Device::KeyStore,
            ]
            .iter()
            .any(|device| self.registry.get(device) == Some(&port)),
            _ => false,
        }
    }

    pub(super) fn release(&mut self, port: u32) {
        self.iterators.remove(&port);
        self.interests.remove(&port);
        self.connections.remove(&port);
        self.display.close(port);
    }

    pub(super) fn remove_destination(&mut self, port: u32) {
        self.interests.retain(|_, interest| interest.destination != port);
        self.display.remove_destination(port);
    }

    pub(super) fn is_oneway(&self, port: u32, id: u32) -> bool {
        self.check_in == Some(port) || self.hid == Some(port) && matches!(id, 6000026 | 6000030)
    }
}

impl Mach {
    pub(crate) fn share_brightness(&mut self, brightness: Rc<Brightness>) {
        self.iokit.brightness = brightness;
    }

    pub(crate) fn workspace_snapshot_surface(
        &mut self,
        surface: Option<u32>,
        frame: &crate::DisplayFrame,
        vm: &mut Vm,
        memory: &mut Memory,
    ) -> Result<u32, u32> {
        self.iokit.surfaces.snapshot(surface, frame, vm, memory)
    }

    pub(crate) fn camera_preview_surface(
        &mut self,
        vm: &mut Vm,
        memory: &mut Memory,
    ) -> Result<(u32, u32), u32> {
        self.iokit.surfaces.preview(vm, memory)
    }

    pub(crate) fn install_backboard_display(&mut self) -> Option<()> {
        let port = self.allocate_name()?;
        let check_in = self.allocate_name()?;
        self.iokit.backboard = Some(port);
        self.iokit.check_in = Some(check_in);
        self.services
            .insert(b"com.apple.backboard.display.services".to_vec(), port);
        self.services
            .insert(b"com.apple.backboard.checkin".to_vec(), check_in);
        Some(())
    }

    pub(crate) fn install_backboard_hid(&mut self) -> Option<()> {
        let port = self.allocate_name()?;
        self.iokit.hid = Some(port);
        self.services
            .insert(b"com.apple.backboard.hid.services".to_vec(), port);
        Some(())
    }

    pub(super) fn backboard_oneway(&mut self, port: u32, request: &[u8]) -> Result<(), u32> {
        if word(request, 12) != 0 {
            return Err(SEND_INVALID_DATA);
        }
        let body = &request[HEADER_SIZE..];
        match (
            self.iokit.check_in == Some(port),
            word(request, 20),
            word(request, 0),
        ) {
            (true, 6003000, 0x80000013) if body.len() == 16 => {
                let destination = self.notification_port(body).ok_or(SEND_INVALID_DATA)?;
                let reply: Vec<_> = [17u32 << 8, HEADER_SIZE as u32, 0, destination, 0, 6003001]
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect();
                self.enqueue_guest(destination, reply);
            }
            (false, 6000026, 0x80000013)
                if body.len() == 44
                    && word(body, 0) == 1
                    && body[14..16] == [20, 0]
                    && body[16..24] == NDR
                    && word(body, 24) <= 1
                    && (word(body, 4) == 0 || self.notification_port(body).is_some()) =>
            {
                // Registration succeeds on the stationary virtual iPhone without motion events.
            }
            (false, 6000030, 0x13) if body.len() == 16 && body[..8] == NDR && body[12] <= 1 => {
                let brightness = f32::from_bits(word(body, 8));
                self.iokit.brightness
                    .set_level(brightness)
                    .map_err(|_| SEND_INVALID_DATA)?;
            }
            _ => return Err(SEND_INVALID_DATA),
        }
        Ok(())
    }

    pub(crate) fn capture_display(&mut self, enabled: bool) {
        self.iokit.display.capture_frames(enabled);
    }

    pub(crate) fn has_display_frame(&self) -> bool {
        self.iokit.display.has_frame()
    }

    pub(crate) fn take_display_frame(&mut self) -> Option<crate::DisplayFrame> {
        self.iokit.display.take_frame()
    }

    pub(crate) fn display_deadline(&self) -> Option<Instant> {
        self.started
            .checked_add(Duration::from_nanos(self.iokit.display.next_tick()?))
    }

    /// Called for every layer tree commit (message 40002) the guest sends.
    pub(crate) fn display_commit(&mut self) {
        if self.commit_vsync {
            let now = self.monotonic_ticks();
            self.iokit.display.commit(now);
        }
    }

    pub(crate) fn refresh_display(&mut self) {
        let ticks = self.monotonic_ticks();
        let mut ready = Vec::new();
        self.iokit.display.refresh(ticks, |port, payload| {
            let Some(queue) = self.replies.get(&port) else {
                return false;
            };
            if queue.messages.is_empty() {
                ready.push((port, payload.to_vec()));
            }
            true
        });
        for (port, payload) in ready {
            if !self.replies[&port].messages.is_empty() {
                continue;
            }
            let mut bytes: Vec<_> = [
                17u32 << 8,
                (HEADER_SIZE + payload.len()) as u32,
                0,
                port,
                0,
                53,
            ]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
            bytes.extend(payload);
            self.enqueue(port, bytes);
        }
    }

    pub(super) fn iokit_request(
        &mut self,
        port: u32,
        id: u32,
        data: &[u8],
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<(bool, Vec<u8>), u32> {
        if self.iokit.hid == Some(port) {
            return match id {
                6000027 if data.is_empty() => {
                    let mut data = status(0);
                    data.extend(self.iokit.brightness.level().to_le_bytes());
                    Ok((false, data))
                }
                6000028 if data.len() == 16 && self.notification_port(data).is_some() => {
                    Ok((false, status(0)))
                }
                6000031 if data.is_empty() => Ok((false, status(0))), // Flush already saved updates.
                _ => Err(SEND_INVALID_DATA),
            };
        }
        if self.iokit.backboard == Some(port) {
            if !data.is_empty() {
                return Err(SEND_INVALID_DATA);
            }
            return Ok((
                false,
                match id {
                    6001000 => [status(0), 1u32.to_le_bytes().to_vec()].concat(),
                    6001003 => {
                        let mut body = status(0);
                        for scalar in [WIDTH as f32, HEIGHT as f32, 2.0] {
                            body.extend(scalar.to_le_bytes());
                        }
                        body.extend([0; 4]);
                        body
                    }
                    _ => status((-303i32) as u32),
                },
            ));
        }
        if port == IO_MASTER_PORT {
            return self.iokit_match(id, data);
        }
        if let Some((entry, pending)) = self.iokit.iterators.get_mut(&port) {
            if !data.is_empty() {
                return Err(SEND_INVALID_DATA);
            }
            match id {
                2802 if *entry != 0 && *pending => {
                    *pending = false;
                    let entry = *entry;
                    return Ok((true, port_reply(self.issue_send(entry))));
                }
                2802 => return Ok((false, status(NO_DEVICE))),
                2803 => {
                    *pending = true;
                    return Ok((false, status(0)));
                }
                _ => return Ok((false, status((-303i32) as u32))),
            }
        }
        if let Some(&connection) = self.iokit.connections.get(&port) {
            return self
                .iokit_connection(port, connection, id, data, memory, vm)
                .map(|body| (false, body));
        }
        if let Some((&device, _)) = self.iokit.registry.iter().find(|&(_, &name)| port == name) {
            return match id {
                2805 => {
                    let (key, _) = mig_string(data, 128).ok_or(SEND_INVALID_DATA)?;
                    if let Some(xml) = property_xml(device, key, self.battery) {
                        Ok((true, mapped_property(xml, memory, vm)?))
                    } else {
                        Ok((false, status(NOT_FOUND)))
                    }
                }
                2811 if device == Device::Battery && data.is_empty() => {
                    Ok((true, mapped_property(all_battery_properties(self.battery), memory, vm)?))
                }
                2850 => self.iokit_interest(device, data),
                2862 => self.iokit_open(device, data),
                _ => Ok((false, status((-303i32) as u32))),
            };
        }
        Ok((false, status((-303i32) as u32)))
    }

    fn iokit_match(&mut self, id: u32, data: &[u8]) -> Result<(bool, Vec<u8>), u32> {
        let device = match id {
            2809 => match mig_string(data, 512).ok_or(SEND_INVALID_DATA)?.0 {
                b"IODeviceTree:/" => Some(Device::Root),
                b"IODeviceTree:/chosen" => Some(Device::Chosen),
                b"IOPower:/IOPowerConnection/IOPMrootDomain" => Some(Device::Power),
                b"IOService:/IOResources/AppleKeyStore" => Some(Device::KeyStore),
                b"AppleM2CLCD" => Some(Device::Display),
                b"IOCoreSurfaceRoot" => Some(Device::Surface),
                b"IOPMPowerSource" => Some(Device::Battery),
                _ => None,
            },
            2804 | 2872 | 2873 => {
                let (xml, _) = mig_string(data, 512).ok_or(SEND_INVALID_DATA)?;
                let properties = plist::Value::from_reader_xml(xml)
                    .ok()
                    .and_then(plist::Value::into_dictionary);
                if id == 2804 && properties.is_none() {
                    return Ok((false, status(BAD_ARGUMENT)));
                }
                properties.as_ref().and_then(matching_device)
            }
            2849 => {
                self.notification_port(data).ok_or(SEND_INVALID_DATA)?;
                let (name, rest) = mig_string(&data[16..], 128).ok_or(SEND_INVALID_DATA)?;
                let (xml, refs) = counted_string(rest, 512).ok_or(SEND_INVALID_DATA)?;
                let properties = plist::Value::from_reader_xml(xml)
                    .ok()
                    .and_then(plist::Value::into_dictionary);
                if name != b"IOServiceFirstMatch"
                    || refs.len() != 16
                    || word(refs, 0) != 3
                    || properties.as_ref().and_then(matching_device) != Some(Device::Battery)
                {
                    return Err(SEND_INVALID_DATA);
                }
                Some(Device::Battery)
            }
            _ => return Ok((false, status((-303i32) as u32))),
        };
        let port = if let Some(device) = device {
            if let Some(&port) = self.iokit.registry.get(&device) {
                port
            } else {
                let port = self.allocate_name().ok_or(SEND_INVALID_DATA)?;
                self.iokit.registry.insert(device, port);
                port
            }
        } else {
            0
        };
        let result = if matches!(id, 2804 | 2849) {
            let iterator = self.allocate_name().ok_or(SEND_INVALID_DATA)?;
            self.iokit.iterators.insert(iterator, (port, true));
            iterator
        } else {
            port
        };
        if result != 0 {
            self.issue_send(result);
        }
        Ok((true, port_reply(result)))
    }

    fn iokit_open(&mut self, device: Device, data: &[u8]) -> Result<(bool, Vec<u8>), u32> {
        if data.len() != 52
            || word(data, 0) != 2
            || word(data, 4) != TASK_PORT
            || data[14..16] != [19, 0]
            || data[16..24] != [0; 8]
            || data[27] != 1
            || data[28..36] != NDR
            || data[40..48] != NDR
            || data[48..52] != [0; 4]
        {
            return Err(SEND_INVALID_DATA);
        }
        let connection = match (device, word(data, 36)) {
            (Device::Display, 0) => Connection::Display,
            (Device::Surface, 0) => Connection::Surfaces,
            (Device::Surface, id) if self.wide_context && self.iokit.surfaces.contains(id) => {
                Connection::Surface(id)
            }
            (Device::Power | Device::Battery, 0) => Connection::Power,
            (Device::KeyStore, 0) => Connection::KeyStore,
            _ => return Ok((false, status(NOT_SUPPORTED))),
        };
        let port = self.allocate_name().ok_or(SEND_INVALID_DATA)?;
        self.iokit.connections.insert(port, connection);
        let mut reply = port_reply(self.issue_send(port));
        reply.extend(status(0));
        Ok((true, reply))
    }

    fn notification_port(&self, body: &[u8]) -> Option<u32> {
        if body.len() < 16 || word(body, 0) != 1 || body[14..16] != [20, 0] {
            return None;
        }
        let port = word(body, 4);
        self.replies.contains_key(&port).then_some(port)
    }

    /// Tells everyone interested in the battery that its status changed, as the PMU driver does.
    /// SpringBoard then reads the battery's properties again.
    pub(super) fn notify_battery_changed(&mut self) {
        let Some(&service) = self.iokit.registry.get(&Device::Battery) else {
            return;
        };
        let interests: Vec<_> = self
            .iokit
            .interests
            .values()
            .filter(|interest| interest.device == Device::Battery)
            .copied()
            .collect();
        for interest in interests {
            let Some(queue) = self.replies.get(&interest.destination) else {
                continue;
            };
            if queue.messages.len() >= queue.queue_limit {
                continue;
            }
            // As the kernel sends it to a 32-bit task: a complex message whose one port
            // descriptor carries the service, then an OSNotificationHeader with the caller's
            // reference. IOKit passes the service to the callback.
            let service = self.issue_send(service);
            let mut message: Vec<u8> = [0x8000_1100, HEADER_SIZE as u32 + 64, 0, interest.destination, 0, NOTIFICATION_MESSAGE]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            append_port(&mut message, service, 17);
            let mut reference = [0u32; 8];
            reference[..4].copy_from_slice(&interest.reference);
            message.extend(
                // The content size and the notification type, then the reference.
                [8, SERVICE_MESSAGE_NOTIFICATION]
                    .into_iter()
                    .chain(reference)
                    // IOServiceInterestContent: the message and its one argument.
                    .chain([BATTERY_STATUS_CHANGED, 0])
                    .flat_map(u32::to_le_bytes),
            );
            self.enqueue_guest(interest.destination, message);
        }
    }

    fn iokit_interest(&mut self, device: Device, data: &[u8]) -> Result<(bool, Vec<u8>), u32> {
        let interest: &[u8] = match device {
            Device::Power => b"IOAppPowerStateInterest",
            Device::Battery => b"IOGeneralInterest",
            _ => return Ok((false, status(NOT_SUPPORTED))),
        };
        let destination = self.notification_port(data).ok_or(SEND_INVALID_DATA)?;
        let (name, refs) = mig_string(&data[16..], 128).ok_or(SEND_INVALID_DATA)?;
        if name != interest || refs.len() != 20 || word(refs, 0) != 4 {
            return Err(SEND_INVALID_DATA);
        }
        let reference = std::array::from_fn(|index| word(refs, 4 + 4 * index));
        let name = self.allocate_name().ok_or(SEND_INVALID_DATA)?;
        self.iokit.interests.insert(name, Interest { device, destination, reference });
        Ok((true, port_reply(self.issue_send(name))))
    }

    fn iokit_connection(
        &mut self,
        port: u32,
        connection: Connection,
        id: u32,
        data: &[u8],
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<Vec<u8>, u32> {
        match id {
            2816 if data.is_empty() => {
                self.iokit.release(port);
                Ok(status(0))
            }
            2818 if connection == Connection::Display && self.wide_context => {
                if data.len() != 32
                    || word(data, 0) != 1
                    || data[14..16] != [20, 0]
                    || data[16..24] != NDR
                    || data[24..] != [0; 8]
                    || word(data, 4) != 0 && self.notification_port(data).is_none()
                {
                    return Ok(status(BAD_ARGUMENT));
                }
                self.iokit.display.register(port, word(data, 4));
                Ok(status(0))
            }
            2865 => {
                let Some(method) = Method::parse(data) else {
                    return Ok(status(BAD_ARGUMENT));
                };
                let now = self.monotonic_ticks();
                let iokit = &mut self.iokit;
                Ok(match connection {
                    Connection::Power => status(NOT_SUPPORTED),
                    Connection::KeyStore => match method.selector {
                        0 if method.empty() && method.scalars_out == 0 && method.bytes_out == 0 => {
                            method.reply(&[], &[])
                        }
                        // The freshly created virtual device has no passcode and its keybag is unlocked.
                        17 if method.empty() => method.reply(&[3], &[]),
                        _ => status(NOT_SUPPORTED),
                    },
                    Connection::Display => {
                        iokit
                            .display
                            .call(port, method, now, &mut iokit.surfaces, vm, memory)
                    }
                    Connection::Surfaces => {
                        iokit.surfaces.call(method, self.wide_context, vm, memory)
                    }
                    Connection::Surface(id) => iokit.surfaces.imported(id, method),
                })
            }
            _ => Ok(status(NOT_SUPPORTED)),
        }
    }
}

fn counted_string(data: &[u8], maximum: usize) -> Option<(&[u8], &[u8])> {
    if data.len() < 9 {
        return None;
    }
    let count = word(data, 4) as usize;
    if count == 0 || count > maximum || data.get(7 + count) != Some(&0) {
        return None;
    }
    Some((
        &data[8..7 + count],
        data.get(8 + count.next_multiple_of(4)..)?,
    ))
}

fn mig_string(data: &[u8], maximum: usize) -> Option<(&[u8], &[u8])> {
    (data.get(..8)? == NDR).then_some(())?;
    counted_string(&data[8..], maximum)
}

fn matching_device(properties: &plist::Dictionary) -> Option<Device> {
    if properties.len() != 1 {
        return None;
    }
    if properties
        .get("IONameMatch")
        .and_then(plist::Value::as_string)
        == Some("IOCoreSurfaceRoot")
    {
        return Some(Device::Surface);
    }
    match properties
        .get("IOProviderClass")
        .and_then(plist::Value::as_string)?
    {
        "AppleM2CLCD" => Some(Device::Display),
        "IOPMPowerSource" => Some(Device::Battery),
        _ => None,
    }
}

fn port_reply(port: u32) -> Vec<u8> {
    let mut reply = Vec::with_capacity(16);
    append_port(&mut reply, port, 17);
    reply
}

fn status(code: u32) -> Vec<u8> {
    let mut bytes = NDR.to_vec();
    bytes.extend(code.to_le_bytes());
    bytes
}

fn battery_properties(battery: HostBattery) -> [(&'static str, String); 10] {
    let flag = |on: bool| if on { "<true/>" } else { "<false/>" }.to_owned();
    [
        ("CurrentCapacity", format!("<integer size=\"32\">{:#x}</integer>", battery.level)),
        ("MaxCapacity", "<integer size=\"32\">0x64</integer>".to_owned()),
        ("Voltage", "<integer size=\"32\">0xed8</integer>".to_owned()),
        ("ExternalConnected", flag(battery.external_power())),
        ("ExternalChargeCapable", flag(battery.external_power())),
        ("IsCharging", flag(battery.state == BatteryState::Charging)),
        ("FullyCharged", flag(battery.state == BatteryState::Full)),
        ("BatteryInstalled", flag(true)),
        ("CapacityEstimated", flag(false)),
        ("AtCriticalLevel", flag(false)),
    ]
}

fn property_xml(device: Device, key: &[u8], battery: HostBattery) -> Option<Vec<u8>> {
    let xml = match (device, key) {
        (Device::Root, b"model") => "<data ID=\"0\">aVBob25lMywxAA==</data>",
        (Device::Root, b"compatible") => {
            "<data ID=\"0\">TjkwQVAAaVBob25lMywxAEFwcGxlQVJNAA==</data>"
        }
        (Device::Chosen, b"display-rotation" | b"display-scale") => {
            "<data ID=\"0\">AAAAAA==</data>"
        }
        (Device::Display, b"swap_notify_trace") => "<integer size=\"32\" ID=\"0\">0x0</integer>",
        (Device::Battery, key) => {
            return battery_properties(battery)
                .into_iter()
                .find(|(name, _)| name.as_bytes() == key)
                .map(|(_, value)| {
                    let mut xml = value.into_bytes();
                    xml.push(0);
                    xml
                });
        }
        _ => return None,
    };
    let mut xml = xml.as_bytes().to_vec();
    xml.push(0);
    Some(xml)
}

fn all_battery_properties(battery: HostBattery) -> Vec<u8> {
    let mut xml = b"<dict>".to_vec();
    for (name, value) in battery_properties(battery) {
        xml.extend(format!("<key>{name}</key>{value}").into_bytes());
    }
    xml.extend(b"</dict>\0");
    xml
}

fn mapped_property(xml: Vec<u8>, memory: &mut Memory, vm: &mut Vm) -> Result<Vec<u8>, u32> {
    let length = xml.len() as u32;
    let address = vm
        .allocate(memory, length, 3)
        .map_err(|_| SEND_INVALID_DATA)?;
    if !memory.write_raw(address, &xml) {
        let _ = vm.deallocate(memory, address, length);
        return Err(SEND_INVALID_DATA);
    }
    let mut data: Vec<_> = [1u32, address, length]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    data.extend([1, 0, 0, 1]);
    data.extend(NDR);
    data.extend(length.to_le_bytes());
    Ok(data)
}

struct Method<'a> {
    selector: u32,
    scalars: Vec<u64>,
    data: &'a [u8],
    bytes_out: usize,
    scalars_out: usize,
}

impl<'a> Method<'a> {
    fn parse(body: &'a [u8]) -> Option<Self> {
        if body.len() < 60 || body[..8] != NDR {
            return None;
        }
        let count = word(body, 12) as usize;
        if count > 16 || 60 + count * 8 > body.len() {
            return None;
        }
        let offset = 16 + count * 8;
        let length = word(body, offset) as usize;
        let end = offset + 4 + length.next_multiple_of(4);
        if length > 4096 || end + 40 != body.len() {
            return None;
        }
        if body[end..end + 16]
            .iter()
            .chain(&body[end + 24..])
            .any(|&byte| byte != 0)
        {
            return None;
        }
        Some(Self {
            selector: word(body, 8),
            scalars: body[16..offset]
                .as_chunks::<8>()
                .0
                .iter()
                .copied()
                .map(u64::from_le_bytes)
                .collect(),
            data: &body[offset + 4..offset + 4 + length],
            bytes_out: word(body, end + 16) as usize,
            scalars_out: word(body, end + 20) as usize,
        })
    }

    fn empty(&self) -> bool {
        self.scalars.is_empty() && self.data.is_empty()
    }

    fn reply(&self, scalars: &[u64], data: &[u8]) -> Vec<u8> {
        if scalars.len() > self.scalars_out || data.len() > self.bytes_out {
            return status(BAD_ARGUMENT);
        }
        let mut reply = status(0);
        reply.extend((data.len() as u32).to_le_bytes());
        reply.extend(data);
        reply.resize(reply.len().next_multiple_of(4), 0);
        reply.extend((scalars.len() as u32).to_le_bytes());
        for value in scalars {
            reply.extend(value.to_le_bytes());
        }
        reply.extend([0; 8]);
        reply
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::Vm;

    fn string(value: &[u8]) -> Vec<u8> {
        let mut body = NDR.to_vec();
        body.extend(0u32.to_le_bytes());
        body.extend(((value.len() + 1) as u32).to_le_bytes());
        body.extend(value);
        body.resize((body.len() + 1).next_multiple_of(4), 0);
        body
    }

    fn request(
        selector: u32,
        scalars: &[u64],
        data: &[u8],
        bytes_out: u32,
        scalars_out: u32,
    ) -> Vec<u8> {
        let mut body = NDR.to_vec();
        body.extend(selector.to_le_bytes());
        body.extend((scalars.len() as u32).to_le_bytes());
        for scalar in scalars {
            body.extend(scalar.to_le_bytes());
        }
        body.extend((data.len() as u32).to_le_bytes());
        body.extend(data);
        body.resize(body.len().next_multiple_of(4) + 16, 0);
        body.extend(bytes_out.to_le_bytes());
        body.extend(scalars_out.to_le_bytes());
        body.extend([0; 16]);
        body
    }

    fn open_request() -> [u8; 52] {
        let mut data = [0; 52];
        data[..4].copy_from_slice(&2u32.to_le_bytes());
        data[4..8].copy_from_slice(&TASK_PORT.to_le_bytes());
        data[14] = 19;
        data[27] = 1;
        data[28..36].copy_from_slice(&NDR);
        data[40..48].copy_from_slice(&NDR);
        data
    }

    #[test]
    fn backboard_brightness_is_shared_and_survives_restart() {
        let volume = tempfile::tempdir().unwrap();
        let brightness = Rc::new(Brightness::mount(volume.path()).unwrap());
        let mut settings = Mach::new(true);
        settings.share_brightness(brightness.clone());
        settings.install_backboard_hid().unwrap();
        let mut home = Mach::new(true);
        home.share_brightness(brightness);
        home.install_backboard_hid().unwrap();
        let set = |mach: &mut Mach, level: f32| {
            let mut message = [0; HEADER_SIZE + 16];
            message[..4].copy_from_slice(&0x13u32.to_le_bytes());
            message[20..24].copy_from_slice(&6000030u32.to_le_bytes());
            let body = &mut message[HEADER_SIZE..];
            body[..8].copy_from_slice(&NDR);
            body[8..12].copy_from_slice(&level.to_le_bytes());
            body[12] = 1;
            mach.backboard_oneway(mach.iokit.hid.unwrap(), &message)
        };
        let get = |mach: &mut Mach| {
            let (_, response) = mach
                .iokit_request(
                    mach.iokit.hid.unwrap(),
                    6000027,
                    &[],
                    &mut Memory::new(),
                    &mut Vm::default(),
                )
                .unwrap();
            f32::from_bits(word(&response, 12))
        };
        assert_eq!(get(&mut home), 1.0);
        assert_eq!(set(&mut settings, 0.37), Ok(()));
        assert_eq!(set(&mut settings, f32::NAN), Err(SEND_INVALID_DATA));
        assert_eq!(
            settings.iokit_request(
                settings.iokit.hid.unwrap(),
                6000031,
                &[],
                &mut Memory::new(),
                &mut Vm::default(),
            ),
            Ok((false, status(0))),
        );
        assert_eq!(get(&mut home), 0.37);
        assert_eq!(Brightness::mount(volume.path()).unwrap().level(), 0.37);
        drop(volume);
        assert_eq!(set(&mut settings, 0.75), Err(SEND_INVALID_DATA));
        assert_eq!(get(&mut home), 0.37);
    }

    #[test]
    fn display_requests_present_pixels_from_iosurface_storage() {
        let mut mach = Mach::new(true);
        let mut memory = Memory::new();
        let mut vm = Vm::default();
        let (_, matched) = mach
            .iokit_request(
                IO_MASTER_PORT,
                2809,
                &string(b"AppleM2CLCD"),
                &mut memory,
                &mut vm,
            )
            .unwrap();
        let display = word(&matched, 4);
        let (_, opened) = mach
            .iokit_request(display, 2862, &open_request(), &mut memory, &mut vm)
            .unwrap();
        let display = word(&opened, 4);
        let (_, matched) = mach
            .iokit_request(
                IO_MASTER_PORT,
                2809,
                &string(b"IOCoreSurfaceRoot"),
                &mut memory,
                &mut vm,
            )
            .unwrap();
        let surface = word(&matched, 4);
        let (_, opened) = mach
            .iokit_request(surface, 2862, &open_request(), &mut memory, &mut vm)
            .unwrap();
        let surface = word(&opened, 4);
        let (_, result) = mach
            .iokit_request(
                display,
                2865,
                &request(3, &[], &[], 0, 1),
                &mut memory,
                &mut vm,
            )
            .unwrap();
        let identifier = word(&result, 20);
        assert_ne!(identifier, 0);
        let (_, info) = mach
            .iokit_request(
                surface,
                2865,
                &request(6, &[u64::from(identifier)], &[], 0x548, 0),
                &mut memory,
                &mut vm,
            )
            .unwrap();
        assert_eq!(word(&info, 12), 0x548);
        assert_eq!(word(&info, 32), identifier);
        assert_eq!((word(&info, 40), word(&info, 44)), (WIDTH, HEIGHT));
        assert!(memory.write_raw(word(&info, 16), &[2, 9, 23, 255]));
        mach.capture_display(true);
        let (_, result) = mach
            .iokit_request(
                display,
                2865,
                &request(4, &[], &[], 0, 1),
                &mut memory,
                &mut vm,
            )
            .unwrap();
        let mut swap = [0; 0xd8];
        swap[..4].copy_from_slice(&word(&result, 20).to_le_bytes());
        swap[4..8].copy_from_slice(&identifier.to_le_bytes());
        swap[0xb8] = 1;
        let (_, result) = mach
            .iokit_request(
                display,
                2865,
                &request(5, &[], &swap, 0, 0),
                &mut memory,
                &mut vm,
            )
            .unwrap();
        assert_eq!(word(&result, 8), 0);
        let frame = mach.take_display_frame().unwrap();
        assert_eq!((frame.width, frame.height), (WIDTH, HEIGHT));
        assert_eq!(&frame.argb[..2], &[0xff170902, 0xff000000]);
        assert!(!mach.has_display_frame());
    }

    #[test]
    fn registry_paths_produce_port_descriptors_and_bounded_properties() {
        let mut mach = Mach::new(true);
        let mut memory = Memory::new();
        let mut vm = Vm::default();
        let (complex, reply) = mach
            .iokit_request(
                IO_MASTER_PORT,
                2809,
                &string(b"IODeviceTree:/missing"),
                &mut memory,
                &mut vm,
            )
            .unwrap();
        assert!(complex);
        assert_eq!(word(&reply, 4), 0);
        let (_, reply) = mach
            .iokit_request(
                IO_MASTER_PORT,
                2809,
                &string(b"IODeviceTree:/"),
                &mut memory,
                &mut vm,
            )
            .unwrap();
        let port = word(&reply, 4);
        let (complex, body) = mach
            .iokit_request(port, 2805, &string(b"model"), &mut memory, &mut vm)
            .unwrap();
        assert!(complex);
        let mut xml = vec![0; word(&body, 8) as usize];
        assert!(memory.read_raw(word(&body, 4), &mut xml));
        assert_eq!(xml, b"<data ID=\"0\">aVBob25lMywxAA==</data>\0");
        let mut malformed = string(b"model");
        malformed[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            mach.iokit_request(port, 2805, &malformed, &mut memory, &mut vm),
            Err(SEND_INVALID_DATA)
        );
    }
}
