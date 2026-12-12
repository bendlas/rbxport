//! Just enough protobuf to read Mixxx's analysis blobs.
//!
//! Mixxx keeps a track's beat grid and key as protobuf messages
//! (`src/proto/beats.proto`, `src/proto/keys.proto`), which change only when a
//! message gains a field. Two fixed schemas with three to six fields each do
//! not justify a code generator and a new dependency in the workspace, so this
//! module decodes the wire format directly: a varint for the field number and
//! wire type, then the value. [OBS: `mixxxdj/mixxx` branch `2.5`,
//! `src/proto/*.proto`, and `src/track/beats.cpp` `fromByteArray`.]
//!
//! It reads; it never writes. Unknown fields are skipped by wire type rather
//! than rejected, which is what a reader of any protobuf is expected to do.

/// Why a blob is not the message a caller expected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProtoError {
    #[error("the message ends in the middle of a field")]
    Truncated,
    #[error("field {field} uses wire type {wire}, which this reader does not know")]
    UnknownWireType { field: u32, wire: u8 },
    #[error("a length was longer than the message")]
    LengthOutOfRange,
    #[error("a varint ran past ten bytes")]
    VarintTooLong,
    #[error("a fixed-width value ran past the end of the message")]
    ShortFixed,
}

/// The wire types protobuf defines, which is all a decoder needs to skip a
/// field it does not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireType {
    Varint,
    Fixed64,
    LengthDelimited,
    Fixed32,
}

impl WireType {
    fn of(field: u32, wire: u8) -> Result<Self, ProtoError> {
        match wire {
            0 => Ok(Self::Varint),
            1 => Ok(Self::Fixed64),
            2 => Ok(Self::LengthDelimited),
            5 => Ok(Self::Fixed32),
            other => Err(ProtoError::UnknownWireType { field, wire: other }),
        }
    }
}

/// One field of a message, borrowed from the bytes it was decoded from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value<'a> {
    Varint(u64),
    Fixed64([u8; 8]),
    LengthDelimited(&'a [u8]),
    Fixed32([u8; 4]),
}

/// Walks a message's fields in the order they were encoded.
pub struct Decoder<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Decoder<'a> {
    #[must_use]
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    /// The next field as `(number, value)`, or `None` at the end.
    pub fn next_field(&mut self) -> Result<Option<(u32, Value<'a>)>, ProtoError> {
        let Some(&first) = self.bytes.get(self.at) else {
            return Ok(None);
        };
        // An all-zero byte is not a valid field tag; a blob padded with NULs
        // ends there rather than decoding rubbish.
        if first == 0 {
            return Ok(None);
        }
        let key = self.varint()?;
        let field = u32::try_from(key >> 3).map_err(|_| ProtoError::VarintTooLong)?;
        let wire = WireType::of(field, u8::try_from(key & 0x7).unwrap_or(7))?;
        let value = match wire {
            WireType::Varint => Value::Varint(self.varint()?),
            WireType::Fixed64 => {
                let bytes = self.take(8)?;
                let mut out = [0_u8; 8];
                out.copy_from_slice(bytes);
                Value::Fixed64(out)
            }
            WireType::LengthDelimited => {
                let len = usize::try_from(self.varint()?).map_err(|_| ProtoError::LengthOutOfRange)?;
                Value::LengthDelimited(self.take(len)?)
            }
            WireType::Fixed32 => {
                let bytes = self.take(4)?;
                let mut out = [0_u8; 4];
                out.copy_from_slice(bytes);
                Value::Fixed32(out)
            }
        };
        Ok(Some((field, value)))
    }

    fn varint(&mut self) -> Result<u64, ProtoError> {
        let mut value: u64 = 0;
        for shift in 0..10_u32 {
            let byte = *self.bytes.get(self.at).ok_or(ProtoError::Truncated)?;
            self.at += 1;
            value |= u64::from(byte & 0x7F) << (shift * 7);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(ProtoError::VarintTooLong)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], ProtoError> {
        let end = self.at.checked_add(len).filter(|end| *end <= self.bytes.len()).ok_or(ProtoError::Truncated)?;
        let slice = self.bytes.get(self.at..end).ok_or(ProtoError::Truncated)?;
        self.at = end;
        Ok(slice)
    }
}

/// A `double` carried as `fixed64`, little-endian on the wire.
#[must_use]
pub fn double_of(bytes: [u8; 8]) -> f64 {
    f64::from_le_bytes(bytes)
}

/// Reinterprets a little-endian `fixed32`.
#[must_use]
pub fn u32_of(bytes: [u8; 4]) -> u32 {
    u32::from_le_bytes(bytes)
}

/// A variable-length field read as a string, with the bytes Mixxx writes: it
/// stores UTF-8 in its own byte array and protobuf `string` is UTF-8 by
/// definition.
#[must_use]
pub fn text_of(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `int32`/`enum` carried as a varint: a negative value is sign-extended to
/// ten bytes on the wire, so the low 32 bits are the value.
#[must_use]
pub fn i32_of(value: u64) -> i32 {
    // Shifted rather than cast so the truncation is visible and no lint has
    // to be silenced.
    let low = (value & 0xFFFF_FFFF) as u32;
    i32::try_from(low).unwrap_or_else(|_| {
        let signed = i64::from(low) - 0x1_0000_0000;
        i32::try_from(signed).unwrap_or(i32::MIN)
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_fields_mixxx_writes() {
        // BeatGrid { first_beat { frame_position: 44100 }, bpm { bpm: 128.5 } }
        let mut bytes = vec![0x0A, 0x04, 0x08, 0xC4, 0xD8, 0x02];
        bytes.extend_from_slice(&[0x12, 0x09, 0x09]);
        bytes.extend_from_slice(&128.5_f64.to_le_bytes());
        let mut decoder = Decoder::new(&bytes);
        let (field, value) = decoder.next_field().unwrap().unwrap();
        assert_eq!(field, 1);
        let Value::LengthDelimited(beat) = value else { panic!("first_beat is a message") };
        let mut inner = Decoder::new(beat);
        let (_, Value::Varint(position)) = inner.next_field().unwrap().unwrap() else { panic!("a varint") };
        assert_eq!(position, 44_100);
        let (field, value) = decoder.next_field().unwrap().unwrap();
        assert_eq!(field, 2);
        let Value::LengthDelimited(bpm) = value else { panic!("bpm is a message") };
        let mut inner = Decoder::new(bpm);
        let (_, Value::Fixed64(bits)) = inner.next_field().unwrap().unwrap() else { panic!("a double") };
        assert!((double_of(bits) - 128.5).abs() < 1e-9);
        assert!(decoder.next_field().unwrap().is_none());
    }

    #[test]
    fn skips_fields_it_does_not_read_and_stops_at_padding() {
        // field 3 varint 7, field 4 length 2 "ab", field 5 fixed32, then NULs.
        let mut bytes = vec![0x18, 0x07, 0x22, 0x02, b'a', b'b', 0x2D, 1, 2, 3, 4, 0, 0];
        let mut decoder = Decoder::new(&bytes);
        let mut seen = Vec::new();
        while let Some((field, value)) = decoder.next_field().unwrap() {
            seen.push((field, value));
        }
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[1].1, Value::LengthDelimited(b"ab"));
        assert_eq!(seen[2].1, Value::Fixed32([1, 2, 3, 4]));
        bytes.truncate(9);
        let mut decoder = Decoder::new(&bytes[..7]);
        decoder.next_field().unwrap();
        decoder.next_field().unwrap();
        assert_eq!(decoder.next_field(), Err(ProtoError::Truncated));
    }

    #[test]
    fn negative_enum_and_int_values_come_back_negative() {
        // -1 as int32 on the wire is ten bytes of 0xFF then 0x01.
        let mut bytes = vec![0x08];
        bytes.extend_from_slice(&[0xFF; 9]);
        bytes.push(0x01);
        let mut decoder = Decoder::new(&bytes);
        let (_, Value::Varint(value)) = decoder.next_field().unwrap().unwrap() else { panic!() };
        assert_eq!(i32_of(value), -1);
    }
}
