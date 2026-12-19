//! Native equivalent of the 8-byte pattern rectangle fill in iPhone3,1 CoreGraphics.
use crate::cpu::Cpu;
use crate::mem::{CODE, PAGE_SHIFT, PROT_R, PROT_W, WATCH};

const MAX_RECTANGLE_BYTES: u64 = 16 * 1024 * 1024;
const CHUNK_BYTES: usize = 16 * 1024;

/// Thumb entry 0x32cabcf0 in the validated iOS 6.0 shared cache.
///
/// r0/r1 hold row width in bytes and row count. r2/r3 hold the low and high
/// words of an 8-byte pattern. The stack arguments are destination and byte
/// stride. Returning false leaves all memory untouched for the interpreter.
pub(crate) fn fill_rectangle(cpu: &mut Cpu) -> bool {
    let width = cpu.st.r[0];
    let height = cpu.st.r[1];
    let stack = cpu.st.r[13];
    let (Some(stack_start), Some(stack_last)) = (stack.checked_sub(0x4c), stack.checked_add(7))
    else {
        return false;
    };
    if !stack.is_multiple_of(4)
        || !(stack_start >> PAGE_SHIFT..=stack_last >> PAGE_SHIFT).all(|page| {
            cpu.mem.entry(page as usize) & (PROT_R | PROT_W | WATCH | CODE) == (PROT_R | PROT_W)
        })
    {
        return false;
    }
    if width == 0 || height == 0 {
        return true;
    }
    let (Ok(destination), Ok(stride)) = (cpu.mem.read32(stack), cpu.mem.read32(stack + 4)) else {
        return false;
    };
    if stride < width || i32::try_from(height).is_err() || i32::try_from(stride).is_err() {
        return false;
    }
    let extent = u64::from(height - 1) * u64::from(stride) + u64::from(width);
    let end = u64::from(destination) + extent;
    if extent > MAX_RECTANGLE_BYTES
        || end > 1_u64 << 32
        || (destination <= stack_last && u64::from(stack_start) < end)
    {
        return false;
    }
    let first_page = u64::from(destination) >> PAGE_SHIFT;
    let final_page = (end - 1) >> PAGE_SHIFT;
    if !(first_page..=final_page)
        .all(|page| cpu.mem.entry(page as usize) & (PROT_W | WATCH | CODE) == PROT_W)
    {
        return false;
    }

    let pattern = ((u64::from(cpu.st.r[3]) << 32) | u64::from(cpu.st.r[2])).to_le_bytes();
    let (row_bytes, rows) = if stride == width && width.is_multiple_of(8) {
        (extent as usize, 1)
    } else {
        (width as usize, height)
    };
    let template_bytes = row_bytes.min(CHUNK_BYTES);
    let mut template = Vec::with_capacity(template_bytes);
    template.extend_from_slice(&pattern[..template_bytes.min(pattern.len())]);
    while template.len() < template_bytes {
        let copied = template.len().min(template_bytes - template.len());
        template.extend_from_within(..copied);
    }

    let check_writes = cpu.mem.write_log.is_some();
    for row in 0..rows {
        let start = destination + row * stride;
        for offset in (0..row_bytes).step_by(template_bytes) {
            let chunk = &template[..template_bytes.min(row_bytes - offset)];
            let address = start + offset as u32;
            if check_writes {
                for (index, &byte) in chunk.iter().enumerate() {
                    // Every destination page was checked before the first store.
                    let result = cpu.mem.write8(address + index as u32, byte);
                    debug_assert!(result.is_ok());
                }
            } else {
                let written = cpu.mem.write_raw(address, chunk);
                debug_assert!(written);
            }
        }
    }
    true
}
