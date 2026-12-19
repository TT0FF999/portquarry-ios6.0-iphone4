//! Native equivalents of QuartzCore's rectangle helpers in the iPhone3,1 10A403 shared cache,
//! which the render server calls for every layer.
use crate::cpu::Cpu;
use crate::mem::Fault;
use crate::native::Next;
use crate::simd::{vfp64, vfp_compare64, vfp_to_s32};

// FPSCR comparison results in the low four bits, as `vfp_compare64` returns them.
const LESS: u32 = 0x8;
const EQUAL: u32 = 0x6;
const GREATER: u32 = 0x2;
const UNORDERED: u32 = 0x3;

fn read_rect(cpu: &mut Cpu, address: u32) -> Result<[u64; 4], Fault> {
    let mut rect = [0; 4];
    for (index, value) in rect.iter_mut().enumerate() {
        *value = cpu.mem.read64(address.wrapping_add(index as u32 * 8))?;
    }
    Ok(rect)
}

/// `CA::Bounds::set_exterior(const CA::Rect&)` at 0x3141c480: the smallest integer bounds that
/// contain a rectangle of doubles. Returns whether the rectangle had integer edges already.
pub(crate) fn set_exterior(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let (out, rect) = (cpu.st.r[0], cpu.st.r[1]);
    let [x, y, width, height] = read_rect(cpu, rect)?;
    let st = cpu.st;
    let compare = |a, b| vfp_compare64(&st, a, b);
    let add = |a, b| vfp64(&st, a, b, |p, q| p + q);
    let truncate = |a| vfp_to_s32(&st, a);
    let widen = |a: u32| (a as i32 as f64).to_bits();
    let differs = |a, b| u32::from(compare(a, b) != EQUAL);
    // `bge`, `ble` and `bgt` after a `vcmpe`.
    let at_least = |flags| flags == GREATER || flags == EQUAL;
    let at_most = |flags| flags == LESS || flags == EQUAL || flags == UNORDERED;

    let larger = if compare(width, height) == GREATER { width } else { height };
    // `blt`, which an unordered comparison takes as well.
    let huge = !matches!(compare(larger, 2_147_483_647f64.to_bits()), LESS | UNORDERED);
    let (bounds, exact) = if compare(width, 0) == EQUAL || compare(height, 0) == EQUAL {
        ([0; 4], 1)
    } else if huge {
        ([0xc000_0001, 0xc000_0001, 0x7fff_ffff, 0x7fff_ffff], 1)
    } else {
        let bottom = add(y, height);
        let right = add(x, width);
        let (top_whole, bottom_whole, right_whole, left_whole) =
            (truncate(y), truncate(bottom), truncate(right), truncate(x));
        let left = if at_least(compare(x, 0)) {
            left_whole
        } else {
            left_whole.wrapping_sub(differs(widen(left_whole), x))
        };
        let top = if at_least(compare(y, 0)) {
            top_whole
        } else {
            top_whole.wrapping_sub(differs(widen(top_whole), y))
        };
        let right_edge = if at_most(compare(right, 0)) {
            right_whole
        } else {
            right_whole.wrapping_add(differs(widen(right_whole), right))
        };
        let bottom_edge = if at_most(compare(bottom, 0)) {
            bottom_whole
        } else {
            bottom_whole.wrapping_add(differs(widen(bottom_whole), bottom))
        };
        let inexact = differs(widen(top_whole), y)
            | differs(widen(bottom_whole), bottom)
            | differs(widen(left_whole), x)
            | differs(widen(right_whole), right);
        ([left, top, right_edge.wrapping_sub(left), bottom_edge.wrapping_sub(top)], inexact ^ 1)
    };
    for (index, value) in bounds.into_iter().enumerate() {
        cpu.mem.write32(out.wrapping_add(index as u32 * 4), value)?;
    }
    cpu.st.r[0] = exact;
    Ok(Some(Next::Return))
}

/// `CA::BoundsImpl::Union(CA::GenericRect<double>&, const CA::GenericRect<double>&)` at
/// 0x31426240: grows the first rectangle to contain the second, where a rectangle without a
/// positive width and height counts as empty. Returns whether the result is not empty.
pub(crate) fn union(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let (a, b) = (cpu.st.r[0], cpu.st.r[1]);
    let [bx, by, bw, bh] = read_rect(cpu, b)?;
    let [ax, ay, aw, ah] = read_rect(cpu, a)?;
    let st = cpu.st;
    let compare = |p, q| vfp_compare64(&st, p, q);
    let add = |p, q| vfp64(&st, p, q, |m, n| m + n);
    let sub = |p, q| vfp64(&st, p, q, |m, n| m - n);
    let positive = |value| compare(value, 0) == GREATER;
    // `lt` after a `vcmpe`, which an unordered comparison takes as well.
    let below = |p, q| matches!(compare(p, q), LESS | UNORDERED);
    let b_full = positive(bh) && positive(bw);
    let result = if !(positive(aw) && positive(ah)) {
        if !b_full {
            0
        } else {
            for (index, value) in [bx, by, bw, bh].into_iter().enumerate() {
                cpu.mem.write64(a.wrapping_add(index as u32 * 8), value)?;
            }
            1
        }
    } else {
        if b_full {
            let x = if below(ax, bx) { ax } else { bx };
            let (a_right, b_right) = (add(aw, ax), add(bw, bx));
            let right = if compare(a_right, b_right) == GREATER { a_right } else { b_right };
            let y = if below(ay, by) { ay } else { by };
            let (a_bottom, b_bottom) = (add(ah, ay), add(bh, by));
            let bottom = if compare(a_bottom, b_bottom) == GREATER { a_bottom } else { b_bottom };
            for (index, value) in [x, y, sub(right, x), sub(bottom, y)].into_iter().enumerate() {
                cpu.mem.write64(a.wrapping_add(index as u32 * 8), value)?;
            }
        }
        1
    };
    cpu.st.r[0] = result;
    Ok(Some(Next::Return))
}

/// `CA::BoundsImpl::Union(CA::GenericRect<int>&, const CA::GenericRect<int>&)` at 0x314626b4,
/// the same for integer rectangles, where empty means a width below one or a height below one
/// (for the second) or not above zero (for the first).
pub(crate) fn union_int(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let (a, b) = (cpu.st.r[0], cpu.st.r[1]);
    let mut words = [0; 8];
    for (index, word) in words.iter_mut().enumerate() {
        let base = if index < 4 { b } else { a };
        *word = cpu.mem.read32(base.wrapping_add(index as u32 % 4 * 4))?;
    }
    let [bx, by, bw, bh, ax, ay, aw, ah] = words.map(|word| word as i32);
    let b_empty = bw < 1 || bh < 1;
    let result = if !(aw >= 1 && ah > 0) {
        if b_empty {
            0
        } else {
            for (index, value) in [bx, by, bw, bh].into_iter().enumerate() {
                cpu.mem.write32(a.wrapping_add(index as u32 * 4), value as u32)?;
            }
            1
        }
    } else {
        if !b_empty {
            let x = ax.min(bx);
            let y = ay.min(by);
            let right = ax.wrapping_add(aw).max(bw.wrapping_add(bx));
            let bottom = ay.wrapping_add(ah).max(bh.wrapping_add(by));
            for (index, value) in [x, y, right.wrapping_sub(x), bottom.wrapping_sub(y)].into_iter().enumerate() {
                cpu.mem.write32(a.wrapping_add(index as u32 * 4), value as u32)?;
            }
        }
        1
    };
    cpu.st.r[0] = result;
    Ok(Some(Next::Return))
}

/// `CA::Shape::operator=(const CA::Bounds&)` at 0x3141faa8: the run-length shape of one
/// rectangle, or of nothing when it has no area. The words are written in the guest's order,
/// with its reads of the bounds in between.
pub(crate) fn shape_from_bounds(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let (shape, bounds) = (cpu.st.r[0], cpu.st.r[1]);
    let field = |cpu: &mut Cpu, index: u32| cpu.mem.read32(bounds.wrapping_add(index * 4));
    let put = |cpu: &mut Cpu, index: u32, value: u32| cpu.mem.write32(shape.wrapping_add(index * 4), value);
    if field(cpu, 2)? as i32 >= 1 && field(cpu, 3)? as i32 >= 1 {
        for (index, value) in [0, 0xb, 0x8000_0000, 2].into_iter().enumerate() {
            put(cpu, index as u32, value)?;
        }
        let y = field(cpu, 1)?;
        put(cpu, 4, y)?;
        put(cpu, 5, 4)?;
        let x = field(cpu, 0)?;
        put(cpu, 6, x)?;
        let (x, width) = (field(cpu, 0)?, field(cpu, 2)?);
        put(cpu, 7, x.wrapping_add(width))?;
        let (y, height) = (field(cpu, 1)?, field(cpu, 3)?);
        put(cpu, 8, y.wrapping_add(height))?;
        put(cpu, 9, 2)?;
        put(cpu, 10, 0x7fff_ffff)?;
    } else {
        for (index, value) in [0, 5, 0x8000_0000, 2, 0x7fff_ffff].into_iter().enumerate() {
            put(cpu, index as u32, value)?;
        }
    }
    Ok(Some(Next::Return))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::{PROT_R, PROT_W};

    const A: u32 = 0x10000;
    const B: u32 = 0x10100;

    fn cpu() -> Cpu {
        let mut cpu = Cpu::new();
        assert!(cpu.mem.map(A, 0x1000, (PROT_R | PROT_W) as u32));
        cpu.st.r[..2].copy_from_slice(&[A, B]);
        cpu
    }

    fn exterior(rect: [f64; 4]) -> ([i32; 4], u32) {
        let mut cpu = cpu();
        for (index, value) in rect.into_iter().enumerate() {
            cpu.mem.write64(B + index as u32 * 8, value.to_bits()).unwrap();
        }
        assert!(matches!(set_exterior(&mut cpu), Ok(Some(Next::Return))));
        let bounds = [0, 1, 2, 3].map(|index| cpu.mem.read32(A + index * 4).unwrap() as i32);
        (bounds, cpu.st.r[0])
    }

    #[test]
    fn the_exterior_rounds_outwards_and_reports_whole_edges() {
        assert_eq!(exterior([1.5, -2.25, 3., 4.]), ([1, -3, 4, 5], 0));
        assert_eq!(exterior([1., 2., 3., 4.]), ([1, 2, 3, 4], 1));
        assert_eq!(exterior([5., 5., 0., 4.]), ([0; 4], 1));
        assert_eq!(exterior([0., 0., 3e9, 4.]), ([-0x3fff_ffff, -0x3fff_ffff, 0x7fff_ffff, 0x7fff_ffff], 1));
    }

    fn union_of(a: [i32; 4], b: [i32; 4]) -> ([i32; 4], u32) {
        let mut cpu = cpu();
        for (index, (x, y)) in a.into_iter().zip(b).enumerate() {
            cpu.mem.write32(A + index as u32 * 4, x as u32).unwrap();
            cpu.mem.write32(B + index as u32 * 4, y as u32).unwrap();
        }
        assert!(matches!(union_int(&mut cpu), Ok(Some(Next::Return))));
        ([0, 1, 2, 3].map(|index| cpu.mem.read32(A + index * 4).unwrap() as i32), cpu.st.r[0])
    }

    #[test]
    fn integer_unions_grow_skip_empty_rectangles_and_copy_into_empty_ones() {
        assert_eq!(union_of([0, 0, 10, 10], [5, -5, 10, 10]), ([0, -5, 15, 15], 1));
        assert_eq!(union_of([0, 0, 10, 10], [5, 5, 0, 10]), ([0, 0, 10, 10], 1));
        assert_eq!(union_of([0, 0, 0, 0], [1, 2, 3, 4]), ([1, 2, 3, 4], 1));
        assert_eq!(union_of([0, 0, 0, 0], [1, 2, 0, 4]), ([0, 0, 0, 0], 0));
    }

    #[test]
    fn double_unions_match_the_integer_ones() {
        let mut cpu = cpu();
        for (index, (x, y)) in [0f64, 0., 10., 10.].into_iter().zip([5f64, -5., 10., 10.]).enumerate() {
            cpu.mem.write64(A + index as u32 * 8, x.to_bits()).unwrap();
            cpu.mem.write64(B + index as u32 * 8, y.to_bits()).unwrap();
        }
        assert!(matches!(union(&mut cpu), Ok(Some(Next::Return))));
        let result = [0, 1, 2, 3].map(|index| f64::from_bits(cpu.mem.read64(A + index * 8).unwrap()));
        assert_eq!((result, cpu.st.r[0]), ([0., -5., 15., 15.], 1));
    }
}
