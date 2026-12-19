//! PVRTC1 decoding with the endpoint expansion and 2 bpp modulation rules used by the legacy decoder.

type Color = [u16; 4];

struct Word {
    first: Color,
    second: Color,
    modulation: u32,
    alternate: bool,
}

impl Word {
    fn read(bytes: &[u8]) -> Self {
        let modulation = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        let a = u16::from_le_bytes(bytes[4..6].try_into().unwrap());
        let b = u16::from_le_bytes(bytes[6..8].try_into().unwrap());
        let mut first = color(a, true);
        if b & 0x8000 == 0 {
            // This revision extends the first blue endpoint again when the second is translucent.
            first[2] |= first[2] >> 4;
        }
        Self {
            first,
            second: color(b, false),
            modulation,
            alternate: a & 1 != 0,
        }
    }
}

fn color(value: u16, first: bool) -> Color {
    if value & 0x8000 != 0 {
        let blue = if first {
            (value & 30) | ((value >> 4) & 1)
        } else {
            value & 31
        };
        [(value >> 10) & 31, (value >> 5) & 31, blue, 15]
    } else {
        let extend = |v: u16| (v << 1) | (v >> 3);
        let blue = if first {
            let base = (value & 14) << 1;
            base | (base >> 3)
        } else {
            (value & 15) << 1
        };
        [
            extend((value >> 8) & 15),
            extend((value >> 4) & 15),
            blue,
            (value >> 11) & 14,
        ]
    }
}

fn interleave(mut value: usize) -> usize {
    value = (value | (value << 8)) & 0x00ff_00ff;
    value = (value | (value << 4)) & 0x0f0f_0f0f;
    value = (value | (value << 2)) & 0x3333_3333;
    (value | (value << 1)) & 0x5555_5555
}

const WEIGHT: [u16; 4] = [0, 3, 5, 8];

fn weight_2bpp(word: &Word, x: usize, y: usize) -> u16 {
    let index = (y & 3) * 8 + (x & 7);
    if word.alternate {
        WEIGHT[((word.modulation >> (index & !1)) & 3) as usize]
    } else {
        (((word.modulation >> index) & 1) * 8) as u16
    }
}

pub(super) fn decode(input: &[u8], width: usize, height: usize, two_bits: bool) -> Vec<u8> {
    if two_bits {
        decode_words::<8>(input, width, height)
    } else {
        decode_words::<4>(input, width, height)
    }
}

fn decode_words<const BLOCK_WIDTH: usize>(input: &[u8], width: usize, height: usize) -> Vec<u8> {
    let columns = width / BLOCK_WIDTH;
    let rows = height / 4;
    let short_side = columns.min(rows);
    let mask = short_side - 1;
    let mut words = Vec::with_capacity(columns * rows);
    for y in 0..rows {
        for x in 0..columns {
            let leading = ((x | y) & !mask) * short_side;
            let index = leading | interleave(y & mask) | (interleave(x & mask) << 1);
            words.push(Word::read(&input[index * 8..index * 8 + 8]));
        }
    }

    let word_at = |x: usize, y: usize| &words[(y / 4) * columns + x / BLOCK_WIDTH];
    let neighbor_weight = |x: usize, y: usize| {
        let x = x & (width - 1);
        let y = y & (height - 1);
        weight_2bpp(word_at(x, y), x, y)
    };
    let mut output = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        let upper = ((y.wrapping_sub(2) & (height - 1)) / 4) * columns;
        let lower = (upper + columns) & (words.len() - 1);
        let v = ((y + 2) & 3) as u16;
        for x in 0..width {
            let half_block = BLOCK_WIDTH / 2;
            let left = (x.wrapping_sub(half_block) & (width - 1)) / BLOCK_WIDTH;
            let right = (left + 1) & (columns - 1);
            let u = ((x + half_block) & (BLOCK_WIDTH - 1)) as u16;
            let corners = [
                &words[upper + left],
                &words[upper + right],
                &words[lower + left],
                &words[lower + right],
            ];
            let word = word_at(x, y);
            let (weight, transparent) = if BLOCK_WIDTH == 8 {
                let weight = if word.alternate && (x ^ y) & 1 != 0 {
                    (neighbor_weight(x.wrapping_sub(1), y)
                        + neighbor_weight(x + 1, y)
                        + neighbor_weight(x, y.wrapping_sub(1))
                        + neighbor_weight(x, y + 1)
                        + 2)
                        / 4
                } else {
                    weight_2bpp(word, x, y)
                };
                (weight, false)
            } else {
                let index = (y & 3) * 4 + (x & 3);
                let code = ((word.modulation >> (index * 2)) & 3) as usize;
                if word.alternate {
                    ([0, 4, 4, 8][code], code == 2)
                } else {
                    (WEIGHT[code], false)
                }
            };
            let u_inverse = BLOCK_WIDTH as u16 - u;
            let v_inverse = 4 - v;
            let weights = [u_inverse * v_inverse, u * v_inverse, u_inverse * v, u * v];
            let rgba: [u8; 4] = std::array::from_fn(|channel| {
                let mut a = 0;
                let mut b = 0;
                for (corner, weight) in corners.iter().zip(weights) {
                    a += corner.first[channel] * weight;
                    b += corner.second[channel] * weight;
                }
                let shift = u32::from(BLOCK_WIDTH == 8);
                let expand = |value: u16| {
                    if channel == 3 {
                        (value >> shift) + (value >> (shift + 4))
                    } else {
                        (value >> (shift + 1)) + (value >> (shift + 6))
                    }
                };
                if transparent && channel == 3 {
                    0
                } else {
                    ((expand(a) * (8 - weight) + expand(b) * weight) / 8) as u8
                }
            });
            output.extend(rgba);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::decode;
    use crate::hash::matches_hex;
    use sha2::{Digest, Sha256};

    #[test]
    fn rectangular_textures_match_the_original_arm_decoder() {
        // The inputs are generated locally. The digests were recorded from the interpreted decoder.
        let mut seed = 0xa596_66c9u32;
        let mut texture = |length| {
            (0..length)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    seed as u8
                })
                .collect::<Vec<_>>()
        };
        let _ = texture(32);
        for (width, height, two_bits, expected) in [
            (
                16,
                8,
                false,
                "70d3ec9974a58d4e16e9af2261c46debe8abfe1cc9c0c29f9576f2f26a649902",
            ),
            (
                16,
                8,
                true,
                "9d8cb01984ddcc2207c390262e8d8d5855a319eb9f4da816f5b86e64838537d0",
            ),
            (
                32,
                64,
                false,
                "b50fc3f24307626cc4b2bcec4eb488ca8203c6c54cc7dedc405b8173c243137a",
            ),
            (
                32,
                64,
                true,
                "ad6bc590f81d7c66ea3e8f7f0ca166b132498dea449ef8e8d40735aa40727c00",
            ),
        ] {
            let length = width * height / if two_bits { 4 } else { 2 };
            let output = decode(&texture(length), width, height, two_bits);
            assert!(matches_hex(&Sha256::digest(output), expected));
        }
    }
}
