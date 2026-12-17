import { useQuery } from "@tanstack/react-query";
import { api } from "../api/client";
import type { ChunkRecord } from "../api/types";

interface ChunkMapBarProps {
  itemId: string;
  totalSize: number;
  bytesDownloaded: number;
  isActive: boolean;
}

const CHUNK_COLOR: Record<ChunkRecord["state"], string> = {
  written: "bg-ok",
  in_flight: "bg-active animate-pulse",
  failed: "bg-err",
  pending: "bg-elevated",
};

export function ChunkMapBar({
  itemId,
  totalSize,
  bytesDownloaded,
  isActive,
}: ChunkMapBarProps) {
  const { data } = useQuery({
    queryKey: ["item-chunks", itemId],
    queryFn: () => api.getItemChunks(itemId),
    refetchInterval: isActive ? 1500 : false,
  });

  const allChunks = data?.files.flatMap((f) => f.chunks) ?? [];
  const pct =
    totalSize > 0
      ? Math.min(100, Math.round((bytesDownloaded / totalSize) * 100))
      : 0;

  if (allChunks.length === 0) {
    return (
      <div className="space-y-1.5">
        <div className="h-2.5 w-full overflow-hidden rounded bg-canvas ring-1 ring-border-subtle">
          <div
            className="h-full bg-accent transition-all duration-300"
            style={{ width: `${pct}%` }}
          />
        </div>
        <div className="flex justify-between text-[11px] font-mono text-ink-muted">
          <span>{pct}%</span>
          <span>Awaiting chunk plan</span>
        </div>
      </div>
    );
  }

  const maxSegments = 120;
  const step = Math.max(1, Math.ceil(allChunks.length / maxSegments));
  const segments: ChunkRecord["state"][] = [];
  for (let i = 0; i < allChunks.length; i += step) {
    const slice = allChunks.slice(i, i + step);
    if (slice.some((c) => c.state === "failed")) segments.push("failed");
    else if (slice.some((c) => c.state === "in_flight")) segments.push("in_flight");
    else if (slice.every((c) => c.state === "written")) segments.push("written");
    else segments.push("pending");
  }

  const writtenCount = allChunks.filter((c) => c.state === "written").length;
  const inFlightCount = allChunks.filter((c) => c.state === "in_flight").length;
  const failedCount = allChunks.filter((c) => c.state === "failed").length;

  return (
    <div className="space-y-1.5">
      <div
        className="flex h-2.5 w-full gap-[1px] overflow-hidden rounded bg-canvas p-[1px] ring-1 ring-border-subtle"
        title={`${writtenCount}/${allChunks.length} chunks written (${inFlightCount} in flight, ${failedCount} failed)`}
      >
        {segments.map((st, idx) => (
          <div key={idx} className={`flex-1 rounded-[1px] ${CHUNK_COLOR[st]}`} />
        ))}
      </div>
      <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] font-mono text-ink-muted">
        <span>
          {writtenCount}/{allChunks.length} chunks written
          {inFlightCount > 0 ? ` · ${inFlightCount} active` : ""}
          {failedCount > 0 ? ` · ${failedCount} failed` : ""}
        </span>
        <span className="text-ink">{pct}%</span>
      </div>
    </div>
  );
}
