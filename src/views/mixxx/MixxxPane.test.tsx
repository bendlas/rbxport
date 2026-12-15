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

const NODE: TreeNode = { id: "mixxx:0:p:1", name: "Warm Up", kind: "mixxxPlaylist", depth: 2 };
const HEADING: TreeNode = { id: "mixxx:0", name: "Mixxx", kind: "mixxxLibrary", depth: 0 };

const TRACKS: MixxxTrack[] = [
  { id: 1, title: "First", artist: "A", album: "One", bpm: 174, key: "F#m", lengthMs: 305_000, path: "/Music/first.flac", missing: false },
  { id: 2, title: "Second", artist: "B", album: "One", bpm: null, key: null, lengthMs: 0, path: "/elsewhere/second.wav", missing: true },
];

let root: Root;
let container: HTMLDivElement;
let mixxxTracks: ReturnType<typeof vi.fn>;

beforeEach(() => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  // The list is virtualized: jsdom leaves the scroller's box at zero, and a
  // screen's worth of rows needs a screen.
  Object.defineProperty(HTMLElement.prototype, "offsetHeight", { configurable: true, get: () => 600 });
  Object.defineProperty(HTMLElement.prototype, "clientHeight", { configurable: true, get: () => 600 });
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

    // The list id as the backend names it, not the tree row's: the row carries
    // its library, the command is told which one by the path.
    expect(mixxxTracks).toHaveBeenCalledWith("/mx/mixxxdb.sqlite", "mixxx:0:p:1");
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

  it("reads the list by the id the backend knows, however the row is numbered", async () => {
    act(() => root.render(<MixxxPane path="/mx/mixxxdb.sqlite" node={NODE} list="mixxx:p:1" onCopy={() => {}} />));
    await settle();
    expect(mixxxTracks).toHaveBeenCalledWith("/mx/mixxxdb.sqlite", "mixxx:p:1");
  });

  it("offers the heading a way to change, forget and add libraries", async () => {
    const onChange = vi.fn();
    const onForget = vi.fn();
    const onAdd = vi.fn();
    act(() => root.render(
      <MixxxPane
        path="/mx/mixxxdb.sqlite" node={HEADING} library={{ tracks: 20_662, schemaVersion: 39 }}
        onChange={onChange} onForget={onForget} onAdd={onAdd} onCopy={() => {}}
      />,
    ));
    await settle();
    expect(container.textContent).toContain("20,662 tracks");
    const button = (label: string) => [...container.querySelectorAll("button")].find((one) => one.textContent === label);
    act(() => button("Change…")?.click());
    act(() => button("Forget")?.click());
    act(() => button("Add library…")?.click());
    expect(onChange).toHaveBeenCalled();
    expect(onForget).toHaveBeenCalled();
    expect(onAdd).toHaveBeenCalled();
    // A heading is not a list: nothing is read for it.
    expect(mixxxTracks).not.toHaveBeenCalled();
  });

  it("keeps a library's heading when it cannot be read, so it can be fixed", async () => {
    const onForget = vi.fn();
    act(() => root.render(
      <MixxxPane
        path="/media/stick/mixxxdb.sqlite" node={{ id: "mixxx:1", name: "stick", kind: "mixxxLibrary", depth: 0 }}
        problem="That Mixxx library could not be read." onForget={onForget} onAdd={() => {}} onCopy={() => {}}
      />,
    ));
    await settle();
    expect(container.querySelector("[role=alert]")?.textContent).toContain("could not be read");
    expect(container.textContent).toContain("/media/stick/mixxxdb.sqlite");
    act(() => [...container.querySelectorAll("button")].find((one) => one.textContent === "Forget")?.click());
    expect(onForget).toHaveBeenCalled();
  });

  it("selects a row, says what it is, and puts it on a deck", async () => {
    const onLoad = vi.fn();
    act(() => root.render(<MixxxPane path="/mx/mixxxdb.sqlite" node={NODE} list="mixxx:p:1" onCopy={() => {}} onLoad={onLoad} />));
    await settle();
    const rows = container.querySelectorAll<HTMLElement>("[role=row]:not([data-head])");
    act(() => { rows[0]?.click(); });
    // The selection stands in for the Info panel, which reads library rows.
    expect(rows[0]?.getAttribute("aria-selected")).toBe("true");
    expect(container.textContent).toContain("Load Deck 1");
    const deckOne = [...container.querySelectorAll("button")].find((one) => one.textContent === "Load Deck 1");
    act(() => deckOne?.click());
    expect(onLoad).toHaveBeenCalledWith(TRACKS[0], "a");
    const deckTwo = [...container.querySelectorAll("button")].find((one) => one.textContent === "Load Deck 2");
    act(() => deckTwo?.click());
    expect(onLoad).toHaveBeenCalledWith(TRACKS[0], "b");
  });

  it("loads a row on deck 1 on a double-click, as a browser list does", async () => {
    const onLoad = vi.fn();
    act(() => root.render(<MixxxPane path="/mx/mixxxdb.sqlite" node={NODE} list="mixxx:p:1" onCopy={() => {}} onLoad={onLoad} />));
    await settle();
    const rows = container.querySelectorAll<HTMLElement>("[role=row]:not([data-head])");
    act(() => { rows[0]?.dispatchEvent(new MouseEvent("dblclick", { bubbles: true })); });
    expect(onLoad).toHaveBeenCalledWith(TRACKS[0], "a");
  });

  it("refuses to load a file that is not on this machine", async () => {
    const onLoad = vi.fn();
    act(() => root.render(<MixxxPane path="/mx/mixxxdb.sqlite" node={NODE} list="mixxx:p:1" onCopy={() => {}} onLoad={onLoad} />));
    await settle();
    const rows = container.querySelectorAll<HTMLElement>("[role=row]:not([data-head])");
    act(() => { rows[1]?.click(); });
    act(() => { rows[1]?.dispatchEvent(new MouseEvent("dblclick", { bubbles: true })); });
    expect(onLoad).not.toHaveBeenCalled();
    const buttons = [...container.querySelectorAll("button")].filter((one) => one.textContent?.startsWith("Load"));
    expect(buttons).toHaveLength(2);
    expect(buttons.every((one) => one.hasAttribute("disabled"))).toBe(true);
  });

  it("moves the selection with the arrow keys and loads with Enter", async () => {
    const onLoad = vi.fn();
    act(() => root.render(<MixxxPane path="/mx/mixxxdb.sqlite" node={NODE} list="mixxx:p:1" onCopy={() => {}} onLoad={onLoad} />));
    await settle();
    const rows = container.querySelectorAll<HTMLElement>("[role=row]:not([data-head])");
    act(() => { rows[0]?.click(); });
    act(() => { rows[0]?.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })); });
    expect(rows[1]?.getAttribute("aria-selected")).toBe("true");
    // Back up to the one that is on this machine, then Enter loads it.
    act(() => { rows[1]?.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true })); });
    act(() => { rows[0]?.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
    expect(onLoad).toHaveBeenCalledWith(TRACKS[0], "a");
  });

  it("hands a dragged row to the app, and lets go when the drag ends", async () => {
    const onDragTrack = vi.fn();
    act(() => root.render(
      <MixxxPane path="/mx/mixxxdb.sqlite" node={NODE} list="mixxx:p:1" onCopy={() => {}} onDragTrack={onDragTrack} />,
    ));
    await settle();
    const row = container.querySelector<HTMLElement>("[role=row]:not([data-head])");
    expect(row?.getAttribute("draggable")).toBe("true");
    // jsdom has no DataTransfer; what the row writes on it is not the point.
    const transfer = { effectAllowed: "", setData: vi.fn() };
    const start = new MouseEvent("dragstart", { bubbles: true });
    Object.defineProperty(start, "dataTransfer", { value: transfer });
    act(() => { row?.dispatchEvent(start); });
    expect(onDragTrack).toHaveBeenCalledWith(TRACKS[0]);
    expect(transfer.setData).toHaveBeenCalledWith("text/plain", TRACKS[0]?.path);
    act(() => { row?.dispatchEvent(new MouseEvent("dragend", { bubbles: true })); });
    expect(onDragTrack).toHaveBeenLastCalledWith(null);
  });

  it("orders the list by a column, and back to Mixxx's own order", async () => {
    act(() => root.render(<MixxxPane path="/mx/mixxxdb.sqlite" node={NODE} list="mixxx:p:1" onCopy={() => {}} />));
    await settle();
    const titles = () => [...container.querySelectorAll("[role=row]:not([data-head])")]
      .map((row) => row.querySelectorAll("span")[1]?.textContent);
    expect(titles()).toEqual(["First", "Second"]);
    const head = (label: string) => [...container.querySelectorAll<HTMLElement>("[role=columnheader]")]
      .find((one) => one.textContent === label);
    act(() => { head("Title")?.click(); });
    expect(titles()).toEqual(["First", "Second"]);
    act(() => { head("Title")?.click(); });
    expect(titles()).toEqual(["Second", "First"]);
    expect(head("Title")?.getAttribute("aria-sort")).toBe("descending");
    // # is Mixxx's own order, which is where the list starts.
    act(() => { head("#")?.click(); });
    expect(titles()).toEqual(["First", "Second"]);
  });

  it("sends the list to a stick the DJ picks, and only when one is asked for", async () => {
    const sent = vi.fn();
    act(() => root.render(
      <MixxxPane
        path="/mx/mixxxdb.sqlite" node={NODE} list="mixxx:p:1" onCopy={() => {}}
        devices={[{ path: "/Volumes/DJ STICK", name: "DJ STICK" }]} onSend={sent}
      />,
    ));
    await settle();
    // No stick list until the action is used: the pane is about the library.
    expect(container.querySelector('[aria-label="Send to device"]')).toBeNull();
    const send = [...container.querySelectorAll("button")].find((one) => one.textContent === "Send to device…");
    expect(send).toBeDefined();
    act(() => send?.click());
    const stick = container.querySelector('[aria-label="Send to device"] button');
    expect(stick?.textContent).toBe("DJ STICK");
    act(() => (stick as HTMLButtonElement).click());
    expect(sent).toHaveBeenCalledWith("/Volumes/DJ STICK");
    expect(container.querySelector('[aria-label="Send to device"]')).toBeNull();
  });

  it("says no stick is connected rather than pretending the action is not there", async () => {
    const looked = vi.fn();
    act(() => root.render(
      <MixxxPane path="/mx/mixxxdb.sqlite" node={NODE} list="mixxx:p:1" onCopy={() => {}} onSend={() => {}} devices={[]} onLookForDevices={looked} />,
    ));
    await settle();
    const send = [...container.querySelectorAll("button")].find((one) => one.textContent === "Send to device…");
    expect(send).toBeDefined();
    act(() => send?.click());
    expect(looked).toHaveBeenCalled();
    expect(container.querySelector('[aria-label="Send to device"]')?.textContent).toContain("No USB device is connected");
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
