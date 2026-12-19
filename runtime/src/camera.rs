//! Camera callbacks for the verified iPhone3,1 iOS 6.0 firmware.

use crate::{guest_call::GuestStack, mach::Mach, vm::Vm};
use flate2::{write::ZlibEncoder, Compression, Crc};
use pqcpu::cpu::{Cpu, State};
use pqcpu::mem::PAGE_SIZE;
use pqcpu::{state_reg_write, REG_PC_INTERWORK};
use std::collections::VecDeque;
use std::io::{self, Write};
use std::time::{Duration, Instant};

pub const WIDTH: usize = 480;
pub const HEIGHT: usize = 640;
pub const FRAME_BYTES: usize = WIDTH * HEIGHT * 4;
const PHOTO_CAPACITY: u32 = 1 << 20;
const INTERVAL: Duration = Duration::from_millis(100);

// Addresses in the dyld cache validated by Process::start_ios6_window_server.
const OBJC_GET_CLASS: u32 = 0x31a22f45;
const SEL_REGISTER_NAME: u32 = 0x31a209e1;
const OBJC_MSG_SEND: u32 = 0x31a225a1;
const GET_METHOD_IMPLEMENTATION: u32 = 0x31a24631;
const RUN_LOOP_TIMER_CREATE: u32 = 0x3219d989;
const RUN_LOOP_ADD_TIMER: u32 = 0x3219dc51;
const RUN_LOOP_GET_MAIN: u32 = 0x321a7abd;
const RUN_LOOP_COMMON_MODES: u32 = 0x3997f3a4;
const IO_SURFACE_LOOKUP: u32 = 0x356a65dd;
const IMAGE_JPEG_REPRESENTATION: u32 = 0x34f08441;
const WRITE_TO_SAVED_PHOTOS_ALBUM: u32 = 0x3500d765;

#[derive(Clone, Copy)]
enum Value {
    Number(u32),
    Scratch,
    Result(usize),
}

use Value::{Number as N, Result as R, Scratch};

enum Step {
    Text(&'static [u8]),
    Call(u32, Vec<Value>, usize),
    Require(usize, &'static str),
    Hook(usize, Hook),
}

#[derive(Clone, Copy)]
enum Hook {
    Ready,
    Shutter,
}

#[derive(Default)]
struct Calls(VecDeque<Step>);

impl Calls {
    fn text_call(&mut self, function: u32, text: &'static [u8], dst: usize) {
        self.0.push_back(Step::Text(text));
        self.call(function, &[Scratch], dst);
    }

    fn call(&mut self, function: u32, args: &[Value], dst: usize) {
        self.0.push_back(Step::Call(function, args.to_vec(), dst));
    }

    fn message(&mut self, receiver: Value, selector: &'static [u8], args: &[Value], dst: usize) {
        const SELECTOR: usize = 0;
        self.text_call(SEL_REGISTER_NAME, selector, SELECTOR);
        let mut words = vec![receiver, R(SELECTOR)];
        words.extend_from_slice(args);
        self.0.push_back(Step::Call(OBJC_MSG_SEND, words, dst));
    }

    fn require(&mut self, slot: usize, what: &'static str) {
        self.0.push_back(Step::Require(slot, what));
    }

    fn hook(&mut self, slot: usize, kind: Hook) {
        self.0.push_back(Step::Hook(slot, kind));
    }
}

#[derive(Clone, Copy)]
enum Work {
    Timer,
    Open,
    Refresh,
    Photo,
}

struct Invocation {
    saved: State,
    thread: u32,
    stack: GuestStack,
    results: [u32; 9],
    return_slot: usize,
    calls: Calls,
    work: Work,
}

pub(crate) struct Camera {
    stub: u32,
    observer: u32,
    photo: u32,
    surface_id: u32,
    surface_pixels: u32,
    layer: u32,
    next_update: Instant,
    open_after: Instant,
    timer: bool,
    readiness: [u32; 2],
    shutter: u32,
    invocation: Option<Invocation>,
    pixels: Vec<u8>,
    host_pixels: Option<Vec<u8>>,
}

impl Camera {
    pub(crate) fn install(cpu: &mut Cpu, mach: &mut Mach, vm: &mut Vm) -> io::Result<Self> {
        let stub = vm
            .allocate(&mut cpu.mem, PAGE_SIZE, 3)
            .map_err(camera_error)?;
        // The first instruction is a no-op timer callback. The second is the return breakpoint.
        if !cpu.mem.write_raw(stub, &[0x70, 0x47, 0x00, 0xbf])
            || !cpu.mem.protect(stub, u64::from(PAGE_SIZE), 5)
        {
            return Err(io::Error::other("cannot install the Camera trampoline"));
        }
        breakpoint(cpu, stub + 2);
        let (surface_id, surface_pixels) = mach
            .camera_preview_surface(vm, &mut cpu.mem)
            .map_err(camera_error)?;
        let photo = vm
            .allocate(&mut cpu.mem, PHOTO_CAPACITY, 3)
            .map_err(camera_error)?;
        let now = Instant::now();
        Ok(Self {
            stub,
            observer: 0,
            photo,
            surface_id,
            surface_pixels,
            layer: 0,
            next_update: now,
            open_after: now + Duration::from_secs(2),
            timer: false,
            readiness: [0; 2],
            shutter: 0,
            invocation: None,
            pixels: vec![0; FRAME_BYTES],
            host_pixels: None,
        })
    }

    pub(crate) fn offer_frame(&mut self, pixels: &[u8]) -> bool {
        if pixels.len() != FRAME_BYTES {
            return false;
        }
        self.host_pixels
            .get_or_insert_with(|| vec![0; FRAME_BYTES])
            .copy_from_slice(pixels);
        true
    }

    pub(crate) fn clear_frame(&mut self) {
        self.host_pixels = None;
    }

    pub(crate) fn set_observer(&mut self, cpu: &mut Cpu, address: u32) {
        if self.observer != 0 {
            cpu.breaks.remove(&self.observer);
        }
        self.observer = address;
        if address != 0 {
            breakpoint(cpu, address);
        }
    }

    pub(crate) fn on_break(&mut self, cpu: &mut Cpu, thread: u32) -> io::Result<bool> {
        let address = cpu.st.r[15];
        if address == self.stub + 2 {
            self.advance(cpu, thread, Some(cpu.st.r[0]))?;
        } else if self.readiness.contains(&address) {
            cpu.st.r[0] = 1;
            return_to_caller(cpu);
        } else if self.invocation.is_some() {
            return Ok(false);
        } else if address == self.observer {
            let now = Instant::now();
            let work = if !self.timer {
                Some(Work::Timer)
            } else if now < self.next_update {
                None
            } else if self.layer != 0 {
                Some(Work::Refresh)
            } else if now >= self.open_after {
                Some(Work::Open)
            } else {
                None
            };
            if let Some(work) = work {
                self.next_update = now + INTERVAL;
                self.start(cpu, thread, work, now)?;
            } else {
                cpu.skip_break = true;
            }
        } else if address == self.shutter {
            self.start(cpu, thread, Work::Photo, Instant::now())?;
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    fn start(&mut self, cpu: &mut Cpu, thread: u32, work: Work, now: Instant) -> io::Result<()> {
        let mut calls = Calls::default();
        match work {
            Work::Timer => {
                let mut modes = [0; 4];
                if !cpu.mem.read_raw(RUN_LOOP_COMMON_MODES, &mut modes) {
                    return Err(io::Error::other("cannot read the Camera run-loop modes"));
                }
                let interval = INTERVAL.as_secs_f64().to_bits();
                // Darwin's ARMv7 ABI passes the double following the fire date in r3 and on the stack.
                calls.call(
                    RUN_LOOP_TIMER_CREATE,
                    &[
                        N(0),
                        N(0),
                        N(0),
                        N(interval as u32),
                        N((interval >> 32) as u32),
                        N(0),
                        N(0),
                        N(self.stub | 1),
                        N(0),
                    ],
                    1,
                );
                calls.require(1, "preview timer");
                calls.call(RUN_LOOP_GET_MAIN, &[], 2);
                calls.call(
                    RUN_LOOP_ADD_TIMER,
                    &[R(2), R(1), N(u32::from_le_bytes(modes))],
                    0,
                );
            }
            Work::Open => {
                self.update_preview(cpu, now)?;
                calls.text_call(OBJC_GET_CLASS, b"PLCameraController\0", 1);
                calls.message(R(1), b"sharedInstance\0", &[], 2);
                calls.message(R(2), b"delegate\0", &[], 3);
                calls.require(3, "preview view");
                calls.call(IO_SURFACE_LOOKUP, &[N(self.surface_id)], 4);
                calls.require(4, "preview IOSurface");
                calls.text_call(OBJC_GET_CLASS, b"CALayer\0", 5);
                calls.message(R(5), b"layer\0", &[], 6);
                calls.require(6, "preview layer");
                calls.message(
                    R(6),
                    b"setFrame:\0",
                    &[N(0), N(0), N(320.0f32.to_bits()), N(427.0f32.to_bits())],
                    0,
                );
                calls.message(R(6), b"setContents:\0", &[R(4)], 0);
                calls.message(R(3), b"layer\0", &[], 7);
                calls.message(R(7), b"insertSublayer:atIndex:\0", &[R(6), N(1)], 0);
                for (selector, hook) in [
                    (b"isReady\0".as_slice(), Hook::Ready),
                    (b"canCapturePhoto\0", Hook::Ready),
                    (b"capturePhoto\0", Hook::Shutter),
                ] {
                    calls.text_call(SEL_REGISTER_NAME, selector, 8);
                    calls.call(GET_METHOD_IMPLEMENTATION, &[R(1), R(8)], 8);
                    calls.hook(8, hook);
                }
                calls.message(R(3), b"cameraControllerPreviewDidStart:\0", &[R(2)], 0);
            }
            Work::Refresh => {
                self.update_preview(cpu, now)?;
                calls.message(N(self.layer), b"setContentsChanged\0", &[], 0);
            }
            Work::Photo => {
                let photo = encode_png(&self.pixels)?;
                if photo.len() > PHOTO_CAPACITY as usize || !cpu.mem.write_raw(self.photo, &photo) {
                    return Err(io::Error::other("cannot stage the captured Camera image"));
                }
                calls.text_call(OBJC_GET_CLASS, b"NSData\0", 1);
                calls.message(
                    R(1),
                    b"dataWithBytes:length:\0",
                    &[N(self.photo), N(photo.len() as u32)],
                    2,
                );
                calls.text_call(OBJC_GET_CLASS, b"UIImage\0", 3);
                calls.message(R(3), b"imageWithData:\0", &[R(2)], 4);
                calls.require(4, "captured image");
                calls.call(IMAGE_JPEG_REPRESENTATION, &[R(4), N(0.9f32.to_bits())], 5);
                calls.require(5, "captured JPEG");
                calls.message(R(3), b"imageWithData:\0", &[R(5)], 4);
                calls.require(4, "decoded JPEG");
                calls.call(WRITE_TO_SAVED_PHOTOS_ALBUM, &[R(4), N(0), N(0), N(0)], 0);
            }
        }
        self.invocation = Some(Invocation {
            saved: cpu.st,
            thread,
            stack: GuestStack::from_cpu(cpu)?,
            results: [0; 9],
            return_slot: 0,
            calls,
            work,
        });
        self.advance(cpu, thread, None)
    }

    fn advance(&mut self, cpu: &mut Cpu, thread: u32, value: Option<u32>) -> io::Result<()> {
        let active = self
            .invocation
            .as_mut()
            .filter(|active| active.thread == thread)
            .ok_or_else(|| io::Error::other("unexpected Camera trampoline return"))?;
        if let Some(value) = value {
            active.results[active.return_slot] = value;
        }
        let scratch = active.stack.scratch();
        while let Some(step) = active.calls.0.pop_front() {
            match step {
                Step::Text(text) => {
                    if !cpu.mem.write_raw(scratch, text) {
                        return Err(io::Error::other("cannot write a Camera selector"));
                    }
                }
                Step::Call(function, args, dst) => {
                    let args: Vec<_> = args
                        .into_iter()
                        .map(|arg| match arg {
                            N(value) => value,
                            R(slot) => active.results[slot],
                            Scratch => scratch,
                        })
                        .collect();
                    active.return_slot = dst;
                    return active.stack.call(cpu, function, &args, self.stub + 2);
                }
                Step::Require(slot, what) if active.results[slot] == 0 => {
                    let active = self.invocation.take().unwrap();
                    finish(cpu, &active);
                    if matches!(active.work, Work::Open) && slot == 3 {
                        // The app can enter the main run loop before setting up its camera view.
                        return Ok(());
                    }
                    return Err(io::Error::other(format!(
                        "guest Camera did not create its {what}"
                    )));
                }
                Step::Require(..) => (),
                Step::Hook(slot, kind) => {
                    let address = active.results[slot] & !1;
                    if address == 0 {
                        return Err(io::Error::other("missing Camera controller method"));
                    }
                    match kind {
                        Hook::Ready => {
                            let target = self
                                .readiness
                                .iter_mut()
                                .find(|target| **target == 0)
                                .ok_or_else(|| {
                                    io::Error::other("unexpected Camera readiness hook")
                                })?;
                            *target = address;
                        }
                        Hook::Shutter => self.shutter = address,
                    }
                    breakpoint(cpu, address);
                }
            }
        }
        let active = self.invocation.take().unwrap();
        match active.work {
            Work::Timer => self.timer = true,
            Work::Open => self.layer = active.results[6],
            _ => (),
        }
        finish(cpu, &active);
        Ok(())
    }

    fn update_preview(&mut self, cpu: &mut Cpu, now: Instant) -> io::Result<()> {
        if let Some(host) = &self.host_pixels {
            self.pixels.copy_from_slice(host);
        } else {
            fill_color_bars(
                &mut self.pixels,
                now.saturating_duration_since(self.open_after),
            );
        }
        if cpu.mem.write_raw(self.surface_pixels, &self.pixels) {
            Ok(())
        } else {
            Err(io::Error::other("cannot write the Camera preview surface"))
        }
    }
}

fn fill_color_bars(pixels: &mut [u8], elapsed: Duration) {
    let shift = (elapsed.as_secs_f64() * 60.0) as usize % WIDTH;
    let mut row = [0; WIDTH * 4];
    for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
        let band = ((x + shift) % WIDTH) * 8 / WIDTH;
        pixel.copy_from_slice(&[
            255 * (band & 1) as u8,
            255 * ((band >> 1) & 1) as u8,
            255 * ((band >> 2) & 1) as u8,
            255,
        ]);
    }
    for target in pixels.chunks_exact_mut(WIDTH * 4) {
        target.copy_from_slice(&row);
    }
}

fn finish(cpu: &mut Cpu, active: &Invocation) {
    cpu.st = active.saved;
    if matches!(active.work, Work::Photo) {
        return_to_caller(cpu);
    } else {
        cpu.skip_break = true;
    }
}

fn return_to_caller(cpu: &mut Cpu) {
    let link = cpu.st.r[14];
    state_reg_write(&mut cpu.st, REG_PC_INTERWORK, u64::from(link));
}

fn breakpoint(cpu: &mut Cpu, address: u32) {
    cpu.breaks.insert(address);
    cpu.mark(address);
}

fn camera_error(status: u32) -> io::Error {
    io::Error::other(format!(
        "cannot allocate guest Camera memory ({status:#010x})"
    ))
}

fn encode_png(pixels: &[u8]) -> io::Result<Vec<u8>> {
    let mut output = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = [0; 13];
    header[..4].copy_from_slice(&(WIDTH as u32).to_be_bytes());
    header[4..8].copy_from_slice(&(HEIGHT as u32).to_be_bytes());
    header[8..10].copy_from_slice(&[8, 2]); // RGB8
    png_chunk(&mut output, b"IHDR", &header);
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    let mut scanline = [0; 1 + WIDTH * 3];
    for row in pixels.chunks_exact(WIDTH * 4) {
        for (src, rgb) in row.chunks_exact(4).zip(scanline[1..].chunks_exact_mut(3)) {
            rgb.copy_from_slice(&[src[2], src[1], src[0]]);
        }
        encoder.write_all(&scanline)?;
    }
    png_chunk(&mut output, b"IDAT", &encoder.finish()?);
    png_chunk(&mut output, b"IEND", &[]);
    Ok(output)
}

fn png_chunk(output: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    output.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    let start = output.len();
    output.extend_from_slice(kind);
    output.extend_from_slice(payload);
    let mut crc = Crc::new();
    crc.update(&output[start..]);
    output.extend_from_slice(&crc.sum().to_be_bytes());
}
