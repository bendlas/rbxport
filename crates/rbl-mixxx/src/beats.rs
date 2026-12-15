//! Mixxx's beat grids, read from their protobuf blobs.
//!
//! `library.beats` holds one of two messages, told apart by
//! `library.beats_version` (`src/track/beats.cpp`, `Beats::fromByteArray`):
//!
//! * `BeatGrid-1.0` / `BeatGrid-2.0` — `track::io::BeatGrid`: one anchor and
//!   one tempo. `BeatGrid-1.0` is the same bytes; the older encoder wrote a
//!   raw `{double bpm; double firstBeat;}` struct instead, which Mixxx still
//!   accepts as a fallback and so is accepted here.
//! * `BeatMap-1.0` — `track::io::BeatMap`: a repeated list of beat positions
//!   for a variable tempo.
//!
//! `frame_position` counts audio frames, so the time is `frames ÷ samplerate`
//! and nothing else; see the warning in [`crate::cue`].

use rbl_core::protobuf::{double_of, i32_of, Decoder, Value};

/// The messages, as `src/proto/beats.proto` defines them.
const BEAT_GRID_1: &str = "BeatGrid-1.0";
const BEAT_GRID_2: &str = "BeatGrid-2.0";
const BEAT_MAP: &str = "BeatMap-1.0";

/// A constant-tempo grid: an anchor and a tempo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeatGrid {
    /// The first beat's frame position.
    pub first_beat_frame: i64,
    pub bpm: f64,
    /// The `Bpm.source` enum from the message, when it carried one.
    pub source: Option<i32>,
}

/// A variable-tempo grid: the beat positions, in frames.
#[derive(Debug, Clone, PartialEq)]
pub struct BeatMap {
    pub beats: Vec<i64>,
}

/// Decodes `beats` according to `version`, or `None` for a version this crate
/// does not know or bytes that are not the message.
#[must_use]
pub fn decode(version: &str, bytes: &[u8]) -> Option<Grid> {
    match version {
        BEAT_GRID_1 | BEAT_GRID_2 => decode_beat_grid(bytes).map(Grid::Constant),
        BEAT_MAP => decode_beat_map(bytes).map(Grid::Variable),
        _ => None,
    }
}

/// Either kind of grid.
#[derive(Debug, Clone, PartialEq)]
pub enum Grid {
    Constant(BeatGrid),
    Variable(BeatMap),
}

fn varint(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let byte = u8::try_from(value & 0x7F).unwrap_or(0);
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn length_delimited(field: u32, body: &[u8], out: &mut Vec<u8>) {
    varint(u64::from(field) << 3 | 2, out);
    varint(u64::try_from(body.len()).unwrap_or(0), out);
    out.extend_from_slice(body);
}

fn frame_position_field(frame: i64, out: &mut Vec<u8>) {
    varint(1 << 3, out);
    let frame = i32::try_from(frame).unwrap_or(if frame < 0 { i32::MIN } else { i32::MAX });
    varint(u64::from(u32::from_ne_bytes(frame.to_ne_bytes())), out);
}

/// `track::io::BeatGrid` bytes: `first_beat { frame_position }`,
/// `bpm { bpm }`, as `BeatGrid-2.0` holds them.
#[must_use]
pub fn encode_beat_grid(first_beat_frame: i64, bpm: f64) -> Vec<u8> {
    let mut beat = Vec::new();
    frame_position_field(first_beat_frame, &mut beat);
    let mut tempo = Vec::new();
    varint(1 << 3 | 1, &mut tempo);
    tempo.extend_from_slice(&bpm.to_le_bytes());
    let mut out = Vec::new();
    length_delimited(1, &beat, &mut out);
    length_delimited(2, &tempo, &mut out);
    out
}

/// `track::io::BeatMap` bytes: one enabled `Beat { frame_position }` per
/// entry, as `BeatMap-1.0` holds them.
#[must_use]
pub fn encode_beat_map(beats: &[i64]) -> Vec<u8> {
    let mut out = Vec::new();
    for &frame in beats {
        let mut beat = Vec::new();
        frame_position_field(frame, &mut beat);
        length_delimited(1, &beat, &mut out);
    }
    out
}

/// `track::io::BeatGrid { Beat first_beat = 1; Bpm bpm = 2; }`, with
/// `Beat { int32 frame_position = 1; }` and `Bpm { double bpm = 1; }`.
#[must_use]
pub fn decode_beat_grid(bytes: &[u8]) -> Option<BeatGrid> {
    // The legacy `BeatGridV1Data` struct: two f64s, BPM first.
    if bytes.len() == 16 {
        let bpm = double_of(bytes.get(0..8)?.try_into().ok()?);
        let first = double_of(bytes.get(8..16)?.try_into().ok()?);
        if bpm.is_finite() && bpm > 0.0 {
            #[allow(clippy::cast_possible_truncation, reason = "a frame position is an i32 on the wire")]
            return Some(BeatGrid { first_beat_frame: first.round() as i64, bpm, source: None });
        }
        return None;
    }
    let mut first_beat_frame = None;
    let mut bpm = None;
    let mut source = None;
    let mut decoder = Decoder::new(bytes);
    while let Ok(Some((field, value))) = decoder.next_field() {
        match (field, value) {
            (1, Value::LengthDelimited(beat)) => first_beat_frame = decode_frame_position(beat),
            (2, Value::LengthDelimited(tempo)) => {
                let (found, found_source) = decode_bpm(tempo);
                bpm = found;
                source = found_source;
            }
            _ => {}
        }
    }
    let bpm = bpm.filter(|bpm| bpm.is_finite() && *bpm > 0.0)?;
    Some(BeatGrid { first_beat_frame: first_beat_frame?, bpm, source })
}

fn decode_frame_position(bytes: &[u8]) -> Option<i64> {
    let mut decoder = Decoder::new(bytes);
    while let Ok(Some((field, value))) = decoder.next_field() {
        if field == 1 {
            if let Value::Varint(raw) = value {
                return Some(i64::from(i32_of(raw)));
            }
        }
    }
    None
}

fn decode_bpm(bytes: &[u8]) -> (Option<f64>, Option<i32>) {
    let (mut bpm, mut source) = (None, None);
    let mut decoder = Decoder::new(bytes);
    while let Ok(Some((field, value))) = decoder.next_field() {
        match (field, value) {
            (1, Value::Fixed64(bits)) => bpm = Some(double_of(bits)),
            (2, Value::Varint(raw)) => source = Some(i32_of(raw)),
            _ => {}
        }
    }
    (bpm, source)
}

/// `track::io::BeatMap { repeated Beat beat = 1; }`, where a `Beat` also
/// carries `enabled` (default true) and `source`.
#[must_use]
pub fn decode_beat_map(bytes: &[u8]) -> Option<BeatMap> {
    let mut beats = Vec::new();
    let mut decoder = Decoder::new(bytes);
    while let Ok(Some((field, value))) = decoder.next_field() {
        if field != 1 {
            continue;
        }
        let Value::LengthDelimited(beat) = value else { continue };
        let mut position = None;
        let mut enabled = true;
        let mut inner = Decoder::new(beat);
        while let Ok(Some((field, value))) = inner.next_field() {
            match (field, value) {
                (1, Value::Varint(raw)) => position = Some(i64::from(i32_of(raw))),
                (2, Value::Varint(raw)) => enabled = raw != 0,
                _ => {}
            }
        }
        // A beat the DJ disabled is not a beat of the grid.
        if let Some(position) = position.filter(|_| enabled) {
            beats.push(position);
        }
    }
    // Mixxx itself refuses a map with fewer than two beats.
    (beats.len() >= 2).then_some(BeatMap { beats })
}

/// A grid's times in milliseconds, from `samplerate` frames per second.
///
/// The anchor is the first beat's time; the tempo is the message's own where
/// there is one, and the average interval otherwise — which is what a
/// variable-tempo map becomes once it is held as one tempo, so the caller can
/// tell the DJ it was approximated.
#[must_use]
pub fn time_of(frames: i64, samplerate: i64) -> u32 {
    if frames <= 0 || samplerate <= 0 {
        return 0;
    }
    let millis = (i128::from(frames) * 1000 + i128::from(samplerate) / 2) / i128::from(samplerate);
    u32::try_from(millis).unwrap_or(u32::MAX)
}

/// The grid as the importer takes it, or `None` when the blob is not one.
#[must_use]
pub fn imported_grid(version: Option<&str>, bytes: &[u8], samplerate: i64, stored_bpm: Option<f64>) -> Option<rbl_db::importer::ImportedGrid> {
    let version = version?;
    let grid = decode(version, bytes)?;
    match grid {
        Grid::Constant(grid) => {
            let bpm_x100 = bpm_x100(grid.bpm)?;
            Some(rbl_db::importer::ImportedGrid::constant(time_of(grid.first_beat_frame, samplerate), bpm_x100))
        }
        Grid::Variable(map) => {
            let beats: Vec<u32> = map.beats.iter().map(|frames| time_of(*frames, samplerate)).collect();
            let first = beats.first().copied()?;
            let last = beats.last().copied()?;
            let intervals = u32::try_from(beats.len().saturating_sub(1)).ok().filter(|count| *count > 0)?;
            let average_ms = f64::from(last.saturating_sub(first)) / f64::from(intervals);
            let bpm = if average_ms > 0.0 { 60_000.0 / average_ms } else { stored_bpm.unwrap_or(0.0) };
            Some(rbl_db::importer::ImportedGrid { anchor_ms: first, bpm_x100: bpm_x100(bpm)?, beats })
        }
    }
}

/// BPM × 100, clamped into the range a beat grid can hold.
fn bpm_x100(bpm: f64) -> Option<u32> {
    if !bpm.is_finite() || bpm <= 0.0 {
        return None;
    }
    let scaled = (bpm * 100.0).round();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "checked finite and positive, and clamped to the grid's range")]
    let value = scaled.clamp(0.0, f64::from(u32::MAX)) as u32;
    (value > 0).then_some(value)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// A protobuf message builder, so the fixtures read like the wire format.
    fn varint(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let byte = u8::try_from(value & 0x7F).unwrap();
            value >>= 7;
            if value == 0 {
                out.push(byte);
                return;
            }
            out.push(byte | 0x80);
        }
    }

    fn tag(field: u32, wire: u8, out: &mut Vec<u8>) {
        varint(u64::from(field) << 3 | u64::from(wire), out);
    }

    fn length_delimited(field: u32, body: &[u8], out: &mut Vec<u8>) {
        tag(field, 2, out);
        varint(u64::try_from(body.len()).unwrap(), out);
        out.extend_from_slice(body);
    }

    fn beat_grid(first_frame: i32, bpm: f64) -> Vec<u8> {
        let mut beat = Vec::new();
        tag(1, 0, &mut beat);
        varint(u64::from(u32::from_ne_bytes(first_frame.to_ne_bytes())), &mut beat);
        let mut tempo = Vec::new();
        tag(1, 1, &mut tempo);
        tempo.extend_from_slice(&bpm.to_le_bytes());
        let mut out = Vec::new();
        length_delimited(1, &beat, &mut out);
        length_delimited(2, &tempo, &mut out);
        out
    }

    #[test]
    fn a_constant_grid_keeps_its_anchor_and_tempo() {
        let bytes = beat_grid(44_100, 128.0);
        let grid = decode_beat_grid(&bytes).unwrap();
        assert_eq!(grid.first_beat_frame, 44_100);
        assert!((grid.bpm - 128.0).abs() < 1e-9);
        let imported = imported_grid(Some("BeatGrid-2.0"), &bytes, 44_100, None).unwrap();
        assert_eq!(imported.anchor_ms, 1000, "frames divide by the sample rate, with no channel factor");
        assert_eq!(imported.bpm_x100, 12_800);
        assert_eq!(imported.beats, Vec::<u32>::new());
    }

    #[test]
    fn the_legacy_beat_grid_struct_is_read_bpm_first() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&127.5_f64.to_le_bytes());
        bytes.extend_from_slice(&22_050_f64.to_le_bytes());
        let grid = decode_beat_grid(&bytes).unwrap();
        assert_eq!(grid.first_beat_frame, 22_050);
        assert!((grid.bpm - 127.5).abs() < 1e-9);
    }

    #[test]
    fn a_beat_map_keeps_its_beats_and_skips_the_disabled_ones() {
        let mut out = Vec::new();
        for (frame, enabled) in [(0_i32, true), (44_100, true), (88_200, false), (132_300, true)] {
            let mut beat = Vec::new();
            tag(1, 0, &mut beat);
            varint(u64::from(u32::from_ne_bytes(frame.to_ne_bytes())), &mut beat);
            if !enabled {
                tag(2, 0, &mut beat);
                varint(0, &mut beat);
            }
            length_delimited(1, &beat, &mut out);
        }
        let map = decode_beat_map(&out).unwrap();
        assert_eq!(map.beats, vec![0, 44_100, 132_300]);
        let imported = imported_grid(Some("BeatMap-1.0"), &out, 44_100, None).unwrap();
        assert_eq!(imported.beats, vec![0, 1000, 3000]);
        // Two beats over three seconds: an interval of one and a half
        // seconds, which is 40 BPM.
        assert_eq!(imported.bpm_x100, 4_000);
    }

    #[test]
    fn encoded_grids_decode_back() {
        let grid = encode_beat_grid(44_100, 128.0);
        let decoded = decode_beat_grid(&grid).unwrap();
        assert_eq!(decoded.first_beat_frame, 44_100);
        assert!((decoded.bpm - 128.0).abs() < 1e-9);
        // A negative frame is sign-extended as int32, not encoded unsigned.
        let before = decode_beat_grid(&encode_beat_grid(-1_152, 120.0)).unwrap();
        assert_eq!(before.first_beat_frame, -1_152);

        let map = encode_beat_map(&[0, 44_100, 88_200]);
        let decoded = decode_beat_map(&map).unwrap();
        assert_eq!(decoded.beats, vec![0, 44_100, 88_200]);
    }

    #[test]
    fn one_beat_is_not_a_map_and_an_unknown_version_is_not_a_grid() {
        let mut out = Vec::new();
        let mut beat = Vec::new();
        tag(1, 0, &mut beat);
        varint(0, &mut beat);
        length_delimited(1, &beat, &mut out);
        assert!(decode_beat_map(&out).is_none());
        assert!(imported_grid(Some("BeatMap-9.9"), &out, 44_100, None).is_none());
        assert!(imported_grid(None, &out, 44_100, None).is_none());
    }
}
