import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  ChevronDown,
  ChevronRight,
  FolderSearch,
  Gauge,
  Layers,
  ListFilter,
  LogOut,
  Monitor,
  Moon,
  Pause,
  Play,
  Settings,
  Shield,
  SlidersHorizontal,
  Sun,
  Wrench,
} from "lucide-react";
import { api } from "./api/client";
import { LoginGate } from "./components/LoginGate";
import { SeedEmblem } from "./components/ui/Logo";
import { Button } from "./components/ui/primitives";
import { useLiveTelemetry } from "./hooks/useLiveTelemetry";
import { useTheme, type ThemePreference } from "./hooks/useTheme";
import { formatRate } from "./lib/format";
import { ActivityView } from "./views/ActivityView";
import { ExplorerView } from "./views/ExplorerView";
import { RulesView } from "./views/RulesView";
import {
  SETTINGS_SECTIONS,
  SettingsView,
  type SettingsSection,
} from "./views/SettingsView";

type TabId = "activity" | "explorer" | "rules" | "settings";

const NAV_ITEMS: { id: TabId; label: string; icon: typeof Activity }[] = [
  { id: "activity", label: "Activity & Queue", icon: Activity },
  { id: "explorer", label: "Remote Explorer", icon: FolderSearch },
  { id: "rules", label: "Auto-Queue Rules", icon: ListFilter },
  { id: "settings", label: "Settings", icon: Settings },
];

const SETTINGS_ICONS: Record<SettingsSection, typeof Layers> = {
  profiles: Layers,
  bandwidth: SlidersHorizontal,
  security: Shield,
  diagnostics: Wrench,
};

export function App() {
  const qc = useQueryClient();
  const [tab, setTab] = useState<TabId>("activity");
  const [settingsSection, setSettingsSection] =
    useState<SettingsSection>("profiles");
  const [settingsExpanded, setSettingsExpanded] = useState(true);
  const { preference: themePref, resolved: resolvedTheme, setPreference: setThemePref } =
    useTheme();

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
      <div className="flex min-h-screen items-center justify-center bg-canvas text-sm text-ink-muted">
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
    <div className="flex min-h-screen bg-canvas text-ink">
      {/* Left Control Plane Rail */}
      <aside className="hidden w-60 shrink-0 flex-col border-r border-border-subtle bg-surface p-3.5 md:flex">
        <div className="mb-6 flex items-center gap-2.5 px-2 pt-1">
          <div className="flex h-8 w-8 items-center justify-center rounded-md border border-accent/35 bg-accent/12 text-accent-bright">
            <SeedEmblem className="h-4.5 w-4.5" />
          </div>
          <div>
            <div className="text-sm font-semibold tracking-tight text-ink">
              interseed
            </div>
            <div className="text-[11px] font-mono text-ink-dim">
              v{status?.version ?? "0.1.0"}
            </div>
          </div>
        </div>

        <nav className="flex-1 space-y-1">
          {NAV_ITEMS.map((item) => {
            const Icon = item.icon;
            const active = tab === item.id;
            const isSettings = item.id === "settings";
            return (
              <div key={item.id} className="space-y-1">
                <div className="flex items-center">
                  <button
                    onClick={() => {
                      if (isSettings) {
                        if (tab === "settings") {
                          setSettingsExpanded((v) => !v);
                        } else {
                          setTab("settings");
                          setSettingsExpanded(true);
                        }
                      } else {
                        setTab(item.id);
                      }
                    }}
                    className={`relative flex w-full items-center justify-between gap-2.5 rounded-md px-3 py-2 text-sm font-medium transition-colors ${
                      active
                        ? "bg-accent/12 text-accent-bright"
                        : "text-ink-muted hover:bg-elevated hover:text-ink"
                    }`}
                  >
                    {active && !isSettings && (
                      <span className="absolute left-0 top-1.5 bottom-1.5 w-[2px] rounded-r bg-accent-bright" />
                    )}
                    <span className="flex items-center gap-2.5">
                      <Icon className="h-4 w-4" />
                      {item.label}
                    </span>
                    {isSettings &&
                      (settingsExpanded ? (
                        <ChevronDown className="h-3.5 w-3.5 text-ink-dim" />
                      ) : (
                        <ChevronRight className="h-3.5 w-3.5 text-ink-dim" />
                      ))}
                  </button>
                </div>

                {isSettings && settingsExpanded && (
                  <div className="ml-4 space-y-0.5 border-l border-border-subtle pl-2.5">
                    {SETTINGS_SECTIONS.map((sub) => {
                      const SubIcon = SETTINGS_ICONS[sub.id];
                      const subActive =
                        tab === "settings" && settingsSection === sub.id;
                      return (
                        <button
                          key={sub.id}
                          type="button"
                          onClick={() => {
                            setTab("settings");
                            setSettingsSection(sub.id);
                          }}
                          className={`relative flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-xs font-medium transition-colors ${
                            subActive
                              ? "bg-accent/12 text-accent-bright"
                              : "text-ink-muted hover:bg-elevated hover:text-ink"
                          }`}
                        >
                          {subActive && (
                            <span className="absolute -left-[11px] top-1.5 bottom-1.5 w-[2px] rounded-r bg-accent-bright" />
                          )}
                          <SubIcon className="h-3.5 w-3.5 shrink-0" />
                          <span className="truncate">{sub.label}</span>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>
            );
          })}
        </nav>

        <div className="mt-4 space-y-2.5 border-t border-border-subtle pt-3.5 text-xs">
          {/* Theme selector */}
          <div className="flex items-center justify-between gap-2 px-1">
            <span className="text-ink-muted">Theme</span>
            <div
              className="inline-flex rounded-md border border-border-subtle bg-canvas p-0.5"
              role="group"
              aria-label="Theme"
            >
              {(
                [
                  { id: "light", label: "Light", icon: Sun },
                  { id: "dark", label: "Dark", icon: Moon },
                  { id: "system", label: "System", icon: Monitor },
                ] as { id: ThemePreference; label: string; icon: typeof Sun }[]
              ).map(({ id, label, icon: Icon }) => {
                const active = themePref === id;
                return (
                  <button
                    key={id}
                    type="button"
                    onClick={() => setThemePref(id)}
                    title={label}
                    aria-pressed={active}
                    className={`inline-flex items-center gap-1 rounded px-2 py-1 text-[11px] font-medium transition-colors ${
                      active
                        ? "bg-elevated text-ink shadow-xs"
                        : "text-ink-muted hover:text-ink"
                    }`}
                  >
                    <Icon className="h-3 w-3" />
                  </button>
                );
              })}
            </div>
          </div>

          <div className="flex items-center justify-between px-2 text-ink-muted">
            <span className="inline-flex items-center gap-2">
              <span
                className={`h-2 w-2 rounded-full ${
                  connected ? "bg-ok animate-pulse" : "bg-ink-dim"
                }`}
              />
              SSE Live
            </span>
            <span className={connected ? "font-mono text-ok-ink" : "font-mono text-ink-dim"}>
              {connected ? "OK" : "WAIT"}
            </span>
          </div>

          {authStatus?.mode === "forms" && (
            <button
              onClick={() => logoutMut.mutate()}
              className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-ink-muted hover:bg-elevated hover:text-ink"
            >
              <LogOut className="h-3.5 w-3.5" /> Sign Out ({authStatus.username})
            </button>
          )}
        </div>
      </aside>

      {/* Main Content Area */}
      <div className="flex min-w-0 flex-1 flex-col">
        {/* Top Live Telemetry Header */}
        <header className="sticky top-0 z-10 flex flex-wrap items-center justify-between gap-3 border-b border-border-subtle bg-canvas/90 px-6 py-3 backdrop-blur">
          <div className="flex items-center gap-3">
            <h1 className="flex items-center gap-1.5 text-sm font-semibold tracking-tight text-ink">
              <span>{NAV_ITEMS.find((n) => n.id === tab)?.label}</span>
              {tab === "settings" && (
                <>
                  <ChevronRight className="h-3.5 w-3.5 text-ink-dim" />
                  <span className="text-ink-muted font-medium">
                    {SETTINGS_SECTIONS.find((s) => s.id === settingsSection)?.label}
                  </span>
                </>
              )}
            </h1>
            <div className="flex md:hidden gap-1">
              {NAV_ITEMS.map((item) => {
                const Icon = item.icon;
                return (
                  <button
                    key={item.id}
                    onClick={() => setTab(item.id)}
                    className={`rounded-md p-1.5 ${
                      tab === item.id
                        ? "bg-accent/15 text-accent-bright"
                        : "text-ink-muted"
                    }`}
                    title={item.label}
                  >
                    <Icon className="h-4 w-4" />
                  </button>
                );
              })}
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2 text-xs font-mono">
            <span className="inline-flex items-center gap-1.5 rounded-md border border-border-subtle bg-surface px-2.5 py-1 text-accent-bright">
              <Gauge className="h-3.5 w-3.5" /> {formatRate(throughput)}
            </span>
            <span className="rounded-md border border-border-subtle bg-surface px-2.5 py-1 text-ink-muted">
              Streams{" "}
              <span className="text-ink">
                {activeStreams}/{maxStreams}
              </span>
            </span>
            {status?.active_bandwidth_schedule && (
              <span className="rounded-md border border-accent/40 bg-accent/12 px-2.5 py-1 text-accent-bright">
                Schedule: {status.active_bandwidth_schedule.name}
              </span>
            )}
            {isLowDisk && (
              <span className="rounded-md border border-err/50 bg-err/15 px-2.5 py-1 text-err-ink">
                PAUSED: LOW DISK
              </span>
            )}
            <button
              type="button"
              onClick={() =>
                setThemePref(resolvedTheme === "dark" ? "light" : "dark")
              }
              title={`Switch to ${resolvedTheme === "dark" ? "light" : "dark"} mode`}
              className="inline-flex items-center justify-center rounded-md border border-border-subtle bg-surface p-1.5 text-ink-muted transition-colors hover:bg-elevated hover:text-ink md:hidden"
            >
              {resolvedTheme === "dark" ? (
                <Sun className="h-3.5 w-3.5" />
              ) : (
                <Moon className="h-3.5 w-3.5" />
              )}
            </button>
            {isPausedManual ? (
              <Button
                variant="ok"
                size="sm"
                className="font-sans"
                onClick={() => resumeSchedMut.mutate()}
              >
                <Play className="h-3.5 w-3.5" /> Resume Queue
              </Button>
            ) : (
              <Button
                variant="secondary"
                size="sm"
                className="font-sans"
                onClick={() => pauseSchedMut.mutate()}
              >
                <Pause className="h-3.5 w-3.5" /> Pause Queue
              </Button>
            )}
          </div>
        </header>

        <main className="flex-1 p-6">
          {tab === "activity" && (
            <ActivityView status={status} telemetry={snapshot} history={history} />
          )}
          {tab === "explorer" && <ExplorerView />}
          {tab === "rules" && <RulesView />}
          {tab === "settings" && (
            <SettingsView
              status={status}
              section={settingsSection}
              onSelectSection={setSettingsSection}
            />
          )}
        </main>
      </div>
    </div>
  );
}
