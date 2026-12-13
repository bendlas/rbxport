//! File › Import Mixxx Library…: a Mixxx collection into this library.
//!
//! Mixxx is not a format rbxport reads from a file picker alone: its database
//! has a version, a set of lists and files that may or may not be on this
//! machine, so the interface shows the tree first and imports what the DJ
//! ticks. The import itself is [`rbl_db::importer`], the same path a rekordbox
//! XML collection takes, so the same-named list question, the progress line,
//! the reload and the history entry behave as they do there.

use std::sync::Arc;

use rbl_db::importer::import_with_grids;
use rbl_mixxx::{Library as MixxxLibrary, MixxxError};
use tauri::State;

use crate::dto::{ExportProgressDto, ImportedTrackDto, MixxxLibraryDto, TreeNodeDto, XmlImportReportDto};
use crate::state::AppState;
use crate::commands::{blocking, write_error};
use crate::{AppError, AppResult, ErrorKind};

/// The error a failed open turns into, in the words the status line shows.
fn mixxx_error(error: &MixxxError) -> AppError {
    let message = match error {
        MixxxError::UnsupportedSchema { .. } => "That Mixxx library was made by a Mixxx this version does not know.",
        MixxxError::NotMixxx => "That file is not a Mixxx library.",
        MixxxError::Busy => "Mixxx is using its library. Quit Mixxx and try again.",
        MixxxError::Sql(..) => "That Mixxx library could not be read.",
    };
    AppError::new(ErrorKind::Malformed, message).with_detail(error.to_string())
}

/// Which library to open when the caller names none: the one opened last
/// while it is still there, else the first of Mixxx's own places.
///
/// A path picked in one window has to reach the other, and the manager window
/// cannot be handed one, so the choice is remembered in [`AppState`]; a
/// library that has since moved falls back to the search rather than failing.
fn preferred_library(
    remembered: Option<std::path::PathBuf>,
    candidates: impl IntoIterator<Item = std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    remembered
        .filter(|path| path.is_file())
        .or_else(|| candidates.into_iter().find(|path| path.is_file()))
}

/// Mixxx's own database where Mixxx keeps it, `None` when there is none to
/// open (a fresh machine, or a different data directory).
#[tauri::command]
pub async fn mixxx_default_library(state: State<'_, Arc<AppState>>) -> AppResult<Option<String>> {
    let state = Arc::clone(&state);
    blocking("mixxx_default_library", move || {
        Ok(preferred_library(state.mixxx_library(), rbl_mixxx::candidate_library_paths())
            .map(|path| path.to_string_lossy().into_owned()))
    })
    .await
}

/// The Mixxx library at `path`, read for its tree. Nothing is written.
#[tauri::command]
pub async fn mixxx_library_at(state: State<'_, Arc<AppState>>, path: String) -> AppResult<MixxxLibraryDto> {
    state.remember_mixxx_library(&path);
    blocking("mixxx_library_at", move || {
        let library = MixxxLibrary::open(&path).map_err(|error| mixxx_error(&error))?;
        let playlists = library.playlists().map_err(|error| mixxx_error(&error))?;
        let crates = library.crates().map_err(|error| mixxx_error(&error))?;
        let tracks = library.track_ids().map_err(|error| mixxx_error(&error))?;
        let mut tree = Vec::with_capacity(playlists.len() + crates.len() + 2);
        if !playlists.is_empty() {
            tree.push(TreeNodeDto {
                id: "mixxx:folder:playlists".to_owned(),
                name: rbl_mixxx::PLAYLISTS_FOLDER.to_owned(),
                kind: "folder",
                depth: 1,
                expanded: None,
                child_count: u32::try_from(playlists.len()).ok(),
            });
            for list in &playlists {
                tree.push(TreeNodeDto {
                    id: format!("mixxx:p:{}", list.id),
                    name: list.name.clone(),
                    kind: "playlist",
                    depth: 2,
                    expanded: None,
                    child_count: None,
                });
            }
        }
        if !crates.is_empty() {
            tree.push(TreeNodeDto {
                id: "mixxx:folder:crates".to_owned(),
                name: rbl_mixxx::CRATES_FOLDER.to_owned(),
                kind: "folder",
                depth: 1,
                expanded: None,
                child_count: u32::try_from(crates.len()).ok(),
            });
            for list in &crates {
                tree.push(TreeNodeDto {
                    id: format!("mixxx:c:{}", list.id),
                    name: list.name.clone(),
                    kind: "playlist",
                    depth: 2,
                    expanded: None,
                    child_count: None,
                });
            }
        }
        Ok(MixxxLibraryDto {
            path,
            schema_version: library.settings().schema_version,
            tree,
            tracks: u32::try_from(tracks.len()).unwrap_or(u32::MAX),
        })
    })
    .await
}

/// The lists whose ids a caller ticked, split into playlists and crates.
fn chosen(ids: &[String]) -> (Vec<i64>, Vec<i64>) {
    let mut playlists = Vec::new();
    let mut crates = Vec::new();
    for id in ids {
        if let Some(id) = id.strip_prefix("mixxx:p:").and_then(|id| id.parse().ok()) {
            playlists.push(id);
        } else if let Some(id) = id.strip_prefix("mixxx:c:").and_then(|id| id.parse().ok()) {
            crates.push(id);
        }
    }
    (playlists, crates)
}

/// Imports the ticked Mixxx playlists and crates — `mixxx:p:<id>` and
/// `mixxx:c:<id>` ids from [`mixxx_library_at`]'s tree — with their tracks,
/// beat grids, cues, keys, ratings and colours.
///
/// Ticking only the two folders imports everything: the folders are the
/// "whole library" shortcuts, and an empty selection means the same.
#[tauri::command]
pub async fn import_mixxx<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, Arc<AppState>>,
    path: String,
    ids: Vec<String>,
    replace: Option<bool>,
) -> AppResult<XmlImportReportDto> {
    let (playlists, crates) = chosen(&ids);
    let (state_for_reload, writing) = (Arc::clone(&state), Arc::clone(&state));
    let progress_app = app.clone();
    let path_for_progress = path.clone();
    let (report, changed_playlists) = blocking("import_mixxx", move || {
        let mixxx = MixxxLibrary::open(&path).map_err(|error| mixxx_error(&error))?;
        let collection = rbl_mixxx::collection(&mixxx, &playlists, &crates).map_err(|error| mixxx_error(&error))?;
        if collection.is_empty() {
            return Err(AppError::new(ErrorKind::Malformed, "That Mixxx library holds nothing to import."));
        }
        let mut on_progress = |done: usize, total: usize| {
            let _ = tauri::Emitter::emit(
                &progress_app,
                "import:progress",
                ExportProgressDto {
                    path: path_for_progress.clone(),
                    state: "writing",
                    done: u32::try_from(done).unwrap_or(u32::MAX),
                    total: u32::try_from(total).unwrap_or(u32::MAX),
                    title: String::new(),
                    ..Default::default()
                },
            );
        };
        // The same gate every library edit takes, held across the question
        // and the write so nothing can make a same-named list in between.
        let _gate = writing.edit_gate.lock();
        let outcome = writing
            .write(|writer| {
                if !replace.unwrap_or(false) {
                    let same_named = collection.same_named_lists(writer)?;
                    if !same_named.is_empty() {
                        return Ok(Err(same_named));
                    }
                }
                on_progress(0, collection.tracks.len());
                let share = writer.library().location().share_root.clone();
                let report = import_with_grids(writer, &collection, &mut on_progress, &mut |writer, content, grid| {
                    rbl_export::import_grid::import_grid(writer, &share, content, grid)
                        .map(|()| true)
                        .map_err(|error| rbl_db::DbError::WriteRefused(error.to_string()))
                })?;
                Ok(Ok(report))
            })
            .map_err(write_error)?;
        let mut report = match outcome {
            Ok(report) => report,
            Err(same_named) => {
                return Ok((XmlImportReportDto {
                    imported: 0,
                    existing: 0,
                    skipped: Vec::new(),
                    playlists: 0,
                    cues: 0,
                    tracks: Vec::new(),
                    same_named,
                }, false));
            }
        };
        let changed_playlists = report.playlist_tracks > 0 || report.playlists_replaced > 0;
        let replacements = std::mem::take(&mut report.replacements);
        if !replacements.is_empty() {
            writing
                .edit_history
                .lock()
                .record(crate::state::LibraryEdit::ReplacePlaylistContents(replacements), crate::commands::REPLACE_PLAYLIST_CONTENTS);
        } else if report.imported > 0 || report.playlists > 0 || changed_playlists {
            crate::commands::wrote_outside_history(&writing, false);
        }
        Ok((
            XmlImportReportDto {
                imported: u32::try_from(report.imported).unwrap_or(u32::MAX),
                existing: u32::try_from(report.existing).unwrap_or(u32::MAX),
                skipped: report.skipped,
                playlists: u32::try_from(report.playlists).unwrap_or(u32::MAX),
                cues: u32::try_from(report.cues).unwrap_or(u32::MAX),
                tracks: report.tracks.into_iter().map(|(id, title)| ImportedTrackDto { id, title }).collect(),
                same_named: Vec::new(),
            },
            changed_playlists,
        ))
    })
    .await?;
    if report.imported > 0 || report.playlists > 0 || changed_playlists {
        crate::commands::reload(app.clone(), Arc::clone(&state_for_reload)).await?;
        crate::commands::announce_history(&app, &state_for_reload);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::preferred_library;

    /// A library the DJ chose comes first, even where Mixxx's own is also
    /// there, because the choice is the more recent answer.
    #[test]
    fn a_remembered_library_wins_over_the_search() {
        let dir = tempfile::tempdir().expect("temp dir");
        let chosen = dir.path().join("elsewhere.sqlite");
        let mixxx_own = dir.path().join("mixxxdb.sqlite");
        std::fs::write(&chosen, b"").expect("chosen");
        std::fs::write(&mixxx_own, b"").expect("own");
        assert_eq!(
            preferred_library(Some(chosen.clone()), [mixxx_own.clone()]),
            Some(chosen),
        );
    }

    /// A library that has since been moved or deleted does not keep the
    /// manager from finding the one Mixxx is running on.
    #[test]
    fn a_remembered_library_that_is_gone_falls_back_to_the_search() {
        let dir = tempfile::tempdir().expect("temp dir");
        let gone = dir.path().join("gone.sqlite");
        let mixxx_own = dir.path().join("mixxxdb.sqlite");
        std::fs::write(&mixxx_own, b"").expect("own");
        assert_eq!(
            preferred_library(Some(gone), [mixxx_own.clone()]),
            Some(mixxx_own),
        );
    }

    /// Nothing remembered and nothing beside it: no library, which is what a
    /// machine that has never run Mixxx answers.
    #[test]
    fn no_library_anywhere_is_none() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert_eq!(preferred_library(None, [PathBuf::from(dir.path().join("none"))]), None);
    }
}
