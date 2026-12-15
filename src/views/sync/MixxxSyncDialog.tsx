import { useEffect, useRef } from "react";

import { useTranslation } from "@/i18n";
import type { MixxxSyncChange, MixxxSyncPatch, MixxxSyncPreview, MixxxSyncValue } from "@/ipc/types";
import dialogStyles from "@/components/ConfirmDialog.module.css";
import styles from "./MixxxSyncDialog.module.css";

function fieldName(value: MixxxSyncValue): string {
  switch (value.kind) {
    case "playCount": return "Play count";
    case "lastPlayed": return "Last played";
    case "rating": return "Rating";
    case "cues": return "Cues";
    case "grid": return "Grid";
    case "gain": return "Gain";
  }
}

function formatValue(value: MixxxSyncValue): string {
  switch (value.kind) {
    case "playCount":
    case "rating": return String(value.value);
    case "lastPlayed": return value.value ?? "Never";
    case "cues":
    case "grid": return value.value;
    case "gain": return value.value === null ? "None" : `${(20 * Math.log10(value.value)).toFixed(1)} dB`;
  }
}

function changeLine(change: MixxxSyncChange): string {
  return `${change.label} — ${fieldName(change.to)}: ${formatValue(change.from)} → ${formatValue(change.to)}`;
}

/**
 * File › Sync with Mixxx…: the changes a writeback would make to a Mixxx
 * library, the conflicts it will leave alone, and the button that applies
 * the merge once Mixxx is closed.
 */
export function MixxxSyncDialog({ preview, patches, busy, onApply, onRevert, onClose }: {
  preview: MixxxSyncPreview;
  patches: readonly MixxxSyncPatch[];
  busy: boolean;
  onApply: () => void;
  onRevert: (patchId: string) => void;
  onClose: () => void;
}) {
  const t = useTranslation();
  const close = useRef<HTMLButtonElement>(null);
  const lastPatch = [...patches].reverse().find((patch) => !patch.reverted && patch.changes.length > 0);

  useEffect(() => close.current?.focus(), []);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || busy) return;
      event.preventDefault();
      onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [busy, onClose]);

  const title = t("Sync with Mixxx");
  const canApply = !busy && !preview.mixxxRunning && (preview.changes.length > 0 || preview.newBaselines > 0);
  return (
    <div className={dialogStyles.backdrop} role="presentation">
      <div className={dialogStyles.window} role="dialog" aria-modal="true" aria-label={title}
        aria-describedby="mixxx-sync-summary" data-testid="mixxx-sync-dialog">
        <div className={dialogStyles.title}>{title}</div>
        {preview.mixxxRunning ? (
          <p className={`${styles.note} ${dialogStyles.short}`}>
            {t("Mixxx is running. Quit Mixxx, then apply the sync again.")}
          </p>
        ) : null}
        <p id="mixxx-sync-summary" className={styles.summary}>
          {t("{changes} changes to write, {conflicts} conflicts", {
            changes: preview.changes.length,
            conflicts: preview.conflicts.length,
          })}
          {preview.newBaselines > 0
            ? ` · ${t("{count} new tracks to record as the baseline", { count: preview.newBaselines })}`
            : ""}
          {preview.mixxxChanges > 0
            ? ` · ${t("{count} Mixxx-only changes left alone", { count: preview.mixxxChanges })}`
            : ""}
        </p>

        {preview.changes.length > 0 ? (
          <>
            <div className={styles.heading}>{t("To write to Mixxx")}</div>
            <ul className={styles.list} data-testid="mixxx-sync-changes">
              {preview.changes.map((change, index) => (
                <li key={`change:${String(index)}:${change.contentId}`}>{changeLine(change)}</li>
              ))}
            </ul>
          </>
        ) : (
          <p className={styles.note}>{t("Nothing to write back.")}</p>
        )}

        {preview.conflicts.length > 0 ? (
          <>
            <div className={styles.heading}>{t("Conflicts (left alone)")}</div>
            <ul className={styles.list} data-testid="mixxx-sync-conflicts">
              {preview.conflicts.map((conflict, index) => (
                <li key={`conflict:${String(index)}:${conflict.contentId}`}>
                  {`${conflict.label} — ${fieldName(conflict.mine)}: ${t("rbxport")} ${formatValue(conflict.mine)}, ${t("Mixxx")} ${formatValue(conflict.target)}`}
                </li>
              ))}
            </ul>
          </>
        ) : null}

        {preview.skipped.length > 0 ? (
          <>
            <div className={styles.heading}>{t("Left out")}</div>
            <ul className={styles.list} data-testid="mixxx-sync-skipped">
              {preview.skipped.map((line, index) => (
                <li key={`skip:${String(index)}:${line}`}>{line}</li>
              ))}
            </ul>
          </>
        ) : null}

        <div className={dialogStyles.buttons}>
          {lastPatch ? (
            <button type="button" className={dialogStyles.button} disabled={busy || preview.mixxxRunning}
              onClick={() => onRevert(lastPatch.id)}>
              {t("Revert last sync")}
            </button>
          ) : null}
          <button ref={close} type="button" className={dialogStyles.button} disabled={busy} onClick={onClose}>
            {t("Close")}
          </button>
          <button type="button" className={`${dialogStyles.button} ${dialogStyles.primary}`} disabled={!canApply}
            onClick={onApply}>
            {busy ? t("Writing…") : t("Apply")}
          </button>
        </div>
      </div>
    </div>
  );
}
