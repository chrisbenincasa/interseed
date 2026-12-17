import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { API_BASE } from "../api/client";
import type { TelemetrySnapshot } from "../api/types";

export interface TelemetryPoint {
  timestamp: number;
  bytesPerSec: number;
}

const MAX_HISTORY = 60;

export function useLiveTelemetry(enabled: boolean) {
  const queryClient = useQueryClient();
  const [connected, setConnected] = useState(false);
  const [snapshot, setSnapshot] = useState<TelemetrySnapshot | null>(null);
  const [history, setHistory] = useState<TelemetryPoint[]>([]);
  const [alerts, setAlerts] = useState<string[]>([]);

  useEffect(() => {
    if (!enabled) return;

    const es = new EventSource(`${API_BASE}/api/v1/events`, {
      withCredentials: true,
    });
    let prevSignature = "";

    es.onopen = () => setConnected(true);
    es.onerror = () => setConnected(false);

    es.addEventListener("telemetry", (ev) => {
      try {
        const data = JSON.parse((ev as MessageEvent).data) as TelemetrySnapshot;
        setConnected(true);
        setSnapshot(data);
        setHistory((prev) => {
          const next = [
            ...prev,
            { timestamp: Date.now(), bytesPerSec: data.throughput_bytes_per_sec },
          ];
          return next.length > MAX_HISTORY ? next.slice(next.length - MAX_HISTORY) : next;
        });

        const sig = data.active_items
          .map((i) => `${i.id}:${i.state}:${i.bytes_downloaded}`)
          .join("|");
        if (sig !== prevSignature) {
          prevSignature = sig;
          queryClient.invalidateQueries({ queryKey: ["items"] });
          queryClient.invalidateQueries({ queryKey: ["status"] });
        }
      } catch {
        // ignore malformed telemetry event
      }
    });

    es.addEventListener("alert", (ev) => {
      const msg = String((ev as MessageEvent).data || "");
      if (msg) {
        setAlerts((prev) => [msg, ...prev].slice(0, 5));
      }
    });

    return () => {
      es.close();
      setConnected(false);
    };
  }, [enabled, queryClient]);

  return { connected, snapshot, history, alerts };
}
