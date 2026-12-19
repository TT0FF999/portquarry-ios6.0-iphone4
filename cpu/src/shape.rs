//! Native equivalents of QuartzCore's region (`CA::Shape`) set operations in the iPhone3,1 10A403
//! shared cache. A shape is a list of rows, each `[y, length, x...]` with `length` counting its
//! own two words, ended by `0x7fffffff`; a row's x values alternate between entering and leaving
//! the shape, and a row holds until the next one. The operations append their rows to a
//! `ShapeHandle`: the buffer at [0] (its capacity in words at [4]), the next free word at [4],
//! the row being written at [8], and the row before it at [0xc].
use std::collections::HashMap;

use crate::cpu::Cpu;
use crate::mem::Fault;
use crate::native::{Next, PRESERVED};

const END: u32 = 0x7fff_ffff;
/// `CA::ShapeHandle::finish(const int*)`, to which the operations pass the rows left over.
const FINISH: u32 = 0x3144_90d8;

/// Guest memory as an operation sees it: its writes are held back until it has run to the end
/// without needing a larger buffer, so that the guest can do it over when it does.
struct Pending<'a> {
    cpu: &'a mut Cpu,
    writes: HashMap<u32, u32>,
    steps: u32,
}

impl Pending<'_> {
    fn read(&mut self, address: u32) -> Result<u32, Fault> {
        self.steps += 1;
        if self.steps > 1 << 20 {
            return Err(Fault { address, access: 0, size: 4, protection: false });
        }
        match self.writes.get(&address) {
            Some(value) => Ok(*value),
            None => self.cpu.mem.read32(address),
        }
    }

    fn write(&mut self, address: u32, value: u32) {
        self.writes.insert(address, value);
    }

    fn commit(self) -> Result<(), Fault> {
        for (address, value) in self.writes {
            self.cpu.mem.write32(address, value)?;
        }
        Ok(())
    }
}

/// The end of a row: its length written, and the row dropped when it has the same x values as
/// the row before it, as at 0x3144900c.
fn close_row(memory: &mut Pending, free: &mut u32, row: &mut u32, previous: &mut u32) -> Result<(), Fault> {
    let length = ((free.wrapping_sub(*row)) as i32 >> 2) as u32;
    memory.write(row.wrapping_add(4), length);
    if *previous != 0 && memory.read(previous.wrapping_add(4))? == length {
        let mut index = 2u32;
        loop {
            if length == index {
                *free = *row;
                return Ok(());
            }
            let before = memory.read(previous.wrapping_add(index * 4))?;
            let now = memory.read(row.wrapping_add(index * 4))?;
            index = index.wrapping_add(1);
            if before != now {
                break;
            }
        }
    }
    *previous = *row;
    *row = *free;
    Ok(())
}

/// Where a merge stopped, and the rows it held in its frame when it did.
struct Merged {
    /// The row of `a` it stopped at, whose rows are left over.
    rest: u32,
    /// The next row of `a`, once any row was merged.
    next_a: Option<u32>,
    held_a: u32,
    held_b: u32,
    next_b: u32,
}

/// The loop the set operations share: the rows of `a` and `b` merged row by row into the handle
/// until either runs out. Within a row the x values of both alternate the state between 0 and
/// 3, a's in bit 0 and b's in bit 1, and an x goes out when the state enters or leaves `keep`
/// (1 for `a` less `b`, 3 for both). When `rest_of_a`, x values of `a` past the end of `b`'s go
/// out as they are. `None` when the buffer would have to grow.
fn merge(memory: &mut Pending, handle: u32, a: u32, b: u32, keep: u32, rest_of_a: bool) -> Result<Option<Merged>, Fault> {
    let base = memory.read(handle)?;
    let capacity = memory.read(base.wrapping_add(4))?;
    let mut free = memory.read(handle.wrapping_add(4))?;
    let mut row = memory.read(handle.wrapping_add(8))?;
    let mut previous = memory.read(handle.wrapping_add(12))?;
    let (mut a, mut b) = (a, b);
    let mut merged = Merged { rest: a, next_a: None, held_a: a, held_b: b, next_b: b };
    loop {
        let a_y = memory.read(a)?;
        if a_y == END {
            break;
        }
        let mut y = memory.read(b)?;
        if y == END {
            break;
        }
        let order = a_y.wrapping_sub(y) as i32;
        let (a_length, b_length, next_a);
        if order >= 1 {
            a_length = memory.read(merged.held_a.wrapping_add(4))?;
            next_a = a;
        } else {
            a_length = memory.read(a.wrapping_add(4))?;
            next_a = a.wrapping_add(a_length.wrapping_mul(4));
            merged.held_a = a;
        }
        if order <= -1 {
            y = a_y;
            b_length = memory.read(merged.held_b.wrapping_add(4))?;
        } else {
            b_length = memory.read(b.wrapping_add(4))?;
            merged.held_b = b;
            merged.next_b = b.wrapping_add(b_length.wrapping_mul(4));
        }
        merged.next_a = Some(next_a);
        let mut a_left = a_length.wrapping_sub(2);
        let needed = (free.wrapping_add(a_left.wrapping_add(b_length).wrapping_mul(4)).wrapping_sub(base)) as i32 >> 2;
        if needed > capacity as i32 {
            return Ok(None);
        }
        memory.write(free, y);
        memory.write(free.wrapping_add(4), 0);
        free = free.wrapping_add(8);
        let mut a_x = merged.held_a.wrapping_add(8);
        let a_done = 'merge: {
            if a_left == 0 {
                break 'merge true;
            }
            let mut b_left = b_length.wrapping_sub(2);
            if b_left == 0 {
                break 'merge false;
            }
            let mut b_x = merged.held_b.wrapping_add(8);
            let mut state = 0u32;
            loop {
                let bv = memory.read(b_x)?;
                let av = memory.read(a_x)?;
                let difference = av.wrapping_sub(bv) as i32;
                let (next, value);
                if difference > 0 {
                    next = state ^ 2;
                    b_left = b_left.wrapping_sub(1);
                    b_x = b_x.wrapping_add(4);
                    value = bv;
                } else {
                    a_left = a_left.wrapping_sub(1);
                    a_x = a_x.wrapping_add(4);
                    if difference == 0 {
                        next = state ^ 3;
                        b_left = b_left.wrapping_sub(1);
                        b_x = b_x.wrapping_add(4);
                        value = bv;
                    } else {
                        next = state ^ 1;
                        value = av;
                    }
                }
                if state == keep || next == keep {
                    memory.write(free, value);
                    free = free.wrapping_add(4);
                }
                if a_left == 0 {
                    break 'merge true;
                }
                state = next;
                if b_left == 0 {
                    break 'merge false;
                }
            }
        };
        if rest_of_a && !a_done {
            for index in 0..a_left {
                let value = memory.read(a_x.wrapping_add(index * 4))?;
                memory.write(free.wrapping_add(index * 4), value);
            }
            free = free.wrapping_add(a_left.wrapping_mul(4));
        }
        close_row(memory, &mut free, &mut row, &mut previous)?;
        a = next_a;
        b = merged.next_b;
    }
    merged.rest = a;
    memory.write(handle.wrapping_add(4), free);
    memory.write(handle.wrapping_add(8), row);
    memory.write(handle.wrapping_add(12), previous);
    Ok(Some(merged))
}

/// `CA::(anonymous)::shape_subtract(ShapeHandle&, const int* a, const int* b)` at 0x31448f2c:
/// the rows of `a` less those of `b`, until either runs out; the rest of `a` goes to
/// `ShapeHandle::finish`, which the guest reaches by a tail call. When the buffer has to grow,
/// the guest does it all.
pub(crate) fn shape_subtract(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let r = cpu.st.r;
    let mut memory = Pending { cpu, writes: HashMap::new(), steps: 0 };
    let Some(merged) = merge(&mut memory, r[0], r[1].wrapping_add(8), r[2].wrapping_add(8), 1, true)? else {
        return Ok(None);
    };
    memory.commit()?;
    cpu.st.r[1] = merged.rest;
    Ok(Some(Next::Resume(FINISH, PRESERVED | 0b11 | 1 << 14)))
}

/// The general case of `CA::Shape::intersect(const Shape*) const` at 0x3141fb14, from 0x3141fbda
/// with the shapes in r0 and r1: a `ShapeHandle` set up in the frame, with its buffer of 0x400
/// words, and the rows of both merged into it, up to the call of `ShapeHandle::finish` at
/// 0x3141fd78. The frame's slots are left as the guest leaves them.
pub(crate) fn shape_intersect(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let r = cpu.st.r;
    let (a, b, sp) = (r[0].wrapping_add(8), r[1].wrapping_add(8), r[13]);
    let mut memory = Pending { cpu, writes: HashMap::new(), steps: 0 };
    let handle = sp.wrapping_add(0x10);
    for (offset, value) in [
        (0x10, sp.wrapping_add(0x20)),
        (0x14, sp.wrapping_add(0x30)),
        (0x18, sp.wrapping_add(0x30)),
        (0x1c, sp.wrapping_add(0x28)),
        (0x20, 1),
        (0x24, 0x400),
        (0x28, 0x8000_0000),
        (0x2c, 2),
        (0x1020, 0),
        (0x4, b),
        (0xc, a),
        (0x8, b),
    ] {
        memory.write(sp.wrapping_add(offset), value);
    }
    let Some(merged) = merge(&mut memory, handle, a, b, 3, false)? else {
        return Ok(None);
    };
    if let Some(next_a) = merged.next_a {
        memory.write(sp, next_a);
    }
    memory.write(sp.wrapping_add(4), merged.held_b);
    memory.write(sp.wrapping_add(8), merged.next_b);
    memory.write(sp.wrapping_add(0xc), merged.held_a);
    memory.commit()?;
    Ok(Some(Next::Resume(0x3141_fd78, 1 << 13)))
}
