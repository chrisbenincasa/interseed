import { Fragment, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArchiveRestore,
  ArrowUp,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Download,
  Eye,
  File as FileIcon,
  Folder,
  FolderOpen,
  List,
  Pause,
  RefreshCw,
  RotateCcw,
  Search,
  Trash2,
} from "lucide-react";
import { api } from "../api/client";
import type { ItemState, Profile } from "../api/types";
import { Button, Card, Input, Select } from "../components/ui/primitives";
import { STATE_BADGE, formatBytes, formatRelativeTime } from "../lib/format";

type ExplorerMode = "items" | "browse";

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

function ItemFilesRow({ itemId }: { itemId: string }) {
  const { data, isLoading, error } = useQuery({
    queryKey: ["item-chunks", itemId],
    queryFn: () => api.getItemChunks(itemId),
  });

  if (isLoading) {
    return (
      <tr className="bg-canvas/60">
        <td colSpan={6} className="px-6 py-3 text-xs text-ink-dim">
          Loading file list…
        </td>
      </tr>
    );
  }

  if (error) {
    return (
      <tr className="bg-canvas/60">
        <td colSpan={6} className="px-6 py-3 text-xs text-err-ink">
          Failed to load files: {error instanceof Error ? error.message : String(error)}
        </td>
      </tr>
    );
  }

  const files = data?.files ?? [];
  return (
    <tr className="bg-canvas/60">
      <td colSpan={6} className="px-6 py-3">
        <div className="space-y-1.5">
          <div className="text-[11px] font-semibold uppercase tracking-wider text-ink-muted">
            Files in Item ({files.length})
          </div>
          {files.length === 0 ? (
            <p className="text-xs text-ink-dim">No file tasks recorded for this item.</p>
          ) : (
            <div className="max-h-64 overflow-y-auto rounded-md border border-border-subtle bg-surface divide-y divide-border-subtle">
              {files.map(({ file_task }) => (
                <div
                  key={file_task.id}
                  className="flex items-center justify-between gap-3 px-3 py-1.5 text-xs"
                >
                  <span className="flex min-w-0 items-center gap-2 font-mono text-ink">
                    <FileIcon className="h-3.5 w-3.5 shrink-0 text-ink-dim" />
                    <span className="truncate">{file_task.relative_path}</span>
                  </span>
                  <span className="flex shrink-0 items-center gap-3 font-mono text-ink-muted">
                    <span>{formatBytes(file_task.size)}</span>
                    <span className="rounded bg-elevated px-1.5 py-0.5 text-[10px] uppercase">
                      {file_task.state}
                    </span>
                  </span>
                </div>
              ))}
            </div>
          )}
        </div>
      </td>
    </tr>
  );
}

export function ExplorerView() {
  const qc = useQueryClient();
  const [mode, setMode] = useState<ExplorerMode>("items");
  const [profileId, setProfileId] = useState<string>("");
  const [stateFilter, setStateFilter] = useState<string>("all");
  const [search, setSearch] = useState("");
  const [notice, setNotice] = useState<string | null>(null);
  const [isScanning, setIsScanning] = useState(false);
  const [expandedItems, setExpandedItems] = useState<Record<string, boolean>>({});

  // Live remote browser state
  const [browsePath, setBrowsePath] = useState("");
  const [browseSearch, setBrowseSearch] = useState("");
  const [queuingPath, setQueuingPath] = useState<string | null>(null);

  const { data: profiles = [] } = useQuery({
    queryKey: ["profiles"],
    queryFn: api.getProfiles,
  });

  const activeBrowseProfileId = profileId || profiles[0]?.id || "";
  const activeBrowseProfile: Profile | undefined = profiles.find(
    (p) => p.id === activeBrowseProfileId
  );

  const { data: items = [], isLoading } = useQuery({
    queryKey: ["items", profileId, stateFilter],
    queryFn: () =>
      api.getItems({
        profile_id: profileId || undefined,
        state: stateFilter !== "all" ? stateFilter : undefined,
      }),
    refetchInterval: isScanning ? 1000 : 5000,
  });

  const {
    data: browseData,
    isLoading: browseLoading,
    isFetching: browseFetching,
    error: browseError,
    refetch: refetchBrowse,
  } = useQuery({
    queryKey: ["browse", activeBrowseProfileId, browsePath],
    queryFn: () => api.browseProfile(activeBrowseProfileId, browsePath),
    enabled: mode === "browse" && Boolean(activeBrowseProfileId),
    retry: false,
  });

  const refresh = (msg?: string) => {
    qc.invalidateQueries({ queryKey: ["items"] });
    qc.invalidateQueries({ queryKey: ["status"] });
    if (msg) setNotice(msg);
  };

  const scanMut = useMutation({
    mutationFn: (pid: string) => api.scanProfile(pid),
    onMutate: () => setIsScanning(true),
    onSuccess: (res, pid) => {
      const scannedProfile = profiles.find((p) => p.id === pid);
      const settleSecs =
        scannedProfile?.source_config.kind === "directory"
          ? Number(scannedProfile.source_config.settle_window_secs ?? 0)
          : 0;
      const settleHint =
        res.discovered_new === 0 && settleSecs > 0
          ? ` (First-seen items are held for the ${settleSecs}s settle window — scan again after ${settleSecs}s or set Settle Window to 0.)`
          : "";
      refresh(
        `Scan complete: ${res.discovered_new} new, ${res.auto_queued} auto-queued, ${res.ignored} ignored.${settleHint}`
      );
    },
    onError: (err: Error) => setNotice(`Scan error: ${err.message}`),
    onSettled: () => setIsScanning(false),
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

  const queueRemoteMut = useMutation({
    mutationFn: ({
      pid,
      path,
      isDir,
    }: {
      pid: string;
      path: string;
      isDir: boolean;
    }) => api.queueRemotePath(pid, path, isDir),
    onMutate: ({ path }) => setQueuingPath(path),
    onSuccess: (item) =>
      refresh(`Queued "${item.name}" (${formatBytes(item.total_size)}).`),
    onError: (err: Error) => setNotice(`Queue error: ${err.message}`),
    onSettled: () => setQueuingPath(null),
  });

  const watchFolderMut = useMutation({
    mutationFn: ({ profile, newRoot }: { profile: Profile; newRoot: string }) =>
      api.updateProfile(profile.id, {
        name: profile.name,
        enabled: profile.enabled,
        source_config: {
          ...profile.source_config,
          remote_root: newRoot || "/",
        },
        transport_config: profile.transport_config,
        verifier_config: profile.verifier_config,
        staging_dir: profile.staging_dir,
        destination_dir: profile.destination_dir,
        archive_policy: profile.archive_policy,
        auto_extract: profile.auto_extract,
        file_excludes: profile.file_excludes,
      }),
    onSuccess: (updated) => {
      qc.invalidateQueries({ queryKey: ["profiles"] });
      qc.invalidateQueries({ queryKey: ["items"] });
      qc.invalidateQueries({ queryKey: ["status"] });
      const root = String(updated.source_config.remote_root ?? "/");
      setNotice(
        `Updated "${updated.name}" watched folder to "${root}". Click Scan to discover items inside it.`
      );
    },
    onError: (err: Error) => setNotice(`Failed to update watched folder: ${err.message}`),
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

  const browseEntries = (browseData?.entries ?? []).filter((e) => {
    if (!browseSearch.trim()) return true;
    const name = e.path.split("/").pop() ?? e.path;
    return name.toLowerCase().includes(browseSearch.toLowerCase());
  });

  const profileMap = new Map(profiles.map((p) => [p.id, p.name]));
  const breadcrumbs = browsePath ? browsePath.split("/").filter(Boolean) : [];
  const currentWatchedRoot =
    activeBrowseProfile?.source_config.kind === "directory"
      ? String(activeBrowseProfile.source_config.remote_root ?? "").replace(
          /^\/+|\/+$/g,
          ""
        )
      : null;

  function toggleExpand(id: string) {
    setExpandedItems((prev) => ({ ...prev, [id]: !prev[id] }));
  }

  return (
    <div className="space-y-4">
      {/* Top Toolbar: Mode Switcher + Profile Selector + Actions */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-2.5">
          {/* Mode Segmented Toggle */}
          <div
            className="inline-flex rounded-md border border-border-subtle bg-surface p-0.5"
            role="tablist"
            aria-label="Explorer Mode"
          >
            <button
              type="button"
              role="tab"
              aria-selected={mode === "items"}
              onClick={() => setMode("items")}
              className={`inline-flex items-center gap-1.5 rounded px-3 py-1.5 text-xs font-medium transition-colors ${
                mode === "items"
                  ? "bg-accent/15 text-accent-bright"
                  : "text-ink-muted hover:text-ink"
              }`}
            >
              <List className="h-3.5 w-3.5" /> Discovered Items
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={mode === "browse"}
              onClick={() => setMode("browse")}
              className={`inline-flex items-center gap-1.5 rounded px-3 py-1.5 text-xs font-medium transition-colors ${
                mode === "browse"
                  ? "bg-accent/15 text-accent-bright"
                  : "text-ink-muted hover:text-ink"
              }`}
            >
              <FolderOpen className="h-3.5 w-3.5" /> Browse Remote
            </button>
          </div>

          <Select
            value={mode === "browse" ? activeBrowseProfileId : profileId}
            onChange={(e) => {
              setProfileId(e.target.value);
              setBrowsePath("");
              setBrowseSearch("");
            }}
          >
            {mode === "items" && <option value="">All Profiles</option>}
            {profiles.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </Select>

          <div className="relative w-64">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-4 w-4 text-ink-dim" />
            {mode === "items" ? (
              <Input
                type="text"
                placeholder="Filter name, path, category, tag..."
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                className="pl-8"
              />
            ) : (
              <Input
                type="text"
                placeholder="Filter files & folders here..."
                value={browseSearch}
                onChange={(e) => setBrowseSearch(e.target.value)}
                className="pl-8"
              />
            )}
          </div>
        </div>

        <Button
          variant="primary"
          disabled={scanMut.isPending || profiles.length === 0}
          onClick={() => scanMut.mutate(profileId || profiles[0].id)}
        >
          <RefreshCw
            className={`h-4 w-4 ${scanMut.isPending ? "animate-spin" : ""}`}
          />
          Scan {profileId ? profileMap.get(profileId) : "Profile"}
        </Button>
      </div>

      {scanMut.isPending && (
        <div className="flex items-center justify-between gap-2.5 rounded-md border border-active/40 bg-active/10 px-3.5 py-2.5 text-xs text-active-ink">
          <span className="flex items-center gap-2.5">
            <RefreshCw className="h-3.5 w-3.5 shrink-0 animate-spin" />
            <span>
              Scanning{" "}
              <span className="font-semibold">
                {profileId ? profileMap.get(profileId) : profiles[0]?.name ?? "profile"}
              </span>
              … new items appear below as each folder finishes enumerating.
            </span>
          </span>
          <span className="shrink-0 font-mono font-semibold">
            {items.length} listed
          </span>
        </div>
      )}

      {notice && (
        <div className="flex items-center justify-between rounded-md border border-accent/35 bg-accent/10 px-3.5 py-2 text-xs text-accent-bright">
          <span>{notice}</span>
          <button
            onClick={() => setNotice(null)}
            className="text-ink-muted hover:text-ink"
          >
            Dismiss
          </button>
        </div>
      )}

      {/* MODE 1: DISCOVERED ITEMS */}
      {mode === "items" && (
        <>
          <div className="flex flex-wrap gap-1.5">
            {STATE_FILTERS.map((f) => (
              <button
                key={f.value}
                onClick={() => setStateFilter(f.value)}
                className={`rounded-md border px-2.5 py-1 text-xs font-medium transition ${
                  stateFilter === f.value
                    ? "border-accent/50 bg-accent/15 text-accent-bright"
                    : "border-border-subtle bg-surface text-ink-muted hover:bg-elevated hover:text-ink"
                }`}
              >
                {f.label}
              </button>
            ))}
          </div>

          <Card className="overflow-x-auto">
            <table className="w-full text-left text-sm">
              <thead className="border-b border-border-subtle bg-elevated/50 text-[11px] uppercase tracking-wider text-ink-muted">
                <tr>
                  <th className="px-4 py-3 font-semibold">Item</th>
                  <th className="px-4 py-3 font-semibold">Profile</th>
                  <th className="px-4 py-3 font-semibold">State</th>
                  <th className="px-4 py-3 font-semibold">Size</th>
                  <th className="px-4 py-3 font-semibold">Discovered</th>
                  <th className="px-4 py-3 text-right font-semibold">Actions</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-border-subtle">
                {isLoading ? (
                  <tr>
                    <td colSpan={6} className="px-4 py-8 text-center text-ink-dim">
                      Loading items...
                    </td>
                  </tr>
                ) : filtered.length === 0 ? (
                  <tr>
                    <td colSpan={6} className="px-4 py-8 text-center text-ink-dim">
                      No items match the current filter. Switch to{" "}
                      <button
                        type="button"
                        onClick={() => setMode("browse")}
                        className="text-accent-bright hover:underline"
                      >
                        Browse Remote
                      </button>{" "}
                      to explore folders directly or click Scan.
                    </td>
                  </tr>
                ) : (
                  filtered.map((item) => {
                    const st: ItemState = item.state;
                    const expanded = Boolean(expandedItems[item.id]);
                    return (
                      <Fragment key={item.id}>
                        <tr className="hover:bg-elevated/40">
                          <td className="px-4 py-3 max-w-md">
                            <div className="flex items-start gap-2">
                              <button
                                type="button"
                                onClick={() => toggleExpand(item.id)}
                                className="mt-0.5 rounded p-0.5 text-ink-muted hover:bg-elevated hover:text-ink"
                                title={expanded ? "Hide files" : "Show files"}
                              >
                                {expanded ? (
                                  <ChevronDown className="h-4 w-4" />
                                ) : (
                                  <ChevronRight className="h-4 w-4" />
                                )}
                              </button>
                              <div className="min-w-0 flex-1">
                                <div className="truncate font-medium text-ink">
                                  {item.name}
                                </div>
                                <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-xs text-ink-muted">
                                  <span className="truncate font-mono">
                                    {item.remote_root}
                                  </span>
                                  {item.metadata.category && (
                                    <span className="rounded bg-accent/12 px-1.5 py-0.5 text-[10px] text-accent-bright">
                                      {item.metadata.category}
                                    </span>
                                  )}
                                  {item.metadata.tags.map((t) => (
                                    <span
                                      key={t}
                                      className="rounded bg-elevated px-1.5 py-0.5 text-[10px] text-ink-muted"
                                    >
                                      #{t}
                                    </span>
                                  ))}
                                </div>
                                {item.error_message && (
                                  <div className="mt-1 text-xs text-err-ink">
                                    {item.error_message}
                                  </div>
                                )}
                              </div>
                            </div>
                          </td>
                          <td className="px-4 py-3 text-xs text-ink-muted">
                            {profileMap.get(item.profile_id) ??
                              item.profile_id.slice(0, 8)}
                          </td>
                          <td className="px-4 py-3">
                            <span
                              className={`inline-flex rounded border px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wide ${STATE_BADGE[st]}`}
                            >
                              {st}
                            </span>
                          </td>
                          <td className="px-4 py-3 font-mono text-xs text-ink">
                            {formatBytes(item.total_size)}
                          </td>
                          <td className="px-4 py-3 font-mono text-xs text-ink-muted">
                            {formatRelativeTime(item.discovered_at)}
                          </td>
                          <td className="px-4 py-3">
                            <div className="flex justify-end gap-1.5">
                              {(st === "discovered" ||
                                st === "ignored" ||
                                st === "paused") && (
                                <Button
                                  variant="primary"
                                  size="sm"
                                  onClick={() => queueMut.mutate(item.id)}
                                  title="Queue"
                                >
                                  <Download className="h-3.5 w-3.5" /> Queue
                                </Button>
                              )}
                              {(st === "queued" || st === "downloading") && (
                                <Button
                                  variant="secondary"
                                  size="sm"
                                  onClick={() => pauseMut.mutate(item.id)}
                                  title="Pause"
                                >
                                  <Pause className="h-3.5 w-3.5" />
                                </Button>
                              )}
                              {st === "failed" && (
                                <>
                                  <Button
                                    variant="secondary"
                                    size="sm"
                                    className="border-warn/40 text-warn-ink"
                                    onClick={() => retryExtractMut.mutate(item.id)}
                                    title="Retry Extract"
                                  >
                                    <ArchiveRestore className="h-3.5 w-3.5" />
                                  </Button>
                                  <Button
                                    variant="ok"
                                    size="sm"
                                    onClick={() => commitAsIsMut.mutate(item.id)}
                                    title="Commit As-Is"
                                  >
                                    <CheckCircle2 className="h-3.5 w-3.5" />
                                  </Button>
                                </>
                              )}
                              {(st === "committed" || st === "failed") && (
                                <Button
                                  variant="secondary"
                                  size="sm"
                                  onClick={() => resyncMut.mutate(item.id)}
                                  title="Force Re-sync"
                                >
                                  <RotateCcw className="h-3.5 w-3.5" /> Re-sync
                                </Button>
                              )}
                              <Button
                                variant="danger"
                                size="sm"
                                onClick={() => deleteLocalMut.mutate(item.id)}
                                title="Delete Local Files (keeps Committed state)"
                              >
                                <Trash2 className="h-3.5 w-3.5" />
                              </Button>
                            </div>
                          </td>
                        </tr>
                        {expanded && <ItemFilesRow itemId={item.id} />}
                      </Fragment>
                    );
                  })
                )}
              </tbody>
            </table>
          </Card>
        </>
      )}

      {/* MODE 2: LIVE REMOTE DIRECTORY BROWSER */}
      {mode === "browse" && (
        <Card className="overflow-hidden">
          {/* Breadcrumb & Folder Controls */}
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border-subtle bg-elevated/40 px-4 py-2.5">
            <div className="flex flex-wrap items-center gap-1.5 text-xs font-mono">
              <Button
                variant="subtle"
                size="sm"
                disabled={!browsePath}
                onClick={() => {
                  const parts = browsePath.split("/").filter(Boolean);
                  parts.pop();
                  setBrowsePath(parts.join("/"));
                  setBrowseSearch("");
                }}
                title="Go up one folder"
              >
                <ArrowUp className="h-3.5 w-3.5" /> Up
              </Button>
              <button
                type="button"
                onClick={() => {
                  setBrowsePath("");
                  setBrowseSearch("");
                }}
                className={`rounded px-1.5 py-0.5 hover:bg-elevated ${
                  browsePath === "" ? "font-semibold text-accent-bright" : "text-ink-muted"
                }`}
              >
                /
              </button>
              {breadcrumbs.map((seg, i) => {
                const target = breadcrumbs.slice(0, i + 1).join("/");
                const isLast = i === breadcrumbs.length - 1;
                return (
                  <Fragment key={target}>
                    <ChevronRight className="h-3.5 w-3.5 text-ink-dim" />
                    <button
                      type="button"
                      onClick={() => {
                        setBrowsePath(target);
                        setBrowseSearch("");
                      }}
                      className={`rounded px-1.5 py-0.5 hover:bg-elevated ${
                        isLast ? "font-semibold text-accent-bright" : "text-ink-muted"
                      }`}
                    >
                      {seg}
                    </button>
                  </Fragment>
                );
              })}
            </div>

            <div className="flex items-center gap-2">
              {activeBrowseProfile?.source_config.kind === "directory" && (
                <Button
                  variant={
                    currentWatchedRoot === browsePath ? "ok" : "secondary"
                  }
                  size="sm"
                  disabled={
                    watchFolderMut.isPending || currentWatchedRoot === browsePath
                  }
                  onClick={() =>
                    watchFolderMut.mutate({
                      profile: activeBrowseProfile,
                      newRoot: browsePath,
                    })
                  }
                  title="Set this folder as the profile's Remote Root Directory for automatic scanning"
                >
                  <Eye className="h-3.5 w-3.5" />
                  {currentWatchedRoot === browsePath
                    ? "Watched Root"
                    : "Watch This Folder"}
                </Button>
              )}
              <Button
                variant="subtle"
                size="sm"
                disabled={browseFetching || !activeBrowseProfileId}
                onClick={() => refetchBrowse()}
                title="Refresh folder"
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 ${browseFetching ? "animate-spin" : ""}`}
                />
              </Button>
            </div>
          </div>

          {!activeBrowseProfileId ? (
            <div className="px-4 py-8 text-center text-sm text-ink-dim">
              Add a sync profile in Settings first to browse remote files.
            </div>
          ) : browseError ? (
            <div className="px-4 py-6 text-center text-xs text-err-ink">
              Failed to list folder:{" "}
              {browseError instanceof Error ? browseError.message : String(browseError)}
            </div>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full text-left text-sm">
                <thead className="border-b border-border-subtle bg-elevated/30 text-[11px] uppercase tracking-wider text-ink-muted">
                  <tr>
                    <th className="px-4 py-2.5 font-semibold">Name</th>
                    <th className="px-4 py-2.5 font-semibold">Size</th>
                    <th className="px-4 py-2.5 font-semibold">Modified</th>
                    <th className="px-4 py-2.5 text-right font-semibold">Actions</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-border-subtle">
                  {browseLoading ? (
                    <tr>
                      <td colSpan={4} className="px-4 py-8 text-center text-ink-dim">
                        Listing remote directory…
                      </td>
                    </tr>
                  ) : browseEntries.length === 0 ? (
                    <tr>
                      <td colSpan={4} className="px-4 py-8 text-center text-ink-dim">
                        Empty directory (or no entries match filter).
                      </td>
                    </tr>
                  ) : (
                    browseEntries.map((entry) => {
                      const label = entry.path.split("/").pop() ?? entry.path;
                      const isQueuingThis = queuingPath === entry.path;
                      return (
                        <tr key={entry.path} className="hover:bg-elevated/40">
                          <td className="px-4 py-2.5 max-w-xl">
                            {entry.is_dir ? (
                              <button
                                type="button"
                                onClick={() => {
                                  setBrowsePath(entry.path);
                                  setBrowseSearch("");
                                }}
                                className="flex items-center gap-2 text-left font-medium text-ink hover:text-accent-bright"
                              >
                                <Folder className="h-4 w-4 shrink-0 text-accent-bright" />
                                <span className="truncate">{label}/</span>
                              </button>
                            ) : (
                              <span className="flex items-center gap-2 font-mono text-xs text-ink">
                                <FileIcon className="h-4 w-4 shrink-0 text-ink-dim" />
                                <span className="truncate">{label}</span>
                              </span>
                            )}
                          </td>
                          <td className="px-4 py-2.5 font-mono text-xs text-ink-muted">
                            {entry.is_dir ? "—" : formatBytes(entry.size)}
                          </td>
                          <td className="px-4 py-2.5 font-mono text-xs text-ink-muted">
                            {entry.modified_at
                              ? formatRelativeTime(entry.modified_at)
                              : "—"}
                          </td>
                          <td className="px-4 py-2.5 text-right">
                            <Button
                              variant="secondary"
                              size="sm"
                              disabled={queueRemoteMut.isPending}
                              onClick={() =>
                                queueRemoteMut.mutate({
                                  pid: activeBrowseProfileId,
                                  path: entry.path,
                                  isDir: entry.is_dir,
                                })
                              }
                            >
                              <Download className="h-3.5 w-3.5" />
                              {isQueuingThis ? "Queuing…" : "Queue"}
                            </Button>
                          </td>
                        </tr>
                      );
                    })
                  )}
                </tbody>
              </table>
            </div>
          )}
        </Card>
      )}
    </div>
  );
}
