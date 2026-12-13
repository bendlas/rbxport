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
import { useEffect, useMemo, useState } from "react";

import { getBackend } from "@/ipc/client";
import type { MixxxTrack, TreeNode } from "@/ipc/types";
import { errorMessage } from "@/lib/errorMessage";
import styles from "./MixxxPane.module.css";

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
  /** The list whose tracks to show: `mixxx:p:<id>`, `mixxx:c:<id>` or a folder. */
  node: TreeNode;
  /** Copy this node's list into the library. */
  onCopy: (node: TreeNode) => void;
  /** A copy is running, so the button waits rather than queueing a second. */
  copying?: boolean;
  /** Read-only library: copying is refused before it starts. */
  readOnly?: boolean;
}

export function MixxxPane({ path, node, library, onCopy, copying = false, readOnly = false }: MixxxPaneProps) {
  const [tracks, setTracks] = useState<MixxxTrack[] | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  // The heading is not a list: it says what is behind it and how to pick one.
  const heading = node.kind === "mixxxLibrary";

  useEffect(() => {
    if (heading) return;
    let live = true;
    setTracks(null);
    setFailure(null);
    void (async () => {
      try {
        const backend = await getBackend();
        const rows = await backend.mixxxTracks(path, node.id);
        if (live) setTracks(rows);
      } catch (e) {
        if (live) setFailure(errorMessage(e));
      }
    })();
    return () => {
      live = false;
    };
  }, [path, node.id, heading]);

  // Counted rather than filtered: the pane renders what it fetched, whole.
  const missing = useMemo(() => {
    let count = 0;
    for (const track of tracks ?? []) if (track.missing) count += 1;
    return count;
  }, [tracks]);
  const copyLabel = node.kind === "mixxxFolder" ? "Copy to Playlists" : "Copy Playlist to Playlists";

  if (heading) {
    return (
      <section className={styles.pane} aria-label="Mixxx" data-browser-pane="mixxx">
        <header className={styles.head}>
          <h2 className={styles.name}>{node.name}</h2>
          <span className={styles.count}>
            {library === undefined
              ? "Mixxx's own library"
              : `${library.tracks.toLocaleString()} tracks · schema ${library.schemaVersion}`}
          </span>
        </header>
        <div className={styles.intro}>
          <p>Mixxx&apos;s playlists and crates are in the tree, in Mixxx&apos;s own order.</p>
          <p>
            A list opens on its tracks, and <strong>Copy</strong> brings it into your playlists. A copy is one of
            yours from then on: it keeps no link back to Mixxx.
          </p>
          <p className={styles.where}>{path}</p>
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
      </header>
      {failure !== null ? (
        <p className={styles.failure} role="alert">{failure}</p>
      ) : (
        <div className={styles.table} role="table" aria-label={`${node.name} tracks`}>
          <div className={styles.row} data-head role="row">
            <span role="columnheader">#</span>
            <span role="columnheader">Title</span>
            <span role="columnheader">Artist</span>
            <span role="columnheader">Album</span>
            <span role="columnheader" className={styles.number}>BPM</span>
            <span role="columnheader">Key</span>
            <span role="columnheader" className={styles.number}>Time</span>
          </div>
          {(tracks ?? []).map((track, index) => (
            <div
              key={track.id}
              className={styles.row}
              role="row"
              data-missing={track.missing || undefined}
              // Mixxx's own path is the only place this track is: it is the
              // one thing the row can say about a file that is not here.
              title={track.missing ? `Not on this machine: ${track.path}` : track.path}
            >
              <span role="cell" className={styles.number}>{index + 1}</span>
              <span role="cell" className={styles.title}>{track.title || "—"}</span>
              <span role="cell">{track.artist}</span>
              <span role="cell">{track.album}</span>
              <span role="cell" className={styles.number}>{track.bpm === null ? "" : track.bpm.toFixed(2)}</span>
              <span role="cell">{track.key ?? ""}</span>
              <span role="cell" className={styles.number}>{clock(track.lengthMs)}</span>
            </div>
          ))}
          {tracks !== null && tracks.length === 0 ? (
            <p className={styles.empty}>This list has no tracks.</p>
          ) : null}
        </div>
      )}
    </section>
  );
}
