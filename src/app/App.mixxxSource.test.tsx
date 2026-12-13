/**
 * @vitest-environment jsdom
 *
 * The Mixxx source on the rail: turned on in Preferences it lists Mixxx's own
 * playlists beside the library's, a list opens on its tracks, and the one
 * action copies that list into the playlists among the DJ's own — a copy that
 * keeps no link back.
 */
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Backend } from "@/ipc/types";
import { PREFERENCES_KEY } from "@/lib/preferences";
import { DEFAULT_SESSION } from "@/lib/session";

const { held } = vi.hoisted(() => ({ held: { backend: null as Backend | null } }));

vi.mock("@/ipc/client", async importOriginal => ({
  ...await importOriginal<typeof import("@/ipc/client")>(),
  getBackend: () => Promise.resolve(held.backend),
  subscribeNativeFileDrops: () => () => {},
}));

const { createMockBackend } = await import("@/ipc/backend-mock");
// Never null, even between tests: a component that asked for the backend
// before unmount gets an answer rather than a rejection.
held.backend = createMockBackend({ trackCount: 1 });
const { App } = await import("./App");

let host: HTMLDivElement;
let root: Root;
let mixxxTracks: ReturnType<typeof vi.fn>;
let importMixxx: ReturnType<typeof vi.fn>;
let defaultLibrary: ReturnType<typeof vi.fn>;
let libraryAt: ReturnType<typeof vi.fn>;
/** The listeners App waits on before the library is its own. */
let ready: Set<() => void>;

function flush(update: () => void) {
  return act(() => {
    update();
    return Promise.resolve();
  });
}

const MIXXX_PATH = "/mx/mixxxdb.sqlite";

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("ResizeObserver", class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  // jsdom has no layout: a rail click scrolls its section's heading into view.
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  mixxxTracks = vi.fn(() => Promise.resolve([
    { id: 1, title: "First", artist: "A", album: "One", bpm: 174, key: "F#m", lengthMs: 300_000, path: "/Music/first.flac", missing: false },
  ]));
  importMixxx = vi.fn(() => Promise.resolve({ imported: 1, existing: 0, skipped: [], playlists: 1, cues: 0, tracks: [] }));
  ready = new Set();
  defaultLibrary = vi.fn(() => Promise.resolve(MIXXX_PATH));
  libraryAt = vi.fn(() => Promise.resolve({
    path: MIXXX_PATH,
    schemaVersion: 39,
    tracks: 2,
    tree: [
      { id: "mixxx:folder:playlists", name: "Mixxx", kind: "folder" as const, depth: 1 },
      { id: "mixxx:p:1", name: "Set", kind: "playlist" as const, depth: 2 },
    ],
  }));
  held.backend = {
    ...createMockBackend({ trackCount: 1, writable: true }),
    mixxxDefaultLibrary: defaultLibrary,
    mixxxLibraryAt: libraryAt,
    mixxxTracks,
    importMixxx,
    onLibraryReady: (listener: () => void) => {
      ready.add(listener);
      return () => ready.delete(listener);
    },
    onLibraryProblem: () => () => {},
  };
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});

afterEach(async () => {
  await flush(() => { root.unmount(); });
  host.remove();
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

/** The rail's button of `label`, or undefined while the section is off. */
function railButton(label: string): HTMLElement | undefined {
  return [...document.querySelectorAll<HTMLElement>("[role=tab]")].find((tab) => tab.getAttribute("aria-label") === label);
}

async function mountWithMixxx(on: boolean) {
  localStorage.setItem(PREFERENCES_KEY, JSON.stringify({
    advanced: { protectLibrary: false, mixxxIntegration: on },
  }));
  const backend = held.backend as Backend;
  const nodes = await backend.playlistTree();
  localStorage.setItem("rbl.session", JSON.stringify({ ...DEFAULT_SESSION, selectedNodeId: nodes[0]?.id ?? null, tree: nodes }));
  await flush(() => { root.render(<App />); });
  await act(async () => {
    ready.forEach((listener) => listener());
    await new Promise((resolve) => setTimeout(resolve, 30));
  });
  if (on) {
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 60)); });
  }
}

describe("the Mixxx source", () => {
  it("is not on the rail while the preference is off", async () => {
    await mountWithMixxx(false);
    expect(railButton("Mixxx")).toBeUndefined();
  });

  it("opens Mixxx's own lists and copies one into the playlists, severing the link", async () => {
    await mountWithMixxx(true);
    const button = railButton("Mixxx");
    expect(button).toBeDefined();
    await flush(() => button?.click());
    await act(() => vi.waitFor(() => expect(document.body.textContent).toContain("Set")));

    // Mixxx's own lists are what this section shows, under Mixxx's heading.
    expect(document.body.textContent).toContain("Mixxx");
    const row = [...document.querySelectorAll<HTMLElement>("[role=treeitem]")]
      .find((item) => item.textContent?.trim() === "Set");
    expect(row).toBeDefined();
    await flush(() => row?.dispatchEvent(new MouseEvent("mousedown", { bubbles: true })));
    await act(() => vi.waitFor(() => expect(mixxxTracks).toHaveBeenCalledWith(MIXXX_PATH, "mixxx:p:1")));
    expect(document.body.textContent).toContain("First");

    const copy = [...document.querySelectorAll("button")].find((button) => button.textContent?.startsWith("Copy"));
    expect(copy).toBeDefined();
    await flush(() => copy?.click());
    await act(() => vi.waitFor(() => expect(importMixxx).toHaveBeenCalled()));
    // `atRoot`: a copy is a playlist of the DJ's, not one filed under Mixxx.
    expect(importMixxx).toHaveBeenCalledWith(MIXXX_PATH, ["mixxx:p:1"], expect.any(Function), true);
  });
});
