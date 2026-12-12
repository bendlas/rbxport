//! Mixxx's cue rows, and the conversion off Mixxx's sample positions.
//!
//! Two clocks meet here, and both are easy to get wrong by a factor of two:
//!
//! * `cues.position` and `cues.length` are **engine sample positions**:
//!   `track/cueinfo.cpp` stores what `CueDAO::saveCue` binds, which is
//!   `FramePos::toEngineSamplePosMaybeInvalid()` — frames times
//!   `mixxx::kEngineChannelCount`. That constant is a *stereo* constant
//!   (`src/engine/engine.h`: `audio::ChannelCount::stereo()`), so it is 2 for
//!   every file, mono ones included, and it is not the file's channel count.
//! * A beat grid's `frame_position` is plain frames (`src/track/beats.cpp`
//!   does `audio::FramePos(frame_position)`), so it needs no such division.
//!
//! Applying either rule to the other value is a silent 2× error.

/// Mixxx's `mixxx::kEngineChannelCount`, the factor between a frame and an
/// engine sample position. Stereo by definition, not per file.
pub const ENGINE_CHANNELS: i64 = 2;

/// Cue types, as `cues.type` holds them. `[OBS: src/track/cueinfo.h]`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CueType {
    HotCue,
    MainCue,
    /// Present in the enum but no longer written by Mixxx.
    Beat,
    Loop,
    Jump,
    Intro,
    Outro,
    /// The marker 60 dB below the peak, which Mixxx adds on analysis.
    N60dB,
}

impl CueType {
    /// The type a `cues.type` number names; `None` for a number Mixxx has no
    /// meaning for.
    #[must_use]
    pub fn from_mixxx(value: i64) -> Option<Self> {
        Some(match value {
            1 => Self::HotCue,
            2 => Self::MainCue,
            3 => Self::Beat,
            4 => Self::Loop,
            5 => Self::Jump,
            6 => Self::Intro,
            7 => Self::Outro,
            8 => Self::N60dB,
            _ => return None,
        })
    }

    /// The number `cues.type` holds.
    #[must_use]
    pub fn to_mixxx(self) -> i64 {
        match self {
            Self::HotCue => 1,
            Self::MainCue => 2,
            Self::Beat => 3,
            Self::Loop => 4,
            Self::Jump => 5,
            Self::Intro => 6,
            Self::Outro => 7,
            Self::N60dB => 8,
        }
    }
}

/// One `cues` row, in the units Mixxx stores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cue {
    pub id: i64,
    pub kind: CueType,
    /// Already milliseconds, converted off the engine sample position; see
    /// [`engine_samples_to_ms`].
    pub position_ms: u32,
    /// A loop's length, already milliseconds. `None` or 0 is not a loop.
    pub length_ms: Option<u32>,
    /// A hot cue's pad index, 0 for A; -1 when the cue is not on a pad.
    pub hotcue: i32,
    pub label: String,
    /// The cue's `cues.color`: an RGB int, or `None` when Mixxx painted none.
    pub colour: Option<u32>,
    /// Whether Mixxx reported this cue as one it changed, which the reference
    /// library does not distinguish; kept for a later writeback.
    pub moved_by_mixxx: bool,
}

/// An engine sample position as milliseconds.
///
/// `position / (samplerate × 2) × 1000`, rounded to the nearest millisecond.
/// A row with no sample rate, or a position before the start of the track
/// (`-1` a missing position), is 0: Mixxx writes `-1` for "unset", which is
/// not a time at all.
#[must_use]
pub fn engine_samples_to_ms(position: i64, samplerate: i64) -> u32 {
    if position <= 0 || samplerate <= 0 {
        return 0;
    }
    let samples_per_second = i128::from(samplerate) * i128::from(ENGINE_CHANNELS);
    let millis = (i128::from(position) * 1000 + samples_per_second / 2) / samples_per_second;
    u32::try_from(millis).unwrap_or(u32::MAX)
}

/// Milliseconds back to an engine sample position, for a caller writing a
/// cue into Mixxx.
#[must_use]
pub fn ms_to_engine_samples(ms: u32, samplerate: i64) -> i64 {
    if samplerate <= 0 {
        return 0;
    }
    let samples = i128::from(ms) * i128::from(samplerate) * i128::from(ENGINE_CHANNELS) / 1000;
    i64::try_from(samples).unwrap_or(i64::MAX)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn engine_positions_divide_by_the_stereo_constant() {
        // One second of stereo 44.1 kHz audio is 88,200 engine samples.
        assert_eq!(engine_samples_to_ms(88_200, 44_100), 1000);
        assert_eq!(engine_samples_to_ms(44_100, 44_100), 500);
        // A mono file is stored the same way: the constant is not the file's
        // channel count.
        assert_eq!(engine_samples_to_ms(88_200, 44_100), 1000);
        assert_eq!(engine_samples_to_ms(-1, 44_100), 0);
        assert_eq!(engine_samples_to_ms(1000, 0), 0);
        assert_eq!(ms_to_engine_samples(1000, 44_100), 88_200);
        assert_eq!(ms_to_engine_samples(500, 44_100), 44_100);
        // Round-trips within the millisecond the library stores.
        for ms in [0_u32, 1, 60_000, 300_123] {
            assert_eq!(engine_samples_to_ms(ms_to_engine_samples(ms, 48_000), 48_000), ms);
        }
    }

    #[test]
    fn every_mixxx_cue_type_has_a_row() {
        for value in 1..=8 {
            let kind = CueType::from_mixxx(value).unwrap();
            assert_eq!(kind.to_mixxx(), value);
        }
        assert_eq!(CueType::from_mixxx(0), None);
        assert_eq!(CueType::from_mixxx(9), None);
    }
}
