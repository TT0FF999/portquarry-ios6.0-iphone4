//! Counts interpreted guest instructions by address and times the native routines.
//! Only in builds with the `profile` feature.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::time::Duration;

const PAGE: usize = 12;

#[derive(Default)]
struct Profile {
    on: bool,
    /// One counter per two bytes of every guest page that ran.
    pages: Vec<Option<Box<[u32; 1 << (PAGE - 1)]>>>,
    natives: BTreeMap<u32, (u64, u64, Duration)>,
    decoded: u64,
    flushes: BTreeMap<&'static str, u64>,
    ops: BTreeMap<String, u64>,
}

thread_local! {
    static PROFILE: RefCell<Profile> = RefCell::default();
}

/// Starts counting on this thread from zero.
pub fn start() {
    PROFILE.with_borrow_mut(|profile| {
        *profile = Profile { on: true, ..Profile::default() };
        profile.pages.resize_with(1 << (32 - PAGE), || None);
    });
}

#[inline]
pub(crate) fn instruction(pc: u32) {
    PROFILE.with_borrow_mut(|profile| {
        if profile.on {
            let page = profile.pages[(pc >> PAGE) as usize].get_or_insert_with(|| Box::new([0; 1 << (PAGE - 1)]));
            page[(pc as usize & ((1 << PAGE) - 1)) >> 1] += 1;
        }
    });
}

/// Counts instruction forms too when `PQ_PROFILE_OPS` is set; it slows the run down a lot.
pub(crate) fn op(i: &crate::inst::Inst, thumb: bool) {
    static OPS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*OPS.get_or_init(|| std::env::var_os("PQ_PROFILE_OPS").is_some()) {
        return;
    }
    PROFILE.with_borrow_mut(|profile| {
        if profile.on {
            let key = format!("{:?} a{} k{} s{} f{} cond{} rd15:{} rn15:{} t{}", i.op, i.a, i.k, i.s, i.f, i.cond != 14, i.rd == 15, i.rn == 15, thumb as u8);
            *profile.ops.entry(key).or_default() += 1;
        }
    });
}

pub(crate) fn decoded() {
    PROFILE.with_borrow_mut(|profile| profile.decoded += 1);
}

/// All decoded instructions were dropped, and why.
pub(crate) fn flush(reason: &'static str) {
    PROFILE.with_borrow_mut(|profile| *profile.flushes.entry(reason).or_default() += 1);
}

pub(crate) fn native(id: u32, completed: bool, time: Duration) {
    PROFILE.with_borrow_mut(|profile| {
        if profile.on {
            let entry = profile.natives.entry(id).or_default();
            entry.0 += 1;
            entry.1 += u64::from(!completed);
            entry.2 += time;
        }
    });
}

/// Stops and writes `pc <address> <count>` and `native <id> <calls> <declined> <microseconds>` lines,
/// then how often instructions were decoded again and the decoded ones dropped.
pub fn finish(output: &mut dyn Write) -> io::Result<()> {
    let profile = PROFILE.take();
    for (number, page) in profile.pages.iter().enumerate() {
        for (index, count) in page.iter().flat_map(|page| page.iter().enumerate()).filter(|(_, &count)| count != 0) {
            writeln!(output, "pc {:08x} {count}", (number << PAGE) + index * 2)?;
        }
    }
    for (id, (calls, declined, time)) in profile.natives {
        writeln!(output, "native {id} {calls} {declined} {}", time.as_micros())?;
    }
    writeln!(output, "decoded {}", profile.decoded)?;
    for (key, count) in profile.ops {
        writeln!(output, "op {count} {key}")?;
    }
    for (reason, count) in profile.flushes {
        writeln!(output, "flush {reason} {count}")?;
    }
    Ok(())
}
