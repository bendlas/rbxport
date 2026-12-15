//! File › Sync with Mixxx…: rbxport-side changes written back to a Mixxx
//! library, and the sidecar that remembers what both sides last agreed on.
//!
//! Only the Mixxx database is written here, and only through
//! [`rbl_mixxx_write`]; rbxport's `master.db` is read for its values and is
//! never added to. The sidecar lives under the app's data directory, keyed
//! by the digest of the Mixxx database path.

use std::path::Path;
use std::sync::Arc;

use rusqlite::Connection;
use tauri::State;

use rbl_mixxx_write::{FieldValue, ImportRecord, RbxportTrack};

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

/// rbxport's tracks as the merge reads them: id, path, play count and the
/// newest History session date. Read-only.
pub(crate) fn rbxport_tracks(conn: &Connection) -> Result<Vec<RbxportTrack>, rbl_db::DbError> {
    let mut statement = conn.prepare(
        "SELECT c.ID, c.FolderPath, COALESCE(c.DJPlayCount, 0),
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
            Ok(RbxportTrack {
                content_id: row.get(0)?,
                path: row.get(1)?,
                play_count: row.get(2)?,
                last_played_at: row.get(3)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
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
        let (play_count, last_played_at) = if mapped.imported {
            (
                i64::from(track.play_count.unwrap_or(0)),
                track.last_played_at.clone(),
            )
        } else {
            rbxport_values(conn, &mapped.content_id)?
        };
        records.push(ImportRecord {
            mixxx_id,
            content_id: mapped.content_id.clone(),
            path: row.location,
            filesize: row.filesize,
            samplerate: row.samplerate,
            play_count,
            last_played_at,
        });
    }
    Ok(records)
}

fn value_dto(value: FieldValue) -> MixxxSyncValueDto {
    match value {
        FieldValue::PlayCount(count) => MixxxSyncValueDto::PlayCount(count),
        FieldValue::LastPlayed(at) => MixxxSyncValueDto::LastPlayed(at),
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

/// What a writeback to `path` would change. Reads both libraries and the
/// sidecar; writes nothing.
#[tauri::command]
pub async fn mixxx_sync_preview(
    state: State<'_, Arc<AppState>>,
    path: String,
) -> AppResult<MixxxSyncPreviewDto> {
    let state = Arc::clone(&state);
    blocking("mixxx_sync_preview", move || {
        let rbxport = state.read_db(|db| rbxport_tracks(db.connection())).map_err(write_error)?;
        let preview = rbl_mixxx_write::preview(&state_root(), Path::new(&path), &rbxport).map_err(|error| sync_error(&error))?;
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
) -> AppResult<MixxxSyncApplyDto> {
    let state = Arc::clone(&state);
    blocking("mixxx_sync_apply", move || {
        let _gate = state.edit_gate.lock();
        let rbxport = state.read_db(|db| rbxport_tracks(db.connection())).map_err(write_error)?;
        let root = state_root();
        let preview = rbl_mixxx_write::preview(&root, Path::new(&path), &rbxport).map_err(|error| sync_error(&error))?;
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
        let records = import_records(db.connection(), &library, &collection, &report).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].play_count, 11, "rbxport's current count is the base");
        assert_eq!(records[0].last_played_at.as_deref(), Some("2026-09-01 20:38:59"));
        assert_eq!(records[0].mixxx_id, mixxx_id);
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
        let tracks = rbxport_tracks(db.connection()).unwrap();
        let first = tracks.iter().find(|track| track.content_id == rbl_db::fixture::track_id(0)).unwrap();
        assert_eq!(first.play_count, 9);
        // Two history sessions, 2026-09-01 and 2026-09-02, both holding track 0.
        assert_eq!(first.last_played_at.as_deref(), Some("2026-09-02 20:38:59"));
        let third = tracks.iter().find(|track| track.content_id == rbl_db::fixture::track_id(2)).unwrap();
        assert_eq!(third.last_played_at.as_deref(), Some("2026-09-01 20:38:59"), "only the first session");
    }
}
