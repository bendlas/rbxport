//! The decoder offset between Mixxx's timeline and rekordbox's.
//!
//! Mixxx positions a cue on the audio its own decoder produces; rbxport
//! writes times rekordbox reads on its own decoder's timeline. The two differ
//! by however much a format's encoder delay is arranged, and rekordbox's own
//! mapping for MP3 depends on case the file's header falls into.
//!
//! `[UNKNOWN]` **This table is not measured yet.** The values here are the
//! ones Mixxx itself applies when it reads rekordbox's ANLZ off a USB drive
//! (`src/library/rekordbox/rekordboxfeature.cpp`, [OBS] static), applied in
//! the opposite direction: Mixxx shifts *rekordbox's* times to land on *its*
//! timeline, so importing shifts Mixxx's back. Two independent references
//! exist for the same question — Mixxx's table, and `offset_handlers.py` in
//! `MixxxToRekordbox` — and the measurement that would settle it is described
//! in `docs/plans/mixxx-interop.md` (phase 0). Until that measurement exists,
//! every non-zero value here is a proposal, and the import says so.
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
    /// The case is not read here: classifying an MP3 needs the file's first
    /// frames (`rbl_core::mpeg`), which is I/O this crate does not do. A
    /// caller that wants per-case MP3 accuracy passes the case in through
    /// [`Self::for_track_with_case`]; the plain form uses the case Mixxx
    /// treats as needing nothing.
    #[must_use]
    pub fn for_track(&self, track: &TrackRow) -> Self {
        Self::for_track_with_case(track, None, Decoder::of_this_platform())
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
                let case = mp3_case.unwrap_or('A');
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

    /// The offsets every track is imported at until the offset table is
    /// measured: see the module docs.
    #[must_use]
    pub fn detection_order() -> Self {
        Self::none()
    }

    /// This offset as a plain number, for the cue conversion.
    #[must_use]
    pub fn millis_clone(self) -> i64 {
        self.millis
    }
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
    fn an_unknown_format_is_reported_rather_than_guessed_at() {
        let offset = Offset::for_track_with_case(&track("/music/a.wv"), None, Decoder::CoreAudio);
        assert_eq!(offset.millis, 0);
        assert_eq!(offset.reason, Reason::Unknown);
    }
}
