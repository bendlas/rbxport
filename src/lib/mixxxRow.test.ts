import { describe, expect, it } from "vitest";

import type { MixxxTrack } from "@/ipc/types";
import { mixxxRowId, rowFromMixxxTrack } from "./mixxxRow";

const TRACK: MixxxTrack = {
  id: 42, title: "First", artist: "A", album: "One", bpm: 174, key: "F#m",
  lengthMs: 305_400, path: "/Music/warm/first.flac", missing: false,
};

describe("a Mixxx row as a browser row", () => {
  it("names the file, so a deck resolves it the way it resolves a loose one", () => {
    expect(mixxxRowId(TRACK)).toBe("file:/Music/warm/first.flac");
    expect(rowFromMixxxTrack(TRACK).id).toBe("file:/Music/warm/first.flac");
  });

  it("carries what Mixxx knows in the units the browser uses", () => {
    const row = rowFromMixxxTrack(TRACK);
    expect(row.title).toBe("First");
    expect(row.bpmX100).toBe(17_400);
    expect(row.durationSec).toBe(305);
    expect(row.key).toBe("F#m");
    expect(row.fileName).toBe("first.flac");
    // Nothing is claimed that only an imported track has.
    expect(row.analysed).toBe(0);
    expect(row.hasArtwork).toBe(false);
    expect(row.hotCues).toEqual([]);
    expect(row.missing).toBeUndefined();
  });

  it("says so when the file is another machine's", () => {
    expect(rowFromMixxxTrack({ ...TRACK, missing: true }).missing).toBe(true);
  });

  it("leaves an unknown tempo at zero rather than guessing one", () => {
    expect(rowFromMixxxTrack({ ...TRACK, bpm: null, key: null, lengthMs: 0 }).bpmX100).toBe(0);
    expect(rowFromMixxxTrack({ ...TRACK, key: null }).key).toBe("");
  });
});
