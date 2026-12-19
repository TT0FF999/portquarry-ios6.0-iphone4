//! Native acceleration for a verified legacy PVRTC decoder used by Dungeon Hunter 3 1.4.0.

mod decode;

use crate::{hash::matches_hex, macho::Image};
use pqcpu::{
    cpu::Cpu,
    mem::{Memory, CODE, PAGE_SHIFT, PROT_R, PROT_W, WATCH},
};
use sha2::{Digest, Sha256};

pub(crate) const ENTRY: u32 = 0x0074_7a3c;
const END: u32 = 0x0074_8938;
// Cover the full decoder and its color interpolation helper before using the private ABI.
const DECODER_SHA256: &str = "ea216897545f9a8e0126bb35ee56d455f60f09a519bdf66b4bf72e0b46006619";

pub(crate) fn install(cpu: &mut Cpu, image: &Image) -> bool {
    let Some(text) = image
        .segments
        .iter()
        .find(|s| s.name == "__TEXT" && s.protection & 4 != 0)
    else {
        return false;
    };
    let Some(offset) = ENTRY.checked_sub(text.address) else {
        return false;
    };
    let offset = offset as usize;
    let Some(code) = image
        .segment_bytes(text)
        .get(offset..offset + (END - ENTRY) as usize)
    else {
        return false;
    };
    if !matches_hex(&Sha256::digest(code), DECODER_SHA256) {
        return false;
    }
    cpu.breaks.insert(ENTRY);
    cpu.mark(ENTRY);
    true
}

pub(crate) fn run(cpu: &mut Cpu) -> Option<()> {
    if cpu.st.thumb {
        return None;
    }
    let [source, mode, width, height] = cpu.st.r[..4].try_into().unwrap();
    let min_width = match mode {
        0 => 8,
        1 => 16,
        _ => return None,
    };
    if !(min_width..=4096).contains(&width)
        || !(8..=4096).contains(&height)
        || !width.is_power_of_two()
        || !height.is_power_of_two()
    {
        return None;
    }
    let stack = cpu.st.r[13];
    if stack % 4 != 0 || !accessible(&cpu.mem, stack, 4, PROT_R, WATCH) {
        return None;
    }
    // AAPCS places the output pointer, the fifth argument, on the guest stack.
    let destination = cpu.mem.read32(stack).ok()?;
    let pixels = width * height;
    let input_len = pixels / if mode == 0 { 2 } else { 4 };
    let output_len = pixels * 4;
    let source_end = source.checked_add(input_len)?;
    let destination_end = destination.checked_add(output_len)?;
    if (source < destination_end && destination < source_end)
        || source % 4 != 0
        || !accessible(&cpu.mem, source, input_len, PROT_R, WATCH)
        || !accessible(&cpu.mem, destination, output_len, PROT_W, CODE | WATCH)
    {
        return None;
    }
    let mut input = vec![0; input_len as usize];
    if !cpu.mem.read_raw(source, &mut input) {
        return None;
    }
    let output = decode::decode(&input, width as usize, height as usize, mode == 1);
    cpu.mem.write_raw(destination, &output).then_some(())
}

fn accessible(memory: &Memory, start: u32, length: u32, required: usize, rejected: usize) -> bool {
    let Some(last) = start.checked_add(length - 1) else {
        return false;
    };
    (start >> PAGE_SHIFT..=last >> PAGE_SHIFT)
        .all(|page| memory.entry(page as usize) & (required | rejected) == required)
}
