import type { TelemetryPoint } from "../hooks/useLiveTelemetry";
import { formatRate } from "../lib/format";
import { Card } from "./ui/primitives";

interface ThroughputChartProps {
  points: TelemetryPoint[];
  currentRate: number;
  limitBytesPerSec: number;
}

export function ThroughputChart({
  points,
  currentRate,
  limitBytesPerSec,
}: ThroughputChartProps) {
  const width = 640;
  const height = 118;
  const peak = Math.max(0, ...points.map((p) => p.bytesPerSec));
  const maxVal = Math.max(1024 * 1024, limitBytesPerSec * 1.15, peak * 1.15);

  const padded =
    points.length >= 2
      ? points
      : [
          { timestamp: Date.now() - 1000, bytesPerSec: 0 },
          { timestamp: Date.now(), bytesPerSec: currentRate },
        ];

  const coords = padded.map((p, i) => {
    const x = (i / (padded.length - 1)) * width;
    const y = height - Math.min(1, p.bytesPerSec / maxVal) * (height - 14) - 4;
    return [x, y] as const;
  });

  const linePath = coords
    .map(([x, y], i) => `${i === 0 ? "M" : "L"}${x.toFixed(1)},${y.toFixed(1)}`)
    .join(" ");
  const areaPath = `${linePath} L${width},${height} L0,${height} Z`;

  const limitY =
    limitBytesPerSec > 0
      ? height - Math.min(1, limitBytesPerSec / maxVal) * (height - 14) - 4
      : null;

  return (
    <Card className="p-4">
      <div className="mb-3 flex items-start justify-between gap-4">
        <div>
          <p className="text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
            Live Aggregate Throughput
          </p>
          <p className="mt-1 text-2xl font-semibold font-mono tracking-tight text-accent-bright">
            {formatRate(currentRate)}
          </p>
        </div>
        <div className="text-right text-xs font-mono text-ink-muted space-y-0.5">
          <div>
            Peak <span className="text-ink">{formatRate(peak)}</span>
          </div>
          <div>
            Limit{" "}
            <span className={limitBytesPerSec > 0 ? "text-accent-bright" : "text-ink"}>
              {limitBytesPerSec > 0 ? formatRate(limitBytesPerSec) : "Unlimited"}
            </span>
          </div>
        </div>
      </div>

      <svg
        viewBox={`0 0 ${width} ${height}`}
        className="h-28 w-full overflow-visible"
        preserveAspectRatio="none"
      >
        <defs>
          <linearGradient id="canopyAmberFill" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor="var(--color-accent)" stopOpacity="0.28" />
            <stop offset="100%" stopColor="var(--color-accent)" stopOpacity="0.02" />
          </linearGradient>
        </defs>

        {/* Subtle hairline horizontal gridlines */}
        {[0.25, 0.5, 0.75].map((ratio) => (
          <line
            key={ratio}
            x1="0"
            x2={width}
            y1={height * ratio}
            y2={height * ratio}
            stroke="var(--color-border-subtle)"
            strokeWidth="1"
            strokeDasharray="3 4"
          />
        ))}

        {/* Optional bandwidth schedule limit ceiling */}
        {limitY !== null && (
          <line
            x1="0"
            x2={width}
            y1={limitY}
            y2={limitY}
            stroke="var(--color-accent-bright)"
            strokeOpacity="0.6"
            strokeWidth="1.25"
            strokeDasharray="5 4"
          />
        )}

        <path d={areaPath} fill="url(#canopyAmberFill)" />
        <path
          d={linePath}
          fill="none"
          stroke="var(--color-accent-bright)"
          strokeWidth="2"
          strokeLinejoin="round"
        />
      </svg>
    </Card>
  );
}
