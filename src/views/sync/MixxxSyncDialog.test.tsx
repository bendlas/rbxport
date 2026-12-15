/** @vitest-environment jsdom */
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import type { MixxxSyncPatch, MixxxSyncPreview } from "@/ipc/types";
import { MixxxSyncDialog } from "./MixxxSyncDialog";

declare global {
  var IS_REACT_ACT_ENVIRONMENT: boolean;
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const preview: MixxxSyncPreview = {
  library: "/music/mixxxdb.sqlite",
  schemaVersion: 39,
  mixxxRunning: false,
  changes: [
    {
      mixxxId: 1,
      contentId: "c1",
      label: "Artist — One",
      from: { kind: "playCount", value: 2 },
      to: { kind: "playCount", value: 3 },
    },
    {
      mixxxId: 1,
      contentId: "c1",
      label: "Artist — One",
      from: { kind: "rating", value: 2 },
      to: { kind: "rating", value: 5 },
    },
    {
      mixxxId: 1,
      contentId: "c1",
      label: "Artist — One",
      from: { kind: "gain", value: null },
      to: { kind: "gain", value: 1.0 },
    },
  ],
  conflicts: [{
    mixxxId: 2,
    contentId: "c2",
    label: "Artist — Two",
    base: { kind: "playCount", value: 1 },
    mine: { kind: "playCount", value: 4 },
    target: { kind: "playCount", value: 5 },
  }],
  skipped: ["Artist — Three: the track changed since the last sync"],
  newBaselines: 0,
  mixxxChanges: 0,
};

const patch: MixxxSyncPatch = {
  id: "1",
  createdAt: "2026-12-15 12:00:00.000 +00:00",
  library: "/music/mixxxdb.sqlite",
  reverted: false,
  changes: preview.changes,
};

function button(label: string): HTMLButtonElement | undefined {
  return [...host.querySelectorAll("button")].find((button) => button.textContent === label);
}

it("shows the changes, the conflicts left alone and why rows were skipped", () => {
  act(() => root.render(
    <MixxxSyncDialog preview={preview} patches={[]} busy={false} onApply={vi.fn()} onRevert={vi.fn()} onClose={vi.fn()} />,
  ));
  expect(host.textContent).toContain("3 changes to write, 1 conflicts");
  expect([...host.querySelectorAll("[data-testid='mixxx-sync-changes'] li")].map((li) => li.textContent))
    .toEqual([
      "Artist — One — Play count: 2 → 3",
      "Artist — One — Rating: 2 → 5",
      "Artist — One — Gain: None → 0.0 dB",
    ]);
  expect([...host.querySelectorAll("[data-testid='mixxx-sync-conflicts'] li")].map((li) => li.textContent))
    .toEqual(["Artist — Two — Play count: rbxport 4, Mixxx 5"]);
  expect([...host.querySelectorAll("[data-testid='mixxx-sync-skipped'] li")].map((li) => li.textContent))
    .toEqual(["Artist — Three: the track changed since the last sync"]);
});

it("applies and reverts from its buttons", () => {
  const onApply = vi.fn();
  const onRevert = vi.fn();
  act(() => root.render(
    <MixxxSyncDialog preview={preview} patches={[patch]} busy={false} onApply={onApply} onRevert={onRevert} onClose={vi.fn()} />,
  ));
  act(() => button("Apply")?.click());
  expect(onApply).toHaveBeenCalledTimes(1);
  act(() => button("Revert last sync")?.click());
  expect(onRevert).toHaveBeenCalledWith("1");
});

it("refuses to apply while Mixxx is running", () => {
  const onApply = vi.fn();
  act(() => root.render(
    <MixxxSyncDialog preview={{ ...preview, mixxxRunning: true }} patches={[]} busy={false}
      onApply={onApply} onRevert={vi.fn()} onClose={vi.fn()} />,
  ));
  expect(host.textContent).toContain("Mixxx is running");
  const apply = button("Apply");
  expect(apply?.disabled).toBe(true);
  act(() => apply?.click());
  expect(onApply).not.toHaveBeenCalled();
});
