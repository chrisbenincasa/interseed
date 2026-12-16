import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  FolderSearch,
  Gauge,
  ListFilter,
  LogOut,
  Pause,
  Play,
  Radio,
  Settings,
} from "lucide-react";
import { api } from "./api/client";
import { LoginGate } from "./components/LoginGate";
import { useLiveTelemetry } from "./hooks/useLiveTelemetry";
import { formatRate } from "./lib/format";
import { ActivityView } from "./views/ActivityView";
import { ExplorerView } from "./views/ExplorerView";
import { RulesView } from "./views/RulesView";
import { SettingsView } from "./views/SettingsView";

type TabId = "activity" | "explorer" | "rules" | "settings";

const NAV_ITEMS: { id: TabId; label: string; icon: typeof Activity }[] = [
  { id: "activity", label: "Activity & Queue", icon: Activity },
  { id: "explorer", label: "Remote Explorer", icon: FolderSearch },
  { id: "rules", label: "Auto-Queue Rules", icon: ListFilter },
  { id: "settings", label: "Settings & Diagnostics", icon: Settings },
];

export function App() {
  const qc = useQueryClient();
  const [tab, setTab] = useState<TabId>("activity");

  const { data: authStatus, isLoading: authLoading } = useQuery({
    queryKey: ["auth-status"],
    queryFn: api.getAuthStatus,
    retry: false,
  });

  const isAuthed = authStatus?.authenticated ?? false;

  const { data: status } = useQuery({
    queryKey: ["status"],
    queryFn: api.getStatus,
    enabled: isAuthed,
    refetchInterval: 5000,
  });

  const { connected, snapshot, history } = useLiveTelemetry(isAuthed);

  const pauseSchedMut = useMutation({
    mutationFn: api.pauseScheduler,
    onSuccess: () => qc.invalidateQueries({ queryKey: ["status"] }),
  });
  const resumeSchedMut = useMutation({
    mutationFn: api.resumeScheduler,
    onSuccess: () => qc.invalidateQueries({ queryKey: ["status"] }),
  });
  const logoutMut = useMutation({
    mutationFn: api.logout,
    onSuccess: () => qc.invalidateQueries({ queryKey: ["auth-status"] }),
  });

  if (authLoading) {
    return (
      <div className="flex min-h-screen items-center justify-center bg-slate-950 text-sm text-slate-400">
        Connecting to interseed...
      </div>
    );
  }

  if (authStatus && authStatus.mode === "forms" && !authStatus.authenticated) {
    return (
      <LoginGate
        onSuccess={() => qc.invalidateQueries({ queryKey: ["auth-status"] })}
      />
    );
  }

  const schedStatus = snapshot?.scheduler_status ?? status?.scheduler_status ?? "running";
  const isPausedManual = schedStatus === "paused_manual";
  const isLowDisk = typeof schedStatus === "object" && "paused_low_disk" in schedStatus;
  const activeStreams = snapshot?.active_streams ?? status?.active_streams ?? 0;
  const maxStreams = snapshot?.max_global_streams ?? status?.max_global_streams ?? 8;
  const throughput =
    snapshot?.throughput_bytes_per_sec ?? status?.throughput_bytes_per_sec ?? 0;

  return (
    <div className="flex min-h-screen bg-slate-950 text-slate-100">
      {/* Sidebar */}
      <aside className="hidden w-60 shrink-0 flex-col border-r border-slate-800/80 bg-slate-900/50 p-4 md:flex">
        <div className="mb-6 flex items-center gap-2.5 px-2">
          <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-sky-500/20 text-sky-400 font-bold">
            is
          </div>
          <div>
            <div className="text-sm font-semibold tracking-tight text-slate-100">
              interseed
            </div>
            <div className="text-[11px] font-mono text-slate-500">
              v{status?.version ?? "0.1.0"}
            </div>
          </div>
        </div>

        <nav className="flex-1 space-y-1">
          {NAV_ITEMS.map((item) => {
            const Icon = item.icon;
            const active = tab === item.id;
            return (
              <button
                key={item.id}
                onClick={() => setTab(item.id)}
                className={`flex w-full items-center gap-2.5 rounded-lg px-3 py-2 text-sm font-medium transition ${
                  active
                    ? "bg-sky-500/15 text-sky-300"
                    : "text-slate-400 hover:bg-slate-800/60 hover:text-slate-200"
                }`}
              >
                <Icon className="h-4 w-4" />
                {item.label}
              </button>
            );
          })}
        </nav>

        <div className="mt-4 space-y-2 border-t border-slate-800 pt-4 text-xs">
          <div className="flex items-center justify-between px-2 text-slate-400">
            <span className="inline-flex items-center gap-1.5">
              <Radio
                className={`h-3.5 w-3.5 ${
                  connected ? "text-emerald-400" : "text-slate-600"
                }`}
              />
              SSE Telemetry
            </span>
            <span className={connected ? "text-emerald-400" : "text-slate-500"}>
              {connected ? "Live" : "Reconnecting"}
            </span>
          </div>

          {authStatus?.mode === "forms" && (
            <button
              onClick={() => logoutMut.mutate()}
              className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-slate-400 hover:bg-slate-800 hover:text-slate-200"
            >
              <LogOut className="h-3.5 w-3.5" /> Sign Out ({authStatus.username})
            </button>
          )}
        </div>
      </aside>

      {/* Main Content */}
      <div className="flex min-w-0 flex-1 flex-col">
        {/* Top Live Status Bar */}
        <header className="sticky top-0 z-10 flex flex-wrap items-center justify-between gap-3 border-b border-slate-800/80 bg-slate-950/90 px-6 py-3 backdrop-blur">
          <div className="flex items-center gap-4">
            <h1 className="text-base font-semibold text-slate-100">
              {NAV_ITEMS.find((n) => n.id === tab)?.label}
            </h1>
            <div className="flex md:hidden gap-1">
              {NAV_ITEMS.map((item) => {
                const Icon = item.icon;
                return (
                  <button
                    key={item.id}
                    onClick={() => setTab(item.id)}
                    className={`rounded p-1.5 ${
                      tab === item.id
                        ? "bg-sky-500/20 text-sky-300"
                        : "text-slate-400"
                    }`}
                    title={item.label}
                  >
                    <Icon className="h-4 w-4" />
                  </button>
                );
              })}
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-3 text-xs font-mono">
            <span className="inline-flex items-center gap-1.5 rounded-lg border border-slate-800 bg-slate-900 px-2.5 py-1 text-sky-300">
              <Gauge className="h-3.5 w-3.5" /> {formatRate(throughput)}
            </span>
            <span className="rounded-lg border border-slate-800 bg-slate-900 px-2.5 py-1 text-slate-300">
              Streams: {activeStreams}/{maxStreams}
            </span>
            {status?.active_bandwidth_schedule && (
              <span className="rounded-lg border border-amber-800/70 bg-amber-950/50 px-2.5 py-1 text-amber-300">
                Schedule: {status.active_bandwidth_schedule.name}
              </span>
            )}
            {isLowDisk && (
              <span className="rounded-lg border border-rose-800 bg-rose-950/70 px-2.5 py-1 text-rose-300">
                PAUSED: LOW DISK
              </span>
            )}
            {isPausedManual ? (
              <button
                onClick={() => resumeSchedMut.mutate()}
                className="inline-flex items-center gap-1 rounded-lg bg-emerald-600 px-2.5 py-1 font-sans font-medium text-white hover:bg-emerald-500"
              >
                <Play className="h-3.5 w-3.5" /> Resume Queue
              </button>
            ) : (
              <button
                onClick={() => pauseSchedMut.mutate()}
                className="inline-flex items-center gap-1 rounded-lg border border-slate-700 bg-slate-800 px-2.5 py-1 font-sans font-medium text-slate-200 hover:bg-slate-700"
              >
                <Pause className="h-3.5 w-3.5" /> Pause Queue
              </button>
            )}
          </div>
        </header>

        <main className="flex-1 p-6">
          {tab === "activity" && (
            <ActivityView status={status} telemetry={snapshot} history={history} />
          )}
          {tab === "explorer" && <ExplorerView />}
          {tab === "rules" && <RulesView />}
          {tab === "settings" && <SettingsView status={status} />}
        </main>
      </div>
    </div>
  );
}
