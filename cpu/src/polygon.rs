//! Native equivalents of parts of QuartzCore's software polygon pipeline in the iPhone3,1 10A403
//! shared cache.
use crate::cpu::Cpu;
use crate::mem::Fault;
use crate::native::Next;
use crate::native::{libm_round, CEILF, CEILF_POINTER, FLOORF, FLOORF_POINTER};
use crate::simd::{neon32, neon_max32, neon_to_s32, s32_to_float, vfp64, vfp_compare32, vfp_div32, vfp_to_double, vfp_to_single};

/// The single-precision fields of a vertex that `mix_vertex` interpolates: position, texture
/// coordinates and the rest up to the colours.
const MIXED_FIELDS: [u32; 13] = [0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48];

/// `CA::OGL::mix_vertex(Vertex& out, const Vertex& a, const Vertex& b, double t)` at
/// 0x314a0110, which the clipper calls for every edge it cuts: each field as
/// `a + (b - a) * t` in double precision, and both colours channel by channel with the weight
/// `t * 256 + 0.5`.
pub(crate) fn mix_vertex(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let (out, a, b) = (cpu.st.r[0], cpu.st.r[1], cpu.st.r[2]);
    let t = cpu.st.d[0];
    let st = cpu.st;
    let mut fields = [0; 13];
    for (field, offset) in fields.iter_mut().zip(MIXED_FIELDS) {
        let from = vfp_to_double(&st, cpu.mem.read32(a.wrapping_add(offset))?);
        let to = vfp_to_double(&st, cpu.mem.read32(b.wrapping_add(offset))?);
        let step = vfp64(&st, vfp64(&st, to, from, |x, y| x - y), t, |x, y| x * y);
        *field = vfp_to_single(&st, vfp64(&st, step, from, |x, y| x + y));
    }
    let scaled = vfp64(&st, t, 256f64.to_bits(), |x, y| x * y);
    let rounded = vfp64(&st, scaled, 0.5f64.to_bits(), |x, y| x + y);
    let weight = crate::simd::vfp_to_u32(&st, rounded);
    let mut colors = [0; 2];
    for (color, offset) in colors.iter_mut().zip([0x34, 0x38]) {
        let from = cpu.mem.read32(a.wrapping_add(offset))?;
        let to = cpu.mem.read32(b.wrapping_add(offset))?;
        *color = mix_color(from, to, weight);
    }
    // Reading everything first keeps an overlap of `out` with `a` or `b` from showing, as it
    // does not in the guest either: it reads each field just before writing it.
    for (field, offset) in fields.into_iter().zip(MIXED_FIELDS) {
        cpu.mem.write32(out.wrapping_add(offset), field)?;
    }
    cpu.mem.write32(out.wrapping_add(0x34), colors[0])?;
    cpu.mem.write32(out.wrapping_add(0x38), colors[1])?;
    Ok(Some(Next::Return))
}

/// The non-lazy pointer to `__stack_chk_guard` that `draw_polygon` loads.
const STACK_GUARD_POINTER: u32 = 0x3979_6008;
/// The `bl CA::OGL::SW::scan_convert` at the end of `draw_polygon`.
const SCAN_CONVERT_CALL: u32 = 0x314b_8182;
/// What is live at that call: its arguments r0 to r3, the frame pointer r7, sp and d8 to d15.
const SCAN_CONVERT_LIVE: u32 = 0xff00_208f;

/// `CA::OGL::SW::draw_polygon(Vertex* vertices, unsigned count, void* context)` at 0x314b7ea4,
/// which the clipper calls for every polygon, up to its call of `scan_convert`: the guest's
/// frame, and on its stack the polygon in the rasterizer's form. Each vertex gets 1/w, its
/// texture coordinates scaled for every texture unit in use, and its colours as floats when
/// they differ between the vertices. The guest makes the call and returns as usual.
pub(crate) fn draw_polygon(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let st = cpu.st;
    let r = st.r;
    let (vertices, count, context, entry) = (r[0], r[1], r[2], r[13]);
    // A clipped quad has a handful of vertices; anything else is left to the guest.
    if !(1..=64).contains(&count) || entry & 3 != 0 {
        return Ok(None);
    }
    // The frame: push {r4-r7, lr}, add r7, sp, #12, push {r8, r10, r11}, sub sp, #32, and the
    // polygon below it, 16-byte aligned.
    let frame = entry.wrapping_sub(64);
    let sp = frame.wrapping_sub(0x20 + count * 80);
    let poly = sp.wrapping_add(15) & !15;
    let fp = entry.wrapping_sub(8);
    let guard_pointer = cpu.mem.read32(STACK_GUARD_POINTER)?;
    let guard = cpu.mem.read32(guard_pointer)?;
    let state = cpu.mem.read32(context)?;
    let gstate = cpu.mem.read32(state.wrapping_add(4))?;
    let units = cpu.mem.read32(context.wrapping_add(0xa8))?;
    let blending = cpu.mem.read8(gstate.wrapping_add(0xcc))? != 0;
    let blend_mode = cpu.mem.read8(gstate.wrapping_add(8))?;
    let first_colors = [cpu.mem.read32(vertices.wrapping_add(0x34))?, cpu.mem.read32(vertices.wrapping_add(0x38))?];

    let mut flags = 0xb;
    if units & 1 != 0 {
        flags = 0x30b;
    }
    if units & 2 != 0 {
        flags |= 0xc00;
    }
    if units & 4 != 0 {
        flags |= 0x3000;
    }
    let one = 1f32.to_bits();
    let mut records = vec![[0u32; 20]; count as usize];
    for (index, record) in records.iter_mut().enumerate() {
        let vertex = vertices.wrapping_add(index as u32 * 64);
        let x = cpu.mem.read32(vertex)?;
        let y = cpu.mem.read32(vertex.wrapping_add(4))?;
        let w = cpu.mem.read32(vertex.wrapping_add(12))?;
        let mut reciprocal = one;
        if vfp_compare32(&st, w, one) != 0x6 {
            reciprocal = vfp_div32(&st, one, w);
            flags |= 4;
        }
        record[..4].copy_from_slice(&[x, y, w, reciprocal]);
        // Colours that differ from the first vertex's are interpolated, for blend modes that
        // need it.
        if flags & 0xf0 == 0
            && cpu.mem.read32(vertex.wrapping_add(0x34))? != first_colors[0]
            && blending
            && blend_mode <= 15
            && (1u32 << blend_mode) & 0xf63d != 0
        {
            flags |= 0xf0;
        }
        if flags & 0xf_0000 == 0
            && cpu.mem.read32(vertex.wrapping_add(0x38))? != first_colors[1]
            && blending
            && blend_mode == 12
        {
            flags |= 0xf_0000;
        }
        let mut mask = units;
        let mut unit = 0;
        while mask != 0 {
            if mask & 1 != 0 {
                let matrix = gstate.wrapping_add(0x5c + unit * 16);
                for axis in 0..2 {
                    let scale = cpu.mem.read32(matrix.wrapping_add(axis * 4))?;
                    let offset = cpu.mem.read32(matrix.wrapping_add(8 + axis * 4))?;
                    let coordinate = cpu.mem.read32(vertex.wrapping_add(0x10 + unit * 8 + axis * 4))?;
                    let product = neon32(coordinate, scale, |a, b| a * b);
                    record[(8 + unit * 2 + axis) as usize] = neon32(product, offset, |a, b| a + b);
                }
            }
            mask >>= 1;
            unit += 1;
        }
    }
    if units >> 6 != 0 {
        return Ok(None); // texture coordinates beyond the record, never seen
    }
    // Colours as floats from 0 to 1, in the order blue, green, red, alpha.
    let scale = 0x3b80_8081; // 1/255
    let as_floats = |color: u32| [0, 8, 16, 24].map(|shift| neon32(((color >> shift & 0xff) as f32).to_bits(), scale, |a, b| a * b));
    let mut colors = first_colors;
    for (slot, flag) in [(4usize, 0xf0u32), (16, 0xf_0000)] {
        let field = if slot == 4 { 0x34 } else { 0x38 };
        if flags & flag != 0 {
            for (index, record) in records.iter_mut().enumerate() {
                let color = cpu.mem.read32(vertices.wrapping_add(index as u32 * 64 + field))?;
                record[slot..slot + 4].copy_from_slice(&as_floats(color));
            }
        } else {
            // A single colour goes as it is, with red and blue swapped.
            let color = &mut colors[(slot != 4) as usize];
            *color = color.swap_bytes().rotate_right(8);
        }
    }

    // The saved registers, the locals and the polygon.
    for (offset, value) in [(20, r[4]), (16, r[5]), (12, r[6]), (8, r[7]), (4, r[14]), (32, r[8]), (28, r[10]), (24, r[11])] {
        cpu.mem.write32(entry.wrapping_sub(offset), value)?;
    }
    let locals = [(56, guard_pointer), (52, gstate.wrapping_add(0x5c)), (48, context), (44, vertices), (40, colors[0]), (36, colors[1]), (32, guard)];
    for (offset, value) in locals {
        cpu.mem.write32(fp.wrapping_sub(offset), value)?;
    }
    cpu.mem.write32(poly, count)?;
    cpu.mem.write32(poly.wrapping_add(4), flags)?;
    for (index, record) in records.iter().enumerate() {
        let base = poly.wrapping_add(16 + index as u32 * 80);
        for (field, value) in record[..4].iter().enumerate() {
            cpu.mem.write32(base.wrapping_add(field as u32 * 4), *value)?;
        }
        let mut mask = units;
        let mut unit = 0;
        while mask != 0 {
            if mask & 1 != 0 {
                for axis in 0..2 {
                    let field = 8 + unit * 2 + axis;
                    cpu.mem.write32(base.wrapping_add(field * 4), record[field as usize])?;
                }
            }
            mask >>= 1;
            unit += 1;
        }
    }
    for (slot, flag) in [(4usize, 0xf0u32), (16, 0xf_0000)] {
        if flags & flag != 0 {
            for (index, record) in records.iter().enumerate() {
                let base = poly.wrapping_add(16 + index as u32 * 80);
                for (field, value) in record.iter().enumerate().skip(slot).take(4) {
                    cpu.mem.write32(base.wrapping_add(field as u32 * 4), *value)?;
                }
            }
        }
    }
    let st = &mut cpu.st;
    st.r[..4].copy_from_slice(&[context, poly, colors[0], colors[1]]);
    (st.r[7], st.r[13]) = (fp, sp);
    Ok(Some(Next::Resume(SCAN_CONVERT_CALL, SCAN_CONVERT_LIVE)))
}

/// The number of processors libdispatch's `x_cpu_count` caches; with one, `scan_convert` calls
/// `scan_convert_thread` itself.
const CPU_COUNT: u32 = 0x397a_8f68;
/// The `bl CA::OGL::SW::scan_convert_thread` in `scan_convert`.
const SCAN_CONVERT_THREAD_CALL: u32 = 0x314b_7e56;
/// What is live at that call: r0, r1, r7, sp and d10 to d15. The function restores d8 and d9
/// from its frame afterwards.
const SCAN_CONVERT_THREAD_LIVE: u32 = 0xfc00_2083;

// FPSCR comparison results in the low four bits.
const LESS: u32 = 0x8;
const EQUAL: u32 = 0x6;
const GREATER: u32 = 0x2;
const UNORDERED: u32 = 0x3;

/// `CA::OGL::SW::scan_convert(SWContext*, Poly*, unsigned color0, unsigned color1)` at
/// 0x314b7bf8, up to its call of `scan_convert_thread`: the polygon's extent and area, the
/// division of its attributes by w, and the scanlines it covers, in the state the call takes.
/// A polygon too small or outside the clip returns at once.
pub(crate) fn scan_convert(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let st = cpu.st;
    let r = st.r;
    let (context, poly, color0, color1, entry) = (r[0], r[1], r[2], r[3], r[13]);
    if cpu.mem.read32(CPU_COUNT)? != 1
        || cpu.mem.read32(FLOORF_POINTER)? != FLOORF
        || cpu.mem.read32(CEILF_POINTER)? != CEILF
        || entry & 3 != 0
    {
        return Ok(None);
    }
    let count = cpu.mem.read32(poly)?;
    let mut flags = cpu.mem.read32(poly.wrapping_add(4))?;
    if !(1..=64).contains(&count) {
        return Ok(None);
    }
    let record = |index: u32| poly.wrapping_add(16 + index * 80);
    let mul = |a, b| neon32(a, b, |x, y| x * y);
    let projected = |cpu: &mut Cpu, index: u32| -> Result<(u32, u32), Fault> {
        let base = record(index);
        let (mut x, mut y) = (cpu.mem.read32(base)?, cpu.mem.read32(base.wrapping_add(4))?);
        if flags & 8 != 0 {
            let w = cpu.mem.read32(base.wrapping_add(12))?;
            (x, y) = (mul(x, w), mul(y, w));
        }
        Ok((x, y))
    };

    // The extent, the lowest vertex and twice the signed area.
    let (mut previous_x, mut previous_y) = projected(cpu, count - 1)?;
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (0x7f80_0000, 0xff80_0000, 0x7f80_0000, 0xff80_0000);
    let (mut area, mut top) = (0, u32::MAX);
    for index in 0..count {
        let (x, y) = projected(cpu, index)?;
        max_y = neon_max32(y, max_y, false);
        let lower = vfp_compare32(&st, y, min_y);
        let cross = neon32(mul(previous_x, y), mul(x, previous_y), |a, b| a - b);
        max_x = neon_max32(x, max_x, false);
        min_x = neon_max32(x, min_x, true);
        (previous_x, previous_y) = (x, y);
        area = neon32(area, cross, |a, b| a + b);
        if matches!(lower, LESS | UNORDERED) {
            (top, min_y) = (index, y);
        }
    }
    let half = mul(area, 0.5f32.to_bits());
    let below = |a, b| matches!(vfp_compare32(&st, a, b), LESS | UNORDERED);
    let at_least = |a, b| matches!(vfp_compare32(&st, a, b), EQUAL | GREATER);
    let clip = |cpu: &mut Cpu, offset: u32| -> Result<u32, Fault> {
        Ok(s32_to_float(cpu.mem.read32(context.wrapping_add(offset))?))
    };
    if below(half & 0x7fff_ffff, 0x3851_b717)
        || below(max_y, clip(cpu, 0x98)?)
        || at_least(min_y, clip(cpu, 0xa0)?)
        || below(max_x, clip(cpu, 0x94)?)
        || at_least(min_x, clip(cpu, 0x9c)?)
    {
        return Ok(Some(Next::Return));
    }

    // With perspective, the attributes in use are divided by w (multiplied by 1/w).
    let perspective = flags & 4 != 0;
    if perspective && flags >> 20 != 0 {
        return Ok(None); // attributes beyond the record, never seen
    }
    let mut divided = Vec::new();
    if perspective {
        let mask = flags & 0xfff0_ff03;
        for index in 0..count {
            let base = record(index);
            let reciprocal = cpu.mem.read32(base.wrapping_add(12))?;
            for field in (0..32).filter(|field| mask >> field & 1 != 0) {
                let address = base.wrapping_add(field * 4);
                divided.push((address, mul(cpu.mem.read32(address)?, reciprocal)));
            }
        }
        flags &= !4;
    }

    // The scanlines: from the first centre at or below the top to the last above the bottom.
    let first = neon_to_s32(libm_round(neon32(min_y, 0xbf00_0000, |a, b| a + b), true));
    let floor_top = neon_to_s32(libm_round(min_y, false));
    let ceil_bottom = neon_to_s32(libm_round(max_y, true));
    let offset = neon32(min_y, s32_to_float(first), |a, b| a - b);
    let start = first.wrapping_add((vfp_compare32(&st, offset, 0.5f32.to_bits()) == EQUAL) as u32);
    let clip_top = cpu.mem.read32(context.wrapping_add(0x98))?;
    let clip_bottom = cpu.mem.read32(context.wrapping_add(0xa0))?;
    let low = if (clip_top as i32) > (floor_top as i32) { clip_top } else { floor_top };
    let high = if (clip_bottom as i32) < (ceil_bottom as i32) { clip_bottom } else { ceil_bottom };

    // The frame: push {r4-r7, lr}, add r7, sp, #12, push {r8, r10}, d8 and d9 saved 16-byte
    // aligned, then 0x50 bytes of locals.
    let saved = entry.wrapping_sub(28).wrapping_sub(0x10) & !15;
    let sp = saved.wrapping_sub(0x50);
    for (address, value) in divided {
        cpu.mem.write32(address, value)?;
    }
    if perspective {
        cpu.mem.write32(poly.wrapping_add(4), flags)?;
    }
    for (offset, value) in [(20, r[4]), (16, r[5]), (12, r[6]), (8, r[7]), (4, r[14]), (28, r[8]), (24, r[10])] {
        cpu.mem.write32(entry.wrapping_sub(offset), value)?;
    }
    cpu.mem.write64(saved, st.d[8])?;
    cpu.mem.write64(saved.wrapping_add(8), st.d[9])?;
    let locals = [
        (0x1c, context),
        (0x20, poly),
        (0x24, flags & !2),
        (0x28, color0),
        (0x2c, color1),
        (0x30, half),
        (0x34, top),
        (0x38, start),
        (0x3c, high.wrapping_sub(low)),
        (0x40, low),
        (0x44, high),
        (0x48, start),
    ];
    for (offset, value) in locals {
        cpu.mem.write32(sp.wrapping_add(offset), value)?;
    }
    cpu.mem.write8(sp.wrapping_add(0x4c), perspective as u8)?;
    let st = &mut cpu.st;
    (st.r[0], st.r[1], st.r[7], st.r[13]) = (1, sp.wrapping_add(0x1c), entry.wrapping_sub(8), sp);
    Ok(Some(Next::Resume(SCAN_CONVERT_THREAD_CALL, SCAN_CONVERT_THREAD_LIVE)))
}

/// Two 8-bit channels at a time, with the guest's 32-bit wrapping products.
fn mix_color(from: u32, to: u32, weight: u32) -> u32 {
    let even = |word: u32| word & 0x00ff_00ff;
    let odd = |word: u32| word.rotate_right(8) & 0x00ff_00ff;
    let low = even(even(from).wrapping_add(even(to).wrapping_sub(even(from)).wrapping_mul(weight) >> 8));
    let high = odd(to).wrapping_sub(odd(from)).wrapping_mul(weight).wrapping_add(odd(from) << 8) & !0x00ff_00ff;
    low | high
}

#[cfg(test)]
mod tests {
    #[test]
    fn colours_mix_two_channels_at_a_time() {
        assert_eq!(super::mix_color(0, 0xffff_ffff, 128), 0x7f7f_7f7f);
        assert_eq!(super::mix_color(0x1020_3040, 0x1020_3040, 77), 0x1020_3040);
        assert_eq!(super::mix_color(0xff00_00ff, 0x00ff_ff00, 0), 0xff00_00ff);
    }
}

/// The vertex gathering in `CA::OGL::clip_primitives` at 0x3149f9e2, run for every triangle or
/// quad: it copies the 64-byte vertices that the next three or four 16-bit indices pick into the
/// clipper's buffers, and leaves the registers and flags as that code does at 0x3149fb72.
///
/// On entry r12 holds the indices, r2 the position in them and r3 the vertices. The buffers are
/// at r7-240, r7-228, r7-224 and r7-220, and the number of corners at r7-216.
pub(crate) fn clip_gather(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let st = cpu.st;
    let (indices, position, vertices, frame) = (st.r[12], st.r[2], st.r[3], st.r[7]);
    let slot = |offset: u32| frame.wrapping_sub(offset);
    let at = indices.wrapping_add(position << 1);
    let mut sources = [[0u32; 16]; 4];
    let mut targets = [0u32; 4];
    // In the guest's order: each buffer address, index and vertex is read after the copies
    // before it, and the number of corners after the third copy but for its word 12.
    let mut corners = 0;
    let mut count = 3;
    let mut corner = 0;
    while corner < count {
        targets[corner] = cpu.mem.read32(slot([240, 228, 224, 220][corner]))?;
        if corner == 0 {
            cpu.mem.write32(slot(232), position)?;
        }
        let index = u32::from(cpu.mem.read16(at.wrapping_add(corner as u32 * 2))?);
        let source = vertices.wrapping_add(index << 6);
        for (word, value) in sources[corner].iter_mut().enumerate() {
            *value = cpu.mem.read32(source.wrapping_add(word as u32 * 4))?;
        }
        for (word, &value) in sources[corner].iter().enumerate() {
            if corner == 2 && word == 12 {
                continue;
            }
            cpu.mem.write32(targets[corner].wrapping_add(word as u32 * 4), value)?;
        }
        if corner == 2 {
            corners = cpu.mem.read32(slot(216))?;
            cpu.mem.write32(targets[2].wrapping_add(48), sources[2][12])?;
            if corners == 4 {
                count = 4;
            }
        }
        corner += 1;
    }
    let r = &mut cpu.st.r;
    let (third, fourth) = (&sources[2], &sources[3]);
    r[9] = at;
    r[12] = targets[0];
    r[14] = third[7];
    if count == 4 {
        r[0] = fourth[15];
        r[1] = targets[3];
        r[2] = fourth[13];
        r[3] = fourth[14];
        r[4] = fourth[11];
        r[5] = fourth[10];
        r[6] = fourth[12];
        r[9] = fourth[6];
        r[11] = targets[3].wrapping_add(0x1c);
    } else {
        r[0] = corners;
        r[1] = third[15];
        r[2] = third[12];
        r[4] = third[10];
        r[5] = targets[2];
        r[6] = third[14];
        r[11] = third[8];
    }
    // cmp r0, #4 at 0x3149fb16, and for a quad `adds r6, r0, #4` at 0x3149fb24 with r0 at its
    // fourth vertex.
    let (result, carry, overflow) = if count == 4 {
        let fourth = vertices.wrapping_add(u32::from(cpu.mem.read16(at.wrapping_add(6))?) << 6);
        crate::cpu::add_with_carry(fourth, 4, false)
    } else {
        crate::cpu::add_with_carry(corners, !4, true)
    };
    cpu.st.n = result >> 31 != 0;
    cpu.st.z = result == 0;
    cpu.st.c = carry;
    cpu.st.v = overflow;
    Ok(Some(Next::Continue(0x3149_fb72)))
}
