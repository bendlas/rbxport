#![allow(clippy::assert_is_empty)]
use std::path::{Path, PathBuf};

use rbl_mixxx_fixture::Fixture;

use crate::{
    apply_with, is_mixxx_process, merge, preview_with, record_import, revert_with, FieldValue,
    ImportRecord, Merged, RbxportTrack,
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
    assert!(matches!(merge(2, 2, 2), Merged::Same { advance_base: false }));
    assert!(matches!(merge(2, 3, 3), Merged::Same { advance_base: true }));
    assert!(matches!(merge(2, 3, 2), Merged::Mine));
    assert!(matches!(merge(2, 2, 3), Merged::Theirs));
    assert!(matches!(merge(2, 3, 4), Merged::Both));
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
