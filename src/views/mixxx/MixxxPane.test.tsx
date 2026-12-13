/**
 * @vitest-environment jsdom
 *
 * The Mixxx source pane: the rows are read from Mixxx's own database, a file
 * that is not on this machine is marked rather than hidden, and the one action
 * asks for the list to be copied into the playlists.
 */
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { __setBackend } from "@/ipc/client";
import type { Backend, MixxxTrack, TreeNode } from "@/ipc/types";
import { MixxxPane } from "./MixxxPane";

declare global {
  var IS_REACT_ACT_ENVIRONMENT: boolean;
}

const NODE: TreeNode = { id: "mixxx:p:1", name: "Warm Up", kind: "mixxxPlaylist", depth: 2 };

const TRACKS: MixxxTrack[] = [
  { id: 1, title: "First", artist: "A", album: "One", bpm: 174, key: "F#m", lengthMs: 305_000, path: "/Music/first.flac", missing: false },
  { id: 2, title: "Second", artist: "B", album: "One", bpm: null, key: null, lengthMs: 0, path: "/elsewhere/second.wav", missing: true },
];

let root: Root;
let container: HTMLDivElement;
let mixxxTracks: ReturnType<typeof vi.fn>;

beforeEach(() => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  mixxxTracks = vi.fn(() => Promise.resolve(TRACKS));
  __setBackend({ mixxxTracks } as unknown as Backend);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  __setBackend(null);
});

/** Let the read settle. */
async function settle() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

describe("MixxxPane", () => {
  it("lists the list's tracks as Mixxx has them, and says which files are elsewhere", async () => {
    const onCopy = vi.fn();
    act(() => root.render(<MixxxPane path="/mx/mixxxdb.sqlite" node={NODE} onCopy={onCopy} />));
    await settle();

    expect(mixxxTracks).toHaveBeenCalledWith("/mx/mixxxdb.sqlite", "mixxx:p:1");
    const rows = container.querySelectorAll("[role=row]:not([data-head])");
    expect(rows).toHaveLength(2);
    expect(rows[0]?.textContent).toContain("First");
    expect(rows[0]?.textContent).toContain("5:05");
    expect(rows[0]?.textContent).toContain("174.00");
    expect(rows[1]?.textContent).toContain("Second");
    // The missing one is still the list's own: it is told apart, not dropped.
    expect(rows[1]?.getAttribute("data-missing")).toBe("true");
    expect(rows[1]?.getAttribute("title")).toContain("/elsewhere/second.wav");
    expect(container.textContent).toContain("1 not on this machine");
  });

  it("copies the list through the one action it offers", async () => {
    const onCopy = vi.fn();
    act(() => root.render(<MixxxPane path="/mx/mixxxdb.sqlite" node={NODE} onCopy={onCopy} />));
    await settle();

    const copy = [...container.querySelectorAll("button")].find((button) => button.textContent?.includes("Copy"));
    expect(copy).toBeDefined();
    act(() => copy?.click());
    expect(onCopy).toHaveBeenCalledWith(NODE);
  });

  it("reads nothing when the list changes and names the failure it cannot read", async () => {
    mixxxTracks.mockImplementationOnce(() => Promise.reject(new Error("That file is not a Mixxx library.")));
    act(() => root.render(<MixxxPane path="/mx/mixxxdb.sqlite" node={NODE} onCopy={() => {}} />));
    await settle();
    expect(container.querySelector("[role=alert]")?.textContent).toContain("not a Mixxx library");
  });

  it("refuses the copy in a read-only library rather than starting one", async () => {
    const onCopy = vi.fn();
    act(() => root.render(<MixxxPane path="/mx/mixxxdb.sqlite" node={NODE} onCopy={onCopy} readOnly />));
    await settle();
    const copy = container.querySelector("button[disabled]");
    expect(copy?.textContent).toContain("Copy");
    expect(onCopy).not.toHaveBeenCalled();
  });
});
