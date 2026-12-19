//! Coalesce tiny UIKit pattern tiles on the verified iPhone3,1 iOS 6.0 cache.

use crate::{guest_call::GuestStack, vm::Vm};
use pqcpu::cpu::{Cpu, State};
use pqcpu::mem::PAGE_SIZE;
use std::collections::HashMap;
use std::io;

const INIT_WITH_PATTERN_IMAGE: u32 = 0x34e37810;
const REGISTER_SELECTOR: u32 = 0x31a209e1;
const MSG_SEND: u32 = 0x31a225a1;
const MSG_SEND_STRET: u32 = 0x31a22681;
const BEGIN_IMAGE_CONTEXT: u32 = 0x34db4319;
const CURRENT_CONTEXT_IMAGE: u32 = 0x34db45f5;
const END_IMAGE_CONTEXT: u32 = 0x34db46c5;
const SELECTORS: &[&[u8]] = &[b"size\0", b"scale\0", b"drawAsPatternInRect:\0"];
const MIN_TILE: f32 = 64.0;
const MAX_TILE: f32 = 512.0;

pub(crate) struct PatternTiles {
    returned: u32,
    selectors: [u32; 3],
    calls: HashMap<u32, Enlargement>,
}

struct Enlargement {
    saved: State,
    stack: GuestStack,
    image: u32,
    phase: Phase,
    size: [u32; 2],
}

enum Phase {
    Selector(usize),
    Size,
    Scale,
    Begin,
    Draw,
    Image,
    End(u32),
}

impl PatternTiles {
    pub(crate) fn install(cpu: &mut Cpu, vm: &mut Vm) -> io::Result<Self> {
        let returned = vm.allocate(&mut cpu.mem, PAGE_SIZE, 3).map_err(|status| {
            io::Error::other(format!(
                "cannot allocate UIKit pattern callback ({status:#010x})"
            ))
        })?;
        if !cpu.mem.write_raw(returned, &[0x00, 0xbf])
            || !cpu.mem.protect(returned, u64::from(PAGE_SIZE), 5)
        {
            return Err(io::Error::other(
                "cannot install the UIKit pattern callback",
            ));
        }
        for address in [INIT_WITH_PATTERN_IMAGE, returned] {
            cpu.breaks.insert(address);
            cpu.mark(address);
        }
        Ok(Self {
            returned,
            selectors: [0; 3],
            calls: HashMap::new(),
        })
    }

    pub(crate) fn on_break(&mut self, cpu: &mut Cpu, thread: u32) -> io::Result<bool> {
        let address = cpu.st.r[15];
        if address == self.returned {
            self.advance(cpu, thread)?;
        } else if address == INIT_WITH_PATTERN_IMAGE {
            if cpu.st.r[2] == 0 || self.calls.contains_key(&thread) {
                // Drawing into the larger tile calls initWithPatternImage: itself.
                cpu.skip_break = true;
            } else {
                self.start(cpu, thread)?;
            }
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    fn start(&mut self, cpu: &mut Cpu, thread: u32) -> io::Result<()> {
        let mut call = Enlargement {
            saved: cpu.st,
            stack: GuestStack::from_cpu(cpu)?,
            image: cpu.st.r[2],
            phase: Phase::Size,
            size: [0; 2],
        };
        self.resolve_selectors(cpu, &mut call)?;
        self.calls.insert(thread, call);
        Ok(())
    }

    fn advance(&mut self, cpu: &mut Cpu, thread: u32) -> io::Result<()> {
        let mut call = self
            .calls
            .remove(&thread)
            .ok_or_else(|| io::Error::other("unexpected UIKit pattern callback return"))?;
        let result = cpu.st.r[0];
        match call.phase {
            Phase::Selector(index) => {
                if result == 0 {
                    return Ok(finish(cpu, call, 0));
                }
                self.selectors[index] = result;
                self.resolve_selectors(cpu, &mut call)?;
            }
            Phase::Size => {
                let mut size = [0; 8];
                if !cpu.mem.read_raw(call.stack.scratch(), &mut size) {
                    return Err(io::Error::other("cannot read UIKit pattern dimensions"));
                }
                let width = f32::from_le_bytes(size[..4].try_into().unwrap());
                let height = f32::from_le_bytes(size[4..].try_into().unwrap());
                let Some(size) = enlarged_size(width, height) else {
                    return Ok(finish(cpu, call, 0));
                };
                call.size = size.map(f32::to_bits);
                call.phase = Phase::Scale;
                call.stack.call(
                    cpu,
                    MSG_SEND,
                    &[call.image, self.selectors[1]],
                    self.returned,
                )?;
            }
            Phase::Scale => {
                let [width, height] = call.size;
                call.phase = Phase::Begin;
                call.stack.call(
                    cpu,
                    BEGIN_IMAGE_CONTEXT,
                    &[width, height, 0, result],
                    self.returned,
                )?;
            }
            Phase::Begin => {
                let [width, height] = call.size;
                call.phase = Phase::Draw;
                call.stack.call(
                    cpu,
                    MSG_SEND,
                    &[call.image, self.selectors[2], 0, 0, width, height],
                    self.returned,
                )?;
            }
            Phase::Draw => {
                call.phase = Phase::Image;
                call.stack
                    .call(cpu, CURRENT_CONTEXT_IMAGE, &[], self.returned)?;
            }
            Phase::Image => {
                call.phase = Phase::End(result);
                call.stack
                    .call(cpu, END_IMAGE_CONTEXT, &[], self.returned)?;
            }
            Phase::End(image) => return Ok(finish(cpu, call, image)),
        }
        self.calls.insert(thread, call);
        Ok(())
    }

    fn resolve_selectors(&self, cpu: &mut Cpu, call: &mut Enlargement) -> io::Result<()> {
        let scratch = call.stack.scratch();
        if let Some(index) = self.selectors.iter().position(|&selector| selector == 0) {
            if !cpu.mem.write_raw(scratch, SELECTORS[index]) {
                return Err(io::Error::other("cannot write a UIKit pattern selector"));
            }
            call.phase = Phase::Selector(index);
            call.stack
                .call(cpu, REGISTER_SELECTOR, &[scratch], self.returned)
        } else {
            call.phase = Phase::Size;
            call.stack.call(
                cpu,
                MSG_SEND_STRET,
                &[scratch, call.image, self.selectors[0]],
                self.returned,
            )
        }
    }
}

fn finish(cpu: &mut Cpu, call: Enlargement, image: u32) {
    cpu.st = call.saved;
    if image != 0 {
        cpu.st.r[2] = image;
    }
    cpu.skip_break = true;
}

fn enlarged_size(width: f32, height: f32) -> Option<[f32; 2]> {
    if !(0.5..=MAX_TILE).contains(&width)
        || !(0.5..=MAX_TILE).contains(&height)
        || (width >= MIN_TILE && height >= MIN_TILE)
    {
        return None;
    }
    let enlarge = |side: f32| {
        side * (MIN_TILE / side)
            .ceil()
            .clamp(1.0, (MAX_TILE / side).floor())
    };
    Some([enlarge(width), enlarge(height)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enlarges_only_tiny_tiles_by_whole_repeats() {
        assert_eq!(enlarged_size(8.0, 1.0), Some([64.0, 64.0]));
        assert_eq!(enlarged_size(256.0, 9.0), Some([256.0, 72.0]));
        assert_eq!(enlarged_size(64.0, 64.0), None);
        assert_eq!(enlarged_size(f32::NAN, 1.0), None);
        assert_eq!(enlarged_size(1.0, 513.0), None);
    }
}
