//! What an import of a Mixxx library would write, field by field.
//!
//! Writes nothing: it opens the Mixxx library read-only, maps it exactly as
//! `rbl_mixxx::collection` does, and prints what would land. This is the
//! report that has to be read before the first real import, because it is the
//! only place the whole mapping — every cue time, every grid anchor, every
//! unknown the mapping ran into — is visible without touching a library.
//!
//! ```text
//! cargo run -p rbl-mixxx --example report -- /path/to/mixxxdb.sqlite
//! ```
#![allow(clippy::pedantic, clippy::print_stdout, clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use rbl_mixxx::{Library, MixxxError};

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let path = args.next().map_or_else(
        || {
            rbl_mixxx::candidate_library_paths()
                .into_iter()
                .find(|path| path.is_file())
                .unwrap_or_else(|| PathBuf::from("mixxxdb.sqlite"))
        },
        PathBuf::from,
    );
    let library = Library::open(&path).map_err(|error| match error {
        MixxxError::UnsupportedSchema { found, known } => {
            format!("{}: schema {found}, which is not {known}", path.display())
        }
        other => other.to_string(),
    })?;
    println!("Mixxx library {}", path.display());
    println!(
        "  schema {} (last used {})",
        library.settings().schema_version,
        library.settings().last_used_version.map_or_else(|| "unknown".to_owned(), |v| v.to_string())
    );
    let playlists = library.playlists().map_err(|e| e.to_string())?;
    let crates = library.crates().map_err(|e| e.to_string())?;
    let all = library.track_ids().map_err(|e| e.to_string())?;
    println!("  {} tracks, {} playlists, {} crates", all.len(), playlists.len(), crates.len());
    for list in &playlists {
        let members = library.playlist_tracks(list.id).map_err(|e| e.to_string())?;
        println!("  playlist {:<40} {:>5} tracks", list.name, members.len());
    }
    for list in &crates {
        let members = library.crate_tracks(list.id).map_err(|e| e.to_string())?;
        println!("  crate    {:<40} {:>5} tracks", list.name, members.len());
    }

    let collection = rbl_mixxx::collection(&library, None, None).map_err(|e| e.to_string())?;
    let missing = collection
        .tracks
        .iter()
        .filter(|track| track.path.as_deref().is_none_or(|path| !path.is_file()))
        .count();
    let with_grid = collection.tracks.iter().filter(|track| track.grid.is_some()).count();
    let cues: usize = collection.tracks.iter().map(|track| track.cues.len()).sum();
    println!(
        "\nwould import {} tracks ({} with no file on this machine), {} with a grid, {cues} cues, {} list nodes:",
        collection.tracks.len(),
        missing,
        with_grid,
        collection.nodes.len()
    );
    for (index, track) in collection.tracks.iter().enumerate().take(20) {
        let grid = track.grid.as_ref().map_or_else(String::new, |grid| {
            format!("{:.2} BPM @ {} ms{}", f64::from(grid.bpm_x100) / 100.0, grid.anchor_ms, if grid.beats.is_empty() { "" } else { " (map)" })
        });
        println!(
            "  {:>4}. {:<40} {:>3}★ {:<4} {:>3} cues {grid} {}",
            index + 1,
            truncate(&track.label(), 40),
            track.rating.unwrap_or(0),
            track.key.as_deref().unwrap_or("-"),
            track.cues.len(),
            track.path.as_deref().map_or_else(String::new, |path| path.display().to_string()),
        );
    }
    if collection.tracks.len() > 20 {
        println!("  … and {} more", collection.tracks.len() - 20);
    }
    Ok(())
}

fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_owned();
    }
    text.chars().take(width.saturating_sub(1)).chain(['…']).collect()
}
