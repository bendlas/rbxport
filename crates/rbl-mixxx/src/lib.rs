//! A Mixxx library, read.
//!
//! Mixxx keeps its collection in `mixxxdb.sqlite`: a `library` row per track
//! with tags and analysis, `track_locations` with the file path,
//! `track_locations`/`library` joined by id, `cues` per track, `Playlists` and
//! `PlaylistTracks` for ordered lists, `crates` and `crate_tracks` for
//! unordered ones, and `settings` holding `mixxx.schema.version`. This crate
//! reads that file and nothing else: it opens it read-only, checks the schema
//! version against the ones it knows, and hands out plain values. Writing to
//! Mixxx is not this crate's job (see `docs/plans/mixxx-interop.md`).
//!
//! Everything here is `[OBS]` from `mixxxdj/mixxx` branch `2.5`'s
//! `res/schema.xml` and its DAO sources, and from the reference library this
//! crate's tests are built against. Where a unit conversion is involved the
//! comment says which constant it mirrors.

mod beats;
mod cue;
mod key;
mod library;
mod offset;

pub use beats::{decode as decode_grid, encode_beat_grid, encode_beat_map, time_of, BeatGrid, BeatMap, Grid};
pub use cue::{engine_samples_to_ms, ms_to_engine_samples, Cue, CueType};
pub use key::{from_chromatic, scale_name, to_chromatic};
pub use library::{Library, MixxxError, PlaylistRow, Settings, TrackRow, SCHEMA_VERSIONS};
pub use offset::Offset;

use rbl_db::importer::{Collection, ImportedCue, ImportedGrid, ImportedNode, ImportedTrack};

/// Where Mixxx keeps its database, per platform, as Mixxx's
/// `mixxx::db::kDefaultDbPath` derives it.
///
/// The candidates are not a promise: the caller opens the first that exists
/// and lets the user choose otherwise.
#[must_use]
pub fn candidate_library_paths() -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    // Linux and other Unix: $XDG_DATA_HOME or ~/.local/share, then mixxx/.
    if let Some(data) = dirs::data_dir() {
        out.push(data.join("mixxx").join("mixxxdb.sqlite"));
    }
    // macOS: ~/Library/Application Support/mixxx/.
    if let Some(data) = dirs::data_local_dir() {
        let candidate = data.join("mixxx").join("mixxxdb.sqlite");
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

/// How this crate names the folders it makes when imported into rbxport's
/// library. Both are RBXport's own — Mixxx has no folder concept — and both
/// are visible to the user, so they are spelled once here.
pub const PLAYLISTS_FOLDER: &str = "Mixxx";
pub const CRATES_FOLDER: &str = "Mixxx Crates";

/// The Mixxx library as an rbxport import, ready for
/// [`rbl_db::importer::import`].
///
/// `playlists` and `crates` are the ids the caller chose; an empty pair means
/// everything.
///
/// The result is a tree with a `Mixxx` folder over the playlists and a
/// `Mixxx Crates` folder over the crates, so the two kinds of list stay
/// apart, as they are apart in Mixxx. Crates have no order of their own — the
/// table holds `(crate_id, track_id)` and nothing else — so they are ordered by
/// artist and title, which is the sort Mixxx's crate view uses by default
/// `[OBS: `mixxx.db.model.crate.ColumnsSorting` in the reference library's
/// settings]`.
pub fn collection(
    library: &Library,
    playlists: Option<&[i64]>,
    crates: Option<&[i64]>,
) -> Result<Collection, MixxxError> {
    collection_placed(library, playlists, crates, true)
}

/// The same collection with its lists at the top level, under no folder.
///
/// A copy of one Mixxx playlist into rbxport is a copy: it keeps no record of
/// where it came from, so a `Mixxx` folder over it would be tracking a link
/// that no longer exists. Mixed in among the playlists the DJ already has, the
/// lists are simply playlists, and a name already there is the same-named
/// question every import asks.
pub fn collection_at_root(
    library: &Library,
    playlists: Option<&[i64]>,
    crates: Option<&[i64]>,
) -> Result<Collection, MixxxError> {
    collection_placed(library, playlists, crates, false)
}

/// `folders` decides whether the two lists are wrapped in rbxport folders of
/// their own ([`PLAYLISTS_FOLDER`] and [`CRATES_FOLDER`]) or stand at the top
/// level of the tree.
fn collection_placed(
    library: &Library,
    playlists: Option<&[i64]>,
    crates: Option<&[i64]>,
    folders: bool,
) -> Result<Collection, MixxxError> {
    let all_playlists = library.playlists()?;
    let all_crates = library.crates()?;
    // `None` is "every list of this kind", a list of ids is exactly those and
    // nothing else: a DJ who ticks one playlist does not want the crates they
    // never looked at as well. Telling the two apart is why this is an
    // `Option` rather than an empty slice — the two were one case once and a
    // single ticked playlist brought the whole crate list with it.
    let wanted_playlists: Vec<&PlaylistRow> = match playlists {
        None => all_playlists.iter().collect(),
        Some(ids) => all_playlists.iter().filter(|list| ids.contains(&list.id)).collect(),
    };
    let wanted_crates: Vec<&PlaylistRow> = match crates {
        None => all_crates.iter().collect(),
        Some(ids) => all_crates.iter().filter(|list| ids.contains(&list.id)).collect(),
    };

    let mut collection = Collection::default();
    // `(id, is a playlist)` for each list that becomes a node, and where its
    // node sits, so the members can be attached after the rows are read.
    let mut lists: Vec<(i64, bool, usize)> = Vec::new();
    // A folder over each kind, and the lists one level under it; or the lists
    // themselves at the top level, when this import is a copy that keeps no
    // link back to Mixxx.
    let list_depth = usize::from(folders);
    for (wanted, name, is_playlist) in [
        (&wanted_playlists, PLAYLISTS_FOLDER, true),
        (&wanted_crates, CRATES_FOLDER, false),
    ] {
        if wanted.is_empty() {
            continue;
        }
        if folders {
            collection.nodes.push(ImportedNode {
                name: name.to_owned(),
                folder: true,
                depth: 0,
                track_ids: Vec::new(),
            });
        }
        for list in wanted {
            lists.push((list.id, is_playlist, collection.nodes.len()));
            collection.nodes.push(ImportedNode {
                name: list.name.clone(),
                folder: false,
                depth: list_depth,
                track_ids: Vec::new(),
            });
        }
    }

    // The members of each list, in each list's own order, and every track
    // once: a track in two lists is one row and two memberships.
    let mut order: Vec<i64> = Vec::new();
    let mut seen: std::collections::HashSet<i64> = std::collections::HashSet::new();
    let mut memberships: Vec<(usize, Vec<i64>)> = Vec::with_capacity(lists.len());
    for (id, is_playlist, node) in &lists {
        let members = if *is_playlist { library.playlist_tracks(*id)? } else { library.crate_tracks(*id)? };
        for member in &members {
            if seen.insert(*member) {
                order.push(*member);
            }
        }
        memberships.push((*node, members));
    }
    if playlists.is_none() && crates.is_none() {
        // Everything, including tracks in the collection but in no list: an
        // import of "the Mixxx library" means the whole collection.
        for id in library.track_ids()? {
            if seen.insert(id) {
                order.push(id);
            }
        }
    }

    let rows = library.tracks(&order)?;
    for row in rows {
        let source_id = row.id.to_string();
        let cues = library.cues(row.id)?;
        let grid = match (row.beats.as_deref(), row.samplerate) {
            (Some(bytes), Some(rate)) if rate > 0 => beats::imported_grid(row.beats_version.as_deref(), bytes, rate, row.bpm),
            _ => None,
        };
        collection.tracks.push(imported_track(&row, &source_id, &cues, grid));
    }
    // A list names its tracks by the id they landed under, which is the
    // library's id as text: two imports keep their lists even where a track
    // was already in rbxport's library and so took no new row here.
    for (node, members) in memberships {
        collection.nodes[node].track_ids = members.iter().map(ToString::to_string).collect();
    }
    Ok(collection)
}

/// One `library` row as the importer's track. The row is taken by reference
/// because the offset table reads it too; its strings are copied out, which
/// is what an import of ten thousand rows costs once per row.
fn imported_track(
    row: &TrackRow,
    source_id: &str,
    cues: &[Cue],
    grid: Option<ImportedGrid>,
) -> ImportedTrack {
    let path = std::path::PathBuf::from(row.location.clone());
    let offset_ms = Offset::for_track(row).millis;
    ImportedTrack {
        source_id: source_id.to_owned(),
        path: Some(path),
        title: row.title.clone(),
        artist: row.artist.clone(),
        album: row.album.clone(),
        rating: Some(u8::try_from(row.rating.clamp(0, 5)).unwrap_or(0)),
        comment: row.comment.as_deref().and_then(text_of),
        colour: row.colour.map(|rgb| rbl_db::importer::colour_id_of_rgb(rgb).to_string()),
        genre: text_of(&row.genre),
        year: text_of(&row.year),
        track_no: text_of(&row.tracknumber),
        composer: text_of(&row.composer),
        key: row.key_name(),
        grid: grid.map(|mut grid| {
            grid.anchor_ms = shift(grid.anchor_ms, offset_ms);
            grid
        }),
        cues: cues.iter().filter_map(|cue| imported_cue(cue, offset_ms)).collect(),
        play_count: (row.timesplayed > 0).then_some(u32::try_from(row.timesplayed).unwrap_or(u32::MAX)),
        last_played_at: row.last_played_at.clone(),
    }
}

/// A tag Mixxx left empty is not a value: an import must not overwrite what
/// the file's own tags say with nothing.
fn text_of(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn shift(time_ms: u32, offset_ms: i64) -> u32 {
    let shifted = i64::from(time_ms) + offset_ms;
    u32::try_from(shifted).unwrap_or(if shifted < 0 { 0 } else { u32::MAX })
}

/// One Mixxx cue in the importer's terms, or `None` for a cue type rekordbox
/// has no place for.
fn imported_cue(cue: &Cue, offset_ms: i64) -> Option<ImportedCue> {
    let position_ms = shift(cue.position_ms, offset_ms);
    let end_ms = cue.length_ms.filter(|end| *end > 0).map(|end| shift(cue.position_ms + end, offset_ms));
    let colour = cue_colour_id(cue);
    match cue.kind {
        CueType::HotCue => {
            let mut hot = ImportedCue::from_hot_slot(usize::try_from(cue.hotcue).ok()?)?;
            hot.position_ms = position_ms;
            hot.end_ms = end_ms;
            hot.colour = colour;
            hot.comment.clone_from(&cue.label);
            Some(hot)
        }
        // A saved loop that is not on a hot cue pad has no rekordbox
        // equivalent except a memory loop, which is a cue with an out point.
        CueType::Loop => {
            let mut memory = ImportedCue::point(0, position_ms);
            memory.end_ms = end_ms;
            memory.colour = colour.map(|id| id.saturating_sub(1));
            memory.comment.clone_from(&cue.label);
            Some(memory)
        }
        // The main cue is where the track starts: one memory cue per track,
        // which is what a rekordbox library holds for a track someone has
        // marked up. Its label, when Mixxx has one, is worth keeping.
        CueType::MainCue => {
            let mut memory = ImportedCue::point(0, position_ms);
            memory.colour = colour.map(|id| id.saturating_sub(1));
            memory.comment.clear();
            memory.comment.push_str(cue.label.trim());
            Some(memory)
        }
        // The rest are Mixxx's own vocabularies, and mostly its analyser's:
        // in a 20,661-track library every intro and outro marker is unlabelled
        // and carries the analyser's one colour, and the N60dB marker is a
        // second copy of the main cue. Importing them would put three memory
        // cues on every track that rekordbox never showed anyone. A beat
        // marker or a jump marker has no library row of its own either.
        CueType::Intro | CueType::Outro | CueType::Beat | CueType::Jump | CueType::N60dB => None,
    }
}

/// Rekordbox's cue colour index 1..=8 nearest a Mixxx RGB int.
///
/// Mixxx's default hot cue colour is ordinal 0, which is "no colour chosen":
/// the cue keeps rekordbox's own default for its pad rather than becoming
/// black, so 0 maps to no colour here.
fn cue_colour_id(cue: &Cue) -> Option<u8> {
    let id = rbl_db::importer::colour_id_of_rgb(cue.colour?);
    (id > 0).then_some(id)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn cue(kind: CueType, hotcue: i32, position_ms: u32, label: &str) -> Cue {
        Cue {
            id: 1,
            kind,
            position_ms,
            length_ms: None,
            hotcue,
            label: label.to_owned(),
            colour: None,
            moved_by_mixxx: false,
        }
    }

    #[test]
    fn cue_types_map_onto_rekordbox_s_rows() {
        let offsets = Offset::none();
        let hot = imported_cue(&cue(CueType::HotCue, 0, 1000, "drop"), offsets.millis_clone()).unwrap();
        assert_eq!(hot.kind, 1);
        assert_eq!(hot.comment, "drop");
        // A main cue is a memory cue, and keeps a label Mixxx gave it.
        let main = imported_cue(&cue(CueType::MainCue, -1, 500, ""), offsets.millis_clone()).unwrap();
        assert_eq!(main.kind, 0);
        assert_eq!(main.comment, "");
        let labelled = imported_cue(&cue(CueType::MainCue, -1, 500, "1.1Bars"), 0).unwrap();
        assert_eq!(labelled.comment, "1.1Bars");
        // Mixxx's own markers, nearly all of them the analyser's, are not
        // imported rather than becoming three memory cues on every track.
        assert!(imported_cue(&cue(CueType::Intro, -1, 500, ""), 0).is_none());
        assert!(imported_cue(&cue(CueType::Outro, -1, 500, ""), 0).is_none());
        assert!(imported_cue(&cue(CueType::Beat, -1, 500, ""), 0).is_none());
        assert!(imported_cue(&cue(CueType::Jump, -1, 500, ""), 0).is_none());
        assert!(imported_cue(&cue(CueType::N60dB, -1, 500, ""), 0).is_none());
        let past_p = imported_cue(&cue(CueType::HotCue, 16, 500, ""), 0);
        assert!(past_p.is_none(), "rekordbox has no pad past P");
    }

    #[test]
    fn a_negative_shift_never_wraps_a_time_around() {
        assert_eq!(shift(10, -26), 0);
        assert_eq!(shift(1000, -26), 974);
        assert_eq!(shift(1000, 0), 1000);
    }
}
