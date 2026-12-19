//! Back separate guest depth and stencil attachments with a packed iOS renderbuffer.

use super::{
    framebuffer_status, framebuffer_symbol, symbol, Host, FRAMEBUFFER, FRAMEBUFFER_COMPLETE,
    RENDERBUFFER,
};
use std::{collections::HashMap, io};

pub(super) const UNSUPPORTED: u32 = 0x8cdd;
const FRAMEBUFFER_BINDING: u32 = 0x8ca6;
const RENDERBUFFER_BINDING: u32 = 0x8ca7;
const DEPTH_ATTACHMENT: u32 = 0x8d00;
const STENCIL_ATTACHMENT: u32 = 0x8d20;
const ATTACHMENT_OBJECT_TYPE: u32 = 0x8cd0;
const ATTACHMENT_OBJECT_NAME: u32 = 0x8cd1;
const RENDERBUFFER_WIDTH: u32 = 0x8d42;
const RENDERBUFFER_HEIGHT: u32 = 0x8d43;
const RENDERBUFFER_FORMAT: u32 = 0x8d44;
const DEPTH_COMPONENT16: i32 = 0x81a5;
const DEPTH_COMPONENT24: i32 = 0x81a6;
const STENCIL_INDEX8: i32 = 0x8d48;
const DEPTH24_STENCIL8: u32 = 0x88f0;

#[derive(Default)]
pub(super) struct Attachments(HashMap<u32, Pair>);

#[derive(Clone, Copy)]
struct Pair {
    depth: u32,
    stencil: u32,
    packed: u32,
}

impl Attachments {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn repair(&mut self, host: &Host) -> io::Result<u32> {
        let framebuffer = binding(host, FRAMEBUFFER_BINDING)?;
        if framebuffer == 0 || self.0.contains_key(&framebuffer) {
            return Ok(UNSUPPORTED);
        }
        let Some(depth) = renderbuffer_attachment(host, DEPTH_ATTACHMENT)? else {
            return Ok(UNSUPPORTED);
        };
        let Some(stencil) = renderbuffer_attachment(host, STENCIL_ATTACHMENT)? else {
            return Ok(UNSUPPORTED);
        };
        if depth == stencil {
            return Ok(UNSUPPORTED);
        }

        let renderbuffer = binding(host, RENDERBUFFER_BINDING)?;
        let bind = renderbuffer_binding(host)?;
        let query: unsafe extern "C" fn(u32, u32, *mut i32) = framebuffer_symbol(
            host,
            c"glGetRenderbufferParameterivEXT",
            c"glGetRenderbufferParameterivOES",
        )?;
        let format = |name| {
            let mut values = [0; 3];
            unsafe {
                bind(RENDERBUFFER, name);
                for (property, output) in
                    [RENDERBUFFER_WIDTH, RENDERBUFFER_HEIGHT, RENDERBUFFER_FORMAT]
                        .into_iter()
                        .zip(&mut values)
                {
                    query(RENDERBUFFER, property, output);
                }
            }
            values
        };
        let [width, height, depth_format] = format(depth);
        let stencil_format = format(stencil);
        unsafe { bind(RENDERBUFFER, renderbuffer) };
        if width <= 0
            || height <= 0
            || !matches!(depth_format, DEPTH_COMPONENT16 | DEPTH_COMPONENT24)
            || stencil_format != [width, height, STENCIL_INDEX8]
        {
            return Ok(UNSUPPORTED);
        }

        let allocate: unsafe extern "C" fn(u32, u32, i32, i32) = framebuffer_symbol(
            host,
            c"glRenderbufferStorageEXT",
            c"glRenderbufferStorageOES",
        )?;
        let generate: unsafe extern "C" fn(i32, *mut u32) =
            framebuffer_symbol(host, c"glGenRenderbuffersEXT", c"glGenRenderbuffersOES")?;
        let attach = attach_renderbuffer(host)?;
        let delete = delete_renderbuffers(host)?;
        let mut packed = 0;
        unsafe { generate(1, &mut packed) };
        if packed == 0 {
            return Ok(UNSUPPORTED);
        }
        unsafe {
            bind(RENDERBUFFER, packed);
            allocate(RENDERBUFFER, DEPTH24_STENCIL8, width, height);
            bind(RENDERBUFFER, renderbuffer);
            attach(FRAMEBUFFER, DEPTH_ATTACHMENT, RENDERBUFFER, packed);
            attach(FRAMEBUFFER, STENCIL_ATTACHMENT, RENDERBUFFER, packed);
        }
        let status = framebuffer_status(host, FRAMEBUFFER);
        let pair = Pair {
            depth,
            stencil,
            packed,
        };
        if matches!(status, Ok(FRAMEBUFFER_COMPLETE)) {
            self.0.insert(framebuffer, pair);
        } else {
            restore(pair, attach, delete);
        }
        status
    }

    pub(super) fn change_attachment(
        &mut self,
        host: &Host,
        target: u32,
        attachment: u32,
    ) -> io::Result<()> {
        if !self.0.is_empty()
            && target == FRAMEBUFFER
            && matches!(attachment, DEPTH_ATTACHMENT | STENCIL_ATTACHMENT)
        {
            let framebuffer = binding(host, FRAMEBUFFER_BINDING)?;
            if let Some(pair) = self.0.get(&framebuffer).copied() {
                restore(
                    pair,
                    attach_renderbuffer(host)?,
                    delete_renderbuffers(host)?,
                );
                self.0.remove(&framebuffer);
            }
        }
        Ok(())
    }

    pub(super) fn change_storage(&mut self, host: &Host) -> io::Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        self.remove_renderbuffers(host, &[binding(host, RENDERBUFFER_BINDING)?])
    }

    pub(super) fn remove_renderbuffers(&mut self, host: &Host, names: &[u32]) -> io::Result<()> {
        self.restore_matching(host, |pair| {
            names.contains(&pair.depth) || names.contains(&pair.stencil)
        })
    }

    pub(super) fn remove_framebuffers(&mut self, host: &Host, names: &[u32]) -> io::Result<()> {
        if !self.0.is_empty() {
            let delete = delete_renderbuffers(host)?;
            for name in names {
                if let Some(pair) = self.0.remove(name) {
                    unsafe { delete(1, &pair.packed) };
                }
            }
        }
        Ok(())
    }

    pub(super) fn clear(&mut self, host: &Host) -> io::Result<()> {
        self.restore_matching(host, |_| true)
    }

    fn restore_matching(&mut self, host: &Host, matches: impl Fn(Pair) -> bool) -> io::Result<()> {
        if !self.0.values().copied().any(&matches) {
            return Ok(());
        }
        let previous = binding(host, FRAMEBUFFER_BINDING)?;
        let bind: unsafe extern "C" fn(u32, u32) =
            framebuffer_symbol(host, c"glBindFramebufferEXT", c"glBindFramebufferOES")?;
        let attach = attach_renderbuffer(host)?;
        let delete = delete_renderbuffers(host)?;
        self.0.retain(|framebuffer, &mut pair| {
            if !matches(pair) {
                return true;
            }
            unsafe { bind(FRAMEBUFFER, *framebuffer) };
            restore(pair, attach, delete);
            false
        });
        unsafe { bind(FRAMEBUFFER, previous) };
        Ok(())
    }
}

type Attach = unsafe extern "C" fn(u32, u32, u32, u32);
type Delete = unsafe extern "C" fn(i32, *const u32);

fn restore(pair: Pair, attach: Attach, delete: Delete) {
    unsafe {
        attach(FRAMEBUFFER, DEPTH_ATTACHMENT, RENDERBUFFER, pair.depth);
        attach(FRAMEBUFFER, STENCIL_ATTACHMENT, RENDERBUFFER, pair.stencil);
        delete(1, &pair.packed);
    }
}

fn binding(host: &Host, property: u32) -> io::Result<u32> {
    let get: unsafe extern "C" fn(u32, *mut i32) = symbol(host, c"glGetIntegerv")?;
    let mut value = 0;
    unsafe { get(property, &mut value) };
    Ok(value as u32)
}

fn renderbuffer_attachment(host: &Host, attachment: u32) -> io::Result<Option<u32>> {
    let query: unsafe extern "C" fn(u32, u32, u32, *mut i32) = framebuffer_symbol(
        host,
        c"glGetFramebufferAttachmentParameterivEXT",
        c"glGetFramebufferAttachmentParameterivOES",
    )?;
    let mut kind = 0;
    unsafe { query(FRAMEBUFFER, attachment, ATTACHMENT_OBJECT_TYPE, &mut kind) };
    if kind != RENDERBUFFER as i32 {
        return Ok(None);
    }
    let mut name = 0;
    unsafe { query(FRAMEBUFFER, attachment, ATTACHMENT_OBJECT_NAME, &mut name) };
    Ok((name != 0).then_some(name as u32))
}

fn renderbuffer_binding(host: &Host) -> io::Result<unsafe extern "C" fn(u32, u32)> {
    framebuffer_symbol(host, c"glBindRenderbufferEXT", c"glBindRenderbufferOES")
}

fn attach_renderbuffer(host: &Host) -> io::Result<Attach> {
    framebuffer_symbol(
        host,
        c"glFramebufferRenderbufferEXT",
        c"glFramebufferRenderbufferOES",
    )
}

fn delete_renderbuffers(host: &Host) -> io::Result<Delete> {
    framebuffer_symbol(
        host,
        c"glDeleteRenderbuffersEXT",
        c"glDeleteRenderbuffersOES",
    )
}
