//! A Mixxx library built from scratch, for the tests.
//!
//! A crate of its own rather than a module behind `#[cfg(test)]`, because more
//! than `rbl-mixxx`'s tests want one: an export that writes a Mixxx list to a
//! stick is tested against a Mixxx library from `rbxport`. It is nobody's
//! dependency but a `[dev-dependencies]`, so no release build carries it.
//!
//! The tables and columns are Mixxx 2.5's (`res/schema.xml` on branch `2.5`),
//! cut down to the ones an import reads but with their real types, so a query
//! that would fail against a real library fails here too. What it cannot
//! reproduce is a real Mixxx writing it: the fixture is a plain SQLite file
//! this crate made, which is enough to test the reading and mapping and not
//! enough to claim Mixxx compatibility. That claim is a human check with Mixxx
//! itself (see `docs/plans/mixxx-interop.md`, phase 5).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::cast_precision_loss, clippy::map_unwrap_or)]

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

/// The schema version the fixture claims, by default 39 (Mixxx 2.5).
pub const SCHEMA_VERSION: i64 = 39;

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub db: PathBuf,
}

impl Default for Fixture {
    fn default() -> Self {
        Self::new()
    }
}

impl Fixture {
    /// An empty library at the current schema version.
    pub fn new() -> Self {
        Self::with_schema(SCHEMA_VERSION)
    }

    pub fn with_schema(version: i64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("mixxxdb.sqlite");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute(
            "INSERT INTO settings (name, value) VALUES ('mixxx.schema.version', ?1), ('mixxx.schema.last_used_version', ?1)",
            [version.to_string()],
        )
        .unwrap();
        drop(conn);
        Self { dir, db }
    }

    pub fn conn(&self) -> Connection {
        Connection::open(&self.db).unwrap()
    }

    /// A track whose file exists, one second long, 44.1 kHz stereo.
    pub fn add_track(&self, title: &str, artist: &str) -> i64 {
        let file = self.dir.path().join(format!("{title}.wav"));
        write_wav(&file, 44_100, 2, 1);
        self.add_track_at(title, artist, &file, 44_100, 2)
    }

    pub fn add_track_at(&self, title: &str, artist: &str, file: &Path, samplerate: i64, channels: i64) -> i64 {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO track_locations (location, filename, directory, filesize, fs_deleted, needs_verification)
             VALUES (?1, ?2, ?3, 1, 0, 0)",
            params![
                file.to_string_lossy(),
                file.file_name().unwrap().to_string_lossy(),
                file.parent().unwrap().to_string_lossy()
            ],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        let duration = file.metadata().map(|meta| meta.len()).unwrap_or(0) as f64 / (4.0 * samplerate as f64);
        conn.execute(
            "INSERT INTO library (id, artist, title, album, year, genre, tracknumber, location, comment, duration,
                                  bitrate, samplerate, bpm, channels, datetime_added, mixxx_deleted, timesplayed,
                                  rating, key, key_id, color)
             VALUES (?1, ?2, ?3, 'Album', '2024', 'Electronic', '3', ?1, 'a comment', ?4, 320, ?5, 128.0, ?6,
                     '2024-01-01 00:00:00', 0, 0, 0, 'Am', 22, NULL)",
            params![id, artist, title, duration, samplerate, channels],
        )
        .unwrap();
        id
    }

    /// A hot cue at `position_ms` on the pad `slot` (0 for A).
    pub fn add_hot_cue(&self, track: i64, slot: i64, position_ms: u32, label: &str, colour: u32) {
        let samplerate = self.samplerate_of(track);
        let position = rbl_mixxx::ms_to_engine_samples(position_ms, samplerate);
        self.conn()
            .execute(
                "INSERT INTO cues (track_id, type, position, length, hotcue, label, color) VALUES (?1, 1, ?2, 0, ?3, ?4, ?5)",
                params![track, position, slot, label, colour],
            )
            .unwrap();
    }

    /// A saved loop: a cue with a length, in milliseconds.
    pub fn add_loop(&self, track: i64, position_ms: u32, length_ms: u32) {
        let samplerate = self.samplerate_of(track);
        self.conn()
            .execute(
                "INSERT INTO cues (track_id, type, position, length, hotcue, label, color) VALUES (?1, 4, ?2, ?3, -1, '', 0)",
                params![
                    track,
                    rbl_mixxx::ms_to_engine_samples(position_ms, samplerate),
                    rbl_mixxx::ms_to_engine_samples(length_ms, samplerate)
                ],
            )
            .unwrap();
    }

    /// A constant-tempo grid whose first beat is at `anchor_ms`.
    pub fn set_beat_grid(&self, track: i64, anchor_ms: u32, bpm: f64) {
        let samplerate = self.samplerate_of(track);
        let frames = i64::from(anchor_ms) * samplerate / 1000;
        let bytes = beat_grid_bytes(i32::try_from(frames).unwrap(), bpm);
        self.conn()
            .execute(
                "UPDATE library SET beats = ?2, beats_version = 'BeatGrid-2.0', beats_sub_version = 'rounding=V4', bpm = ?3 WHERE id = ?1",
                params![track, bytes, bpm],
            )
            .unwrap();
    }

    pub fn add_playlist(&self, name: &str, position: i64, hidden: i64, tracks: &[i64]) -> i64 {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO Playlists (name, position, hidden, date_created, date_modified) VALUES (?1, ?2, ?3, '2024-01-01', '2024-01-01')",
            params![name, position, hidden],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        for (at, track) in tracks.iter().enumerate() {
            conn.execute(
                "INSERT INTO PlaylistTracks (playlist_id, track_id, position) VALUES (?1, ?2, ?3)",
                params![id, track, i64::try_from(at).unwrap()],
            )
            .unwrap();
        }
        id
    }

    #[allow(dead_code, reason = "used by the reading tests")]
    pub fn add_crate(&self, name: &str, tracks: &[i64]) -> i64 {
        let conn = self.conn();
        conn.execute("INSERT INTO crates (name, count, show, locked, autodj_source) VALUES (?1, ?2, 1, 0, 0)", params![name, i64::try_from(tracks.len()).unwrap()])
            .unwrap();
        let id = conn.last_insert_rowid();
        for track in tracks {
            conn.execute("INSERT INTO crate_tracks (crate_id, track_id) VALUES (?1, ?2)", params![id, track]).unwrap();
        }
        id
    }

    fn samplerate_of(&self, track: i64) -> i64 {
        self.conn()
            .query_row("SELECT samplerate FROM library WHERE id = ?1", [track], |row| row.get(0))
            .unwrap()
    }
}

/// A 16-bit WAV containing `seconds` of silence, so `import_file` has a file
/// it can read and tag.
pub fn write_wav(path: &Path, rate: u32, channels: u16, seconds: u32) {
    let data_len = rate * u32::from(channels) * 2 * seconds;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.resize(44 + data_len as usize, 0);
    std::fs::write(path, out).unwrap();
}

/// `track::io::BeatGrid` bytes: `first_beat { frame_position }`, `bpm { bpm }`.
pub fn beat_grid_bytes(first_beat_frame: i32, bpm: f64) -> Vec<u8> {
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
    fn length_delimited(field: u32, body: &[u8], out: &mut Vec<u8>) {
        varint(u64::from(field) << 3 | 2, out);
        varint(u64::try_from(body.len()).unwrap(), out);
        out.extend_from_slice(body);
    }
    let mut beat = vec![0x08];
    // A negative frame position is sign-extended, as protobuf int32 is.
    varint(u64::from(u32::from_ne_bytes(first_beat_frame.to_ne_bytes())), &mut beat);
    let mut tempo = vec![0x09];
    tempo.extend_from_slice(&bpm.to_le_bytes());
    let mut out = Vec::new();
    length_delimited(1, &beat, &mut out);
    length_delimited(2, &tempo, &mut out);
    out
}

const SCHEMA: &str = "
CREATE TABLE settings (name TEXT PRIMARY KEY, value TEXT, locked INTEGER DEFAULT 0, hidden INTEGER DEFAULT 0);
CREATE TABLE track_locations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    location VARCHAR(512) UNIQUE,
    filename VARCHAR(512),
    directory VARCHAR(512),
    filesize INTEGER,
    fs_deleted INTEGER,
    needs_verification INTEGER
);
CREATE TABLE library (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    artist VARCHAR(64),
    title VARCHAR(64),
    album VARCHAR(64),
    year VARCHAR(16),
    genre VARCHAR(64),
    tracknumber VARCHAR(3),
    location INTEGER,
    comment VARCHAR(256),
    url VARCHAR(256),
    duration FLOAT,
    bitrate INTEGER,
    samplerate INTEGER,
    cuepoint INTEGER,
    bpm FLOAT,
    wavesummaryhex BLOB DEFAULT NULL,
    channels INTEGER,
    datetime_added DATETIME,
    mixxx_deleted INTEGER DEFAULT 0,
    played INTEGER,
    header_parsed INTEGER,
    filetype VARCHAR(8),
    replaygain FLOAT,
    timesplayed INTEGER DEFAULT 0,
    rating INTEGER DEFAULT 0,
    key VARCHAR(8) DEFAULT '',
    beats BLOB DEFAULT NULL,
    beats_version TEXT DEFAULT NULL,
    composer VARCHAR(64) DEFAULT '',
    bpm_lock INTEGER DEFAULT 0,
    beats_sub_version TEXT DEFAULT NULL,
    keys BLOB DEFAULT NULL,
    keys_version TEXT DEFAULT NULL,
    keys_sub_version TEXT DEFAULT NULL,
    key_id INTEGER DEFAULT 0,
    grouping TEXT DEFAULT '',
    album_artist TEXT DEFAULT '',
    coverart_source INTEGER DEFAULT NULL,
    coverart_type INTEGER DEFAULT NULL,
    coverart_location TEXT DEFAULT NULL,
    coverart_color INTEGER DEFAULT NULL,
    coverart_digest BLOB DEFAULT NULL,
    coverart_hash INTEGER DEFAULT NULL,
    replaygain_peak REAL DEFAULT -1.0,
    tracktotal TEXT DEFAULT '',
    color INTEGER DEFAULT NULL,
    last_played_at DATETIME DEFAULT NULL
);
CREATE TABLE cues (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    track_id INTEGER,
    type INTEGER,
    position INTEGER,
    length INTEGER,
    hotcue INTEGER,
    label TEXT,
    color INTEGER
);
CREATE TABLE Playlists (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name VARCHAR(48),
    position INTEGER,
    hidden INTEGER DEFAULT 0,
    date_created DATETIME,
    date_modified DATETIME,
    locked INTEGER DEFAULT 0
);
CREATE TABLE PlaylistTracks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    playlist_id INTEGER,
    track_id INTEGER,
    position INTEGER,
    pl_datetime_added DATETIME
);
CREATE TABLE crates (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name VARCHAR(48),
    count INTEGER DEFAULT 0,
    show INTEGER DEFAULT 1,
    locked INTEGER DEFAULT 0,
    autodj_source INTEGER DEFAULT 0
);
CREATE TABLE crate_tracks (crate_id INTEGER, track_id INTEGER, UNIQUE(crate_id, track_id));
";
