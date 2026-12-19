//! Times the interpreter on a small Thumb loop of the instructions the render server runs most:
//! word loads and stores, register moves, adds, compares and conditional branches.
//! `cargo run --release --example interpreter-speed`

use pqcpu::cpu::{Cpu, Stop};
use std::time::Instant;

const CODE: u32 = 0x1_0000;
const DATA: u32 = 0x2_0000;

fn main() {
    let code: Vec<u8> = [
        0x680a_u16, // loop: ldr r2, [r1]
        0x684b,     // ldr r3, [r1, #4]
        0x441a,     // add r2, r3
        0x608a,     // str r2, [r1, #8]
        0x4614,     // mov r4, r2
        0x2c05,     // cmp r4, #5
        0xd000,     // beq over the next
        0x3501,     // adds r5, #1
        0x3801,     // subs r0, #1
        0xd1f5,     // bne loop
        0xdf00,     // svc 0
    ]
    .iter()
    .flat_map(|half| half.to_le_bytes())
    .collect();
    let iterations = 30_000_000;
    let mut best = f64::MAX;
    for _ in 0..5 {
        let mut cpu = Cpu::new();
        assert!(cpu.mem.map(CODE, 0x1000, 5));
        assert!(cpu.mem.map(DATA, 0x1000, 3));
        assert!(cpu.mem.write_raw(CODE, &code));
        cpu.st.r[15] = CODE;
        cpu.st.thumb = true;
        cpu.st.r[0] = iterations;
        cpu.st.r[1] = DATA;
        let start = Instant::now();
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        let seconds = start.elapsed().as_secs_f64();
        assert_eq!(cpu.st.r[5], iterations);
        best = best.min(seconds);
    }
    let instructions = f64::from(iterations) * 10.0;
    println!("{:.1} million instructions a second, {:.2} ns each", instructions / best / 1e6, best / instructions * 1e9);
}
