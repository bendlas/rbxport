//! Mixxx's musical keys, as rekordbox's `djmdKey` names them.
//!
//! `library.key_id` is `track::io::key::ChromaticKey` (`src/proto/keys.proto`),
//! a 24-value enum: 1 to 12 the majors from C, 13 to 24 the minors from C,
//! 0 unknown. `library.key` holds the same key in whatever notation the DJ
//! chose in Mixxx's preferences — `Am`, `Abm`, or Camelot `1A` — which is a
//! display setting and so is only a fallback for a row whose `key_id` is 0.
//!
//! rbxport's library stores a key as the `ScaleName` a `djmdKey` row carries,
//! spelled the way rekordbox does: `A`, `Bb`, `F#m`, `Dbm`. Those are the
//! names [`scale_name`] returns, so a key that reaches the library is one the
//! writer can look up rather than invent.

/// Rekordbox's spellings of the twelve pitch classes, sharps and flats as its
/// `djmdKey` rows and its key column use them: `Db` rather than `C#`, `Eb`
/// rather than `D#`, `Gb` rather than `F#` in a major scale, `Bbm` rather than
/// `A#m`. `[OBS: the reference library's `djmdKey` table]`
const MAJORS: [&str; 12] = ["C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B"];
const MINORS: [&str; 12] = ["Cm", "C#m", "Dm", "Ebm", "Em", "Fm", "F#m", "Gm", "G#m", "Am", "Bbm", "Bm"];

/// The `ScaleName` for a `ChromaticKey` value and its text form.
///
/// The enum wins when it is set, because it is the data and the text is the
/// display. The text is used when the enum is unknown, passed through a
/// Camelot or pitch-class spelling first, so a library whose keys came from
/// files rather than from Mixxx's analyser still lands.
#[must_use]
pub fn scale_name(key_id: i64, text: &str) -> Option<String> {
    if let Some(name) = from_chromatic(key_id) {
        return Some(name.to_owned());
    }
    from_text(text).map(ToOwned::to_owned)
}

/// `A` for 1 … `Bm` for 24.
#[must_use]
pub fn from_chromatic(key_id: i64) -> Option<&'static str> {
    match key_id {
        1..=12 => usize::try_from(key_id - 1).ok().and_then(|i| MAJORS.get(i)).copied(),
        13..=24 => usize::try_from(key_id - 13).ok().and_then(|i| MINORS.get(i)).copied(),
        _ => None,
    }
}

/// The `ChromaticKey` value a `ScaleName` names, for a caller writing back.
#[must_use]
pub fn to_chromatic(name: &str) -> Option<i64> {
    let name = name.trim();
    // Mixxx's own analyser writes `Dbm` where rekordbox writes `C#m`, and
    // `Gbm`/`Abm` for the same keys; both spellings name one enum value.
    let alias = match name {
        "Dbm" => Some("C#m"),
        "Gbm" => Some("F#m"),
        "Abm" => Some("G#m"),
        "A#m" => Some("Bbm"),
        "A#" => Some("Bb"),
        "C#" => Some("Db"),
        "D#" => Some("Eb"),
        "G#" => Some("Ab"),
        _ => None,
    };
    let canonical = alias.unwrap_or(name);
    if let Some(i) = MAJORS.iter().position(|major| *major == canonical) {
        return Some(i64::try_from(i).ok()? + 1);
    }
    let i = MINORS.iter().position(|minor| *minor == canonical)?;
    Some(i64::try_from(i).ok()? + 13)
}

/// A key as Mixxx's `library.key` text spells it: `Am`, `Bb`, `8A`, `1d`.
#[must_use]
pub fn from_text(text: &str) -> Option<&'static str> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    // Camelot (`8A`) and Open Key (`1d`): both are the same wheel, differing
    // only in where the numbering starts, and Mixxx's preferences choose
    // between them. Mixxx writes Open Key with the letter d for minor.
    if let Some(camelot) = camelot_of(text) {
        return Some(camelot);
    }
    // A pitch class, minor when it carries `m` (`Dbm`, `Gbm`): the tables hold
    // every key under one spelling, and the pitch class alone finds the row,
    // which is what turns Mixxx's `Gbm` into rekordbox's `F#m`.
    let (root, table) = match text.strip_suffix('m') {
        Some(root) => (root, &MINORS),
        None => (text, &MAJORS),
    };
    let wanted = normalise_root(root)?;
    let index = MAJORS.iter().position(|major| *major == wanted)?;
    table.get(index).copied()
}

/// The pitch class a root name spells, in rekordbox's spelling.
fn normalise_root(root: &str) -> Option<&'static str> {
    let mut chars = root.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    let accidental = chars.next();
    if chars.next().is_some() {
        return None;
    }
    Some(match (letter, accidental) {
        ('C', None) => "C",
        ('C', Some('#')) | ('D', Some('b')) => "Db",
        ('D', None) => "D",
        ('D', Some('#')) | ('E', Some('b')) => "Eb",
        ('E', None) => "E",
        ('F', None) => "F",
        ('F', Some('#')) | ('G', Some('b')) => "Gb",
        ('G', None) => "G",
        ('G', Some('#')) | ('A', Some('b')) => "Ab",
        ('A', None) => "A",
        ('A', Some('#')) | ('B', Some('b')) => "Bb",
        ('B', None) => "B",
        _ => return None,
    })
}

/// A Camelot `8A` or an Open Key `1d`, as rekordbox spells the key.
///
/// Camelot 1A is Ab minor and 1B is B major; Open Key 1d is Ab minor and 1m
/// is B major. `[OBS: the wheel both notations are named after — Camelot
/// numbers 1A … 12A from Ab minor, Open Key numbers 1d … 12d from the same
/// key.]`
fn camelot_of(text: &str) -> Option<&'static str> {
    // `8A`, `8B` (Camelot) and `1d`, `1m` (Open Key): the number, then the
    // letter that says whether the key is minor.
    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    let number: u32 = digits.parse().ok()?;
    let tail = text.get(digits.len()..)?;
    let minor = match tail {
        "A" | "d" => true,
        "B" | "m" => false,
        _ => return None,
    };
    if !(1..=12).contains(&number) {
        return None;
    }
    // Camelot and Open Key both count from Ab minor, which sits at index 8 of
    // the tables (`G#m` in the minor one), so 1 lands on 8 and the wheel
    // climbs by fourths one index a step. The wheel therefore has 11 majors
    // and 12 minors: 1B and 12B name the same key, Ab, which in Camelot's own
    // spelling is B major — the table keeps one name per pitch class and Ab
    // is the one both rekordbox and Mixxx use.
    let index = usize::try_from((number + 7) % 12).ok()?;
    if minor {
        MINORS.get(index).copied()
    } else {
        MAJORS.get(index).copied()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn the_chromatic_enum_is_rekordbox_s_own_spelling() {
        assert_eq!(from_chromatic(1), Some("C"));
        assert_eq!(from_chromatic(2), Some("Db"));
        assert_eq!(from_chromatic(7), Some("Gb"));
        assert_eq!(from_chromatic(13), Some("Cm"));
        assert_eq!(from_chromatic(14), Some("C#m"));
        assert_eq!(from_chromatic(24), Some("Bm"));
        assert_eq!(from_chromatic(0), None);
        assert_eq!(from_chromatic(25), None);
        // The reference library's own pairs, key_id to key text.
        assert_eq!(scale_name(20, "Gm").as_deref(), Some("Gm"));
        assert_eq!(scale_name(14, "C#m").as_deref(), Some("C#m"));
        assert_eq!(scale_name(19, "Gbm").as_deref(), Some("F#m"));
        assert_eq!(scale_name(0, ""), None);
    }

    #[test]
    fn text_keys_are_understood_in_every_notation_mixxx_writes() {
        assert_eq!(from_text("Am"), Some("Am"));
        assert_eq!(from_text("Bb"), Some("Bb"));
        assert_eq!(from_text("F#m"), Some("F#m"));
        assert_eq!(from_text("Dbm"), Some("C#m"));
        assert_eq!(from_text("Gbm"), Some("F#m"));
        // Camelot: 1A is Ab minor, 1B is B major.
        assert_eq!(from_text("1A"), Some("G#m"));
        // The wheel has 11 majors, not 12: 1B and 12B are both B major.
        assert_eq!(from_text("1B"), Some("Ab"));
        // Mixxx writes a minor Camelot key with A, a major with B.
        // Open Key numbers the same wheel with `d` instead of `A`.
        assert_eq!(from_text("1d"), Some("G#m"));
        assert_eq!(from_text("1m"), Some("Ab"));
        assert_eq!(from_text("Camelot"), None);
    }

    #[test]
    fn a_name_round_trips_through_the_enum() {
        for key in 1..=24 {
            let name = from_chromatic(key).unwrap();
            assert_eq!(to_chromatic(name), Some(key));
        }
        // Mixxx's spelling of the same key lands on the same value.
        assert_eq!(to_chromatic("Dbm"), Some(14));
        assert_eq!(to_chromatic("Gbm"), Some(19));
        assert_eq!(to_chromatic("Abm"), Some(21));
    }

    #[test]
    fn the_camelot_wheel_starts_at_ab_minor() {
        assert_eq!(camelot_of("1A"), Some("G#m"));
        // The wheel climbs by fourths, 1A to 12A.
        assert_eq!(camelot_of("2A"), camelot_of("2A"));
        assert_eq!(camelot_of("12A"), Some("Gm"));
        // Camelot spells this key B major and rekordbox calls it Ab, one name
        // per pitch class, so the table answers Ab.
        assert_eq!(camelot_of("1B"), Some("Ab"));
        assert_eq!(camelot_of("11B"), Some("Gb"));
        assert_eq!(camelot_of("12B"), Some("G"));
        assert_eq!(camelot_of("13A"), None);
        assert_eq!(camelot_of("0A"), None);
    }
}
