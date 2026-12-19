use super::{symbol, words, Context, Host, Operation as Hook};
use pqcpu::mem::Memory;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_char;
use std::io;
use std::rc::Rc;

const MAX_SHADER_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Operation {
    CreateProgram,
    CreateShader,
    Source,
    Compile,
    Attach,
    Link,
    Use,
    DeleteProgram,
    DeleteShader,
    GetShader,
    GetProgram,
    ShaderLog,
    ProgramLog,
    AttributeBinding,
    AttributeLocation,
    ActiveAttribute,
    ActiveUniform,
    UniformLocation,
    UniformFloat,
    UniformFloat2,
    UniformFloat3,
    UniformFloat4,
    UniformInteger,
    UniformInteger2,
    Validate,
    UniformIntegerVector(usize),
    UniformVector(usize),
    UniformMatrix(usize),
    Detach,
    VertexAttribute,
    ShaderPrecisionFormat,
    ReleaseShaderCompiler,
}

pub(super) const HOOKS: &[(u32, Hook)] = &[
    (0x36a61974, Hook::Shader(Operation::CreateShader)),
    (0x36a61998, Hook::Shader(Operation::Source)),
    (0x36a619c4, Hook::Shader(Operation::Compile)),
    (0x36a619e0, Hook::Shader(Operation::CreateProgram)),
    (0x36a61a00, Hook::Shader(Operation::Attach)),
    (0x36a61a1c, Hook::Shader(Operation::Link)),
    (0x36a61a38, Hook::Shader(Operation::Use)),
    (0x36a61a54, Hook::Shader(Operation::DeleteProgram)),
    (0x36a6193c, Hook::Shader(Operation::DeleteShader)),
    (0x36a61dd8, Hook::Shader(Operation::GetShader)),
    (0x36a61df8, Hook::Shader(Operation::GetProgram)),
    (0x36a61e44, Hook::Shader(Operation::ShaderLog)),
    (0x36a61e70, Hook::Shader(Operation::ProgramLog)),
    (0x36a61f64, Hook::Shader(Operation::AttributeBinding)),
    (0x36a61f84, Hook::Shader(Operation::ActiveAttribute)),
    (0x36a61fc0, Hook::Shader(Operation::AttributeLocation)),
    (0x36a61ebc, Hook::Shader(Operation::ActiveUniform)),
    (0x36a61e9c, Hook::Shader(Operation::UniformLocation)),
    (0x36a61a8c, Hook::Shader(Operation::UniformFloat)),
    (0x36a61ab0, Hook::Shader(Operation::UniformFloat2)),
    (0x36a61b90, Hook::Shader(Operation::UniformInteger2)),
    (0x36a61a70, Hook::Shader(Operation::Validate)),
    (0x36a61adc, Hook::Shader(Operation::UniformFloat3)),
    (0x36a61b24, Hook::Shader(Operation::UniformFloat4)),
    (0x36a61b74, Hook::Shader(Operation::UniformInteger)),
    (0x36a61c8c, Hook::Shader(Operation::UniformIntegerVector(1))),
    (0x36a61cac, Hook::Shader(Operation::UniformIntegerVector(2))),
    (0x36a61ccc, Hook::Shader(Operation::UniformIntegerVector(3))),
    (0x36a61cec, Hook::Shader(Operation::UniformIntegerVector(4))),
    (0x36a61c0c, Hook::Shader(Operation::UniformVector(1))),
    (0x36a61c2c, Hook::Shader(Operation::UniformVector(2))),
    (0x36a61c4c, Hook::Shader(Operation::UniformVector(3))),
    (0x36a61c6c, Hook::Shader(Operation::UniformVector(4))),
    (0x36a61d0c, Hook::Shader(Operation::UniformMatrix(2))),
    (0x36a61d38, Hook::Shader(Operation::UniformMatrix(3))),
    (0x36a61d64, Hook::Shader(Operation::UniformMatrix(4))),
    (0x36a61958, Hook::Shader(Operation::Detach)),
    (0x36a61804, Hook::Shader(Operation::VertexAttribute)),
    (0x36a622e8, Hook::Shader(Operation::ShaderPrecisionFormat)),
    (0x36a622a0, Hook::Shader(Operation::ReleaseShaderCompiler)),
];

pub(super) fn call(
    context: &mut Context,
    host: &Host,
    operation: Operation,
    [a, b, c, d]: [u32; 4],
    stack: u32,
    memory: &mut Memory,
) -> io::Result<u32> {
    use Operation::*;
    match operation {
        CreateProgram => return Ok(gl!(host, c"glCreateProgram", () -> u32)),
        CreateShader => return Ok(gl!(host, c"glCreateShader", (u32) -> u32, a)),
        Compile => {
            gl!(host, c"glCompileShader", (u32), a);
            // A game that ends when a shader fails rarely prints why; the host's reason goes
            // to the runtime's log, with the source when PQ_TRACE_GL is set.
            let get: unsafe extern "C" fn(u32, u32, *mut i32) = symbol(host, c"glGetShaderiv")?;
            let mut compiled = 1;
            unsafe { get(a, 0x8b81, &mut compiled) };
            if compiled == 0 {
                let text = |function: &std::ffi::CStr| -> io::Result<String> {
                    let read: unsafe extern "C" fn(u32, i32, *mut i32, *mut c_char) =
                        symbol(host, function)?;
                    let mut bytes = vec![0u8; 4096];
                    let mut length = 0;
                    unsafe { read(a, bytes.len() as i32, &mut length, bytes.as_mut_ptr().cast()) };
                    bytes.truncate(length.clamp(0, 4096) as usize);
                    Ok(String::from_utf8_lossy(&bytes).into_owned())
                };
                eprintln!("[gl] shader {a} did not compile: {}", text(c"glGetShaderInfoLog")?.trim_end());
                if super::trace_calls() {
                    eprintln!("[gl] shader {a} source:\n{}", text(c"glGetShaderSource")?);
                }
            }
        }
        Attach => gl!(host, c"glAttachShader", (u32, u32), a, b),
        Link => {
            context.programs.invalidate(a);
            gl!(host, c"glLinkProgram", (u32), a);
        }
        Use => {
            let bind = symbol(host, c"glUseProgram")?;
            let get = symbol(host, c"glGetIntegerv")?;
            context.programs.bind(a, bind, get);
        }
        DeleteProgram => {
            context.programs.invalidate(a);
            gl!(host, c"glDeleteProgram", (u32), a);
        }
        DeleteShader => gl!(host, c"glDeleteShader", (u32), a),
        Source => {
            let Some(source) = shader_source(memory, b, c, d) else {
                return Ok(context.reject());
            };
            let source = if cfg!(target_os = "macos") {
                desktop_source(&source)
            } else {
                source
            };
            let length = source.len() as i32;
            let pointer = source.as_ptr().cast::<c_char>();
            gl!(
                host,
                c"glShaderSource",
                (u32, i32, *const *const c_char, *const i32),
                a,
                1,
                &pointer,
                &length
            );
        }
        GetShader | GetProgram => {
            let function = if matches!(operation, GetShader) {
                c"glGetShaderiv"
            } else {
                c"glGetProgramiv"
            };
            let get: unsafe extern "C" fn(u32, u32, *mut i32) = symbol(host, function)?;
            let mut value = 0;
            unsafe { get(a, b, &mut value) };
            if memory.write32(c, value as u32).is_err() {
                return Ok(context.reject());
            }
        }
        ShaderLog | ProgramLog => {
            if b as usize > MAX_SHADER_BYTES {
                return Ok(context.reject());
            }
            let function = if matches!(operation, ShaderLog) {
                c"glGetShaderInfoLog"
            } else {
                c"glGetProgramInfoLog"
            };
            let get: unsafe extern "C" fn(u32, i32, *mut i32, *mut c_char) =
                symbol(host, function)?;
            let mut bytes = vec![0u8; b as usize];
            let mut length = 0;
            unsafe { get(a, b as i32, &mut length, bytes.as_mut_ptr().cast()) };
            let written = (length.max(0) as usize + 1).min(bytes.len());
            if (written != 0 && !memory.write_raw(d, &bytes[..written]))
                || (c != 0 && memory.write32(c, length as u32).is_err())
            {
                return Ok(context.reject());
            }
        }
        ActiveAttribute | ActiveUniform => {
            let Some([size_address, type_address, name_address]) = words(memory, stack) else {
                return Ok(context.reject());
            };
            if c as usize > MAX_SHADER_BYTES || (c != 0 && name_address == 0) {
                return Ok(context.reject());
            }
            let mut name = vec![0; c as usize];
            let (mut length, mut size, mut kind) = (-1, 0, 0);
            let function = if matches!(operation, ActiveAttribute) {
                c"glGetActiveAttrib"
            } else {
                c"glGetActiveUniform"
            };
            let get: unsafe extern "C" fn(u32, u32, i32, *mut i32, *mut i32, *mut u32, *mut c_char) =
                symbol(host, function)?;
            unsafe {
                get(a, b, c as i32, &mut length, &mut size, &mut kind, name.as_mut_ptr().cast());
            }
            if length >= 0 {
                let written = (length as usize + 1).min(name.len());
                if (written != 0 && !memory.write_raw(name_address, &name[..written]))
                    || [(d, length as u32), (size_address, size as u32), (type_address, kind)]
                        .into_iter()
                        .any(|(address, value)| address != 0 && memory.write32(address, value).is_err())
                {
                    return Ok(context.reject());
                }
            }
        }
        AttributeBinding | AttributeLocation | UniformLocation => {
            let address = if matches!(operation, AttributeBinding) {
                c
            } else {
                b
            };
            let mut name = Vec::new();
            if !append_string(memory, address, 1024, &mut name) {
                context.reject();
                return Ok(if matches!(operation, AttributeBinding) {
                    0
                } else {
                    u32::MAX
                });
            }
            name.push(0);
            let name = name.as_ptr().cast::<c_char>();
            match operation {
                AttributeBinding => gl!(
                    host,
                    c"glBindAttribLocation",
                    (u32, u32, *const c_char),
                    a,
                    b,
                    name
                ),
                AttributeLocation => {
                    return Ok(
                        gl!(host, c"glGetAttribLocation", (u32, *const c_char) -> i32, a, name)
                            as u32,
                    )
                }
                _ => {
                    return Ok(
                        gl!(host, c"glGetUniformLocation", (u32, *const c_char) -> i32, a, name)
                            as u32,
                    )
                }
            }
        }
        UniformFloat => gl!(
            host,
            c"glUniform1f",
            (i32, f32),
            a as i32,
            f32::from_bits(b)
        ),
        UniformFloat3 => gl!(host, c"glUniform3f", (i32, f32, f32, f32),
            a as i32, f32::from_bits(b), f32::from_bits(c), f32::from_bits(d)),
        UniformFloat4 => {
            let Some([fourth]) = words(memory, stack) else {
                return Ok(context.reject());
            };
            gl!(host, c"glUniform4f", (i32, f32, f32, f32, f32),
                a as i32, f32::from_bits(b), f32::from_bits(c), f32::from_bits(d),
                f32::from_bits(fourth));
        }
        UniformInteger => gl!(host, c"glUniform1i", (i32, i32), a as i32, b as i32),
        UniformInteger2 => gl!(host, c"glUniform2i", (i32, i32, i32), a as i32, b as i32, c as i32),
        UniformFloat2 => gl!(host, c"glUniform2f", (i32, f32, f32), a as i32, f32::from_bits(b), f32::from_bits(c)),
        Validate => gl!(host, c"glValidateProgram", (u32), a),
        Detach => gl!(host, c"glDetachShader", (u32, u32), a, b),
        ReleaseShaderCompiler => {
            if context.host_index != 1 {
                return Ok(context.reject());
            }
            if !cfg!(target_os = "macos") {
                gl!(host, c"glReleaseShaderCompiler", ());
            }
        }
        ShaderPrecisionFormat => {
            if context.host_index != 1
                || !matches!(a, 0x8b30 | 0x8b31)
                || !matches!(b, 0x8df0..=0x8df5)
            {
                return Ok(context.reject());
            }
            let (mut range, mut precision) = ([0i32; 2], 0i32);
            if cfg!(target_os = "macos") {
                if matches!(b, 0x8df0..=0x8df2) {
                    range = [127, 127];
                    precision = 23;
                } else {
                    range = [31, 30];
                    precision = 0;
                }
            } else {
                let get: unsafe extern "C" fn(u32, u32, *mut i32, *mut i32) =
                    symbol(host, c"glGetShaderPrecisionFormat")?;
                unsafe { get(a, b, range.as_mut_ptr(), &mut precision) };
            }
            if (c != 0
                && (memory.write32(c, range[0] as u32).is_err()
                    || c.checked_add(4)
                        .is_none_or(|second| memory.write32(second, range[1] as u32).is_err())))
                || (d != 0 && memory.write32(d, precision as u32).is_err())
            {
                return Ok(context.reject());
            }
        }
        VertexAttribute => {
            let Some([w]) = words(memory, stack) else {
                return Ok(context.reject());
            };
            gl!(host, c"glVertexAttrib4f", (u32, f32, f32, f32, f32),
                a, f32::from_bits(b), f32::from_bits(c), f32::from_bits(d), f32::from_bits(w));
        }
        UniformIntegerVector(components) => {
            if b > 4096 {
                return Ok(context.reject());
            }
            let mut bytes = vec![0; b as usize * components * 4];
            if !bytes.is_empty() && !memory.read_raw(c, &mut bytes) {
                return Ok(context.reject());
            }
            let values: Vec<_> = bytes.as_chunks::<4>().0.iter()
                .map(|value| i32::from_le_bytes(*value)).collect();
            let function = match components {
                1 => c"glUniform1iv",
                2 => c"glUniform2iv",
                3 => c"glUniform3iv",
                _ => c"glUniform4iv",
            };
            let upload: unsafe extern "C" fn(i32, i32, *const i32) = symbol(host, function)?;
            unsafe { upload(a as i32, b as i32, values.as_ptr()) };
        }
        UniformVector(_) | UniformMatrix(_) => {
            // OpenGL ES 2.0 requires an untransposed matrix.
            let (components, address) = match operation {
                UniformVector(components) => (components, c),
                UniformMatrix(size) if c == 0 => (size * size, d),
                _ => return Ok(context.reject()),
            };
            if b > 4096 {
                return Ok(context.reject());
            }
            let mut values = vec![0u8; b as usize * components * 4];
            if !values.is_empty() && !memory.read_raw(address, &mut values) {
                return Ok(context.reject());
            }
            let values: Vec<_> = values
                .as_chunks::<4>()
                .0
                .iter()
                .map(|value| f32::from_le_bytes(*value))
                .collect();
            if let UniformMatrix(size) = operation {
                let function = match size {
                    2 => c"glUniformMatrix2fv",
                    3 => c"glUniformMatrix3fv",
                    _ => c"glUniformMatrix4fv",
                };
                let upload: unsafe extern "C" fn(i32, i32, u8, *const f32) = symbol(host, function)?;
                unsafe { upload(a as i32, b as i32, 0, values.as_ptr()) };
            } else {
                let function = match components {
                    1 => c"glUniform1fv",
                    2 => c"glUniform2fv",
                    3 => c"glUniform3fv",
                    _ => c"glUniform4fv",
                };
                let upload: unsafe extern "C" fn(i32, i32, *const f32) = symbol(host, function)?;
                unsafe { upload(a as i32, b as i32, values.as_ptr()) };
            }
        }
    }
    Ok(0)
}

// Bindings belong to a context. Linked program objects belong to its sharegroup.
#[derive(Default)]
pub(super) struct Programs {
    current: u32,
    masks: Rc<RefCell<HashMap<u32, u16>>>,
}

impl Programs {
    pub(super) fn shared(&self) -> Self {
        Self { current: 0, masks: Rc::clone(&self.masks) }
    }

    fn bind(&mut self, program: u32, bind: unsafe extern "C" fn(u32), get: unsafe extern "C" fn(u32, *mut i32)) {
        // A rejected bind leaves the old program active. Preserve the guest's GL error.
        let mut current = 0;
        unsafe {
            bind(program);
            get(0x8b8d, &mut current); // GL_CURRENT_PROGRAM
        }
        self.current = current as u32;
    }

    fn invalidate(&self, program: u32) {
        self.masks.borrow_mut().remove(&program);
    }

    pub(super) fn attributes(&self, query: impl FnOnce(u32) -> io::Result<u16>) -> io::Result<u16> {
        if self.current == 0 {
            return Ok(0);
        }
        if let Some(&mask) = self.masks.borrow().get(&self.current) {
            return Ok(mask);
        }
        let mask = query(self.current)?;
        self.masks.borrow_mut().insert(self.current, mask);
        Ok(mask)
    }
}

#[cfg(test)]
mod program_tests {
    use super::Programs;

    #[test]
    fn rejected_bind_keeps_host_program() {
        unsafe extern "C" fn reject(_: u32) {}
        unsafe extern "C" fn get(token: u32, out: *mut i32) {
            if token == 0x8b8d {
                unsafe { *out = 7 };
            }
        }
        let mut programs = Programs::default();
        programs.bind(99, reject, get);
        assert_eq!(programs.attributes(|id| Ok(id as u16)).unwrap(), 7);
    }

    #[test]
    fn relink_invalidates_shared_masks_but_bindings_are_local() {
        let first = Programs { current: 7, ..Programs::default() };
        assert_eq!(first.attributes(|_| Ok(3)).unwrap(), 3);
        let mut second = first.shared();
        assert_eq!(second.attributes(|_| unreachable!()).unwrap(), 0);
        second.current = 7;
        assert_eq!(second.attributes(|_| unreachable!()).unwrap(), 3);
        second.invalidate(7);
        assert_eq!(first.attributes(|_| Ok(12)).unwrap(), 12);
        assert_eq!(second.attributes(|_| unreachable!()).unwrap(), 12);
    }
}

pub(super) fn query_active_attributes(host: &Host, program: u32) -> io::Result<u16> {
    let get_program: unsafe extern "C" fn(u32, u32, *mut i32) = symbol(host, c"glGetProgramiv")?;
    let mut linked = 0;
    unsafe { get_program(program, 0x8b82, &mut linked) };
    if linked == 0 {
        return Ok(0);
    }
    let mut count = 0;
    let mut max_len = 0;
    unsafe {
        get_program(program, 0x8b89, &mut count);
        get_program(program, 0x8b8a, &mut max_len);
    }
    if count <= 0 {
        return Ok(0);
    }
    let get_active: unsafe extern "C" fn(u32, u32, i32, *mut i32, *mut i32, *mut u32, *mut c_char) =
        symbol(host, c"glGetActiveAttrib")?;
    let get_location: unsafe extern "C" fn(u32, *const c_char) -> i32 =
        symbol(host, c"glGetAttribLocation")?;
    let buf_len = (max_len.max(1) as usize).min(1024);
    let mut name = vec![0u8; buf_len];
    let mut mask = 0u16;
    for index in 0..count as u32 {
        let (mut length, mut size, mut kind) = (0, 0, 0);
        unsafe {
            get_active(
                program,
                index,
                buf_len as i32,
                &mut length,
                &mut size,
                &mut kind,
                name.as_mut_ptr().cast(),
            );
        }
        if length <= 0 {
            continue;
        }
        let end = (length as usize).min(buf_len - 1);
        name[end] = 0;
        let location = unsafe { get_location(program, name.as_ptr().cast()) };
        if location < 0 {
            continue;
        }
        let slots = match kind {
            0x8b5a => 2, // GL_FLOAT_MAT2
            0x8b5b => 3, // GL_FLOAT_MAT3
            0x8b5c => 4, // GL_FLOAT_MAT4
            _ => 1,
        } * size.max(1) as u32;
        for slot in location as u32..(location as u32).saturating_add(slots) {
            if slot < 16 {
                mask |= 1 << slot;
            }
        }
    }
    Ok(mask)
}

fn shader_source(memory: &Memory, count: u32, addresses: u32, lengths: u32) -> Option<Vec<u8>> {
    if !(1..=128).contains(&count) {
        return None;
    }
    let mut source = Vec::new();
    for index in 0..count {
        let [address] = words(memory, addresses.checked_add(index * 4)?)?;
        let length = if lengths == 0 {
            -1
        } else {
            let [length] = words(memory, lengths.checked_add(index * 4)?)?;
            length as i32
        };
        if length < 0 {
            if !append_string(memory, address, MAX_SHADER_BYTES, &mut source) {
                return None;
            }
        } else {
            let start = source.len();
            let end = start + length as usize;
            if end > MAX_SHADER_BYTES {
                return None;
            }
            source.resize(end, 0);
            if !memory.read_raw(address, &mut source[start..]) {
                return None;
            }
        }
    }
    Some(source)
}

fn append_string(memory: &Memory, address: u32, limit: usize, output: &mut Vec<u8>) -> bool {
    if address == 0 {
        return false;
    }
    for index in 0..limit.saturating_sub(output.len()) {
        let mut byte = [0u8];
        let Some(address) = address.checked_add(index as u32) else {
            return false;
        };
        if !memory.read_raw(address, &mut byte) {
            return false;
        }
        if byte[0] == 0 {
            return true;
        }
        output.push(byte[0]);
    }
    false
}

fn desktop_source(source: &[u8]) -> Vec<u8> {
    let mut output = b"#version 120\n#define highp\n#define mediump\n#define lowp\n".to_vec();
    for line in source.split_inclusive(|&byte| byte == b'\n') {
        let trimmed = line.trim_ascii_start();
        if trimmed.starts_with(b"#version") {
            continue;
        }
        // Desktop GLSL knows no OpenGL ES extension and refuses "#extension" after a
        // declaration, where cocos2d's own header puts it. The shader then takes its path
        // for a device without the extension. The line stays, empty, to keep line numbers.
        if trimmed.starts_with(b"#extension") {
            output.push(b'\n');
            continue;
        }
        if trimmed.starts_with(b"precision ") {
            if let Some(end) = line.iter().position(|&byte| byte == b';') {
                output.extend_from_slice(&line[end + 1..]);
                continue;
            }
        }
        output.extend_from_slice(line);
    }
    output
}
