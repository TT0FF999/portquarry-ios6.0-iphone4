//! Straight runs of decoded instructions with a handler picked for each one in advance.
//!
//! A handler for one of the commonest forms runs it without the general checks of `Cpu::step`:
//! it is never inside an IT block, never reads the PC at run time, and leaves `r[15]` alone
//! unless it branches or traps. The run loop sets the PC when a run falls through its end.
//! Every other instruction goes through `generic`, which sets the PC and calls `Cpu::step`.

use crate::cpu::{add_with_carry, Cpu, Trap};
use crate::inst::*;

/// What a handler did.
pub(crate) type Flow = u8;
/// Go on with the next instruction of the run.
pub(crate) const NEXT: Flow = 0;
/// Execution left the run; `r[15]` (and the Thumb bit) say where it goes on.
pub(crate) const LEFT: Flow = 1;
/// The instruction trapped. The trap is in `Cpu::fast_trap`, `r[15]` as `Cpu::step` leaves it.
pub(crate) const TRAP: Flow = 2;
/// A fused compare whose branch was not taken: skip the branch too.
pub(crate) const SKIP: Flow = 3;
/// A fused compare whose branch was taken: two instructions ran and execution left the run.
pub(crate) const LEFT_FUSED: Flow = 4;

pub(crate) type Handler = fn(&mut Cpu, &Fast) -> Flow;

#[derive(Clone, Copy)]
pub(crate) struct Fast {
    pub run: Handler,
    pub inst: Inst,
    /// Address of the instruction.
    pub pc: u32,
    /// Branch target, or the return address of a `bl`.
    pub target: u32,
    /// Condition of a fused branch.
    pub cond: u8,
    /// What `fuse` needs to know about the handler.
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Other,
    CmpImm,
    CmpReg,
    BranchIf,
}

/// The IT state after one instruction of an IT block, as `Cpu::step` advances it.
pub(crate) fn advance_it(it: u8) -> u8 {
    if it & 7 == 0 {
        0
    } else {
        (it & 0xe0) | ((it << 1) & 0x1f)
    }
}

/// Picks the handler for `inst` at `pc`. `it` is the IT state before it runs: nonzero inside
/// an IT block, which makes it conditional.
pub(crate) fn prepare(inst: Inst, pc: u32, thumb: bool, it: u8) -> Fast {
    let ahead = if thumb { 4 } else { 8 };
    let align = |address: u32| if thumb { address & !1 } else { address & !3 };
    let mut fast = Fast { run: generic, inst, pc, target: 0, cond: 14, kind: Kind::Other };
    if inst.op == Op::It {
        if it == 0 {
            fast.run = it_start;
        }
        return fast;
    }
    if it != 0 {
        // Inside an IT block the 16-bit forms that set flags outside one do not.
        let outside = inst.s == S_OUTSIDE_IT;
        let run: Option<Handler> = match inst.op {
            Op::MovReg => Some(it_mov_reg),
            Op::MovImm | Op::Movw if inst.rd != 15 => Some(it_mov_imm),
            Op::AddReg => Some(it_add_reg),
            Op::AddImm => Some(it_add_imm),
            Op::SubImm => Some(it_sub_imm),
            Op::MovImmFlags if outside => Some(it_mov_imm),
            Op::AddImmFlags if outside => Some(it_add_imm),
            Op::SubImmFlags if outside => Some(it_sub_imm),
            Op::LoadWord => Some(it_load_word),
            Op::StoreWord => Some(it_store_word),
            _ => None,
        };
        if let Some(run) = run {
            fast.run = run;
            fast.cond = it >> 4;
            fast.target = u32::from(it) | u32::from(advance_it(it)) << 8;
        }
        return fast;
    }
    let reads_pc = inst.rd == 15 || inst.rn == 15 || inst.rm == 15;
    if inst.cond < 14 {
        if inst.op == Op::B {
            fast.run = branch_if;
            fast.kind = Kind::BranchIf;
            fast.target = align(pc.wrapping_add(ahead).wrapping_add(inst.imm));
        }
        return fast;
    }
    fast.run = match inst.op {
        Op::MovReg => mov_reg,
        Op::MovImm | Op::Movw if inst.rd != 15 => mov_imm,
        Op::Movt if inst.rd != 15 => movt,
        Op::AddReg => add_reg,
        Op::AddImm => add_imm,
        Op::SubImm => sub_imm,
        Op::MovImmFlags => mov_imm_flags,
        Op::AddImmFlags => add_imm_flags,
        Op::SubImmFlags => sub_imm_flags,
        Op::CmpReg => {
            fast.kind = Kind::CmpReg;
            cmp_reg
        }
        Op::CmpImm => {
            fast.kind = Kind::CmpImm;
            cmp_imm
        }
        Op::LoadWord => load_word,
        Op::StoreWord => store_word,
        Op::Dp if inst.rd != 15 && inst.rn != 15 && inst.rm != 15 && (inst.k != K_SHIFT_REG || inst.rs != 15) => data,
        Op::Load if inst.rd != 15 && inst.a <= LS_SHALF && inst.f & F_REG == 0 && inst.f & F_WBACK == 0 && inst.f & F_INDEX != 0
            && (inst.rn == 15 || inst.f & F_ALIGN_PC != 0) =>
        {
            // A literal: the address is known now.
            let base = pc.wrapping_add(ahead);
            let base = if inst.f & F_ALIGN_PC != 0 { base & !3 } else { base };
            fast.target = if inst.f & F_ADD != 0 { base.wrapping_add(inst.imm) } else { base.wrapping_sub(inst.imm) };
            literal
        }
        Op::Load if inst.rd != 15 && inst.rn != 15 && inst.a <= LS_SHALF && inst.f & F_ALIGN_PC == 0 && (inst.f & F_REG == 0 || inst.rm != 15) => load,
        Op::Store if inst.rd != 15 && inst.rn != 15 && inst.a <= LS_HALF && inst.f & F_ALIGN_PC == 0 && (inst.f & F_REG == 0 || inst.rm != 15) => store,
        Op::Ldm if inst.rn != 15 && inst.imm >> 15 & 1 == 0 && inst.imm != 0 => load_multiple,
        Op::Stm if inst.rn != 15 && inst.imm >> 15 & 1 == 0 && inst.imm != 0 => store_multiple,
        Op::VfpMemory if inst.rn != 15 => vfp_memory,
        Op::VfpBinary => vfp_binary,
        Op::VfpCompare => vfp_compare,
        Op::VfpFlags => vfp_flags,
        Op::NeonFloat => neon_float,
        Op::NeonLogic => neon_logic,
        Op::B => {
            fast.target = align(pc.wrapping_add(ahead).wrapping_add(inst.imm));
            branch
        }
        Op::Bl => {
            fast.target = align(pc.wrapping_add(ahead).wrapping_add(inst.imm));
            branch_link
        }
        Op::Cbz if thumb && !reads_pc => {
            fast.target = pc.wrapping_add(4).wrapping_add(inst.imm) & !1;
            compare_branch_zero
        }
        _ => generic,
    };
    fast
}

/// Fuses a compare with the conditional branch that follows it, if `previous` is one.
pub(crate) fn fuse(previous: &mut Fast, branch: &Fast) {
    if branch.kind != Kind::BranchIf {
        return;
    }
    previous.run = match previous.kind {
        Kind::CmpImm => cmp_imm_branch,
        Kind::CmpReg => cmp_reg_branch,
        _ => return,
    };
    previous.kind = Kind::Other;
    previous.target = branch.target;
    previous.cond = branch.inst.cond;
}

#[inline(always)]
fn trapped(cpu: &mut Cpu, fast: &Fast, trap: Trap) -> Flow {
    cpu.st.r[15] = fast.pc;
    cpu.fast_trap = trap;
    TRAP
}

pub(crate) fn generic(cpu: &mut Cpu, fast: &Fast) -> Flow {
    cpu.st.r[15] = fast.pc;
    let thumb = cpu.st.thumb;
    match cpu.step(&fast.inst) {
        Ok(()) => {
            if cpu.st.r[15] != fast.pc.wrapping_add(u32::from(fast.inst.len)) || cpu.st.thumb != thumb {
                LEFT
            } else {
                NEXT
            }
        }
        Err(trap) => {
            cpu.fast_trap = trap;
            TRAP
        }
    }
}

macro_rules! regs {
    ($fast:ident) => {
        (usize::from($fast.inst.rd) & 15, usize::from($fast.inst.rn) & 15, usize::from($fast.inst.rm) & 15)
    };
}

fn it_start(cpu: &mut Cpu, fast: &Fast) -> Flow {
    cpu.st.it = fast.inst.imm as u8;
    NEXT
}

/// Instructions inside an IT block: `cond` is the block's condition for this one, `target` the
/// IT state before it (bits 0 to 7) and after it (bits 8 to 15).
macro_rules! covered {
    ($name:ident, $inner:ident) => {
        fn $name(cpu: &mut Cpu, fast: &Fast) -> Flow {
            if fast.cond >= 14 || cpu.condition(fast.cond) {
                let flow = $inner(cpu, fast);
                if flow == TRAP {
                    cpu.st.it = fast.target as u8;
                    return TRAP;
                }
            }
            cpu.st.it = (fast.target >> 8) as u8;
            NEXT
        }
    };
}

covered!(it_mov_reg, mov_reg);
covered!(it_mov_imm, mov_imm);
covered!(it_add_reg, add_reg);
covered!(it_add_imm, add_imm);
covered!(it_sub_imm, sub_imm);
covered!(it_load_word, load_word);
covered!(it_store_word, store_word);

#[inline(always)]
fn mov_reg(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, _, rm) = regs!(fast);
    cpu.st.r[rd] = cpu.st.r[rm];
    NEXT
}

#[inline(always)]
fn mov_imm(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, _, _) = regs!(fast);
    cpu.st.r[rd] = fast.inst.imm;
    NEXT
}

fn movt(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, _, _) = regs!(fast);
    cpu.st.r[rd] = (cpu.st.r[rd] & 0xffff) | fast.inst.imm << 16;
    NEXT
}

#[inline(always)]
fn add_reg(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, rm) = regs!(fast);
    cpu.st.r[rd] = cpu.st.r[rn].wrapping_add(cpu.st.r[rm]);
    NEXT
}

#[inline(always)]
fn add_imm(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    cpu.st.r[rd] = cpu.st.r[rn].wrapping_add(fast.inst.imm);
    NEXT
}

#[inline(always)]
fn sub_imm(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    cpu.st.r[rd] = cpu.st.r[rn].wrapping_sub(fast.inst.imm);
    NEXT
}

#[inline(always)]
fn set_nz(cpu: &mut Cpu, value: u32) {
    cpu.st.n = value >> 31 != 0;
    cpu.st.z = value == 0;
}

/// Outside an IT block `S_OUTSIDE_IT` sets the flags too, so these always do.
fn mov_imm_flags(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, _, _) = regs!(fast);
    let i = &fast.inst;
    cpu.st.r[rd] = i.imm;
    set_nz(cpu, i.imm);
    if i.b != 0 {
        cpu.st.c = i.b != 1;
    }
    NEXT
}

#[inline(always)]
fn add_flags(cpu: &mut Cpu, x: u32, y: u32, carry: bool) -> u32 {
    let (result, carry, overflow) = add_with_carry(x, y, carry);
    set_nz(cpu, result);
    cpu.st.c = carry;
    cpu.st.v = overflow;
    result
}

fn add_imm_flags(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    cpu.st.r[rd] = add_flags(cpu, cpu.st.r[rn], fast.inst.imm, false);
    NEXT
}

fn sub_imm_flags(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    cpu.st.r[rd] = add_flags(cpu, cpu.st.r[rn], !fast.inst.imm, true);
    NEXT
}

fn cmp_reg(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (_, rn, rm) = regs!(fast);
    add_flags(cpu, cpu.st.r[rn], !cpu.st.r[rm], true);
    NEXT
}

fn cmp_imm(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (_, rn, _) = regs!(fast);
    add_flags(cpu, cpu.st.r[rn], !fast.inst.imm, true);
    NEXT
}

#[inline(always)]
fn take(cpu: &mut Cpu, fast: &Fast) -> Flow {
    if cpu.condition(fast.cond) {
        cpu.st.r[15] = fast.target;
        LEFT_FUSED
    } else {
        SKIP
    }
}

fn cmp_imm_branch(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (_, rn, _) = regs!(fast);
    add_flags(cpu, cpu.st.r[rn], !fast.inst.imm, true);
    take(cpu, fast)
}

fn cmp_reg_branch(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (_, rn, rm) = regs!(fast);
    add_flags(cpu, cpu.st.r[rn], !cpu.st.r[rm], true);
    take(cpu, fast)
}

#[inline(always)]
fn load_word(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    match cpu.mem.read32(cpu.st.r[rn].wrapping_add(fast.inst.imm)) {
        Ok(value) => {
            cpu.st.r[rd] = value;
            NEXT
        }
        Err(fault) => trapped(cpu, fast, Trap::Fault(fault)),
    }
}

#[inline(always)]
fn store_word(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    match cpu.mem.write32(cpu.st.r[rn].wrapping_add(fast.inst.imm), cpu.st.r[rd]) {
        Ok(()) => NEXT,
        Err(fault) => trapped(cpu, fast, Trap::Fault(fault)),
    }
}

/// Data processing outside an IT block, with no operand or result in the PC.
fn data(cpu: &mut Cpu, fast: &Fast) -> Flow {
    cpu.in_it = false;
    let _ = cpu.data_processing(&fast.inst);
    NEXT
}

#[inline(always)]
fn transfer_address(cpu: &Cpu, fast: &Fast) -> (u32, u32) {
    let i = &fast.inst;
    let offset = if i.f & F_REG != 0 {
        crate::cpu::shift_c(cpu.st.r[usize::from(i.rm) & 15], i.rs, u32::from(i.b), cpu.st.c).0
    } else {
        i.imm
    };
    let base = cpu.st.r[usize::from(i.rn) & 15];
    let moved = if i.f & F_ADD != 0 { base.wrapping_add(offset) } else { base.wrapping_sub(offset) };
    (if i.f & F_INDEX != 0 { moved } else { base }, moved)
}

#[inline(always)]
fn read_sized(cpu: &mut Cpu, kind: u8, address: u32) -> Result<u32, crate::mem::Fault> {
    Ok(match kind {
        LS_WORD => cpu.mem.read32(address)?,
        LS_BYTE => u32::from(cpu.mem.read8(address)?),
        LS_HALF => u32::from(cpu.mem.read16(address)?),
        LS_SBYTE => cpu.mem.read8(address)? as i8 as u32,
        _ => cpu.mem.read16(address)? as i16 as u32,
    })
}

/// Any load of up to a word with the PC in none of its registers.
fn load(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (address, moved) = transfer_address(cpu, fast);
    match read_sized(cpu, fast.inst.a, address) {
        Ok(value) => {
            if fast.inst.f & F_WBACK != 0 {
                cpu.st.r[usize::from(fast.inst.rn) & 15] = moved;
            }
            cpu.st.r[usize::from(fast.inst.rd) & 15] = value;
            NEXT
        }
        Err(fault) => trapped(cpu, fast, Trap::Fault(fault)),
    }
}

/// A load from an address relative to the PC, worked out in `target`.
fn literal(cpu: &mut Cpu, fast: &Fast) -> Flow {
    match read_sized(cpu, fast.inst.a, fast.target) {
        Ok(value) => {
            cpu.st.r[usize::from(fast.inst.rd) & 15] = value;
            NEXT
        }
        Err(fault) => trapped(cpu, fast, Trap::Fault(fault)),
    }
}

/// Any store of up to a word with the PC in none of its registers.
fn store(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (address, moved) = transfer_address(cpu, fast);
    let value = cpu.st.r[usize::from(fast.inst.rd) & 15];
    let written = match fast.inst.a {
        LS_WORD => cpu.mem.write32(address, value),
        LS_BYTE => cpu.mem.write8(address, value as u8),
        _ => cpu.mem.write16(address, value as u16),
    };
    match written {
        Ok(()) => {
            if fast.inst.f & F_WBACK != 0 {
                cpu.st.r[usize::from(fast.inst.rn) & 15] = moved;
            }
            NEXT
        }
        Err(fault) => trapped(cpu, fast, Trap::Fault(fault)),
    }
}

/// The first address of an `ldm` or `stm` and its base after writeback.
#[inline(always)]
fn multiple_addresses(cpu: &Cpu, i: &Inst) -> (u32, u32) {
    let count = i.imm.count_ones();
    let base = cpu.st.r[usize::from(i.rn) & 15];
    let first = match i.a {
        1 => base,
        3 => base.wrapping_add(4),
        0 => base.wrapping_sub(4 * count).wrapping_add(4),
        _ => base.wrapping_sub(4 * count),
    };
    (first, if i.a & 1 != 0 { base.wrapping_add(4 * count) } else { base.wrapping_sub(4 * count) })
}

/// `ldm` without the PC: every word is read before any register changes.
fn load_multiple(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let i = &fast.inst;
    let (mut address, after) = multiple_addresses(cpu, i);
    let mut values = [0u32; 15];
    let mut list = i.imm;
    while list != 0 {
        let register = list.trailing_zeros() as usize;
        match cpu.mem.read32(address) {
            Ok(value) => values[register] = value,
            Err(fault) => return trapped(cpu, fast, Trap::Fault(fault)),
        }
        address = address.wrapping_add(4);
        list &= list - 1;
    }
    if i.f & F_WBACK != 0 {
        cpu.st.r[usize::from(i.rn) & 15] = after;
    }
    let mut list = i.imm;
    while list != 0 {
        let register = list.trailing_zeros() as usize;
        cpu.st.r[register] = values[register];
        list &= list - 1;
    }
    NEXT
}

/// `stm` without the PC.
fn store_multiple(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let i = &fast.inst;
    let (mut address, after) = multiple_addresses(cpu, i);
    let mut list = i.imm;
    while list != 0 {
        let register = list.trailing_zeros() as usize;
        if let Err(fault) = cpu.mem.write32(address, cpu.st.r[register]) {
            return trapped(cpu, fast, Trap::Fault(fault));
        }
        address = address.wrapping_add(4);
        list &= list - 1;
    }
    if i.f & F_WBACK != 0 {
        cpu.st.r[usize::from(i.rn) & 15] = after;
    }
    NEXT
}

fn vfp_memory(cpu: &mut Cpu, fast: &Fast) -> Flow {
    match crate::simd::execute_memory(cpu, &fast.inst) {
        Ok(()) => NEXT,
        Err(trap) => trapped(cpu, fast, trap),
    }
}

fn vfp_binary(cpu: &mut Cpu, fast: &Fast) -> Flow {
    crate::simd::execute_binary(&mut cpu.st, &fast.inst);
    NEXT
}

fn vfp_compare(cpu: &mut Cpu, fast: &Fast) -> Flow {
    crate::simd::execute_compare(&mut cpu.st, &fast.inst);
    NEXT
}

fn vfp_flags(cpu: &mut Cpu, _fast: &Fast) -> Flow {
    let flags = (cpu.st.fpscr & 0xf000_0000) | u32::from(cpu.st.q) << 27;
    cpu.st.set_apsr(flags, true, false);
    NEXT
}

fn neon_float(cpu: &mut Cpu, fast: &Fast) -> Flow {
    crate::simd::execute_float(&mut cpu.st, &fast.inst);
    NEXT
}

fn neon_logic(cpu: &mut Cpu, fast: &Fast) -> Flow {
    crate::simd::execute_logic(&mut cpu.st, &fast.inst);
    NEXT
}

fn branch(cpu: &mut Cpu, fast: &Fast) -> Flow {
    cpu.st.r[15] = fast.target;
    LEFT
}

fn branch_if(cpu: &mut Cpu, fast: &Fast) -> Flow {
    if cpu.condition(fast.inst.cond) {
        cpu.st.r[15] = fast.target;
        LEFT
    } else {
        NEXT
    }
}

fn branch_link(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let next = fast.pc.wrapping_add(u32::from(fast.inst.len));
    cpu.st.r[14] = if cpu.st.thumb { next | 1 } else { next };
    cpu.st.r[15] = fast.target;
    LEFT
}

fn compare_branch_zero(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (_, rn, _) = regs!(fast);
    if (cpu.st.r[rn] == 0) != (fast.inst.a != 0) {
        cpu.st.r[15] = fast.target;
        LEFT
    } else {
        NEXT
    }
}
