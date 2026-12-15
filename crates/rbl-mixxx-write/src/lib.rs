//! Writing a chosen set of rbxport-side changes back to a Mixxx library.
//!
//! [`rbl_mixxx`] reads `mixxxdb.sqlite`; this crate is the other direction.
//! It touches only the fields a stage is allowed to write (play count, last
//! played, rating, cues, grid and gain), never Mixxx's analysis blobs or
//! waveforms, and never rbxport's `master.db`.
//!
//! A sync is a three-way merge per track and per field. The base is what the
//! sidecar under `<data dir>/rbxport/mixxx/<id>/state.json` last recorded as
//! shared, the mine is rbxport now, and the target is Mixxx now. Only a field
//! where rbxport differs from the base is a candidate; a field where Mixxx
//! changed too is a conflict, reported and never auto-resolved.
//!
//! Writing is guarded: Mixxx must not be running, the Mixxx schema must be one
//! this crate knows, and a timestamped copy of `mixxxdb.sqlite` is made before
//! the first row changes. Every write leaves a patch record under the library's
//! sidecar directory, which [`revert`] can put back while Mixxx is closed.

mod patch;
mod sidecar;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};

pub use patch::{Change, Conflict, CueValue, FieldKind, FieldValue, GridValue, Patch};
use sidecar::{Base, State, TrackState};

/// Why a writeback could not be prepared or applied.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Refused for a reason the person can act on.
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Mixxx(#[from] rbl_mixxx::MixxxError),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn refused(message: impl Into<String>) -> Error {
    Error::Refused(message.into())
}

/// Which writeback stages the caller asked for. Each has its own preference
/// in the app; a stage that is off leaves both sides and the sidecar alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools, reason = "one bool per opt-in writeback stage")]
pub struct Stages {
    pub play_counts: bool,
    pub ratings: bool,
    pub cues: bool,
    pub grid: bool,
    pub gain: bool,
}

impl Stages {
    /// Every stage, which is what a direct library caller and the tests get.
    #[must_use]
    pub fn all() -> Self {
        Self { play_counts: true, ratings: true, cues: true, grid: true, gain: true }
    }
}

/// Where the sidecars live when the caller names no directory.
///
/// `<data dir>/rbxport/mixxx`, or `$RBXPORT_STATE_DIR/mixxx` when that test
/// isolation variable is set, so a test run never touches the installed app's
/// sidecar.
#[must_use]
pub fn default_state_root() -> PathBuf {
    if let Some(chosen) = std::env::var_os("RBXPORT_STATE_DIR").filter(|value| !value.is_empty()) {
        return PathBuf::from(chosen).join("mixxx");
    }
    dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("rbxport/mixxx")
}

/// The canonical form of a Mixxx database path, as the sidecar records it.
fn canonical_path(mixxx_db: &Path) -> String {
    std::fs::canonicalize(mixxx_db)
        .unwrap_or_else(|_| mixxx_db.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// The directory of one Mixxx library's sidecar and patches.
///
/// The directory name is a digest of the canonical database path, so two
/// libraries on the same machine never share a merge base.
#[must_use]
pub fn library_dir(state_root: &Path, mixxx_db: &Path) -> PathBuf {
    let digest = blake3::hash(canonical_path(mixxx_db).as_bytes()).to_hex();
    state_root.join(digest.as_str())
}

/// True when a Mixxx process is running.
///
/// Mixxx holds no lock file, so the check is the process list. Writing its
/// SQLite database under a running Mixxx would race its in-memory state and
/// its next write.
#[must_use]
pub fn mixxx_running() -> bool {
    process_running(is_mixxx_process)
}

fn process_running(matches: impl Fn(&str) -> bool) -> bool {
    use sysinfo::{ProcessRefreshKind, RefreshKind, System};
    let sys = System::new_with_specifics(
        RefreshKind::new().with_processes(ProcessRefreshKind::new()),
    );
    sys.processes().values().any(|p| matches(&p.name().to_string_lossy().to_ascii_lowercase()))
}

/// Mixxx's process name, as the process list spells it.
fn is_mixxx_process(name: &str) -> bool {
    name == "mixxx" || name == "mixxx.exe"
}

/// The eight cue colours rbxport's import maps Mixxx RGB onto. The same order
/// `rbl_db::importer::colour_id_of_rgb` uses (Pink, Red, Orange, Yellow,
/// Green, Aqua, Blue, Purple); id 0 is "no colour".
const CUE_COLOURS: [[u8; 3]; 8] = [
    [0xF7, 0x70, 0xC0],
    [0xF2, 0x3F, 0x2C],
    [0xF5, 0x9F, 0x2C],
    [0xF2, 0xD0, 0x2C],
    [0x3F, 0xC0, 0x40],
    [0x2C, 0xC0, 0xC0],
    [0x3F, 0x70, 0xF2],
    [0xA0, 0x40, 0xC0],
];

/// The palette id 1..=8 nearest an `0xRRGGBB` value, or 0 for no colour.
#[must_use]
pub fn colour_id_of_rgb(rgb: u32) -> u8 {
    if rgb == 0 {
        return 0;
    }
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    let distance = |[cr, cg, cb]: [u8; 3]| {
        let d = |x: u32, y: u32| i64::from(x) - i64::from(y);
        d(r, u32::from(cr)).pow(2) + d(g, u32::from(cg)).pow(2) + d(b, u32::from(cb)).pow(2)
    };
    CUE_COLOURS
        .iter()
        .enumerate()
        .min_by_key(|(_, rgb)| distance(**rgb))
        .and_then(|(index, _)| u8::try_from(index + 1).ok())
        .unwrap_or(0)
}

/// The `0xRRGGBB` for a palette id 1..=8, or none for 0.
#[must_use]
pub fn colour_rgb(id: u8) -> Option<u32> {
    if id == 0 {
        return None;
    }
    let [r, g, b] = *CUE_COLOURS.get(usize::from(id - 1))?;
    Some(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b))
}

/// One track of a Mixxx library's cues, canonicalised for comparison.
#[must_use]
pub fn cues_from_mixxx(cues: &[rbl_mixxx::Cue], _samplerate: i64) -> Vec<CueValue> {
    let mut out: Vec<CueValue> = cues
        .iter()
        .filter_map(|cue| {
            let kind = match cue.kind {
                rbl_mixxx::CueType::HotCue => 1,
                rbl_mixxx::CueType::MainCue => 2,
                rbl_mixxx::CueType::Loop => 4,
                _ => return None,
            };
            let hotcue = if kind == 1 && cue.hotcue >= 0 { i64::from(cue.hotcue) } else { -1 };
            let length_ms = cue.length_ms.filter(|length| *length > 0).map_or(0, i64::from);
            let colour = cue.colour.map_or(0, colour_id_of_rgb);
            Some(CueValue {
                kind,
                position_ms: i64::from(cue.position_ms),
                length_ms,
                hotcue,
                label: cue.label.trim().to_owned(),
                colour,
            })
        })
        .collect();
    sort_cues(&mut out);
    out
}

fn sort_cues(cues: &mut [CueValue]) {
    cues.sort_by(|a, b| {
        (a.kind, a.hotcue, a.position_ms, a.length_ms, a.label.as_str(), a.colour)
            .cmp(&(b.kind, b.hotcue, b.position_ms, b.length_ms, b.label.as_str(), b.colour))
    });
}

/// A Mixxx track's grid, canonicalised on Mixxx's timeline (milliseconds).
#[must_use]
pub fn grid_from_mixxx(row: &rbl_mixxx::TrackRow) -> Option<GridValue> {
    let rate = row.samplerate.filter(|rate| *rate > 0)?;
    let version = row.beats_version.as_deref()?;
    let grid = rbl_mixxx::decode_grid(version, row.beats.as_deref()?)?;
    match grid {
        rbl_mixxx::Grid::Constant(grid) => {
            let bpm_x100 = bpm_x100(grid.bpm)?;
            Some(GridValue {
                anchor_ms: rbl_mixxx::time_of(grid.first_beat_frame, rate),
                bpm_x100,
                beats_ms: Vec::new(),
            })
        }
        rbl_mixxx::Grid::Variable(map) => {
            let times: Vec<u32> = map.beats.iter().map(|frames| rbl_mixxx::time_of(*frames, rate)).collect();
            canonical_grid(&times, None)
        }
    }
}

/// A Mixxx track's replay gain ratio, when it has one.
#[must_use]
pub fn gain_of_mixxx(row: &rbl_mixxx::TrackRow) -> Option<f64> {
    row.replaygain.filter(|ratio| ratio.is_finite() && *ratio > 0.0)
}

fn bpm_x100(bpm: f64) -> Option<u32> {
    if !bpm.is_finite() || bpm <= 0.0 {
        return None;
    }
    let value = (bpm * 100.0).round();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "checked finite and positive, clamped into u32")]
    let value = value.clamp(0.0, f64::from(u32::MAX)) as u32;
    (value > 0).then_some(value)
}

/// Canonicalise beat times (milliseconds) into a grid value.
///
/// A single beat, or a uniformly spaced list with a known tempo, is a
/// constant grid; anything else is a `BeatMap` with all its times. `tempo_x100`
/// is the tempo rbxport's `PQTZ` states, when it has one.
#[must_use]
pub fn canonical_grid(times: &[u32], tempo_x100: Option<u32>) -> Option<GridValue> {
    let mut increasing: Vec<u32> = Vec::with_capacity(times.len());
    for &time in times {
        if increasing.last().is_none_or(|last| time > *last) {
            increasing.push(time);
        }
    }
    let first = *increasing.first()?;
    if increasing.len() == 1 {
        let tempo = tempo_x100?;
        return (tempo > 0).then_some(GridValue { anchor_ms: first, bpm_x100: tempo, beats_ms: Vec::new() });
    }
    let intervals: Vec<u32> = increasing.windows(2).map(|pair| pair[1].saturating_sub(pair[0])).collect();
    let min = *intervals.iter().min()?;
    let max = *intervals.iter().max()?;
    let average_ms = f64::from(increasing[increasing.len() - 1] - first) / f64::from(u32::try_from(intervals.len()).ok()?);
    if average_ms <= 0.0 {
        return None;
    }
    let average_bpm = bpm_x100(60_000.0 / average_ms)?;
    if max.saturating_sub(min) <= 1 {
        let tempo = tempo_x100.filter(|tempo| *tempo > 0).unwrap_or(average_bpm);
        return Some(GridValue { anchor_ms: first, bpm_x100: tempo, beats_ms: Vec::new() });
    }
    Some(GridValue { anchor_ms: first, bpm_x100: average_bpm, beats_ms: increasing })
}

/// One rbxport track, as the merge reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct RbxportTrack {
    pub content_id: String,
    pub path: String,
    pub play_count: i64,
    pub last_played_at: Option<String>,
    pub rating: i64,
    pub cues: Vec<CueValue>,
    pub grid: Option<GridValue>,
    pub gain: Option<f64>,
}

/// One track an import just brought over, for recording the merge base.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportRecord {
    pub mixxx_id: i64,
    pub content_id: String,
    pub path: String,
    pub filesize: u64,
    pub samplerate: Option<i64>,
    /// The value both sides agree on after the import.
    pub play_count: i64,
    pub last_played_at: Option<String>,
    pub rating: i64,
    pub cues: Vec<CueValue>,
    pub grid: Option<GridValue>,
    pub gain: Option<f64>,
}

/// What a sync would do, before anything is written.
#[derive(Debug, Clone)]
pub struct Preview {
    /// The canonical Mixxx database path.
    pub library: String,
    /// The Mixxx schema version read.
    pub schema: i64,
    /// Whether Mixxx is running now; [`apply`] refuses while it is.
    pub mixxx_running: bool,
    /// Fields rbxport changed since the base that Mixxx has not changed.
    pub changes: Vec<Change>,
    /// Fields both sides changed differently.
    pub conflicts: Vec<Conflict>,
    /// Tracks or fields left out, each with a reason.
    pub skipped: Vec<String>,
    /// Tracks seen for the first time: recorded as a baseline, not written.
    pub new_baselines: usize,
    /// Fields only Mixxx changed since the base; nothing is written for them.
    pub mixxx_changes: usize,
    /// The sidecar state after applying this preview (baselines and
    /// convergences included).
    pub(crate) state: State,
}

/// Records the merge base for tracks an import just brought over.
///
/// An existing sidecar entry for the same Mixxx track keeps its base when the
/// identity still matches; a changed path or content id starts a new baseline
/// rather than carrying the old base to a different track.
pub fn record_import(
    state_root: &Path,
    mixxx_db: &Path,
    schema: i64,
    records: &[ImportRecord],
) -> Result<()> {
    let dir = library_dir(state_root, mixxx_db);
    let mut state = State::load(&dir)?;
    state.library = canonical_path(mixxx_db);
    state.schema = schema;
    for record in records {
        let fresh_entry = TrackState {
            mixxx_id: record.mixxx_id,
            content_id: record.content_id.clone(),
            path: record.path.clone(),
            filesize: record.filesize,
            samplerate: record.samplerate,
            base: Base {
                play_count: record.play_count,
                last_played_at: record.last_played_at.clone(),
                rating: Some(record.rating),
                cues: Some(record.cues.clone()),
                grid: record.grid.clone(),
                grid_known: true,
                gain: record.gain,
                gain_known: true,
            },
        };
        match state.find_mut(record.mixxx_id) {
            Some(existing)
                if existing.content_id == record.content_id && existing.path == record.path =>
            {
                existing.filesize = record.filesize;
                existing.samplerate = record.samplerate;
            }
            Some(existing) => {
                *existing = fresh_entry;
            }
            None => state.tracks.push(fresh_entry),
        }
    }
    state.tracks.sort_by_key(|track| track.mixxx_id);
    state.save(&dir)
}

/// The patch records this crate wrote for a Mixxx library, oldest first.
pub fn patches(state_root: &Path, mixxx_db: &Path) -> Result<Vec<Patch>> {
    patch::list(&library_dir(state_root, mixxx_db))
}

/// Works out what a writeback would change, reading both libraries and the
/// sidecar but writing nothing.
pub fn preview(state_root: &Path, mixxx_db: &Path, rbxport: &[RbxportTrack]) -> Result<Preview> {
    preview_with(state_root, mixxx_db, rbxport, mixxx_running())
}

fn preview_with(
    state_root: &Path,
    mixxx_db: &Path,
    rbxport: &[RbxportTrack],
    running: bool,
) -> Result<Preview> {
    preview_with_stages(state_root, mixxx_db, rbxport, Stages::all(), running)
}

/// Like [`preview`], with only the requested stages considered.
#[allow(clippy::too_many_lines, reason = "one pass over each field, kept together so the merge order is visible")]
pub fn preview_with_stages(
    state_root: &Path,
    mixxx_db: &Path,
    rbxport: &[RbxportTrack],
    stages: Stages,
    running: bool,
) -> Result<Preview> {
    let library = rbl_mixxx::Library::open(mixxx_db)?;
    let schema = library.settings().schema_version;
    let dir = library_dir(state_root, mixxx_db);
    let mut state = State::load(&dir)?;
    state.library = canonical_path(mixxx_db);
    state.schema = schema;

    let ids = library.track_ids()?;
    let mut mixxx_tracks = library.tracks(&ids)?;
    mixxx_tracks.sort_by_key(|track| track.id);

    let mut by_path: HashMap<&str, &RbxportTrack> = HashMap::with_capacity(rbxport.len());
    for track in rbxport {
        by_path.entry(track.path.as_str()).or_insert(track);
    }

    let mut changes = Vec::new();
    let mut conflicts = Vec::new();
    let mut skipped = Vec::new();
    let mut mixxx_changes = 0_usize;
    let mut new_baselines = 0_usize;
    let mut seen: HashSet<i64> = HashSet::with_capacity(ids.len());

    for row in &mixxx_tracks {
        let Some(mine) = by_path.get(row.location.as_str()) else {
            continue;
        };
        let label = track_label(&row.artist, &row.title);
        if row.needs_verification {
            skipped.push(format!("{label}: Mixxx has not verified the file"));
            seen.insert(row.id);
            continue;
        }
        let existing = state.find(row.id).cloned();
        match existing {
            None => {
                state.tracks.push(TrackState {
                    mixxx_id: row.id,
                    content_id: mine.content_id.clone(),
                    path: row.location.clone(),
                    filesize: row.filesize,
                    samplerate: row.samplerate,
                    base: Base {
                        play_count: mine.play_count,
                        last_played_at: mine.last_played_at.clone(),
                        rating: Some(mine.rating),
                        cues: Some(mine.cues.clone()),
                        grid: mine.grid.clone(),
                        grid_known: true,
                        gain: mine.gain,
                        gain_known: true,
                    },
                });
                new_baselines += 1;
                seen.insert(row.id);
                continue;
            }
            Some(entry) => {
                if entry.content_id != mine.content_id
                    || entry.path != row.location
                    || entry.filesize != row.filesize
                    || entry.samplerate != row.samplerate
                {
                    skipped.push(format!("{label}: the track changed since the last sync"));
                    seen.insert(row.id);
                    continue;
                }
            }
        }
        seen.insert(row.id);

        let target_rating = row.rating;
        let target_gain = gain_of_mixxx(row);
        let target_grid = grid_from_mixxx(row);
        let target_cues = if stages.cues {
            cues_from_mixxx(&library.cues(row.id)?, row.samplerate.unwrap_or(0))
        } else {
            Vec::new()
        };

        let Some(entry) = state.find_mut(row.id) else { continue; };

        if stages.play_counts {
            let (base, mine_count, target) = (entry.base.play_count, mine.play_count, row.timesplayed);
            match merge(&base, &mine_count, &target) {
                Merged::Same { advance_base } => {
                    if advance_base {
                        entry.base.play_count = mine_count;
                    }
                }
                Merged::Theirs => mixxx_changes += 1,
                Merged::Mine => changes.push(Change {
                    mixxx_id: row.id,
                    content_id: mine.content_id.clone(),
                    label: label.clone(),
                    from: FieldValue::PlayCount(target),
                    to: FieldValue::PlayCount(mine_count),
                }),
                Merged::Both => conflicts.push(Conflict {
                    mixxx_id: row.id,
                    content_id: mine.content_id.clone(),
                    label: label.clone(),
                    base: FieldValue::PlayCount(base),
                    mine: FieldValue::PlayCount(mine_count),
                    target: FieldValue::PlayCount(target),
                }),
            }

            // Last played is only written when rbxport knows one: a track with
            // no History row in rbxport has nothing to say about it, and
            // "nothing" must not clear a date Mixxx holds.
            if let Some(mine_at) = mine.last_played_at.as_deref() {
                let base = entry.base.last_played_at.as_deref();
                let target = row.last_played_at.as_deref();
                if target == Some(mine_at) {
                    if base != Some(mine_at) {
                        entry.base.last_played_at = Some(mine_at.to_owned());
                    }
                } else if base == Some(mine_at) {
                    mixxx_changes += 1;
                } else if base == target {
                    changes.push(Change {
                        mixxx_id: row.id,
                        content_id: mine.content_id.clone(),
                        label: label.clone(),
                        from: FieldValue::LastPlayed(target.map(str::to_owned)),
                        to: FieldValue::LastPlayed(Some(mine_at.to_owned())),
                    });
                } else {
                    conflicts.push(Conflict {
                        mixxx_id: row.id,
                        content_id: mine.content_id.clone(),
                        label: label.clone(),
                        base: FieldValue::LastPlayed(base.map(str::to_owned)),
                        mine: FieldValue::LastPlayed(Some(mine_at.to_owned())),
                        target: FieldValue::LastPlayed(target.map(str::to_owned)),
                    });
                }
            }
        }

        if stages.ratings {
            merge_field(
                &mut entry.base.rating,
                &mine.rating,
                &target_rating,
                |value| FieldValue::Rating(*value),
                row.id,
                &mine.content_id,
                &label,
                &mut changes,
                &mut conflicts,
                &mut mixxx_changes,
            );
        }
        if stages.cues {
            merge_field(
                &mut entry.base.cues,
                &mine.cues,
                &target_cues,
                |value| FieldValue::Cues(value.clone()),
                row.id,
                &mine.content_id,
                &label,
                &mut changes,
                &mut conflicts,
                &mut mixxx_changes,
            );
        }
        if stages.grid {
            if !entry.base.grid_known && entry.base.grid.is_none() {
                entry.base.grid.clone_from(&target_grid);
                entry.base.grid_known = true;
            } else {
                let mut base = Some(entry.base.grid.clone());
                let mine_grid = mine.grid.clone();
                merge_field(
                    &mut base,
                    &mine_grid,
                    &target_grid,
                    |value| FieldValue::Grid(value.clone()),
                    row.id,
                    &mine.content_id,
                    &label,
                    &mut changes,
                    &mut conflicts,
                    &mut mixxx_changes,
                );
                entry.base.grid = base.flatten();
            }
        }
        if stages.gain {
            if !entry.base.gain_known && entry.base.gain.is_none() {
                entry.base.gain = target_gain;
                entry.base.gain_known = true;
            } else {
                let mut base = Some(entry.base.gain);
                merge_field(
                    &mut base,
                    &mine.gain,
                    &target_gain,
                    |value| FieldValue::Gain(*value),
                    row.id,
                    &mine.content_id,
                    &label,
                    &mut changes,
                    &mut conflicts,
                    &mut mixxx_changes,
                );
                if let Some(value) = base {
                    entry.base.gain = value;
                }
            }
        }
    }

    let live: HashSet<i64> = ids.iter().copied().collect();
    let gone: Vec<String> = state
        .tracks
        .iter()
        .filter(|entry| !seen.contains(&entry.mixxx_id))
        .map(|entry| {
            if live.contains(&entry.mixxx_id) {
                format!("Mixxx track {} is no longer in the rbxport library", entry.mixxx_id)
            } else {
                format!("Mixxx track {} is no longer in the Mixxx library", entry.mixxx_id)
            }
        })
        .collect();
    skipped.extend(gone);

    state.tracks.sort_by_key(|track| track.mixxx_id);
    Ok(Preview {
        library: canonical_path(mixxx_db),
        schema,
        mixxx_running: running,
        changes,
        conflicts,
        skipped,
        new_baselines,
        mixxx_changes,
        state,
    })
}

#[allow(clippy::too_many_arguments, reason = "the merge context and output sinks are explicit")]
fn merge_field<T: Clone + PartialEq>(
    base: &mut Option<T>,
    mine: &T,
    target: &T,
    value_of: impl Fn(&T) -> FieldValue,
    mixxx_id: i64,
    content_id: &str,
    label: &str,
    changes: &mut Vec<Change>,
    conflicts: &mut Vec<Conflict>,
    mixxx_changes: &mut usize,
) {
    let Some(base_value) = base.clone() else {
        // A field that has no baseline yet records Mixxx's current value;
        // nothing is written in this preview.
        *base = Some(target.clone());
        return;
    };
    match merge(&base_value, mine, target) {
        Merged::Same { advance_base } => {
            if advance_base {
                *base = Some(mine.clone());
            }
        }
        Merged::Theirs => *mixxx_changes += 1,
        Merged::Mine => changes.push(Change {
            mixxx_id,
            content_id: content_id.to_owned(),
            label: label.to_owned(),
            from: value_of(target),
            to: value_of(mine),
        }),
        Merged::Both => conflicts.push(Conflict {
            mixxx_id,
            content_id: content_id.to_owned(),
            label: label.to_owned(),
            base: value_of(&base_value),
            mine: value_of(mine),
            target: value_of(target),
        }),
    }
}

enum Merged {
    /// Both sides already hold the same value; `advance_base` when the base
    /// still remembered an older value.
    Same { advance_base: bool },
    /// Only Mixxx changed: leave it, write nothing.
    Theirs,
    /// Only rbxport changed: a candidate to write.
    Mine,
    /// Both changed differently.
    Both,
}

fn merge<T: PartialEq>(base: &T, mine: &T, target: &T) -> Merged {
    if mine == target {
        Merged::Same { advance_base: base != mine }
    } else if mine == base {
        Merged::Theirs
    } else if target == base {
        Merged::Mine
    } else {
        Merged::Both
    }
}

fn track_label(artist: &str, title: &str) -> String {
    if artist.trim().is_empty() {
        title.to_owned()
    } else {
        format!("{artist} — {title}")
    }
}

/// Applies the changes in `preview`, after backing up `mixxxdb.sqlite` and
/// checking that Mixxx is closed and still holds the values the preview saw.
///
/// Returns the patch record written; an empty patch when only new baselines
/// or convergences were recorded.
pub fn apply(state_root: &Path, mixxx_db: &Path, preview: &Preview) -> Result<Patch> {
    apply_with(state_root, mixxx_db, preview, mixxx_running())
}

fn apply_with(
    state_root: &Path,
    mixxx_db: &Path,
    preview: &Preview,
    running: bool,
) -> Result<Patch> {
    if preview.library != canonical_path(mixxx_db) {
        return Err(refused("The Mixxx library changed since the preview was made."));
    }
    if running {
        return Err(refused("Mixxx is running. Quit Mixxx and try again."));
    }
    let dir = library_dir(state_root, mixxx_db);
    let patch = Patch {
        id: next_patch_id(&dir),
        created_at: rbl_core::time::now(),
        library: preview.library.clone(),
        schema: preview.schema,
        changes: preview.changes.clone(),
        reverted: false,
    };

    if !preview.changes.is_empty() {
        let mut conn = open_mixxx_write(mixxx_db, preview.schema)?;
        backup(&conn, mixxx_db)?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for change in &preview.changes {
            verify_current(&tx, change)?;
            write_change(&tx, change, false)?;
        }
        tx.commit()?;
    }

    let mut state = preview.state.clone();
    for change in &preview.changes {
        if let Some(entry) = state.find_mut(change.mixxx_id) {
            set_base(&mut entry.base, change.to.clone());
        }
    }
    state.tracks.sort_by_key(|track| track.mixxx_id);
    if !preview.changes.is_empty() {
        patch::write(&dir, &patch)?;
    }
    state.save(&dir)?;
    Ok(patch)
}

/// Puts a patch's old values back into the Mixxx library.
///
/// Refuses the whole revert when any field no longer holds the value the patch
/// wrote, so a later Mixxx change is never silently overwritten. Mixxx must be
/// closed and a fresh backup is made first.
pub fn revert(state_root: &Path, mixxx_db: &Path, patch_id: &str) -> Result<Patch> {
    revert_with(state_root, mixxx_db, patch_id, mixxx_running())
}

fn revert_with(
    state_root: &Path,
    mixxx_db: &Path,
    patch_id: &str,
    running: bool,
) -> Result<Patch> {
    if running {
        return Err(refused("Mixxx is running. Quit Mixxx and try again."));
    }
    let dir = library_dir(state_root, mixxx_db);
    let mut patch = patch::read(&dir, patch_id)?;
    if patch.reverted {
        return Err(refused("That patch has already been reverted."));
    }
    if patch.library != canonical_path(mixxx_db) {
        return Err(refused("That patch belongs to another Mixxx library."));
    }
    if patch.changes.is_empty() {
        return Err(refused("That patch changed nothing."));
    }
    let mut conn = open_mixxx_write(mixxx_db, patch.schema)?;
    backup(&conn, mixxx_db)?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for change in &patch.changes {
        let still = change.to.clone();
        verify_equals(&tx, change, &still)?;
        write_change(&tx, change, true)?;
    }
    tx.commit()?;

    let mut state = State::load(&dir)?;
    for change in &patch.changes {
        if let Some(entry) = state.find_mut(change.mixxx_id) {
            set_base(&mut entry.base, change.from.clone());
        }
    }
    state.tracks.sort_by_key(|track| track.mixxx_id);
    state.save(&dir)?;
    patch.reverted = true;
    patch::write(&dir, &patch)?;
    Ok(patch)
}

fn open_mixxx_write(mixxx_db: &Path, schema: i64) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(mixxx_db, flags).map_err(|error| {
        if error.to_string().contains("busy") || error.to_string().contains("locked") {
            refused("Mixxx is using its library. Quit Mixxx and try again.")
        } else {
            Error::Sqlite(error)
        }
    })?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let current: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE name = 'mixxx.schema.version'", [], |row| row.get(0))
        .optional()?;
    let current = current.and_then(|text| text.trim().parse::<i64>().ok());
    if current != Some(schema) || !rbl_mixxx::SCHEMA_VERSIONS.contains(&schema) {
        return Err(refused("The Mixxx library schema changed since the preview was made."));
    }
    Ok(conn)
}

/// Copies `mixxxdb.sqlite` beside itself with a timestamp before any write.
fn backup(conn: &Connection, mixxx_db: &Path) -> Result<PathBuf> {
    let dir = mixxx_db.parent().unwrap_or_else(|| Path::new("."));
    let name = mixxx_db.file_name().map_or_else(|| "mixxxdb.sqlite".into(), |name| name.to_string_lossy().into_owned());
    let stamp = rbl_core::time::local_backup_stamp();
    let mut candidate = dir.join(format!("{name}.rbxport-backup-{stamp}.sqlite"));
    let mut n = 2_u32;
    while candidate.exists() {
        candidate = dir.join(format!("{name}.rbxport-backup-{stamp}-{n}.sqlite"));
        n = n.saturating_add(1);
    }
    conn.execute("VACUUM INTO ?1", [candidate.to_string_lossy().as_ref()])?;
    Ok(candidate)
}

fn next_patch_id(dir: &Path) -> String {
    let base = rbl_core::time::unix_millis().to_string();
    let patches = dir.join("patches");
    let mut id = base.clone();
    let mut n = 2_u32;
    while patches.join(format!("{id}.json")).exists() {
        id = format!("{base}-{n}");
        n = n.saturating_add(1);
    }
    id
}

fn scalar_field(row: &rusqlite::Row<'_>, kind: FieldKind) -> rusqlite::Result<FieldValue> {
    Ok(match kind {
        FieldKind::PlayCount => FieldValue::PlayCount(row.get::<_, Option<i64>>(0)?.unwrap_or(0)),
        FieldKind::LastPlayed => FieldValue::LastPlayed(row.get(0)?),
        FieldKind::Rating => FieldValue::Rating(row.get::<_, Option<i64>>(0)?.unwrap_or(0)),
        FieldKind::Gain => FieldValue::Gain(row.get::<_, Option<f64>>(0)?.filter(|ratio: &f64| ratio.is_finite() && *ratio > 0.0)),
        FieldKind::Cues | FieldKind::Grid => return Ok(FieldValue::PlayCount(0)),
    })
}

fn verify_current(tx: &Connection, change: &Change) -> Result<()> {
    let from = change.from.clone();
    verify_equals(tx, change, &from)
}

fn verify_equals(tx: &Connection, change: &Change, expected: &FieldValue) -> Result<()> {
    let value = read_field(tx, change.mixxx_id, change.field())?;
    match value {
        Some(value) if &value == expected => Ok(()),
        Some(_) => Err(refused(format!(
            "{} changed in Mixxx since the preview was made.",
            change.label
        ))),
        None => Err(refused(format!("{} is no longer in the Mixxx library.", change.label))),
    }
}

fn read_field(conn: &Connection, mixxx_id: i64, kind: FieldKind) -> Result<Option<FieldValue>> {
    let scalar = match kind {
        FieldKind::PlayCount => "SELECT timesplayed FROM library WHERE id = ?1",
        FieldKind::LastPlayed => "SELECT last_played_at FROM library WHERE id = ?1",
        FieldKind::Rating => "SELECT rating FROM library WHERE id = ?1",
        FieldKind::Gain => "SELECT replaygain FROM library WHERE id = ?1",
        FieldKind::Cues => "SELECT samplerate FROM library WHERE id = ?1",
        FieldKind::Grid => "SELECT samplerate, bpm, beats, beats_version FROM library WHERE id = ?1",
    };
    match kind {
        FieldKind::Cues => {
            let Some(rate) = conn.query_row(scalar, [mixxx_id], |row| row.get::<_, Option<i64>>(0)).optional()?.flatten() else {
                return Ok(None);
            };
            let mut statement = conn.prepare(
                "SELECT type, position, length, hotcue, label, color FROM cues
                 WHERE track_id = ?1 AND type IN (1, 2, 4)
                 ORDER BY id",
            )?;
            let rows = statement
                .query_map([mixxx_id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        number(row, 1)?,
                        number(row, 2)?,
                        row.get::<_, Option<i64>>(3)?.unwrap_or(-1),
                        row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                        row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut cues: Vec<CueValue> = rows
                .into_iter()
                .map(|(kind, position, length, hotcue, label, colour)| {
                    let position_ms = rbl_mixxx::engine_samples_to_ms(position, rate);
                    let length_ms = rbl_mixxx::engine_samples_to_ms(length, rate);
                    let hotcue = if kind == 1 && hotcue >= 0 { hotcue } else { -1 };
                    let colour = u32::try_from(colour).map_or(0, colour_id_of_rgb);
                    CueValue {
                        kind,
                        position_ms: i64::from(position_ms),
                        length_ms: i64::from(length_ms),
                        hotcue,
                        label: label.trim().to_owned(),
                        colour,
                    }
                })
                .collect();
            sort_cues(&mut cues);
            Ok(Some(FieldValue::Cues(cues)))
        }
        FieldKind::Grid => {
            #[allow(clippy::type_complexity)]
            let row: Option<(Option<i64>, Option<f64>, Option<Vec<u8>>, Option<String>)> = conn
                .query_row(scalar, [mixxx_id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .optional()?;
            let Some((samplerate, bpm, beats, version)) = row else {
                return Ok(None);
            };
            let grid = match (samplerate, beats, version) {
                (Some(rate), Some(bytes), Some(version)) if rate > 0 => {
                    let track = rbl_mixxx::TrackRow {
                        samplerate: Some(rate),
                        bpm,
                        beats: Some(bytes),
                        beats_version: Some(version),
                        ..rbl_mixxx::TrackRow::default()
                    };
                    grid_from_mixxx(&track)
                }
                _ => None,
            };
            Ok(Some(FieldValue::Grid(grid)))
        }
        _ => {
            let value = conn
                .query_row(scalar, [mixxx_id], |row| scalar_field(row, kind))
                .optional()?;
            Ok(value)
        }
    }
}

fn write_change(tx: &Connection, change: &Change, reverse: bool) -> Result<()> {
    let value = if reverse { &change.from } else { &change.to };
    match value {
        FieldValue::PlayCount(count) => {
            let rows = tx.execute(
                "UPDATE library SET timesplayed = ?1 WHERE id = ?2",
                params![count, change.mixxx_id],
            )?;
            if rows != 1 {
                return Err(refused(format!("{} is no longer in the Mixxx library.", change.label)));
            }
        }
        FieldValue::LastPlayed(at) => {
            let rows = tx.execute(
                "UPDATE library SET last_played_at = ?1 WHERE id = ?2",
                params![at, change.mixxx_id],
            )?;
            if rows != 1 {
                return Err(refused(format!("{} is no longer in the Mixxx library.", change.label)));
            }
        }
        FieldValue::Rating(rating) => {
            let rows = tx.execute(
                "UPDATE library SET rating = ?1 WHERE id = ?2",
                params![rating, change.mixxx_id],
            )?;
            if rows != 1 {
                return Err(refused(format!("{} is no longer in the Mixxx library.", change.label)));
            }
        }
        FieldValue::Gain(ratio) => {
            let rows = tx.execute(
                "UPDATE library SET replaygain = ?1 WHERE id = ?2",
                params![ratio, change.mixxx_id],
            )?;
            if rows != 1 {
                return Err(refused(format!("{} is no longer in the Mixxx library.", change.label)));
            }
        }
        FieldValue::Cues(cues) => {
            let samplerate: Option<i64> = tx
                .query_row("SELECT samplerate FROM library WHERE id = ?1", [change.mixxx_id], |row| row.get(0))
                .optional()?
                .flatten();
            let Some(samplerate) = samplerate.filter(|rate| *rate > 0) else {
                return Err(refused(format!("{} is no longer in the Mixxx library.", change.label)));
            };
            tx.execute("DELETE FROM cues WHERE track_id = ?1 AND type IN (1, 2, 4)", [change.mixxx_id])?;
            for cue in cues {
                let position = cue.position_ms.max(0);
                let position = rbl_mixxx::ms_to_engine_samples(u32::try_from(position).unwrap_or(u32::MAX), samplerate);
                let length = cue.length_ms.max(0);
                let length = rbl_mixxx::ms_to_engine_samples(u32::try_from(length).unwrap_or(u32::MAX), samplerate);
                let hotcue = if cue.kind == 1 { cue.hotcue } else { -1 };
                let colour = colour_rgb(cue.colour).map_or(0_i64, i64::from);
                tx.execute(
                    "INSERT INTO cues (track_id, type, position, length, hotcue, label, color)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![change.mixxx_id, cue.kind, position, length, hotcue, cue.label, colour],
                )?;
            }
        }
        FieldValue::Grid(grid) => {
            let samplerate: Option<i64> = tx
                .query_row("SELECT samplerate FROM library WHERE id = ?1", [change.mixxx_id], |row| row.get(0))
                .optional()?
                .flatten();
            let Some(samplerate) = samplerate.filter(|rate| *rate > 0) else {
                return Err(refused(format!("{} is no longer in the Mixxx library.", change.label)));
            };
            let rows = match grid {
                Some(grid) => {
                    let bpm = f64::from(grid.bpm_x100) / 100.0;
                    let frames = |ms: u32| -> i64 {
                        let value = i128::from(ms) * i128::from(samplerate);
                        i64::try_from((value + 500) / 1000).unwrap_or(i64::MAX)
                    };
                    if grid.beats_ms.is_empty() {
                        let bytes = rbl_mixxx::encode_beat_grid(frames(grid.anchor_ms), bpm);
                        tx.execute(
                            "UPDATE library SET beats = ?1, beats_version = 'BeatGrid-2.0',
                             beats_sub_version = 'rounding=V4', bpm = ?2, bpm_lock = 1 WHERE id = ?3",
                            params![bytes, bpm, change.mixxx_id],
                        )?
                    } else {
                        let beats: Vec<i64> = grid.beats_ms.iter().map(|ms| frames(*ms)).collect();
                        let bytes = rbl_mixxx::encode_beat_map(&beats);
                        tx.execute(
                            "UPDATE library SET beats = ?1, beats_version = 'BeatMap-1.0',
                             beats_sub_version = NULL, bpm = ?2, bpm_lock = 1 WHERE id = ?3",
                            params![bytes, bpm, change.mixxx_id],
                        )?
                    }
                }
                None => tx.execute(
                    "UPDATE library SET beats = NULL, beats_version = NULL,
                     beats_sub_version = NULL, bpm = NULL, bpm_lock = 0 WHERE id = ?1",
                    [change.mixxx_id],
                )?,
            };
            if rows != 1 {
                return Err(refused(format!("{} is no longer in the Mixxx library.", change.label)));
            }
        }
    }
    Ok(())
}

fn number(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<i64> {
    Ok(match row.get_ref(at)? {
        rusqlite::types::ValueRef::Integer(value) => value,
        rusqlite::types::ValueRef::Real(value) if value.is_finite() => {
            #[allow(clippy::cast_possible_truncation, reason = "a sample position is far inside i64's range")]
            {
                value.round() as i64
            }
        }
        _ => 0,
    })
}

fn set_base(base: &mut Base, value: FieldValue) {
    match value {
        FieldValue::PlayCount(count) => base.play_count = count,
        FieldValue::LastPlayed(at) => base.last_played_at = at,
        FieldValue::Rating(rating) => base.rating = Some(rating),
        FieldValue::Cues(cues) => base.cues = Some(cues),
        FieldValue::Grid(grid) => {
            base.grid = grid;
            base.grid_known = true;
        }
        FieldValue::Gain(gain) => {
            base.gain = gain;
            base.gain_known = true;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests;
