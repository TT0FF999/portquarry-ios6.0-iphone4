//! Thumb and Thumb-2 decoder.

use crate::inst::*;

fn dp(len: u8, opcode: u8, s: u8, rd: u32, rn: u32) -> Inst {
    let mut i = Inst::new(Op::Dp, len);
    i.a = opcode;
    i.s = s;
    i.rd = rd as u8;
    i.rn = rn as u8;
    i
}

fn with_imm(mut i: Inst, imm: u32) -> Inst {
    i.k = K_IMM;
    i.imm = imm;
    i
}

fn with_shift(mut i: Inst, rm: u32, kind: u8, amount: u8) -> Inst {
    i.k = K_SHIFT_IMM;
    i.rm = rm as u8;
    i.rs = kind;
    i.b = amount;
    i
}

fn with_reg_shift(mut i: Inst, rm: u32, kind: u8, rs: u32) -> Inst {
    i.k = K_SHIFT_REG;
    i.rm = rm as u8;
    i.b = kind;
    i.rs = rs as u8;
    i
}

fn load_store(len: u8, load: bool, kind: u8, rt: u32, rn: u32, flags: u8, imm: u32) -> Inst {
    let mut i = Inst::new(if load { Op::Load } else { Op::Store }, len);
    i.a = kind;
    i.rd = rt as u8;
    i.rn = rn as u8;
    i.f = flags;
    i.imm = imm;
    i
}

fn load_store_reg(len: u8, load: bool, kind: u8, rt: u32, rn: u32, rm: u32, shift: u8) -> Inst {
    let mut i = load_store(len, load, kind, rt, rn, F_INDEX | F_ADD | F_REG, 0);
    i.rm = rm as u8;
    i.rs = SH_LSL;
    i.b = shift;
    i
}

fn multiple(len: u8, load: bool, rn: u32, list: u32, mode: u8, wback: bool) -> Inst {
    let mut i = Inst::new(if load { Op::Ldm } else { Op::Stm }, len);
    i.rn = rn as u8;
    i.imm = list;
    i.a = mode;
    i.f = if wback { F_WBACK } else { 0 };
    i
}

fn simple(op: Op, len: u8, rd: u32, rn: u32, rm: u32) -> Inst {
    let mut i = Inst::new(op, len);
    i.rd = rd as u8;
    i.rn = rn as u8;
    i.rm = rm as u8;
    i
}

fn branch(op: Op, len: u8, cond: u8, offset: u32) -> Inst {
    let mut i = Inst::new(op, len);
    i.cond = cond;
    i.imm = offset;
    i
}

pub fn decode16(hw: u32) -> Inst {
    let rd = hw & 7;
    let rn = (hw >> 3) & 7;
    let rm = (hw >> 6) & 7;
    let r8 = (hw >> 8) & 7;
    let imm8 = hw & 0xff;
    match hw >> 11 {
        0 | 1 | 2 => {
            let (kind, amount) = decode_imm_shift(hw >> 11, (hw >> 6) & 31);
            with_shift(dp(2, DP_MOV, S_OUTSIDE_IT, rd, 0), rn, kind, amount)
        }
        3 => {
            let opcode = if hw & 0x200 != 0 { DP_SUB } else { DP_ADD };
            let i = dp(2, opcode, S_OUTSIDE_IT, rd, rn);
            if hw & 0x400 != 0 {
                with_imm(i, rm)
            } else {
                with_shift(i, rm, SH_LSL, 0)
            }
        }
        4 => with_imm(dp(2, DP_MOV, S_OUTSIDE_IT, r8, 0), imm8),
        5 => with_imm(dp(2, DP_CMP, S_YES, 0, r8), imm8),
        6 => with_imm(dp(2, DP_ADD, S_OUTSIDE_IT, r8, r8), imm8),
        7 => with_imm(dp(2, DP_SUB, S_OUTSIDE_IT, r8, r8), imm8),
        8 => {
            if hw & 0x400 == 0 {
                let rm = rn;
                let s = S_OUTSIDE_IT;
                match (hw >> 6) & 15 {
                    0 => with_shift(dp(2, DP_AND, s, rd, rd), rm, SH_LSL, 0),
                    1 => with_shift(dp(2, DP_EOR, s, rd, rd), rm, SH_LSL, 0),
                    2 => with_reg_shift(dp(2, DP_MOV, s, rd, 0), rd, SH_LSL, rm),
                    3 => with_reg_shift(dp(2, DP_MOV, s, rd, 0), rd, SH_LSR, rm),
                    4 => with_reg_shift(dp(2, DP_MOV, s, rd, 0), rd, SH_ASR, rm),
                    5 => with_shift(dp(2, DP_ADC, s, rd, rd), rm, SH_LSL, 0),
                    6 => with_shift(dp(2, DP_SBC, s, rd, rd), rm, SH_LSL, 0),
                    7 => with_reg_shift(dp(2, DP_MOV, s, rd, 0), rd, SH_ROR, rm),
                    8 => with_shift(dp(2, DP_TST, S_YES, 0, rd), rm, SH_LSL, 0),
                    9 => with_imm(dp(2, DP_RSB, s, rd, rm), 0),
                    10 => with_shift(dp(2, DP_CMP, S_YES, 0, rd), rm, SH_LSL, 0),
                    11 => with_shift(dp(2, DP_CMN, S_YES, 0, rd), rm, SH_LSL, 0),
                    12 => with_shift(dp(2, DP_ORR, s, rd, rd), rm, SH_LSL, 0),
                    13 => {
                        let mut i = simple(Op::Mul, 2, rd, rm, rd);
                        i.s = s;
                        i
                    }
                    14 => with_shift(dp(2, DP_BIC, s, rd, rd), rm, SH_LSL, 0),
                    _ => with_shift(dp(2, DP_MVN, s, rd, 0), rm, SH_LSL, 0),
                }
            } else {
                let rm = (hw >> 3) & 15;
                let rdn = (hw & 7) | ((hw >> 4) & 8);
                match (hw >> 8) & 3 {
                    0 => with_shift(dp(2, DP_ADD, S_NO, rdn, rdn), rm, SH_LSL, 0),
                    1 => with_shift(dp(2, DP_CMP, S_YES, 0, rdn), rm, SH_LSL, 0),
                    2 => with_shift(dp(2, DP_MOV, S_NO, rdn, 0), rm, SH_LSL, 0),
                    _ => simple(if hw & 0x80 != 0 { Op::BlxReg } else { Op::Bx }, 2, 0, 0, rm),
                }
            }
        }
        9 => load_store(2, true, LS_WORD, r8, 15, F_INDEX | F_ADD | F_ALIGN_PC, imm8 << 2),
        10 | 11 => {
            let (load, kind) = match (hw >> 9) & 7 {
                0 => (false, LS_WORD),
                1 => (false, LS_HALF),
                2 => (false, LS_BYTE),
                3 => (true, LS_SBYTE),
                4 => (true, LS_WORD),
                5 => (true, LS_HALF),
                6 => (true, LS_BYTE),
                _ => (true, LS_SHALF),
            };
            load_store_reg(2, load, kind, rd, rn, rm, 0)
        }
        12 | 13 => load_store(2, hw & 0x800 != 0, LS_WORD, rd, rn, F_INDEX | F_ADD, ((hw >> 6) & 31) << 2),
        14 | 15 => load_store(2, hw & 0x800 != 0, LS_BYTE, rd, rn, F_INDEX | F_ADD, (hw >> 6) & 31),
        16 | 17 => load_store(2, hw & 0x800 != 0, LS_HALF, rd, rn, F_INDEX | F_ADD, ((hw >> 6) & 31) << 1),
        18 | 19 => load_store(2, hw & 0x800 != 0, LS_WORD, r8, 13, F_INDEX | F_ADD, imm8 << 2),
        20 => {
            let mut i = Inst::new(Op::Adr, 2);
            i.rd = r8 as u8;
            i.imm = imm8 << 2;
            i.f = F_ADD;
            i
        }
        21 => with_imm(dp(2, DP_ADD, S_NO, r8, 13), imm8 << 2),
        22 | 23 => match (hw >> 8) & 15 {
            0 => {
                let opcode = if hw & 0x80 != 0 { DP_SUB } else { DP_ADD };
                with_imm(dp(2, opcode, S_NO, 13, 13), (hw & 0x7f) << 2)
            }
            1 | 3 | 9 | 11 => {
                let mut i = Inst::new(Op::Cbz, 2);
                i.rn = rd as u8;
                i.a = ((hw >> 11) & 1) as u8;
                i.imm = (((hw >> 9) & 1) << 6) | (((hw >> 3) & 31) << 1);
                i
            }
            2 => {
                let kind = match (hw >> 6) & 3 {
                    0 => EXT_SXTH,
                    1 => EXT_SXTB,
                    2 => EXT_UXTH,
                    _ => EXT_UXTB,
                };
                let mut i = simple(Op::Extend, 2, rd, 15, rn);
                i.a = kind;
                i
            }
            4 | 5 => multiple(2, false, 13, (hw & 0xff) | ((hw & 0x100) << 6), 2, true),
            6 => Inst::new(Op::Nop, 2),
            10 => match (hw >> 6) & 3 {
                0 => simple(Op::Rev, 2, rd, 0, rn),
                1 => simple(Op::Rev16, 2, rd, 0, rn),
                3 => simple(Op::Revsh, 2, rd, 0, rn),
                _ => Inst::new(Op::Undefined, 2),
            },
            12 | 13 => multiple(2, true, 13, (hw & 0xff) | ((hw & 0x100) << 7), 1, true),
            14 => {
                let mut i = Inst::new(Op::Bkpt, 2);
                i.imm = imm8;
                i
            }
            15 => {
                if hw & 15 != 0 {
                    let mut i = Inst::new(Op::It, 2);
                    i.imm = hw & 0xff;
                    i
                } else {
                    Inst::new(Op::Nop, 2)
                }
            }
            _ => Inst::new(Op::Undefined, 2),
        },
        24 => multiple(2, false, r8, imm8, 1, true),
        25 => multiple(2, true, r8, imm8, 1, imm8 & (1 << r8) == 0),
        26 | 27 => match (hw >> 8) & 15 {
            14 => Inst::new(Op::Undefined, 2),
            15 => {
                let mut i = Inst::new(Op::Svc, 2);
                i.imm = imm8;
                i
            }
            cond => branch(Op::B, 2, cond as u8, sign_extend(imm8 << 1, 9)),
        },
        28 => branch(Op::B, 2, 14, sign_extend((hw & 0x7ff) << 1, 12)),
        _ => Inst::new(Op::Undefined, 2),
    }
}

/// Expands a Thumb modified immediate, returning the value and the carry code.
fn thumb_expand_imm(imm12: u32) -> (u32, u8) {
    if imm12 >> 10 == 0 {
        let byte = imm12 & 0xff;
        let value = match (imm12 >> 8) & 3 {
            0 => byte,
            1 => byte | (byte << 16),
            2 => (byte << 8) | (byte << 24),
            _ => byte | (byte << 8) | (byte << 16) | (byte << 24),
        };
        (value, 0)
    } else {
        let unrotated = 0x80 | (imm12 & 0x7f);
        let value = unrotated.rotate_right(imm12 >> 7);
        (value, if value >> 31 != 0 { 2 } else { 1 })
    }
}

fn dp_opcode(opcode: u32, s: bool, rd: u32, rn: u32) -> Option<(u8, u8, u32, u32)> {
    let flag = if s { S_YES } else { S_NO };
    Some(match opcode {
        0 if rd == 15 && s => (DP_TST, S_YES, 0, rn),
        0 => (DP_AND, flag, rd, rn),
        1 => (DP_BIC, flag, rd, rn),
        2 if rn == 15 => (DP_MOV, flag, rd, 0),
        2 => (DP_ORR, flag, rd, rn),
        3 if rn == 15 => (DP_MVN, flag, rd, 0),
        3 => (DP_ORN, flag, rd, rn),
        4 if rd == 15 && s => (DP_TEQ, S_YES, 0, rn),
        4 => (DP_EOR, flag, rd, rn),
        8 if rd == 15 && s => (DP_CMN, S_YES, 0, rn),
        8 => (DP_ADD, flag, rd, rn),
        10 => (DP_ADC, flag, rd, rn),
        11 => (DP_SBC, flag, rd, rn),
        13 if rd == 15 && s => (DP_CMP, S_YES, 0, rn),
        13 => (DP_SUB, flag, rd, rn),
        14 => (DP_RSB, flag, rd, rn),
        _ => return None,
    })
}

pub fn decode32(hw1: u32, hw2: u32) -> Inst {
    let undefined = Inst::new(Op::Undefined, 4);
    let rn = hw1 & 15;
    let rd = (hw2 >> 8) & 15;
    let rt = (hw2 >> 12) & 15;
    let rm = hw2 & 15;
    let op1 = (hw1 >> 11) & 3;
    let op2 = (hw1 >> 4) & 0x7f;

    // Advanced SIMD and VFP, re-expressed in their ARM encodings.
    if hw1 & 0xef00 == 0xef00 {
        let mut i = Inst::new(Op::Simd, 4);
        i.imm = 0xf200_0000 | ((hw1 & 0x1000) << 12) | ((hw1 & 0xff) << 16) | hw2;
        return i;
    }
    if hw1 & 0xff10 == 0xf900 {
        let mut i = Inst::new(Op::Simd, 4);
        i.imm = 0xf400_0000 | ((hw1 & 0xff) << 16) | hw2;
        return i;
    }
    if hw1 & 0xec00 == 0xec00 {
        let coprocessor = (hw2 >> 8) & 15;
        if coprocessor == 10 || coprocessor == 11 {
            if hw1 & 0x1000 != 0 {
                return undefined;
            }
            let mut i = Inst::new(Op::Simd, 4);
            i.imm = 0xe000_0000 | ((hw1 & 0xfff) << 16) | hw2;
            return i;
        }
        if hw1 & 0xef00 == 0xee00 && hw2 & 0x10 != 0 {
            let mut i = Inst::new(if hw1 & 0x10 != 0 { Op::Mrc } else { Op::Mcr }, 4);
            i.rd = rt as u8;
            i.rn = rn as u8;
            i.rm = rm as u8;
            i.a = ((hw1 >> 5) & 7) as u8;
            i.b = ((hw2 >> 5) & 7) as u8;
            i.rs = coprocessor as u8;
            return i;
        }
        return undefined;
    }

    match op1 {
        1 => {
            if op2 & 0x64 == 0 {
                // Load and store multiple.
                let load = hw1 & 0x10 != 0;
                let wback = hw1 & 0x20 != 0;
                return match (hw1 >> 7) & 3 {
                    1 => multiple(4, load, rn, hw2 & if load { 0xdfff } else { 0x5fff }, 1, wback),
                    2 => multiple(4, load, rn, hw2 & if load { 0xdfff } else { 0x5fff }, 2, wback),
                    _ => undefined,
                };
            }
            if op2 & 0x64 == 4 {
                // Dual, exclusive and table branch.
                let p = hw1 & 0x100 != 0;
                let u = hw1 & 0x80 != 0;
                let w = hw1 & 0x20 != 0;
                let load = hw1 & 0x10 != 0;
                let imm8 = hw2 & 0xff;
                if !p && !w {
                    if !u {
                        let mut i = Inst::new(if load { Op::Ldrex } else { Op::Strex }, 4);
                        i.rn = rn as u8;
                        i.rm = rt as u8; // value register
                        i.rd = if load { rt as u8 } else { rd as u8 };
                        i.a = LS_WORD;
                        i.imm = imm8 << 2;
                        return i;
                    }
                    let op3 = (hw2 >> 4) & 15;
                    if load && op3 < 2 {
                        let mut i = Inst::new(Op::Tb, 4);
                        i.rn = rn as u8;
                        i.rm = rm as u8;
                        i.a = op3 as u8;
                        return i;
                    }
                    let kind = match op3 {
                        4 => LS_BYTE,
                        5 => LS_HALF,
                        7 => LS_DUAL,
                        _ => return undefined,
                    };
                    let mut i = Inst::new(if load { Op::Ldrex } else { Op::Strex }, 4);
                    i.rn = rn as u8;
                    i.rm = rt as u8;
                    i.rs = rd as u8; // second value register for the 64-bit forms
                    i.rd = if load { rt as u8 } else { rm as u8 };
                    i.a = kind;
                    return i;
                }
                let mut i = Inst::new(if load { Op::Ldrd } else { Op::Strd }, 4);
                i.rd = rt as u8;
                i.rs = rd as u8;
                i.rn = rn as u8;
                i.imm = imm8 << 2;
                i.f = (if p { F_INDEX } else { 0 }) | (if u { F_ADD } else { 0 }) | (if w { F_WBACK } else { 0 });
                if rn == 15 {
                    i.f |= F_ALIGN_PC;
                }
                return i;
            }
            if op2 & 0x60 == 0x20 {
                // Data processing with a shifted register.
                let opcode = (hw1 >> 5) & 15;
                let s = hw1 & 0x10 != 0;
                let imm5 = ((hw2 >> 10) & 0x1c) | ((hw2 >> 6) & 3);
                let (kind, amount) = decode_imm_shift((hw2 >> 4) & 3, imm5);
                if opcode == 6 {
                    let mut i = simple(Op::Pkh, 4, rd, rn, rm);
                    i.a = ((hw2 >> 5) & 1) as u8;
                    let (kind, amount) = decode_imm_shift(((hw2 >> 5) & 1) << 1, imm5);
                    i.rs = kind;
                    i.b = amount;
                    return i;
                }
                return match dp_opcode(opcode, s, rd, rn) {
                    Some((opcode, s, rd, rn)) => with_shift(dp(4, opcode, s, rd, rn), rm, kind, amount),
                    None => undefined,
                };
            }
            undefined
        }
        2 => {
            if hw2 & 0x8000 == 0 {
                let i_bit = (hw1 >> 10) & 1;
                let imm3 = (hw2 >> 12) & 7;
                let imm8 = hw2 & 0xff;
                if hw1 & 0x200 == 0 {
                    // Modified immediate.
                    let (value, carry) = thumb_expand_imm((i_bit << 11) | (imm3 << 8) | imm8);
                    return match dp_opcode((hw1 >> 5) & 15, hw1 & 0x10 != 0, rd, rn) {
                        Some((opcode, s, rd, rn)) => {
                            let mut i = with_imm(dp(4, opcode, s, rd, rn), value);
                            i.b = carry;
                            i
                        }
                        None => undefined,
                    };
                }
                // Plain binary immediate.
                let imm12 = (i_bit << 11) | (imm3 << 8) | imm8;
                let lsb = (imm3 << 2) | ((hw2 >> 6) & 3);
                let width = hw2 & 31;
                return match (hw1 >> 4) & 31 {
                    0 | 10 => {
                        let add = (hw1 >> 4) & 31 == 0;
                        if rn == 15 {
                            let mut i = Inst::new(Op::Adr, 4);
                            i.rd = rd as u8;
                            i.imm = imm12;
                            i.f = if add { F_ADD } else { 0 };
                            i
                        } else {
                            with_imm(dp(4, if add { DP_ADD } else { DP_SUB }, S_NO, rd, rn), imm12)
                        }
                    }
                    4 | 12 => {
                        let mut i = Inst::new(if (hw1 >> 4) & 31 == 4 { Op::Movw } else { Op::Movt }, 4);
                        i.rd = rd as u8;
                        i.imm = (rn << 12) | imm12;
                        i
                    }
                    16 | 18 | 24 | 26 => {
                        let unsigned = hw1 & 0x80 != 0;
                        let arithmetic = hw1 & 0x20 != 0;
                        if arithmetic && lsb == 0 {
                            let mut i = simple(if unsigned { Op::Usat16 } else { Op::Ssat16 }, 4, rd, rn, 0);
                            i.imm = hw2 & 15;
                            return i;
                        }
                        let mut i = simple(if unsigned { Op::Usat } else { Op::Ssat }, 4, rd, rn, 0);
                        i.imm = width;
                        let (kind, amount) = decode_imm_shift(if arithmetic { 2 } else { 0 }, lsb);
                        i.rs = kind;
                        i.b = amount;
                        i
                    }
                    20 | 28 => {
                        let mut i = simple(if hw1 & 0x80 != 0 { Op::Ubfx } else { Op::Sbfx }, 4, rd, rn, 0);
                        i.a = lsb as u8;
                        i.b = (width + 1) as u8;
                        i
                    }
                    22 => {
                        if width < lsb {
                            return undefined;
                        }
                        let mut i = simple(if rn == 15 { Op::Bfc } else { Op::Bfi }, 4, rd, rn, 0);
                        i.a = lsb as u8;
                        i.b = (width - lsb + 1) as u8;
                        i
                    }
                    _ => undefined,
                };
            }
            // Branches and miscellaneous control.
            let s = (hw1 >> 10) & 1;
            let j1 = (hw2 >> 13) & 1;
            let j2 = (hw2 >> 11) & 1;
            let imm11 = hw2 & 0x7ff;
            if hw2 & 0x5000 == 0 {
                if (hw1 >> 7) & 7 != 7 {
                    let offset = (s << 20) | (j2 << 19) | (j1 << 18) | ((hw1 & 0x3f) << 12) | (imm11 << 1);
                    return branch(Op::B, 4, ((hw1 >> 6) & 15) as u8, sign_extend(offset, 21));
                }
                return match (hw1 >> 4) & 0x7f {
                    0x38 | 0x39 => {
                        let mut i = Inst::new(Op::Msr, 4);
                        i.rn = rn as u8;
                        i.a = ((hw2 >> 10) & 3) as u8;
                        i
                    }
                    0x3a => Inst::new(Op::Nop, 4),
                    0x3b => Inst::new(if (hw2 >> 4) & 15 == 2 { Op::Clrex } else { Op::Nop }, 4),
                    0x3e | 0x3f => {
                        let mut i = Inst::new(Op::Mrs, 4);
                        i.rd = rd as u8;
                        i
                    }
                    _ => undefined,
                };
            }
            let i1 = !(j1 ^ s) & 1;
            let i2 = !(j2 ^ s) & 1;
            let offset = sign_extend((s << 24) | (i1 << 23) | (i2 << 22) | ((hw1 & 0x3ff) << 12) | (imm11 << 1), 25);
            match (hw2 >> 12) & 5 {
                1 => branch(Op::B, 4, 14, offset),
                4 => branch(Op::BlxImm, 4, 14, offset & !3),
                5 => branch(Op::Bl, 4, 14, offset),
                _ => undefined,
            }
        }
        _ => {
            if op2 & 0x71 == 0 {
                // Store single data item.
                let kind = match (hw1 >> 5) & 3 {
                    0 => LS_BYTE,
                    1 => LS_HALF,
                    2 => LS_WORD,
                    _ => return undefined,
                };
                if hw1 & 0x80 != 0 {
                    return load_store(4, false, kind, rt, rn, F_INDEX | F_ADD, hw2 & 0xfff);
                }
                if hw2 & 0x800 != 0 {
                    let flags = ((hw2 >> 10) & 1) as u8 * F_INDEX | ((hw2 >> 9) & 1) as u8 * F_ADD | ((hw2 >> 8) & 1) as u8 * F_WBACK;
                    return load_store(4, false, kind, rt, rn, flags, hw2 & 0xff);
                }
                return load_store_reg(4, false, kind, rt, rn, rm, ((hw2 >> 4) & 3) as u8);
            }
            if op2 & 0x61 == 1 {
                // Load byte, halfword or word.
                let signed = hw1 & 0x100 != 0;
                let kind = match ((hw1 >> 5) & 3, signed) {
                    (0, false) => LS_BYTE,
                    (0, true) => LS_SBYTE,
                    (1, false) => LS_HALF,
                    (1, true) => LS_SHALF,
                    (2, false) => LS_WORD,
                    _ => return undefined,
                };
                if rt == 15 && kind != LS_WORD {
                    return Inst::new(Op::Nop, 4); // preload hints
                }
                if rn == 15 {
                    let flags = F_INDEX | F_ALIGN_PC | if hw1 & 0x80 != 0 { F_ADD } else { 0 };
                    return load_store(4, true, kind, rt, 15, flags, hw2 & 0xfff);
                }
                if hw1 & 0x80 != 0 {
                    return load_store(4, true, kind, rt, rn, F_INDEX | F_ADD, hw2 & 0xfff);
                }
                if hw2 & 0x800 != 0 {
                    let flags = ((hw2 >> 10) & 1) as u8 * F_INDEX | ((hw2 >> 9) & 1) as u8 * F_ADD | ((hw2 >> 8) & 1) as u8 * F_WBACK;
                    return load_store(4, true, kind, rt, rn, flags, hw2 & 0xff);
                }
                return load_store_reg(4, true, kind, rt, rn, rm, ((hw2 >> 4) & 3) as u8);
            }
            if op2 & 0x70 == 0x20 {
                // Data processing with register operands.
                if hw2 & 0xf000 != 0xf000 {
                    return undefined;
                }
                if hw1 & 0x80 == 0 {
                    if hw2 & 0xf0 == 0 {
                        let s = if hw1 & 0x10 != 0 { S_YES } else { S_NO };
                        return with_reg_shift(dp(4, DP_MOV, s, rd, 0), rn, ((hw1 >> 5) & 3) as u8, rm);
                    }
                    if hw2 & 0x80 != 0 {
                        let kind = ((hw1 >> 4) & 7) as u8;
                        if kind > EXT_UXTB {
                            return undefined;
                        }
                        let mut i = simple(Op::Extend, 4, rd, rn, rm);
                        i.a = kind;
                        i.b = (((hw2 >> 4) & 3) * 8) as u8;
                        return i;
                    }
                    return undefined;
                }
                let group = (hw1 >> 4) & 7;
                let sub = (hw2 >> 4) & 3;
                return match (hw2 >> 6) & 3 {
                    0 | 1 => {
                        let operation = match group {
                            1 => 0, // add16
                            2 => 1, // asx
                            6 => 2, // sax
                            5 => 3, // sub16
                            0 => 4, // add8
                            4 => 7, // sub8
                            _ => return undefined,
                        };
                        if sub == 3 {
                            return undefined;
                        }
                        let mut i = simple(Op::Parallel, 4, rd, rn, rm);
                        i.a = operation;
                        // Prefix: 1 plain with GE flags, 2 saturating, 3 halving; bit 2 set for unsigned.
                        i.b = (sub as u8 + 1) | (((hw2 >> 6) & 1) as u8) << 2;
                        i
                    }
                    2 => match group {
                        0 => {
                            let mut i = simple(Op::Qadd, 4, rd, rn, rm);
                            i.a = (((sub >> 1) & 1) | ((sub & 1) << 1)) as u8;
                            i
                        }
                        1 => simple([Op::Rev, Op::Rev16, Op::Rbit, Op::Revsh][sub as usize], 4, rd, 0, rm),
                        2 if sub == 0 => simple(Op::Sel, 4, rd, rn, rm),
                        3 if sub == 0 => simple(Op::Clz, 4, rd, 0, rm),
                        _ => undefined,
                    },
                    _ => undefined,
                };
            }
            if op2 & 0x78 == 0x30 {
                // Multiply and multiply accumulate.
                let ra = rt;
                let sub = (hw2 >> 4) & 3;
                let mut i = simple(Op::Mul, 4, rd, rn, rm);
                i.rs = ra as u8;
                match (hw1 >> 4) & 7 {
                    0 => {
                        i.op = match (sub, ra) {
                            (0, 15) => Op::Mul,
                            (0, _) => Op::Mla,
                            (1, _) => Op::Mls,
                            _ => return undefined,
                        };
                    }
                    1 => {
                        i.op = if ra == 15 { Op::Smulxy } else { Op::Smlaxy };
                        i.a = (((sub >> 1) & 1) | ((sub & 1) << 1)) as u8;
                    }
                    2 | 4 => {
                        if sub > 1 {
                            return undefined;
                        }
                        i.op = if ra == 15 { Op::Smuad } else { Op::Smlad };
                        i.a = sub as u8 | if (hw1 >> 4) & 7 == 4 { 2 } else { 0 };
                    }
                    3 => {
                        if sub > 1 {
                            return undefined;
                        }
                        i.op = if ra == 15 { Op::Smulwy } else { Op::Smlawy };
                        i.a = (sub << 1) as u8;
                    }
                    5 | 6 => {
                        if sub > 1 {
                            return undefined;
                        }
                        let subtract = (hw1 >> 4) & 7 == 6;
                        i.op = if ra == 15 && !subtract { Op::Smmul } else { Op::Smmla };
                        i.a = sub as u8 | if subtract { 2 } else { 0 };
                    }
                    _ => {
                        if sub != 0 {
                            return undefined;
                        }
                        i.op = if ra == 15 { Op::Usad8 } else { Op::Usada8 };
                    }
                }
                return i;
            }
            if op2 & 0x78 == 0x38 {
                // Long multiply. `rs` is the low and `rd` the high result register.
                let sub = (hw2 >> 4) & 15;
                let mut i = simple(Op::Smull, 4, rd, rn, rm);
                i.rs = rt as u8;
                i.op = match ((hw1 >> 4) & 7, sub) {
                    (0, 0) => Op::Smull,
                    (2, 0) => Op::Umull,
                    (4, 0) => Op::Smlal,
                    (4, 8..=11) => {
                        i.a = (((sub >> 1) & 1) | ((sub & 1) << 1)) as u8;
                        Op::Smlalxy
                    }
                    (4, 12 | 13) => {
                        i.a = (sub & 1) as u8;
                        Op::Smlald
                    }
                    (5, 12 | 13) => {
                        i.a = (sub & 1) as u8 | 2;
                        Op::Smlald
                    }
                    (6, 0) => Op::Umlal,
                    (6, 6) => Op::Umaal,
                    _ => return undefined,
                };
                return i;
            }
            undefined
        }
    }
}
