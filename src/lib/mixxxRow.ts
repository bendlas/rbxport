/**
 * A Mixxx row seen as a browser row.
 *
 * The Mixxx pane's rows are Mixxx's, not this library's: nothing about them is
 * in `master.db`, so there is no track id to write to and no analysis file to
 * draw. What a deck needs, though, is only a file and what to call it — and a
 * loose `file:` id is how the Explorer already hands a deck a file the library
 * does not hold (`rbl_index`'s `audio_path_of` resolves one straight to the
 * path). A Mixxx row therefore loads through exactly the same path a file in
 * the Explorer does, and needs nothing of its own in the backend.
 */
import type { MixxxTrack, RowDto } from "@/ipc/types";

/** The row's id: the file it names, as the deck and the waveform commands
 *  take a file the library does not hold. */
export function mixxxRowId(track: MixxxTrack): string {
  return `file:${track.path}`;
}

/** The file's own name, for the Info panel's File Name and a tooltip. */
function fileNameOf(path: string): string {
  return path.split(/[\\/]/).at(-1) ?? path;
}

/**
 * What a deck and the information panel read about a Mixxx row.
 *
 * Fields Mixxx does not have — genre on a track, rating here, a release date,
 * artwork, cues in rbxport's own form — are empty rather than guessed: the
 * imported copy (if there is one) is where those live. `analysed` is 0 because
 * there is no analysis file for this track yet; a deck shows the file's own
 * waveform once it is played, as it does for any unanalysed file.
 */
export function rowFromMixxxTrack(track: MixxxTrack): RowDto {
  return {
    id: mixxxRowId(track),
    trackNo: track.id,
    title: track.title,
    artist: track.artist,
    album: track.album,
    genre: "",
    label: "",
    comment: "",
    bpmX100: track.bpm === null ? 0 : Math.round(track.bpm * 100),
    key: track.key ?? "",
    durationSec: Math.round(track.lengthMs / 1000),
    rating: 0,
    analysed: 0,
    dateAdded: "",
    releaseDate: "",
    hotCues: [],
    memoryCues: [],
    memoryCueColours: [],
    artworkHue: 0,
    hasArtwork: false,
    fileName: fileNameOf(track.path),
    ...(track.missing ? { missing: true } : {}),
  };
}
