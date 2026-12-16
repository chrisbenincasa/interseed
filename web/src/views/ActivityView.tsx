import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArchiveRestore,
  ArrowUp,
  CheckCircle2,
  Pause,
  Play,
  RotateCcw,
} from "lucide-react";
import { api } from "../api/client";
import type { StatusResponse, TelemetrySnapshot } from "../api/types";
import { ChunkMapBar } from "../components/ChunkMapBar";
import { ThroughputChart } from "../components/ThroughputChart";
import type { TelemetryPoint } from "../hooks/useLiveTelemetry";
import { STATE_BADGE, formatBytes, formatRelativeTime } from "../lib/format";

interface ActivityViewProps {
  status: StatusResponse | undefined;
  telemetry: TelemetrySnapshot | null;
  history: TelemetryPoint[];
}

export function ActivityView({ status, telemetry, history }: ActivityViewProps) {
  const qc = useQueryClient();

  const { data: items = [] } = useQuery({
    queryKey: ["items", "activity"],
    queryFn: () => api.getItems(),
    refetchInterval: 5000,
  });

  const { data: events = [] } = useQuery({
    queryKey: ["events-history"],
    queryFn: () => api.getEventsHistory(30),
    refetchInterval: 5000,
  });

  const invalidate = () => {
    qc.invalidateQueries({ queryKey: ["items"] });
    qc.invalidateQueries({ queryKey: ["status"] });
    qc.invalidateQueries({ queryKey: ["events-history"] });
  };

  const pauseMut = useMutation({ mutationFn: api.pauseItem, onSuccess: invalidate });
  const queueMut = useMutation({
    mutationFn: ({ id, priority }: { id: string; priority?: number }) =>
      api.queueItem(id, priority),
    onSuccess: invalidate,
  });
  const retryExtractMut = useMutation({
    mutationFn: api.retryExtractItem,
    onSuccess: invalidate,
  });
  const commitAsIsMut = useMutation({
    mutationFn: api.commitAsIsItem,
    onSuccess: invalidate,
  });
  const resyncMut = useMutation({ mutationFn: api.resyncItem, onSuccess: invalidate });

  const activeQueue = items.filter((i) =>
    [
      "downloading",
      "verifying",
      "extracting",
      "committing",
      "queued",
      "paused",
      "failed",
    ].includes(i.state)
  );

  const currentRate =
    telemetry?.throughput_bytes_per_sec ?? status?.throughput_bytes_per_sec ?? 0;
  const effectiveLimit =
    telemetry?.effective_bandwidth_limit_bytes_per_sec ??
    status?.effective_bandwidth_limit_bytes_per_sec ??
    0;

  return (
    <div className="space-y-6">
      <ThroughputChart
        points={history}
        currentRate={currentRate}
        limitBytesPerSec={effectiveLimit}
      />

      {status && status.fuse_warnings.length > 0 && (
        <div className="rounded-xl border border-amber-800/80 bg-amber-950/40 p-4 text-sm text-amber-200">
          <div className="flex items-center gap-2 font-medium">
            <AlertTriangle className="h-4 w-4 text-amber-400" />
            FUSE Staging Warning
          </div>
          <ul className="mt-1 list-disc space-y-0.5 pl-6 text-xs text-amber-300/90">
            {status.fuse_warnings.map((w, i) => (
              <li key={i}>{w}</li>
            ))}
          </ul>
        </div>
      )}

      <section className="space-y-3">
        <div className="flex items-center justify-between">
          <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-300">
            Active Transfers & Queue ({activeQueue.length})
          </h2>
          <div className="flex items-center gap-3 text-xs font-mono text-slate-400">
            <span className="flex items-center gap-1.5">
              <span className="h-2.5 w-2.5 rounded-sm bg-emerald-500" /> Written
            </span>
            <span className="flex items-center gap-1.5">
              <span className="h-2.5 w-2.5 rounded-sm bg-sky-400" /> In-Flight
            </span>
            <span className="flex items-center gap-1.5">
              <span className="h-2.5 w-2.5 rounded-sm bg-slate-800 ring-1 ring-slate-700" /> Pending
            </span>
            <span className="flex items-center gap-1.5">
              <span className="h-2.5 w-2.5 rounded-sm bg-rose-500" /> Failed
            </span>
          </div>
        </div>

        {activeQueue.length === 0 ? (
          <div className="rounded-xl border border-dashed border-slate-800 bg-slate-900/40 p-10 text-center text-sm text-slate-400">
            Queue is idle. Discovered items can be queued from Remote Explorer or matched automatically by Auto-Queue Rules.
          </div>
        ) : (
          <div className="space-y-3">
            {activeQueue.map((item) => {
              const isActivelyRunning = [
                "downloading",
                "verifying",
                "extracting",
                "committing",
              ].includes(item.state);

              return (
                <div
                  key={item.id}
                  className="rounded-xl border border-slate-800 bg-slate-900/70 p-4 space-y-3"
                >
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span
                          className={`inline-flex items-center rounded-md border px-2 py-0.5 text-[11px] font-medium uppercase tracking-wide ${STATE_BADGE[item.state]}`}
                        >
                          {item.state}
                        </span>
                        <h3 className="truncate font-medium text-slate-100">
                          {item.name}
                        </h3>
                        {item.priority !== 0 && (
                          <span className="rounded bg-slate-800 px-1.5 py-0.5 text-[11px] font-mono text-sky-300">
                            P{item.priority}
                          </span>
                        )}
                      </div>
                      <p className="mt-1 truncate text-xs font-mono text-slate-400">
                        {formatBytes(item.bytes_downloaded)} / {formatBytes(item.total_size)} ·{" "}
                        {item.remote_root}
                      </p>
                      {item.error_message && (
                        <p className="mt-1.5 rounded bg-rose-950/60 px-2.5 py-1.5 text-xs text-rose-300">
                          {item.error_message}
                        </p>
                      )}
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5">
                      {(item.state === "queued" || item.state === "downloading") && (
                        <button
                          onClick={() => pauseMut.mutate(item.id)}
                          className="inline-flex items-center gap-1 rounded-lg border border-slate-700 bg-slate-800 px-2.5 py-1.5 text-xs text-slate-200 hover:bg-slate-700"
                          title="Pause"
                        >
                          <Pause className="h-3.5 w-3.5" /> Pause
                        </button>
                      )}
                      {item.state === "paused" && (
                        <button
                          onClick={() => queueMut.mutate({ id: item.id })}
                          className="inline-flex items-center gap-1 rounded-lg border border-sky-700 bg-sky-900/50 px-2.5 py-1.5 text-xs text-sky-200 hover:bg-sky-800/60"
                        >
                          <Play className="h-3.5 w-3.5" /> Resume
                        </button>
                      )}
                      {item.state === "queued" && (
                        <button
                          onClick={() =>
                            queueMut.mutate({ id: item.id, priority: item.priority + 10 })
                          }
                          className="inline-flex items-center gap-1 rounded-lg border border-slate-700 bg-slate-800 px-2.5 py-1.5 text-xs text-slate-200 hover:bg-slate-700"
                          title="Boost Priority"
                        >
                          <ArrowUp className="h-3.5 w-3.5" /> Boost
                        </button>
                      )}
                      {item.state === "failed" && (
                        <>
                          <button
                            onClick={() => retryExtractMut.mutate(item.id)}
                            className="inline-flex items-center gap-1 rounded-lg border border-amber-700 bg-amber-950/60 px-2.5 py-1.5 text-xs text-amber-200 hover:bg-amber-900/60"
                          >
                            <ArchiveRestore className="h-3.5 w-3.5" /> Retry Extract
                          </button>
                          <button
                            onClick={() => commitAsIsMut.mutate(item.id)}
                            className="inline-flex items-center gap-1 rounded-lg border border-emerald-700 bg-emerald-950/60 px-2.5 py-1.5 text-xs text-emerald-200 hover:bg-emerald-900/60"
                          >
                            <CheckCircle2 className="h-3.5 w-3.5" /> Commit As-Is
                          </button>
                          <button
                            onClick={() => resyncMut.mutate(item.id)}
                            className="inline-flex items-center gap-1 rounded-lg border border-slate-700 bg-slate-800 px-2.5 py-1.5 text-xs text-slate-200 hover:bg-slate-700"
                          >
                            <RotateCcw className="h-3.5 w-3.5" /> Re-sync
                          </button>
                        </>
                      )}
                    </div>
                  </div>

                  <ChunkMapBar
                    itemId={item.id}
                    totalSize={item.total_size}
                    bytesDownloaded={item.bytes_downloaded}
                    isActive={isActivelyRunning}
                  />
                </div>
              );
            })}
          </div>
        )}
      </section>

      <section className="space-y-2">
        <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-300">
          Recent Transfer Events
        </h2>
        <div className="overflow-hidden rounded-xl border border-slate-800 bg-slate-900/50">
          {events.length === 0 ? (
            <div className="p-6 text-center text-xs text-slate-500">
              No transfer events recorded yet.
            </div>
          ) : (
            <div className="divide-y divide-slate-800/70 max-h-72 overflow-y-auto">
              {events.map((ev) => (
                <div
                  key={ev.id}
                  className="flex items-center justify-between gap-4 px-4 py-2 text-xs"
                >
                  <div className="flex items-center gap-2.5 min-w-0">
                    <span
                      className={`inline-block h-2 w-2 shrink-0 rounded-full ${
                        ev.level === "error"
                          ? "bg-rose-500"
                          : ev.level === "warn"
                          ? "bg-amber-400"
                          : "bg-sky-400"
                      }`}
                    />
                    <span className="font-mono text-slate-400">{ev.event_type}</span>
                    <span className="truncate text-slate-200">{ev.message}</span>
                  </div>
                  <span className="shrink-0 font-mono text-slate-500">
                    {formatRelativeTime(ev.created_at)}
                  </span>
                </div>
              ))}
            </div>
          )}
        </div>
      </section>
    </div>
  );
}
