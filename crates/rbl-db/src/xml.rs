//! rekordbox's XML collection: reading one into the library.
//!
//! `File › Export Collection in xml format` in rekordbox writes a
//! `DJ_PLAYLISTS` document: a `COLLECTION` of `TRACK` elements, each with
//! its tags as attributes and its `POSITION_MARK` cues as children, and a
//! `PLAYLISTS` tree of `NODE`s — `Type="0"` a folder, `Type="1"` a playlist
//! whose `TRACK Key="…"` children name tracks by their `TrackID`. Locations
//! are `file://localhost` URLs, percent-encoded.
//!
//! Importing goes through the writer's own paths — [`Writer::import_files`]
//! for the files, [`Writer::create_folder`], [`Writer::create_playlist`] and
//! [`Writer::add_tracks`] for the tree, [`Writer::add_cue`] and
//! [`Writer::add_loop`] for the marks — so every row lands in the shape the
//! writer already makes. A track whose file is already in the library is
//! reused rather than doubled, and keeps its own cues.
//!
//! Importing a document whose folders or playlists already stand in the
//! library (issue #152) replaces them, as rekordbox does, rather than making
//! a second same-named list. rekordbox's
//! `browse::TreeViewer::treeMessageImportPlaylistFromBridge` (rekordbox
//! 7.2.19 arm64 @0x101569698) looks for a list with the same name first and
//! asks, under the title "Import", "One or several lists with the same name
//! already exist." and "Do you want to replace them with the one you're
//! importing?" (OK/Cancel); on OK `DatabaseMediator::construct_master_playlist`
//! (@0x100c5ca54) deletes the same-named lists (`rekordboxDBController::deleteList`
//! through vtable slot 0x330, @0x100c5cd18) and makes the imported ones
//! [OBS static]. Here [`same_named_lists`] finds them before anything is
//! written, so the caller can ask, and [`import`] then replaces them: a
//! same-named folder is kept as the container of what the document holds
//! under it, and a same-named playlist ends up with exactly the document's
//! tracks in the document's order, so tracks removed or reordered since the
//! last import are applied. Lists the document does not name are left alone.

use std::collections::HashSet;
use std::path::PathBuf;

use rbl_core::xml::{attribute, tags, Tag};
use rusqlite::params;

use crate::write::{MembershipReplacement, Writer, ATTRIBUTE_FOLDER, ATTRIBUTE_PLAYLIST, ROOT};
use crate::{Library, Result};


/// One `POSITION_MARK`.
#[derive(Debug, Clone, PartialEq)]
pub struct XmlCue {
    /// `Num`: -1 a memory cue, 0 and up a hot cue A, B, C …
    pub num: i32,
    pub start_secs: f64,
    /// `End`, for a loop.
    pub end_secs: Option<f64>,
}

/// One `TRACK` of the collection.
///
/// Named `Track` rather than `XmlTrack` because Music.app's `Library.xml`
/// parses into the same type (see `crate::itunes`): both are "a track a
/// collection file describes", and the importer does not care which one it
/// came from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    /// `Year`, `Track No` and `Total Tracks` as rekordbox writes them;
    /// `None` when the document leaves them out.
    pub year: Option<u16>,
    pub track_number: Option<u16>,
    pub track_count: Option<u16>,
    pub composer: String,
    /// `Tonality` — the key as the document spells it (`Am`, `8A`).
    pub key: String,
    /// `Colour`, which the document writes as `0xRRGGBB`; `None` for a
    /// track with no colour.
    pub colour: Option<u32>,
    /// The file, decoded from `Location`; `None` when the URL is not a file.
    pub path: Option<PathBuf>,
    /// Stars, 0 to 5, from the 0/51/…/255 `Rating`.
    pub rating: u8,
    pub comment: String,
    pub cues: Vec<XmlCue>,
    /// `TEMPO`, when the document carries one, as a constant grid: rekordbox
    /// writes a single `Inizio` and `Bpm` per track, so a variable-tempo grid
    /// cannot survive this format.
    pub grid: Option<crate::importer::ImportedGrid>,
}

/// One `TRACK` of the collection, under its older name.
pub type XmlTrack = Track;

/// One `NODE` of the playlist tree, flattened with its depth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlNode {
    pub name: String,
    pub folder: bool,
    pub depth: usize,
    /// `TrackID`s, for a playlist.
    pub track_ids: Vec<String>,
}

/// A parsed document.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct XmlLibrary {
    pub tracks: Vec<XmlTrack>,
    /// The tree in document order, the `ROOT` node left out.
    pub nodes: Vec<XmlNode>,
}

impl XmlLibrary {
    /// Parses a document. Anything that is not a `DJ_PLAYLISTS` document
    /// parses as empty.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut library = Self::default();
        let mut in_collection = false;
        let mut in_playlists = false;
        let mut track: Option<XmlTrack> = None;
        // The tree's depth below ROOT, and which node is open.
        let mut depth: usize = 0;
        let mut open_node: Option<usize> = None;
        let mut node_stack: Vec<Option<usize>> = Vec::new();
        for tag in tags(text) {
            match tag {
                Tag::Open { name, attributes, closed } => match name.as_str() {
                    "COLLECTION" => in_collection = !closed,
                    "PLAYLISTS" => in_playlists = !closed,
                    "TRACK" if in_collection => {
                        let parsed = Track {
                            id: attribute(&attributes, "TrackID"),
                            title: attribute(&attributes, "Name"),
                            artist: attribute(&attributes, "Artist"),
                            album: attribute(&attributes, "Album"),
                            genre: attribute(&attributes, "Genre"),
                            year: number(&attribute(&attributes, "Year")),
                            track_number: number(&attribute(&attributes, "TrackNumber")),
                            track_count: number(&attribute(&attributes, "TrackTotal")),
                            composer: attribute(&attributes, "Composer"),
                            key: attribute(&attributes, "Tonality"),
                            colour: colour(&attribute(&attributes, "Colour")),
                            path: file_path(&attribute(&attributes, "Location")),
                            rating: stars(&attribute(&attributes, "Rating")),
                            comment: attribute(&attributes, "Comments"),
                            cues: Vec::new(),
                            grid: None,
                        };
                        if closed {
                            library.tracks.push(parsed);
                        } else {
                            track = Some(parsed);
                        }
                    }
                    "TEMPO" if in_collection => {
                        // `Inizio` is in seconds and `Bpm` at two decimals.
                        if let Some(current) = track.as_mut() {
                            let inizio: f64 = attribute(&attributes, "Inizio").trim().parse().unwrap_or(0.0);
                            let bpm: f64 = attribute(&attributes, "Bpm").trim().parse().unwrap_or(0.0);
                            if bpm > 0.0 {
                                // BPM × 100, the library's scale; a tempo no
                                // grid can hold is left out rather than clamped
                                // into a different one.
                                let scaled = (bpm * 100.0).round();
                                let in_range = (0.0..f64::from(u32::MAX)).contains(&scaled);
                                if in_range {
                                    let bpm_x100 = bpm_x100_of(scaled);
                                    if bpm_x100 > 0 {
                                        current.grid =
                                            Some(crate::importer::ImportedGrid::constant(millis(inizio), bpm_x100));
                                    }
                                }
                            }
                        }
                    }
                    "POSITION_MARK" => {
                        if let Some(current) = track.as_mut() {
                            let end = attribute(&attributes, "End");
                            current.cues.push(XmlCue {
                                num: attribute(&attributes, "Num").trim().parse().unwrap_or(-1),
                                start_secs: attribute(&attributes, "Start").trim().parse().unwrap_or(0.0),
                                end_secs: (!end.trim().is_empty()).then(|| end.trim().parse().unwrap_or(0.0)),
                            });
                        }
                    }
                    "NODE" if in_playlists => {
                        let is_root = depth == 0;
                        let index = if is_root {
                            None
                        } else {
                            library.nodes.push(XmlNode {
                                name: attribute(&attributes, "Name"),
                                folder: attribute(&attributes, "Type").trim() != "1",
                                // Below ROOT, which is depth 0 here.
                                depth: depth - 1,
                                track_ids: Vec::new(),
                            });
                            Some(library.nodes.len() - 1)
                        };
                        if closed {
                            continue;
                        }
                        node_stack.push(open_node);
                        open_node = index;
                        depth += 1;
                    }
                    "TRACK" if in_playlists => {
                        if let Some(node) = open_node.and_then(|i| library.nodes.get_mut(i)) {
                            node.track_ids.push(attribute(&attributes, "Key"));
                        }
                    }
                    _ => {}
                },
                Tag::Close { name } => match name.as_str() {
                    "COLLECTION" => in_collection = false,
                    "PLAYLISTS" => in_playlists = false,
                    "TRACK" if in_collection => {
                        if let Some(done) = track.take() {
                            library.tracks.push(done);
                        }
                    }
                    "NODE" if in_playlists => {
                        depth = depth.saturating_sub(1);
                        open_node = node_stack.pop().flatten();
                    }
                    _ => {}
                },
            }
        }
        library
    }
}

/// The path a `Location` names: `file://localhost/Users/…`, percent-encoded.
/// A URL to anything but a file is not a path.
/// The file a `file://` URL names, percent-decoded; `None` for another
/// scheme or nothing.
pub(crate) fn file_path(location: &str) -> Option<PathBuf> {
    let rest = location.strip_prefix("file://")?;
    // `file://localhost/x` and `file:///x` both mean `/x`.
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    let decoded = percent_decode(path);
    if decoded.is_empty() {
        return None;
    }
    // A Windows path arrives as `/C:/Users/…`.
    let decoded = if decoded.len() > 2 && decoded.as_bytes()[0] == b'/' && decoded.as_bytes()[2] == b':' {
        decoded.get(1..).unwrap_or("").to_owned()
    } else {
        decoded
    };
    Some(PathBuf::from(decoded))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'%' && i + 2 < bytes.len() {
            if let Ok(value) = u8::from_str_radix(text.get(i + 1..i + 3).unwrap_or(""), 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(byte);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A `u16` attribute, or nothing when it is absent, empty or not a number.
fn number(text: &str) -> Option<u16> {
    text.trim().parse::<u16>().ok().filter(|value| *value > 0)
}

/// rekordbox's `Colour` attribute, which it writes as `0xRRGGBB`.
fn colour(text: &str) -> Option<u32> {
    let text = text.trim();
    let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"))?;
    u32::from_str_radix(digits, 16).ok().filter(|value| *value != 0)
}

/// Stars from rekordbox's `Rating`: 0, 51, 102, 153, 204, 255.
fn stars(rating: &str) -> u8 {
    let value: u32 = rating.trim().parse().unwrap_or(0);
    u8::try_from((value + 25) / 51).unwrap_or(5).min(5)
}

/// Stars from iTunes's 0 to 100, twenty a star.
pub(crate) fn stars_of_hundred(rating: u32) -> u8 {
    u8::try_from((rating + 10) / 20).unwrap_or(5).min(5)
}

/// What importing a document did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XmlImportReport {
    /// Tracks added to the library.
    pub imported: usize,
    /// Tracks whose file was already in the library, reused as they are.
    pub existing: usize,
    /// One line per track that could not be added, saying why.
    pub skipped: Vec<String>,
    /// Playlists and folders made.
    pub playlists: usize,
    /// Playlists and folders already in the library under the same parent,
    /// name and kind, replaced by the document's rather than made a second
    /// time.
    pub playlists_replaced: usize,
    /// Membership rows written: tracks added to new playlists, and the tracks
    /// of a replaced playlist whose contents or order changed.
    pub playlist_tracks: usize,
    /// Cues and loops added to the tracks that were imported.
    pub cues: usize,
    /// The tracks that landed, `(id, title)`, so they can be analysed.
    pub tracks: Vec<(String, String)>,
    /// The exact membership rows of every replaced playlist whose contents
    /// or order changed, in document order: what Undo puts back (#501).
    pub replacements: Vec<MembershipReplacement>,
}

/// A cut-down copy holding only the playlists at `keep` — indices into
/// `library.nodes` — the folders they sit inside so their filing survives, and
/// only the tracks those playlists name.
///
/// For a selective import: the Sync Manager's iTunes column, where the DJ ticks
/// some playlists rather than the whole library. An index out of range, or a
/// folder with none of its playlists kept, is left out.
#[must_use]
pub fn subset(library: &XmlLibrary, keep: &std::collections::BTreeSet<usize>) -> XmlLibrary {
    // Each node's parent: the nearest node before it a level shallower, which
    // in a depth-first flattening is exactly its container.
    let mut parents: Vec<Option<usize>> = Vec::with_capacity(library.nodes.len());
    let mut ancestors: Vec<usize> = Vec::new();
    for (index, node) in library.nodes.iter().enumerate() {
        ancestors.truncate(node.depth);
        parents.push(ancestors.last().copied());
        ancestors.push(index);
    }

    // Every kept playlist and the folders above it, walked up through parents.
    let mut include = vec![false; library.nodes.len()];
    for &start in keep {
        let mut at = (start < library.nodes.len()).then_some(start);
        while let Some(index) = at {
            if include[index] {
                break;
            }
            include[index] = true;
            at = parents[index];
        }
    }

    let mut nodes = Vec::new();
    let mut wanted: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for (index, node) in library.nodes.iter().enumerate() {
        if !include[index] {
            continue;
        }
        if !node.folder {
            wanted.extend(node.track_ids.iter().map(String::as_str));
        }
        nodes.push(node.clone());
    }
    let tracks = library.tracks.iter().filter(|track| wanted.contains(track.id.as_str())).cloned().collect();
    XmlLibrary { tracks, nodes }
}

/// This document as the collection [`crate::importer::import`] writes: its
/// tracks, their cues, and its tree.
///
/// The import itself lives in the shared importer, so a rekordbox XML
/// collection and a Mixxx library land through one path.
#[must_use]
pub fn collection(library: &XmlLibrary) -> crate::importer::Collection {
    use crate::importer::{ImportedNode, ImportedTrack};
    let tracks = library
        .tracks
        .iter()
        .map(|track| ImportedTrack {
            source_id: track.id.clone(),
            path: track.path.clone(),
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            rating: Some(track.rating),
            comment: (!track.comment.trim().is_empty()).then(|| track.comment.clone()),
            // rekordbox's eight colours are `ColorID` 1 to 8; the document
            // carries an RGB value, which reaches the nearest one.
            colour: track.colour.map(|rgb| crate::importer::colour_id_of_rgb(rgb).to_string()),
            genre: text(&track.genre),
            year: track.year.map(|value| value.to_string()),
            track_no: match (track.track_number, track.track_count) {
                (Some(no), Some(total)) => Some(format!("{no}/{total}")),
                (Some(no), None) => Some(no.to_string()),
                _ => None,
            },
            composer: text(&track.composer),
            key: text(&track.key),
            grid: track.grid.clone(),
            cues: track.cues.iter().filter_map(imported_cue).collect(),
            play_count: None,
            last_played_at: None,
        })
        .collect();
    let nodes = library
        .nodes
        .iter()
        .map(|node| ImportedNode {
            name: node.name.clone(),
            folder: node.folder,
            depth: node.depth,
            track_ids: node.track_ids.clone(),
        })
        .collect();
    crate::importer::Collection { tracks, nodes }
}

/// Imports a parsed document through the writer.
///
/// `progress` is told how many tracks are done of how many, after each.
pub fn import(writer: &mut Writer, library: &XmlLibrary, progress: &mut dyn FnMut(usize, usize)) -> Result<XmlImportReport> {
    let report = crate::importer::import(writer, &collection(library), progress)?;
    Ok(XmlImportReport {
        imported: report.imported,
        existing: report.existing,
        skipped: report.skipped,
        playlists: report.playlists,
        playlists_replaced: report.playlists_replaced,
        playlist_tracks: report.playlist_tracks,
        cues: report.cues,
        tracks: report.tracks,
        replacements: report.replacements,
    })
}

/// The names of the folders and playlists [`import`] would replace: those
/// that already stand in the library under the same parent with the same
/// name and kind, in document order. Read-only, so a caller can ask before
/// importing, as rekordbox does.
pub fn same_named_lists(library: &Library, document: &XmlLibrary) -> Result<Vec<String>> {
    let mut found = Vec::new();
    // The library's id of each open node, `None` below a node the import
    // would make: nothing can stand under a list that does not exist yet.
    let mut parents: Vec<Option<String>> = vec![Some(ROOT.to_owned())];
    let mut claimed: HashSet<String> = HashSet::new();
    for node in &document.nodes {
        parents.truncate(node.depth + 1);
        let existing = match parents.last() {
            Some(Some(parent)) => {
                let attribute = if node.folder { ATTRIBUTE_FOLDER } else { ATTRIBUTE_PLAYLIST };
                existing_node(library, parent, &node.name, attribute, &claimed)?
            }
            _ => None,
        };
        if let Some(id) = &existing {
            found.push(node.name.clone());
            claimed.insert(id.clone());
        }
        parents.push(existing);
    }
    Ok(found)
}

/// A tag the document may leave empty; empty is "the document says nothing",
/// which must not overwrite what the file's own tags say.
fn text(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// A `POSITION_MARK` in the importer's terms. `Num` -1 is a memory cue; 0 and
/// up is a hot cue by letter from A. A mark with an `End` after its `Start`
/// is a loop.
fn imported_cue(cue: &XmlCue) -> Option<crate::importer::ImportedCue> {
    let in_ms = millis(cue.start_secs);
    if cue.num < 0 {
        let mut memory = crate::importer::ImportedCue::point(0, in_ms);
        memory.end_ms = cue.end_secs.map(millis).filter(|&out| out > in_ms);
        return Some(memory);
    }
    let slot = usize::try_from(cue.num).ok()?;
    let mut hot = crate::importer::ImportedCue::from_hot_slot(slot)?;
    hot.position_ms = in_ms;
    hot.end_ms = cue.end_secs.map(millis).filter(|&out| out > in_ms);
    Some(hot)
}

/// A rounded BPM × 100 as the library's integer, the caller having checked
/// it is inside `u32`'s range and not negative.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "range checked by the caller")]
fn bpm_x100_of(scaled: f64) -> u32 {
    scaled as u32
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to u32's range first")]
fn millis(secs: f64) -> u32 {
    (secs * 1000.0).round().clamp(0.0, f64::from(u32::MAX)) as u32
}

/// A live folder or playlist under `parent` with this name and kind that this
/// run has not used yet: the first in tree order.
pub(crate) fn existing_node(
    library: &Library,
    parent: &str,
    name: &str,
    attribute: i64,
    claimed: &HashSet<String>,
) -> Result<Option<String>> {
    let connection = library.connection();
    let mut stmt = connection.prepare(
        "SELECT ID FROM djmdPlaylist
         WHERE ParentID = ?1 AND Name = ?2 AND Attribute = ?3 AND rb_local_deleted = 0
         ORDER BY Seq, ID",
    )?;
    let ids = stmt.query_map(params![parent, name, attribute], |r| r.get::<_, String>(0))?;
    for id in ids {
        let id = id?;
        if !claimed.contains(&id) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::path::Path;

    const DOC: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <PRODUCT Name="rekordbox" Version="7.2.11" Company="AlphaTheta"/>
  <COLLECTION Entries="2">
    <TRACK TrackID="1" Name="All U Need" Artist="TRIODE" Rating="204" Comments="peak &amp; more"
           Location="file://localhost/Users/me/Music/All%20U%20Need.mp3">
      <TEMPO Inizio="0.025" Bpm="128.00" Metro="4/4" Battito="1"/>
      <POSITION_MARK Name="" Type="0" Start="12.5" Num="-1"/>
      <POSITION_MARK Name="" Type="0" Start="30" Num="0"/>
      <POSITION_MARK Name="" Type="4" Start="60" End="63.75" Num="1"/>
    </TRACK>
    <TRACK TrackID="2" Name="Stream" Artist="Nobody" Rating="0" Location="https://example.com/x"/>
  </COLLECTION>
  <PLAYLISTS>
    <NODE Type="0" Name="ROOT" Count="2">
      <NODE Name="Sets" Type="0" Count="1">
        <NODE Name="Warm up" Type="1" KeyType="0" Entries="2">
          <TRACK Key="1"/>
          <TRACK Key="2"/>
        </NODE>
      </NODE>
      <NODE Name="Loose" Type="1" KeyType="0" Entries="0"/>
    </NODE>
  </PLAYLISTS>
</DJ_PLAYLISTS>"#;

    #[test]
    fn a_document_parses_into_tracks_cues_and_a_tree() {
        let library = XmlLibrary::parse(DOC);
        assert_eq!(library.tracks.len(), 2);
        let first = &library.tracks[0];
        assert_eq!(first.path.as_deref(), Some(Path::new("/Users/me/Music/All U Need.mp3")));
        assert_eq!((first.rating, first.comment.as_str()), (4, "peak & more"));
        assert_eq!(first.cues.len(), 3);
        assert_eq!(first.cues[2], XmlCue { num: 1, start_secs: 60.0, end_secs: Some(63.75) });
        assert_eq!(library.tracks[1].path, None);

        let names: Vec<(&str, bool, usize)> = library.nodes.iter().map(|n| (n.name.as_str(), n.folder, n.depth)).collect();
        assert_eq!(names, vec![("Sets", true, 0), ("Warm up", false, 1), ("Loose", false, 0)]);
        assert_eq!(library.nodes[1].track_ids, vec!["1", "2"]);
        assert_eq!(XmlLibrary::parse("<html/>").tracks, [] as [XmlTrack; 0]);
    }

    #[test]
    fn subset_keeps_the_folders_above_a_playlist_and_only_its_tracks() {
        let track = |id: &str| XmlTrack {
            id: id.to_owned(),
            title: id.to_owned(),
            ..XmlTrack::default()
        };
        let node = |name: &str, folder: bool, depth: usize, track_ids: &[&str]| XmlNode {
            name: name.to_owned(),
            folder,
            depth,
            track_ids: track_ids.iter().map(|s| (*s).to_owned()).collect(),
        };
        let library = XmlLibrary {
            tracks: vec![track("1"), track("2"), track("3")],
            // Sets/ (folder) → Warm up [1,2]; Loose [3] at the top level.
            nodes: vec![
                node("Sets", true, 0, &[]),
                node("Warm up", false, 1, &["1", "2"]),
                node("Loose", false, 0, &["3"]),
            ],
        };

        // Keeping only the nested "Warm up" keeps its "Sets" folder, drops the
        // top-level "Loose", and carries only tracks 1 and 2.
        let cut = subset(&library, &std::collections::BTreeSet::from([1]));
        let names: Vec<(&str, bool, usize)> = cut.nodes.iter().map(|n| (n.name.as_str(), n.folder, n.depth)).collect();
        assert_eq!(names, vec![("Sets", true, 0), ("Warm up", false, 1)]);
        assert_eq!(cut.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["1", "2"]);

        // Keeping the top-level "Loose" alone drops the folder and its playlist.
        let cut = subset(&library, &std::collections::BTreeSet::from([2]));
        assert_eq!(cut.nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), vec!["Loose"]);
        assert_eq!(cut.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["3"]);

        // An out-of-range index is ignored rather than panicking.
        assert_eq!(subset(&library, &std::collections::BTreeSet::from([99])).nodes, [] as [XmlNode; 0]);
    }

    #[test]
    fn locations_decode_as_paths() {
        assert_eq!(file_path("file:///Music/a%20b.mp3"), Some(PathBuf::from("/Music/a b.mp3")));
        assert_eq!(file_path("file://localhost/C:/Users/me/x.mp3"), Some(PathBuf::from("C:/Users/me/x.mp3")));
        assert_eq!(file_path("file://localhost/M%C3%BCsic/%E2%99%AA.mp3"), Some(PathBuf::from("/Müsic/♪.mp3")));
        assert_eq!(file_path("http://x/y"), None);
        assert_eq!(stars("255"), 5);
        assert_eq!(stars("51"), 1);
        assert_eq!(stars(""), 0);
    }
}
