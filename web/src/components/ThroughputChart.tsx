import type { TelemetryPoint } from "../hooks/useLiveTelemetry";
import { formatRate } from "../lib/format";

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
  const height = 110;
  const maxVal = Math.max(
    1024 * 1024,
    limitBytesPerSec,
    ...points.map((p) => p.bytesPerSec)
  );

  const padded =
    points.length >= 2
      ? points
      : [
          { timestamp: Date.now() - 1000, bytesPerSec: 0 },
          { timestamp: Date.now(), bytesPerSec: currentRate },
        ];

  const coords = padded.map((p, i) => {
    const x = (i / (padded.length - 1)) * width;
    const y = height - Math.min(1, p.bytesPerSec / maxVal) * (height - 12) - 4;
    return [x, y] as const;
  });

  const linePath = coords
    .map(([x, y], i) => `${i === 0 ? "M" : "L"}${x.toFixed(1)},${y.toFixed(1)}`)
    .join(" ");
  const areaPath = `${linePath} L${width},${height} L0,${height} Z`;

  return (
    <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-4">
      <div className="mb-2 flex items-center justify-between">
        <div>
          <p className="text-xs font-medium uppercase tracking-wider text-slate-400">
            Live Aggregate Throughput
          </p>
          <p className="mt-0.5 text-2xl font-semibold font-mono text-sky-400">
            {formatRate(currentRate)}
          </p>
        </div>
        <div className="text-right text-xs font-mono text-slate-400">
          <div>Peak: {formatRate(Math.max(0, ...points.map((p) => p.bytesPerSec)))}</div>
          <div>
            Limit:{" "}
            {limitBytesPerSec > 0 ? formatRate(limitBytesPerSec) : "Unlimited"}
          </div>
        </div>
      </div>

      <svg
        viewBox={`0 0 ${width} ${height}`}
        className="h-28 w-full overflow-visible"
        preserveAspectRatio="none"
      >
        <defs>
          <linearGradient id="throughputFill" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor="#38bdf8" stopOpacity="0.35" />
            <stop offset="100%" stopColor="#38bdf8" stopOpacity="0.02" />
          </linearGradient>
        </defs>
        <path d={areaPath} fill="url(#throughputFill)" />
        <path
          d={linePath}
          fill="none"
          stroke="#38bdf8"
          strokeWidth="2"
          strokeLinejoin="round"
        />
      </svg>
    </div>
  );
}
