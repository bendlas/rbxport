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

use crate::dto::{
    ExportProgressDto, ImportedTrackDto, MixxxLibraryDto, MixxxTrackDto, TreeNodeDto, XmlImportReportDto,
};
use crate::state::AppState;
use crate::commands::{blocking, write_error};
use crate::{AppError, AppResult, ErrorKind};

/// The error a failed open turns into, in the words the status line shows.
pub(crate) fn mixxx_error(error: &MixxxError) -> AppError {
    let message = match error {
        MixxxError::UnsupportedSchema { .. } => "That Mixxx library was made by a Mixxx this version does not know.",
        MixxxError::NotMixxx => "That file is not a Mixxx library.",
        MixxxError::Busy => "Mixxx is using its library. Quit Mixxx and try again.",
        MixxxError::Sql(..) => "That Mixxx library could not be read.",
    };
    AppError::new(ErrorKind::Malformed, message).with_detail(error.to_string())
}

/// Which library to open when the caller names none: the one opened last
/// while it is still there, else one the caller knows about, else the first
/// of Mixxx's own places.
///
/// A path picked in one window has to reach the other, and the manager window
/// cannot be handed one, so the choice is remembered in [`AppState`]. That
/// memory lasts as long as the app does, so the libraries a DJ added are also
/// passed in — they are what Preferences stores — and a library that has since
/// moved falls back to the search rather than failing.
fn preferred_library(
    remembered: Option<std::path::PathBuf>,
    known: impl IntoIterator<Item = std::path::PathBuf>,
    candidates: impl IntoIterator<Item = std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    remembered
        .into_iter()
        .chain(known)
        .chain(candidates)
        .find(|path| path.is_file())
}

/// Mixxx's own database where Mixxx keeps it, `None` when there is none to
/// open (a fresh machine, or a different data directory).
#[tauri::command]
pub async fn mixxx_default_library(
    state: State<'_, Arc<AppState>>,
    known: Option<Vec<String>>,
) -> AppResult<Option<String>> {
    let state = Arc::clone(&state);
    blocking("mixxx_default_library", move || {
        let known = known.unwrap_or_default().into_iter().map(std::path::PathBuf::from);
        Ok(preferred_library(state.mixxx_library(), known, rbl_mixxx::candidate_library_paths())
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

/// The tracks of one Mixxx list — a playlist, a crate, or the folder over
/// either — in the order Mixxx keeps them. Nothing is written.
///
/// The rows are Mixxx's, not the library's: a DJ browses them here when the
/// files are another machine's, which is why a file that is not on this
/// machine is a `missing` row rather than no row.
#[tauri::command]
pub async fn mixxx_tracks(path: String, list: String) -> AppResult<Vec<MixxxTrackDto>> {
    blocking("mixxx_tracks", move || {
        let library = MixxxLibrary::open(&path).map_err(|error| mixxx_error(&error))?;
        let ids = list_members(&library, &list)?;
        let rows = library.tracks(&ids).map_err(|error| mixxx_error(&error))?;
        Ok(rows
            .into_iter()
            .map(|row| MixxxTrackDto {
                key: row.key_name(),
                id: row.id,
                title: row.title,
                artist: row.artist,
                album: row.album,
                bpm: row.bpm,
                length_ms: length_ms(row.duration_secs),
                missing: !std::path::Path::new(&row.location).is_file(),
                path: row.location,
            })
            .collect())
    })
    .await
}

/// A Mixxx length, which is a number of seconds, in milliseconds.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a length is a positive number of seconds; the clamp keeps it in u32's range"
)]
fn length_ms(seconds: f64) -> u32 {
    (seconds.max(0.0) * 1000.0).round().min(f64::from(u32::MAX)) as u32
}

/// The track ids a tree id names: one list's members, or every member of the
/// folder over one kind of list, each track once.
fn list_members(library: &MixxxLibrary, list: &str) -> AppResult<Vec<i64>> {
    // `lists` are playlist or crate ids, all of one kind; `None` is a tree id
    // that names no list at all.
    let families: Option<(Vec<i64>, bool)> = match list {
        FOLDER_PLAYLISTS => Some((library.playlists().map_err(|error| mixxx_error(&error))?.iter().map(|row| row.id).collect(), true)),
        FOLDER_CRATES => Some((library.crates().map_err(|error| mixxx_error(&error))?.iter().map(|row| row.id).collect(), false)),
        _ => list
            .strip_prefix("mixxx:p:")
            .and_then(|id| id.parse().ok())
            .map(|id| (vec![id], true))
            .or_else(|| list.strip_prefix("mixxx:c:").and_then(|id| id.parse().ok()).map(|id| (vec![id], false))),
    };
    let Some((lists, is_playlist)) = families else {
        return Err(AppError::new(ErrorKind::Malformed, "That is not a list in the Mixxx library."));
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for id in lists {
        let tracks = if is_playlist { library.playlist_tracks(id) } else { library.crate_tracks(id) };
        for track in tracks.map_err(|error| mixxx_error(&error))? {
            if seen.insert(track) {
                out.push(track);
            }
        }
    }
    Ok(out)
}

/// The ids [`mixxx_library_at`] gives the folder over the playlists.
pub(crate) const FOLDER_PLAYLISTS: &str = "mixxx:folder:playlists";
/// The same for the folder over the crates.
pub(crate) const FOLDER_CRATES: &str = "mixxx:folder:crates";

/// The lists whose ids a caller ticked, split by family: `None` for a family
/// is every list of that kind, `Some` is exactly those ids and no others.
///
/// The two are kept apart because they were once one case (an empty list meant
/// "everything"), which made a single ticked playlist bring the whole crate
/// list along. A ticked folder is the other way of saying "all of these": the
/// folder over the playlists is the playlists, not the crates.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Chosen {
    pub(crate) playlists: Option<Vec<i64>>,
    pub(crate) crates: Option<Vec<i64>>,
}

pub(crate) fn chosen(ids: &[String]) -> Chosen {
    if ids.is_empty() {
        // Nothing ticked: the whole library, as the column promises.
        return Chosen::default();
    }
    // A family that no tick mentions is empty, not everything: it is the only
    // way a tick means "and nothing else".
    let mut playlists = Vec::new();
    let mut crates = Vec::new();
    let (mut all_playlists, mut all_crates) = (false, false);
    for id in ids {
        match id.as_str() {
            FOLDER_PLAYLISTS => all_playlists = true,
            FOLDER_CRATES => all_crates = true,
            _ => {
                if let Some(id) = id.strip_prefix("mixxx:p:").and_then(|id| id.parse().ok()) {
                    playlists.push(id);
                } else if let Some(id) = id.strip_prefix("mixxx:c:").and_then(|id| id.parse().ok()) {
                    crates.push(id);
                }
            }
        }
    }
    Chosen {
        playlists: if all_playlists { None } else { Some(playlists) },
        crates: if all_crates { None } else { Some(crates) },
    }
}

/// Imports the ticked Mixxx playlists and crates — `mixxx:p:<id>` and
/// `mixxx:c:<id>` ids from [`mixxx_library_at`]'s tree — with their tracks,
/// beat grids, cues, keys, ratings and colours.
///
/// A ticked folder imports every list of its own kind, and an empty selection
/// imports the whole library, tracks in no list included.
#[tauri::command]
pub async fn import_mixxx<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, Arc<AppState>>,
    path: String,
    ids: Vec<String>,
    replace: Option<bool>,
    at_root: Option<bool>,
) -> AppResult<XmlImportReportDto> {
    let Chosen { playlists, crates } = chosen(&ids);
    let (state_for_reload, writing) = (Arc::clone(&state), Arc::clone(&state));
    let progress_app = app.clone();
    let path_for_progress = path.clone();
    let (report, changed_playlists) = blocking("import_mixxx", move || {
        let mixxx = MixxxLibrary::open(&path).map_err(|error| mixxx_error(&error))?;
        // A copy from the source pane severs the link, so it lands among the
        // DJ's own playlists; the Sync Manager's import keeps the folder over
        // each kind of list.
        let build = if at_root.unwrap_or(false) { rbl_mixxx::collection_at_root } else { rbl_mixxx::collection };
        let collection = build(&mixxx, playlists.as_deref(), crates.as_deref()).map_err(|error| mixxx_error(&error))?;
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
                    // Playlists only: the "Mixxx" folder is scaffolding, and
                    // asking to replace it every time is a question with no
                    // answer.
                    let same_named = collection.same_named_playlists(writer)?;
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
                // Remember the merge base for a later writeback. A sidecar
                // that cannot be written does not undo an import that already
                // committed; the next import or first sync records it again.
                let records = crate::mixxx_sync::import_records(writer.library().connection(), &share, &mixxx, &collection, &report)?;
                if let Err(error) = rbl_mixxx_write::record_import(
                    &rbl_mixxx_write::default_state_root(),
                    std::path::Path::new(&path),
                    mixxx.settings().schema_version,
                    &records,
                ) {
                    tracing::warn!(error = %error, "could not record the Mixxx sync baseline");
                }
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

/// A Mixxx track's beat grid as the deck's `track_beats` bytes: seven bytes a
/// beat (little-endian ms, beat number, little-endian tempo x100), on rbxport's
/// true-audio timeline.
#[tauri::command]
pub async fn mixxx_track_beats(path: String, id: i64) -> AppResult<tauri::ipc::Response> {
    blocking("mixxx_track_beats", move || {
        let library = MixxxLibrary::open(&path).map_err(|error| mixxx_error(&error))?;
        let row = library
            .track(id)
            .map_err(|error| mixxx_error(&error))?
            .ok_or_else(|| AppError::new(ErrorKind::NotFound, "That track is not in the Mixxx library."))?;
        Ok(mixxx_beats_bytes(&row))
    })
    .await
    .map(tauri::ipc::Response::new)
}

fn mixxx_beats_bytes(row: &rbl_mixxx::TrackRow) -> Vec<u8> {
    let Some(samplerate) = row.samplerate.filter(|rate| *rate > 0) else { return Vec::new() };
    let Some(version) = row.beats_version.as_deref() else { return Vec::new() };
    let Some(beats) = row.beats.as_deref() else { return Vec::new() };
    let Some(grid) = rbl_mixxx::decode_grid(version, beats) else { return Vec::new() };
    let shift = rbl_mixxx::Offset::for_path(&row.location).millis
        - rbl_core::mpeg::rekordbox_offset_ms(std::path::Path::new(&row.location));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped into the u32 range")]
    let duration_ms = (row.duration_secs.max(0.0) * 1000.0).round().clamp(0.0, f64::from(u32::MAX)) as u32;
    let mut times: Vec<(u32, u16)> = Vec::new();
    match grid {
        rbl_mixxx::Grid::Constant(grid) => {
            let Some(bpm_x100) = bpm_x100(grid.bpm) else { return Vec::new() };
            let anchor = rbl_mixxx::time_of(grid.first_beat_frame, samplerate);
            if duration_ms == 0 {
                let ms = shift_ms(i64::from(anchor), shift);
                times.push((ms, bpm_x100));
            } else {
                let period = 60_000.0 / (f64::from(bpm_x100) / 100.0);
                let mut k = 0_u32;
                loop {
                    #[allow(clippy::cast_possible_truncation, reason = "bounded by the 100,000-beat cap")]
                    let offset = (f64::from(k) * period).round() as i64;
                    let raw = i64::from(anchor) + offset;
                    if raw > i64::from(duration_ms) || k > 100_000 {
                        break;
                    }
                    let ms = shift_ms(raw, shift);
                    if times.last().is_none_or(|(last, _)| ms > *last) {
                        times.push((ms, bpm_x100));
                    }
                    k += 1;
                }
            }
        }
        rbl_mixxx::Grid::Variable(map) => {
            let Some(bpm_x100) = bpm_x100(row.bpm.unwrap_or(0.0)) else { return Vec::new() };
            for frame in map.beats {
                let raw = i64::from(rbl_mixxx::time_of(frame, samplerate));
                let ms = shift_ms(raw, shift);
                if times.last().is_none_or(|(last, _)| ms > *last) {
                    times.push((ms, bpm_x100));
                }
            }
        }
    }
    let mut out = Vec::with_capacity(times.len() * 7);
    for (index, (time_ms, tempo_x100)) in times.iter().enumerate() {
        out.extend_from_slice(&time_ms.to_le_bytes());
        out.push(u8::try_from(index % 4 + 1).unwrap_or(1));
        out.extend_from_slice(&tempo_x100.to_le_bytes());
    }
    out
}

fn shift_ms(raw: i64, shift: i64) -> u32 {
    u32::try_from((raw + shift).max(0)).unwrap_or(u32::MAX)
}

fn bpm_x100(bpm: f64) -> Option<u16> {
    if !bpm.is_finite() || bpm <= 0.0 {
        return None;
    }
    let value = (bpm * 100.0).round();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "checked to fit u16")]
    let value = value as u16;
    (value >= 1).then_some(value)
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "a test that cannot make a temp dir has nothing to say")]
mod tests {
    use super::{chosen, Chosen, preferred_library};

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
            preferred_library(Some(chosen.clone()), [], [mixxx_own.clone()]),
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
            preferred_library(Some(gone), [], [mixxx_own.clone()]),
            Some(mixxx_own),
        );
    }

    /// A library the DJ added earlier but has not opened in this run: still
    /// preferred over Mixxx's own place, which may well be a different one.
    #[test]
    fn a_library_from_preferences_wins_over_the_search() {
        let dir = tempfile::tempdir().expect("temp dir");
        let added = dir.path().join("usb.sqlite");
        let mixxx_own = dir.path().join("mixxxdb.sqlite");
        std::fs::write(&added, b"").expect("added");
        std::fs::write(&mixxx_own, b"").expect("own");
        assert_eq!(
            preferred_library(None, [added.clone()], [mixxx_own.clone()]),
            Some(added),
        );
    }

    /// Nothing remembered and nothing beside it: no library, which is what a
    /// machine that has never run Mixxx answers.
    #[test]
    fn no_library_anywhere_is_none() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert_eq!(preferred_library(None, [], [dir.path().join("none")]), None);
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    /// One ticked playlist is that playlist. The crates are not the default
    /// for "playlists were chosen": that pairing imported the whole crate list
    /// along with a single list, which is how this was found.
    #[test]
    fn one_ticked_playlist_is_only_that_playlist() {
        assert_eq!(
            chosen(&ids(&["mixxx:p:5"])),
            Chosen { playlists: Some(vec![5]), crates: Some(Vec::new()) },
        );
    }

    /// A ticked crate leaves the playlists empty, not "all of them".
    #[test]
    fn one_ticked_crate_is_only_that_crate() {
        assert_eq!(
            chosen(&ids(&["mixxx:c:7"])),
            Chosen { playlists: Some(Vec::new()), crates: Some(vec![7]) },
        );
    }

    /// Nothing ticked is the whole library, the one case that means "all".
    #[test]
    fn nothing_ticked_is_everything() {
        assert_eq!(chosen(&[]), Chosen { playlists: None, crates: None });
    }

    /// A ticked folder is all of its own family and no other.
    #[test]
    fn a_ticked_folder_is_its_own_family() {
        assert_eq!(
            chosen(&ids(&["mixxx:folder:playlists"])),
            Chosen { playlists: None, crates: Some(Vec::new()) },
        );
        assert_eq!(
            chosen(&ids(&["mixxx:folder:crates", "mixxx:p:3"])),
            Chosen { playlists: Some(vec![3]), crates: None },
        );
    }

    /// Anything that is not one of Mixxx's own ids selects nothing rather than
    /// falling back to the whole library.
    #[test]
    fn an_id_that_names_no_list_selects_nothing() {
        assert_eq!(
            chosen(&ids(&["playlist:1", "mixxx:p:oops"])),
            Chosen { playlists: Some(Vec::new()), crates: Some(Vec::new()) },
        );
    }
}
