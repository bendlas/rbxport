//! Writing a chosen set of rbxport-side changes back to a Mixxx library.
//!
//! [`rbl_mixxx`] reads `mixxxdb.sqlite`; this crate is the other direction.
//! It touches only the fields a stage is allowed to write (`library.timesplayed`
//! and `library.last_played_at` today), never Mixxx's analysis blobs, waveforms
//! or `rekordbox_*` caches, and never rbxport's `master.db`.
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

pub use patch::{Change, Conflict, FieldKind, FieldValue, Patch};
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

/// One rbxport track, as the merge reads it.
///
/// `last_played_at` is what rbxport itself knows: the date of the newest
/// History session that holds the track (`YYYY-MM-DD HH:MM:SS`, local), or
/// `None` when it has no history row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RbxportTrack {
    pub content_id: String,
    pub path: String,
    pub play_count: i64,
    pub last_played_at: Option<String>,
}

/// One track an import just brought over, for recording the merge base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRecord {
    pub mixxx_id: i64,
    pub content_id: String,
    pub path: String,
    pub filesize: u64,
    pub samplerate: Option<i64>,
    /// The value both sides agree on after the import.
    pub play_count: i64,
    pub last_played_at: Option<String>,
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
        let Some(entry) = state.find_mut(row.id) else { continue; };

        let (base, mine_count, target) = (entry.base.play_count, mine.play_count, row.timesplayed);
        match merge(base, mine_count, target) {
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

        // Last played is only written when rbxport knows one: a track with no
        // History row in rbxport has nothing to say about it, and "nothing"
        // must not clear a date Mixxx holds.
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
                    label,
                    from: FieldValue::LastPlayed(target.map(str::to_owned)),
                    to: FieldValue::LastPlayed(Some(mine_at.to_owned())),
                });
            } else {
                conflicts.push(Conflict {
                    mixxx_id: row.id,
                    content_id: mine.content_id.clone(),
                    label,
                    base: FieldValue::LastPlayed(base.map(str::to_owned)),
                    mine: FieldValue::LastPlayed(Some(mine_at.to_owned())),
                    target: FieldValue::LastPlayed(target.map(str::to_owned)),
                });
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

fn merge(base: i64, mine: i64, target: i64) -> Merged {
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

fn field_value_of(row: &rusqlite::Row<'_>, kind: FieldKind) -> rusqlite::Result<FieldValue> {
    match kind {
        FieldKind::PlayCount => Ok(FieldValue::PlayCount(row.get::<_, Option<i64>>(0)?.unwrap_or(0))),
        FieldKind::LastPlayed => Ok(FieldValue::LastPlayed(row.get(0)?)),
    }
}

fn verify_current(tx: &Connection, change: &Change) -> Result<()> {
    let from = change.from.clone();
    verify_equals(tx, change, &from)
}

fn verify_equals(tx: &Connection, change: &Change, expected: &FieldValue) -> Result<()> {
    let sql = match change.field() {
        FieldKind::PlayCount => "SELECT timesplayed FROM library WHERE id = ?1",
        FieldKind::LastPlayed => "SELECT last_played_at FROM library WHERE id = ?1",
    };
    let value: Option<FieldValue> = tx
        .query_row(sql, [change.mixxx_id], |row| field_value_of(row, change.field()))
        .optional()?;
    match value {
        Some(value) if &value == expected => Ok(()),
        Some(_) => Err(refused(format!(
            "{} changed in Mixxx since the preview was made.",
            change.label
        ))),
        None => Err(refused(format!("{} is no longer in the Mixxx library.", change.label))),
    }
}

fn write_change(tx: &Connection, change: &Change, reverse: bool) -> Result<()> {
    let value = if reverse { &change.from } else { &change.to };
    let rows = match value {
        FieldValue::PlayCount(count) => tx.execute(
            "UPDATE library SET timesplayed = ?1 WHERE id = ?2",
            params![count, change.mixxx_id],
        )?,
        FieldValue::LastPlayed(at) => tx.execute(
            "UPDATE library SET last_played_at = ?1 WHERE id = ?2",
            params![at, change.mixxx_id],
        )?,
    };
    if rows != 1 {
        return Err(refused(format!("{} is no longer in the Mixxx library.", change.label)));
    }
    Ok(())
}

fn set_base(base: &mut Base, value: FieldValue) {
    match value {
        FieldValue::PlayCount(count) => base.play_count = count,
        FieldValue::LastPlayed(at) => base.last_played_at = at,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests;
