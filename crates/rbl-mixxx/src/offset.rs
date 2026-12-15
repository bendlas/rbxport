//! The decoder offset between Mixxx's timeline and rekordbox's.
//!
//! Mixxx positions a cue on the audio its own decoder produces; rbxport's
//! stored cue rows and rekordbox-written ANLZ are on rekordbox's decoder
//! timeline. The two differ by however much a format's encoder delay is
//! arranged, and rekordbox's own mapping for MP3 depends on case the file's
//! header falls into.
//!
//! Since the decoder fix rbxport's in-memory index, analysis and playback use
//! true (gapless) audio: the stored cue timeline is true + `R`
//! (`rbl_core::mpeg::rekordbox_offset_ms`), and rbxport's `.DAT` grids are
//! true audio. `Offset::millis` here is still the table's Mixxx-to-rekordbox
//! conversion `M`, so `stored = mixxx + M`; the true-audio conversion is
//! `true = mixxx + M - R` and is applied separately when an imported grid is
//! written to rbxport's own `.DAT`.
//!
//! The values are the ones Mixxx itself applies when it reads rekordbox's
//! ANLZ off a USB drive (`src/library/rekordbox/rekordboxfeature.cpp`, [OBS]
//! static), applied in the opposite direction: Mixxx shifts *rekordbox's*
//! times to land on *its* timeline, so importing shifts Mixxx's back.
//!
//! **Measured: `FFmpeg`/case `D` = 26 ms.** The click fixture encoded with
//! `libmp3lame` (`Lavc`, Xing + LAME tag with a music CRC) is decoded by
//! Mixxx's `FFmpeg` with the encoder/decoder delay of 1,107 frames (25.1 ms)
//! still in the stream: `N60dB` starts at 1,099 frames and the beat grid is
//! the WAV grid shifted by the same delay. rbxport's rekordbox timeline adds
//! the Info frame as one frame of silence (1,152 frames, 26.1 ms), which is
//! the table's 26 ms — see `docs/reference/mixxx-interop.md`. The other
//! cells are still Mixxx's table, not measured here.
//!
//! A format with no entry is imported at zero offset: it is better to be
//! right to the millisecond on the formats that need nothing than to invent a
//! correction for one nobody measured.

use crate::library::TrackRow;

/// The decoder the caller's Mixxx build plays through.
///
/// Mixxx picks this when it is built: `CoreAudio` on macOS, `FFmpeg` on Linux
/// and Windows, MAD historically. The MP3 offsets differ per decoder, so the
/// offset does too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decoder {
    CoreAudio,
    Mad,
    Ffmpeg,
}

impl Decoder {
    /// The decoder this machine's Mixxx most likely uses: `CoreAudio` on macOS,
    /// `FFmpeg` everywhere Mixxx 2.5 ships elsewhere.
    #[must_use]
    pub fn of_this_platform() -> Self {
        if cfg!(target_os = "macos") {
            Self::CoreAudio
        } else {
            Self::Ffmpeg
        }
    }
}

/// A per-track offset, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offset {
    pub millis: i64,
    /// Which rule fired, for the import's report.
    pub reason: Reason,
}

/// Why a track took the offset it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// A format whose delay is arranged the same way on both sides: `None`
    /// correction.
    None,
    /// An MP3 in one of `mp3guessenc`'s timing-shift cases.
    Mp3Case(char),
    /// `.m4a` on a `CoreAudio` build.
    M4aCoreAudio,
    /// A format nobody measured.
    Unknown,
}

impl Offset {
    #[must_use]
    pub fn none() -> Self {
        Self { millis: 0, reason: Reason::None }
    }

    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.millis == 0
    }

    /// The offset for a track, by its format and, for an MP3, its case.
    ///
    /// An MP3's case is read from its own header (`rbl_core::mpeg`). A file
    /// that is not there, or whose header cannot be read, is left at zero
    /// with [`Reason::Unknown`] rather than guessed at.
    #[must_use]
    pub fn for_track(track: &TrackRow) -> Self {
        Self::for_path(&track.location)
    }

    /// The offset for a track at `location`, reading its MP3 header when it
    /// is one. For callers that have a path rather than a full `TrackRow`.
    #[must_use]
    pub fn for_path(location: &str) -> Self {
        let case = if extension_is(location, "mp3") { mp3_case(location) } else { None };
        Self::for_track_with_case(
            &TrackRow { location: location.to_owned(), ..TrackRow::default() },
            case,
            Decoder::of_this_platform(),
        )
    }

    /// As [`Self::for_track`], with the MP3 timing case supplied.
    #[must_use]
    pub fn for_track_with_case(track: &TrackRow, mp3_case: Option<char>, decoder: Decoder) -> Self {
        let extension = std::path::Path::new(&track.location)
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        match extension.as_str() {
            "mp3" => {
                let Some(case) = mp3_case else {
                    return Self { millis: 0, reason: Reason::Unknown };
                };
                // The same table Mixxx applies reading a rekordbox stick
                // (`offset` module docs), case by case and decoder by decoder.
                let by_case = |a: i64, b: i64, c: i64, d: i64| match case {
                    'A' => a,
                    'B' => b,
                    'C' => c,
                    'D' => d,
                    _ => 0,
                };
                let millis = match decoder {
                    Decoder::CoreAudio => by_case(12, 13, 26, 50),
                    // MAD compensates A and D; FFmpeg only D.
                    Decoder::Mad => by_case(26, 0, 0, 26),
                    Decoder::Ffmpeg => by_case(0, 0, 0, 26),
                };
                Self { millis, reason: Reason::Mp3Case(case) }
            }
            "m4a" | "mp4" if decoder == Decoder::CoreAudio => Self { millis: 48, reason: Reason::M4aCoreAudio },
            // The formats Mixxx's own table says nothing about, and the ones
            // whose delay is declared in the file itself.
            "flac" | "wav" | "aiff" | "aif" | "ogg" | "opus" | "m4a" | "mp4" => Self::none(),
            _ => Self { millis: 0, reason: Reason::Unknown },
        }
    }

    /// This offset as a plain number, for the cue conversion.
    #[must_use]
    pub fn millis_clone(self) -> i64 {
        self.millis
    }
}

fn extension_is(location: &str, wanted: &str) -> bool {
    std::path::Path::new(location)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case(wanted))
}

/// The timing case of an MP3 file, or `None` when the file cannot be read or
/// is not an MPEG Layer III stream: the caller then leaves the track alone.
fn mp3_case(location: &str) -> Option<char> {
    let mut file = std::fs::File::open(location).ok()?;
    rbl_core::mpeg::timing_case(&mut file).ok().flatten()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::library::TrackRow;

    fn track(location: &str) -> TrackRow {
        TrackRow { location: location.to_owned(), ..TrackRow::default() }
    }

    #[test]
    fn mp3_offsets_follow_the_decoder_and_the_case() {
        let mp3 = track("/music/a.mp3");
        assert_eq!(Offset::for_track_with_case(&mp3, Some('D'), Decoder::CoreAudio).millis, 50);
        assert_eq!(Offset::for_track_with_case(&mp3, Some('C'), Decoder::CoreAudio).millis, 26);
        assert_eq!(Offset::for_track_with_case(&mp3, Some('D'), Decoder::Ffmpeg).millis, 26);
        assert_eq!(Offset::for_track_with_case(&mp3, Some('A'), Decoder::Ffmpeg).millis, 0);
        assert_eq!(Offset::for_track_with_case(&mp3, Some('A'), Decoder::Mad).millis, 26);
    }

    #[test]
    fn formats_whose_delay_is_declared_take_nothing() {
        for path in ["/music/a.flac", "/music/a.wav", "/music/a.aiff", "/music/a.ogg"] {
            let offset = Offset::for_track_with_case(&track(path), None, Decoder::CoreAudio);
            assert_eq!(offset.millis, 0, "{path}");
            assert_eq!(offset.reason, Reason::None);
        }
        // `.m4a` only under CoreAudio, which is the one build that trims it.
        assert_eq!(Offset::for_track_with_case(&track("/music/a.m4a"), None, Decoder::CoreAudio).millis, 48);
        assert_eq!(Offset::for_track_with_case(&track("/music/a.m4a"), None, Decoder::Ffmpeg).millis, 0);
    }

    #[test]
    fn an_mp3_whose_case_cannot_be_read_is_not_guessed_at() {
        let offset = Offset::for_track_with_case(&track("/music/missing.mp3"), None, Decoder::Ffmpeg);
        assert_eq!(offset.millis, 0);
        assert_eq!(offset.reason, Reason::Unknown);
    }

    /// An MP3 whose Info frame carries a LAME tag with a music CRC: case D.
    fn case_d_mp3() -> Vec<u8> {
        let header = [0xFF_u8, 0xFB, 0xE0, 0x3 << 6];
        let mut info = vec![0u8; 1044];
        info[..4].copy_from_slice(&header);
        let side = 4 + 17;
        info[side..side + 4].copy_from_slice(b"Info");
        info[side + 4..side + 8].copy_from_slice(&0x0fu32.to_be_bytes());
        let lame = side + 120;
        info[lame..lame + 9].copy_from_slice(b"Lavc63.1.");
        info[lame + 32..lame + 34].copy_from_slice(&0x5076u16.to_be_bytes());
        let mut audio = vec![0u8; 1044];
        audio[..4].copy_from_slice(&header);
        audio[4..8].copy_from_slice(&[1, 2, 3, 4]);
        let mut bytes = info;
        for _ in 0..4 {
            bytes.extend_from_slice(&audio);
        }
        bytes
    }

    #[test]
    fn an_mp3_is_classified_from_its_own_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("click.mp3");
        std::fs::write(&path, case_d_mp3()).unwrap();
        let row = track(&path.to_string_lossy());
        let offset = Offset::for_track(&row);
        assert_eq!(offset.reason, Reason::Mp3Case('D'));
        let expected = match Decoder::of_this_platform() {
            Decoder::CoreAudio => 50,
            Decoder::Mad | Decoder::Ffmpeg => 26,
        };
        assert_eq!(offset.millis, expected);
    }

    #[test]
    fn an_unknown_format_is_reported_rather_than_guessed_at() {
        let offset = Offset::for_track_with_case(&track("/music/a.wv"), None, Decoder::CoreAudio);
        assert_eq!(offset.millis, 0);
        assert_eq!(offset.reason, Reason::Unknown);
    }
}
