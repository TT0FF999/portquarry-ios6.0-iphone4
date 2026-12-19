//! UIKit lifecycle delivery for a hosted application.

use crate::guest_call::GuestStack;
use pqcpu::cpu::{Cpu, State};
use std::io;

pub(crate) const APPLICATION_STATE: u32 = 0x34d93388;
pub(crate) const APPLICATION: u32 = 0x39f1cd28;

#[derive(Clone, Copy, Default)]
enum ApplicationState {
    #[default]
    Active = 0,
    Inactive = 1,
    Background = 2,
}

pub(crate) struct Lifecycle {
    state: ApplicationState,
    foreground: bool,
    interrupted: Option<State>,
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self {
            state: ApplicationState::Active,
            foreground: true,
            interrupted: None,
        }
    }
}

impl Lifecycle {
    pub(crate) fn request(&mut self, foreground: bool) {
        self.foreground = foreground;
    }

    pub(crate) fn pending(&self) -> bool {
        self.interrupted.is_some()
            || !matches!(
                (self.foreground, self.state),
                (true, ApplicationState::Active) | (false, ApplicationState::Background)
            )
    }

    pub(crate) fn calling(&self) -> bool {
        self.interrupted.is_some()
    }

    pub(crate) fn application_state(&self, cpu: &Cpu) -> Option<u32> {
        (self.pending() || !self.foreground)
            .then(|| read_word(cpu, APPLICATION))
            .flatten()
            .filter(|&app| app != 0 && app == cpu.st.r[0])
            .map(|_| self.state as u32)
    }

    /// Called on the main thread from the observer, outside guest event handlers.
    pub(crate) fn deliver(&mut self, cpu: &mut Cpu, stub: u32, return_address: u32) -> io::Result<bool> {
        use ApplicationState::{Active, Background, Inactive};
        let (state, selector, notification) = match (self.foreground, self.state) {
            (false, Active) => (Inactive, 0x3520155c, 0x39f098ec), // Will resign active
            (false, Inactive) => (Background, 0x35201579, 0x39f098e0), // Did enter background
            (true, Background) => (Inactive, 0x35201598, 0x39f098e4), // Will enter foreground
            (true, Inactive) => (Active, 0x35201540, 0x39f098e8), // Did become active
            (_, _) => return Ok(false),
        };
        let Some(app) = read_word(cpu, APPLICATION).filter(|&app| app != 0) else {
            return Ok(false);
        };
        let notification = read_word(cpu, notification)
            .ok_or_else(|| io::Error::other("cannot read the guest lifecycle notification"))?;
        let interrupted = cpu.st;
        GuestStack::from_cpu(cpu)?.call(cpu, stub | 1, &[app, selector, notification], return_address)?;
        self.interrupted = Some(interrupted);
        self.state = state;
        Ok(true)
    }

    pub(crate) fn restore(&mut self, cpu: &mut Cpu) -> io::Result<()> {
        cpu.st = self.interrupted.take()
            .ok_or_else(|| io::Error::other("unexpected guest lifecycle return"))?;
        Ok(())
    }
}

pub(crate) fn read_word(cpu: &Cpu, address: u32) -> Option<u32> {
    let mut bytes = [0; 4];
    cpu.mem.read_raw(address, &mut bytes).then(|| u32::from_le_bytes(bytes))
}

pub(crate) fn trampoline() -> impl Iterator<Item = u8> {
    let instructions = [
        // Save the app, callback selector and notification in callee-saved registers.
        0xb5f0u16, 0xb081, 0x4604, 0x460d, 0x4616, 0x4f0a,
        // Fetch the delegate and call it if it implements the selector.
        0x490a, 0x47b8, 0x9000, 0x490a, 0x462a, 0x47b8, 0xb118,
        0x9800, 0x4629, 0x4622, 0x47b8,
        // Post the corresponding NSNotification with the application as its object.
        0x4807, 0x4907, 0x47b8, 0x4907, 0x4632, 0x4623, 0x47b8, 0xb001, 0xbdf0,
    ];
    let literals = [
        0x31a225a1u32, // objc_msgSend
        0x30ca0200, // delegate
        0x30c9ec29, // respondsToSelector:
        0x3a291abc, // NSNotificationCenter
        0x30c9d6ad, // defaultCenter
        0x30c9f3ee, // postNotificationName:object:
    ];
    instructions.into_iter().flat_map(u16::to_le_bytes)
        .chain(literals.into_iter().flat_map(u32::to_le_bytes))
}
