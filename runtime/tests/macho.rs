use portquarry_runtime::macho::{FileType, Image};

fn write_word(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn image_with_main() -> Vec<u8> {
    let mut bytes = vec![0; 0x200];
    for (slot, value) in [0xfeedface, 12, 9, 2, 3, 108, 0].into_iter().enumerate() {
        write_word(&mut bytes, slot * 4, value);
    }
    let segment = &mut bytes[28..84];
    segment[8..14].copy_from_slice(b"__TEXT");
    for (offset, value) in [
        (0, 1),
        (4, 56),
        (24, 0x1000),
        (28, 0x1000),
        (36, 0x200),
        (44, 5),
    ] {
        write_word(segment, offset, value);
    }
    let dylinker = &mut bytes[84..112];
    for (offset, value) in [(0, 0xe), (4, 28), (8, 12)] {
        write_word(dylinker, offset, value);
    }
    dylinker[12..25].copy_from_slice(b"/usr/lib/dyld");
    write_word(&mut bytes, 112, 0x80000028);
    write_word(&mut bytes, 116, 24);
    write_word(&mut bytes, 120, 0x181);
    bytes
}

#[test]
fn main_offset_retains_the_thumb_bit() {
    let image = Image::parse(image_with_main()).unwrap();
    assert_eq!(image.file_type, FileType::Executable);
    assert_eq!(image.header_address().unwrap(), 0x1000);
    assert_eq!(image.entry, Some(0x1181));
    assert_eq!(image.interpreter.as_deref(), Some("/usr/lib/dyld"));
}

#[test]
fn main_offset_must_point_into_file_backed_code() {
    let mut bytes = image_with_main();
    write_word(&mut bytes, 120, 0x201);
    assert!(Image::parse(bytes).is_err());
}

#[test]
fn universal_binary_prefers_armv7_over_armv6() {
    let armv7 = image_with_main();
    let mut armv6 = armv7.clone();
    write_word(&mut armv6, 8, 6);
    write_word(&mut armv6, 120, 0x180);
    let mut fat: Vec<u8> = [0xcafebabe_u32, 2, 12, 6, 48, 512, 0, 12, 9, 560, 512, 0]
        .into_iter()
        .flat_map(u32::to_be_bytes)
        .collect();
    fat.extend(armv6);
    fat.extend(armv7);
    assert_eq!(Image::parse(fat).unwrap().entry, Some(0x1181));
}
