#![allow(clippy::assert_is_empty)]
use std::path::{Path, PathBuf};

use rbl_mixxx_fixture::Fixture;

use crate::{
    apply_with, canonical_grid, cues_from_mixxx, gain_of_mixxx, grid_from_mixxx, is_mixxx_process,
    merge, preview_with, preview_with_stages, record_import, revert_with, CueValue, FieldValue,
    GridValue, ImportRecord, Merged, RbxportTrack, Stages,
};

struct Track {
    id: i64,
    path: String,
    filesize: u64,
    samplerate: Option<i64>,
}

fn mixxx_track(fixture: &Fixture, id: i64) -> Track {
    fixture
        .conn()
        .query_row(
            "SELECT t.location, t.filesize, l.samplerate
             FROM library l JOIN track_locations t ON t.id = l.id WHERE l.id = ?1",
            [id],
            |row| {
                Ok(Track {
                    id,
                    path: row.get(0)?,
                    filesize: u64::try_from(row.get::<_, i64>(1)?).unwrap(),
                    samplerate: row.get(2)?,
                })
            },
        )
        .unwrap()
}

fn rbxport_track(track: &Track, content_id: &str, play_count: i64, last_played_at: Option<&str>) -> RbxportTrack {
    RbxportTrack {
        content_id: content_id.to_owned(),
        path: track.path.clone(),
        play_count,
        last_played_at: last_played_at.map(str::to_owned),
        rating: 0,
        cues: Vec::new(),
        grid: None,
        gain: None,
    }
}

fn import_record(track: &Track, content_id: &str, play_count: i64, last_played_at: Option<&str>) -> ImportRecord {
    ImportRecord {
        mixxx_id: track.id,
        content_id: content_id.to_owned(),
        path: track.path.clone(),
        filesize: track.filesize,
        samplerate: track.samplerate,
        play_count,
        last_played_at: last_played_at.map(str::to_owned),
        rating: 0,
        cues: Vec::new(),
        grid: None,
        gain: None,
    }
}

fn state_root() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn set_mixxx(fixture: &Fixture, id: i64, timesplayed: i64, last_played_at: Option<&str>) {
    fixture
        .conn()
        .execute(
            "UPDATE library SET timesplayed = ?1, last_played_at = ?2 WHERE id = ?3",
            rusqlite::params![timesplayed, last_played_at, id],
        )
        .unwrap();
}

fn mixxx_value(fixture: &Fixture, id: i64) -> (i64, Option<String>) {
    fixture
        .conn()
        .query_row(
            "SELECT timesplayed, last_played_at FROM library WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
}

fn backups(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().contains(".rbxport-backup-")))
        .collect()
}

#[test]
fn mixxx_process_names_are_recognised() {
    assert!(is_mixxx_process("mixxx"));
    assert!(is_mixxx_process("mixxx.exe"));
    assert!(!is_mixxx_process("mixxxdb"));
    assert!(!is_mixxx_process("rbxport"));
}

#[test]
fn a_three_way_merge_names_who_changed() {
    assert!(matches!(merge(&2, &2, &2), Merged::Same { advance_base: false }));
    assert!(matches!(merge(&2, &3, &3), Merged::Same { advance_base: true }));
    assert!(matches!(merge(&2, &3, &2), Merged::Mine));
    assert!(matches!(merge(&2, &2, &3), Merged::Theirs));
    assert!(matches!(merge(&2, &3, &4), Merged::Both));
}

#[test]
fn a_first_sync_records_a_baseline_and_writes_nothing() {
    let mixxx = Fixture::new();
    let id = mixxx.add_track("One", "Artist");
    set_mixxx(&mixxx, id, 2, Some("2024-01-01 10:00:00"));
    let track = mixxx_track(&mixxx, id);
    let root = state_root();
    let rbxport = vec![rbxport_track(&track, "c1", 2, Some("2024-01-01 10:00:00"))];

    let preview = preview_with(root.path(), &mixxx.db, &rbxport, false).unwrap();
    assert_eq!(preview.new_baselines, 1);
    assert!(preview.changes.is_empty());
    assert!(preview.conflicts.is_empty());
    let patch = apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    assert!(patch.changes.is_empty());
    assert_eq!(backups(mixxx.dir.path()).len(), 0, "no Mixxx row changed, so no backup");
    assert_eq!(mixxx_value(&mixxx, id), (2, Some("2024-01-01 10:00:00".to_owned())));

    // Now rbxport has moved on: one play more.
    let rbxport = vec![rbxport_track(&track, "c1", 3, Some("2024-01-01 10:00:00"))];
    let preview = preview_with(root.path(), &mixxx.db, &rbxport, false).unwrap();
    assert_eq!(preview.new_baselines, 0);
    assert_eq!(preview.changes.len(), 1);
    assert_eq!(preview.changes[0].from, FieldValue::PlayCount(2));
    assert_eq!(preview.changes[0].to, FieldValue::PlayCount(3));

    let patch = apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    assert_eq!(patch.changes.len(), 1);
    assert_eq!(mixxx_value(&mixxx, id).0, 3);
    assert_eq!(backups(mixxx.dir.path()).len(), 1);
    assert!(crate::library_dir(root.path(), &mixxx.db).join("patches").join(format!("{}.json", patch.id)).is_file());

    // The next preview is quiet: the base moved with the write.
    let preview = preview_with(root.path(), &mixxx.db, &rbxport, false).unwrap();
    assert!(preview.changes.is_empty());
    assert!(preview.conflicts.is_empty());
    assert_eq!(preview.mixxx_changes, 0);
}

#[test]
fn an_imported_track_starts_from_the_agreed_value() {
    let mixxx = Fixture::new();
    let id = mixxx.add_track("One", "Artist");
    set_mixxx(&mixxx, id, 4, Some("2024-05-01 20:00:00"));
    let track = mixxx_track(&mixxx, id);
    let root = state_root();
    record_import(
        root.path(),
        &mixxx.db,
        39,
        &[import_record(&track, "c1", 4, Some("2024-05-01 20:00:00"))],
    )
    .unwrap();

    let same = vec![rbxport_track(&track, "c1", 4, Some("2024-05-01 20:00:00"))];
    let preview = preview_with(root.path(), &mixxx.db, &same, false).unwrap();
    assert!(preview.changes.is_empty());
    assert!(preview.conflicts.is_empty());
    assert_eq!(preview.new_baselines, 0);

    let changed = vec![rbxport_track(&track, "c1", 6, Some("2025-01-02 03:04:05"))];
    let preview = preview_with(root.path(), &mixxx.db, &changed, false).unwrap();
    assert_eq!(preview.changes.len(), 2);
    let patch = apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    assert_eq!(patch.changes.len(), 2);
    assert_eq!(mixxx_value(&mixxx, id), (6, Some("2025-01-02 03:04:05".to_owned())));
}

#[test]
fn a_conflict_is_reported_and_never_written() {
    let mixxx = Fixture::new();
    let id = mixxx.add_track("One", "Artist");
    set_mixxx(&mixxx, id, 2, None);
    let track = mixxx_track(&mixxx, id);
    let root = state_root();
    record_import(root.path(), &mixxx.db, 39, &[import_record(&track, "c1", 2, None)]).unwrap();

    // Both sides moved the play count, differently.
    set_mixxx(&mixxx, id, 4, None);
    let rbxport = vec![rbxport_track(&track, "c1", 5, None)];
    let preview = preview_with(root.path(), &mixxx.db, &rbxport, false).unwrap();
    assert!(preview.changes.is_empty());
    assert_eq!(preview.conflicts.len(), 1);
    assert_eq!(preview.conflicts[0].base, FieldValue::PlayCount(2));
    assert_eq!(preview.conflicts[0].mine, FieldValue::PlayCount(5));
    assert_eq!(preview.conflicts[0].target, FieldValue::PlayCount(4));

    apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    assert_eq!(mixxx_value(&mixxx, id).0, 4, "the conflict was left alone");
    assert_eq!(backups(mixxx.dir.path()).len(), 0);
}

#[test]
fn a_mixxx_only_change_is_left_alone_and_counted() {
    let mixxx = Fixture::new();
    let id = mixxx.add_track("One", "Artist");
    set_mixxx(&mixxx, id, 2, None);
    let track = mixxx_track(&mixxx, id);
    let root = state_root();
    record_import(root.path(), &mixxx.db, 39, &[import_record(&track, "c1", 2, None)]).unwrap();

    set_mixxx(&mixxx, id, 7, None);
    let rbxport = vec![rbxport_track(&track, "c1", 2, None)];
    let preview = preview_with(root.path(), &mixxx.db, &rbxport, false).unwrap();
    assert!(preview.changes.is_empty());
    assert!(preview.conflicts.is_empty());
    assert_eq!(preview.mixxx_changes, 1);
    apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    assert_eq!(mixxx_value(&mixxx, id).0, 7);
}

#[test]
fn matching_new_values_advance_the_base() {
    let mixxx = Fixture::new();
    let id = mixxx.add_track("One", "Artist");
    set_mixxx(&mixxx, id, 2, None);
    let track = mixxx_track(&mixxx, id);
    let root = state_root();
    record_import(root.path(), &mixxx.db, 39, &[import_record(&track, "c1", 2, None)]).unwrap();

    set_mixxx(&mixxx, id, 5, None);
    let rbxport = vec![rbxport_track(&track, "c1", 5, None)];
    let preview = preview_with(root.path(), &mixxx.db, &rbxport, false).unwrap();
    assert!(preview.changes.is_empty());
    apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    let preview = preview_with(root.path(), &mixxx.db, &rbxport, false).unwrap();
    assert_eq!(preview.mixxx_changes, 0);

    // With the base now at 5, a later rbxport change is a plain candidate.
    let rbxport = vec![rbxport_track(&track, "c1", 6, None)];
    let preview = preview_with(root.path(), &mixxx.db, &rbxport, false).unwrap();
    assert_eq!(preview.changes.len(), 1);
    assert_eq!(preview.changes[0].from, FieldValue::PlayCount(5));
}

#[test]
fn last_played_is_written_only_when_rbxport_knows_one() {
    let mixxx = Fixture::new();
    let known = mixxx.add_track("Known", "Artist");
    let unknown = mixxx.add_track("Unknown", "Artist");
    let track_known = mixxx_track(&mixxx, known);
    let track_unknown = mixxx_track(&mixxx, unknown);
    let root = state_root();
    record_import(
        root.path(),
        &mixxx.db,
        39,
        &[
            import_record(&track_known, "c1", 0, None),
            import_record(&track_unknown, "c2", 0, None),
        ],
    )
    .unwrap();

    set_mixxx(&mixxx, unknown, 0, Some("2024-01-01 00:00:00"));
    let rbxport = vec![
        rbxport_track(&track_known, "c1", 0, Some("2025-02-03 04:05:06")),
        rbxport_track(&track_unknown, "c2", 0, None),
    ];
    let preview = preview_with(root.path(), &mixxx.db, &rbxport, false).unwrap();
    assert_eq!(preview.changes.len(), 1);
    assert_eq!(preview.changes[0].label, "Artist — Known");
    apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    assert_eq!(mixxx_value(&mixxx, known), (0, Some("2025-02-03 04:05:06".to_owned())));
    assert_eq!(
        mixxx_value(&mixxx, unknown),
        (0, Some("2024-01-01 00:00:00".to_owned())),
        "no rbxport history must not clear Mixxx's date"
    );
}

#[test]
fn last_played_conflicts_when_both_sides_moved() {
    let mixxx = Fixture::new();
    let id = mixxx.add_track("One", "Artist");
    set_mixxx(&mixxx, id, 0, Some("2024-01-01 00:00:00"));
    let track = mixxx_track(&mixxx, id);
    let root = state_root();
    record_import(
        root.path(),
        &mixxx.db,
        39,
        &[import_record(&track, "c1", 0, Some("2024-01-01 00:00:00"))],
    )
    .unwrap();
    set_mixxx(&mixxx, id, 0, Some("2024-06-01 00:00:00"));
    let rbxport = vec![rbxport_track(&track, "c1", 0, Some("2025-01-01 00:00:00"))];
    let preview = preview_with(root.path(), &mixxx.db, &rbxport, false).unwrap();
    assert_eq!(preview.changes.len(), 0);
    assert_eq!(preview.conflicts.len(), 1);
    assert_eq!(
        preview.conflicts[0].target,
        FieldValue::LastPlayed(Some("2024-06-01 00:00:00".to_owned()))
    );
}

#[test]
fn identity_changes_and_unverified_rows_are_skipped() {
    let mixxx = Fixture::new();
    let changed = mixxx.add_track("Changed", "Artist");
    let unverified = mixxx.add_track("Unverified", "Artist");
    let track_changed = mixxx_track(&mixxx, changed);
    let track_unverified = mixxx_track(&mixxx, unverified);
    let root = state_root();
    record_import(
        root.path(),
        &mixxx.db,
        39,
        &[
            import_record(&track_changed, "c1", 0, None),
            import_record(&track_unverified, "c2", 0, None),
        ],
    )
    .unwrap();
    mixxx.conn().execute("UPDATE track_locations SET filesize = 999 WHERE id = ?1", [changed]).unwrap();
    mixxx.conn().execute("UPDATE track_locations SET needs_verification = 1 WHERE id = ?1", [unverified]).unwrap();

    let rbxport = vec![
        rbxport_track(&track_changed, "c1", 5, None),
        rbxport_track(&track_unverified, "c2", 5, None),
    ];
    let preview = preview_with(root.path(), &mixxx.db, &rbxport, false).unwrap();
    assert!(preview.changes.is_empty());
    assert_eq!(preview.skipped.len(), 2);
    assert!(preview.skipped.iter().any(|line| line.contains("changed since the last sync")));
    assert!(preview.skipped.iter().any(|line| line.contains("has not verified")));
}

#[test]
fn apply_refuses_while_mixxx_is_running_or_when_it_moved_on() {
    let mixxx = Fixture::new();
    let id = mixxx.add_track("One", "Artist");
    set_mixxx(&mixxx, id, 2, None);
    let track = mixxx_track(&mixxx, id);
    let root = state_root();
    record_import(root.path(), &mixxx.db, 39, &[import_record(&track, "c1", 2, None)]).unwrap();
    let rbxport = vec![rbxport_track(&track, "c1", 5, None)];
    let preview = preview_with(root.path(), &mixxx.db, &rbxport, true).unwrap();
    assert!(preview.mixxx_running);
    let error = apply_with(root.path(), &mixxx.db, &preview, true).unwrap_err();
    assert!(error.to_string().contains("Mixxx is running"));
    assert_eq!(mixxx_value(&mixxx, id).0, 2);

    // The preview was made when Mixxx held 2; Mixxx now holds 3.
    set_mixxx(&mixxx, id, 3, None);
    let error = apply_with(root.path(), &mixxx.db, &preview, false).unwrap_err();
    assert!(error.to_string().contains("changed in Mixxx since the preview"));
    assert_eq!(mixxx_value(&mixxx, id).0, 3, "nothing was written");
}

#[test]
fn revert_puts_the_old_values_back_and_is_guarded() {
    let mixxx = Fixture::new();
    let id = mixxx.add_track("One", "Artist");
    set_mixxx(&mixxx, id, 1, Some("2024-01-01 00:00:00"));
    let track = mixxx_track(&mixxx, id);
    let root = state_root();
    record_import(
        root.path(),
        &mixxx.db,
        39,
        &[import_record(&track, "c1", 1, Some("2024-01-01 00:00:00"))],
    )
    .unwrap();
    let rbxport = vec![rbxport_track(&track, "c1", 3, Some("2025-01-01 00:00:00"))];
    let preview = preview_with(root.path(), &mixxx.db, &rbxport, false).unwrap();
    let patch = apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    assert_eq!(patch.changes.len(), 2);

    revert_with(root.path(), &mixxx.db, &patch.id, true).unwrap_err();
    revert_with(root.path(), &mixxx.db, &patch.id, false).unwrap();
    assert_eq!(mixxx_value(&mixxx, id), (1, Some("2024-01-01 00:00:00".to_owned())));
    assert!(revert_with(root.path(), &mixxx.db, &patch.id, false).is_err(), "already reverted");

    // With the base back at the old value, the same change is a candidate again.
    let preview = preview_with(root.path(), &mixxx.db, &rbxport, false).unwrap();
    assert_eq!(preview.changes.len(), 2);

    // A second apply whose result Mixxx later changes cannot be reverted over.
    let patch = apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    set_mixxx(&mixxx, id, 9, Some("2025-01-01 00:00:00"));
    let error = revert_with(root.path(), &mixxx.db, &patch.id, false).unwrap_err();
    assert!(error.to_string().contains("changed in Mixxx"));
    assert_eq!(mixxx_value(&mixxx, id).0, 9, "the revert wrote nothing");
}

#[test]
fn schema_40_is_supported_too() {
    let mixxx = Fixture::with_schema(40);
    let id = mixxx.add_track("One", "Artist");
    let track = mixxx_track(&mixxx, id);
    let root = state_root();
    record_import(root.path(), &mixxx.db, 40, &[import_record(&track, "c1", 0, None)]).unwrap();
    let rbxport = vec![rbxport_track(&track, "c1", 2, None)];
    let preview = preview_with(root.path(), &mixxx.db, &rbxport, false).unwrap();
    assert_eq!(preview.schema, 40);
    apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    assert_eq!(mixxx_value(&mixxx, id).0, 2);
}


#[test]
fn ratings_write_back_with_a_conflict_and_revert() {
    let mixxx = Fixture::new();
    let id = mixxx.add_track("One", "Artist");
    mixxx.conn().execute("UPDATE library SET rating = 2 WHERE id = ?1", [id]).unwrap();
    let track = mixxx_track(&mixxx, id);
    let root = state_root();
    let mut record = import_record(&track, "c1", 0, None);
    record.rating = 2;
    record_import(root.path(), &mixxx.db, 39, &[record]).unwrap();

    let mut rbxport = rbxport_track(&track, "c1", 0, None);
    rbxport.rating = 5;
    let stages = Stages { ratings: true, ..Stages::default() };
    let preview = preview_with_stages(root.path(), &mixxx.db, &[rbxport.clone()], stages, false).unwrap();
    assert_eq!(preview.changes.len(), 1);
    assert_eq!(preview.changes[0].from, FieldValue::Rating(2));
    assert_eq!(preview.changes[0].to, FieldValue::Rating(5));
    let patch = apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    let rating: i64 = mixxx.conn().query_row("SELECT rating FROM library WHERE id = ?1", [id], |row| row.get(0)).unwrap();
    assert_eq!(rating, 5);
    revert_with(root.path(), &mixxx.db, &patch.id, false).unwrap();
    let rating: i64 = mixxx.conn().query_row("SELECT rating FROM library WHERE id = ?1", [id], |row| row.get(0)).unwrap();
    assert_eq!(rating, 2);

    // Both sides moved differently: a conflict, never written.
    mixxx.conn().execute("UPDATE library SET rating = 4 WHERE id = ?1", [id]).unwrap();
    rbxport.rating = 3;
    let preview = preview_with_stages(root.path(), &mixxx.db, &[rbxport], stages, false).unwrap();
    assert!(preview.changes.is_empty());
    assert_eq!(preview.conflicts.len(), 1);
    assert_eq!(preview.conflicts[0].target, FieldValue::Rating(4));
}

#[test]
fn cues_replace_only_the_mapped_types_and_revert_cleanly() {
    let mixxx = Fixture::new();
    let id = mixxx.add_track("One", "Artist");
    mixxx.add_hot_cue(id, 0, 1000, "drop", 0xF2_3F_2C);
    // An analyser marker rbxport does not own: it must survive every write.
    mixxx.conn().execute(
        "INSERT INTO cues (track_id, type, position, length, hotcue, label, color)
         VALUES (?1, 8, 0, 0, -1, '', 0)",
        [id],
    ).unwrap();
    let track = mixxx_track(&mixxx, id);
    let library = rbl_mixxx::Library::open(&mixxx.db).unwrap();
    let target_cues = cues_from_mixxx(&library.cues(id).unwrap(), 44_100);
    assert_eq!(target_cues.len(), 1);
    let root = state_root();
    let mut record = import_record(&track, "c1", 0, None);
    record.cues = target_cues.clone();
    record_import(root.path(), &mixxx.db, 39, &[record]).unwrap();

    let mut rbxport = rbxport_track(&track, "c1", 0, None);
    rbxport.cues = vec![
        CueValue { kind: 1, position_ms: 1500, length_ms: 0, hotcue: 0, label: "new".to_owned(), colour: 5 },
        CueValue { kind: 4, position_ms: 3000, length_ms: 500, hotcue: -1, label: String::new(), colour: 2 },
    ];
    let stages = Stages { cues: true, ..Stages::default() };
    let preview = preview_with_stages(root.path(), &mixxx.db, &[rbxport.clone()], stages, false).unwrap();
    assert_eq!(preview.changes.len(), 1);
    match (&preview.changes[0].from, &preview.changes[0].to) {
        (FieldValue::Cues(from), FieldValue::Cues(to)) => {
            assert_eq!(from.len(), 1);
            assert_eq!(to.len(), 2);
        }
        other => panic!("unexpected change {other:?}"),
    }
    let patch = apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    let conn = mixxx.conn();
    let mut statement = conn
        .prepare("SELECT type, position, length, hotcue, label, color FROM cues WHERE track_id = ?1 ORDER BY type, position")
        .unwrap();
    let rows: Vec<(i64, i64, i64, i64, String, i64)> = statement
        .query_map([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows.len(), 3, "the type 8 marker stays");
    assert_eq!(rows[0], (1, 132_300, 0, 0, "new".to_owned(), 0x3F_C0_40));
    assert_eq!(rows[1], (4, 264_600, 44_100, -1, String::new(), 0xF2_3F_2C));
    assert_eq!(rows[2].0, 8);
    let reread = cues_from_mixxx(&library.cues(id).unwrap(), 44_100);
    assert_eq!(reread, rbxport.cues);

    revert_with(root.path(), &mixxx.db, &patch.id, false).unwrap();
    let reread = cues_from_mixxx(&library.cues(id).unwrap(), 44_100);
    assert_eq!(reread.len(), 1);
    assert_eq!(reread[0], target_cues[0]);
    let type8: i64 = mixxx.conn().query_row("SELECT COUNT(*) FROM cues WHERE track_id = ?1 AND type = 8", [id], |row| row.get(0)).unwrap();
    assert_eq!(type8, 1);
}

#[test]
fn a_grid_writes_its_protobuf_and_reverts() {
    let mixxx = Fixture::new();
    let id = mixxx.add_track("One", "Artist");
    mixxx.set_beat_grid(id, 500, 128.0);
    let track = mixxx_track(&mixxx, id);
    let library = rbl_mixxx::Library::open(&mixxx.db).unwrap();
    let row = library.track(id).unwrap().unwrap();
    let target_grid = grid_from_mixxx(&row).unwrap();
    assert_eq!(target_grid, GridValue { anchor_ms: 500, bpm_x100: 12_800, beats_ms: Vec::new() });
    let root = state_root();
    let mut record = import_record(&track, "c1", 0, None);
    record.grid = Some(target_grid.clone());
    record_import(root.path(), &mixxx.db, 39, &[record]).unwrap();

    let mut rbxport = rbxport_track(&track, "c1", 0, None);
    rbxport.grid = Some(GridValue { anchor_ms: 1000, bpm_x100: 12_450, beats_ms: Vec::new() });
    let stages = Stages { grid: true, ..Stages::default() };
    let preview = preview_with_stages(root.path(), &mixxx.db, &[rbxport.clone()], stages, false).unwrap();
    assert_eq!(preview.changes.len(), 1);
    let patch = apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    let row = library.track(id).unwrap().unwrap();
    assert_eq!(grid_from_mixxx(&row), rbxport.grid);
    assert_eq!(row.beats_version.as_deref(), Some("BeatGrid-2.0"));
    assert!((row.bpm.unwrap() - 124.5).abs() < 1e-9);
    assert!(row.bpm_lock);
    revert_with(root.path(), &mixxx.db, &patch.id, false).unwrap();
    let row = library.track(id).unwrap().unwrap();
    assert_eq!(grid_from_mixxx(&row), Some(target_grid));
    assert!((row.bpm.unwrap() - 128.0).abs() < 1e-9);
}

#[test]
fn a_variable_grid_round_trips_as_a_beat_map() {
    let mixxx = Fixture::new();
    let id = mixxx.add_track("One", "Artist");
    let track = mixxx_track(&mixxx, id);
    let root = state_root();
    record_import(root.path(), &mixxx.db, 39, &[import_record(&track, "c1", 0, None)]).unwrap();
    let mut rbxport = rbxport_track(&track, "c1", 0, None);
    let map = canonical_grid(&[0, 500, 1100], None).unwrap();
    assert_eq!(map.beats_ms, vec![0, 500, 1100]);
    rbxport.grid = Some(map.clone());
    let stages = Stages { grid: true, ..Stages::default() };
    let preview = preview_with_stages(root.path(), &mixxx.db, &[rbxport], stages, false).unwrap();
    apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    let row = rbl_mixxx::Library::open(&mixxx.db).unwrap().track(id).unwrap().unwrap();
    assert_eq!(row.beats_version.as_deref(), Some("BeatMap-1.0"));
    assert_eq!(grid_from_mixxx(&row), Some(map));
}

#[test]
fn gain_writes_ratio_and_reverts_to_null() {
    let mixxx = Fixture::new();
    let id = mixxx.add_track("One", "Artist");
    let track = mixxx_track(&mixxx, id);
    let root = state_root();
    record_import(root.path(), &mixxx.db, 39, &[import_record(&track, "c1", 0, None)]).unwrap();
    let mut rbxport = rbxport_track(&track, "c1", 0, None);
    rbxport.gain = Some(1.5);
    let stages = Stages { gain: true, ..Stages::default() };
    let preview = preview_with_stages(root.path(), &mixxx.db, &[rbxport], stages, false).unwrap();
    assert_eq!(preview.changes.len(), 1);
    assert_eq!(preview.changes[0].from, FieldValue::Gain(None));
    assert_eq!(preview.changes[0].to, FieldValue::Gain(Some(1.5)));
    let patch = apply_with(root.path(), &mixxx.db, &preview, false).unwrap();
    let row = rbl_mixxx::Library::open(&mixxx.db).unwrap().track(id).unwrap().unwrap();
    assert_eq!(gain_of_mixxx(&row), Some(1.5));
    revert_with(root.path(), &mixxx.db, &patch.id, false).unwrap();
    let row = rbl_mixxx::Library::open(&mixxx.db).unwrap().track(id).unwrap().unwrap();
    assert_eq!(gain_of_mixxx(&row), None);
}

#[test]
fn disabled_stages_are_left_alone() {
    let mixxx = Fixture::new();
    let id = mixxx.add_track("One", "Artist");
    let track = mixxx_track(&mixxx, id);
    let root = state_root();
    record_import(root.path(), &mixxx.db, 39, &[import_record(&track, "c1", 0, None)]).unwrap();
    let mut rbxport = rbxport_track(&track, "c1", 5, Some("2025-01-01 00:00:00"));
    rbxport.rating = 4;
    rbxport.gain = Some(2.0);
    let preview = preview_with_stages(root.path(), &mixxx.db, &[rbxport], Stages::default(), false).unwrap();
    assert!(preview.changes.is_empty());
    assert!(preview.conflicts.is_empty());
    assert_eq!(preview.mixxx_changes, 0);
}
