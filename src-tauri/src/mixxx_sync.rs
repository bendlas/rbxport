//! File › Sync with Mixxx…: rbxport-side changes written back to a Mixxx
//! library, and the sidecar that remembers what both sides last agreed on.
//!
//! Only the Mixxx database is written here, and only through
//! [`rbl_mixxx_write`]; rbxport's `master.db` is read for its values and is
//! never added to. The sidecar lives under the app's data directory, keyed
//! by the digest of the Mixxx database path.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use rusqlite::Connection;
use tauri::State;

use rbl_mixxx_write::{CueValue, FieldValue, GridValue, ImportRecord, RbxportTrack, Stages};

use crate::commands::{blocking, write_error};
use crate::dto::{
    MixxxSyncApplyDto, MixxxSyncChangeDto, MixxxSyncConflictDto, MixxxSyncPatchDto,
    MixxxSyncPreviewDto, MixxxSyncValueDto,
};
use crate::error::{ErrorKind, AppError, AppResult};
use crate::state::AppState;

/// How a writeback error is shown: a running Mixxx is Busy, a library that
/// moved under the preview is a Conflict, and the rest is a malformed or
/// unreadable library.
fn sync_error(error: &rbl_mixxx_write::Error) -> AppError {
    match error {
        rbl_mixxx_write::Error::Refused(message) => {
            let kind = if message.contains("Mixxx is running") || message.contains("using its library") {
                ErrorKind::Busy
            } else if message.contains("changed in Mixxx") || message.contains("changed since") {
                ErrorKind::Conflict
            } else {
                ErrorKind::Malformed
            };
            AppError::new(kind, message.clone())
        }
        rbl_mixxx_write::Error::Mixxx(error) => crate::mixxx_import::mixxx_error(error),
        other => AppError::new(ErrorKind::Internal, "The Mixxx library could not be synced.").with_detail(other.to_string()),
    }
}

fn parse_stages(names: &[String]) -> Stages {
    let mut stages = Stages::default();
    for name in names {
        match name.as_str() {
            "playCounts" => stages.play_counts = true,
            "ratings" => stages.ratings = true,
            "cues" => stages.cues = true,
            "grid" => stages.grid = true,
            "gain" => stages.gain = true,
            _ => {}
        }
    }
    stages
}

#[derive(Debug, Clone)]
struct RawCue {
    kind: i64,
    in_ms: i64,
    out_ms: Option<i64>,
    color: Option<i64>,
    color_table_index: Option<i64>,
    comment: String,
}

fn number(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<i64> {
    Ok(match row.get_ref(at)? {
        rusqlite::types::ValueRef::Integer(value) => value,
        rusqlite::types::ValueRef::Real(value) if value.is_finite() => {
            #[allow(clippy::cast_possible_truncation, reason = "a millisecond time is far inside i64")]
            {
                value.round() as i64
            }
        }
        _ => 0,
    })
}

fn raw_cues(conn: &Connection) -> Result<HashMap<String, Vec<RawCue>>, rbl_db::DbError> {
    let mut statement = conn.prepare(
        "SELECT q.ContentID, q.Kind, q.InMsec, q.OutMsec, q.Color, q.ColorTableIndex, COALESCE(q.Comment, '')
           FROM djmdCue q
           INNER JOIN djmdContent c ON c.ID = q.ContentID
          WHERE q.rb_local_deleted = 0 AND c.rb_local_deleted = 0
            AND q.ContentID IS NOT NULL",
    )?;
    let mut out: HashMap<String, Vec<RawCue>> = HashMap::new();
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            RawCue {
                kind: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                in_ms: number(row, 2)?,
                out_ms: row.get::<_, Option<i64>>(3)?,
                color: row.get(4)?,
                color_table_index: row.get(5)?,
                comment: row.get(6)?,
            },
        ))
    })?;
    for row in rows {
        let (content, cue) = row?;
        out.entry(content).or_default().push(cue);
    }
    Ok(out)
}

fn raw_cues_for(conn: &Connection, content: &str) -> Result<Vec<RawCue>, rbl_db::DbError> {
    let mut statement = conn.prepare(
        "SELECT q.Kind, q.InMsec, q.OutMsec, q.Color, q.ColorTableIndex, COALESCE(q.Comment, '')
           FROM djmdCue q
          WHERE q.ContentID = ?1 AND q.rb_local_deleted = 0",
    )?;
    let rows = statement.query_map([content], |row| {
        Ok(RawCue {
            kind: row.get::<_, Option<i64>>(0)?.unwrap_or(0),
            in_ms: number(row, 1)?,
            out_ms: row.get::<_, Option<i64>>(2)?,
            color: row.get(3)?,
            color_table_index: row.get(4)?,
            comment: row.get(5)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn has_table(conn: &Connection, table: &str) -> Result<bool, rbl_db::DbError> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn raw_gains(conn: &Connection) -> Result<HashMap<String, Option<f64>>, rbl_db::DbError> {
    if !has_table(conn, "djmdMixerParam")? {
        return Ok(HashMap::new());
    }
    let mut statement = conn.prepare(
        "SELECT ContentID, GainHigh, GainLow FROM djmdMixerParam
          WHERE rb_local_deleted = 0 AND ContentID IS NOT NULL",
    )?;
    let mut out = HashMap::new();
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<i64>>(1)?,
            row.get::<_, Option<i64>>(2)?,
        ))
    })?;
    for row in rows {
        let (content, high, low) = row?;
        out.insert(content, decode_gain(high, low));
    }
    Ok(out)
}

fn decode_gain(high: Option<i64>, low: Option<i64>) -> Option<f64> {
    let (Some(high), Some(low)) = (high, low) else { return None; };
    let high = u32::try_from(high).ok()? & 0xFFFF;
    let low = u32::try_from(low).ok()? & 0xFFFF;
    let bits = (high << 16) | low;
    let factor = f32::from_bits(bits);
    (factor.is_finite() && factor > 0.0).then(|| f64::from(factor))
}

fn gain_for(conn: &Connection, content: &str) -> Result<Option<f64>, rbl_db::DbError> {
    if !has_table(conn, "djmdMixerParam")? {
        return Ok(None);
    }
    let row = conn
        .query_row(
            "SELECT GainHigh, GainLow FROM djmdMixerParam
              WHERE ContentID = ?1 AND rb_local_deleted = 0 ORDER BY ID LIMIT 1",
            [content],
            |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?)),
        )
        .optional()?;
    Ok(row.and_then(|(high, low)| decode_gain(high, low)))
}

use rusqlite::OptionalExtension;

fn cues_from_raw(raw: &[RawCue], offset_ms: i64) -> Vec<CueValue> {
    let mut out: Vec<CueValue> = raw
        .iter()
        .filter_map(|cue| {
            let (kind, hotcue) = match cue.kind {
                1 => (1_i64, 0_i64),
                2 => (1, 1),
                3 => (1, 2),
                5..=17 => (1, cue.kind - 2),
                0 | 4 => {
                    let looped = cue.out_ms.is_some_and(|out| out > cue.in_ms);
                    (if looped { 4 } else { 2 }, -1)
                }
                _ => return None,
            };
            if kind == 1 && !(0..=15).contains(&hotcue) {
                return None;
            }
            let position_ms = (cue.in_ms - offset_ms).max(0);
            let length_ms = cue
                .out_ms
                .filter(|out| *out > cue.in_ms)
                .map_or(0, |out| out - cue.in_ms);
            let colour = if kind == 1 {
                cue.color_table_index
                    .and_then(|index| u8::try_from(index).ok())
                    .and_then(rbl_anlz::cue_colour)
                    .map_or(0, |[r, g, b]| {
                        rbl_mixxx_write::colour_id_of_rgb(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b))
                    })
            } else {
                cue.color
                    .and_then(|value| u8::try_from(value).ok())
                    .filter(|value| *value <= 7)
                    .map_or(0, |value| value.saturating_add(1))
            };
            Some(CueValue {
                kind,
                position_ms,
                length_ms,
                hotcue,
                label: cue.comment.trim().to_owned(),
                colour,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        (a.kind, a.hotcue, a.position_ms, a.length_ms, a.label.as_str(), a.colour)
            .cmp(&(b.kind, b.hotcue, b.position_ms, b.length_ms, b.label.as_str(), b.colour))
    });
    out
}

fn rbxport_grid(path: &str, share_root: &Path, analysis_path: &str) -> Option<GridValue> {
    if analysis_path.trim().is_empty() {
        return None;
    }
    let dat = rbl_anlz::resolve(share_root, analysis_path).ok()?;
    let file = rbl_anlz::Anlz::read(&dat).ok()?;
    let offset = i64::from(file.grid_offset().unwrap_or(0));
    let beats = file.section(b"PQTZ")?.as_beat_grid()?;
    let rekordbox_offset = rbl_core::mpeg::rekordbox_offset_ms(Path::new(path));
    let mixxx_offset = rbl_mixxx::Offset::for_path(path).millis;
    let shift = rekordbox_offset - mixxx_offset;
    let times: Vec<u32> = beats
        .iter()
        .filter_map(|beat| {
            let true_ms = i64::from(beat.time_ms) + offset;
            let mixxx_ms = true_ms + shift;
            u32::try_from(mixxx_ms.max(0)).ok()
        })
        .collect();
    let tempo = beats
        .first()
        .filter(|first| beats.iter().all(|beat| beat.tempo_x100 == first.tempo_x100))
        .map(|first| u32::from(first.tempo_x100));
    rbl_mixxx_write::canonical_grid(&times, tempo)
}

/// rbxport's tracks as the merge reads them: id, path, play count, newest
/// History date, rating, cues, grid and Auto Gain. Read-only.
pub(crate) fn rbxport_tracks(conn: &Connection, share_root: &Path) -> Result<Vec<RbxportTrack>, rbl_db::DbError> {
    let mut statement = conn.prepare(
        "SELECT c.ID, c.FolderPath, COALESCE(c.DJPlayCount, 0), COALESCE(c.Rating, 0),
                COALESCE(c.AnalysisDataPath, ''),
                (SELECT MAX(h.DateCreated)
                   FROM djmdSongHistory s
                   INNER JOIN djmdHistory h ON h.ID = s.HistoryID
                  WHERE s.ContentID = c.ID AND s.rb_local_deleted = 0
                    AND h.rb_local_deleted = 0 AND h.Attribute = 0)
           FROM djmdContent c
          WHERE c.rb_local_deleted = 0
            AND c.FolderPath IS NOT NULL AND c.FolderPath <> ''
          ORDER BY c.ID",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let cues = raw_cues(conn)?;
    let gains = raw_gains(conn)?;
    let mut out = Vec::with_capacity(rows.len());
    for (content_id, path, play_count, rating, analysis_path, last_played_at) in rows {
        let offset = rbl_mixxx::Offset::for_path(&path).millis;
        let track_cues = cues.get(&content_id).map_or_else(Vec::new, |raw| cues_from_raw(raw, offset));
        out.push(RbxportTrack {
            content_id: content_id.clone(),
            path: path.clone(),
            play_count,
            last_played_at,
            rating,
            cues: track_cues,
            grid: rbxport_grid(&path, share_root, &analysis_path),
            gain: gains.get(&content_id).copied().flatten(),
        });
    }
    Ok(out)
}

fn rbxport_value_for(conn: &Connection, share_root: &Path, content_id: &str) -> Result<Option<RbxportTrack>, rbl_db::DbError> {
    let row = conn
        .query_row(
            "SELECT c.FolderPath, COALESCE(c.DJPlayCount, 0), COALESCE(c.Rating, 0),
                    COALESCE(c.AnalysisDataPath, ''),
                    (SELECT MAX(h.DateCreated)
                       FROM djmdSongHistory s
                       INNER JOIN djmdHistory h ON h.ID = s.HistoryID
                      WHERE s.ContentID = c.ID AND s.rb_local_deleted = 0
                        AND h.rb_local_deleted = 0 AND h.Attribute = 0)
               FROM djmdContent c
              WHERE c.ID = ?1 AND c.rb_local_deleted = 0",
            [content_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((path, play_count, rating, analysis_path, last_played_at)) = row else {
        return Ok(None);
    };
    let offset = rbl_mixxx::Offset::for_path(&path).millis;
    let cues = cues_from_raw(&raw_cues_for(conn, content_id)?, offset);
    Ok(Some(RbxportTrack {
        content_id: content_id.to_owned(),
        path: path.clone(),
        play_count,
        last_played_at,
        rating,
        cues,
        grid: rbxport_grid(&path, share_root, &analysis_path),
        gain: gain_for(conn, content_id)?,
    }))
}

/// One rbxport track's play count and newest History date, by content id.
pub(crate) fn rbxport_values(
    conn: &Connection,
    content_id: &str,
) -> Result<(i64, Option<String>), rbl_db::DbError> {
    let values = conn.query_row(
        "SELECT COALESCE(c.DJPlayCount, 0),
                (SELECT MAX(h.DateCreated)
                   FROM djmdSongHistory s
                   INNER JOIN djmdHistory h ON h.ID = s.HistoryID
                  WHERE s.ContentID = c.ID AND s.rb_local_deleted = 0
                    AND h.rb_local_deleted = 0 AND h.Attribute = 0)
           FROM djmdContent c
          WHERE c.ID = ?1",
        [content_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(values)
}

/// Gathers the records an import leaves in the sidecar: every track that
/// landed, with the value both sides agree on afterwards.
///
/// A freshly imported track's base is Mixxx's own imported value; a track
/// that was already in rbxport keeps its current value as the base, so an
/// import never makes an older rbxport row look like a change.
pub(crate) fn import_records(
    conn: &Connection,
    share_root: &Path,
    mixxx: &rbl_mixxx::Library,
    collection: &rbl_db::importer::Collection,
    report: &rbl_db::importer::ImportReport,
) -> Result<Vec<ImportRecord>, rbl_db::DbError> {
    let mut records = Vec::new();
    for track in &collection.tracks {
        let Some(mapped) = report.tracks_by_source.get(&track.source_id) else {
            continue;
        };
        let Ok(mixxx_id) = track.source_id.parse::<i64>() else {
            continue;
        };
        let Some(row) = mixxx.track(mixxx_id).map_err(|error| rbl_db::DbError::WriteRefused(error.to_string()))? else {
            continue;
        };
        let (play_count, last_played_at, rating, cues, grid, gain) = if mapped.imported {
            let cues = mixxx
                .cues(mixxx_id)
                .map_err(|error| rbl_db::DbError::WriteRefused(error.to_string()))?;
            (
                i64::from(track.play_count.unwrap_or(0)),
                track.last_played_at.clone(),
                row.rating,
                rbl_mixxx_write::cues_from_mixxx(&cues, row.samplerate.unwrap_or(0)),
                rbl_mixxx_write::grid_from_mixxx(&row),
                rbl_mixxx_write::gain_of_mixxx(&row),
            )
        } else if let Some(current) = rbxport_value_for(conn, share_root, &mapped.content_id)? {
            (current.play_count, current.last_played_at, current.rating, current.cues, current.grid, current.gain)
        } else {
            let (play_count, last_played_at) = rbxport_values(conn, &mapped.content_id)?;
            (play_count, last_played_at, 0, Vec::new(), None, None)
        };
        records.push(ImportRecord {
            mixxx_id,
            content_id: mapped.content_id.clone(),
            path: row.location,
            filesize: row.filesize,
            samplerate: row.samplerate,
            play_count,
            last_played_at,
            rating,
            cues,
            grid,
            gain,
        });
    }
    Ok(records)
}

fn format_cues(cues: &[CueValue]) -> String {
    if cues.is_empty() {
        return "No cues".to_owned();
    }
    let hot = cues.iter().filter(|cue| cue.kind == 1).count();
    let main = cues.iter().filter(|cue| cue.kind == 2).count();
    let loops = cues.iter().filter(|cue| cue.kind == 4).count();
    let mut parts = Vec::new();
    if hot > 0 {
        parts.push(format!("{hot} hot {}", if hot == 1 { "cue" } else { "cues" }));
    }
    if main > 0 {
        parts.push(format!("{main} memory {}", if main == 1 { "cue" } else { "cues" }));
    }
    if loops > 0 {
        parts.push(format!("{loops} {}", if loops == 1 { "loop" } else { "loops" }));
    }
    parts.join(", ")
}

fn format_grid(grid: Option<&GridValue>) -> String {
    match grid {
        None => "No grid".to_owned(),
        Some(grid) => {
            let bpm = f64::from(grid.bpm_x100) / 100.0;
            if grid.beats_ms.is_empty() {
                format!("{bpm:.2} BPM at {} ms", grid.anchor_ms)
            } else {
                format!("{} beats, {bpm:.2} BPM at {} ms", grid.beats_ms.len(), grid.anchor_ms)
            }
        }
    }
}

fn value_dto(value: FieldValue) -> MixxxSyncValueDto {
    match value {
        FieldValue::PlayCount(count) => MixxxSyncValueDto::PlayCount(count),
        FieldValue::LastPlayed(at) => MixxxSyncValueDto::LastPlayed(at),
        FieldValue::Rating(rating) => MixxxSyncValueDto::Rating(rating),
        FieldValue::Cues(cues) => MixxxSyncValueDto::Cues(format_cues(&cues)),
        FieldValue::Grid(grid) => MixxxSyncValueDto::Grid(format_grid(grid.as_ref())),
        FieldValue::Gain(gain) => MixxxSyncValueDto::Gain(gain),
    }
}

fn preview_dto(preview: rbl_mixxx_write::Preview) -> MixxxSyncPreviewDto {
    MixxxSyncPreviewDto {
        library: preview.library,
        schema_version: preview.schema,
        mixxx_running: preview.mixxx_running,
        changes: preview
            .changes
            .into_iter()
            .map(|change| MixxxSyncChangeDto {
                mixxx_id: change.mixxx_id,
                content_id: change.content_id,
                label: change.label,
                from: value_dto(change.from),
                to: value_dto(change.to),
            })
            .collect(),
        conflicts: preview
            .conflicts
            .into_iter()
            .map(|conflict| MixxxSyncConflictDto {
                mixxx_id: conflict.mixxx_id,
                content_id: conflict.content_id,
                label: conflict.label,
                base: value_dto(conflict.base),
                mine: value_dto(conflict.mine),
                target: value_dto(conflict.target),
            })
            .collect(),
        skipped: preview.skipped,
        new_baselines: u32::try_from(preview.new_baselines).unwrap_or(u32::MAX),
        mixxx_changes: u32::try_from(preview.mixxx_changes).unwrap_or(u32::MAX),
    }
}

fn patch_dto(patch: rbl_mixxx_write::Patch) -> MixxxSyncPatchDto {
    MixxxSyncPatchDto {
        id: patch.id,
        created_at: patch.created_at,
        library: patch.library,
        reverted: patch.reverted,
        changes: patch
            .changes
            .into_iter()
            .map(|change| MixxxSyncChangeDto {
                mixxx_id: change.mixxx_id,
                content_id: change.content_id,
                label: change.label,
                from: value_dto(change.from),
                to: value_dto(change.to),
            })
            .collect(),
    }
}

fn state_root() -> std::path::PathBuf {
    rbl_mixxx_write::default_state_root()
}

fn rbxport_tracks_of(state: &AppState) -> AppResult<Vec<RbxportTrack>> {
    let share_root = state.share_root();
    state
        .read_db(|db| rbxport_tracks(db.connection(), &share_root))
        .map_err(write_error)
}

/// What a writeback to `path` would change. Reads both libraries and the
/// sidecar; writes nothing.
#[tauri::command]
pub async fn mixxx_sync_preview(
    state: State<'_, Arc<AppState>>,
    path: String,
    stages: Vec<String>,
) -> AppResult<MixxxSyncPreviewDto> {
    let state = Arc::clone(&state);
    blocking("mixxx_sync_preview", move || {
        let stages = parse_stages(&stages);
        let rbxport = rbxport_tracks_of(&state)?;
        let preview = rbl_mixxx_write::preview_with_stages(&state_root(), Path::new(&path), &rbxport, stages, rbl_mixxx_write::mixxx_running())
            .map_err(|error| sync_error(&error))?;
        Ok(preview_dto(preview))
    })
    .await
}

/// Applies the current merge to `path`, after the Mixxx-closed guard, schema
/// check and backup inside [`rbl_mixxx_write::apply`].
#[tauri::command]
pub async fn mixxx_sync_apply(
    state: State<'_, Arc<AppState>>,
    path: String,
    stages: Vec<String>,
) -> AppResult<MixxxSyncApplyDto> {
    let state = Arc::clone(&state);
    blocking("mixxx_sync_apply", move || {
        let _gate = state.edit_gate.lock();
        let stages = parse_stages(&stages);
        let rbxport = rbxport_tracks_of(&state)?;
        let root = state_root();
        let preview = rbl_mixxx_write::preview_with_stages(&root, Path::new(&path), &rbxport, stages, rbl_mixxx_write::mixxx_running())
            .map_err(|error| sync_error(&error))?;
        let written = u32::try_from(preview.changes.len()).unwrap_or(u32::MAX);
        let record = rbl_mixxx_write::apply(&root, Path::new(&path), &preview).map_err(|error| sync_error(&error))?;
        Ok(MixxxSyncApplyDto {
            patch_id: (!record.changes.is_empty()).then_some(record.id),
            written,
        })
    })
    .await
}

/// Reverts one patch record, restoring the Mixxx values it replaced.
#[tauri::command]
pub async fn mixxx_sync_revert(
    state: State<'_, Arc<AppState>>,
    path: String,
    patch_id: String,
) -> AppResult<MixxxSyncPatchDto> {
    let state = Arc::clone(&state);
    blocking("mixxx_sync_revert", move || {
        let _gate = state.edit_gate.lock();
        let record = rbl_mixxx_write::revert(&state_root(), Path::new(&path), &patch_id).map_err(|error| sync_error(&error))?;
        Ok(patch_dto(record))
    })
    .await
}

/// The patch records for a Mixxx library, oldest first.
#[tauri::command]
pub async fn mixxx_sync_patches(path: String) -> AppResult<Vec<MixxxSyncPatchDto>> {
    blocking("mixxx_sync_patches", move || {
        let patches = rbl_mixxx_write::patches(&state_root(), Path::new(&path)).map_err(|error| sync_error(&error))?;
        Ok(patches.into_iter().map(patch_dto).collect())
    })
    .await
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::{import_records, rbxport_tracks};

    #[test]
    fn an_existing_rbxport_track_keeps_its_own_value_as_the_import_base() {
        let rbx_dir = tempfile::tempdir().unwrap();
        let location = rbl_db::fixture::build(rbx_dir.path(), rbl_db::fixture::Shape {
            tracks: 2,
            playlists: 0,
            tracks_per_playlist: 1,
            history_sessions: 1,
            start_usn: 1,
        })
        .unwrap();
        let db = rbl_db::Library::open(location, rbl_db::OpenMode::ReadWrite).unwrap();
        db.connection()
            .execute("UPDATE djmdContent SET DJPlayCount = 11 WHERE ID = ?1", [rbl_db::fixture::track_id(0)])
            .unwrap();

        let mixxx = rbl_mixxx_fixture::Fixture::new();
        let mixxx_id = mixxx.add_track("One", "Artist");
        mixxx.conn()
            .execute("UPDATE library SET timesplayed = 3, last_played_at = '2024-01-01 00:00:00' WHERE id = ?1", [mixxx_id])
            .unwrap();
        let library = rbl_mixxx::Library::open(&mixxx.db).unwrap();
        let collection = rbl_mixxx::collection(&library, None, None).unwrap();
        let mut report = rbl_db::importer::ImportReport::default();
        report.tracks_by_source.insert(
            mixxx_id.to_string(),
            rbl_db::importer::ImportedRef {
                content_id: rbl_db::fixture::track_id(0),
                imported: false,
            },
        );
        let records = import_records(db.connection(), rbx_dir.path(), &library, &collection, &report).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].play_count, 11, "rbxport's current count is the base");
        assert_eq!(records[0].last_played_at.as_deref(), Some("2026-09-01 20:38:59"));
        assert_eq!(records[0].mixxx_id, mixxx_id);
        assert_eq!(records[0].rating, 0);
        assert_eq!(records[0].cues.len(), 0);
    }

    #[test]
    fn rbxport_tracks_read_play_count_and_the_newest_history_date() {
        let dir = tempfile::tempdir().unwrap();
        let location = rbl_db::fixture::build(dir.path(), rbl_db::fixture::Shape {
            tracks: 4,
            playlists: 0,
            tracks_per_playlist: 3,
            history_sessions: 2,
            start_usn: 1,
        })
        .unwrap();
        let db = rbl_db::Library::open(location, rbl_db::OpenMode::ReadWrite).unwrap();
        db.connection()
            .execute("UPDATE djmdContent SET DJPlayCount = 9 WHERE ID = ?1", [rbl_db::fixture::track_id(0)])
            .unwrap();
        let tracks = rbxport_tracks(db.connection(), dir.path()).unwrap();
        let first = tracks.iter().find(|track| track.content_id == rbl_db::fixture::track_id(0)).unwrap();
        assert_eq!(first.play_count, 9);
        // Two history sessions, 2026-09-01 and 2026-09-02, both holding track 0.
        assert_eq!(first.last_played_at.as_deref(), Some("2026-09-02 20:38:59"));
        let third = tracks.iter().find(|track| track.content_id == rbl_db::fixture::track_id(2)).unwrap();
        assert_eq!(third.last_played_at.as_deref(), Some("2026-09-01 20:38:59"), "only the first session");
    }
}
