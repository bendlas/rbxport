/**
 * What a Mixxx node opens: the list's tracks, read from Mixxx's own database,
 * and one action on them — copy the list into this library.
 *
 * The rows are Mixxx's, not rekordbox's: nothing here is in `master.db`, so
 * nothing here can be edited, sorted into the library's playlists or loaded
 * without the file. That is why this is a pane of its own rather than the
 * track table: the track table's rows are library rows.
 *
 * A file that is not on this machine is not hidden — a library from another
 * computer is exactly the case this is for — it is marked, and its row says
 * where Mixxx thinks it is.
 */
import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useMemo, useRef, useState } from "react";

import { getBackend } from "@/ipc/client";
import type { DeckId, MixxxTrack, TreeNode } from "@/ipc/types";
import { errorMessage } from "@/lib/errorMessage";
import { browseRowScale } from "@/lib/preferences";
import { usePreferencesContext } from "@/store/usePreferences";
import styles from "./MixxxPane.module.css";

/** The track table's own row height at the default Browse scale. */
const ROW_H = 25;

/** The columns the list can be ordered by, as Mixxx has them. */
type SortKey = "order" | "title" | "artist" | "album" | "bpm" | "key" | "length";

const SORTS: readonly { key: SortKey; label: string; number?: boolean }[] = [
  { key: "order", label: "#" },
  { key: "title", label: "Title" },
  { key: "artist", label: "Artist" },
  { key: "album", label: "Album" },
  { key: "bpm", label: "BPM", number: true },
  { key: "key", label: "Key" },
  { key: "length", label: "Time", number: true },
];

/** What a row sorts by: the value, or a value that always sorts last. */
function sortValue(track: MixxxTrack, key: SortKey): string | number {
  switch (key) {
    case "order": return track.id;
    case "title": return track.title.toLowerCase();
    case "artist": return track.artist.toLowerCase();
    case "album": return track.album.toLowerCase();
    case "bpm": return track.bpm ?? Number.POSITIVE_INFINITY;
    case "key": return track.key ?? "\uffff";
    case "length": return track.lengthMs;
  }
}

/**
 * The list in the order asked for. Mixxx's own order is the default and the
 * only one the list arrives in; the rest are this pane's, since Mixxx's
 * database is read once and never written.
 */
function sorted(tracks: readonly MixxxTrack[], key: SortKey, down: boolean): MixxxTrack[] {
  if (key === "order") return down ? [...tracks] : [...tracks].reverse();
  const sign = down ? 1 : -1;
  return [...tracks].sort((left, right) => {
    const a = sortValue(left, key);
    const b = sortValue(right, key);
    if (a === b) return left.id - right.id;
    return (a < b ? -1 : 1) * sign;
  });
}

/** A length as the list shows it: minutes and seconds, dash when unknown. */
function clock(ms: number): string {
  if (ms <= 0) return "—";
  const total = Math.round(ms / 1000);
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
}

export interface MixxxPaneProps {
  /** The `mixxxdb.sqlite` the rows come from. */
  path: string;
  /** The collection's size and schema, for the heading's own panel. */
  library?: { tracks: number; schemaVersion: number } | undefined;
  /** The list whose tracks to show, as the backend names it: `mixxx:p:<id>`,
   *  `mixxx:c:<id>` or the folder over either. `node.id` carries the library
   *  too, so it cannot be used for this. */
  list?: string;
  /** The row itself: its name and which kind of Mixxx row it is. */
  node: TreeNode;
  /** How many libraries the section holds, so the heading knows whether
   *  forgetting this one leaves anything. */
  count?: number;
  /** Why this library could not be read, when it could not be. */
  problem?: string | undefined;
  /** Copy this node's list into the library. */
  onCopy: (node: TreeNode) => void;
  /** Put one of the list's tracks on a deck. The row is Mixxx's, so the deck
   *  is given the file — the same way the Explorer hands over a loose one. */
  onLoad?: ((track: MixxxTrack, deck: DeckId) => void) | undefined;
  /** A row picked up by the hand: the app decides what a drop does with it.
   *  `null` when the drag ends without a drop, here or elsewhere. */
  onDragTrack?: ((track: MixxxTrack | null) => void) | undefined;
  /** Point this library's entry at another file. */
  onChange?: (() => void) | undefined;
  /** Stop showing this library, here and on the next start. */
  onForget?: (() => void) | undefined;
  /** Show another Mixxx library beside this one. */
  onAdd?: (() => void) | undefined;
  /** The sticks a list can be sent to, and where to send it. `devices` empty
   *  with `onSend` given is "no stick is connected", not "no sending here". */
  devices?: readonly { path: string; name: string }[] | undefined;
  onSend?: ((device: string) => void) | undefined;
  /** Asked when the stick list is opened with nothing in it. */
  onLookForDevices?: (() => void) | undefined;
  /** A send is running: the list is being written, so nothing else starts. */
  sending?: boolean;
  /** A copy is running, so the button waits rather than queueing a second. */
  copying?: boolean;
  /** Read-only library: copying is refused before it starts. */
  readOnly?: boolean;
}

export function MixxxPane({
  path, node, library, list, count = 1, problem, onCopy, onLoad, onDragTrack, onChange, onForget, onAdd,
  devices, onSend, onLookForDevices, copying = false, sending = false, readOnly = false,
}: MixxxPaneProps) {
  const [tracks, setTracks] = useState<MixxxTrack[] | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  // Which row is selected. Selecting is what fills the details column and
  // what a double-click or Enter loads; it writes nothing anywhere.
  const [chosen, setChosen] = useState<number | null>(null);
  const [sort, setSort] = useState<{ key: SortKey; down: boolean }>({ key: "order", down: true });
  // Whether the list of sticks is showing: the pane has no menu of its own,
  // so the choice is a row of buttons over the tracks.
  const [chooseStick, setChooseStick] = useState(false);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  // The row height the browser's own lists use, scaled by Browse › FontSize
  // and Line Space, so the pane's rows match a track list's beside it.
  const { preferences } = usePreferencesContext();
  const rowH = Math.round(ROW_H * browseRowScale(preferences.view.browseFontSize, preferences.view.browseLineSpace));
  // The heading is not a list: it says what is behind it and how to pick one.
  const heading = node.kind === "mixxxLibrary";

  useEffect(() => {
    if (heading) return;
    let live = true;
    setTracks(null);
    setFailure(null);
    setChosen(null);
    void (async () => {
      try {
        const backend = await getBackend();
        const rows = await backend.mixxxTracks(path, list ?? node.id);
        if (live) setTracks(rows);
      } catch (e) {
        if (live) setFailure(errorMessage(e));
      }
    })();
    return () => {
      live = false;
    };
  }, [path, node.id, list, heading]);

  // Counted rather than filtered: the pane renders what it fetched, whole.
  const missing = useMemo(() => {
    let count = 0;
    for (const track of tracks ?? []) if (track.missing) count += 1;
    return count;
  }, [tracks]);
  const copyLabel = node.kind === "mixxxFolder" ? "Copy to Playlists" : "Copy Playlist to Playlists";
  const sticks = devices ?? [];
  const rows = useMemo(() => sorted(tracks ?? [], sort.key, sort.down), [tracks, sort]);
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => rowH,
    overscan: 12,
  });
  useEffect(() => { virtualizer.measure(); }, [virtualizer, rowH]);
  const items = virtualizer.getVirtualItems();
  const selected = tracks?.find((track) => track.id === chosen) ?? null;
  const load = (track: MixxxTrack | null, deck: DeckId) => {
    if (track === null || track.missing || onLoad === undefined) return;
    onLoad(track, deck);
  };
  /** Moving with the arrow keys selects, as a browser list does. */
  const move = (from: number, by: number) => {
    const at = Math.min(rows.length - 1, Math.max(0, from + by));
    const next = rows[at];
    if (next !== undefined) setChosen(next.id);
  };

  if (heading) {
    return (
      <section className={styles.pane} aria-label="Mixxx" data-browser-pane="mixxx">
        <header className={styles.head}>
          <h2 className={styles.name}>{node.name}</h2>
          <span className={styles.count}>
            {problem !== undefined
              ? "cannot be read"
              : library === undefined
                ? "Mixxx's own library"
                : `${library.tracks.toLocaleString()} tracks · schema ${library.schemaVersion}`}
          </span>
          {onChange === undefined ? null : (
            <button type="button" className={styles.action} onClick={onChange}>Change…</button>
          )}
          {onForget === undefined ? null : (
            <button type="button" className={styles.action} onClick={onForget}>Forget</button>
          )}
          {onAdd === undefined ? null : (
            <button type="button" className={styles.action} onClick={onAdd}>Add library…</button>
          )}
        </header>
        <div className={styles.intro}>
          {problem === undefined ? (
            <>
              <p>Mixxx&apos;s playlists and crates are in the tree, in Mixxx&apos;s own order.</p>
              <p>
                A list opens on its tracks, and <strong>Copy</strong> brings it into your playlists. A copy is one of
                yours from then on: it keeps no link back to Mixxx.
              </p>
              <p className={styles.where}>{path}</p>
              <p className={styles.where}>
                This library stays in the tree after a restart. <strong>Change…</strong> points it at another file,
                <strong>Forget</strong> takes it out, and <strong>Add library…</strong> shows a second one beside it —
                another install, or a stick.
              </p>
            </>
          ) : (
            <>
              <p className={styles.failure} role="alert">{problem}</p>
              <p className={styles.where}>
                {path === "" ? "Mixxx's own place could not be found." : path}
              </p>
              <p>
                <strong>Change…</strong> points it somewhere else and <strong>Forget</strong> removes it from the
                tree; neither touches the file.
              </p>
              {count > 1 ? null : <p>With no Mixxx library in the tree, File › Import Mixxx Library… brings one back.</p>}
            </>
          )}
        </div>
      </section>
    );
  }

  return (
    <section className={styles.pane} aria-label={`Mixxx ${node.name}`} data-browser-pane="mixxx">
      <header className={styles.head}>
        <h2 className={styles.name}>{node.name}</h2>
        <span className={styles.count}>
          {tracks === null ? "reading…" : `${tracks.length.toLocaleString()} track${tracks.length === 1 ? "" : "s"}`}
          {missing > 0 ? ` · ${missing.toLocaleString()} not on this machine` : ""}
        </span>
        <button
          type="button"
          className={styles.copy}
          disabled={copying || readOnly || tracks === null || tracks.length === 0}
          title={readOnly ? "Quit rekordbox to copy a Mixxx list." : "Copy this list into your playlists"}
          onClick={() => onCopy(node)}
        >
          {copying ? "Copying…" : copyLabel}
        </button>
        {onSend === undefined ? null : (
          <button
            type="button"
            className={styles.action}
            disabled={sending || readOnly || tracks === null || tracks.length === 0}
            title={readOnly ? "Quit rekordbox to write to a device." : "Send this list to a USB, keeping Mixxx's grid and cues"}
            onClick={() => {
              // Opening the choosing asks again: a stick is usually plugged in
              // while the window is already up.
              if (!chooseStick) onLookForDevices?.();
              setChooseStick((showing) => !showing);
            }}
          >
            {sending ? "Sending…" : "Send to device…"}
          </button>
        )}
      </header>
      {chooseStick && onSend !== undefined ? (
        <div className={styles.sticks} role="group" aria-label="Send to device">
          {sticks.length === 0 ? <span className={styles.where}>No USB device is connected.</span> : null}
          {sticks.map((stick) => (
            <button
              key={stick.path}
              type="button"
              className={styles.action}
              disabled={sending || readOnly}
              onClick={() => { setChooseStick(false); onSend(stick.path); }}
            >
              {stick.name}
            </button>
          ))}
        </div>
      ) : null}
      {failure !== null ? (
        <p className={styles.failure} role="alert">{failure}</p>
      ) : (
        <div className={styles.body}>
        <div className={styles.table} role="table" aria-label={`${node.name} tracks`}>
          <div className={styles.row} data-head role="row">
            {SORTS.map(({ key, label, number }) => (
              <span
                key={key}
                role="columnheader"
                aria-sort={sort.key === key ? (sort.down ? "ascending" : "descending") : "none"}
                data-sorted={sort.key === key || undefined}
                className={number ? `${styles.head} ${styles.number}` : styles.head}
                onClick={() => {
                  setSort((current) => ({ key, down: current.key === key ? !current.down : true }));
                }}
              >
                {label}
              </span>
            ))}
          </div>
          <div className={styles.rows} ref={scrollRef} role="rowgroup">
            <div className={styles.runner} style={{ height: `${virtualizer.getTotalSize()}px` }}>
              {items.map((item) => {
                const track = rows[item.index];
                if (track === undefined) return null;
                return (
                  <div
                    key={track.id}
                    className={styles.row}
                    role="row"
                    tabIndex={0}
                    aria-selected={track.id === chosen}
                    data-missing={track.missing || undefined}
                    data-chosen={track.id === chosen || undefined}
                    style={{ height: `${rowH}px`, transform: `translateY(${item.start}px)` }}
                    // Mixxx's own path is the only place this track is: it is
                    // the one thing the row can say about a file that is not here.
                    title={track.missing ? `Not on this machine: ${track.path}` : track.path}
                    draggable={onDragTrack !== undefined}
                    onClick={() => setChosen(track.id)}
                    onDragStart={(event) => {
                      if (onDragTrack === undefined) return;
                      // A drag of a row begins as a click does: the one under
                      // the hand is the one that goes.
                      setChosen(track.id);
                      onDragTrack(track);
                      event.dataTransfer.effectAllowed = "copyMove";
                      // Firefox will not start a drag without payload.
                      event.dataTransfer.setData("text/plain", track.path);
                    }}
                    onDragEnd={() => onDragTrack?.(null)}
                    onDoubleClick={() => load(track, "a")}
                    onKeyDown={(event) => {
                      if (event.key === "Enter") {
                        event.preventDefault();
                        load(track, "a");
                      } else if (event.key === "ArrowDown") {
                        event.preventDefault();
                        move(item.index, 1);
                      } else if (event.key === "ArrowUp") {
                        event.preventDefault();
                        move(item.index, -1);
                      }
                    }}
                  >
                    <span role="cell" className={styles.number}>{item.index + 1}</span>
                    <span role="cell" className={styles.title}>{track.title || "—"}</span>
                    <span role="cell">{track.artist}</span>
                    <span role="cell">{track.album}</span>
                    <span role="cell" className={styles.number}>{track.bpm === null ? "" : track.bpm.toFixed(2)}</span>
                    <span role="cell">{track.key ?? ""}</span>
                    <span role="cell" className={styles.number}>{clock(track.lengthMs)}</span>
                  </div>
                );
              })}
            </div>
          </div>
          {tracks !== null && tracks.length === 0 ? (
            <p className={styles.empty}>This list has no tracks.</p>
          ) : null}
        </div>
        {selected === null ? null : (
          <aside className={styles.details} aria-label={`${selected.title || "Mixxx track"} details`}>
            <h3 className={styles.detailsTitle}>{selected.title || "—"}</h3>
            <p className={styles.detailsLine}>{selected.artist || "—"}</p>
            <p className={styles.detailsLine}>{selected.album || "—"}</p>
            <dl className={styles.facts}>
              <dt>BPM</dt><dd>{selected.bpm === null ? "—" : selected.bpm.toFixed(2)}</dd>
              <dt>Key</dt><dd>{selected.key ?? "—"}</dd>
              <dt>Time</dt><dd>{clock(selected.lengthMs)}</dd>
              <dt>File</dt><dd title={selected.path}>{selected.path}</dd>
            </dl>
            {selected.missing ? (
              <p className={styles.failure} role="alert">This file is not on this machine.</p>
            ) : null}
            <div className={styles.detailsActions}>
              <button
                type="button"
                className={styles.copy}
                disabled={selected.missing || onLoad === undefined}
                title={selected.missing ? "The file is not on this machine." : "Load this track on deck 1"}
                onClick={() => load(selected, "a")}
              >
                Load Deck 1
              </button>
              <button
                type="button"
                className={styles.copy}
                disabled={selected.missing || onLoad === undefined}
                title={selected.missing ? "The file is not on this machine." : "Load this track on deck 2"}
                onClick={() => load(selected, "b")}
              >
                Load Deck 2
              </button>
            </div>
          </aside>
        )}
        </div>
      )}
    </section>
  );
}
