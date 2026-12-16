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
  discovered: "bg-slate-800 text-slate-300 border-slate-700",
  ignored: "bg-zinc-900 text-zinc-500 border-zinc-800",
  queued: "bg-indigo-950/70 text-indigo-300 border-indigo-800/70",
  downloading: "bg-sky-950/70 text-sky-300 border-sky-700/80",
  verifying: "bg-cyan-950/70 text-cyan-300 border-cyan-700/80",
  extracting: "bg-amber-950/70 text-amber-300 border-amber-700/80",
  committing: "bg-violet-950/70 text-violet-300 border-violet-700/80",
  committed: "bg-emerald-950/70 text-emerald-300 border-emerald-800/80",
  paused: "bg-yellow-950/60 text-yellow-300 border-yellow-800/70",
  failed: "bg-rose-950/70 text-rose-300 border-rose-800/80",
};
