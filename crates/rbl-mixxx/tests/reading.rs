//! Reading a Mixxx library: the schema gate, the units, and the mapping into
//! the import's own terms. Nothing here writes to a library.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreadable_literal)]

use rbl_mixxx_fixture::{self as fixture, Fixture};
use rbl_mixxx::{Library, MixxxError, SCHEMA_VERSIONS};

#[test]
fn a_library_of_this_schema_opens_and_says_which_version_it_is() {
    let fixture = Fixture::new();
    let library = Library::open(&fixture.db).unwrap();
    assert_eq!(library.settings().schema_version, 39);
    assert_eq!(library.settings().last_used_version, Some(39));
    assert!(SCHEMA_VERSIONS.contains(&library.settings().schema_version));
}

#[test]
fn a_schema_this_crate_does_not_know_is_refused_rather_than_guessed_at() {
    let future = Fixture::with_schema(41);
    match Library::open(&future.db) {
        Err(MixxxError::UnsupportedSchema { found, known }) => {
            assert_eq!(found, 41);
            assert!(known.contains("39"), "{known}");
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    // And an older one, whose columns differ, is refused the same way.
    let older = Fixture::with_schema(35);
    assert!(matches!(Library::open(&older.db), Err(MixxxError::UnsupportedSchema { found: 35, .. })));
}

#[test]
fn something_that_is_not_a_mixxx_library_is_said_to_be_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("other.sqlite");
    rusqlite::Connection::open(&path).unwrap().execute_batch("CREATE TABLE t (x)").unwrap();
    assert!(matches!(Library::open(&path), Err(MixxxError::NotMixxx)));
    assert!(matches!(Library::open(dir.path().join("nothing.sqlite")), Err(MixxxError::Sql(..))));
}

#[test]
fn a_deleted_or_missing_track_is_not_part_of_the_collection() {
    let fixture = Fixture::new();
    let here = fixture.add_track("Here", "Artist");
    let gone = fixture.add_track("Gone", "Artist");
    fixture.conn().execute("UPDATE library SET mixxx_deleted = 1 WHERE id = ?1", [gone]).unwrap();
    let library = Library::open(&fixture.db).unwrap();
    assert_eq!(library.track_ids().unwrap(), vec![here]);
}

#[test]
fn cues_and_grids_land_on_milliseconds_off_mixxx_s_own_units() {
    let fixture = Fixture::new();
    let track = fixture.add_track("One", "Artist");
    fixture.add_hot_cue(track, 0, 1000, "drop", 0xFF4880);
    fixture.add_hot_cue(track, 4, 60_000, "", 0);
    fixture.add_loop(track, 30_000, 4000);
    fixture.set_beat_grid(track, 500, 128.0);
    let library = Library::open(&fixture.db).unwrap();

    let cues = library.cues(track).unwrap();
    let hot: Vec<_> = cues.iter().filter(|cue| cue.kind == rbl_mixxx::CueType::HotCue).collect();
    assert_eq!(hot.len(), 2);
    assert_eq!(hot[0].position_ms, 1000);
    assert_eq!(hot[0].label, "drop");
    assert_eq!(hot[1].hotcue, 4);
    assert_eq!(hot[1].position_ms, 60_000);
    let saved_loop = cues.iter().find(|cue| cue.kind == rbl_mixxx::CueType::Loop).unwrap();
    assert_eq!((saved_loop.position_ms, saved_loop.length_ms), (30_000, Some(4000)));

    let collection = rbl_mixxx::collection(&library, None, None).unwrap();
    let imported = &collection.tracks[0];
    let grid = imported.grid.as_ref().unwrap();
    assert_eq!(grid.anchor_ms, 500);
    assert_eq!(grid.bpm_x100, 12_800);
    // Two hot cues and the memory loop, in position order; the grid carries
    // no beat list.
    assert_eq!(imported.cues.len(), 3);
    assert_eq!(imported.cues[0].kind, 1);
    assert!(imported.cues[1].is_loop());
    assert_eq!(imported.cues[2].kind, 6, "pad E is kind 6: A, B, C are 1 to 3, 4 is unused, so D is 5");
}

#[test]
fn a_mono_file_reads_its_cue_at_the_same_time_as_a_stereo_one() {
    // Mixxx's engine positions are frame × 2 whatever the file's channels
    // are. Dividing by the file's channel count doubles a mono file's times.
    let fixture = Fixture::new();
    let mono = fixture.dir.path().join("mono.wav");
    fixture::write_wav(&mono, 44_100, 1, 2);
    let track = fixture.add_track_at("Mono", "Artist", &mono, 44_100, 1);
    fixture.add_hot_cue(track, 0, 1500, "", 0);
    let library = Library::open(&fixture.db).unwrap();
    assert_eq!(library.cues(track).unwrap()[0].position_ms, 1500);
}

#[test]
fn the_tree_holds_playlists_and_crates_under_their_own_folders() {
    let fixture = Fixture::new();
    let first = fixture.add_track("First", "C");
    let second = fixture.add_track("Second", "A");
    let third = fixture.add_track("Third", "B");
    fixture.add_playlist("Set", 1, 0, &[second, first]);
    // A history list and Auto DJ are not playlists to import.
    fixture.add_playlist("2024-01-01", 2, 2, &[first]);
    fixture.add_playlist("Auto DJ", 3, 1, &[]);
    fixture.add_crate("Crate", &[third, first]);
    let library = Library::open(&fixture.db).unwrap();

    let playlists = library.playlists().unwrap();
    assert_eq!(playlists.iter().map(|list| list.name.as_str()).collect::<Vec<_>>(), ["Set"]);

    let collection = rbl_mixxx::collection(&library, None, None).unwrap();
    let names: Vec<&str> = collection.nodes.iter().map(|node| node.name.as_str()).collect();
    assert_eq!(names, [rbl_mixxx::PLAYLISTS_FOLDER, "Set", rbl_mixxx::CRATES_FOLDER, "Crate"]);
    assert!(collection.nodes[0].folder);
    assert!(!collection.nodes[1].folder);
    assert_eq!(collection.nodes[1].depth, 1);
    // Ids are the source's own, so the list keeps its order.
    assert_eq!(collection.nodes[1].track_ids, vec![second.to_string(), first.to_string()]);
    // The crate is sorted by artist: First is C, so it comes last.
    assert_eq!(collection.nodes[3].track_ids, vec![third.to_string(), first.to_string()]);
    // Every track of the collection is there, whether or not a list names it.
    assert_eq!(collection.tracks.len(), 3);
}

#[test]
fn choosing_one_playlist_imports_only_what_it_names() {
    let fixture = Fixture::new();
    let first = fixture.add_track("First", "A");
    let second = fixture.add_track("Second", "B");
    let in_set = fixture.add_playlist("Set", 1, 0, &[first]);
    fixture.add_playlist("Other", 2, 0, &[second]);
    let library = Library::open(&fixture.db).unwrap();
    let collection = rbl_mixxx::collection(&library, Some(&[in_set]), Some(&[])).unwrap();
    assert_eq!(collection.tracks.len(), 1);
    assert_eq!(collection.tracks[0].source_id, first.to_string());
    assert!(collection.nodes.iter().all(|node| node.name != "Other"));
}

#[test]
fn a_track_s_rating_colour_and_key_come_through_in_rekordbox_s_terms() {
    let fixture = Fixture::new();
    let track = fixture.add_track("Tagged", "Artist");
    fixture
        .conn()
        .execute(
            "UPDATE library SET rating = 4, color = 16711680, key = 'Gm', key_id = 20, comment = '', genre = '', year = '' WHERE id = ?1",
            [track],
        )
        .unwrap();
    let library = Library::open(&fixture.db).unwrap();
    let collection = rbl_mixxx::collection(&library, None, None).unwrap();
    let imported = &collection.tracks[0];
    assert_eq!(imported.rating, Some(4));
    // 0xFF0000 is red: rekordbox's Red is ColorID 2.
    assert_eq!(imported.colour.as_deref(), Some("2"));
    assert_eq!(imported.key.as_deref(), Some("Gm"));
    // Emptied tags stay empty rather than overwriting the file's own.
    assert_eq!(imported.comment, None);
    assert_eq!(imported.genre, None);
    assert_eq!(imported.year, None);
}
