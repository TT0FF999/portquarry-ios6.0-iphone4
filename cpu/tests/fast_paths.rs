//! Random Thumb programs give the same result whether the interpreter runs them a whole decoded
//! run at a time, through the fast handlers, or one instruction at a time.

use pqcpu::cpu::{Cpu, Stop};

const CODE: u32 = 0x1_0000;
const DATA: u32 = 0x2_0000;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }

    fn below(&mut self, n: u32) -> u32 {
        self.next() % n
    }
}

/// One instruction that neither branches nor touches r7, which holds the data address.
fn plain(random: &mut Random) -> u16 {
    // r6 is only read, as a small register offset; r7 is the data.
    let rd = random.below(6) as u16;
    let rn = random.below(7) as u16;
    let rm = random.below(8) as u16;
    let imm8 = random.below(256) as u16;
    let imm3 = random.below(8) as u16;
    let imm5 = random.below(32) as u16;
    let list = (random.next() & random.next() & 0xff) as u16;
    match random.below(22) {
        0 => 0x2000 | rd << 8 | imm8,                // movs rd, #imm8
        1 => 0x2800 | rn << 8 | imm8,                // cmp rn, #imm8
        2 => 0x3000 | rd << 8 | imm8,                // adds rd, #imm8
        3 => 0x3800 | rd << 8 | imm8,                // subs rd, #imm8
        4 => 0x1c00 | imm3 << 6 | rn << 3 | rd,      // adds rd, rn, #imm3
        5 => 0x1e00 | imm3 << 6 | rn << 3 | rd,      // subs rd, rn, #imm3
        6 => 0x4600 | rm << 3 | rd,                  // mov rd, rm
        7 => 0x4400 | rm << 3 | rd,                  // add rd, rm
        8 => 0x4280 | rm << 3 | rn,                  // cmp rn, rm
        9 => 0x6800 | imm5 << 6 | 7 << 3 | rd,       // ldr rd, [r7, #imm5 * 4]
        10 => 0x6000 | imm5 << 6 | 7 << 3 | rd,      // str rd, [r7, #imm5 * 4]
        11 => 0x7800 | imm5 << 6 | 7 << 3 | rd,      // ldrb rd, [r7, #imm5]
        12 => 0x8800 | imm5 << 6 | 7 << 3 | rd,      // ldrh rd, [r7, #imm5 * 2]
        13 => 0x8000 | imm5 << 6 | 7 << 3 | rd,      // strh rd, [r7, #imm5 * 2]
        14 => 0x7000 | imm5 << 6 | 7 << 3 | rd,      // strb rd, [r7, #imm5]
        15 => 0x4000 | (random.below(16) as u16) << 6 | rm << 3 | rd, // ands, tst, orrs, mvns...
        16 => 0x5600 | 6 << 6 | 7 << 3 | rd,        // ldrsb rd, [r7, rm]
        17 => 0x5e00 | 6 << 6 | 7 << 3 | rd,        // ldrsh rd, [r7, rm]
        18 => 0x5800 | 6 << 6 | 7 << 3 | rd,        // ldr rd, [r7, rm]
        19 => 0xb400 | (list & 0x7f).max(1),         // push {list}
        20 => 0xbc00 | (list & 0x3f).max(1),         // pop {list}
        _ => 0x0000 | (imm5 % 3) << 11 | imm5 << 6 | rm << 3 | rd, // lsls, lsrs, asrs rd, rm, #imm5
    }
}

/// A program of units: single instructions, IT blocks, and forward branches to later units.
fn program(random: &mut Random) -> Vec<u16> {
    let units = 120usize;
    let mut layout: Vec<Vec<u16>> = Vec::new();
    let mut branches = Vec::new();
    for unit in 0..units {
        match random.below(8) {
            0 => {
                let first = random.below(14) as u16;
                let count = 1 + random.below(4) as u16;
                // The low bits of the mask: one bit per further instruction, then a one.
                let mut mask = 1u16 << (4 - count);
                for slot in 1..count {
                    let same = random.below(2) as u16;
                    let bit = if same == 1 { first & 1 } else { !first & 1 };
                    mask |= bit << (4 - slot);
                }
                let mut group = vec![0xbf00 | first << 4 | mask];
                for _ in 0..count {
                    group.push(plain(random));
                }
                layout.push(group);
            }
            1 | 2 if unit + 2 < units => {
                branches.push((layout.len(), unit + 1 + random.below((units - unit - 1).min(6) as u32) as usize, random.below(3)));
                layout.push(vec![0]);
            }
            _ => layout.push(vec![plain(random)]),
        }
    }
    layout.push(vec![0xdf00]); // svc 0
    let offsets: Vec<u32> = layout
        .iter()
        .scan(0u32, |at, unit| {
            let here = *at;
            *at += 2 * unit.len() as u32;
            Some(here)
        })
        .collect();
    for (index, target, kind) in branches {
        let target = target.max(index + 1);
        let distance = offsets[target] - (offsets[index] + 4);
        layout[index][0] = match kind {
            // cbz or cbnz on a low register, up to 126 bytes ahead.
            0 if distance <= 126 => {
                let rn = random.below(7) as u16;
                let nonzero = random.below(2) as u16;
                0xb100 | nonzero << 11 | ((distance as u16 >> 6) & 1) << 9 | ((distance as u16 >> 1) & 31) << 3 | rn
            }
            // b<cond>, up to 254 bytes ahead.
            _ if distance <= 254 => 0xd000 | (random.below(14) as u16) << 8 | (distance as u16 >> 1),
            _ => 0xbf00, // nop
        };
    }
    layout.concat()
}

fn machine(code: &[u16], seed: u64) -> Cpu {
    let bytes: Vec<u8> = code.iter().flat_map(|half| half.to_le_bytes()).collect();
    let mut cpu = Cpu::new();
    assert!(cpu.mem.map(CODE, 0x2000, 5));
    assert!(cpu.mem.map(DATA, 0x1000, 3));
    assert!(cpu.mem.write_raw(CODE, &bytes));
    let mut random = Random(seed | 1);
    let data: Vec<u8> = (0..0x1000).map(|_| random.next() as u8).collect();
    assert!(cpu.mem.write_raw(DATA, &data));
    for register in 0..7 {
        cpu.st.r[register] = random.below(16) * random.below(3);
    }
    cpu.st.r[7] = DATA;
    cpu.st.r[13] = DATA + 0x800;
    cpu.st.r[15] = CODE;
    cpu.st.thumb = true;
    cpu
}

fn outcome(cpu: &mut Cpu) -> (Vec<u32>, [bool; 4], u8, Vec<u8>) {
    let mut data = vec![0; 0x1000];
    assert!(cpu.mem.read_raw(DATA, &mut data));
    (cpu.st.r.to_vec(), [cpu.st.n, cpu.st.z, cpu.st.c, cpu.st.v], cpu.st.it, data)
}

#[test]
fn whole_runs_match_single_steps() {
    let mut faults = 0;
    for seed in 1..1000u64 {
        let mut random = Random(seed * 0x9e37_79b9_7f4a_7c15);
        let code = program(&mut random);
        let mut whole = machine(&code, seed);
        // Loads through a register offset can leave the data; both must stop at the same fault.
        let stop = whole.run(u64::MAX, u32::MAX);
        assert!(matches!(stop, Stop::Svc | Stop::Fault), "seed {seed}: {stop:?}");
        faults += usize::from(stop == Stop::Fault);
        let mut single = machine(&code, seed);
        let mut steps = 0;
        let single_stop = loop {
            match single.run(1, u32::MAX) {
                Stop::Count => steps += 1,
                other => break other,
            }
            assert!(steps < 100_000);
        };
        assert_eq!(stop, single_stop, "seed {seed}");
        assert_eq!(outcome(&mut whole), outcome(&mut single), "seed {seed}");
    }
    assert!(faults < 100, "{faults} of the programs faulted");
}
