use super::{be32, be64, field, invalid};
use flate2::read::ZlibDecoder;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Cursor, Read};
use std::os::unix::fs::FileExt;

const SECTOR: u64 = 512;
const MAX_CHUNK: u64 = 64 * 1024 * 1024;

struct Block {
    start: u64,
    length: u64,
    kind: u32,
    offset: u64,
    compressed: u64,
}

pub(super) struct Image {
    file: File,
    blocks: Vec<Block>,
    length: u64,
    cache: VecDeque<(usize, Vec<u8>)>,
    cache_bytes: usize,
}

impl Image {
    pub(super) fn read(file: File) -> io::Result<Self> {
        let size = file.metadata()?.len();
        let mut trailer = [0; 512];
        file.read_exact_at(
            &mut trailer,
            size.checked_sub(512)
                .ok_or_else(|| invalid("truncated disk image"))?,
        )?;
        if &trailer[..4] != b"koly" {
            return Err(invalid("expected a UDIF disk image"));
        }
        let data_start = be64(&trailer, 24)?;
        let plist_start = be64(&trailer, 216)?;
        let plist_length = be64(&trailer, 224)?;
        if !(1..=16 * 1024 * 1024).contains(&plist_length) {
            return Err(invalid("invalid UDIF property list length"));
        }
        let mut data = vec![0; plist_length as usize];
        file.read_exact_at(&mut data, plist_start)?;
        let plist = plist::Value::from_reader(Cursor::new(data)).map_err(io::Error::other)?;
        let tables = plist
            .as_dictionary()
            .and_then(|dict| dict.get("resource-fork"))
            .and_then(plist::Value::as_dictionary)
            .and_then(|dict| dict.get("blkx"))
            .and_then(plist::Value::as_array)
            .ok_or_else(|| invalid("missing UDIF block tables"))?;
        let table = tables
            .iter()
            .filter_map(plist::Value::as_dictionary)
            .find_map(|entry| {
                let name = entry.get("Name")?.as_string()?;
                name.contains("Apple_HFS")
                    .then(|| entry.get("Data")?.as_data())
                    .flatten()
            })
            .ok_or_else(|| invalid("missing UDIF HFS partition"))?;
        if field(table, 0, 4)? != b"mish" {
            return Err(invalid("invalid UDIF block table"));
        }

        let length = sectors(be64(table, 16)?)?;
        let data_start = add(data_start, be64(table, 24)?)?;
        let count = be32(table, 200)? as usize;
        let mut blocks = Vec::new();
        for run in table
            .get(204..)
            .ok_or_else(|| invalid("truncated UDIF table"))?
            .chunks_exact(40)
            .take(count)
        {
            let kind = be32(run, 0)?;
            if kind == u32::MAX {
                break;
            }
            let start = sectors(be64(run, 8)?)?;
            let expanded = sectors(be64(run, 16)?)?;
            if expanded == 0 {
                continue;
            }
            let offset = add(data_start, be64(run, 24)?)?;
            let compressed = be64(run, 32)?;
            if add(start, expanded)? > length
                || add(offset, compressed)? > size
                || (kind == 1 && expanded != compressed)
                || (kind == 0x80000005 && expanded.max(compressed) > MAX_CHUNK)
                || !matches!(kind, 0 | 1 | 2 | 0x80000005)
            {
                return Err(invalid(format!(
                    "invalid UDIF block type or range {kind:#x}"
                )));
            }
            blocks.push(Block {
                start,
                length: expanded,
                kind,
                offset,
                compressed,
            });
        }
        if count > (table.len() - 204) / 40 {
            return Err(invalid("truncated UDIF block table"));
        }
        blocks.sort_by_key(|block| block.start);
        let mut end = 0;
        for block in &blocks {
            if block.start != end {
                return Err(invalid("discontinuous UDIF block table"));
            }
            end += block.length;
        }
        if end != length {
            return Err(invalid("incomplete UDIF partition"));
        }
        Ok(Self {
            file,
            blocks,
            length,
            cache: VecDeque::new(),
            cache_bytes: 0,
        })
    }

    pub(super) fn read_exact_at(
        &mut self,
        mut position: u64,
        mut output: &mut [u8],
    ) -> io::Result<()> {
        if add(position, output.len() as u64)? > self.length {
            return Err(invalid("read exceeds the HFS partition"));
        }
        while !output.is_empty() {
            let index = self.blocks.partition_point(|block| block.start <= position) - 1;
            let block = &self.blocks[index];
            let offset = position - block.start;
            let count = (block.length - offset).min(output.len() as u64) as usize;
            match block.kind {
                0 | 2 => output[..count].fill(0),
                1 => self
                    .file
                    .read_exact_at(&mut output[..count], block.offset + offset)?,
                _ => {
                    let bytes = self.decompressed(index)?;
                    output[..count]
                        .copy_from_slice(&bytes[offset as usize..offset as usize + count]);
                }
            }
            position += count as u64;
            output = &mut output[count..];
        }
        Ok(())
    }

    fn decompressed(&mut self, index: usize) -> io::Result<&[u8]> {
        let block = if let Some(position) = self.cache.iter().position(|(key, _)| *key == index) {
            self.cache.remove(position).unwrap()
        } else {
            let block = &self.blocks[index];
            let mut data = vec![0; block.compressed as usize];
            self.file.read_exact_at(&mut data, block.offset)?;
            let mut bytes = vec![0; block.length as usize];
            let mut reader = ZlibDecoder::new(data.as_slice());
            reader.read_exact(&mut bytes)?;
            if reader.read(&mut [0])? != 0 {
                return Err(invalid("a UDIF block exceeds its expanded size"));
            }
            while self.cache_bytes + bytes.len() > MAX_CHUNK as usize {
                let (_, old) = self.cache.pop_front().unwrap();
                self.cache_bytes -= old.len();
            }
            self.cache_bytes += bytes.len();
            (index, bytes)
        };
        self.cache.push_back(block);
        Ok(&self.cache.back().unwrap().1)
    }
}

fn sectors(count: u64) -> io::Result<u64> {
    count
        .checked_mul(SECTOR)
        .ok_or_else(|| invalid("invalid UDIF sector count"))
}

fn add(left: u64, right: u64) -> io::Result<u64> {
    left.checked_add(right)
        .ok_or_else(|| invalid("invalid disk image offset"))
}
