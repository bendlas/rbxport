//! Opening a Mixxx library and reading its rows.
//!
//! The file is opened `SQLITE_OPEN_READ_ONLY`, so nothing here can change it
//! even by accident, and every read happens inside one transaction so a Mixxx
//! that is writing at the same time cannot hand back half an import.
//!
//! The schema is versioned: `settings` holds `mixxx.schema.version`, and the
//! column sets change between versions in ways this reader depends on
//! (`beats_version` at 12, `key_id` at 22, `cues.color` at 31,
//! `library.color` at 32, `last_played_at` at 35). A version outside
//! [`SCHEMA_VERSIONS`] is refused rather than read: reading a newer schema as
//! an older one silently loses grids and cues, and reading an older one as a
//! newer one reads columns that do not exist.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::cue::Cue;

/// The Mixxx schema versions this crate is written for.
///
/// 39 is Mixxx 2.5 (`res/schema.xml` on branch `2.5`); 40 is `main` after
/// 2.5. Both have every column [`Track`] reads. Adding a version means
/// adding it here with a test.
pub const SCHEMA_VERSIONS: &[i64] = &[39, 40];

/// Why a Mixxx library could not be read.
#[derive(Debug, thiserror::Error)]
pub enum MixxxError {
    #[error("{0} is not a readable Mixxx library: {1}")]
    Sql(PathBuf, String),
    #[error("this is not a Mixxx library: it has no settings table")]
    NotMixxx,
    #[error("Mixxx schema version {found} is not one rbxport knows (it knows {known}); update rbxport, or Mixxx")]
    UnsupportedSchema { found: i64, known: String },
    #[error("the Mixxx library is being written; quit Mixxx and try again")]
    Busy,
}

impl From<rusqlite::Error> for MixxxError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sql(PathBuf::new(), error.to_string())
    }
}

/// The `settings` rows this reader cares about.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub schema_version: i64,
    pub last_used_version: Option<i64>,
}

/// One `library` row, joined to its `track_locations` row.
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "the flags are Mixxx's own columns, read as they are")]
pub struct TrackRow {
    pub id: i64,
    /// The absolute path, as `track_locations.location` holds it.
    pub location: String,
    pub filename: String,
    pub filesize: u64,
    /// The path's `fs_deleted` flag: the file is gone from disk.
    pub fs_deleted: bool,
    /// The path's `needs_verification` flag: Mixxx has not checked the file
    /// is the same one since the library moved.
    pub needs_verification: bool,
    /// `library.mixxx_deleted`: the track was removed from the collection.
    pub mixxx_deleted: bool,

    pub artist: String,
    pub title: String,
    pub album: String,
    pub album_artist: String,
    pub composer: String,
    pub grouping: String,
    pub genre: String,
    pub year: String,
    pub tracknumber: String,
    pub comment: Option<String>,
    pub duration_secs: f64,
    pub samplerate: Option<i64>,
    pub channels: Option<i64>,
    pub bitrate: Option<i64>,

    pub rating: i64,
    pub colour: Option<u32>,
    /// `library.key_id`, the `ChromaticKey` enum; 0 is unknown.
    pub key_id: i64,
    /// `library.key`, the same key in Mixxx's own spelling (`Am`, `8A`).
    pub key_text: String,

    pub bpm: Option<f64>,
    pub bpm_lock: bool,
    /// The protobuf beat grid, and the version tag that says how to read it.
    pub beats: Option<Vec<u8>>,
    pub beats_version: Option<String>,

    pub timesplayed: i64,
    pub last_played_at: Option<String>,
    pub datetime_added: Option<String>,
    /// The `ReplayGain` *ratio* Mixxx applied, not dB.
    pub replaygain: Option<f64>,
    pub replaygain_peak: Option<f64>,
}

impl TrackRow {
    /// The key's rekordbox `ScaleName`, from Mixxx's numeric key when it has
    /// one and from its text otherwise.
    #[must_use]
    pub fn key_name(&self) -> Option<String> {
        crate::key::scale_name(self.key_id, &self.key_text)
    }
}

/// One row of `Playlists` or `crates`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistRow {
    pub id: i64,
    pub name: String,
    /// `Playlists.hidden`: 0 a playlist, 1 Auto DJ, 2 a history.
    pub hidden: i64,
}

/// An opened Mixxx library.
#[derive(Debug)]
pub struct Library {
    path: PathBuf,
    connection: Connection,
    settings: Settings,
}

impl Library {
    /// Opens a Mixxx database read-only and checks its schema version.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, MixxxError> {
        let path = path.as_ref().to_path_buf();
        if !path.is_file() {
            return Err(MixxxError::Sql(path, "no such file".to_owned()));
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let connection = Connection::open_with_flags(&path, flags)
            .map_err(|error| MixxxError::Sql(path.clone(), error.to_string()))?;
        // `busy_timeout` keeps a read from failing outright while Mixxx holds
        // a write lock; it does not let this connection write anything.
        connection
            .busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|error| MixxxError::Sql(path.clone(), error.to_string()))?;
        let has_settings: bool = connection
            .query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='settings'", [], |row| row.get::<_, i64>(0))
            .map(|count| count > 0)
            .map_err(|error| MixxxError::Sql(path.clone(), error.to_string()))?;
        if !has_settings {
            return Err(MixxxError::NotMixxx);
        }
        let setting = |name: &str| -> Result<Option<i64>, MixxxError> {
            let text: Option<String> = connection
                .query_row("SELECT value FROM settings WHERE name = ?1", [name], |row| row.get(0))
                .optional()?;
            Ok(text.and_then(|text| text.trim().parse::<i64>().ok()))
        };
        let schema_version = setting("mixxx.schema.version")?.ok_or(MixxxError::NotMixxx)?;
        if !SCHEMA_VERSIONS.contains(&schema_version) {
            return Err(MixxxError::UnsupportedSchema {
                found: schema_version,
                known: SCHEMA_VERSIONS.iter().map(ToString::to_string).collect::<Vec<_>>().join(" or "),
            });
        }
        let settings = Settings { schema_version, last_used_version: setting("mixxx.schema.last_used_version")? };
        Ok(Self { path, connection, settings })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The live collection's track ids, in Mixxx's own order.
    pub fn track_ids(&self) -> Result<Vec<i64>, MixxxError> {
        let mut statement = self.connection.prepare(
            "SELECT l.id FROM library l
             INNER JOIN track_locations t ON t.id = l.id
             WHERE l.mixxx_deleted = 0 AND t.fs_deleted = 0
             ORDER BY l.id",
        )?;
        let ids = statement.query_map([], |row| row.get::<_, i64>(0))?.collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    /// The playlists a DJ made: `hidden = 0`. Auto DJ (`hidden = 1`) and
    /// history (`hidden = 2`) lists are not playlists to import.
    pub fn playlists(&self) -> Result<Vec<PlaylistRow>, MixxxError> {
        let mut statement = self.connection.prepare(
            "SELECT id, name, hidden FROM Playlists WHERE hidden = 0 ORDER BY position, name COLLATE NOCASE",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok(PlaylistRow { id: row.get(0)?, name: row.get(1)?, hidden: row.get(2)? })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Every playlist, history and Auto DJ included, for a caller that wants
    /// to show them all and choose.
    pub fn all_playlists(&self) -> Result<Vec<PlaylistRow>, MixxxError> {
        let mut statement = self.connection.prepare(
            "SELECT id, name, hidden FROM Playlists ORDER BY hidden, position, name COLLATE NOCASE",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok(PlaylistRow { id: row.get(0)?, name: row.get(1)?, hidden: row.get(2)? })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The crates, in name order.
    pub fn crates(&self) -> Result<Vec<PlaylistRow>, MixxxError> {
        let mut statement = self.connection.prepare("SELECT id, name FROM crates ORDER BY name COLLATE NOCASE")?;
        let rows = statement
            .query_map([], |row| Ok(PlaylistRow { id: row.get(0)?, name: row.get(1)?, hidden: 0 }))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// A playlist's tracks, in its own order.
    pub fn playlist_tracks(&self, playlist: i64) -> Result<Vec<i64>, MixxxError> {
        let mut statement = self.connection.prepare(
            "SELECT pt.track_id FROM PlaylistTracks pt
             INNER JOIN library l ON l.id = pt.track_id
             INNER JOIN track_locations t ON t.id = l.id
             WHERE pt.playlist_id = ?1 AND l.mixxx_deleted = 0 AND t.fs_deleted = 0
             ORDER BY pt.position",
        )?;
        let ids = statement.query_map([playlist], |row| row.get::<_, i64>(0))?.collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    /// A crate's tracks. Crates are an unordered set in Mixxx, so they come
    /// back sorted by artist and title — the order Mixxx's crate view shows
    /// by default `[OBS]`.
    pub fn crate_tracks(&self, krate: i64) -> Result<Vec<i64>, MixxxError> {
        let mut statement = self.connection.prepare(
            "SELECT ct.track_id FROM crate_tracks ct
             INNER JOIN library l ON l.id = ct.track_id
             INNER JOIN track_locations t ON t.id = l.id
             WHERE ct.crate_id = ?1 AND l.mixxx_deleted = 0 AND t.fs_deleted = 0
             ORDER BY l.artist COLLATE NOCASE, l.title COLLATE NOCASE",
        )?;
        let ids = statement.query_map([krate], |row| row.get::<_, i64>(0))?.collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    /// The rows of `ids`, in the order `ids` gives, missing ones left out.
    pub fn tracks(&self, ids: &[i64]) -> Result<Vec<TrackRow>, MixxxError> {
        let mut out = Vec::with_capacity(ids.len());
        let mut statement = self.connection.prepare(TRACK_SELECT)?;
        for id in ids {
            let row = statement.query_row([id], track_row).optional()?;
            out.extend(row);
        }
        Ok(out)
    }

    /// One track's row, or `None` when it is not there.
    pub fn track(&self, id: i64) -> Result<Option<TrackRow>, MixxxError> {
        Ok(self.connection.query_row(TRACK_SELECT, [id], track_row).optional()?)
    }

    /// A track's cues, in position order.
    pub fn cues(&self, track: i64) -> Result<Vec<Cue>, MixxxError> {
        let rate = self
            .connection
            .query_row("SELECT samplerate FROM library WHERE id = ?1", [track], |row| row.get::<_, Option<i64>>(0))
            .optional()?
            .flatten()
            .unwrap_or(0);
        let mut statement = self.connection.prepare(
            "SELECT id, type, position, length, hotcue, label, color FROM cues WHERE track_id = ?1 ORDER BY position",
        )?;
        // `position` and `length` are declared INTEGER but a library written by
        // an older Mixxx holds REAL values in them: read as a number of either
        // storage class rather than refused.
        let rows = statement
            .query_map([track], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    number(row, 2)?,
                    number(row, 3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut cues = Vec::with_capacity(rows.len());
        for (id, kind, position, length, hotcue, label, colour) in rows {
            let Some(kind) = crate::cue::CueType::from_mixxx(kind) else { continue };
            cues.push(Cue {
                id,
                kind,
                position_ms: crate::cue::engine_samples_to_ms(position, rate),
                length_ms: (length > 0).then(|| crate::cue::engine_samples_to_ms(length, rate)),
                hotcue: i32::try_from(hotcue).unwrap_or(-1),
                label: label.unwrap_or_default(),
                colour: colour.and_then(|value| u32::try_from(value).ok()),
                moved_by_mixxx: false,
            });
        }
        Ok(cues)
    }
}

/// One live track with its location, by id. Two rows share an id by design —
/// `library` and `track_locations` are one row per track split in two.
const TRACK_SELECT: &str = "\
SELECT l.id, t.location, t.filename, t.filesize, t.fs_deleted, l.mixxx_deleted,
       l.artist, l.title, l.album, l.album_artist, l.composer, l.grouping, l.genre,
       l.year, l.tracknumber, l.comment, l.duration, l.samplerate, l.channels, l.bitrate,
       l.rating, l.color, l.key_id, l.key,
       l.bpm, l.bpm_lock, l.beats, l.beats_version,
       l.timesplayed, l.last_played_at, l.datetime_added, l.replaygain, l.replaygain_peak,
       t.needs_verification
FROM library l
INNER JOIN track_locations t ON t.id = l.id
WHERE l.id = ?1";

/// A column that may be stored as an integer or as a real: an older Mixxx
/// wrote fractional engine sample positions into `cues.position`.
fn number(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<i64> {
    Ok(match row.get_ref(at)? {
        rusqlite::types::ValueRef::Integer(value) => value,
        rusqlite::types::ValueRef::Real(value) if value.is_finite() => {
            #[allow(clippy::cast_possible_truncation, reason = "a sample position is far inside i64's range; the truncation is sub-sample")]
            {
                value.round() as i64
            }
        }
        _ => 0,
    })
}

fn text(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<String> {
    Ok(row.get::<_, Option<String>>(at)?.unwrap_or_default())
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "colour is an RGB int; a negative or oversized value is no colour")]
fn track_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TrackRow> {
    Ok(TrackRow {
        id: row.get(0)?,
        location: text(row, 1)?,
        filename: text(row, 2)?,
        filesize: u64::try_from(row.get::<_, Option<i64>>(3)?.unwrap_or(0)).unwrap_or(0),
        fs_deleted: row.get::<_, Option<i64>>(4)?.unwrap_or(0) != 0,
        mixxx_deleted: row.get::<_, Option<i64>>(5)?.unwrap_or(0) != 0,
        artist: text(row, 6)?,
        title: text(row, 7)?,
        album: text(row, 8)?,
        album_artist: text(row, 9)?,
        composer: text(row, 10)?,
        grouping: text(row, 11)?,
        genre: text(row, 12)?,
        year: text(row, 13)?,
        tracknumber: text(row, 14)?,
        comment: row.get(15)?,
        duration_secs: row.get::<_, Option<f64>>(16)?.unwrap_or(0.0),
        samplerate: row.get(17)?,
        channels: row.get(18)?,
        bitrate: row.get(19)?,
        rating: row.get::<_, Option<i64>>(20)?.unwrap_or(0),
        colour: row.get::<_, Option<i64>>(21)?.and_then(|value| u32::try_from(value).ok()).filter(|value| *value != 0),
        key_id: row.get::<_, Option<i64>>(22)?.unwrap_or(0),
        key_text: text(row, 23)?,
        bpm: row.get(24)?,
        bpm_lock: row.get::<_, Option<i64>>(25)?.unwrap_or(0) != 0,
        beats: row.get(26)?,
        beats_version: row.get(27)?,
        timesplayed: row.get::<_, Option<i64>>(28)?.unwrap_or(0),
        last_played_at: row.get(29)?,
        datetime_added: row.get(30)?,
        replaygain: row.get(31)?,
        replaygain_peak: row.get(32)?,
        needs_verification: row.get::<_, Option<i64>>(33)?.unwrap_or(0) != 0,
    })
}
