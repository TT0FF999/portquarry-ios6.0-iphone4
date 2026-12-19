//! Whole spans of the compositor at once. Layers are upright in practice, so a span reads one row
//! of its texture, or two when it is filtered. The arithmetic is that of the guest's samplers.

use crate::cpu::Cpu;
use crate::native::{clamp, even, odd, odd_opaque, source_over, tinted, Sampler, Texture, LONGEST};

/// Longest piece of a texture row that a span may read. Spans that skip more texels are sampled
/// one by one.
const ROW: usize = LONGEST + 2;

/// Working memory for one span. It lives in the `Cpu` so that a span does not clear it.
pub(crate) struct Spans {
    pub(crate) pixels: [u32; LONGEST],
    rows: [[u32; ROW]; 2],
}

impl Spans {
    pub(crate) fn new() -> Box<Self> {
        Box::new(Self { pixels: [0; LONGEST], rows: [[0; ROW]; 2] })
    }

    /// Samples `count` pixels into `pixels` from `start`. `false` when the span is not one of the
    /// ordinary ones; `pixels` is then undefined.
    pub(crate) fn sample(&mut self, cpu: &Cpu, sampler: Sampler, t: &Texture, start: usize, count: usize) -> bool {
        if t.dv != 0 || count == 0 || start + count > LONGEST {
            return false;
        }
        let (u, v) = match sampler {
            Sampler::Nearest(_) => (t.u, t.v),
            Sampler::Bilinear(_) => (t.u.wrapping_sub(0x8000), t.v.wrapping_sub(0x8000)),
        };
        // The coordinates must not wrap, so that the ends of the span bound its texels.
        let last = u as i64 + t.du as i64 * (count as i64 - 1);
        let (low, high) = ((u as i64).min(last), (u as i64).max(last));
        if low < i32::MIN as i64 || high + 0x10000 > i32::MAX as i64 || v > i32::MAX - 0x10000 || t.max_x < 0 || t.max_y < 0 {
            return false;
        }
        let column = |x: i64| (clamp(x as i32, t.max_x) >> 16) as u32;
        let first = column(low);
        let out = &mut self.pixels[start..start + count];
        let address = |y: i32| t.base.wrapping_add(t.row(y)).wrapping_add(first << 2);
        match sampler {
            Sampler::Nearest(alpha) => {
                let width = (column(high) - first) as usize + 1;
                let row = address(clamp(v, t.max_y));
                if t.du == 0x10000 && width == count {
                    if !cpu.mem.read_words(row, out) {
                        return false;
                    }
                    if alpha != 0 {
                        out.iter_mut().for_each(|pixel| *pixel |= alpha);
                    }
                    return true;
                }
                if width > ROW || width > count * 4 + 8 {
                    return false;
                }
                let texels = &mut self.rows[0][..width];
                if !cpu.mem.read_words(row, texels) {
                    return false;
                }
                let mut x = u;
                for pixel in out {
                    *pixel = texels[((clamp(x, t.max_x) >> 16) as u32 - first) as usize] | alpha;
                    x = x.wrapping_add(t.du);
                }
            }
            Sampler::Bilinear(opaque) => {
                let width = (column(high + 0x10000) - first) as usize + 1;
                if width > ROW || width > count * 4 + 8 {
                    return false;
                }
                let (y0, y1) = (clamp(v, t.max_y), clamp(v + 0x10000, t.max_y));
                let [above, below] = &mut self.rows;
                let (above, below) = (&mut above[..width], &mut below[..width]);
                if !cpu.mem.read_words(address(y0), above) || !cpu.mem.read_words(address(y1), below) {
                    return false;
                }
                // The whole span has one vertical fraction. Blend the two rows first, leaving the
                // even channels of every column in `above` and the odd ones in `below`.
                let fy = y0 as u32 >> 8 & 0xff;
                if opaque {
                    blend_rows(above, below, fy, odd_opaque);
                } else {
                    blend_rows(above, below, fy, odd);
                }
                let mut x = u;
                for pixel in out {
                    let x0 = clamp(x, t.max_x);
                    let left = ((x0 >> 16) as u32 - first) as usize;
                    let right = ((clamp(x.wrapping_add(0x10000), t.max_x) >> 16) as u32 - first) as usize;
                    let fx = x0 as u32 >> 8 & 0xff;
                    let low = even(lerp(above[left], above[right], fx));
                    let high = below[right].wrapping_sub(below[left]).wrapping_mul(fx).wrapping_add(below[left] << 8) & !0x00ff_00ff;
                    *pixel = low | high;
                    x = x.wrapping_add(t.du);
                }
            }
        }
        true
    }

    /// Applies the layer's opacity and draws the span over what is at `output`, as `span_fill`
    /// does pixel by pixel. `false`, with the surface unchanged, when its pages need checks.
    pub(crate) fn draw(&mut self, cpu: &mut Cpu, output: u32, count: usize, tint: Option<u32>, blended: bool) -> bool {
        let pixels = &mut self.pixels[..count];
        let result = &mut self.rows[0][..count];
        if blended && !cpu.mem.read_words(output, result) {
            return false;
        }
        match (blended, tint) {
            (true, None) => result.iter_mut().zip(&*pixels).for_each(|(below, &above)| *below = source_over(*below, above)),
            (true, Some(color)) => {
                result.iter_mut().zip(&*pixels).for_each(|(below, &above)| *below = source_over(*below, tinted(above, color)));
            }
            (false, Some(color)) => result.iter_mut().zip(&*pixels).for_each(|(below, &above)| *below = tinted(above, color)),
            (false, None) => return cpu.mem.write_words(output, pixels),
        }
        cpu.mem.write_words(output, result)
    }
}

/// `a + ((b - a) * fraction >> 8)` on two packed channels, with the guest's carries between them.
#[inline(always)]
fn lerp(a: u32, b: u32, fraction: u32) -> u32 {
    a.wrapping_add(b.wrapping_sub(a).wrapping_mul(fraction) >> 8)
}

#[inline(always)]
fn blend_rows(above: &mut [u32], below: &mut [u32], fy: u32, odd_of: impl Fn(u32) -> u32) {
    for (a, b) in above.iter_mut().zip(below) {
        let (top, bottom) = (*a, *b);
        *a = even(lerp(even(top), even(bottom), fy));
        *b = even(lerp(odd_of(top), odd_of(bottom), fy));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::{PAGE_SIZE, PROT_R, PROT_W};

    const TEXTURE: u32 = 0x10_0000;
    const OUTPUT: u32 = 0x20_0000;
    const PAGES: u32 = 24;

    struct Random(u32);

    impl Random {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0
        }

        fn below(&mut self, limit: u32) -> u32 {
            self.next() % limit
        }
    }

    #[test]
    fn whole_spans_match_single_pixels() {
        let mut random = Random(0x5eed_1234);
        let mut cpu = Cpu::new();
        for base in [TEXTURE, OUTPUT] {
            // Separate allocations: neighbouring guest pages need not be neighbours in the host.
            for page in 0..PAGES {
                assert!(cpu.mem.map(base + page * PAGE_SIZE, PAGE_SIZE as u64, (PROT_R | PROT_W) as u32));
            }
            for offset in (0..PAGES * PAGE_SIZE).step_by(4) {
                // Valid, opaque, transparent and malformed premultiplied pixels.
                let pixel = match random.below(4) {
                    0 => random.next(),
                    1 => random.next() | 0xff00_0000,
                    2 => 0,
                    _ => (random.below(256)) * 0x0101_0101,
                };
                cpu.mem.write32(base + offset, pixel).unwrap();
            }
        }
        let mut spans = Spans::new();
        let mut whole = 0;
        for case in 0..20_000 {
            let sampler = match case % 4 {
                0 => Sampler::Nearest(0),
                1 => Sampler::Nearest(0xff00_0000),
                2 => Sampler::Bilinear(false),
                _ => Sampler::Bilinear(true),
            };
            let (width, height) = (1 + random.below(700), 1 + random.below(20));
            let fraction = |random: &mut Random| random.below(0x10000) as i32;
            let t = Texture {
                base: TEXTURE + random.below(64) * 4,
                stride: width * 4 + random.below(8) * 4,
                max_x: ((width << 16) - 1) as i32,
                max_y: ((height << 16) - 1) as i32,
                u: (random.below(width + 80) as i32 - 40) * 0x10000 + fraction(&mut random),
                du: match random.below(5) {
                    0 | 1 => 0x10000,
                    2 => -0x10000,
                    3 => random.below(0x30000) as i32 - 0x18000,
                    _ => random.below(0x40_0000) as i32,
                },
                v: (random.below(height + 4) as i32 - 2) * 0x10000 + fraction(&mut random),
                dv: 0,
            };
            let count = 1 + random.below(if case % 7 == 0 { LONGEST as u32 } else { 300 });
            let mut expected = vec![0; count as usize];
            sampler
                .run(&mut cpu, t, count, |_, index, pixel| {
                    expected[index as usize] = pixel;
                    Ok(())
                })
                .unwrap();
            if !spans.sample(&cpu, sampler, &t, 0, count as usize) {
                continue;
            }
            whole += 1;
            assert!(spans.pixels[..count as usize] == expected[..], "case {case}, du {:x}, u {:x}", t.du, t.u);

            let output = OUTPUT + random.below(2000) * 4;
            let tint = (random.below(3) == 0).then(|| random.next());
            let blended = random.below(3) != 0;
            for (index, pixel) in expected.iter_mut().enumerate() {
                let above = tint.map_or(*pixel, |color| tinted(*pixel, color));
                let below = cpu.mem.read32(output + index as u32 * 4).unwrap();
                *pixel = if blended { source_over(below, above) } else { above };
            }
            let around = [output - 4, output + count * 4].map(|address| cpu.mem.peek(address));
            assert!(spans.draw(&mut cpu, output, count as usize, tint, blended));
            let mut drawn = vec![0; count as usize];
            assert!(cpu.mem.read_words(output, &mut drawn));
            assert!(drawn == expected, "case {case}, tint {tint:x?}, blended {blended}");
            assert_eq!(around, [output - 4, output + count * 4].map(|address| cpu.mem.peek(address)));
        }
        assert!(whole > 15_000, "only {whole} spans were drawn whole");
    }

    #[test]
    fn a_span_declines_pages_that_need_checks() {
        let mut cpu = Cpu::new();
        assert!(cpu.mem.map(OUTPUT, PAGE_SIZE as u64, (PROT_R | PROT_W) as u32));
        assert!(cpu.mem.map(OUTPUT + PAGE_SIZE, PAGE_SIZE as u64, PROT_R as u32));
        let start = OUTPUT + PAGE_SIZE - 8;
        // Nothing is written when only the second page refuses.
        assert!(!cpu.mem.write_words(start, &[1, 2, 3, 4]));
        assert!(matches!(cpu.mem.read32(start), Ok(0)));
        assert!(cpu.mem.write_words(start, &[1, 2]));
        let mut read = [0; 4];
        assert!(cpu.mem.read_words(start, &mut read));
        assert_eq!(read, [1, 2, 0, 0]);
        assert!(!cpu.mem.read_words(OUTPUT + 2 * PAGE_SIZE - 4, &mut read));
    }
}
