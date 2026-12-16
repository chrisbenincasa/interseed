import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArchiveRestore,
  CheckCircle2,
  Download,
  Pause,
  RefreshCw,
  RotateCcw,
  Search,
  Trash2,
} from "lucide-react";
import { api } from "../api/client";
import type { ItemState } from "../api/types";
import { STATE_BADGE, formatBytes, formatRelativeTime } from "../lib/format";

const STATE_FILTERS: { label: string; value: string }[] = [
  { label: "All", value: "all" },
  { label: "Discovered", value: "discovered" },
  { label: "Queued", value: "queued" },
  { label: "Downloading", value: "downloading" },
  { label: "Committed", value: "committed" },
  { label: "Ignored", value: "ignored" },
  { label: "Paused", value: "paused" },
  { label: "Failed", value: "failed" },
];

export function ExplorerView() {
  const qc = useQueryClient();
  const [profileId, setProfileId] = useState<string>("");
  const [stateFilter, setStateFilter] = useState<string>("all");
  const [search, setSearch] = useState("");
  const [notice, setNotice] = useState<string | null>(null);

  const { data: profiles = [] } = useQuery({
    queryKey: ["profiles"],
    queryFn: api.getProfiles,
  });

  const { data: items = [], isLoading } = useQuery({
    queryKey: ["items", profileId, stateFilter],
    queryFn: () =>
      api.getItems({
        profile_id: profileId || undefined,
        state: stateFilter !== "all" ? stateFilter : undefined,
      }),
    refetchInterval: 5000,
  });

  const refresh = (msg?: string) => {
    qc.invalidateQueries({ queryKey: ["items"] });
    qc.invalidateQueries({ queryKey: ["status"] });
    if (msg) setNotice(msg);
  };

  const scanMut = useMutation({
    mutationFn: (pid: string) => api.scanProfile(pid),
    onSuccess: (res) =>
      refresh(
        `Scan complete: ${res.discovered_new} new, ${res.auto_queued} auto-queued, ${res.ignored} ignored.`
      ),
    onError: (err: Error) => setNotice(`Scan error: ${err.message}`),
  });

  const queueMut = useMutation({
    mutationFn: (id: string) => api.queueItem(id),
    onSuccess: () => refresh("Item queued."),
  });
  const pauseMut = useMutation({
    mutationFn: api.pauseItem,
    onSuccess: () => refresh("Item paused."),
  });
  const resyncMut = useMutation({
    mutationFn: api.resyncItem,
    onSuccess: () => refresh("Force re-sync started."),
  });
  const retryExtractMut = useMutation({
    mutationFn: api.retryExtractItem,
    onSuccess: () => refresh("Extraction retried & committed."),
    onError: (err: Error) => setNotice(`Retry extract failed: ${err.message}`),
  });
  const commitAsIsMut = useMutation({
    mutationFn: api.commitAsIsItem,
    onSuccess: () => refresh("Committed as-is."),
    onError: (err: Error) => setNotice(`Commit as-is failed: ${err.message}`),
  });
  const deleteLocalMut = useMutation({
    mutationFn: api.deleteItemLocal,
    onSuccess: (res) =>
      refresh(`Removed ${res.removed_paths.length} local path(s).`),
  });

  const filtered = items.filter((it) => {
    if (!search.trim()) return true;
    const q = search.toLowerCase();
    return (
      it.name.toLowerCase().includes(q) ||
      it.remote_root.toLowerCase().includes(q) ||
      (it.metadata.category ?? "").toLowerCase().includes(q) ||
      it.metadata.tags.some((t) => t.toLowerCase().includes(q))
    );
  });

  const profileMap = new Map(profiles.map((p) => [p.id, p.name]));

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-2">
          <select
            value={profileId}
            onChange={(e) => setProfileId(e.target.value)}
            className="rounded-lg border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 outline-none focus:border-sky-500"
          >
            <option value="">All Profiles</option>
            {profiles.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </select>

          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-4 w-4 text-slate-500" />
            <input
              type="text"
              placeholder="Filter name, path, category, tag..."
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              className="w-64 rounded-lg border border-slate-700 bg-slate-900 py-1.5 pl-8 pr-3 text-sm text-slate-100 outline-none focus:border-sky-500"
            />
          </div>
        </div>

        <button
          disabled={scanMut.isPending || profiles.length === 0}
          onClick={() => scanMut.mutate(profileId || profiles[0].id)}
          className="inline-flex items-center gap-2 rounded-lg bg-sky-600 px-3.5 py-1.5 text-sm font-medium text-white hover:bg-sky-500 disabled:opacity-50"
        >
          <RefreshCw
            className={`h-4 w-4 ${scanMut.isPending ? "animate-spin" : ""}`}
          />
          Scan {profileId ? profileMap.get(profileId) : "Profile"}
        </button>
      </div>

      <div className="flex flex-wrap gap-1.5">
        {STATE_FILTERS.map((f) => (
          <button
            key={f.value}
            onClick={() => setStateFilter(f.value)}
            className={`rounded-lg border px-2.5 py-1 text-xs font-medium transition ${
              stateFilter === f.value
                ? "border-sky-500 bg-sky-500/20 text-sky-300"
                : "border-slate-800 bg-slate-900/60 text-slate-400 hover:text-slate-200"
            }`}
          >
            {f.label}
          </button>
        ))}
      </div>

      {notice && (
        <div className="flex items-center justify-between rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 text-xs text-slate-200">
          <span>{notice}</span>
          <button
            onClick={() => setNotice(null)}
            className="text-slate-400 hover:text-slate-200"
          >
            Dismiss
          </button>
        </div>
      )}

      <div className="overflow-x-auto rounded-xl border border-slate-800 bg-slate-900/60">
        <table className="w-full text-left text-sm">
          <thead className="border-b border-slate-800 bg-slate-900/90 text-xs uppercase text-slate-400">
            <tr>
              <th className="px-4 py-3">Item</th>
              <th className="px-4 py-3">Profile</th>
              <th className="px-4 py-3">State</th>
              <th className="px-4 py-3">Size</th>
              <th className="px-4 py-3">Discovered</th>
              <th className="px-4 py-3 text-right">Actions</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-slate-800/70">
            {isLoading ? (
              <tr>
                <td colSpan={6} className="px-4 py-8 text-center text-slate-500">
                  Loading items...
                </td>
              </tr>
            ) : filtered.length === 0 ? (
              <tr>
                <td colSpan={6} className="px-4 py-8 text-center text-slate-500">
                  No items match the current filter.
                </td>
              </tr>
            ) : (
              filtered.map((item) => {
                const st: ItemState = item.state;
                return (
                  <tr key={item.id} className="hover:bg-slate-800/30">
                    <td className="px-4 py-3 max-w-md">
                      <div className="truncate font-medium text-slate-100">
                        {item.name}
                      </div>
                      <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-xs text-slate-400">
                        <span className="truncate font-mono">{item.remote_root}</span>
                        {item.metadata.category && (
                          <span className="rounded bg-slate-800 px-1.5 py-0.5 text-[10px] text-sky-300">
                            {item.metadata.category}
                          </span>
                        )}
                        {item.metadata.tags.map((t) => (
                          <span
                            key={t}
                            className="rounded bg-slate-800 px-1.5 py-0.5 text-[10px] text-slate-300"
                          >
                            #{t}
                          </span>
                        ))}
                      </div>
                      {item.error_message && (
                        <div className="mt-1 text-xs text-rose-400">
                          {item.error_message}
                        </div>
                      )}
                    </td>
                    <td className="px-4 py-3 text-xs text-slate-300">
                      {profileMap.get(item.profile_id) ?? item.profile_id.slice(0, 8)}
                    </td>
                    <td className="px-4 py-3">
                      <span
                        className={`inline-flex rounded-md border px-2 py-0.5 text-[11px] font-medium uppercase ${STATE_BADGE[st]}`}
                      >
                        {st}
                      </span>
                    </td>
                    <td className="px-4 py-3 font-mono text-xs text-slate-300">
                      {formatBytes(item.total_size)}
                    </td>
                    <td className="px-4 py-3 font-mono text-xs text-slate-400">
                      {formatRelativeTime(item.discovered_at)}
                    </td>
                    <td className="px-4 py-3">
                      <div className="flex justify-end gap-1.5">
                        {(st === "discovered" ||
                          st === "ignored" ||
                          st === "paused") && (
                          <button
                            onClick={() => queueMut.mutate(item.id)}
                            className="inline-flex items-center gap-1 rounded border border-sky-700 bg-sky-950/60 px-2 py-1 text-xs text-sky-300 hover:bg-sky-900/60"
                            title="Queue"
                          >
                            <Download className="h-3.5 w-3.5" /> Queue
                          </button>
                        )}
                        {(st === "queued" || st === "downloading") && (
                          <button
                            onClick={() => pauseMut.mutate(item.id)}
                            className="inline-flex items-center gap-1 rounded border border-slate-700 bg-slate-800 px-2 py-1 text-xs text-slate-200 hover:bg-slate-700"
                            title="Pause"
                          >
                            <Pause className="h-3.5 w-3.5" />
                          </button>
                        )}
                        {st === "failed" && (
                          <>
                            <button
                              onClick={() => retryExtractMut.mutate(item.id)}
                              className="inline-flex items-center gap-1 rounded border border-amber-700 bg-amber-950/60 px-2 py-1 text-xs text-amber-200 hover:bg-amber-900/60"
                              title="Retry Extract"
                            >
                              <ArchiveRestore className="h-3.5 w-3.5" />
                            </button>
                            <button
                              onClick={() => commitAsIsMut.mutate(item.id)}
                              className="inline-flex items-center gap-1 rounded border border-emerald-700 bg-emerald-950/60 px-2 py-1 text-xs text-emerald-200 hover:bg-emerald-900/60"
                              title="Commit As-Is"
                            >
                              <CheckCircle2 className="h-3.5 w-3.5" />
                            </button>
                          </>
                        )}
                        {(st === "committed" || st === "failed") && (
                          <button
                            onClick={() => resyncMut.mutate(item.id)}
                            className="inline-flex items-center gap-1 rounded border border-slate-700 bg-slate-800 px-2 py-1 text-xs text-slate-200 hover:bg-slate-700"
                            title="Force Re-sync"
                          >
                            <RotateCcw className="h-3.5 w-3.5" /> Re-sync
                          </button>
                        )}
                        <button
                          onClick={() => deleteLocalMut.mutate(item.id)}
                          className="inline-flex items-center gap-1 rounded border border-rose-900/80 bg-rose-950/40 px-2 py-1 text-xs text-rose-300 hover:bg-rose-900/50"
                          title="Delete Local Files (keeps Committed state)"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </td>
                  </tr>
                );
              })
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}
