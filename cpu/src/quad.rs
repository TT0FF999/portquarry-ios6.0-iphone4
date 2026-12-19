//! Native equivalents of QuartzCore's quad emitters in the iPhone3,1 10A403 shared cache. They
//! append the four corners of a layer's rectangle to the software renderer's vertex buffer.
use crate::cpu::Cpu;
use crate::mem::Fault;
use crate::native::{Next, PRESERVED};
use crate::simd::{neon32, vfp64, vfp_compare64, vfp_compare32, vfp_to_double, vfp_to_single};

/// FPSCR comparison results in the low four bits, as `vfp_compare*` return them.
const GREATER: u32 = 0x2;
const EQUAL: u32 = 0x6;

/// `bgt` after a `vcmpe`: greater, and not unordered.
fn greater(flags: u32) -> bool {
    flags == GREATER
}

/// `bge` after a `vcmpe`: greater or equal, and not unordered.
fn at_least(flags: u32) -> bool {
    flags == GREATER || flags == EQUAL
}

/// A coordinate pair of one texture, in the guest's order: left, top, right, bottom.
#[derive(Clone, Copy, Default)]
struct Texture {
    u0: u32,
    v0: u32,
    u1: u32,
    v1: u32,
}

impl Texture {
    fn read(cpu: &mut Cpu, address: u32) -> Result<Option<Self>, Fault> {
        if address == 0 {
            return Ok(None);
        }
        let mut words = [0; 4];
        for (index, word) in words.iter_mut().enumerate() {
            *word = cpu.mem.read32(address.wrapping_add(index as u32 * 4))?;
        }
        Ok(Some(Texture { u0: words[0], v0: words[1], u1: words[2], v1: words[3] }))
    }
}

/// `from + (to - from) * t`, as the guest computes it with Advanced SIMD.
fn towards(from: u32, to: u32, t: u32) -> u32 {
    let step = neon32(neon32(to, from, |a, b| a - b), t, |a, b| a * b);
    neon32(from, step, |a, b| a + b)
}

/// `CA::OGL::emit_quad_translate(Context&, const double* rect, const Bounds&, const Transform&,
/// const float* tex0, const float* tex1)` at 0x31423ac0: the rectangle moved by the transform's
/// translation, clipped to the bounds when the context asks for it, with the texture coordinates
/// clipped alike. When the buffers are full the guest flushes them, which is left to it.
pub(crate) fn emit_quad_translate(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let r = cpu.st.r;
    let (context, rect, bounds, transform, sp) = (r[0], r[1], r[2], r[3], r[13]);
    let tex0 = cpu.mem.read32(sp)?;
    let tex1 = cpu.mem.read32(sp.wrapping_add(4))?;
    let st = cpu.st;
    let add = |a, b| vfp64(&st, a, b, |x, y| x + y);
    let sub = |a, b| vfp64(&st, a, b, |x, y| x - y);
    let single = |a| vfp_to_single(&st, a);
    let double = |a| vfp_to_double(&st, a);
    let integer = |a: u32| (a as i32 as f64).to_bits();
    // (a - b) / span, with span a single-precision difference widened to double.
    let fraction = |a, b, span| single(vfp64(&st, sub(a, b), double(span), |x, y| x / y));

    let read = |cpu: &mut Cpu, offset: u32| cpu.mem.read64(offset);
    let tx = read(cpu, transform.wrapping_add(96))?;
    let ty = read(cpu, transform.wrapping_add(104))?;
    let mut x0 = single(add(read(cpu, rect)?, tx));
    let mut x1 = single(add(read(cpu, rect.wrapping_add(16))?, tx));
    if !greater(vfp_compare32(&st, x1, x0)) {
        return Ok(Some(Next::Return));
    }
    let mut y0 = single(add(read(cpu, rect.wrapping_add(8))?, ty));
    let mut y1 = single(add(read(cpu, rect.wrapping_add(24))?, ty));
    if !greater(vfp_compare32(&st, y1, y0)) {
        return Ok(Some(Next::Return));
    }
    let first = Texture::read(cpu, tex0)?;
    let second = Texture::read(cpu, tex1)?;
    let mut a = first.unwrap_or_default();
    let mut b = second.unwrap_or_default();

    if cpu.mem.read8(context.wrapping_add(0xf8))? & 0x20 != 0 {
        let mut box_ = [0; 4];
        for (index, word) in box_.iter_mut().enumerate() {
            *word = cpu.mem.read32(bounds.wrapping_add(index as u32 * 4))?;
        }
        let left = integer(box_[0]);
        let right = add(left, integer(box_[2]));
        let top = integer(box_[1]);
        let bottom = add(top, integer(box_[3]));
        let (dx0, dx1, dy0, dy1) = (double(x0), double(x1), double(y0), double(y1));
        if !greater(vfp_compare64(&st, dx1, left))
            || at_least(vfp_compare64(&st, dx0, right))
            || !greater(vfp_compare64(&st, dy1, top))
            || at_least(vfp_compare64(&st, dy0, bottom))
        {
            return Ok(Some(Next::Return));
        }
        if !at_least(vfp_compare64(&st, dx0, left)) {
            let t = fraction(left, dx0, neon32(x1, x0, |p, q| p - q));
            x0 = single(left);
            b.u0 = towards(b.u0, b.u1, t);
            a.u0 = towards(a.u0, a.u1, t);
        }
        if greater(vfp_compare64(&st, dx1, right)) {
            let t = fraction(dx1, right, neon32(x1, x0, |p, q| p - q));
            x1 = single(right);
            b.u1 = towards(b.u1, b.u0, t);
            a.u1 = towards(a.u1, a.u0, t);
        }
        if !at_least(vfp_compare64(&st, dy0, top)) {
            let t = fraction(top, dy0, neon32(y1, y0, |p, q| p - q));
            y0 = single(top);
            b.v0 = towards(b.v0, b.v1, t);
            a.v0 = towards(a.v0, a.v1, t);
        }
        if greater(vfp_compare64(&st, dy1, bottom)) {
            let t = fraction(dy1, bottom, neon32(y1, y0, |p, q| p - q));
            y1 = single(bottom);
            b.v1 = towards(b.v1, b.v0, t);
            a.v1 = towards(a.v1, a.v0, t);
        }
    }

    let word = |cpu: &mut Cpu, offset: u32| cpu.mem.read32(context.wrapping_add(offset));
    let mode = word(cpu, 0x40)?;
    let count = word(cpu, 0x54)?;
    let capacity = word(cpu, 0x58)?;
    let index_capacity = word(cpu, 0x4c)?;
    let indices = word(cpu, 0x48)?;
    let needed: u32 = if mode == 0 { 4 } else { 6 };
    if count.wrapping_add(4) > capacity || (index_capacity != 0 && needed.wrapping_add(indices) > index_capacity) {
        return Ok(None);
    }
    let index_base = word(cpu, 0x44)?;
    let vertices = word(cpu, 0x50)?;
    let gstate = word(cpu, 4)?;
    let color = cpu.mem.read32(gstate.wrapping_add(4))?;

    let order: &[u32] = match mode {
        0 => &[0, 1, 2, 3],
        1 => &[0, 1, 2, 2, 3, 0],
        _ => &[],
    };
    for (slot, corner) in order.iter().enumerate() {
        let address = index_base.wrapping_add(indices.wrapping_add(slot as u32).wrapping_mul(2));
        cpu.mem.write16(address, count.wrapping_add(*corner) as u16)?;
    }
    let corners = [(x0, y0, a.u0, a.v0, b.u0, b.v0), (x1, y0, a.u1, a.v0, b.u1, b.v0), (x1, y1, a.u1, a.v1, b.u1, b.v1), (x0, y1, a.u0, a.v1, b.u0, b.v1)];
    for (corner, (x, y, u, v, u_, v_)) in corners.into_iter().enumerate() {
        let vertex = vertices.wrapping_add(count.wrapping_add(corner as u32) << 6);
        for (offset, value) in [(0, x), (4, y), (8, 0), (12, 0x3f80_0000)] {
            cpu.mem.write32(vertex.wrapping_add(offset), value)?;
        }
        if first.is_some() {
            cpu.mem.write32(vertex.wrapping_add(16), u)?;
            cpu.mem.write32(vertex.wrapping_add(20), v)?;
        }
        if second.is_some() {
            cpu.mem.write32(vertex.wrapping_add(24), u_)?;
            cpu.mem.write32(vertex.wrapping_add(28), v_)?;
        }
        cpu.mem.write32(vertex.wrapping_add(0x34), color)?;
    }
    // The counts go last, so that a fault above leaves the guest to start over.
    if !order.is_empty() {
        cpu.mem.write32(context.wrapping_add(0x48), indices.wrapping_add(order.len() as u32))?;
    }
    cpu.mem.write32(context.wrapping_add(0x54), count.wrapping_add(4))?;
    Ok(Some(Next::Return))
}

/// `CA::OGL::emit_quad` at 0x31423640, which takes the same arguments as the emitters it picks
/// from. Only its choice of `emit_quad_translate`, for a transform that just moves, is handled
/// here; the others are left to the guest.
pub(crate) fn emit_quad(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let (context, transform) = (cpu.st.r[0], cpu.st.r[3]);
    let state = cpu.mem.read32(context.wrapping_add(0x90))?;
    if cpu.mem.read32(state.wrapping_add(0x10))? != 0 || cpu.mem.read32(transform.wrapping_add(0x90))? & 0x1f != 0 {
        return Ok(None);
    }
    emit_quad_translate(cpu)
}

/// The texture coordinates of the four corners, as `emit_quad_simple`'s helper at 0x3144c974 lays
/// them out: the u of each corner in the first array and the v in the second, turned and flipped
/// with the transform (flags in `flags`: 4 turns a quarter, 2 and 1 flip).
fn corner_coordinates(cpu: &mut Cpu, texture: u32, flags: u32) -> Result<([u32; 4], [u32; 4]), Fault> {
    if texture == 0 {
        return Ok(([0; 4], [0; 4]));
    }
    let mut t = [0u32; 4];
    for (index, word) in t.iter_mut().enumerate() {
        *word = cpu.mem.read32(texture.wrapping_add(index as u32 * 4))?;
    }
    let (mut u, mut v) = if flags & 4 == 0 {
        ([t[0], t[2], t[2], t[0]], [t[1], t[1], t[3], t[3]])
    } else {
        ([t[0], t[0], t[2], t[2]], [t[3], t[1], t[1], t[3]])
    };
    if flags & 2 != 0 {
        u.swap(0, 1);
        u.swap(2, 3);
        v.swap(0, 1);
        v.swap(2, 3);
    }
    if flags & 1 != 0 {
        u.swap(0, 3);
        u.swap(1, 2);
        v.swap(0, 3);
        v.swap(1, 2);
    }
    Ok((u, v))
}

/// The helper at 0x3144e634: corners `a` and `q` of both arrays move towards corners `p` and `r`
/// by `t`, as when an edge of the quad is clipped.
fn move_corners(u: &mut [u32; 4], v: &mut [u32; 4], t: u32, [a, p, q, r]: [usize; 4]) {
    for array in [u, v] {
        array[a] = towards(array[a], array[p], t);
        array[q] = towards(array[q], array[r], t);
    }
}

/// `CA::OGL::emit_quad_simple(Context&, const double* rect, const Bounds&, const Transform&,
/// const float* tex0, const float* tex1)` at 0x3144c4b4: the rectangle scaled, turned a quarter
/// and flipped as the transform's flags say, moved, clipped to the bounds when the context asks
/// for it, and appended as four vertices. When the buffers are full the guest flushes them,
/// which is left to it.
pub(crate) fn emit_quad_simple(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let r = cpu.st.r;
    let (context, rect, bounds, transform, sp) = (r[0], r[1], r[2], r[3], r[13]);
    let tex0 = cpu.mem.read32(sp)?;
    let tex1 = cpu.mem.read32(sp.wrapping_add(4))?;
    let st = cpu.st;
    let add = |a, b| vfp64(&st, a, b, |x, y| x + y);
    let sub = |a, b| vfp64(&st, a, b, |x, y| x - y);
    let mul = |a, b| vfp64(&st, a, b, |x, y| x * y);
    let div = |a, b| vfp64(&st, a, b, |x, y| x / y);
    let single = |a| vfp_to_single(&st, a);
    let negate = |a: u64| a ^ (1 << 63);
    let integer = |a: u32| (a as i32 as f64).to_bits();
    let less = |flags: u32| flags == 0x8 || flags == 0x3;

    let read = |cpu: &mut Cpu, offset: u32| cpu.mem.read64(offset);
    let mut x0 = read(cpu, rect)?;
    let mut x1 = read(cpu, rect.wrapping_add(16))?;
    if !greater(vfp_compare64(&st, x1, x0)) {
        return Ok(Some(Next::Return));
    }
    let mut y0 = read(cpu, rect.wrapping_add(8))?;
    let mut y1 = read(cpu, rect.wrapping_add(24))?;
    if !greater(vfp_compare64(&st, y1, y0)) {
        return Ok(Some(Next::Return));
    }
    let flags = cpu.mem.read32(transform.wrapping_add(0x90))?;
    let scale = read(cpu, transform.wrapping_add(128))?;
    let tx = read(cpu, transform.wrapping_add(96))?;
    let ty = read(cpu, transform.wrapping_add(104))?;
    for (x, y) in [(&mut x0, &mut y0), (&mut x1, &mut y1)] {
        if flags & 8 != 0 {
            (*x, *y) = (mul(*x, scale), mul(*y, scale));
        }
        if flags & 4 != 0 {
            (*x, *y) = (negate(*y), *x);
        }
        if flags & 2 != 0 {
            *x = negate(*x);
        }
        if flags & 1 != 0 {
            *y = negate(*y);
        }
    }
    let (first_x, first_y) = (add(x0, tx), add(y0, ty));
    let (second_x, second_y) = (add(x1, tx), add(y1, ty));
    let (mut u0, mut v0) = corner_coordinates(cpu, tex0, flags)?;
    let (mut u1, mut v1) = corner_coordinates(cpu, tex1, flags)?;
    let (mut top, mut bottom) = (first_y, second_y);
    if less(vfp_compare64(&st, second_y, first_y)) {
        (top, bottom) = (second_y, first_y);
    }
    let (mut left, mut right) = (first_x, second_x);
    if less(vfp_compare64(&st, second_x, first_x)) {
        (left, right) = (second_x, first_x);
    }

    if cpu.mem.read8(context.wrapping_add(0xf8))? & 0x20 != 0 {
        let mut box_ = [0; 4];
        for (index, word) in box_.iter_mut().enumerate() {
            *word = cpu.mem.read32(bounds.wrapping_add(index as u32 * 4))?;
        }
        let bound_left = integer(box_[0]);
        if !greater(vfp_compare64(&st, right, bound_left)) {
            return Ok(Some(Next::Return));
        }
        let bound_right = add(bound_left, integer(box_[2]));
        if at_least(vfp_compare64(&st, left, bound_right)) {
            return Ok(Some(Next::Return));
        }
        let bound_top = integer(box_[1]);
        if !greater(vfp_compare64(&st, bottom, bound_top)) {
            return Ok(Some(Next::Return));
        }
        let bound_bottom = add(bound_top, integer(box_[3]));
        if at_least(vfp_compare64(&st, top, bound_bottom)) {
            return Ok(Some(Next::Return));
        }
        let mut clip = |t: u32, corners: [usize; 4]| {
            if tex0 != 0 {
                move_corners(&mut u0, &mut v0, t, corners);
            }
            if tex1 != 0 {
                move_corners(&mut u1, &mut v1, t, corners);
            }
        };
        if !at_least(vfp_compare64(&st, left, bound_left)) {
            clip(single(div(sub(bound_left, left), sub(right, left))), [0, 1, 3, 2]);
            left = bound_left;
        }
        if greater(vfp_compare64(&st, right, bound_right)) {
            clip(single(div(sub(right, bound_right), sub(right, left))), [1, 0, 2, 3]);
            right = bound_right;
        }
        if !at_least(vfp_compare64(&st, top, bound_top)) {
            clip(single(div(sub(bound_top, top), sub(bottom, top))), [0, 3, 1, 2]);
            top = bound_top;
        }
        if greater(vfp_compare64(&st, bottom, bound_bottom)) {
            clip(single(div(sub(bottom, bound_bottom), sub(bottom, top))), [3, 0, 2, 1]);
            bottom = bound_bottom;
        }
    }

    let word = |cpu: &mut Cpu, offset: u32| cpu.mem.read32(context.wrapping_add(offset));
    let mode = word(cpu, 0x40)?;
    let count = word(cpu, 0x54)?;
    let capacity = word(cpu, 0x58)?;
    let index_capacity = word(cpu, 0x4c)?;
    let indices = word(cpu, 0x48)?;
    let needed: u32 = if mode == 0 { 4 } else { 6 };
    if count.wrapping_add(4) > capacity || (index_capacity != 0 && needed.wrapping_add(indices) > index_capacity) {
        return Ok(None);
    }
    let index_base = word(cpu, 0x44)?;
    let vertices = word(cpu, 0x50)?;
    let gstate = word(cpu, 4)?;
    let color = cpu.mem.read32(gstate.wrapping_add(4))?;
    let order: &[u32] = match mode {
        0 => &[0, 1, 2, 3],
        1 => &[0, 1, 2, 2, 3, 0],
        _ => &[],
    };
    for (slot, corner) in order.iter().enumerate() {
        let address = index_base.wrapping_add(indices.wrapping_add(slot as u32).wrapping_mul(2));
        cpu.mem.write16(address, count.wrapping_add(*corner) as u16)?;
    }
    let (left, right, top, bottom) = (single(left), single(right), single(top), single(bottom));
    let corners = [(left, top), (right, top), (right, bottom), (left, bottom)];
    for (corner, (x, y)) in corners.into_iter().enumerate() {
        let vertex = vertices.wrapping_add(count.wrapping_add(corner as u32) << 6);
        for (offset, value) in [(0, x), (4, y), (8, 0), (12, 0x3f80_0000)] {
            cpu.mem.write32(vertex.wrapping_add(offset), value)?;
        }
        if tex0 != 0 {
            cpu.mem.write32(vertex.wrapping_add(16), u0[corner])?;
            cpu.mem.write32(vertex.wrapping_add(20), v0[corner])?;
        }
        if tex1 != 0 {
            cpu.mem.write32(vertex.wrapping_add(24), u1[corner])?;
            cpu.mem.write32(vertex.wrapping_add(28), v1[corner])?;
        }
        cpu.mem.write32(vertex.wrapping_add(0x34), color)?;
    }
    // The counts go last, so that a fault above leaves the guest to start over.
    if !order.is_empty() {
        cpu.mem.write32(context.wrapping_add(0x48), indices.wrapping_add(order.len() as u32))?;
    }
    cpu.mem.write32(context.wrapping_add(0x54), count.wrapping_add(4))?;
    Ok(Some(Next::Return))
}

/// One pass of the loop at 0x3144ba42 in `CA::OGL::fill_pattern_rect`, which lays the tiles of a
/// pattern, such as the stripes behind grouped tables, along one row: the next tile clipped to
/// the area to fill, with its texture coordinates clipped alike, and passed to `emit_quad`.
///
/// d9 is the tile's left edge, d14 the step, d8 and d15 the row's top and bottom, d10 to d13
/// the area (left, top, right, bottom). Each pass goes on at 0x3144bc04, after the call, or at
/// 0x3144bc10 at the end of the row.
pub(crate) fn pattern_tile(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    const NEXT: u32 = 0x3144_bc04;
    const ROW_END: u32 = 0x3144_bc10;
    // A pattern drawn through a mask (r11 = 1) takes another path.
    if cpu.st.r[11] == 1 {
        return Ok(None);
    }
    let st = cpu.st;
    let sp = st.r[13];
    let d = st.d;
    let add = |a, b| vfp64(&st, a, b, |x, y| x + y);
    let sub = |a, b| vfp64(&st, a, b, |x, y| x - y);
    let mul = |a, b| vfp64(&st, a, b, |x, y| x * y);
    let div = |a, b| vfp64(&st, a, b, |x, y| x / y);
    let compare = |a, b| vfp_compare64(&st, a, b);
    let single = |a| vfp_to_single(&st, a);
    let double = |a| vfp_to_double(&st, a);
    let stack = |cpu: &mut Cpu, offset: u32| cpu.mem.read64(sp.wrapping_add(offset));

    let left = add(d[9], d[14]);
    if at_least(compare(left, stack(cpu, 88)?)) {
        cpu.st.d[9] = left;
        return Ok(Some(Next::Resume(ROW_END, PRESERVED)));
    }
    let (area_left, area_top, area_right, area_bottom) = (d[10], d[11], d[13], d[12]);
    let mut x0 = left;
    let mut x1 = add(left, stack(cpu, 96)?);
    let (mut y0, mut y1) = (d[8], d[15]);
    if !greater(compare(x1, area_left))
        || at_least(compare(x0, area_right))
        || !greater(compare(y1, area_top))
        || at_least(compare(y0, area_bottom))
    {
        cpu.st.d[9] = left;
        return Ok(Some(Next::Resume(NEXT, PRESERVED)));
    }
    let coordinate = |cpu: &mut Cpu, offset: u32| cpu.mem.read32(sp.wrapping_add(offset));
    let mut u0 = double(coordinate(cpu, 812)?);
    let mut u1 = double(coordinate(cpu, 820)?);
    let v0_single = coordinate(cpu, 816)?;
    let v1_single = coordinate(cpu, 824)?;
    // The share of the edge cut off, rounded to single precision as the guest does.
    let share = |cut, length| double(single(div(cut, length)));
    if !at_least(compare(x0, area_left)) {
        let t = share(sub(area_left, x0), sub(x1, x0));
        u0 = add(u0, mul(sub(u1, u0), t));
        x0 = area_left;
    }
    if greater(compare(x1, area_right)) {
        let t = share(sub(x1, area_right), sub(x1, x0));
        u1 = add(u1, mul(sub(u0, u1), t));
        x1 = area_right;
    }
    let mut v1 = double(v1_single);
    let mut v0 = double(v0_single);
    if !at_least(compare(y0, area_top)) {
        let t = share(sub(area_top, y0), sub(y1, y0));
        v0 = add(v0, mul(sub(v1, v0), t));
        y0 = area_top;
    }
    if greater(compare(y1, area_bottom)) {
        let t = share(sub(y1, area_bottom), sub(y1, y0));
        v1 = add(v1, mul(sub(v0, v1), t));
        y1 = area_bottom;
    }

    let rect = st.r[10].wrapping_add(432);
    for (index, value) in [x0, y0, x1, y1].into_iter().enumerate() {
        cpu.mem.write64(rect.wrapping_add(index as u32 * 8), value)?;
    }
    for (index, value) in [u0, v0, u1, v1].into_iter().enumerate() {
        cpu.mem.write32(sp.wrapping_add(796 + index as u32 * 4), single(value))?;
    }
    cpu.mem.write32(sp, sp.wrapping_add(796))?;
    cpu.mem.write32(sp.wrapping_add(4), 0)?;
    // emit_quad(context, rect, bounds, transform, tex0, nullptr)
    let (context, bounds, transform) = (st.r[4], st.r[8], st.r[5]);
    cpu.st.r[0..4].copy_from_slice(&[context, sp.wrapping_add(0x228), bounds, transform]);
    if emit_quad(cpu)?.is_none() {
        cpu.st = st;
        return Ok(None);
    }
    cpu.st.d[9] = left;
    Ok(Some(Next::Resume(NEXT, PRESERVED)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::{PROT_R, PROT_W};

    const CONTEXT: u32 = 0x10000;
    const GSTATE: u32 = 0x10400;
    const RECT: u32 = 0x10100;
    const TRANSFORM: u32 = 0x10200;
    const BOUNDS: u32 = 0x10300;
    const TEXTURE: u32 = 0x10380;
    const STACK: u32 = 0x10500;
    const INDICES: u32 = 0x11000;
    const VERTICES: u32 = 0x12000;

    fn fixture(rect: [f64; 4], bounds: [i32; 4]) -> Cpu {
        let mut cpu = Cpu::new();
        assert!(cpu.mem.map(CONTEXT, 0x4000, (PROT_R | PROT_W) as u32));
        for (offset, word) in [(4, GSTATE), (0x40, 1), (0x44, INDICES), (0x50, VERTICES), (0x58, 100), (0xf8, 0x20)] {
            cpu.mem.write32(CONTEXT + offset, word).unwrap();
        }
        cpu.mem.write32(GSTATE + 4, 0xff10_2030).unwrap();
        for (index, value) in rect.into_iter().enumerate() {
            cpu.mem.write64(RECT + index as u32 * 8, value.to_bits()).unwrap();
        }
        for (index, value) in bounds.into_iter().enumerate() {
            cpu.mem.write32(BOUNDS + index as u32 * 4, value as u32).unwrap();
        }
        for (index, value) in [0f32, 0., 1., 1.].into_iter().enumerate() {
            cpu.mem.write32(TEXTURE + index as u32 * 4, value.to_bits()).unwrap();
        }
        cpu.mem.write32(STACK, TEXTURE).unwrap();
        cpu.st.r[..4].copy_from_slice(&[CONTEXT, RECT, BOUNDS, TRANSFORM]);
        cpu.st.r[13] = STACK;
        cpu
    }

    fn float(cpu: &mut Cpu, address: u32) -> f32 {
        f32::from_bits(cpu.mem.read32(address).unwrap())
    }

    #[test]
    fn a_quad_is_clipped_to_the_bounds_with_its_texture() {
        let mut cpu = fixture([-10., 5., 30., 25.], [0, 0, 20, 100]);
        assert!(matches!(emit_quad_translate(&mut cpu), Ok(Some(Next::Return))));
        assert_eq!(cpu.mem.read32(CONTEXT + 0x54).unwrap(), 4);
        assert_eq!(cpu.mem.read32(CONTEXT + 0x48).unwrap(), 6);
        let indices: Vec<_> = (0..6).map(|slot| cpu.mem.read16(INDICES + slot * 2).unwrap()).collect();
        assert_eq!(indices, [0, 1, 2, 2, 3, 0]);
        let corners = [(0., 5., 0.25, 0.), (20., 5., 0.75, 0.), (20., 25., 0.75, 1.), (0., 25., 0.25, 1.)];
        for (corner, (x, y, u, v)) in corners.into_iter().enumerate() {
            let vertex = VERTICES + corner as u32 * 64;
            let read: Vec<_> = [0, 4, 8, 12, 16, 20].iter().map(|offset| float(&mut cpu, vertex + offset)).collect();
            for (got, want) in read.iter().zip([x, y, 0., 1., u, v]) {
                assert!((got - want).abs() < 1e-6, "corner {corner}: {read:?}");
            }
            assert_eq!(cpu.mem.read32(vertex + 0x34).unwrap(), 0xff10_2030);
        }
    }

    #[test]
    fn a_quad_outside_the_bounds_or_a_full_buffer_writes_nothing() {
        let mut cpu = fixture([30., 5., 40., 25.], [0, 0, 20, 100]);
        assert!(matches!(emit_quad_translate(&mut cpu), Ok(Some(Next::Return))));
        assert_eq!(cpu.mem.read32(CONTEXT + 0x54).unwrap(), 0);
        let mut cpu = fixture([0., 0., 10., 10.], [0, 0, 20, 100]);
        cpu.mem.write32(CONTEXT + 0x54, 98).unwrap();
        assert!(matches!(emit_quad_translate(&mut cpu), Ok(None)));
        assert_eq!(cpu.mem.read32(CONTEXT + 0x54).unwrap(), 98);
    }
}
