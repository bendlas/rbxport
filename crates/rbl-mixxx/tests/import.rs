//! A Mixxx library imported into an rbxport library: files, metadata, beat
//! grid, cues and lists. The destination is a throwaway library made for the
//! test, never the user's install.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreadable_literal)]

use rbl_mixxx_fixture::Fixture;
use rbl_db::new_library::{create, plan_with};
use rbl_db::locate::{locate_with, Located, Sources};
use rbl_db::write::Writer;
use rbl_db::LibraryLocation;

/// A fresh rbxport library in a temporary directory, and a writer on it.
fn rbxport_library() -> (LibraryLocation, tempfile::TempDir, Writer) {
    let root = tempfile::tempdir().unwrap();
    let sources = Sources::under(root.path());
    create(&plan_with(&sources).unwrap().unwrap()).unwrap();
    let location = match locate_with(&sources).unwrap() {
        Located::Found { location, .. } => location,
        other => panic!("expected a library, got {other:?}"),
    };
    // A temporary directory is not the user's install.
    let mut location = location;
    location.is_real_install = false;
    let backups = tempfile::tempdir().unwrap();
    let writer = Writer::open(location.clone(), backups.path()).unwrap();
    (location, root, writer)
}

/// An import as the app runs it: the collection, the writer, and the grid
/// callback that authors the analysis files.
fn import(
    library: &rbl_mixxx::Library,
    writer: &mut Writer,
    playlists: Option<&[i64]>,
    crates: Option<&[i64]>,
) -> rbl_db::importer::ImportReport {
    let collection = rbl_mixxx::collection(library, playlists, crates).unwrap();
    let share = writer.library().location().share_root.clone();
    rbl_db::importer::import_with_grids(writer, &collection, &mut |_, _| {}, &mut |writer, content, grid| {
        rbl_export::import_grid::import_grid(writer, &share, content, grid)
            .map(|()| true)
            .map_err(|error| rbl_db::DbError::WriteRefused(error.to_string()))
    })
    .unwrap()
}

#[test]
fn a_mixxx_playlist_lands_with_its_grid_cues_and_tags() {
    let mixxx = Fixture::new();
    let first = mixxx.add_track("First", "Artist One");
    let second = mixxx.add_track("Second", "Artist Two");
    mixxx.conn()
        .execute(
            "UPDATE library SET rating = 5, key = 'Am', key_id = 22, color = 16711680,
                    timesplayed = 7, last_played_at = '2024-06-01 12:00:00' WHERE id = ?1",
            [first],
        )
        .unwrap();
    mixxx.add_hot_cue(first, 0, 1000, "drop", 0xFF4880);
    mixxx.add_hot_cue(first, 1, 65_000, "", 0x3CFF40);
    mixxx.add_loop(first, 30_000, 4000);
    mixxx.set_beat_grid(first, 500, 128.0);
    mixxx.add_playlist("Set", 1, 0, &[second, first]);

    let library = rbl_mixxx::Library::open(&mixxx.db).unwrap();
    let (location, _root, mut writer) = rbxport_library();
    let share = writer.library().location().share_root.clone();
    let report = import(&library, &mut writer, None, None);
    assert_eq!(report.imported, 2);
    assert_eq!(report.grids, 1);
    assert_eq!(report.cues, 3);
    assert_eq!(report.playlists, 2, "the Mixxx folder and the Set playlist");
    assert_eq!(report.skipped, [] as [String; 0]);
    // Every source row names the library row it landed on, and says it is new.
    let first_ref = report.tracks_by_source.get(&first.to_string()).unwrap();
    assert!(first_ref.imported);
    assert!(report.tracks_by_source.get(&second.to_string()).unwrap().imported);
    drop(writer);

    let db = rbl_db::Library::open(location.clone(), rbl_db::OpenMode::ReadOnly).unwrap();
    let content: String = db
        .connection()
        .query_row("SELECT ID FROM djmdContent WHERE Title = 'First'", [], |row| row.get(0))
        .unwrap();
    let (bpm, rating, key, colour, play_count): (i64, i64, Option<String>, Option<String>, i64) = db
        .connection()
        .query_row(
            "SELECT BPM, Rating, (SELECT ScaleName FROM djmdKey WHERE djmdKey.ID = djmdContent.KeyID), ColorID, DJPlayCount
             FROM djmdContent WHERE ID = ?1",
            [&content],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .unwrap();
    assert_eq!(bpm, 12_800);
    assert_eq!(rating, 5);
    assert_eq!(play_count, 7, "Mixxx's timesplayed lands in DJPlayCount");
    assert_eq!(key.as_deref(), Some("Am"));
    assert_eq!(colour.as_deref(), Some("2"), "0xFF0000 is rekordbox's Red, ColorID 2");

    // The grid reached the analysis file at the imported anchor.
    let analysis: String = db
        .connection()
        .query_row("SELECT AnalysisDataPath FROM djmdContent WHERE ID = ?1", [&content], |row| row.get(0))
        .unwrap();
    let dat = rbl_anlz::resolve(&share, &analysis).unwrap();
    let anlz = rbl_anlz::Anlz::read(&dat).unwrap();
    let grid = anlz.beat_grid().unwrap();
    assert_eq!(grid.first().unwrap().time_ms, 500);
    assert_eq!(grid.first().unwrap().tempo_x100, 12_800);
    assert_eq!(grid.first().unwrap().beat_number, 1);

    // The cues are rows: two hot cues and a memory loop.
    let mut statement = db
        .connection()
        .prepare("SELECT Kind, InMsec, OutMsec, Comment FROM djmdCue WHERE ContentID = ?1 ORDER BY InMsec")
        .unwrap();
    let cues: Vec<(i64, i64, i64, String)> = statement
        .query_map([&content], |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, Option<i64>>(2)?.unwrap_or(-1), row.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(cues.len(), 3);
    assert_eq!(cues[0].0, 1);
    assert_eq!(cues[0].1, 1000);
    assert_eq!(cues[0].3, "drop");
    assert_eq!(cues[2].1, 65_000, "pad B is kind 2");
    assert_eq!(cues[2].0, 2);
    let saved_loop = cues.iter().find(|cue| cue.1 == 30_000).unwrap();
    assert_eq!((saved_loop.0, saved_loop.2), (0, 34_000));

    // The playlist holds both tracks in Mixxx's order.
    let listed: Vec<String> = {
        let mut statement = db
            .connection()
            .prepare(
                "SELECT c.Title FROM djmdSongPlaylist s
                 INNER JOIN djmdContent c ON c.ID = s.ContentID
                 INNER JOIN djmdPlaylist p ON p.ID = s.PlaylistID
                 WHERE p.Name = 'Set' ORDER BY s.TrackNo",
            )
            .unwrap();
        statement.query_map([], |row| row.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
    };
    assert_eq!(listed, ["Second", "First"]);
}

#[test]
fn one_import_is_one_step_of_history() {
    let mixxx = Fixture::new();
    let first = mixxx.add_track("First", "Artist");
    let second = mixxx.add_track("Second", "Artist");
    mixxx.add_playlist("Set", 1, 0, &[first, second]);

    let library = rbl_mixxx::Library::open(&mixxx.db).unwrap();
    let (location, _root, mut writer) = rbxport_library();
    let report = import(&library, &mut writer, None, None);
    // What the undo entry needs is what the import replaced, which is
    // nothing on a first import: the tracks and lists it added are the
    // import, and Undo reverses replacements only (see `library-undo`).
    assert_eq!(report.replacements.len(), 0);
    drop(writer);
    let db = rbl_db::Library::open(location, rbl_db::OpenMode::ReadOnly).unwrap();
    let tracks: i64 = db.connection().query_row("SELECT COUNT(*) FROM djmdContent", [], |row| row.get(0)).unwrap();
    assert_eq!(tracks, 2);
}

#[test]
fn importing_the_same_mixxx_library_twice_doubles_nothing() {
    let mixxx = Fixture::new();
    let first = mixxx.add_track("First", "Artist");
    mixxx.set_beat_grid(first, 250, 174.0);
    mixxx.add_playlist("Set", 1, 0, &[first]);

    let library = rbl_mixxx::Library::open(&mixxx.db).unwrap();
    let (location, _root, mut writer) = rbxport_library();
    let once = import(&library, &mut writer, None, None);
    assert_eq!(once.imported, 1);
    let twice = import(&library, &mut writer, None, None);
    assert_eq!((twice.imported, twice.existing), (0, 1));
    assert_eq!(twice.grids, 0, "a grid already in the library is not retimed");
    drop(writer);

    let db = rbl_db::Library::open(location, rbl_db::OpenMode::ReadOnly).unwrap();
    let tracks: i64 = db.connection().query_row("SELECT COUNT(*) FROM djmdContent", [], |row| row.get(0)).unwrap();
    let set: i64 = db
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM djmdPlaylist WHERE Name = 'Set' AND rb_local_deleted = 0",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!((tracks, set), (1, 1), "one track and one Set, replaced rather than doubled");
}

#[test]
fn a_track_named_by_a_list_that_was_already_in_the_library_still_lands_in_the_list() {
    let mixxx = Fixture::new();
    let first = mixxx.add_track("First", "Artist");
    let second = mixxx.add_track("Second", "Artist");
    mixxx.add_playlist("Set", 1, 0, &[first, second]);

    let library = rbl_mixxx::Library::open(&mixxx.db).unwrap();
    let (location, _root, mut writer) = rbxport_library();
    let report = import(&library, &mut writer, None, None);
    assert_eq!(report.imported, 2);
    // Drop both from every list, then import again: they are "existing" now,
    // and the lists must still name them.
    drop(writer);
    let mut writer = Writer::open(location.clone(), tempfile::tempdir().unwrap().path()).unwrap();
    let again = import(&library, &mut writer, None, None);
    assert_eq!((again.imported, again.existing), (0, 2));
    drop(writer);

    let db = rbl_db::Library::open(location, rbl_db::OpenMode::ReadOnly).unwrap();
    let members: i64 = db
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM djmdSongPlaylist s INNER JOIN djmdPlaylist p ON p.ID = s.PlaylistID WHERE p.Name = 'Set'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(members, 2);
}

/// One ticked playlist imports that playlist, not the crates the DJ never
/// looked at: the two families are chosen separately.
#[test]
fn one_ticked_playlist_does_not_bring_the_crates_with_it() {
    let mixxx = Fixture::new();
    let warm = mixxx.add_track("Warm Up Track", "Artist One");
    let crate_only = mixxx.add_track("Crate Track", "Artist Two");
    mixxx.add_playlist("Warm Up", 1, 0, &[warm]);
    mixxx.add_playlist("Main Set", 2, 0, &[warm]);
    mixxx.add_crate("Favourites", &[crate_only]);

    let library = rbl_mixxx::Library::open(&mixxx.db).unwrap();
    let (location, _root, mut writer) = rbxport_library();
    let playlist = library.playlists().unwrap()[0].id;
    let report = import(&library, &mut writer, Some(&[playlist]), Some(&[]));
    assert_eq!(report.imported, 1, "the playlist's track only");
    assert_eq!(report.playlists, 2, "the Mixxx folder and Warm Up");
    drop(writer);

    let db = rbl_db::Library::open(location, rbl_db::OpenMode::ReadOnly).unwrap();
    let lists: Vec<String> = db
        .connection()
        .prepare("SELECT Name FROM djmdPlaylist ORDER BY Name")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    // The library makes a "CUE Analysis Playlist" of its own; what matters is
    // that the crates folder and the unticked Main Set are not there.
    assert!(lists.contains(&"Warm Up".to_owned()), "{lists:?}");
    assert!(lists.contains(&"Mixxx".to_owned()), "{lists:?}");
    assert!(!lists.contains(&"Main Set".to_owned()), "{lists:?}");
    assert!(!lists.contains(&"Mixxx Crates".to_owned()), "{lists:?}");
    let titles: Vec<String> = db
        .connection()
        .prepare("SELECT Title FROM djmdContent ORDER BY Title")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(titles, ["Warm Up Track"]);
}

/// The "Mixxx" folder is the import's own scaffolding, not a list the DJ
/// chose, so importing a second playlist does not ask about replacing it —
/// only a playlist with a name already in the library is worth a question.
#[test]
fn only_playlists_with_a_name_already_there_are_asked_about() {
    let mixxx = Fixture::new();
    let first = mixxx.add_track("First", "Artist");
    let second = mixxx.add_track("Second", "Artist");
    mixxx.add_playlist("Warm Up", 1, 0, &[first]);
    mixxx.add_playlist("Main Set", 2, 0, &[second]);
    mixxx.add_crate("Favourites", &[first]);

    let library = rbl_mixxx::Library::open(&mixxx.db).unwrap();
    let (location, _root, mut writer) = rbxport_library();
    let warm_up = library.playlists().unwrap()[0].id;
    import(&library, &mut writer, Some(&[warm_up]), Some(&[]));

    // A different playlist, and the crate the folder is over: nothing of
    // either is in the library yet, so nothing is asked about.
    let both: Vec<i64> = library.playlists().unwrap().iter().map(|list| list.id).collect();
    let fresh = rbl_mixxx::collection(&library, Some(&both[1..]), Some(&[])).unwrap();
    assert_eq!(fresh.same_named_playlists(&writer).unwrap(), Vec::<String>::new());

    // The one already imported is named, so the DJ is asked about it.
    let again = rbl_mixxx::collection(&library, Some(&[warm_up]), Some(&[])).unwrap();
    assert_eq!(again.same_named_playlists(&writer).unwrap(), ["Warm Up"]);

    // The folder alone is never a question, even though it exists.
    assert_eq!(rbl_mixxx::collection(&library, None, None).unwrap().same_named_playlists(&writer).unwrap(), ["Warm Up"]);
    drop(writer);
    drop(location);
}

/// A copy that severs its link lands flat: the lists are among the DJ's own,
/// with no `Mixxx` folder over them and no `Mixxx Crates` folder either.
#[test]
fn a_copy_at_the_root_wraps_nothing() {
    let mixxx = Fixture::new();
    let first = mixxx.add_track("First", "Artist");
    mixxx.add_playlist("Warm Up", 1, 0, &[first]);
    mixxx.add_crate("Favourites", &[first]);
    let library = rbl_mixxx::Library::open(&mixxx.db).unwrap();

    let flat = rbl_mixxx::collection_at_root(&library, None, None).unwrap();
    let names: Vec<(&str, bool, usize)> = flat.nodes.iter().map(|node| (node.name.as_str(), node.folder, node.depth)).collect();
    assert_eq!(names, [("Warm Up", false, 0), ("Favourites", false, 0)]);
    drop(library);

    // The Sync Manager's import keeps the two folders it has always made.
    let library = rbl_mixxx::Library::open(&mixxx.db).unwrap();
    let folders = rbl_mixxx::collection(&library, None, None).unwrap();
    let names: Vec<(&str, bool, usize)> = folders.nodes.iter().map(|node| (node.name.as_str(), node.folder, node.depth)).collect();
    assert_eq!(
        names,
        [("Mixxx", true, 0), ("Warm Up", false, 1), ("Mixxx Crates", true, 0), ("Favourites", false, 1)],
    );
}
