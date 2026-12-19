//! The part of the HID event system, `com.apple.iohideventsystem`, that Core Motion reads its
//! sensors from. On a phone, backboardd serves it: an app's IOHIDEventSystemClient lists the
//! accelerometer, gyroscope and compass services, sets how often each reports, and reads their events
//! from a queue in memory it shares with the server. Here the runtime is that server, and the
//! events carry the host's readings.

use super::memory_entry::MemoryEntry;
use super::{allocate_plist, append_ool, append_port, Mach, HEADER_SIZE, NDR, SEND_INVALID_DATA};
use crate::macho::word;
use crate::shared_memory::Backing;
use crate::vm::Vm;
use pqcpu::mem::Memory;
use std::rc::Rc;
use std::time::{Duration, Instant};

const SERVICE: &[u8] = b"com.apple.iohideventsystem";
const OPEN: u32 = 70000;
const COPY_MATCHING_SERVICES: u32 = 70001;
const SET_PROPERTIES_FOR_SERVICE: u32 = 70007;
const COPY_PROPERTY_FOR_SERVICE: u32 = 70008;
const SET_PROPERTIES: u32 = 70009;
const COPY_PROPERTY: u32 = 70010;
const QUEUE_CREATE: u32 = 70011;
const QUEUE_START: u32 = 70012;
const QUEUE_STOP: u32 = 70013;
const REGISTER_PROPERTY_CHANGED: u32 = 70014;
const UNREGISTER_PROPERTY_CHANGED: u32 = 70015;
const REGISTER_EVENT_FILTER: u32 = 70016;
const UNREGISTER_EVENT_FILTER: u32 = 70017;
const KERN_FAILURE: u32 = 5;
/// The queue the client asks for, and the header of the IODataQueue memory in front of it.
const MAX_QUEUE: u32 = 64 * 1024;
const QUEUE_HEADER: u32 = 12;
const ENTRY_HEADER: u32 = 4;
/// A queue entry: the event list's timestamp, options and count, then one event record.
const LIST_HEADER: usize = 16;
const RECORD_SIZE: usize = 52;
/// Device motion reads the gyroscope at 200 Hz.
const FASTEST: Duration = Duration::from_millis(5);
const SLOWEST: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Sensor {
    Accelerometer,
    Gyro,
    /// The magnetometer, which iOS calls the compass.
    Compass,
}

impl Sensor {
    const ALL: [Sensor; 3] = [Sensor::Accelerometer, Sensor::Gyro, Sensor::Compass];

    fn id(self) -> u64 {
        match self {
            Sensor::Accelerometer => 0x1_0000_0a01,
            Sensor::Gyro => 0x1_0000_0a02,
            Sensor::Compass => 0x1_0000_0a03,
        }
    }

    fn from_id(id: u64) -> Option<Self> {
        Self::ALL.into_iter().find(|sensor| sensor.id() == id)
    }

    /// The Apple vendor usage page, and the sensor's usage on it.
    fn usage(self) -> (i64, i64) {
        match self {
            Sensor::Accelerometer => (0xff00, 3),
            Sensor::Gyro => (0xff00, 9),
            Sensor::Compass => (0xff00, 10),
        }
    }

    fn event_type(self) -> u32 {
        match self {
            Sensor::Accelerometer => 13,
            Sensor::Gyro => 20,
            Sensor::Compass => 21,
        }
    }

    fn properties(self) -> plist::Dictionary {
        let (page, usage) = self.usage();
        let mut pair = plist::Dictionary::new();
        pair.insert("DeviceUsagePage".into(), page.into());
        pair.insert("DeviceUsage".into(), usage.into());
        let mut properties = plist::Dictionary::new();
        properties.insert("PrimaryUsagePage".into(), page.into());
        properties.insert("PrimaryUsage".into(), usage.into());
        properties.insert("DeviceUsagePairs".into(), vec![plist::Value::Dictionary(pair)].into());
        properties.insert("Built-In".into(), true.into());
        properties.insert("Transport".into(), "SPI".into());
        properties
    }
}

#[derive(Default)]
pub(super) struct HidEvents {
    service: u32,
    connections: Vec<u32>,
    /// How often each sensor reports, once the client asks for its events.
    intervals: [Option<Duration>; 3],
    last: [Option<Instant>; 3],
    /// Which sensors the host has readings for.
    fed: [bool; 3],
    queue: Option<Queue>,
}

struct Queue {
    backing: Rc<Backing>,
    mapped: u64,
    size: u32,
    notify: u32,
    started: bool,
}

impl HidEvents {
    pub(super) fn owns(&self, port: u32) -> bool {
        self.service != 0 && (port == self.service || self.connections.contains(&port))
    }

    pub(super) fn expects_complex(&self, port: u32, id: u32) -> bool {
        self.owns(port) && matches!(id, OPEN | COPY_MATCHING_SERVICES | SET_PROPERTIES_FOR_SERVICE
            | COPY_PROPERTY_FOR_SERVICE | SET_PROPERTIES | COPY_PROPERTY | QUEUE_CREATE)
    }

    /// How often the host should read each sensor for this guest, if at all.
    pub(crate) fn interval(&self, sensor: Sensor) -> Option<Duration> {
        self.queue.as_ref().filter(|queue| queue.started)?;
        self.intervals[sensor as usize]
    }
}

impl Mach {
    pub(crate) fn install_hid_events(&mut self) -> Option<()> {
        if self.services.contains_key(SERVICE) {
            return Some(());
        }
        let port = self.allocate_name()?;
        self.services.insert(SERVICE.to_vec(), port);
        self.hid_events.service = port;
        Some(())
    }

    pub(crate) fn hid_interval(&self, sensor: Sensor) -> Option<Duration> {
        self.hid_events.interval(sensor)
    }

    /// When the next reading the client wants is due, so the guest wakes for it.
    pub(crate) fn hid_deadline(&self) -> Option<Instant> {
        let events = &self.hid_events;
        events.queue.as_ref().filter(|queue| queue.started)?;
        Sensor::ALL
            .into_iter()
            .filter(|sensor| events.fed[*sensor as usize])
            .filter_map(|sensor| {
                let slot = sensor as usize;
                let interval = events.intervals[slot]?;
                Some(events.last[slot].map_or_else(Instant::now, |last| last + interval))
            })
            .min()
    }

    /// The one-way requests: starting and stopping the event queue, and filter changes.
    pub(super) fn hid_oneway(&mut self, id: u32, bits: u32, body: &[u8]) -> Result<(), u32> {
        if bits != 0x13 {
            return Err(SEND_INVALID_DATA);
        }
        match id {
            QUEUE_START | QUEUE_STOP if body.is_empty() => {
                if let Some(queue) = self.hid_events.queue.as_mut() {
                    queue.started = id == QUEUE_START;
                }
                Ok(())
            }
            UNREGISTER_EVENT_FILTER | UNREGISTER_PROPERTY_CHANGED => Ok(()),
            _ => Err(SEND_INVALID_DATA),
        }
    }

    pub(super) fn hid_request(
        &mut self,
        destination: u32,
        id: u32,
        body: &[u8],
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<(bool, Vec<u8>), u32> {
        let mut reply = Vec::new();
        if destination == self.hid_events.service {
            // open(client port): a connection of its own for this client.
            if id != OPEN || body.len() != 16 || word(body, 0) != 1 || body[11] != 0 {
                return Err(SEND_INVALID_DATA);
            }
            let (client, disposition) = (word(body, 4), body[14]);
            if disposition == 17 && self.send_rights.contains_key(&client) {
                self.deallocate_send(super::TASK_PORT, client);
            }
            let connection = self.allocate_name().ok_or(SEND_INVALID_DATA)?;
            self.hid_events.connections.push(connection);
            append_port(&mut reply, self.issue_send(connection), 17);
            return Ok((true, reply));
        }
        match id {
            COPY_MATCHING_SERVICES => {
                let [matching] = super::configd::ool_data::<1>(body, memory)?;
                let matching = plist::Value::from_reader(std::io::Cursor::new(matching)).ok();
                let services: Vec<plist::Value> = Sensor::ALL
                    .into_iter()
                    .filter(|sensor| matches(matching.as_ref(), *sensor))
                    .map(|sensor| plist::Value::Integer(sensor.id().into()))
                    .collect();
                let (services, services_length) = allocate_plist(services.into(), memory, vm)?;
                let (token, token_length) = allocate_plist(0.into(), memory, vm)?;
                // The notification's ID comes first, then the services.
                reply.extend(2u32.to_le_bytes());
                append_ool(&mut reply, token, token_length);
                append_ool(&mut reply, services, services_length);
                reply.extend(NDR);
                reply.extend(token_length.to_le_bytes());
                reply.extend(services_length.to_le_bytes());
                Ok((true, reply))
            }
            SET_PROPERTIES_FOR_SERVICE => {
                let (sensor, properties) = service_and_data(body, memory)?;
                let interval = plist::Value::from_reader(std::io::Cursor::new(properties))
                    .ok()
                    .and_then(|value| value.into_dictionary())
                    .and_then(|properties| properties.get("ReportInterval").and_then(number));
                if let (Some(sensor), Some(micros)) = (sensor, interval) {
                    let slot = sensor as usize;
                    self.hid_events.intervals[slot] = (micros > 0).then(|| {
                        Duration::from_micros(micros as u64).clamp(FASTEST, SLOWEST)
                    });
                    self.hid_events.last[slot] = None;
                }
                Ok((false, success()))
            }
            COPY_PROPERTY_FOR_SERVICE => {
                let (sensor, key) = service_and_data(body, memory)?;
                let key = plist::Value::from_reader(std::io::Cursor::new(key)).ok();
                let value = sensor.zip(key.as_ref().and_then(|key| key.as_string())).and_then(
                    |(sensor, key)| sensor.properties().get(key).cloned(),
                );
                let (address, length) = match value {
                    Some(value) => allocate_plist(value, memory, vm)?,
                    None => (0, 0),
                };
                reply.extend(1u32.to_le_bytes());
                append_ool(&mut reply, address, length);
                reply.extend(NDR);
                reply.extend(length.to_le_bytes());
                // The routine's own result follows the length.
                reply.extend(0u32.to_le_bytes());
                Ok((true, reply))
            }
            QUEUE_CREATE => {
                // queue_create(notification port, size): the queue's memory comes back.
                if body.len() != 28 || word(body, 0) != 1 || body[14] != 20 || body[16..24] != NDR {
                    return Err(SEND_INVALID_DATA);
                }
                let (notify, size) = (word(body, 4), word(body, 24));
                if !self.replies.contains_key(&notify) || !(1024..=MAX_QUEUE).contains(&size) {
                    reply.extend(NDR);
                    reply.extend(KERN_FAILURE.to_le_bytes());
                    return Ok((false, reply));
                }
                // The client maps the queue's size plus the IODataQueue header, rounded to pages.
                let (entry, backing) = MemoryEntry::shared(u64::from(size + QUEUE_HEADER + 28))?;
                let mapped = entry.size;
                let view = backing.pointer_to_view(0, mapped).map_err(|_| SEND_INVALID_DATA)?;
                // The runtime serves this on the guest's thread, and the client maps it later.
                unsafe { view.cast::<u32>().write_unaligned(size) };
                let name = self.register_memory_entry(entry)?;
                self.hid_events.queue = Some(Queue { backing, mapped, size, notify, started: false });
                append_port(&mut reply, name, 17);
                Ok((true, reply))
            }
            // System-wide properties, such as keeping event timestamps: nothing to change here.
            SET_PROPERTIES => {
                super::configd::ool_data::<1>(body, memory)?;
                Ok((false, success()))
            }
            // Event filters and property notifications aren't offered.
            REGISTER_EVENT_FILTER | REGISTER_PROPERTY_CHANGED | COPY_PROPERTY => {
                reply.extend(NDR);
                reply.extend(KERN_FAILURE.to_le_bytes());
                Ok((false, reply))
            }
            _ => Err(SEND_INVALID_DATA),
        }
    }

    /// Queues the host's latest readings for each sensor the client reads, at its rate.
    pub(crate) fn deliver_hid_motion(
        &mut self,
        now: Instant,
        acceleration: Option<[f32; 3]>,
        rotation: Option<[f32; 3]>,
        field: Option<[f32; 3]>,
    ) {
        let timestamp = self.monotonic_ticks();
        let events = &mut self.hid_events;
        events.fed = [acceleration.is_some(), rotation.is_some(), field.is_some()];
        let Some(queue) = events.queue.as_mut().filter(|queue| queue.started) else {
            return;
        };
        let mut queued = false;
        for (sensor, reading) in [(Sensor::Accelerometer, acceleration), (Sensor::Gyro, rotation), (Sensor::Compass, field)] {
            let slot = sensor as usize;
            let (Some(interval), Some(reading)) = (events.intervals[slot], reading) else {
                continue;
            };
            let due = events.last[slot].map(|last| last + interval);
            if due.is_some_and(|due| now < due) {
                continue;
            }
            // Keep to the rate when the guest woke a little late, without catching up a backlog.
            events.last[slot] = Some(due.filter(|due| now.duration_since(*due) < interval).unwrap_or(now));
            queued |= queue.push(&event(sensor, reading, timestamp));
        }
        let notify = queue.notify;
        if queued
            && self
                .replies
                .get(&notify)
                .is_some_and(|port| port.messages.is_empty())
        {
            // IODataQueue's notification: a bare header with message ID 0.
            let message: Vec<_> = [17u32 << 8, HEADER_SIZE as u32, 0, notify, 0, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            self.enqueue(notify, message);
        }
    }
}

impl Queue {
    /// Adds an entry as IODataQueueEnqueue does. Returns false when the queue is full.
    fn push(&mut self, data: &[u8]) -> bool {
        let Ok(view) = self.backing.pointer_to_view(0, self.mapped) else {
            return false;
        };
        let word = |index: u32| unsafe { view.add(index as usize * 4).cast::<u32>().read_unaligned() };
        let set = |index: u32, value: u32| unsafe {
            view.add(index as usize * 4).cast::<u32>().write_unaligned(value)
        };
        let (size, head, tail) = (self.size, word(1), word(2));
        let length = data.len() as u32;
        let entry = length.next_multiple_of(4) + ENTRY_HEADER;
        let write = |offset: u32| unsafe {
            let at = view.add((QUEUE_HEADER + offset) as usize);
            at.cast::<u32>().write_unaligned(length);
            std::ptr::copy_nonoverlapping(data.as_ptr(), at.add(ENTRY_HEADER as usize), data.len());
        };
        let new_tail = if tail >= head {
            if tail + entry <= size {
                write(tail);
                tail + entry
            } else if head > entry {
                write(0);
                if size - tail >= ENTRY_HEADER {
                    // Tells the reader to wrap around to the start.
                    unsafe { view.add((QUEUE_HEADER + tail) as usize).cast::<u32>().write_unaligned(length) };
                }
                entry
            } else {
                return false;
            }
        } else if head - tail > entry {
            write(tail);
            tail + entry
        } else {
            return false;
        };
        set(2, new_tail);
        true
    }
}

/// A one-event list with a motion event, as IOHIDEventCreateWithData reads it. The axes are
/// 16.16 fixed point: g for the accelerometer, degrees a second for the gyro, which Core Motion
/// turns into radians a second, and microtesla for the compass.
fn event(sensor: Sensor, reading: [f32; 3], timestamp: u64) -> Vec<u8> {
    let scale = match sensor {
        Sensor::Accelerometer | Sensor::Compass => 1.0,
        Sensor::Gyro => 180.0 / std::f32::consts::PI,
    };
    let [x, y, z] = reading.map(|axis| axis * scale);
    let mut bytes = Vec::with_capacity(LIST_HEADER + RECORD_SIZE);
    bytes.extend(timestamp.to_le_bytes());
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(1u32.to_le_bytes());
    bytes.extend((RECORD_SIZE as u32).to_le_bytes());
    bytes.extend(sensor.event_type().to_le_bytes());
    bytes.extend(timestamp.to_le_bytes());
    bytes.extend([0; 8]);
    bytes.extend(sensor.id().to_le_bytes());
    for value in [x, y, z] {
        bytes.extend(((value * 65536.0).round() as i32).to_le_bytes());
    }
    bytes.extend([0; 8]);
    bytes
}

/// A routine's reply: the MIG return code, then the routine's own result.
fn success() -> Vec<u8> {
    let mut reply = NDR.to_vec();
    reply.extend(0u32.to_le_bytes());
    reply.extend(0u32.to_le_bytes());
    reply
}

fn number(value: &plist::Value) -> Option<i64> {
    value.as_signed_integer().or_else(|| value.as_real().map(|real| real as i64))
}

/// Whether a client's matching, one dictionary or a list of them, picks this sensor.
fn matches(matching: Option<&plist::Value>, sensor: Sensor) -> bool {
    let properties = sensor.properties();
    let one = |value: &plist::Value| {
        value.as_dictionary().is_some_and(|wanted| {
            wanted.iter().all(|(key, value)| match key.as_str() {
                "PrimaryUsagePage" | "PrimaryUsage" | "DeviceUsagePage" | "DeviceUsage" => {
                    let (page, usage) = sensor.usage();
                    let want = number(value);
                    want == Some(if key.ends_with("Page") { page } else { usage })
                }
                _ => properties.get(key) == Some(value),
            })
        })
    };
    match matching {
        None => true,
        Some(plist::Value::Array(list)) => list.is_empty() || list.iter().any(one),
        Some(value) => one(value),
    }
}

/// The service and the out-of-line property list of a per-service request. The service's ID
/// comes first, as a property list of its own.
fn service_and_data(body: &[u8], memory: &Memory) -> Result<(Option<Sensor>, Vec<u8>), u32> {
    let [service, data] = super::configd::ool_data::<2>(body, memory)?;
    let service = plist::Value::from_reader(std::io::Cursor::new(service)).ok();
    let sensor = service
        .as_ref()
        .and_then(|value| value.as_unsigned_integer().or_else(|| value.as_signed_integer().map(|id| id as u64)))
        .and_then(Sensor::from_id);
    Ok((sensor, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(size: u32) -> Queue {
        let (entry, backing) = MemoryEntry::shared(u64::from(size + QUEUE_HEADER)).unwrap();
        Queue { backing, mapped: entry.size, size, notify: 0, started: true }
    }

    fn words(queue: &Queue) -> [u32; 3] {
        let view = queue.backing.pointer_to_view(0, queue.mapped).unwrap();
        std::array::from_fn(|index| unsafe { view.add(index * 4).cast::<u32>().read_unaligned() })
    }

    fn set_head(queue: &Queue, head: u32) {
        let view = queue.backing.pointer_to_view(0, queue.mapped).unwrap();
        unsafe { view.add(4).cast::<u32>().write_unaligned(head) };
    }

    #[test]
    fn the_queue_fills_wraps_and_refuses_to_overwrite_unread_events() {
        let queue = &mut queue(200);
        let data = [7u8; 68];
        // Each entry takes 72 bytes, so two fit before the end.
        assert!(queue.push(&data));
        assert!(queue.push(&data));
        assert_eq!(words(queue)[2], 144);
        // The reader hasn't read anything, so there's no room to wrap into.
        assert!(!queue.push(&data));
        // Once it has read the first entry, the next one goes to the start.
        set_head(queue, 72);
        assert!(!queue.push(&data));
        set_head(queue, 144);
        assert!(queue.push(&data));
        assert_eq!(words(queue)[2], 72);
    }

    #[test]
    fn events_carry_the_sensor_and_fixed_point_axes() {
        let bytes = event(Sensor::Gyro, [std::f32::consts::PI, 0.0, -std::f32::consts::FRAC_PI_2], 5);
        assert_eq!(bytes.len(), LIST_HEADER + RECORD_SIZE);
        assert_eq!(word(&bytes, 12), 1);
        let record = &bytes[LIST_HEADER..];
        assert_eq!(word(record, 0), RECORD_SIZE as u32);
        assert_eq!(word(record, 4), 20);
        assert_eq!(u64::from(word(record, 24)) | u64::from(word(record, 28)) << 32, Sensor::Gyro.id());
        assert_eq!(word(record, 32) as i32, 180 << 16);
        assert_eq!(word(record, 40) as i32, -90 << 16);
    }

    #[test]
    fn matching_by_usage_picks_one_sensor() {
        let mut accelerometer = plist::Dictionary::new();
        accelerometer.insert("PrimaryUsagePage".into(), 0xff00.into());
        accelerometer.insert("PrimaryUsage".into(), 3.into());
        let accelerometer = plist::Value::Dictionary(accelerometer);
        assert!(matches(Some(&accelerometer), Sensor::Accelerometer));
        assert!(!matches(Some(&accelerometer), Sensor::Gyro));
        assert!(matches(None, Sensor::Gyro));
        assert!(matches(Some(&vec![accelerometer].into()), Sensor::Accelerometer));
        let mut compass = plist::Dictionary::new();
        compass.insert("PrimaryUsagePage".into(), 0xff00.into());
        compass.insert("PrimaryUsage".into(), 10.into());
        let compass = plist::Value::Dictionary(compass);
        assert!(matches(Some(&compass), Sensor::Compass));
        assert!(!matches(Some(&compass), Sensor::Gyro));
    }
}
