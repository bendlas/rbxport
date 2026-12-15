# Mixxx interop

Plan prepared December 12, 2026. Phases 0–2 and the import half of Phase 3's
follow-up are **implemented**; Phase 4 (writeback) is not started, and the
offset measurements Phase 0 asked for are still outstanding. What was measured
lives in [the reference page](../reference/mixxx-interop.md), not here.
Evidence markers follow the usual convention: `[OBS]` observed in source,
`[ASSUME]`, `[UNKNOWN]`.

Scope: rbxport imports a Mixxx library into its rekordbox library, and later
writes a chosen set of changes back to Mixxx. Mixxx stays the source of truth.
rbxport does not become a Mixxx editor, and no Mixxx table is created in
`master.db`.

## Intended result

With **Preferences › Advanced › Mixxx integration** enabled, `File › Import
Mixxx Library…` reads the Mixxx database read-only, shows the playlists and
crates, and imports the chosen ones into the current library: tracks,
metadata overrides, beat grid, hot cues, memory cues, loops, key, rating,
colour, and play history. Progress appears on the status line, the summary
reads like the rekordbox XML import's, and the whole import is one Edit › Undo
entry.

A later phase adds `File › Sync with Mixxx…`, which previews and applies
rbxport-side changes back to Mixxx (play counts, ratings, cues, grid, gain)
while Mixxx is closed.

## Product framing

Per [the parity decision flow](../development/rekordbox-parity-decisions.md),
this is an RBXport-specific workflow, not a rekordbox parity item: rekordbox
has no Mixxx integration. It therefore needs an explicit product decision.

The plan assumes the answer is "yes, but kept out of the core path":

- `rbl-mixxx` is a separate crate in the workspace, and `src-tauri` depends on
  it behind a `mixxx` cargo feature.
- The user-visible switch is a preference, default **off**. While it is off,
  the menu item is absent and nothing in the import pipeline changes.
- While it is on, the interface and the failure modes are the same as the
  existing `Import rekordbox xml…` and `Import iTunes Library xml…` items: same
  file picker position, same status-line progress, same summary line, same
  replacement confirm for same-named lists, same undo behaviour. Enabling the
  feature adds an import source; it does not add a second workflow.

## What is verified

Mixxx, from `mixxxdj/mixxx` branch `2.5` (the release line your installed
2.5.6 comes from) and `main`:

- [OBS] Schema versions are in `res/schema.xml`: **2.5 = 39**, `main` = 40.
  The live version is in `settings` under `mixxx.schema.version`. All revisions
  from 1 up are listed there, so a fixture builder applies 1..N in order to an
  empty file.
- [OBS] Tables and the columns this plan reads: `library` (`artist`, `title`,
  `album`, `album_artist`, `composer`, `grouping`, `genre`, `tracknumber`,
  `tracktotal`, `year`, `comment`, `duration`, `samplerate`, `channels`,
  `bitrate`, `bpm`, `bpm_lock`, `beats`, `beats_version`, `beats_sub_version`,
  `key_id`, `keys`, `rating`, `color`, `replaygain`, `replaygain_peak`,
  `timesplayed`, `last_played_at`, `datetime_added`), `track_locations`
  (`location`, `filename`, `directory`, `filesize`, `fs_deleted`,
  `needs_verification`), `cues` (`type`, `position`, `length`, `hotcue`,
  `label`, `color`), `Playlists` (`name`, `position`, `hidden`),
  `PlaylistTracks` (`position`, `pl_datetime_added`), `crates`,
  `crate_tracks`.
- [OBS] **Units differ by table.** `cues.position` and `cues.length` are
  *engine sample positions*; `cuedao.cpp` binds
  `getPosition().toEngineSamplePosMaybeInvalid()`, and `frame.h` scales by
  `mixxx::kEngineChannelCount`, a **stereo constant (2)** that has nothing to
  do with the file's channel count. So seconds = `position / (samplerate ×
  2)` for every file, mono included. A beat grid's `first_beat.frame_position`
  is a *frame* position (`audio::FramePos(frame_position)` in `beats.cpp`), so
  seconds = `frame_position / samplerate`. Mixing these up is a silent 2× error;
  using the file's channel count instead of the constant is a second, quieter
  one for mono files (`MixxxToRekordbox` divides by the file's channels).
- [OBS] Cue types (`src/track/cueinfo.h`): 1 HotCue, 2 MainCue, 3 Beat (unused),
  4 Loop, 5 Jump, 6 Intro, 7 Outro, 8 N60dB. Hot cue indices are consecutive
  from 0.
- [OBS] Beat grids are protobuf (`src/proto/beats.proto`): `BeatGrid`
  (`bpm.bpm` as `double`, `first_beat.frame_position`) for
  `BeatGrid-1.0`/`BeatGrid-2.0`, and `BeatMap` (a repeated, enabled/disabled
  beat list) for `BeatMap-1.0`. Keys are `src/proto/keys.proto`
  `KeyMap`/`ChromaticKey`; `library.key_id` is that enum (1..24), which is the
  same numbering `MixxxToRekordbox` maps to Lancelot.
- [OBS] `library.replaygain` is stored **as a linear ratio**
  (`trackdao.cpp` binds `getReplayGain().getRatio()`), with
  `replaygain_peak` alongside. Rekordbox's Auto Gain is dB in
  `djmdMixerParam` — a different quantity, see risks.
- [OBS] `library.color` is an RGB integer, quantised by Mixxx's own palette but
  not restricted to it.
- [OBS] Playlists are **flat** (no parent column) and ordered by
  `PlaylistTracks.position`; `hidden` is 0 for a normal list and 2 for a
  history list. **Crates are unordered sets**; the table for order, or against
  it, is `library.rating`/`title` or `crate_tracks.rowid` [UNKNOWN which is
  expected].
- [OBS] Mixxx 2.5 has a Rekordbox feature
  (`src/library/rekordbox/rekordboxfeature.cpp`) that reads
  `PIONEER/rekordbox/export.pdb` plus ANLZ files from a USB drive into a
  read-only cache, including beat grid, hot cues, memory cues, loops and key.
  It re-derives the MP3 decoder offset with `mp3guessenc`: CoreAudio
  12/13/26/50 ms for cases A/B/C/D, MAD 26 ms for A and D, FFmpeg 26 ms for D
  only, plus 48 ms for `.m4a` under CoreAudio only. This is the same table
  `MixxxToRekordbox`'s `offset_handlers.py` implements, in the other direction.

rbxport:

- [OBS] `crates/rbl-db/src/xml.rs` (rekordbox XML) and
  `crates/rbl-db/src/itunes.rs` (Music.app plist) already funnel into one
  importer: `Writer::import_file`, `create_folder`, `create_playlist`,
  `set_tracks`, `add_cue`, `add_loop`, one progress callback, one
  `XmlImportReport`. Same-name list replacement and its undo entry are
  covered in [library undo](../reference/library-undo.md).
- [OBS] The XML importer reads only `TrackID`, `Name`, `Artist`, `Location`,
  `Rating`, `Comments` and `POSITION_MARK` `Num`/`Start`/`End`. `TEMPO`,
  `Tonality`, `Genre`, `Album`, `Colour`, `TotalTime` and cue colours/names are
  currently dropped.
- [OBS] Grid authoring exists: `rbl_anlz::encode::author_with_rekordbox_waves_and_pvbr`
  takes an arbitrary `&[rbl_anlz::Beat]` (`beat_number`, `tempo_x100`,
  `time_ms`), `src-tauri/src/analysis.rs` journals and publishes it, and
  `Writer::set_complete_local_analysis` registers the files. `2EX` extended
  grids exist for dynamic tempo but are only partly covered.
- [OBS] Cues are database rows (`Writer::add_cue`, `add_loop`,
  `set_cue_colour`, `set_cue_comment`, `move_hot_cue`); the ANLZ cue list is
  authored at export time (`rbl_anlz::cues::sections`), so importing cues
  needs no ANLZ cue writing.
- [OBS] Precedents for third-party data entering the library:
  `Writer::import_device_analysis`, `import_usb_cues`, `import_usb_history`,
  `add_to_history`, `record_play`, and the backend-only
  `Writer::set_auto_gain_with_undo` ([auto gain](../reference/auto-gain.md)).
- [OBS] The audio timeline is a deliberate contract: MP3 as rekordbox maps it
  with encoder delay **not** trimmed, AAC/MP4 honouring declared priming
  ([audio timeline](../reference/audio-timeline.md)). Mixxx positions live on
  Mixxx's decoded timeline, so every imported time is an offset problem, not
  a formula.
- [OBS] Sidecar state outside `master.db` is precedented (`dirs::data_dir()`
  use in `grid.rs`, `file_journal`), which is where sync state belongs; adding
  tables to `master.db` would break rekordbox compatibility and `rbl-difftool`.
- [OBS] No protobuf dependency exists today, and there is no headless CLI
  (scripting is AppleScript).

## Problem space

| Axis | Question this plan answers |
| --- | --- |
| Direction | Import first (Mixxx → rbxport). Writeback is planned, phased, and gated. |
| Coupling | Read Mixxx's SQLite schema read-only, behind a version gate. No writes to Mixxx in v1 of the import path. |
| Code home | New `rbl-mixxx` crate behind a `mixxx` feature; import command in `src-tauri`; UI follows the existing import items. |
| Timeline | Per-format, per-MP3-case offset calibration, measured rather than assumed. |
| Identity | Absolute path plus Mixxx `library.id` in a sidecar keyed by library; never by title. |
| Safety | Read-only open, schema gate, snapshot consistency, one undo entry, no library writes until the plan is validated. |
| Lossy fields | Enumerated per field below, each with a stated policy. |
| Analysis | Imported grid is written and Analysis Locked; the waveform comes from rbxport's own analysis. |
| Tooling | `MixxxToRekordbox` is not replaced. It remains the route for transcoding and for users who do not want the integration. |

## Design

### 1. Crate boundary

`crates/rbl-mixxx` (library crate, no Tauri, no writes):

- `Library::open(path)` — `rusqlite` with `OpenFlags::SQLITE_OPEN_READ_ONLY`.
  Refuses when a hot journal or a non-empty `-wal` cannot be read
  consistently; reports `mixxx.schema.version` and the Mixxx version string
  from `settings`.
- `Library::playlists()`, `Library::crates()`, `Library::collection()`.
- `Track` — the mapped row (below), with raw Mixxx values kept alongside the
  converted ones so a caller can show what it read.
- `beats.rs` — `BeatGrid-1.0/2.0` and `BeatMap-1.0` decoding.
- `keys.rs` — `ChromaticKey` → rekordbox `ScaleName`, both notations.
- `cue.rs` — Mixxx cue rows → rbxport cue writes (kind, ms, colour index,
  comment, loop end).
- `offset.rs` — the decoder/timeline compensation table.

Protobuf: the messages carry three to five fields. Hand-parse the varints in
this crate, the way `itunes.rs` hand-parses its plist, instead of adding
`prost` to the workspace for two fixed schemas. If the messages start to grow
with Mixxx's schema, adding `prost` is the fallback, not a rewrite.

### 2. Schema gate

- Known and tested: Mixxx schema **39** (2.5) and **40** (`main`).
- Older versions: refuse with a message naming the found version, because
  column sets changed (`beats_version` at 12, `key_id` at 22, cue `color` at 31,
  `library.color` at 32, `last_played_at` at 35, `tuning_frequency_hz` at 40).
  Reading those as zero would silently drop grids and cues.
- Newer versions: refuse, with "this Mixxx version is newer than rbxport
  knows". Never guess across a schema boundary.
- The gate is one function with one table of supported versions, so adding 41
  later is a test plus a row.

### 3. The import intermediate

Today the XML and iTunes parsers each produce `rbl_db::xml::XmlLibrary`; that
type is too small for Mixxx (no bpm, no grid anchor, no cue colour, no key).
Rather than growing `XmlLibrary` into a lowest common denominator, introduce
`rbl_db::import::Collection` beside it:

```
Collection { tracks: Vec<Track>, nodes: Vec<Node> }
Track { source_id, path, title, artist, album, album_artist, genre, year,
        track_no, comment, rating, colour, bpm_x100, key, duration_sec,
        grid: Option<Grid>, cues: Vec<Cue>, play_count: Option<u32> }
Grid { anchor_ms, bpm_x100, beats: Option<Vec<Beat>> }   // beats only for BeatMap
Cue  { kind, position_ms, end_ms: Option<u32>, colour: Option<u8>, comment }
Node { name, folder, depth, track_ids }
```

`xml.rs` and `itunes.rs` then map into it (their existing behaviour becomes a
subset), and `rbl-mixxx` produces it directly. One importer loop, one progress
contract, one report, one undo entry — the properties the XML path already has
(and is tested for).

### 4. Units and timelines

Conversion, stated once so it is not re-derived per call site:

| Value | Mixxx | rbxport target |
| --- | --- | --- |
| cue position/length | engine sample positions (frames × 2) | `ms = round(position / (samplerate × 2) × 1000)` — the 2 is `kEngineChannelCount`, not the file's channels |
| grid anchor | frames (`FramePos`) | `ms = round(frame_position / samplerate × 1000)` |
| bpm | `double` | `bpm_x100 = round(bpm × 100)` |
| cue/rating/colour | RGB int, 0..5, RGB int | cue colour index 1..8, 0..5, colour `ColorID` |

Then the timeline step: Mixxx's times are on Mixxx's decoded timeline, and
rbxport's are on rekordbox's. Whether that is 0 ms or 26 ms depends on the
format and, for MP3, on the file's Xing/LAME case. Two independent references
exist — Mixxx's own table in `rekordboxfeature.cpp` and `offset_handlers.py` —
and they are not obviously the same sign convention. Therefore:

**The offset table is calibrated by measurement, not by reading either
implementation.** A harness generates fixtures whose transients are at known
positions in WAV, FLAC, AIFF, MP3 (each of the four case-A..D headers), and
`.m4a`; a Mixxx DB fixture places cues and a grid at those positions; the
import writes them; rbxport's decoder reports where it finds the transients.
The measured delta per format becomes the table, with the fixture and the
measurement recorded next to it. `rbl_core::mpeg` already reads MP3 headers,
so the case classification does not need a new dependency.

Mixxx's decoder is a build-time choice: CoreAudio on macOS, MAD historically,
FFmpeg on Linux and Windows in 2.5. The table is therefore keyed by
(platform, format, MP3 case), the platform default is used, and a preference
can override it for an unusual build. Anything unmeasured stays 0 ms and is
reported as an `[UNKNOWN]` in the import summary rather than silently applied.

### 5. Grid, cues, and the analysis interplay

A track imported with a Mixxx grid has no waveform yet. If rbxport's analyzer
then runs, it would overwrite the grid the user built in Mixxx. The plan:

1. Import the file (`Writer::import_file`), which reads tags from the audio.
2. Apply the document's overrides — the fields Mixxx holds and the tags do not.
3. Write the grid: build `rbl_anlz::Beat` from the imported anchor and tempo
   (one beat plus `tempo_x100` for `BeatGrid-*`, the enabled beat list for
   `BeatMap-1.0`), author DAT/EXT/2EX through the same journal path
   `analysis.rs` uses, then `set_complete_local_analysis`. Waveform sections
   are absent until analysis runs.
4. Write cues: `add_cue`/`add_loop` for hot cues (bank = `hotcue` index),
   `MainCue`/`Intro`/`Outro` as memory cues, plus `set_cue_colour` and
   `set_cue_comment`.
5. `set_analysis_lock(track, on)` so the analyzer cannot retime the imported
   grid, and record that the lock came from the import in the sidecar so it
   can be explained and reversed.
6. Queue the waveform-only analysis. This needs a "analyse waveforms, keep the
   existing grid" mode in `rbl-analysis`/`analysis.rs`; today analysis is
   all-or-nothing. That is the main piece of new non-Mixxx work in phase 3.

`BeatMap-1.0` (variable tempo) has no exact rekordbox XML equivalent and only
partial `2EX` coverage in rbxport. Policy: import the enabled beats into `2EX`
when the file's tempo changes are within what the `2EX` writer already
produces; otherwise import only the first anchor plus the average tempo and
report the track as "grid approximated" in the summary.

### 6. Collections

- Playlists: `hidden` 0 only, in `PlaylistTracks.position` order, under a
  top-level `Mixxx` folder, mirroring how the iTunes import builds its own
  tree. Same-named replacement follows the existing rekordbox behaviour and
  its undo entry.
- History lists (`hidden = 2`): never imported as playlists. Their
  `PlaylistTracks.pl_datetime_added` values are the best available play
  history, so phase 4 uses them for play counts.
- Crates: imported as playlists under a `Mixxx Crates` folder. Order is
  `(artist, title)` and documented in the summary, because Mixxx stores no
  order.

### 7. Identity and sidecar

`dirs::data_dir()/rbxport/mixxx/<id>/state.json`, where `<id>` is a stable
digest of the canonical Mixxx database path, with:

- `mixxx id ↔ content id ↔ path`, plus `filesize` and `samplerate` for
  verification;
- the last imported value of every field that a later sync may write back
  (the merge base);
- provenance for Analysis Lock and approximated grids;
- the offset table version used.

Re-import uses this file to be idempotent: same path, same file, existing
content id → update, do not duplicate. A path that no longer resolves is
reported, not migrated.

### 8. Writeback (planned, all fields, phased)

Nothing in the import phases may foreclose this, which is why the sidecar and
the shared intermediate exist from phase 1.

- **Preconditions:** Mixxx is not running (process check; Mixxx holds no lock
  file, which is why detection is by process), the Mixxx schema version is one
  we know, and a timestamped backup of `mixxxdb.sqlite` is written first.
- **Model:** three-way merge per track and per field, base = the sidecar's last
  synced value, target = Mixxx now, mine = rbxport now. Only fields where
  `mine` differs from `base` are candidates; a field where `target` also
  changed is a conflict, shown in a preview, never auto-resolved.
- **Stages:** play counts and last-played → ratings → cues → grid → gain.
  Each stage has its own allowlist and its own tests, so a later stage cannot
  regress an earlier one.
- **Cues:** reverse of the import mapping, including an offset resolution
  table and the colour index → RGB table (`rbl_anlz::cue_colour`), writing
  `cues` rows inside one transaction. Hot cue indices beyond the bank range
  are a conflict, not a silent drop.
- **Grid:** write `beats` protobuf for constant tempo (anchor + bpm), plus
  `bpm`, `bpm_lock`, `beats_version`, `beats_sub_version`. A dynamic rbxport
  grid maps to `BeatMap-1.0` only if every beat is representable; otherwise
  refuse that track.
- **Gain:** rekordbox Auto Gain (dB) → Mixxx `replaygain` (ratio) is a
  semantic change, not a conversion, because Mixxx may have derived its value
  from ReplayGain tags. Default is "off" for this field, with the preview
  showing both values.
- **Never written:** Mixxx analysis blobs, waveforms, cover art caches, and
  the `rekordbox_*` cache tables. Those belong to Mixxx.

## Field mapping

| Data | Mixxx | rbxport / rekordbox | Policy |
| --- | --- | --- | --- |
| File | `track_locations.location` (unique absolute path) | content path | Match by path; verify `filesize` + `samplerate`. Skip `fs_deleted`/`needs_verification` rows with a report line. |
| Title, artist, album, genre, year, track no., album artist, composer, grouping, comment | `library.*` | `djmdContent.*` / tags | Mixxx value wins over the tag read; empty Mixxx value leaves the tag value. |
| Duration, samplerate, channels, bitrate | `library.*` | `Length`, `SamplingRate`, … | Take from the file if they disagree; report. |
| BPM | `library.bpm`, `bpm_lock` | `BPM ×100`, grid | Imported through the grid. `bpm_lock` is honoured by the keep-grid analysis pass rather than by Analysis Lock. |
| Beat grid | `beats` + `beats_version` | ANLZ `PQTZ`/`PQIE`, `2EX` | `BeatGrid-*` exact; `BeatMap-1.0` exact if representable, else anchor+average with a report line. |
| Key | `key_id` (`ChromaticKey`) | `djmdKey.ScaleName` | Table both notations; unknown → leave unset. |
| Rating | 0–5 | 0–5 | Direct. |
| Colour | RGB int | `ColorID` 1..8 | Nearest palette entry by RGB distance; keep the exact RGB in the sidecar. |
| Hot cues | `cues.type=1`, `hotcue`, label, color | hot cue banks A–H, colour index, comment | Bank = index; RGB → nearest cue colour index; label → comment. |
| Main | `cues.type=2`, label | memory cue | One per track, label kept. |
| Intro / Outro / Jump / Beat / N60dB | `cues.type` 6/7/5/3/8 | nothing | Mixxx's own vocabulary, and almost entirely its analyser's: three unlabelled markers on every track. Dropped, and the report says how many. |
| Loops | `cues.type=4`, `length` | loop cue with end | `add_loop` with the end converted like the position. |
| Play count / last played | `timesplayed`, `last_played_at`, history lists | history + `record_play` | Phase 4; history lists give the timestamps. |
| Collections | `Playlists` (flat, ordered), `crates` (unordered) | folders + playlists | `Mixxx` / `Mixxx Crates` roots; crates ordered by artist, title. |
| Gain | `replaygain` (ratio), `replaygain_peak` | `djmdMixerParam` (dB) | Not imported in the import phases; writeback stage 5, off by default. |
| Date added | `datetime_added` | `DateCreated` | Import where the writer allows it; otherwise leave as import time and say so. |
| Waveform | Mixxx analysis blobs | ANLZ `PWV*` | Never imported. rbxport analyses it. |

## Where this stands (2026-10, after Phase 6a)

Shipped and in use:

| piece | where |
| --- | --- |
| reader + report (`rbl-mixxx`) | `crates/rbl-mixxx`, `cargo run -p rbl-mixxx --example report -- <mixxxdb.sqlite>` |
| one-shot import (whole library or ticked lists) | File › Import Mixxx Library…, `src-tauri/src/mixxx_import.rs` |
| Mixxx as a source on the rail: several libraries, remembered in Preferences, Change…/Forget/Add library… | `src/app/App.tsx`, `src/views/mixxx/MixxxPane.tsx` |
| copy one list into the Playlists root, severing the link | `rbl_mixxx::collection_at_root` + `import_mixxx(at_root)` |
| rows select, show their facts, load onto a deck, drag (deck / playlist / stick) | `src/lib/mixxxRow.ts` — loose `file:` ids |
| keep-the-grid import | `AnalysisSettings.keep_grid`, Preferences › Analysis |

Still open, in the order the plan recommends — but the DJ's answer decides:

1. **Phase 6b — send a Mixxx list to a stick without importing it.** The one
   visible action of the settled design that does not exist. The work is a
   *foreign-track export* path: `export_tracks_to_device` and the USB writer
   build the stick's database from a `master.db` snapshot, so a track rbxport
   does not hold cannot be written at all today. Needed: a track source the
   writer can be handed (audio path, metadata, an authored ANLZ, no library
   row), the stick's own row ids assigned by the writer, and a decision on what
   the stick records about the list's origin (see 3). Large: new export path,
   not a flag on the old one.
2. **Phase 4 — writeback** (play counts → ratings → cues → grid → gain). This
   is the DJ's original "later" want: adjustments made in rbxport going back to
   Mixxx. Needs the sidecar identity/merge-base (design §7), a three-way merge
   per field, a conflict view, the Mixxx-closed guard and a backup. Also the
   only thing that would make a two-way bind meaningful.
3. **Read-back routing.** A stick written from a Mixxx list should read its
   history/cues back into Mixxx. Depends on 1 (the stick must record which
   lists are Mixxx's) and is close to 4.
4. **Phase 0 — offsets.** Everything still ships at zero, tagged `[UNKNOWN]`.
   Measuring needs a person at a scratch Mixxx profile (~15 min, recipe in
   `docs/reference/mixxx-interop.md`); headless Mixxx will not scan or analyse.
5. **Phase 5 — verify an export in Mixxx 2.5.6** (`/nix/store/0gf0wgwkfhr70z6slgazs6hl38kl8b44-mixxx-2.5.6/bin/mixxx`):
   export a set to a stick, open it, check playlists, grids, cues, keys. Cheap,
   mechanical, and the cheapest live probe of the offset question.
6. **6a leftovers**: the pane orders by any column and virtualizes its rows
   (done), the Sync Manager's Mixxx column is retired (done). Left: no
   waveform/grid for a Mixxx row on the deck, and the pane's rows do not appear
   in the Info panel by design.

## Phases

### Phase 0 — fixtures and evidence (small, blocking) — fixture done, offsets outstanding

- A fixture builder that creates a `mixxxdb.sqlite` at schema 39 and 40 from
  Mixxx's own `res/schema.xml` migrations, with a handful of synthetic tracks,
  grids in all three encodings, cues of every type, playlists, crates and a
  history list. Lives in `crates/rbl-mixxx/tests/fixtures/`, checked in as the
  schema XML excerpt plus generated rows, not as a binary blob.
- A copy of the real library from your other machine (path, size, schema
  version recorded). Read-only; never used as a write fixture.
- `docs/reference/mixxx-interop.md` filled in with what was measured: schema
  versions, unit conventions, offset measurements, and every `[UNKNOWN]`.

Acceptance: fixtures produce the same mapping output twice in a row; the real
library parses with zero decoded-row errors and a count matching
`SELECT count(*) FROM library WHERE mixxx_deleted = 0`.

Done: the fixture builder and the reference page. Outstanding: the real
library *on this machine*, and the transient harness that turns the offset
table from a citation into a measurement. Until then `offset.rs` returns zero
and prints its reason per track. A copy of a library from another computer
does satisfy the count check, which is how the reader was verified
(20,661 rows, zero decode errors), but not the offset check.

### Phase 1 — `rbl-mixxx`, read and map only — done

- `Library::open` with the schema gate; playlists, crates, collection, tracks,
  grids, keys, cues.
- `rbl-mixxx`'s own tests over the fixtures; a `diff_report` example binary
  that prints what an import *would* write, field by field, without touching a
  library.

Acceptance: the diff report on the real library lists every track with its
mapped grid, cues and metadata, and every `[UNKNOWN]` the mapping hit. No
writes anywhere.

Done as `crates/rbl-mixxx/examples/report.rs`; run against the reference
library it reports 9,471 tracks, 780 grids and 8,168 cues.

### Phase 2 — import command and interface — done

- `rbl_db::import::Collection` and the XML/iTunes adapters onto it (behaviour
  preserving; existing tests must pass unchanged).
- `import_mixxx` command in `src-tauri/src/commands.rs`, argument
  `{ path, selections, replace }`, progress event like
  `import_xml`'s, `XmlImportReport`-shaped summary.
- Menu item behind the preference (`src/lib/nativeMenu.ts`,
  `src-tauri/src/menu.rs`), selection dialog reusing the Sync Manager's tree
  component.
- Undo: one entry per import, matching the XML import's rules.

Acceptance: importing a fixture playlist creates tracks, playlist order,
grids, cues and colour; the import is one undo; a second import of the same
fixture adds nothing and replaces list members in place.

Done, with one shape change worth recording: the shared intermediate is
`rbl_db::importer::{Collection, ImportedTrack, ImportedNode, ImportedCue,
ImportedGrid}`, not `rbl_db::import::Collection`, and the XML and iTunes
importers now map *through* it, which gave the XML path `TEMPO`, `Tonality`,
`Genre`, `Album`, `Colour`, `Year`, `TrackNo` and `Composer` on the way. A
constant grid from an XML `TEMPO` is written the same way a Mixxx grid is.

### Phase 3 — analysis interplay — keep-grid done, Analysis Lock not mapped

- "Analyse waveform, keep grid" mode, so `analysis.rs` can fill waveform
  sections for imported tracks without retiming them.
- Analysis Lock set from `bpm_lock`, explained in the UI, reversible.

Done: `AnalysisSettings.keep_grid` (Analysis Setting › Keep the beat grid,
Preferences › Analysis › Keep the beat grid), which rebuilds the waveform
around the `PQTZ` the track already has and keeps its times and tempo. Not
done, deliberately: `bpm_lock` → Analysis Lock. Mixxx's switch means "do not
redetect the tempo", and rbxport's means "do not analyse at all", which would
also cost the track its waveform; keep-grid honours it without that cost, and
a plain analysis is the explicit way to retime.

Acceptance: an imported track shows a waveform, keeps the imported anchor and
tempo to the millisecond, and survives a re-analysis without retiming.

### Phase 4 — writeback staging

Play counts → ratings → cues → grid → gain, each with the merge base, the
preview, the backup, and the Mixxx-closed guard. Each stage ships behind its
own preference and produces a reversible patch record.

### Phase 5 — Mixxx reading an rbxport USB export (independent, cheap)

Not rbxport code, but the same evidence base: export a set to a stick, open it
in Mixxx 2.5.6, and check playlists, grids, hot cues, memory cues, keys and
playback position alignment. Anything Mixxx's PDB/ANLZ reader rejects is a
compatibility bug worth fixing anyway, and it doubles as the cheapest live
probe of the offset question.

### Phase 6 — Mixxx as a browsing source (6a done, 6b outstanding)

The direction settled on after using the import: the Sync Manager is not
where Mixxx belongs. An opened `mixxxdb.sqlite` should be a **source** on the
main window's rail, beside Playlists / Explorer / Devices, with Mixxx's own
lists browsable there and two things you can do with one:

1. **Copy it into rbxport's Playlists** — the import that exists, one list at
   a time, with "keep the beat grid" offered as it is in the Analysis dialog
   (off: rbxport re-analyses and the copy is rbxport's own; on: Mixxx's grid
   and cues come with it and are not retimed).
2. **Send it to a device**, keeping Mixxx's analysis, without the tracks
   entering rbxport's library.

**A copy severs the link.** No record of where a copied list came from is
kept and nothing syncs back afterwards; the copy is rbxport's playlist from
then on. That is why it can land at the **Playlists root** rather than under
a `Mixxx` folder — there is no link that a folder would be tracking. (The
current import lands under a `Mixxx` folder because it is the same import
path as before; dropping that is a flag in `rbl_mixxx::collection`, which
today always pushes the folder node.)

There is **no "bound device" concept** and none is wanted: Mixxx playlists
and rbxport playlists are simply two kinds of list that go to the same stick
as the DJ needs them. Reading back from a stick stays where the list came
from — a list written from a Mixxx playlist is read back **into Mixxx**, as
appropriate, rather than becoming an rbxport playlist. A true two-way *bind*
(copy once, then sync grid and cue changes back to Mixxx) is not needed now;
it is Phase 4's writeback with a per-list origin record, and it should not be
built until writeback is.

Done as 6b (first half): **Send to device…** in the pane writes the list to a
chosen stick — the tracks as files the library does not hold, the list as a
playlist with no library id, Mixxx's grid and cues authored into an analysis
file beside each track, and the waveform drawn from the audio. Nothing enters
`master.db`. A `file:` id in an export now names a file
(`ExportSelection`/`track_export_selection`), so Export Track of an Explorer
loose file and a drag of any loose row onto a stick work too.

Done as 6a: the `mixxx` rail section (after Preferences › Advanced turns
Mixxx on and its library is read), the tree from `mixxx_library_at`, the pane
`MixxxPane` over `mixxx_tracks`, and **Copy** — an import of one list with
`at_root`, so the copy lands among the DJ's playlists with no folder and no
link. **Send to a device** is 6b; nothing of it exists yet — the groundwork is
the section below.

Several libraries, and a location that survives a restart: which libraries the
section holds is `advanced.mixxxLibraries` in Preferences — paths, plus
`"default"` for wherever Mixxx keeps its own — so a copy of Mixxx elsewhere
(machine, stick, test install) is an entry like any other. A heading is one
library: **Change…**, **Forget**, **Add library…**. A library that cannot be
read keeps its heading and the reason, so it can be repaired or removed
instead of becoming invisible. The `Mixxx` / `Mixxx Crates` folders still
exist in the File menu's whole-library import and not in a copy.

### 6b step 4: the origin record (built)

A stick written from a Mixxx list must say so, for three reasons, in the order
they bite:

1. **Cleanup.** `ExportSelection::for_stick_bound` with `delete_unlisted_music`
   removes files the stick holds and the library does not. Every track of a
   Mixxx send has `library_id == 0`, so a later sync with cleanup on would take
   the whole list off the stick. That is wrong today, not just unpolished.
2. **Read-back.** A stick's history and cues are brought back to the list they
   came from. Without a record, they can only go into the library.
3. **Re-export.** A second send of the same list should rewrite what the stick
   already holds instead of adding a second copy beside it.

Shape, on the stick's own record (`rbl_export::Manifest`):

```rust
pub struct Manifest {
    // … existing fields …
    /// Set when the stick was written from a Mixxx library rather than (or
    /// as well as) this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mixxx: Option<MixxxRecord>,
}

pub struct MixxxRecord {
    /// The `mixxxdb.sqlite` that was read, as an absolute path.
    pub library: String,
    /// `mixxx.schema.version` at the time.
    pub schema: i64,
}

pub struct ManifestPlaylist {
    // … existing fields …
    /// The Mixxx list this playlist was written from, when it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mixxx_list: Option<MixxxListRef>,
}

/// `kind` is `"playlist"` or `"crate"`; `id` is Mixxx's own row id.
pub struct MixxxListRef { pub kind: String, pub id: i64 }
```

**A path, not a fingerprint** `[ASSUME]`: Mixxx's database carries no
uuid column we can rely on — `settings` holds the schema version and UI state,
not an identity — so the record names the file it read. A library that has
moved leaves the record pointing at nothing, which the read-back has to handle
anyway ("which Mixxx library?" is a fair question), and a fingerprint of the
track table would be both expensive to compute and unstable after any
rescan. If a real identity turns up in Mixxx's schema, this is the one field
to revisit.

The rules the record implies:

- **Cleanup** keeps any file whose playlist carries a `mixxx_list`, and any
  track with `library_id == 0` that one of those playlists names — even if the
  library has never heard of it.
- **Re-export** matches a Mixxx track by `source` path (the manifest already
  stores it) rather than by library id, so the same file is not written twice.
- **Read-back** gains a destination: a stick whose record says
  `mixxx_list` for the playlist offers "into Mixxx" beside "into the library",
  and refuses with a reason when that `library` path is gone.

Built as designed, except for re-export and read-back, which wait for a reason
to exist: `Manifest.mixxx` and `ManifestPlaylist.mixxx_list` are written by the
send and read by the cleanup pass, and a playlist a library sync carries keeps
its origin. The tests hold both ends: the file survives a cleanup sync while
the record says where it came from, and is removed once that is taken away.

The preparation half of a send used to be silent — the selection is decoded and
given a waveform per track before the writer is called at all, so a long list
sat on its first event for minutes. `ProgressEmitter` (in `commands.rs`) is
shared by both halves now, so those per-track "preparing" events reach the
status bar's progress bar, sequenced after nothing and before the copying.

A second send of the same list reuses what the first one put there: the
manifest key for a track with no library id is its source path, and the export
matches on it, so the stick keeps one copy (tested). A row whose file is not on
this machine is named in the report and left out, and the rest of the list
still goes — which is what a library copied from another machine needs.

**Still open**: the read-back destination itself (Phase 4).

### 6b groundwork: what the writer already does, and what it does not

Read before writing any of it:

- The stick writer's unit of work is `rbl_export::SourceTrack`
  (`crates/rbl-export/src/lib.rs:210`). It already carries everything a
  foreign track needs: `source_path`, the metadata fields, `cues:
  Option<Vec<ExportCue>>` and `analysis: Vec<(String, Vec<u8>)>` — the ANLZ
  bytes to copy — and `id: u64`, documented as "`djmdContent.ID`, or 0 for a
  file that is not in the library".
- What blocks a foreign track is only the selection step:
  `export_tracks_to_device` (`src-tauri/src/commands.rs:1823`) parses its ids
  as `u64` (`filter_map(|t| t.parse().ok())`), so a `file:` id is silently
  dropped, and `ExportSelection::from_sources` builds `SourceTrack`s from
  `rbl_index::Library` rows. So "Export Track" of an Explorer loose file does
  not work either — this is one gap, not two.
- Authoring ANLZ from a grid already exists on the import side:
  `rbl_export::import_grid` writes a grid into the library's ANLZ, and the
  keep-grid import (`AnalysisSettings.keep_grid`) rebuilds a waveform around
  an existing grid. Authoring has to run the other way: ExportCue list +
  beat grid in memory → PCO2/PCOB bytes.

The work, in order:

1. **A foreign track in a selection.** Give `ExportSelection` a way to take
   `Vec<ForeignTrack>` (path, Mixxx metadata, cues, grid) next to the library
   ids, each becoming a `SourceTrack` with `id: 0`, `analysis` held in memory,
   and its own `device` identity rule. `keep_unlisted` already covers "the
   stick holds these as well as its playlists".
2. **Ids that name a file.** `export_tracks_to_device` accepts `file:<path>`
   ids and turns them into 1's foreign tracks (metadata read from the file's
   tags, as `loose_row` does for the Explorer), so the existing Export Track
   and drop-on-a-stick paths start working for loose files too.
3. **Mixxx's analysis onto the stick.** From the Mixxx library: grid from the
   beats blob, cues from `cues` (types 1/2/4 only, as the import), positions in
   the units of `docs/reference/mixxx-interop.md`, authored into ANLZ. Offsets
   apply here exactly as they do on import.
4. **Origin on the stick** — designed in "6b step 4" above, not built. Until
   it is, a cleanup pass would take a Mixxx list's tracks off the stick, because
   they have no library id. The DJ decided the record goes in now, so read-back
   can land in Mixxx later without a re-export. The stick already carries rbxport's own manifest
   (`rbl_export::Manifest`) — the natural home: per playlist, the Mixxx
   library's identity (path-independent fingerprint, as `db_id` is for
   libraries) and the Mixxx playlist/crate id. Read-back then asks "who wrote
   this list", not "what does this stick hold".
5. **The pane's action.** "Send to a device" on a list (a menu of connected
   devices) and a drag of a *list* node onto a stick, both over 4.

Not part of it: importing the tracks into `master.db` (the point of the
action is that they stay Mixxx's), and paging/sorting in the pane (done).

What 6b still needs:

- ~~The source itself~~ — done. The pane reads through `mixxx_tracks`; paging
  and sorting are Mixxx's own order for now, and there is still no waveform
  preview (there is no ANLZ to draw). Rows select, show their facts in the
  pane's own column, and load onto a deck through a loose `file:` id
  (`src/lib/mixxxRow.ts`), so playing a Mixxx track needed nothing in the
  backend. They drag too, and as loose files they take every drop that already
  takes one: a deck plays the file, a playlist imports then adds it, a stick
  copies it. Mixxx's grid on the deck's waveform is still open.
- **Foreign-track device export.** `export_tracks_to_device` takes library
  ids and the USB writer builds its database from a `master.db` snapshot, so
  a track rbxport does not hold cannot be written today. The missing piece is
  a track source the writer can be given: audio path, metadata, an authored
  ANLZ and no library row. That is the bulk of the phase — a new export path,
  not a flag on the old one. The ANLZ is authored exactly as the keep-grid
  mode does it: grid and cues from Mixxx's blobs, waveform from rbxport.
- **Read-back routing.** When a stick's history or cues come back, the list
  the stick's playlist came from decides where they go. Nothing does that
  today, and it needs the stick to record which lists are Mixxx's (the stick's
  own database can say so) rather than a sidecar in the DJ's library. The DJ
  has decided a stick written from a Mixxx list **does** record that origin
  from the start, so read-back can be added later without a re-export; the
  record's shape is part of 6b's work.

## Validation

- Fixtures per phase, `RB_LITE_TEST=1`, temporary libraries only. The
  installed rekordbox library is never a write fixture.
- Byte-level checks on authored analysis: beat count, first beat time, tempo,
  and that `2EX` is present exactly when the source grid was dynamic.
- A round-trip test: Mixxx fixture → import → export collection to XML →
  compare cue times and anchors against the fixture within one millisecond.
- Offset harness with measured transients, per format and MP3 case.
- Human checks: the summary line and undo behaviour against the XML import's,
  side by side.
- Mixxx itself is the final judge for phase 5 only; nothing in phases 1–4 is
  described as validated by Mixxx until someone opens the result in Mixxx.

## Risks and unknowns

| Risk | Effect | Handling |
| --- | --- | --- |
| Offset sign/direction per format | cues and grids wrong by 13–50 ms while tests on WAV pass | measured harness in phase 0; unreported cases stay 0 and are listed |
| Mixxx schema drift | silent mis-read of new columns | version gate; refuse unknown versions |
| `BeatMap-1.0` | lossy grids | representability check, report line, keep the raw beats in the sidecar |
| Gain semantics | Mixxx loudness normalisation changed | writeback stage 5, off by default, preview shows both |
| Crates have no order | arbitrary playlist order | documented rule, user-editable afterwards |
| Mixxx writes while rbxport reads | torn read | read-only open in one transaction, schema check, refuse on hot journal |
| Mono files | cue times doubled if the file's channel count is used | divide by the stereo engine constant, and keep a mono fixture in the harness |
| Writeback conflicts | lost edits in either app | three-way merge with base from the sidecar; conflicts are shown, never resolved |
| `master.db` pollution | rekordbox compatibility, `rbl-difftool` | no Mixxx tables or sync columns in `master.db` |
| Big libraries | import slower than the perf budget allows | batched transactions, one index refresh per import, progress reporting (the #284 lesson: never reopen the library per track) |

Open `[UNKNOWN]`s to settle in phase 0 or 1:

- Which rbxport writer path carries "times played" for local tracks, and
  whether a Mixxx history list should become rbxport history entries or a
  count.
- Whether Mixxx's FFmpeg path trims AAC priming the way rbxport's declared
  timeline does — this decides whether `.m4a` needs an offset at all.
- Which crate row order users expect.
- Whether `bpm_lock` means "do not re-analyse" in the same sense as
  rekordbox's Analysis Lock, or something narrower.

## Open decisions for the product owner

1. Ship the preference default-off, or make it visible but inert until a
   Mixxx database is detected?
2. Is a "Mixxx" folder root acceptable for imported lists, or should they land
   at the Playlists root (with the collision risk that implies)?
3. Writeback default: which stages ship enabled, and is "Mixxx must be closed"
   acceptable as the documented requirement?
4. Does this feature belong in the shipped app at all, or in a `rbxport-mixxx`
   fork/companion, given the "fewer features" vision?
5. ~~Where Mixxx lives in the interface~~ — **decided**: a source on the main
   window's rail, not a Sync Manager column (Phase 6). Two actions per list:
   copy into rbxport's Playlists, or send it to a device keeping Mixxx's
   analysis and leaving the library alone.
6. ~~Does a copy keep a link back to Mixxx~~ — **decided**: no. A copy severs
   the link and may land at the Playlists root. There is no "bound device"
   and no per-list binding: Mixxx lists and rbxport lists simply go to the
   same stick as needed, and what a stick reads back goes to the side it came
   from — a list written from Mixxx is read back into Mixxx. A two-way bind
   would be Phase 4's writeback plus an origin record, and is not wanted
   before writeback exists.
