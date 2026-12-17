import type { ItemState } from "../api/types";

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined) return "—";
  if (bytes === 0) return "0 B";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  const idx = Math.min(
    Math.floor(Math.log(bytes) / Math.log(1024)),
    units.length - 1
  );
  const val = bytes / Math.pow(1024, idx);
  return `${val >= 100 ? val.toFixed(0) : val >= 10 ? val.toFixed(1) : val.toFixed(2)} ${units[idx]}`;
}

export function formatRate(bytesPerSec: number): string {
  if (bytesPerSec <= 0) return "0 B/s";
  return `${formatBytes(bytesPerSec)}/s`;
}

export function formatMinutes(mins: number): string {
  const h = Math.floor(mins / 60)
    .toString()
    .padStart(2, "0");
  const m = (mins % 60).toString().padStart(2, "0");
  return `${h}:${m}`;
}

export function parseTimeToMinutes(hhmm: string): number {
  const [h, m] = hhmm.split(":").map((n) => parseInt(n, 10) || 0);
  return Math.min(1440, Math.max(0, h * 60 + m));
}

export function formatRelativeTime(iso: string): string {
  const diffSec = Math.max(0, Math.floor((Date.now() - Date.parse(iso)) / 1000));
  if (diffSec < 60) return `${diffSec}s ago`;
  if (diffSec < 3600) return `${Math.floor(diffSec / 60)}m ago`;
  if (diffSec < 86400) return `${Math.floor(diffSec / 3600)}h ago`;
  return `${Math.floor(diffSec / 86400)}d ago`;
}

export const STATE_BADGE: Record<ItemState, string> = {
  discovered: "bg-elevated text-ink-muted border-border-strong",
  ignored: "bg-canvas text-ink-dim border-border-subtle",
  queued: "bg-accent/12 text-accent-bright border-accent/35",
  downloading: "bg-active/12 text-active-ink border-active/40",
  verifying: "bg-ok/10 text-ok-ink border-ok/35",
  extracting: "bg-warn/15 text-warn-ink border-warn/45",
  committing: "bg-ok/10 text-ok-ink border-ok/35",
  committed: "bg-ok/12 text-ok-ink border-ok/40",
  paused: "bg-elevated text-warn-ink border-warn/35",
  failed: "bg-err/12 text-err-ink border-err/40",
};
