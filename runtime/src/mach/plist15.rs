use plist::{Dictionary, Value};
use std::io;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAGIC: &[u8] = b"bplist15";
const MAX_SIZE: usize = 1024 * 1024;
const MAX_DEPTH: usize = 64;
fn epoch() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(978_307_200)
}

pub(super) fn decode(data: &[u8]) -> io::Result<Value> {
    if data.len() > MAX_SIZE || !data.starts_with(MAGIC) {
        return Err(invalid());
    }
    let mut reader = Reader(&data[MAGIC.len()..]);
    let marker = reader.byte()?;
    let size = usize::try_from(reader.integer(marker, 3)?).map_err(|_| invalid())?;
    let consumed = data.len() - reader.0.len();
    let remaining = size.checked_sub(consumed).ok_or_else(invalid)?;
    reader.0 = reader.0.get(..remaining).ok_or_else(invalid)?;
    if reader.byte()? != 0x12 {
        return Err(invalid());
    }
    reader.take(4)?; // Historic checksum field, typically zero in the XPC client.
    let value = reader.value(0)?;
    if !reader.0.is_empty() {
        return Err(invalid());
    }
    Ok(value)
}

pub(super) fn encode(value: &Value) -> io::Result<Vec<u8>> {
    let mut output = MAGIC.to_vec();
    output.extend([0x13, 0, 0, 0, 0, 0, 0, 0, 0, 0x12, 0, 0, 0, 0]);
    write(value, &mut output, 0)?;
    let size = output.len() as u64;
    output[9..17].copy_from_slice(&(size ^ (1 << 63)).to_le_bytes());
    Ok(output)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> io::Result<&'a [u8]> {
        let (first, last) = self.0.split_at_checked(length).ok_or_else(invalid)?;
        self.0 = last;
        Ok(first)
    }

    fn byte(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn integer(&mut self, marker: u8, limit: u8) -> io::Result<i128> {
        if !(0x10..=0x10 + limit).contains(&marker) {
            return Err(invalid());
        }
        let width = 1usize << (marker & 15);
        let mut bytes = [0; 16];
        bytes[..width].copy_from_slice(self.take(width)?);
        let bits = u128::from_le_bytes(bytes);
        if width == 16 {
            Ok((bits ^ (1 << 127)) as i128)
        } else {
            Ok(bits as i128 - (1 << (width * 8 - 1)))
        }
    }

    fn value(&mut self, depth: usize) -> io::Result<Value> {
        if depth > MAX_DEPTH {
            return Err(invalid());
        }
        let marker = self.byte()?;
        let kind = marker & 0xf0;
        match marker {
            0x08 | 0x09 => return Ok(Value::Boolean(marker == 0x09)),
            0x10..=0x14 => {
                let integer = self.integer(marker, 4)?;
                return if let Ok(value) = i64::try_from(integer) {
                    Ok(Value::Integer(value.into()))
                } else if let Ok(value) = u64::try_from(integer) {
                    Ok(Value::Integer(value.into()))
                } else {
                    Err(invalid())
                };
            }
            0x22 => {
                return Ok(Value::Real(
                    f32::from_be_bytes(self.take(4)?.try_into().unwrap()).into(),
                ))
            }
            0x23 => {
                return Ok(Value::Real(f64::from_be_bytes(
                    self.take(8)?.try_into().unwrap(),
                )))
            }
            0x33 => {
                let value = f64::from_be_bytes(self.take(8)?.try_into().unwrap());
                let duration = Duration::try_from_secs_f64(value.abs()).map_err(|_| invalid())?;
                let time = if value < 0.0 {
                    epoch().checked_sub(duration)
                } else {
                    epoch().checked_add(duration)
                };
                return Ok(Value::Date(time.ok_or_else(invalid)?.into()));
            }
            _ => (),
        }

        let count = if marker & 15 == 15 {
            let marker = self.byte()?;
            usize::try_from(self.integer(marker, 3)?).map_err(|_| invalid())?
        } else {
            usize::from(marker & 15)
        };
        if count > self.0.len() / if matches!(kind, 0x60 | 0xd0) { 2 } else { 1 } {
            return Err(invalid());
        }
        match kind {
            0x40 => Ok(Value::Data(self.take(count)?.to_vec())),
            0x50 | 0x70 => {
                let bytes = self.take(count)?;
                if kind == 0x50 && !bytes.is_ascii() {
                    return Err(invalid());
                }
                Ok(Value::String(
                    String::from_utf8(bytes.to_vec()).map_err(|_| invalid())?,
                ))
            }
            0x60 => {
                let words: Vec<_> = self
                    .take(count * 2)?
                    .chunks_exact(2)
                    .map(|bytes| u16::from_be_bytes(bytes.try_into().unwrap()))
                    .collect();
                Ok(Value::String(
                    String::from_utf16(&words).map_err(|_| invalid())?,
                ))
            }
            0xa0 => {
                let values = (0..count)
                    .map(|_| self.value(depth + 1))
                    .collect::<io::Result<_>>()?;
                Ok(Value::Array(values))
            }
            0xd0 => {
                let mut keys = Vec::with_capacity(count);
                for _ in 0..count {
                    match self.value(depth + 1)? {
                        Value::String(key) => keys.push(key),
                        _ => return Err(invalid()),
                    }
                }
                let mut dict = Dictionary::new();
                for key in keys {
                    if dict.insert(key, self.value(depth + 1)?).is_some() {
                        return Err(invalid());
                    }
                }
                Ok(Value::Dictionary(dict))
            }
            _ => Err(invalid()),
        }
    }
}

fn write(value: &Value, output: &mut Vec<u8>, depth: usize) -> io::Result<()> {
    if depth > MAX_DEPTH || output.len() >= MAX_SIZE {
        return Err(invalid());
    }
    match value {
        Value::Boolean(value) => output.push(if *value { 0x09 } else { 0x08 }),
        Value::Integer(value) => {
            let value = value
                .as_signed()
                .map(i128::from)
                .or_else(|| value.as_unsigned().map(i128::from))
                .ok_or_else(invalid)?;
            integer(output, value);
        }
        Value::Real(value) => {
            output.push(0x23);
            output.extend(value.to_be_bytes());
        }
        Value::Date(date) => {
            let time = SystemTime::from(*date);
            let seconds = match time.duration_since(epoch()) {
                Ok(duration) => duration.as_secs_f64(),
                Err(error) => -error.duration().as_secs_f64(),
            };
            output.push(0x33);
            output.extend(seconds.to_be_bytes());
        }
        Value::Data(bytes) => write_bytes(output, 0x40, bytes)?,
        Value::String(text) => write_bytes(output, 0x70, text.as_bytes())?,
        Value::Array(items) => {
            count(output, 0xa0, items.len());
            for item in items {
                write(item, output, depth + 1)?;
            }
        }
        Value::Dictionary(items) => {
            count(output, 0xd0, items.len());
            for key in items.keys() {
                write_bytes(output, 0x70, key.as_bytes())?;
            }
            for item in items.values() {
                write(item, output, depth + 1)?;
            }
        }
        _ => return Err(invalid()),
    }
    if output.len() > MAX_SIZE {
        return Err(invalid());
    }
    Ok(())
}

fn integer(output: &mut Vec<u8>, value: i128) {
    for (exponent, width) in [1usize, 2, 4, 8, 16].into_iter().enumerate() {
        let bias = 1u128 << (width * 8 - 1);
        if width == 16 || (-(bias as i128)..bias as i128).contains(&value) {
            output.push(0x10 | exponent as u8);
            let bytes = ((value as u128) ^ bias).to_le_bytes();
            output.extend(&bytes[..width]);
            return;
        }
    }
}

fn count(output: &mut Vec<u8>, kind: u8, length: usize) {
    output.push(kind | length.min(15) as u8);
    if length >= 15 {
        integer(output, length as i128);
    }
}

fn write_bytes(output: &mut Vec<u8>, marker: u8, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > MAX_SIZE.saturating_sub(output.len()) {
        return Err(invalid());
    }
    count(output, marker, bytes.len());
    output.extend(bytes);
    Ok(())
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid iOS 6 inline property list",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installation_properties_round_trip() {
        let value = Value::Dictionary(
            [
                ("Command".to_owned(), Value::String("Lookup".into())),
                (
                    "Values".to_owned(),
                    Value::Array(vec![
                        Value::Integer(u64::MAX.into()),
                        Value::Integer((-129i64).into()),
                        Value::Real(-3.5),
                        Value::Data(vec![0x42; 256]),
                        Value::String("原版 iOS".into()),
                        Value::Date(epoch().into()),
                    ]),
                ),
            ]
            .into_iter()
            .collect(),
        );
        let mut encoded = encode(&value).unwrap();
        assert_eq!(decode(&encoded).unwrap(), value);
        encoded.truncate(encoded.len() - 1);
        assert!(decode(&encoded).is_err());
    }
}
