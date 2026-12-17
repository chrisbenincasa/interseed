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
import { Button, Card, SectionHeader } from "../components/ui/primitives";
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
        <div className="rounded-lg border border-warn/45 bg-warn/10 p-4 text-sm text-warn-ink">
          <div className="flex items-center gap-2 font-medium text-warn-ink">
            <AlertTriangle className="h-4 w-4" />
            FUSE Staging Warning
          </div>
          <ul className="mt-1 list-disc space-y-0.5 pl-6 text-xs text-warn-ink">
            {status.fuse_warnings.map((w, i) => (
              <li key={i}>{w}</li>
            ))}
          </ul>
        </div>
      )}

      <section className="space-y-3">
        <SectionHeader
          title={`Active Transfers & Queue (${activeQueue.length})`}
          right={
            <div className="flex items-center gap-3 text-[11px] font-mono text-ink-muted">
              <span className="flex items-center gap-1.5">
                <span className="h-2.5 w-2.5 rounded-sm bg-ok" /> Written
              </span>
              <span className="flex items-center gap-1.5">
                <span className="h-2.5 w-2.5 rounded-sm bg-active" /> In-Flight
              </span>
              <span className="flex items-center gap-1.5">
                <span className="h-2.5 w-2.5 rounded-sm bg-elevated ring-1 ring-border-strong" />{" "}
                Pending
              </span>
              <span className="flex items-center gap-1.5">
                <span className="h-2.5 w-2.5 rounded-sm bg-err" /> Failed
              </span>
            </div>
          }
        />

        {activeQueue.length === 0 ? (
          <div className="rounded-lg border border-dashed border-border-strong bg-surface/50 p-10 text-center text-sm text-ink-muted">
            Queue is idle. Discovered items can be queued from Remote Explorer or matched
            automatically by Auto-Queue Rules.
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
                <Card key={item.id} className="p-4 space-y-3">
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span
                          className={`inline-flex items-center rounded border px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wide ${STATE_BADGE[item.state]}`}
                        >
                          {item.state}
                        </span>
                        <h3 className="truncate text-sm font-medium text-ink">
                          {item.name}
                        </h3>
                        {item.priority !== 0 && (
                          <span className="rounded bg-accent/12 px-1.5 py-0.5 text-[11px] font-mono text-accent-bright">
                            P{item.priority}
                          </span>
                        )}
                      </div>
                      <p className="mt-1 truncate text-xs font-mono text-ink-muted">
                        {formatBytes(item.bytes_downloaded)} / {formatBytes(item.total_size)} ·{" "}
                        {item.remote_root}
                      </p>
                      {item.error_message && (
                        <p className="mt-1.5 rounded-md border border-err/30 bg-err/10 px-2.5 py-1.5 text-xs text-err-ink">
                          {item.error_message}
                        </p>
                      )}
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5">
                      {(item.state === "queued" || item.state === "downloading") && (
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() => pauseMut.mutate(item.id)}
                          title="Pause"
                        >
                          <Pause className="h-3.5 w-3.5" /> Pause
                        </Button>
                      )}
                      {item.state === "paused" && (
                        <Button
                          variant="primary"
                          size="sm"
                          onClick={() => queueMut.mutate({ id: item.id })}
                        >
                          <Play className="h-3.5 w-3.5" /> Resume
                        </Button>
                      )}
                      {item.state === "queued" && (
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() =>
                            queueMut.mutate({ id: item.id, priority: item.priority + 10 })
                          }
                          title="Boost Priority"
                        >
                          <ArrowUp className="h-3.5 w-3.5" /> Boost
                        </Button>
                      )}
                      {item.state === "failed" && (
                        <>
                          <Button
                            variant="secondary"
                            size="sm"
                            className="border-warn/40 text-warn-ink"
                            onClick={() => retryExtractMut.mutate(item.id)}
                          >
                            <ArchiveRestore className="h-3.5 w-3.5" /> Retry Extract
                          </Button>
                          <Button
                            variant="ok"
                            size="sm"
                            onClick={() => commitAsIsMut.mutate(item.id)}
                          >
                            <CheckCircle2 className="h-3.5 w-3.5" /> Commit As-Is
                          </Button>
                          <Button
                            variant="secondary"
                            size="sm"
                            onClick={() => resyncMut.mutate(item.id)}
                          >
                            <RotateCcw className="h-3.5 w-3.5" /> Re-sync
                          </Button>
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
                </Card>
              );
            })}
          </div>
        )}
      </section>

      <section className="space-y-2.5">
        <SectionHeader title="Recent Transfer Events" />
        <Card className="overflow-hidden">
          {events.length === 0 ? (
            <div className="p-6 text-center text-xs text-ink-dim">
              No transfer events recorded yet.
            </div>
          ) : (
            <div className="divide-y divide-border-subtle max-h-72 overflow-y-auto">
              {events.map((ev) => (
                <div
                  key={ev.id}
                  className="flex items-center justify-between gap-4 px-4 py-2 text-xs hover:bg-elevated/50"
                >
                  <div className="flex items-center gap-2.5 min-w-0">
                    <span
                      className={`inline-block h-2 w-2 shrink-0 rounded-full ${
                        ev.level === "error"
                          ? "bg-err"
                          : ev.level === "warn"
                          ? "bg-warn"
                          : "bg-ok"
                      }`}
                    />
                    <span className="font-mono text-ink-muted">{ev.event_type}</span>
                    <span className="truncate text-ink">{ev.message}</span>
                  </div>
                  <span className="shrink-0 font-mono text-ink-dim">
                    {formatRelativeTime(ev.created_at)}
                  </span>
                </div>
              ))}
            </div>
          )}
        </Card>
      </section>
    </div>
  );
}
