# Mixxx interop

[Documentation](../README.md)

What rbxport knows about Mixxx's library, how a Mixxx library is imported, and
which parts of the mapping are measured rather than assumed. Written against
Mixxx 2.5 (schema 39) and the plan in
[`docs/plans/mixxx-interop.md`](../plans/mixxx-interop.md). Evidence markers:
`[OBS]` observed, `[ASSUME]`, `[UNKNOWN]`.

Mixxx stays the source of truth: this imports from Mixxx. Nothing is written
back yet, and no Mixxx table or column is ever created in `master.db`.

## Turning it on

Preferences › Advanced › Mixxx › **Import from a Mixxx library** (off by
default; a preference stored before the switch existed is off). It adds
`File › Import Mixxx Library…`, which opens the Sync Manager on a Mixxx column:
the library's playlists and crates in the same tree the iTunes column uses,
ticked and imported with the same button, the same summary and the same
single Edit › Undo entry.

The library read is `mixxxdb.sqlite` from

| Platform | Default location `[OBS]` |
| --- | --- |
| Linux | `~/.mixxx/mixxxdb.sqlite` |
| macOS | `~/Library/Application Support/Mixxx/mixxxdb.sqlite` |
| Windows | `%LOCALAPPDATA%\Mixxx\mixxxdb.sqlite` |

Mixxx's database can be moved, so when the default is absent — or the column's
**Choose…** is used — a file picker asks. A chosen path is not remembered
yet.

## Schema gate

`library.settings` carries `mixxx.schema.version`. `rbl_mixxx::library` reads
it first and refuses anything but the versions it was written against:

| Accepted | Mixxx | Notes |
| --- | --- | --- |
| 39 | 2.5.x | the version this was developed against `[OBS]` |
| 40 | `main` after 2.5 | column sets unchanged from 39 for the tables read here `[OBS]` |

Older versions are refused rather than guessed at: the columns these queries
name changed at revisions 12, 22, 31, 32, 35 and 40 of Mixxx's
`res/schema.xml`. The error names the version found and the versions accepted.

The link is opened `SQLITE_OPEN_READ_ONLY` with no create flag, so a missing
or unreadable database fails instead of producing an empty one, and a
`-wal`/hot journal that cannot be read is refused rather than read torn.

## Units

Two different units appear in Mixxx's rows and they must not be confused.

- A **cue** position and length are *engine sample positions*: frames ×
  `kEngineChannelCount` `[OBS mixxx::kEngineChannelCount]`, which is
  `audio::ChannelCount::stereo()` — the constant 2, whatever the file is. So
  `ms = position / (samplerate × 2) × 1000`, rounded.
- A **beat** frame position is a plain frame number:
  `ms = frame_position / samplerate × 1000`, rounded, with no channel factor.

`cues.position` and `cues.length` are declared `INTEGER` but old rows hold
REAL `[OBS: 7,783 of 51,656 rows are `real`]`. Both are read through one
numeric helper, so a REAL position is not silently dropped.

Mono files are the trap: dividing by the *file's* channel count rather than by
the constant 2 doubles every cue time on a mono track. The fixture library has
a mono track for that reason.

## Timing offsets

Mixxx and rekordbox do not both trim encoder delay, and Mixxx's own reader for
rekordbox sticks compensates per decoder and per MP3 case
(`src/library/rekordbox/rekordboxfeature.cpp`):

| Case | `CoreAudio` | MAD | `FFmpeg` |
| --- | --- | --- | --- |
| MP3 A | 12 ms | 26 ms | 0 |
| MP3 B | 13 ms | 0 | 0 |
| MP3 C | 26 ms | 0 | 0 |
| MP3 D | 50 ms | 26 ms | 26 ms |
| `.m4a` | 48 ms | — | — |
| FLAC, WAV, AIFF, Ogg | 0 | 0 | 0 |

rbxport's `rbl_mixxx::offset` carries this table and classifies an MP3 into
case A–D from the file's own header (`rbl_core::mpeg::timing_case`: Xing/Info
frame, LAME tag, music CRC — the rule `MixxxToRekordbox`'s `get_case_mp3`
uses over `eyed3`). `Offset::for_track` reads the case from the track's file;
a file that is not there, or whose header cannot be read, stays at zero with
`Reason::Unknown` rather than being guessed at. The same conversion is applied
in `rbl_mixxx::imported_track`, so a library import and sending a Mixxx list
to a stick both shift the same way.

**Status: `FFmpeg`/case D is measured — 26 ms; the other cells are Mixxx's
table, not measured here.** The fixture click track encoded as a case-D MP3
(`libmp3lame`/`Lavc`) shows it: see the second fixture reading below. Audacity
and FFmpeg's gapless decode put the clicks back at frame 0 (they trim the
encoder delay); Mixxx's `FFmpeg` decoder does not, so its timeline sits about
25 ms into the file and its cues and grid are placed on that shifted timeline;
rekordbox's timeline additionally plays the Info frame as silence
(`rbl_core::mpeg::rekordbox_lead_frames`), and the difference between the two
is one frame, 1,152 samples = 26.1 ms — the table's value.

**After the decoder fix (2026-12):** rbxport's in-memory index, analysis and
deck use true (gapless) audio, and its own `.DAT` beat grid times are on that
true timeline. `master.db` `djmdCue` rows and rekordbox's ANLZ/XML stay on
rekordbox's stored timeline (`true + rbl_core::mpeg::rekordbox_offset_ms`, 51
ms for the click fixture). `Offset::millis` still maps Mixxx time to the
stored timeline (`stored = mixxx + M`: 24.92 + 26 = 50.92 ms), which is what
`djmdCue` needs; `rbl_export::import_grid` moves an imported grid from that
stored timeline to true audio (`stored - R`: 51 → 0 ms), so a Mixxx grid lands
on the click in rbxport's own deck. On writeback the same two relations run in
reverse (`mixxx = stored - M`, and true grid `+ R - M`).

`[UNKNOWN]` Whether Mixxx's `FFmpeg` path trims AAC priming the way rbxport's
declared timeline does.

### How the measurement would be made

Not done — no number above has been read out of Mixxx. The apparatus does
exist: Mixxx 2.5 from the store runs headless on a virtual display

```
Xvfb :99 -screen 0 1280x800x24 &
DISPLAY=:99 mixxx --settings-path /tmp/mx --log-level info
```

and a fresh `--settings-path` builds its own empty library, upgrading the
schema from 0 to 39 in one run `[OBS]`. What it will not do without a person
at the screen is scan a folder or analyse a track: the library path is set in
its preferences, and a row inserted behind its back is not picked up. So the
measurement is a manual one, in a scratch profile:

1. Put a WAV in the scratch profile's music folder and a silent-looking click
   every 500 ms, starting at frame 0 — 120 BPM exactly, at a known 44.1 kHz.
2. Start Mixxx on that profile, add the file, let it analyse, then place a hot
   cue on the first click and on the click at 4.000 s by eye on the waveform.
3. Read `cues.position`: the difference between the cue's own sample position
   and `frames × 2`, at the known click positions, is the decoder's own lead.
   WAV should be zero. Repeat with the same audio as FLAC, AIFF, `.m4a` and as
   MP3 encoded four ways (the timing-shift cases A–D), which is where the table
   above stops being a citation.
4. Record the numbers here, keyed by (platform, decoder, format, case), and put
   them in `rbl_mixxx::offset` — `Offset::for_track` is the one place that
   returns them.

#### First fixture reading (WAV, 2026-10) `[OBS]`

A scratch profile (schema 39) and one fixture, generated by

```
sox -n -r 44100 -c 1 click.wav synth 0.01 sine 1000 pad 0 0.49 repeat 15
```

— 16 mono 10 ms 1 kHz bursts on an exact 0.5 s lattice, frame 0 to frame
331191, 8.000 s, 120.000 BPM. Two hot cues, one at the start and one placed by
hand on the click at 4.000 s, and the numbers read back out of
`mixxxdb.sqlite`:

| what | Mixxx's number | frames | ms | frames true | lead |
|---|---|---|---|---|---|
| hot cue A | `cues.position = 0` | 0 | 0.000 | 0 | 0.0 |
| hot cue B | `cues.position = 352099.05` | 176049.5 | 3992.05 | 176400 | +7.95 ms, hand-placed (the UI read 3.99) |
| beat grid anchor | `frame_position = 21556` | 21556 | 488.80 | 22050 | +11.2 ms, the detector's own slack on a 10 ms burst |
| `N60dB` span | `0` + `length 662388` | 0 .. 331194 | 0 .. 7509.4 | 0 .. 331191 | **+3 frames, 0.07 ms** |
| track length | `library.duration = 8.0` | — | 8000 | 8000 | — |

**WAV carries no lead: 0 ms, as the table says.** The two numbers that look
like a lead are the two that cannot resolve one — a hand-placed cue (the UI
showed 3.99, and the database agrees to within 8 ms) and a beat detector on a
10 ms burst. The measurement that *is* sample-accurate is the analyser's
`N60dB` span, which is derived from the decoded samples: it ends 3 frames
(0.07 ms) after the last burst really ends, so the decode is aligned with the
file to the frame.

Two things this run settles for the code, beyond the offset:

* **The engine-sample factor is 2 on a mono file**, which is what
  `cue::ENGINE_CHANNELS` asserts (`kEngineChannelCount` is stereo by
  definition, not the file's channel count). `352099.05 / 2 / 44100 =
  3992.05 ms` is the sound of the UI's "3.99" — the wrong factor would have
  put it at 7.98 s.
* **The mapping reads those cues**: `rbl_mixxx::collection` maps that track to
  pad A at 0 ms and pad B at 3992 ms and drops the analyser's
  `N60dB`/`Intro`/`Outro` rows, as the policy says. The Mixxx pane and a
  Mixxx row on a deck draw no cues at all, by design — which is why an import
  is the only place they can be seen today.

**The remaining formats are measured the same way, and the tail is the
measurement**: for each format, encode the same fixture, let Mixxx analyse it,
and compare the `N60dB` span's end with frame 331191. That number needs no
hand at the waveform and no beat detector, and it moves with any decoder
delay, since the delay shifts the whole decoded stream.

The same fixture then makes a good round-trip check: import it into rbxport,
export to a stick, open that stick in Mixxx, and see whether the cues land
where the clicks are.

#### Second fixture reading (MP3, case D, `FFmpeg`, 2026-10) `[OBS]`

The same `click.wav` encoded to `click320.mp3` with `ffmpeg -i click.wav -c:a
libmp3lame -b:a 320k` (`Lavc63.1.`, Xing/Info frame, LAME tag: delay 576,
padding 1440, music CRC `0x5076` — case D), analysed by Mixxx 2.5.6 on Linux
(`FFmpeg` decoder). The file has 309 frames: one Info frame and 308 audio
frames, 354,816 decoded samples = 8.0457 s, which is Mixxx's
`library.duration`; the original audio is 352,800 samples.

| what | Mixxx's number | frames | ms | frames true | lead |
|---|---|---|---|---|---|
| `N60dB` span | `2198` + `length 662424` | 1099 .. 332311 | 24.92 .. 7535.4 | 0 .. 331191 | **+1,107 frames, +25.1 ms** |
| hot cue on the first click | `cues.position = 2198` | 1099 | 24.92 | 0 | +24.9 ms (the analyser's threshold, not a hand) |
| beat grid anchor | `frame_position = 609` | 609 | 13.81 | 22050 − 494, shifted | +1,105 frames vs the WAV grid |
| `N60dB` length | `662424` | 331,212 | 7509.6 | 331,192 | +20 frames, the threshold window |
| track length | `8.045714` | 354,816 | 8045.7 | 352,800 | 308 raw frames |

The analyser, the grid and the hand-placed cue all agree: Mixxx's decoded
timeline for this file starts **1,105 frames (25.1 ms)** into the audio — the
MP3 encoder delay (576) plus decoder delay (529) — because `FFmpeg` inside
Mixxx does not trim the LAME delay. Decoding the same file with FFmpeg's
gapless handling, or opening it in Audacity, puts the first click at frame 0,
and it lands on the WAV click exactly.

So for this file:

* Mixxx is internally consistent: its audio, grid and cues are all on the
  delayed timeline, so the cue lands on the click in Mixxx.
* rbxport's rekordbox timeline adds the Info frame as one frame of silence
  (+1,152 frames: `rekordbox_lead_frames` returns 1,152), putting the click at
  frame 2,259 (51.2 ms) on that timeline.
* The difference between the two timelines is one frame, **26.1 ms**, which is
  the `FFmpeg`/case-D cell of the table above (26 ms). Adding `+26 ms` to
  Mixxx's cue (24.92 ms → 50.92 ms) puts it within 0.3 ms of the click on
  rbxport's timeline.

Before the case was read, `Offset::for_track` passed `None` and took case A
(0 ms on `FFmpeg`): the cue entered rbxport at 24.92 ms while the deck played
the click at 51.2 ms — the track appearing ~26 ms to the right of its cue —
and a stick written from a Mixxx list carried the same 26 ms, which Mixxx's
own reader then applied a second time on the way back in. Both now convert
through the same `imported_track`.

## Beat grids

`library.beats` is a protobuf blob and `beats_version` says which message:

| Version | Message | Handling |
| --- | --- | --- |
| `BeatGrid-1.0` | legacy 16-byte `BeatGridV1Data` (bpm, first beat, both `double`) | constant grid |
| `BeatGrid-2.0` | `mixxx.track.io.BeatGrid` — `bpm`, `first_beat` | constant grid |
| `BeatMap-1.0` | `mixxx.track.io.BeatMap` — repeated `Beat { frame_position, enabled, source }` | imported as beats when every enabled beat sits on one tempo; otherwise the first anchor and the average tempo, and the summary says "grid approximated" |

`Beat.source` is `ANALYZER`, `FILE_METADATA` or `USER`; an `enabled: false`
beat is a marker the user switched off and is not imported. Reading is
hand-rolled over `rbl_core::protobuf` (varints, fixed64, length-delimited)
rather than pulling in `prost` for two frozen schemas.

The grid is written the way `analysis.rs` writes one: `.DAT` with `PQTZ` and
its tempo/beat list, an `.EXT` beside it, `set_complete_local_analysis`, and
the analysis files journalled through `FileJournal` so a failure leaves the
previous ones in place.

`library.bpm_lock` is **not** turned into an Analysis Lock. Mixxx's switch
means "do not redetect this tempo"; rbxport's Analysis Lock means "do not
analyse this track at all", which would also leave it without a waveform. The
second half of this page's "Keeping the grid" section is what honours
`bpm_lock` instead: nothing retimes an imported grid unless someone asks for a
plain analysis.

## Keeping the grid

An import writes a beat grid and nothing else, and a later analysis is what
fills in the waveform. A plain analysis retimes the track — that is what
rekordbox does, and what a DJ who asked for an analysis expects — which would
throw away the grid Mixxx was trusted for.

**Analysis Setting › Keep the beat grid** (and Preferences › Analysis › Keep
the beat grid for tracks analysed from the queue or by Automatic analysis)
rebuilds the waveform around the grid the track already has, to the
millisecond, instead of replacing it. A track with no grid is analysed as
usual, and asking for a plain analysis afterwards retimes as it always did. So
the sequence "import, then analyse with the box ticked" gives a stick-ready
track with Mixxx's grid and rbxport's waveform.

It is off by default: rekordbox has no such box, and a user who never imported
anything should get rekordbox's behaviour.

## Keys

`library.key_id` is `mixxx.track.io.key.ChromaticKey`
(`INVALID=0, C_MAJOR=1 … B_MINOR=24`); `library.key` is display text that may
be a Camelot code (`8A`), an Open Key code (`1d`) or a scale name. rbxport
takes the numeric key when it has one and parses the text otherwise, then
writes rekordbox's spelling:

| Mixxx | Mixxx writes | rekordbox `ScaleName` |
| --- | --- | --- |
| 12 chromatic majors and minors | `Bbm`, `Gbm`, `Dbm` … | `A#m`, `F#m`, `C#m` … |

Camelot is `(chromatic − 1) % 12` for the letter and major/minor for A/B;
1A is `G#m`/`Abm` in that ordering, not `Am` `[OBS, pinned by test]`.

An unknown or unparseable key leaves `djmdKey` alone rather than defaulting to
C major.

## Cues

| Mixxx `cues.type` | Meaning | Imported as |
| --- | --- | --- |
| 1 | Hot cue | Hot cue on pad `hotcue + 1` (A–P); past P is not imported |
| 2 | Main cue | Memory cue, label kept |
| 4 | Loop | Memory cue with an out point (a saved loop off the pads) |
| 3, 5, 6, 7, 8 | Beat, Jump, Intro, Outro, N60dB | not imported |

Intro, Outro and N60dB are **not** imported on purpose. In a 20,661-track
library the analyser had made 11,145 intro, 11,146 outro and 11,146 N60dB
markers, every one of them unlabelled and carrying the same colour; importing
them would put three memory cues on every track that rekordbox never showed
anyone. A type 3 or 5 marker is a Mixxx-only concept with no library row.

Colours are mapped to the nearest of rekordbox's eight cue `ColorID`s by RGB
distance. Mixxx's ordinal 0 means "no colour chosen" and maps to no colour
rather than to black.

## Playlists and crates

- `Playlists.hidden = 0` is a playlist a person made; `hidden = 1` is Mixxx's
  Auto DJ queue and `hidden = 2` is a history list. Only 0 is imported as a
  playlist `[OBS: 15 of 405 in the reference library]`.
- Playlist order is `PlaylistTracks.position`. Mixxx's playlists are flat —
  there is no parent column — so they all land in one top-level folder named
  **Mixxx**.
- Crates have no order at all (`crate_tracks` is a set), so they are imported
  under **Mixxx Crates** ordered by artist then title, and the summary says so.
- A track is imported when a ticked list holds it. Its id is remembered per
  import so the second list that holds it points at the same library row.

## Fields mapped

| Mixxx | rbxport | Note |
| --- | --- | --- |
| `artist`, `title`, `album`, `album_artist`, `composer`, `genre`, `grouping` | same | empty is not a value: the file's own tag stands |
| `tracknumber`, `tracktotal`, `year` | `TrackNo`, `TrackTotal`, `Year` | |
| `comment` | `Commnt` | |
| `duration` | `Length` | |
| `rating` | `Rating` | 0–5 both sides |
| `key_id` / `key` | `djmdKey.ScaleName` | see above |
| `color` | `ColorID` | nearest of rekordbox's palette |
| `bpm` | grid tempo | through the grid, not a `BPM` column edit |
| `replaygain`, `replaygain_peak` | nothing | a linear ratio against Auto Gain's dB; Phase 4 |
| `timesplayed` | `DJPlayCount` | imported on a fresh import `[OBS]`; written back by stage 1 |
| `last_played_at` | newest History session date | not imported (rbxport has no single column); written back by stage 1 when rbxport has a History row |
| `datetime_added` | import time | see `[UNKNOWN]` below |
| analysis blobs, waveforms | nothing | rbxport analyses its own |

## Writeback (Phase 4, stages 1–5)

`File › Sync with Mixxx…` writes the changes rbxport made since the last
import back to `mixxxdb.sqlite`, one opt-in stage at a time:

| Stage | Field | Mixxx column(s) | rbxport value |
| --- | --- | --- | --- |
| 1 | Play count | `library.timesplayed` | `djmdContent.DJPlayCount` |
| 1 | Last played | `library.last_played_at` | newest `djmdHistory.DateCreated` (`Attribute = 0`) of a session holding the track |
| 2 | Rating | `library.rating` | `djmdContent.Rating` (0–5) |
| 3 | Cues | `cues` rows of types 1, 2 and 4 | `djmdCue` rows mapped in reverse |
| 4 | Beat grid | `library.beats`, `beats_version`, `beats_sub_version`, `bpm`, `bpm_lock` | the track's `PQTZ` grid in its `.DAT` |
| 5 | Gain | `library.replaygain` | `djmdMixerParam.GainHigh`/`GainLow`, the Auto Gain linear ratio |

- **Preferences:** each stage has its own switch under Preferences › Advanced ›
  Mixxx (`mixxxWritePlayCounts`, `mixxxWriteRatings`, `mixxxWriteCues`,
  `mixxxWriteGrid`, `mixxxWriteGain`), all default off and never inherited. A
  stage that is off is not mentioned in the preview and leaves the sidecar
  alone; a disabled field does not consume pending rbxport changes.
- **On import:** a freshly imported track takes Mixxx's `timesplayed` into
  `DJPlayCount` and its rating/cues/grid into the sidecar merge base; the
  last played date is recorded in the sidecar (rbxport has no single column
  for it); gain is not imported, so Mixxx's current value is the baseline.
- **Sidecar:** `<data dir>/rbxport/mixxx/<blake3(canonical mixxxdb path)>/state.json`
  (or `$RBXPORT_STATE_DIR/mixxx/…` when that test variable is set). Per track
  it stores `mixxx_id`, `content_id`, `path`, `filesize`, `samplerate` and the
  last agreed base for every field. Version 2 added the new fields; a version
  1 file loads with those baselines absent, and the first sync that enables a
  stage records Mixxx's current value as its baseline without writing it.
- **Three-way merge:** base = sidecar, mine = rbxport, target = Mixxx. A field
  only rbxport changed is a change; only Mixxx changed is left alone and
  counted; both changed to the same value advances the base; both changed
  differently is a conflict that is shown and never written.
- **Last played is only written when rbxport knows one.** A track with no
  History row in rbxport has `None`, which never clears a date Mixxx holds.
- **First sync without a sidecar entry** (libraries imported before writeback)
  records rbxport's current values as the baseline and writes nothing.
- **Identity:** tracks match by `track_locations.location`. The sidecar's
  path, `filesize`, `samplerate` and rbxport `content_id` must still agree;
  `needs_verification` rows and identity changes are skipped with a line in
  the preview.
- **Timeline for cues and grid:** `djmdCue` rows are stored on rekordbox's
  timeline (`true + R`, where `R = rbl_core::mpeg::rekordbox_offset_ms`);
  rbxport reads them as true audio by subtracting `R`, while Mixxx keeps the
  encoder/decoder delay (`Mixxx = stored - M`, where `M` is the measured
  offset table). Import writes cues as `stored = Mixxx + M`. Writeback compares
  cues in Mixxx-timeline milliseconds (`stored - M`) and converts back to
  Mixxx engine samples (`position / (samplerate × 2)`); a 1 ms rounding is
  inherent in rbxport's millisecond cue rows. Colours are canonicalised
  through rbxport's eight-colour palette and labels are trimmed, so an
  unchanged imported cue is not reported as changed. The beat grid in
  rbxport's `.DAT` is on the **true-audio** timeline: `rbl_export::import_grid`
  converts an imported Mixxx grid by subtracting `R` before writing `PQTZ`,
  and writeback places it on Mixxx's timeline by adding `R - M`. On the click
  fixture (`R = 51`, `M = 26`, case D) Mixxx's 25 ms grid becomes true 0 ms in
  rbxport and returns to 25 ms in Mixxx.
- **Cue policy:** only Mixxx types 1 (HotCue), 2 (MainCue) and 4 (Loop) are
  owned and replaced; types 3/5/6/7/8 are left untouched. A rbxport hot cue
  kind 1–3/5–17 maps to pad `kind` (A–C = 1–3, D–P = 5–17); a memory cue kind
  0 with no out point is a MainCue; a kind 0/4 loop is a Loop. A whole mapped
  set is compared and replaced per track, so moving a cue does not leave a
  stale row. Colours map through the same eight-colour table as import.
- **Grid policy:** a constant rbxport grid becomes `BeatGrid-2.0` (one anchor
  frame + `bpm`, `beats_sub_version = 'rounding=V4'`); a variable/*BeatMap*
  grid becomes `BeatMap-1.0` with every beat's frame, and `bpm` is the average
  interval tempo. `bpm_lock` is set to 1 for a written grid. A grid with no
  usable beats clears the Mixxx grid columns.
- **Gain policy:** rbxport's `GainHigh`/`GainLow` binary32 linear factor is
  written to `library.replaygain`; `replaygain_peak` is not touched. This is
  off by default and the preview shows the linear ratio / dB both sides, since
  Mixxx may have derived its ReplayGain from tags rather than Auto Gain.
- **Guards before writing:** Mixxx must not be running (process-name check;
  Mixxx has no lock file), the schema must still be 39 or 40, and a
  `VACUUM INTO` backup named `<db>.rbxport-backup-YYYYMMDD-HHMM.sqlite` is
  written beside the database before the first row changes. The update is one
  transaction, and each row is field-checked against the value the preview
  saw.
- **Patch record:** each non-empty write records
  `<sidecar dir>/patches/<id>.json` with the old and new value of every field.
  `Revert last sync` puts those old values back, refusing the whole revert if
  Mixxx no longer holds what the patch wrote, and backs up first. Cue and grid
  reverts restore the whole field value (including removing rows the patch
  inserted and restoring the previous grid protobuf).
- **Not in Phase 4:** Mixxx history lists (`Playlists.hidden = 2`) are not
  created or merged; stick read-back destination routing is still open (the
  origin record is on the stick).

## What the report prints

```
cargo run -p rbl-mixxx --example report -- ~/.mixxx/mixxxdb.sqlite
```

It opens the library read-only, maps everything, and writes nothing: the
counts, the list tree, the first twenty tracks with their grid, key and cue
counts, and every `[UNKNOWN]` the mapping hit. Run against the reference
library (schema 39, 20,661 live rows, 15 playlists, 59 crates):

```
would import 9471 tracks (9471 with no file on this machine),
780 with a grid, 8168 cues, 76 list nodes
```

The `(no file on this machine)` count is expected: the reference copy came from
another computer, so the paths point at files that are not here. The import
reports them the way the XML import reports a missing file.

## Fixtures

`crates/rbl-mixxx/tests/fixture.rs` builds a `mixxxdb.sqlite` in a temporary
directory with Mixxx 2.5's schema, then inserts: tracks in MP3, FLAC, WAV,
Ogg and mono variants, a `BeatGrid-2.0`, a `BeatMap-1.0` with a disabled beat,
a legacy `BeatGrid-1.0`, hot cues, a main cue, an intro marker that must be
dropped, a loop, a rated and coloured track, playlists in a known order and a
crate. `tests/reading.rs` covers the decoding, `tests/import.rs` covers the
whole path through `rbl_db::importer` into a real `.pdb` and its analysis
files.

## Still unknown

- The offsets above, until the transient harness is run.
- Whether a Mixxx history list should become rbxport history entries or only
  the count; stage 1 imports the count into `DJPlayCount` and leaves history
  lists alone.
- Whether Mixxx's analyse pass and rbxport's disagree about a grid's *first*
  beat often enough that "keep the grid" should be the default after an
  import rather than a box to tick.
- Whether `datetime_added` can be honoured on import, or whether a new row is
  always "added now".

## The source pane

An opened `mixxxdb.sqlite` is a **source** on the main window's rail (`mixxx`),
shown while Preferences › Advanced › Mixxx is on. Which libraries that section
holds is a preference, not a remembered session:

- `advanced.mixxxLibraries` — a list of entries, in rail order. An entry is
  either a `mixxxdb.sqlite` path or the literal `"default"`, which is wherever
  Mixxx keeps its own. `"default"` is stored rather than a resolved path: the
  location differs per platform and moves with Mixxx's settings, so storing it
  would be storing a guess. An empty list is the section turned off while the
  integration stays on.
- The section reads every entry at start. A library that cannot be read keeps
  its **heading** with the reason rather than disappearing: a path that cannot
  be opened is otherwise impossible to remove from the UI.
- Each heading offers **Change…** (pick another file for that entry), **Forget**
  (drop the entry, here and on the next start; the file is untouched and copies
  already made stay) and **Add library…** (a second one beside it — another
  install, or a stick).
- Turning the integration on in Preferences with nothing stored adds
  `"default"`, so the section appears by itself on a machine that runs Mixxx.

Commands behind it:

- `mixxx_default_library(known?)` — the library a caller that names none should
  open: the one opened last in this run, else the first of `known` (the
  preference entries) that is still a file, else the first of Mixxx's own
  places. Null when there is none, so the caller can offer a file dialog.
- `mixxx_library_at(path)` — `MixxxLibraryDto`: the schema version, the
  collection's size, and the tree (`mixxxLibrary` → `mixxxFolder` →
  `mixxxPlaylist`, ids `mixxx:folder:<kind>`, `mixxx:p:<id>`, `mixxx:c:<id>`).
  It also remembers `path` in `AppState.mixxx_library`, which is how the Sync
  Manager's window, unable to be handed one, opens the same file. The main
  window qualifies those ids with the library's index (`mixxx:2:p:7`) before
  they go in the tree, so two libraries' playlist 7 stay apart, and strips it
  again for the commands, which are told the file by path.
- `mixxx_tracks(path, list)` — `MixxxTrackDto[]` in Mixxx's own order, the
  same rows the importer would read (`playlist_tracks` / `crate_tracks`, a
  folder being the concatenation of its kind). A file that is not on this
  machine is a row with `missing: true`, not a missing row: another machine's
  library is the case the pane exists for.

`import_mixxx` takes `atRoot`. With it the collection is built by
`rbl_mixxx::collection_at_root`, which puts the playlists and crates at the
top level with no `Mixxx` / `Mixxx Crates` folders — a copy severs its link to
Mixxx, so nothing about where it came from is kept. Without it, the Sync
Manager's import keeps the two folders.

### Rows

A Mixxx row is not a library row, so it cannot be edited, rated or added to a
playlist as itself; what it can do is play. Clicking a row selects it and the
pane shows what Mixxx knows about it beside the list; double-click or Enter
puts it on deck 1, and the details column has **Load Deck 1** / **Load Deck 2**.
A row whose file is not on this machine refuses both and says so.

`src/lib/mixxxRow.ts` builds the row a deck needs with the id `file:<path>` —
the same loose id the Explorer gives a file the library does not hold, which
`rbl_index::Library::audio_path_of` resolves straight to the path. So a deck
plays a Mixxx track with nothing about it in `master.db`, and no command had to
learn about Mixxx. What the row does *not* carry is analysis: `analysed` is 0
and there is no ANLZ, so the waveform is the file's own (or none) and Mixxx's
grid is not drawn. Such a row also has no Info panel of this library's — hence
the pane's own details column instead of the usual one.

### Dragging

A row can be dragged, and it travels as the loose file it is: the Explorer's
`file:` id with `folder` as its source and no list position (Mixxx's order is
not a view this app can read on from, so a deck's continuation stays off). Every
drop that already takes a loose file therefore takes a Mixxx row, with the
consequences that has always had:

- onto a **deck** — it plays;
- onto a **playlist** — the file is imported into the library first
  (`importLoose`) and then added, as dropping a file from the Explorer does;
- onto a **stick's playlist** — the file is copied, once again like the
  Explorer's;
- onto the **LINK strip** — the player is told to load it, which it can only do
  if the track is in the library.

So a drag is the deliberate action that turns a Mixxx track into a library
track; nothing about the copy imports by itself. Dropped on a **device** it is
copied there as a loose file, which is the same thing the Explorer's loose rows
do.

## Sending a list to a stick

**Send to device…** in a list's heading, then the stick. The result is a USB
player's stick holding the list as it stands, and **nothing in `master.db`**:

- every track becomes a `SourceTrack` with `id: 0` — a file the library does
  not hold. Its tags are read from the file; Mixxx's title, artist, album,
  genre, key, comment, rating and colour win where Mixxx has them.
- Mixxx's **grid and cues** are authored into a `.DAT` / `.EXT` / `.2EX` by
  `rbl_anlz::encode::author_foreign`: `PQTZ` from `ImportedGrid` (through
  `rbl_export::import_grid::beats_of`, so a constant grid is the one beat
  rekordbox needs), `PCOB`/`PCO2` from the cues — memory and A–C in the `.DAT`,
  D–P in the `.EXT`. Cue colours are left at their default: Mixxx's hot-cue
  colour is a table index and a player's is a code.
- the **waveform** is ours, drawn from the audio (`analysis::waves_of`, a
  decode and nothing else — no tempo, no key).
- the **list** becomes a `SourcePlaylist` with `id: 0`, so no library playlist
  is involved; the folder over Mixxx's lists keeps its name if the folder was
  what was sent.
- the stick's **record** says where the list came from: `Manifest.mixxx` names
  the `mixxxdb.sqlite` and its schema, and the playlist's `mixxx_list` names
  the Mixxx list (`playlist` or `crate`, and its id). A cleanup sync of this
  library therefore leaves those files alone — they have no library id, and the
  record says whose they are — and a playlist the sync carries keeps the origin.
- progress is reported **per track while it is prepared**, so a long list moves
  the status bar's bar from the first track rather than at the first copy.
- a track whose **file is not on this machine** is named in the report and left
  out; the rest of the list still goes. A second send of the same list reuses
  the copy the first one made, because a track with no library id is keyed by
  its source path.

`export_mixxx_list(path, list, destination, defaults, compatibility, rxdjR1)`
is the command; `list` is the same tree id the pane holds (`mixxx:p:<id>`,
`mixxx:c:<id>` or a folder over one kind).

The same export path now accepts `file:<path>` ids at all — before this they
were parsed as numbers and dropped, so **Export Track** of an Explorer loose
file wrote nothing, as did a drag of one onto a device.

Removing a list is not offered: the pane browses and copies. Writeback to
Mixxx is a later phase (`docs/plans/mixxx-interop.md`).
