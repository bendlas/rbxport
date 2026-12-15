//! Beat grids for tracks imported from another application.
//!
//! An import brings a grid the DJ built elsewhere — a mixxx library's
//! beatgrid, say — and rbxport has to put it where rekordbox reads one: the
//! `PQTZ` section of the track's analysis file. The waveform sections come
//! later, from rbxport's own analyser; this writes a grid and nothing else, in
//! the shape the analyser's own publication writes (see
//! `analysis.rs::save_analysis_files`), so the file it leaves is one rekordbox
//! accepts and a later analysis fills in rather than replaces.
//!
//! No journal is taken here: this runs inside an import, whose caller holds
//! the edit gate, and the file was written by nobody before — a track being
//! imported has no analysis yet.

use std::path::Path;

use rbl_anlz::Beat;
use rbl_db::importer::ImportedGrid;
use rbl_db::write::{AnalysisWrite, Writer};

/// Why a grid could not be written.
#[derive(Debug, thiserror::Error)]
pub enum ImportGridError {
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Io(String),
    #[error("{0}")]
    Database(#[from] rbl_db::DbError),
}

/// Writes `grid` as the track's analysis and registers it: the `.DAT`, `.EXT`
/// and `.2EX` beside the library's analysis files, and the row that points at
/// them.
///
/// `share_root` is the library's, which the analysis path is relative to.
pub fn import_grid(writer: &mut Writer, share_root: &Path, content: &str, grid: &ImportedGrid) -> Result<(), ImportGridError> {
    // The importer's grid is on rekordbox's timeline (what a USB stick's
    // ANLZ needs); rbxport's own `.DAT` and deck play true audio. Subtract
    // the track's rekordbox/true offset, which is zero for everything but
    // MP3 with an untrimmed delay/frame map.
    let grid = on_true_timeline(grid, writer.cue_offset_ms(content));
    let beats = beats_of(&grid)?;
    let relative = writer.analysis_data_path_for(content)?;
    let dat = rbl_anlz::resolve(share_root, &relative).map_err(|error| ImportGridError::Refused(error.to_string()))?;
    let parent = dat.parent().filter(|parent| !parent.as_os_str().is_empty()).ok_or_else(|| {
        ImportGridError::Refused(format!("{relative} has no directory to write into"))
    })?;
    std::fs::create_dir_all(parent).map_err(|error| ImportGridError::Io(format!("{}: {error}", parent.display())))?;

    // `?/<file name>`, as rekordbox records it for a track it analysed: all
    // 300 sampled reference `.DAT` files carry that form.
    let file_name = writer
        .library()
        .stored_path(content)?
        .and_then(|stored| {
            std::path::Path::new(&stored.folder_path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "track".to_owned());
    let ppth = format!("?/{file_name}");
    let mut builder = rbl_anlz::AnlzBuilder::new();
    builder.path(&ppth).vbr_table_zero().beat_grid(&beats).cue_lists(false);
    let dat_bytes = builder.finish();

    let mut extended = rbl_anlz::AnlzBuilder::new();
    extended.path(&ppth).cue_lists(true).extended_grid_empty();
    let ext_bytes = extended.finish();

    let ext = rbl_anlz::sibling(&dat, "EXT");
    write(&dat, &dat_bytes)?;
    write(&ext, &ext_bytes)?;

    writer.set_complete_local_analysis(
        content,
        &AnalysisWrite { bpm_x100: grid.bpm_x100, key: None, analysis_path: &relative, length_sec: None },
    )?;
    Ok(())
}

/// The same grid with rekordbox-timeline times moved to rbxport's true-audio
/// timeline.
fn on_true_timeline(grid: &ImportedGrid, offset_ms: i64) -> ImportedGrid {
    ImportedGrid {
        anchor_ms: rbl_core::mpeg::stored_ms_to_true(grid.anchor_ms, offset_ms),
        bpm_x100: grid.bpm_x100,
        beats: grid
            .beats
            .iter()
            .map(|time_ms| rbl_core::mpeg::stored_ms_to_true(*time_ms, offset_ms))
            .collect(),
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), ImportGridError> {
    std::fs::write(path, bytes).map_err(|error| ImportGridError::Io(format!("{}: {error}", path.display())))
}

/// The grid's beats, numbered from a downbeat.
///
/// A grid of an anchor and a tempo is written as the one beat rekordbox needs
/// to know where bar 1 beat 1 is: the tempo carries the spacing, so a second
/// beat would add nothing and would only be wrong by a rounding error at the
/// end of the track. A grid that carries its own beat times keeps them, one
/// `PQTZ` entry each, numbered 1 to 4 across the bar.
pub fn beats_of(grid: &ImportedGrid) -> Result<Vec<Beat>, ImportGridError> {
    let tempo = u16::try_from(grid.bpm_x100).map_err(|_| {
        ImportGridError::Refused(format!("{} BPM×100 does not fit a beat grid", grid.bpm_x100))
    })?;
    if !(rbl_anlz::grid::MIN_BPM_X100..=rbl_anlz::grid::MAX_BPM_X100).contains(&tempo) {
        return Err(ImportGridError::Refused(format!(
            "{:.2} BPM is outside the 40 to 499 a beat grid holds",
            f64::from(grid.bpm_x100) / 100.0
        )));
    }
    if grid.beats.is_empty() {
        return Ok(vec![Beat { beat_number: 1, tempo_x100: tempo, time_ms: grid.anchor_ms }]);
    }
    let mut previous = None;
    let beats: Vec<Beat> = grid
        .beats
        .iter()
        .enumerate()
        .filter_map(|(index, time_ms)| {
            // A map that repeats a time or goes backwards is not a grid; the
            // first of each run of times is kept.
            if previous.is_some_and(|last| *time_ms <= last) {
                return None;
            }
            previous = Some(*time_ms);
            let beat_number = u16::try_from(index % 4 + 1).unwrap_or(1);
            Some(Beat { beat_number, tempo_x100: tempo, time_ms: *time_ms })
        })
        .collect();
    if beats.len() < 2 {
        return Err(ImportGridError::Refused("a beat map needs at least two beats".to_owned()));
    }
    Ok(beats)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_constant_grid_is_one_beat_and_a_tempo() {
        let beats = beats_of(&ImportedGrid::constant(1234, 12_800)).unwrap();
        assert_eq!(beats, vec![Beat { beat_number: 1, tempo_x100: 12_800, time_ms: 1234 }]);
    }

    #[test]
    fn a_beat_map_keeps_its_times_numbered_across_the_bar() {
        let grid = ImportedGrid { anchor_ms: 0, bpm_x100: 12_000, beats: vec![0, 500, 1000, 1500, 2000] };
        let beats = beats_of(&grid).unwrap();
        assert_eq!(beats.iter().map(|beat| beat.time_ms).collect::<Vec<_>>(), [0, 500, 1000, 1500, 2000]);
        assert_eq!(beats.iter().map(|beat| beat.beat_number).collect::<Vec<_>>(), [1, 2, 3, 4, 1]);
    }

    #[test]
    fn an_imported_grid_moves_to_true_audio_for_its_mp3_offset() {
        let grid = ImportedGrid { anchor_ms: 51, bpm_x100: 12_000, beats: vec![51, 551, 1_051] };
        let shifted = on_true_timeline(&grid, 51);
        assert_eq!(shifted.anchor_ms, 0);
        assert_eq!(shifted.beats, vec![0, 500, 1_000]);
        // Before true zero clamps to zero rather than wrapping.
        let early = on_true_timeline(&ImportedGrid::constant(20, 12_000), 51);
        assert_eq!(early.anchor_ms, 0);
        // WAV and other formats have no offset to subtract.
        assert_eq!(on_true_timeline(&grid, 0), grid);
    }

    #[test]
    fn a_tempo_a_grid_cannot_hold_is_refused_rather_than_saturated() {
        assert!(beats_of(&ImportedGrid::constant(0, 3_000)).is_err());
        assert!(beats_of(&ImportedGrid::constant(0, 60_000)).is_err());
        // A repeated time is dropped rather than written twice as a beat, and
        // two beats are what a map needs to be one.
        assert_eq!(beats_of(&ImportedGrid { anchor_ms: 0, bpm_x100: 12_000, beats: vec![0, 0, 100] }).unwrap().len(), 2);
        assert!(beats_of(&ImportedGrid { anchor_ms: 0, bpm_x100: 12_000, beats: vec![0, 0, 0] }).is_err());
    }
}
