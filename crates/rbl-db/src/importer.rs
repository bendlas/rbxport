//! The collection an import brings in, before anything is written.
//!
//! rekordbox's XML (see `crate::xml`) and a Mixxx library (the `rbl-mixxx`
//! crate) both describe a collection of tracks with analysis, cues and lists.
//! This module is that common description, so one importer writes them both:
//! the file handling, the same-named list replacement, the progress reports
//! and the undo entry are shared rather than repeated per format.
//!
//! The type is deliberately bigger than rekordbox's XML: a Mixxx library can
//! carry a beat grid, a cue's colour and a star rating that no XML attribute
//! holds, and dropping those while parsing would make them unreachable later.
//! A source that knows no value for a field leaves it empty.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::write::{
    ImportOutcome, MembershipReplacement, TrackField, Writer, ATTRIBUTE_FOLDER, ATTRIBUTE_PLAYLIST, ROOT,
};
use crate::Result;

/// How many document tracks [`import`] hands the batch importer at once:
/// large enough that the one pass over the library's paths each batch makes
/// is shared by many files, small enough that progress moves.
const IMPORT_CHUNK: usize = 250;

/// One cue or loop of a track, positioned on rekordbox's timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedCue {
    /// `Kind` in `djmdCue`: 0 a memory cue, 1..=3 and 5..=17 the hot cue
    /// pads A..P. 4 is unused by rekordbox and so is never a hot cue's kind;
    /// [`Self::from_hot_slot`] does the letter-to-kind mapping.
    pub kind: u8,
    pub position_ms: u32,
    /// The out point of a loop; `None` for a point.
    pub end_ms: Option<u32>,
    /// A hot cue's `ColorTableIndex` (1 to 64), a memory cue's `Color`
    /// (0 to 7). `None` leaves the cue's own default.
    pub colour: Option<u8>,
    /// The cue's name, empty when it has none.
    pub comment: String,
}

impl ImportedCue {
    #[must_use]
    pub fn point(kind: u8, position_ms: u32) -> Self {
        Self { kind, position_ms, end_ms: None, colour: None, comment: String::new() }
    }

    /// `djmdCue.Kind` for a hot cue at `slot`, counting from 0 for pad A:
    /// A to C are kinds 1 to 3, kind 4 is unused, and D onwards sit one
    /// higher. `None` past pad P, where rekordbox has no slot.
    #[must_use]
    pub fn from_hot_slot(slot: usize) -> Option<Self> {
        let kind = u8::try_from(slot.saturating_add(1)).ok()?;
        let kind = if kind >= 4 { kind.saturating_add(1) } else { kind };
        (kind <= 17).then(|| Self::point(kind, 0))
    }

    #[must_use]
    pub fn is_loop(&self) -> bool {
        self.end_ms.is_some_and(|end| end > self.position_ms)
    }
}

/// A track's beat grid as the source holds it, in milliseconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedGrid {
    /// When the first beat of the grid falls.
    pub anchor_ms: u32,
    /// `BPM × 100`, the library's scale.
    pub bpm_x100: u32,
    /// Every beat time, when the source has more than an anchor and a tempo
    /// — a variable-tempo map, or a grid whose first beat starts mid-bar.
    /// Empty means the grid is constant from `anchor_ms` at `bpm_x100`.
    pub beats: Vec<u32>,
}

impl ImportedGrid {
    /// A grid of one anchor and a tempo: what one `PQTZ` beat can say.
    #[must_use]
    pub fn constant(anchor_ms: u32, bpm_x100: u32) -> Self {
        Self { anchor_ms, bpm_x100, beats: Vec::new() }
    }
}

/// One track of an import, already in the library's terms.
///
/// Times are on rekordbox's timeline: the importer that reads another
/// application's library compensates that application's decoder offsets, so
/// nothing here has to know which application it came from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportedTrack {
    /// The id the source knows this track by, for its lists.
    pub source_id: String,
    /// The file, when the source names one that can be read.
    pub path: Option<PathBuf>,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Stars, 0 to 5. `None` leaves what the file's tags said.
    pub rating: Option<u8>,
    pub comment: Option<String>,
    /// `ColorID`, `"1"` to `"8"`; `None` leaves the track's colour alone.
    pub colour: Option<String>,
    pub genre: Option<String>,
    pub year: Option<String>,
    pub track_no: Option<String>,
    pub composer: Option<String>,
    /// The key's `ScaleName` (`Am`, `8A`), as the source spells it.
    pub key: Option<String>,
    pub grid: Option<ImportedGrid>,
    pub cues: Vec<ImportedCue>,
    /// How many times the track has been played, when the source counts.
    pub play_count: Option<u32>,
    /// When the track was last played, as the source spells it. Only a
    /// writeback sidecar uses it; the library has no single column for it.
    pub last_played_at: Option<String>,
}

impl ImportedTrack {
    /// `artist — title`, or the title alone, for a report line.
    #[must_use]
    pub fn label(&self) -> String {
        if self.artist.trim().is_empty() {
            self.title.clone()
        } else {
            format!("{} — {}", self.artist, self.title)
        }
    }
}

/// One node of the playlist tree, flattened with its depth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedNode {
    pub name: String,
    pub folder: bool,
    /// Depth below the tree's root, which is 0.
    pub depth: usize,
    /// The `source_id` of each track, in the list's order.
    pub track_ids: Vec<String>,
}

/// Everything one import brings in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Collection {
    pub tracks: Vec<ImportedTrack>,
    /// The tree in document order, its root left out.
    pub nodes: Vec<ImportedNode>,
}

impl Collection {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty() && self.nodes.is_empty()
    }

    /// Only the playlists at `keep` — indices into [`Self::nodes`] — the
    /// folders above them, and the tracks those playlists name, so a
    /// selective import does not drag in a whole collection.
    #[must_use]
    pub fn subset(&self, keep: &BTreeSet<usize>) -> Self {
        // Each node's parent is the nearest node before it one level
        // shallower, which in a depth-first flattening is its container.
        let mut parents: Vec<Option<usize>> = Vec::with_capacity(self.nodes.len());
        let mut ancestors: Vec<usize> = Vec::new();
        for (index, node) in self.nodes.iter().enumerate() {
            ancestors.truncate(node.depth);
            parents.push(ancestors.last().copied());
            ancestors.push(index);
        }

        let mut include = vec![false; self.nodes.len()];
        for &start in keep {
            let mut at = (start < self.nodes.len()).then_some(start);
            while let Some(index) = at {
                if include[index] {
                    break;
                }
                include[index] = true;
                at = parents[index];
            }
        }

        let mut nodes = Vec::new();
        let mut wanted: HashSet<&str> = HashSet::new();
        for (index, node) in self.nodes.iter().enumerate() {
            if !include[index] {
                continue;
            }
            if !node.folder {
                wanted.extend(node.track_ids.iter().map(String::as_str));
            }
            nodes.push(node.clone());
        }
        let tracks = self.tracks.iter().filter(|track| wanted.contains(track.source_id.as_str())).cloned().collect();
        Self { tracks, nodes }
    }

    /// The names of the folders and playlists [`import`] would replace: those
    /// already in the library under the same parent with the same name and
    /// kind, in document order. Read-only, so a caller can ask before
    /// importing, as rekordbox does (issue #152).
    pub fn same_named_lists(&self, writer: &Writer) -> Result<Vec<String>> {
        self.same_named(writer, true)
    }

    /// The same, playlists only.
    ///
    /// A collection whose folders are its own scaffolding — a Mixxx import
    /// always lands under the same "Mixxx" folder — would otherwise ask
    /// "replace the lists with these names?" on every import after the first,
    /// about a folder nobody can replace. Folders are still walked, so a
    /// playlist is compared under the folder it really sits in.
    pub fn same_named_playlists(&self, writer: &Writer) -> Result<Vec<String>> {
        self.same_named(writer, false)
    }

    fn same_named(&self, writer: &Writer, folders: bool) -> Result<Vec<String>> {
        let mut found = Vec::new();
        let mut parents: Vec<Option<String>> = vec![Some(ROOT.to_owned())];
        let mut claimed: HashSet<String> = HashSet::new();
        for node in &self.nodes {
            parents.truncate(node.depth + 1);
            let existing = match parents.last() {
                Some(Some(parent)) => {
                    let attribute = if node.folder { ATTRIBUTE_FOLDER } else { ATTRIBUTE_PLAYLIST };
                    crate::xml::existing_node(writer.library(), parent, &node.name, attribute, &claimed)?
                }
                _ => None,
            };
            if let Some(id) = &existing {
                if folders || !node.folder {
                    found.push(node.name.clone());
                }
                claimed.insert(id.clone());
            }
            parents.push(existing);
        }
        Ok(found)
    }
}

/// The `ColorID` — 1 to 8 — nearest to an `0xRRGGBB` value, or 0 when the
/// track is uncoloured.
///
/// Neither Mixxx nor rekordbox's XML stores the eight colours by index: Mixxx
/// keeps an arbitrary RGB int, and the XML writes the same `0xRRGGBB`. The
/// nearest of rekordbox's eight is what the library can hold, and it is what a
/// DJ picking a colour from rekordbox's palette would get for the same hue.
///
/// The eight are rekordbox's own, in the order its colour grid shows them
/// (Pink, Red, Orange, Yellow, Green, Aqua, Blue, Purple) [OBS: the names and
/// order of `djmdColor` in the reference library, and the swatches in
/// Preferences › Colors].
const REKORDBOX_COLOURS: [(u8, [u8; 3]); 8] = [
    (1, [0xF7, 0x70, 0xC0]),
    (2, [0xF2, 0x3F, 0x2C]),
    (3, [0xF5, 0x9F, 0x2C]),
    (4, [0xF2, 0xD0, 0x2C]),
    (5, [0x3F, 0xC0, 0x40]),
    (6, [0x2C, 0xC0, 0xC0]),
    (7, [0x3F, 0x70, 0xF2]),
    (8, [0xA0, 0x40, 0xC0]),
];

#[must_use]
pub fn colour_id_of_rgb(rgb: u32) -> u8 {
    if rgb == 0 {
        return 0;
    }
    let (r, g, b) = (
        u8::try_from((rgb >> 16) & 0xFF).unwrap_or(0),
        u8::try_from((rgb >> 8) & 0xFF).unwrap_or(0),
        u8::try_from(rgb & 0xFF).unwrap_or(0),
    );
    let distance = |[cr, cg, cb]: [u8; 3]| {
        // Squared Euclidean distance in RGB is what a nearest-swatch match
        // means; weighting by luminance-model sensitivity would make two
        // clearly different hues (a red and a pink) collide.
        let d = |x: u8, y: u8| i32::from(x) - i32::from(y);
        d(r, cr).pow(2) + d(g, cg).pow(2) + d(b, cb).pow(2)
    };
    REKORDBOX_COLOURS
        .iter()
        .min_by_key(|(_, rgb)| distance(*rgb))
        .map_or(0, |(id, _)| *id)
}

/// How a source track id landed in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedRef {
    /// The `djmdContent.ID` the source track took or already had.
    pub content_id: String,
    /// Whether this import made the row, rather than reusing one.
    pub imported: bool,
}

/// What importing a collection did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// Tracks added to the library.
    pub imported: usize,
    /// Tracks whose file was already in the library, reused.
    pub existing: usize,
    /// One line per track that could not be added, saying why.
    pub skipped: Vec<String>,
    /// Playlists and folders made.
    pub playlists: usize,
    /// Playlists and folders replaced rather than made a second time.
    pub playlists_replaced: usize,
    /// Membership rows written.
    pub playlist_tracks: usize,
    /// Cues and loops added.
    pub cues: usize,
    /// Tracks that took an imported beat grid.
    pub grids: usize,
    /// Tracks whose metadata the import wrote (a rating, a colour, a key or
    /// a tag the file's own tags did not carry).
    pub metadata: usize,
    /// The tracks that landed, `(id, title)`, so they can be analysed.
    pub tracks: Vec<(String, String)>,
    /// The exact membership rows of every replaced playlist whose contents
    /// or order changed, in document order: what Undo puts back (#501).
    pub replacements: Vec<MembershipReplacement>,
    /// How each source track id landed in the library, keyed by its
    /// `source_id`. A track that was skipped is absent.
    pub tracks_by_source: HashMap<String, ImportedRef>,
}

/// Imports a collection's tracks and tree through the writer.
///
/// `progress` is told how many tracks are done of how many, after each. The
/// cue and metadata writes happen here; a beat grid does not, because the
/// analysis files beside it are the caller's to publish — see
/// [`import_with_grids`].
pub fn import(writer: &mut Writer, collection: &Collection, progress: &mut dyn FnMut(usize, usize)) -> Result<ImportReport> {
    import_with_grids(writer, collection, progress, &mut |_, _, _| Ok(false))
}

/// [`import`], with `write_grid` called for each track that carries one, once
/// its row exists and before the playlists are made.
///
/// The grid is the caller's because an ANLZ file has to be authored and
/// journaled beside the library, which needs the share root and the analysis
/// path — things this crate writes but does not lay out.
pub fn import_with_grids(
    writer: &mut Writer,
    collection: &Collection,
    progress: &mut dyn FnMut(usize, usize),
    write_grid: &mut dyn FnMut(&mut Writer, &str, &ImportedGrid) -> Result<bool>,
) -> Result<ImportReport> {
    let mut report = ImportReport::default();
    let mut ids: HashMap<&str, String> = HashMap::with_capacity(collection.tracks.len());
    // The tracks go through the batch importer a chunk at a time (#1375):
    // one pass over the library's paths and one transaction per chunk, and
    // no tag read for a file the library already holds. One at a time, each
    // already-held file was opened and its tags read before the library was
    // searched for it twice by path, a column with no index, so a sync of
    // tracks that were mostly there already took minutes per hundred.
    let total = collection.tracks.len();
    let mut done = 0;
    for chunk in collection.tracks.chunks(IMPORT_CHUNK) {
        // Looked at once, so each present file lines up with its outcome.
        let present: Vec<bool> = chunk.iter().map(|track| track.path.as_deref().is_some_and(Path::is_file)).collect();
        let paths: Vec<PathBuf> = chunk
            .iter()
            .zip(&present)
            .filter_map(|(track, &present)| track.path.as_deref().filter(|_| present).map(Path::to_path_buf))
            .collect();
        let mut outcomes = writer.import_files(&paths)?.into_iter();
        // Ratings for the tracks this chunk added; one call for all of them.
        let mut ratings: Vec<(String, u8)> = Vec::new();
        for (track, &present) in chunk.iter().zip(&present) {
            let label = track.label();
            let Some(path) = track.path.as_deref() else {
                report.skipped.push(format!("{label}: not a file"));
                continue;
            };
            if !present {
                report.skipped.push(format!("{label}: {} is not there", path.display()));
                continue;
            }
            match outcomes.next() {
                Some(ImportOutcome::Added(id)) => {
                    report.imported += 1;
                    // A star rating is written in the batch below; the rest
                    // of what the file's tags do not carry is written here.
                    if let Some(stars) = track.rating.filter(|stars| *stars > 0) {
                        ratings.push((id.clone(), stars));
                    }
                    if write_metadata(writer, &id, track)? {
                        report.metadata += 1;
                    }
                    report.cues += add_cues(writer, &id, &track.cues)?;
                    if let Some(grid) = &track.grid {
                        if write_grid(writer, &id, grid)? {
                            report.grids += 1;
                        }
                    }
                    report.tracks.push((id.clone(), track.title.clone()));
                    report.tracks_by_source.insert(
                        track.source_id.clone(),
                        ImportedRef { content_id: id.clone(), imported: true },
                    );
                    ids.insert(track.source_id.as_str(), id);
                }
                // Already in the library: reused, with its own cues and grid kept.
                Some(ImportOutcome::Existing(id)) => {
                    report.existing += 1;
                    report.tracks_by_source.insert(
                        track.source_id.clone(),
                        ImportedRef { content_id: id.clone(), imported: false },
                    );
                    ids.insert(track.source_id.as_str(), id);
                }
                Some(ImportOutcome::Refused(reason)) => report.skipped.push(format!("{label}: {reason}")),
                // One outcome per path is the importer's contract.
                None => report.skipped.push(format!("{label}: not imported")),
            }
        }
        // Each newly imported track appears once in a chunk, so one call
        // takes every rating.
        writer.set_ratings(&ratings)?;
        done += chunk.len();
        progress(done, total);
    }

    // The tree, in document order: a node's parent is the nearest node one
    // level up, so a stack of the ids made or reused so far finds it.
    let mut parents: Vec<String> = vec![ROOT.to_owned()];
    // Every node this run has used, so two same-named siblings in the source
    // pair off with two in the library rather than both landing in the first.
    let mut claimed: HashSet<String> = HashSet::new();
    for node in &collection.nodes {
        parents.truncate(node.depth + 1);
        let parent = parents.last().cloned().unwrap_or_else(|| ROOT.to_owned());
        let attribute = if node.folder { ATTRIBUTE_FOLDER } else { ATTRIBUTE_PLAYLIST };
        let members: Vec<String> = if node.folder {
            Vec::new()
        } else {
            let mut seen = HashSet::new();
            node.track_ids
                .iter()
                .filter_map(|key| ids.get(key.as_str()).cloned())
                .filter(|id| seen.insert(id.clone()))
                .collect()
        };
        let id = if let Some(id) = crate::xml::existing_node(writer.library(), &parent, &node.name, attribute, &claimed)? {
            report.playlists_replaced += 1;
            if !node.folder {
                // One transaction: a failure leaves the old members as they were.
                let (changed, replacement) = writer.set_tracks_with_undo(&id, &members)?;
                report.playlist_tracks += changed.rows;
                report.replacements.extend(replacement);
            }
            id
        } else {
            report.playlists += 1;
            let id = if node.folder {
                writer.create_folder(&node.name, &parent)?
            } else {
                writer.create_playlist(&node.name, &parent)?
            };
            if !members.is_empty() {
                report.playlist_tracks += writer.add_tracks(&id, &members)?.rows;
            }
            id
        };
        claimed.insert(id.clone());
        parents.push(id);
    }
    Ok(report)
}

/// The tags and analysis metadata the source knows and the file's own tags
/// may not: rating, comment, colour, genre, year, track number, composer and
/// key. Returns whether anything was written.
fn write_metadata(writer: &mut Writer, id: &str, track: &ImportedTrack) -> Result<bool> {
    let mut wrote = false;
    // A rating is written in one batch per chunk by the caller.
    if let Some(stars) = track.rating.filter(|stars| *stars > 0) {
        writer.set_rating(id, stars)?;
        wrote = true;
    }
    if let Some(count) = track.play_count.filter(|count| *count > 0) {
        writer.set_field(id, TrackField::PlayCount, &count.min(999_999).to_string())?;
        wrote = true;
    }
    if let Some(comment) = track.comment.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        writer.set_comment(id, comment)?;
        wrote = true;
    }
    if let Some(colour) = track.colour.as_deref().filter(|c| !c.is_empty()) {
        writer.set_color(id, Some(colour))?;
        wrote = true;
    }
    // The tags: only where the source holds a value, so a file's own tag
    // survives an import that knows nothing about that field.
    for (field, value) in [
        (TrackField::Genre, track.genre.as_deref()),
        (TrackField::Year, track.year.as_deref()),
        (TrackField::TrackNumber, track.track_no.as_deref()),
        (TrackField::Composer, track.composer.as_deref()),
    ] {
        if let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) {
            writer.set_field(id, field, value)?;
            wrote = true;
        }
    }
    // A key is its own case: the source names it, the library has a row per
    // key, and a name the library has never seen gets a row of its own — the
    // path a detected key takes, since the source did detect it.
    if let Some(key) = track.key.as_deref().map(str::trim).filter(|key| !key.is_empty()) {
        writer.ensure_detected_key(key)?;
        writer.set_field(id, TrackField::Key, key)?;
        wrote = true;
    }
    Ok(wrote)
}

/// A track's cues and loops onto its library row.
fn add_cues(writer: &mut Writer, content: &str, cues: &[ImportedCue]) -> Result<usize> {
    let mut added = 0;
    for cue in cues {
        let loop_end = cue.end_ms.filter(|&end| end > cue.position_ms);
        let id = match loop_end {
            Some(end) => writer.add_loop(content, cue.kind, cue.position_ms, end, 0)?,
            None => writer.add_cue(content, cue.kind, cue.position_ms)?,
        };
        if let Some(colour) = cue.colour {
            // A colour rekordbox cannot paint is the cue's default, not a
            // reason to lose the cue.
            let _ = writer.set_cue_colour(&id, Some(colour));
        }
        if !cue.comment.trim().is_empty() {
            writer.set_cue_comment(&id, cue.comment.trim())?;
        }
        added += 1;
    }
    Ok(added)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_subset_keeps_the_folders_above_its_playlists() {
        let collection = Collection {
            tracks: (0..4)
                .map(|i| ImportedTrack { source_id: format!("t{i}"), title: format!("T{i}"), ..ImportedTrack::default() })
                .collect(),
            nodes: vec![
                ImportedNode { name: "Folder".into(), folder: true, depth: 0, track_ids: Vec::new() },
                ImportedNode { name: "Keep".into(), folder: false, depth: 1, track_ids: vec!["t0".into(), "t2".into()] },
                ImportedNode { name: "Drop".into(), folder: false, depth: 1, track_ids: vec!["t1".into()] },
                ImportedNode { name: "Also".into(), folder: false, depth: 0, track_ids: vec!["t3".into()] },
            ],
        };
        let subset = collection.subset(&BTreeSet::from([1]));
        assert_eq!(subset.nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["Folder", "Keep"]);
        assert_eq!(subset.tracks.iter().map(|t| t.source_id.as_str()).collect::<Vec<_>>(), ["t0", "t2"]);
    }

    #[test]
    fn rgb_values_land_on_the_nearest_of_rekordbox_s_colours() {
        const HOT_PINK: u32 = 0x00FF_4880;
        const PAPER_WHITE: u32 = 0x00FF_FFFF;
        assert_eq!(colour_id_of_rgb(0), 0);
        // Mixxx's default hot cue colour is a pink: rekordbox's Pink is nearest.
        assert_eq!(colour_id_of_rgb(HOT_PINK), 1);
        // White has no entry and lands on whichever is nearest, but must not
        // panic or return "no colour".
        assert_ne!(colour_id_of_rgb(PAPER_WHITE), 0);
        assert_eq!(colour_id_of_rgb(0xF2_3F_2C), 2);
    }

    #[test]
    fn hot_cue_slots_map_to_rekordbox_kinds() {
        let kinds: Vec<u8> = (0..16).filter_map(|slot| ImportedCue::from_hot_slot(slot).map(|c| c.kind)).collect();
        // A, B, C are 1, 2, 3; 4 is unused; D onwards continue one higher.
        assert_eq!(&kinds[..4], [1, 2, 3, 5]);
        assert_eq!(kinds[15], 17);
        assert_eq!(ImportedCue::from_hot_slot(16), None);
    }
}
