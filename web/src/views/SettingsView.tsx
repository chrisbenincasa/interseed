import { useEffect, useState, type FormEvent } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  CheckCircle2,
  Download,
  HardDrive,
  KeyRound,
  Plus,
  RefreshCw,
  Shield,
  Trash2,
  Upload,
  Wifi,
  Wrench,
} from "lucide-react";
import { api } from "../api/client";
import type {
  ArchiveRetentionPolicy,
  AuthMode,
  BandwidthSchedule,
  ProfileTestResponse,
  StatusResponse,
} from "../api/types";
import {
  formatBytes,
  formatMinutes,
  formatRate,
  parseTimeToMinutes,
} from "../lib/format";

interface SettingsViewProps {
  status: StatusResponse | undefined;
}

const DAY_LABELS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

export function SettingsView({ status }: SettingsViewProps) {
  const qc = useQueryClient();
  const [notice, setNotice] = useState<string | null>(null);
  const [testResults, setTestResults] = useState<Record<string, ProfileTestResponse>>({});

  // Profile Wizard state
  const [showWizard, setShowWizard] = useState(false);
  const [pName, setPName] = useState("");
  const [pTransportKind, setPTransportKind] = useState<"webdav" | "sftp">("webdav");
  const [pWebDavUrl, setPWebDavUrl] = useState("https://");
  const [pWebDavUser, setPWebDavUser] = useState("");
  const [pWebDavPass, setPWebDavPass] = useState("");
  const [pSftpHost, setPSftpHost] = useState("");
  const [pSftpPort, setPSftpPort] = useState(22);
  const [pSftpUser, setPSftpUser] = useState("");
  const [pSftpPass, setPSftpPass] = useState("");
  const [pSftpKeyPath, setPSftpKeyPath] = useState("");
  const [pSftpRoot, setPSftpRoot] = useState("");

  const [pSourceKind, setPSourceKind] = useState<"directory" | "qbittorrent">("directory");
  const [pDirRoot, setPDirRoot] = useState("/");
  const [pSettleSecs, setPSettleSecs] = useState(30);
  const [pQbitUrl, setPQbitUrl] = useState("https://");
  const [pQbitUser, setPQbitUser] = useState("");
  const [pQbitPass, setPQbitPass] = useState("");
  const [pQbitFrom, setPQbitFrom] = useState("/home/user/downloads");
  const [pQbitTo, setPQbitTo] = useState("downloads");
  const [pQbitTag, setPQbitTag] = useState("interseed-synced");

  const [pVerifierKind, setPVerifierKind] = useState<"size_only" | "ssh_hash">("size_only");
  const [pSshHost, setPSshHost] = useState("");
  const [pSshUser, setPSshUser] = useState("");
  const [pSshPass, setPSshPass] = useState("");
  const [pSshKeyPath, setPSshKeyPath] = useState("");

  const [pStagingDir, setPStagingDir] = useState("/mnt/staging/interseed");
  const [pDestDir, setPDestDir] = useState("/mnt/media/downloads");
  const [pArchivePolicy, setPArchivePolicy] =
    useState<ArchiveRetentionPolicy>("keep_archives");
  const [pAutoExtract, setPAutoExtract] = useState(true);
  const [pExcludes, setPExcludes] = useState("**/Sample/**, *.exe, *.url");

  // Global & Auth & Schedules state
  const { data: profiles = [] } = useQuery({
    queryKey: ["profiles"],
    queryFn: api.getProfiles,
  });
  const { data: settings } = useQuery({
    queryKey: ["settings"],
    queryFn: api.getSettings,
  });

  const [maxStreams, setMaxStreams] = useState(8);
  const [defaultBwMbps, setDefaultBwMbps] = useState(0);
  const [pollSecs, setPollSecs] = useState(30);
  const [schedules, setSchedules] = useState<BandwidthSchedule[]>([]);
  const [authMode, setAuthMode] = useState<AuthMode>("none");
  const [authUser, setAuthUser] = useState("admin");
  const [authNewPass, setAuthNewPass] = useState("");

  useEffect(() => {
    if (!settings) return;
    setMaxStreams(settings.global.max_global_streams);
    setDefaultBwMbps(
      Math.round(settings.global.default_bandwidth_limit_bytes_per_sec / (1024 * 1024))
    );
    setPollSecs(settings.global.poll_interval_secs);
    setSchedules(settings.bandwidth_schedules);
    setAuthMode(settings.auth.mode);
    setAuthUser(settings.auth.username);
  }, [settings]);

  const createProfileMut = useMutation({
    mutationFn: api.createProfile,
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["profiles"] });
      qc.invalidateQueries({ queryKey: ["status"] });
      setShowWizard(false);
      setPName("");
      setNotice("Profile created (credentials encrypted at rest in SQLite).");
    },
    onError: (err: Error) => setNotice(`Error: ${err.message}`),
  });

  const deleteProfileMut = useMutation({
    mutationFn: api.deleteProfile,
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["profiles"] });
      qc.invalidateQueries({ queryKey: ["status"] });
      setNotice("Profile deleted.");
    },
  });

  const testProfileMut = useMutation({
    mutationFn: (id: string) => api.testProfile(id),
    onSuccess: (res) => {
      setTestResults((prev) => ({ ...prev, [res.profile_id]: res }));
    },
    onError: (err: Error) => setNotice(`Probe error: ${err.message}`),
  });

  const saveSettingsMut = useMutation({
    mutationFn: api.updateSettings,
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["settings"] });
      qc.invalidateQueries({ queryKey: ["status"] });
      qc.invalidateQueries({ queryKey: ["auth-status"] });
      setAuthNewPass("");
      setNotice("Settings saved.");
    },
    onError: (err: Error) => setNotice(`Settings error: ${err.message}`),
  });

  function handleCreateProfile(e: FormEvent) {
    e.preventDefault();
    const transport_config =
      pTransportKind === "webdav"
        ? {
            kind: "webdav",
            base_url: pWebDavUrl,
            username: pWebDavUser || null,
            password: pWebDavPass || null,
          }
        : {
            kind: "sftp",
            host: pSftpHost,
            port: Number(pSftpPort) || 22,
            username: pSftpUser,
            password: pSftpPass || null,
            private_key_path: pSftpKeyPath || null,
            root_dir: pSftpRoot,
          };

    const source_config =
      pSourceKind === "directory"
        ? {
            kind: "directory",
            remote_root: pDirRoot,
            settle_window_secs: Number(pSettleSecs) || 0,
          }
        : {
            kind: "qbittorrent",
            base_url: pQbitUrl,
            username: pQbitUser,
            password: pQbitPass,
            remote_path_from: pQbitFrom,
            remote_path_to: pQbitTo,
            post_commit_tag: pQbitTag || null,
          };

    const verifier_config =
      pVerifierKind === "size_only"
        ? { kind: "size_only" }
        : {
            kind: "ssh_hash",
            host: pSshHost,
            port: 22,
            username: pSshUser,
            password: pSshPass || null,
            private_key_path: pSshKeyPath || null,
          };

    createProfileMut.mutate({
      name: pName,
      enabled: true,
      source_config,
      transport_config,
      verifier_config,
      staging_dir: pStagingDir,
      destination_dir: pDestDir,
      archive_policy: pArchivePolicy,
      auto_extract: pAutoExtract,
      file_excludes: pExcludes
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean),
    });
  }

  function addSchedule() {
    setSchedules((prev) => [
      ...prev,
      {
        id: crypto.randomUUID(),
        name: "Prime Time Limit",
        days_of_week_mask: 0x7f,
        start_minute: 18 * 60,
        end_minute: 23 * 60,
        max_bytes_per_sec: 20 * 1024 * 1024,
        enabled: true,
      },
    ]);
  }

  async function handleExport() {
    const data = await api.exportSettings();
    const blob = new Blob([JSON.stringify(data, null, 2)], {
      type: "application/json",
    });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = "interseed-backup.json";
    a.click();
    URL.revokeObjectURL(url);
  }

  async function handleImport(file: File) {
    try {
      const text = await file.text();
      const parsed = JSON.parse(text);
      const res = await api.importSettings(parsed);
      qc.invalidateQueries({ queryKey: ["profiles"] });
      qc.invalidateQueries({ queryKey: ["settings"] });
      setNotice(`Imported ${res.imported_profiles} profile(s) from backup.`);
    } catch (err) {
      setNotice(`Import failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  return (
    <div className="space-y-8">
      {notice && (
        <div className="flex items-center justify-between rounded-lg border border-sky-800/70 bg-sky-950/40 px-4 py-2.5 text-xs text-sky-200">
          <span>{notice}</span>
          <button
            onClick={() => setNotice(null)}
            className="text-sky-400 hover:text-sky-200"
          >
            Dismiss
          </button>
        </div>
      )}

      {/* Diagnostics Banner */}
      <section className="grid grid-cols-1 gap-4 md:grid-cols-2">
        <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-4 space-y-2">
          <div className="flex items-center gap-2 text-xs font-semibold uppercase tracking-wider text-slate-400">
            <Wrench className="h-4 w-4 text-sky-400" /> Extraction Tools
          </div>
          <div className="flex flex-wrap gap-3 text-xs font-mono">
            <span
              className={`rounded-md border px-2.5 py-1 ${
                status?.tools.unrar
                  ? "border-emerald-800 bg-emerald-950/60 text-emerald-300"
                  : "border-amber-800 bg-amber-950/60 text-amber-300"
              }`}
            >
              unrar: {status?.tools.unrar ?? "not found"}
            </span>
            <span
              className={`rounded-md border px-2.5 py-1 ${
                status?.tools.seven_zip
                  ? "border-emerald-800 bg-emerald-950/60 text-emerald-300"
                  : "border-amber-800 bg-amber-950/60 text-amber-300"
              }`}
            >
              7zz/7z: {status?.tools.seven_zip ?? "not found"}
            </span>
          </div>
        </div>

        <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-4 space-y-2">
          <div className="flex items-center gap-2 text-xs font-semibold uppercase tracking-wider text-slate-400">
            <HardDrive className="h-4 w-4 text-sky-400" /> Storage & FUSE Guard
          </div>
          {status && status.disks.length > 0 ? (
            <div className="space-y-1.5 text-xs font-mono">
              {status.disks.map((d) => (
                <div key={d.profile_id} className="flex items-center justify-between gap-2">
                  <span className="truncate text-slate-300">
                    {d.profile_name}
                    {d.staging_is_fuse && (
                      <span className="ml-1.5 rounded bg-amber-950 px-1.5 py-0.5 text-[10px] text-amber-300">
                        FUSE STAGING!
                      </span>
                    )}
                  </span>
                  <span className="shrink-0 text-slate-400">
                    stage: {formatBytes(d.staging_available_bytes)} · dest:{" "}
                    {formatBytes(d.destination_available_bytes)}
                  </span>
                </div>
              ))}
            </div>
          ) : (
            <p className="text-xs text-slate-500">Add a profile to inspect staging & destination mounts.</p>
          )}
        </div>
      </section>

      {/* Profiles Section */}
      <section className="space-y-4">
        <div className="flex items-center justify-between">
          <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-300">
            Sync Profiles ({profiles.length})
          </h2>
          <button
            onClick={() => setShowWizard((v) => !v)}
            className="inline-flex items-center gap-1.5 rounded-lg bg-sky-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-sky-500"
          >
            <Plus className="h-4 w-4" /> Add Profile
          </button>
        </div>

        {showWizard && (
          <form
            onSubmit={handleCreateProfile}
            className="space-y-4 rounded-xl border border-slate-800 bg-slate-900/90 p-5"
          >
            <h3 className="text-sm font-semibold text-slate-100">New Sync Profile Wizard</h3>
            <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
              <div>
                <label className="mb-1 block text-xs text-slate-400">Profile Name</label>
                <input
                  required
                  value={pName}
                  onChange={(e) => setPName(e.target.value)}
                  placeholder="Ultra.cc TV"
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                />
              </div>
              <div>
                <label className="mb-1 block text-xs text-slate-400">Transport</label>
                <select
                  value={pTransportKind}
                  onChange={(e) => setPTransportKind(e.target.value as "webdav" | "sftp")}
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                >
                  <option value="webdav">WebDAV / HTTPS (Multi-Range)</option>
                  <option value="sftp">Native SFTP (Pooled Pipelined)</option>
                </select>
              </div>
              <div>
                <label className="mb-1 block text-xs text-slate-400">Source Discovery</label>
                <select
                  value={pSourceKind}
                  onChange={(e) =>
                    setPSourceKind(e.target.value as "directory" | "qbittorrent")
                  }
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                >
                  <option value="directory">Remote Directory Scan</option>
                  <option value="qbittorrent">qBittorrent Web API v2</option>
                </select>
              </div>
            </div>

            {pTransportKind === "webdav" ? (
              <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
                <div>
                  <label className="mb-1 block text-xs text-slate-400">WebDAV Base URL</label>
                  <input
                    required
                    value={pWebDavUrl}
                    onChange={(e) => setPWebDavUrl(e.target.value)}
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono"
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs text-slate-400">Username</label>
                  <input
                    value={pWebDavUser}
                    onChange={(e) => setPWebDavUser(e.target.value)}
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs text-slate-400">Password</label>
                  <input
                    type="password"
                    value={pWebDavPass}
                    onChange={(e) => setPWebDavPass(e.target.value)}
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                  />
                </div>
              </div>
            ) : (
              <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
                <div>
                  <label className="mb-1 block text-xs text-slate-400">SFTP Host</label>
                  <input
                    required
                    value={pSftpHost}
                    onChange={(e) => setPSftpHost(e.target.value)}
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono"
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs text-slate-400">Port / Username</label>
                  <div className="flex gap-2">
                    <input
                      type="number"
                      value={pSftpPort}
                      onChange={(e) => setPSftpPort(Number(e.target.value))}
                      className="w-20 rounded-lg border border-slate-700 bg-slate-950 px-2 py-1.5 text-sm"
                    />
                    <input
                      required
                      placeholder="username"
                      value={pSftpUser}
                      onChange={(e) => setPSftpUser(e.target.value)}
                      className="flex-1 rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                    />
                  </div>
                </div>
                <div>
                  <label className="mb-1 block text-xs text-slate-400">Password (or Key Path below)</label>
                  <input
                    type="password"
                    value={pSftpPass}
                    onChange={(e) => setPSftpPass(e.target.value)}
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs text-slate-400">Private Key Path</label>
                  <input
                    value={pSftpKeyPath}
                    onChange={(e) => setPSftpKeyPath(e.target.value)}
                    placeholder="/config/id_ed25519"
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono"
                  />
                </div>
                <div className="md:col-span-2">
                  <label className="mb-1 block text-xs text-slate-400">SFTP Root Dir</label>
                  <input
                    value={pSftpRoot}
                    onChange={(e) => setPSftpRoot(e.target.value)}
                    placeholder="/home/user/downloads"
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono"
                  />
                </div>
              </div>
            )}

            {pSourceKind === "directory" ? (
              <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                <div>
                  <label className="mb-1 block text-xs text-slate-400">Remote Root Directory</label>
                  <input
                    value={pDirRoot}
                    onChange={(e) => setPDirRoot(e.target.value)}
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono"
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs text-slate-400">Settle Window (seconds)</label>
                  <input
                    type="number"
                    min={0}
                    value={pSettleSecs}
                    onChange={(e) => setPSettleSecs(Number(e.target.value))}
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                  />
                </div>
              </div>
            ) : (
              <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
                <div>
                  <label className="mb-1 block text-xs text-slate-400">qBittorrent URL</label>
                  <input
                    required
                    value={pQbitUrl}
                    onChange={(e) => setPQbitUrl(e.target.value)}
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono"
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs text-slate-400">qBit Username</label>
                  <input
                    required
                    value={pQbitUser}
                    onChange={(e) => setPQbitUser(e.target.value)}
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs text-slate-400">qBit Password</label>
                  <input
                    type="password"
                    value={pQbitPass}
                    onChange={(e) => setPQbitPass(e.target.value)}
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs text-slate-400">Path Map From (qBit)</label>
                  <input
                    required
                    value={pQbitFrom}
                    onChange={(e) => setPQbitFrom(e.target.value)}
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono"
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs text-slate-400">Path Map To (Transport)</label>
                  <input
                    required
                    value={pQbitTo}
                    onChange={(e) => setPQbitTo(e.target.value)}
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono"
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs text-slate-400">Post-Commit Tag</label>
                  <input
                    value={pQbitTag}
                    onChange={(e) => setPQbitTag(e.target.value)}
                    className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono"
                  />
                </div>
              </div>
            )}

            <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
              <div>
                <label className="mb-1 block text-xs text-slate-400">Integrity Verifier</label>
                <select
                  value={pVerifierKind}
                  onChange={(e) =>
                    setPVerifierKind(e.target.value as "size_only" | "ssh_hash")
                  }
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                >
                  <option value="size_only">Chunk Ledger + Size Check</option>
                  <option value="ssh_hash">Remote SSH Hash (b3sum/xxhsum/sha256)</option>
                </select>
              </div>
              <div>
                <label className="mb-1 block text-xs text-slate-400">Local Staging Dir</label>
                <input
                  required
                  value={pStagingDir}
                  onChange={(e) => setPStagingDir(e.target.value)}
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono"
                />
              </div>
              <div>
                <label className="mb-1 block text-xs text-slate-400">Local Destination Dir</label>
                <input
                  required
                  value={pDestDir}
                  onChange={(e) => setPDestDir(e.target.value)}
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono"
                />
              </div>
            </div>

            {pVerifierKind === "ssh_hash" && (
              <div className="grid grid-cols-1 gap-3 md:grid-cols-4">
                <input
                  required
                  placeholder="SSH Host"
                  value={pSshHost}
                  onChange={(e) => setPSshHost(e.target.value)}
                  className="rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono"
                />
                <input
                  required
                  placeholder="SSH Username"
                  value={pSshUser}
                  onChange={(e) => setPSshUser(e.target.value)}
                  className="rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                />
                <input
                  type="password"
                  placeholder="SSH Password"
                  value={pSshPass}
                  onChange={(e) => setPSshPass(e.target.value)}
                  className="rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                />
                <input
                  placeholder="or Private Key Path"
                  value={pSshKeyPath}
                  onChange={(e) => setPSshKeyPath(e.target.value)}
                  className="rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono"
                />
              </div>
            )}

            <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
              <div>
                <label className="mb-1 block text-xs text-slate-400">Archive Retention</label>
                <select
                  value={pArchivePolicy}
                  onChange={(e) =>
                    setPArchivePolicy(e.target.value as ArchiveRetentionPolicy)
                  }
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                >
                  <option value="keep_archives">Keep Archives (default)</option>
                  <option value="discard_archives">Discard Archives After Extract</option>
                </select>
              </div>
              <div>
                <label className="mb-1 block text-xs text-slate-400">
                  File Excludes (comma-separated globs)
                </label>
                <input
                  value={pExcludes}
                  onChange={(e) => setPExcludes(e.target.value)}
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm font-mono"
                />
              </div>
              <div className="flex items-end pb-1">
                <label className="inline-flex items-center gap-2 text-sm text-slate-200">
                  <input
                    type="checkbox"
                    checked={pAutoExtract}
                    onChange={(e) => setPAutoExtract(e.target.checked)}
                    className="rounded border-slate-700"
                  />
                  Auto-extract archives in staging
                </label>
              </div>
            </div>

            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setShowWizard(false)}
                className="rounded-lg border border-slate-700 px-3 py-1.5 text-sm text-slate-300"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={createProfileMut.isPending}
                className="rounded-lg bg-sky-600 px-4 py-1.5 text-sm font-medium text-white hover:bg-sky-500"
              >
                Create Profile
              </button>
            </div>
          </form>
        )}

        <div className="space-y-3">
          {profiles.map((p) => {
            const probe = testResults[p.id];
            return (
              <div
                key={p.id}
                className="rounded-xl border border-slate-800 bg-slate-900/70 p-4 space-y-2.5"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <div className="flex items-center gap-2">
                      <span className="font-semibold text-slate-100">{p.name}</span>
                      <span className="rounded bg-slate-800 px-2 py-0.5 text-[11px] font-mono text-sky-300">
                        {String(p.transport_config.kind ?? "unknown")}
                      </span>
                      <span className="rounded bg-slate-800 px-2 py-0.5 text-[11px] font-mono text-slate-300">
                        {String(p.source_config.kind ?? "unknown")}
                      </span>
                      <span className="rounded bg-slate-800 px-2 py-0.5 text-[11px] font-mono text-slate-400">
                        {String(p.verifier_config.kind ?? "size_only")}
                      </span>
                    </div>
                    <p className="mt-1 text-xs font-mono text-slate-400">
                      staging: {p.staging_dir} → dest: {p.destination_dir}
                    </p>
                  </div>
                  <div className="flex items-center gap-2">
                    <button
                      onClick={() => testProfileMut.mutate(p.id)}
                      disabled={testProfileMut.isPending}
                      className="inline-flex items-center gap-1.5 rounded-lg border border-sky-700 bg-sky-950/60 px-3 py-1.5 text-xs font-medium text-sky-300 hover:bg-sky-900/60"
                    >
                      <Wifi className="h-3.5 w-3.5" /> Test Connection & Probe
                    </button>
                    <button
                      onClick={() => deleteProfileMut.mutate(p.id)}
                      className="rounded-lg border border-rose-900 bg-rose-950/40 p-1.5 text-rose-400 hover:bg-rose-900/50"
                      title="Delete Profile"
                    >
                      <Trash2 className="h-4 w-4" />
                    </button>
                  </div>
                </div>

                {probe && (
                  <div className="rounded-lg border border-slate-800 bg-slate-950/80 p-3 text-xs font-mono space-y-1">
                    <div className="flex flex-wrap items-center gap-3">
                      <span
                        className={`inline-flex items-center gap-1 ${
                          probe.transport_ok ? "text-emerald-400" : "text-rose-400"
                        }`}
                      >
                        {probe.transport_ok ? (
                          <CheckCircle2 className="h-3.5 w-3.5" />
                        ) : (
                          <AlertTriangle className="h-3.5 w-3.5" />
                        )}
                        Transport: {probe.transport_ok ? "OK" : probe.transport_error}
                      </span>
                      {probe.probe && (
                        <>
                          <span className="text-slate-300">
                            206 Range: {probe.probe.supports_range ? "Yes" : "No"}
                          </span>
                          <span className="text-slate-300">
                            Latency: {probe.probe.latency_ms}ms
                          </span>
                        </>
                      )}
                      {probe.ssh_hasher_detected && (
                        <span className="text-emerald-400">
                          SSH Hasher: {probe.ssh_hasher_detected}
                        </span>
                      )}
                      {probe.ssh_hasher_error && (
                        <span className="text-rose-400">
                          SSH Hasher: {probe.ssh_hasher_error}
                        </span>
                      )}
                      {probe.staging_is_fuse && (
                        <span className="text-amber-400">⚠ Staging is FUSE</span>
                      )}
                    </div>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </section>

      {/* Global Concurrency & Bandwidth Scheduler */}
      <section className="rounded-xl border border-slate-800 bg-slate-900/70 p-5 space-y-4">
        <div className="flex items-center justify-between">
          <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-300">
            Global Concurrency & Bandwidth Scheduler
          </h2>
          <button
            onClick={addSchedule}
            className="inline-flex items-center gap-1 rounded-lg border border-slate-700 bg-slate-800 px-2.5 py-1 text-xs text-slate-200 hover:bg-slate-700"
          >
            <Plus className="h-3.5 w-3.5" /> Add Schedule Window
          </button>
        </div>

        <div className="grid grid-cols-1 gap-4 md:grid-cols-3">
          <div>
            <label className="mb-1 block text-xs text-slate-400">
              Global Stream Cap (Hard Ceiling)
            </label>
            <input
              type="number"
              min={1}
              max={64}
              value={maxStreams}
              onChange={(e) => setMaxStreams(Number(e.target.value))}
              className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
            />
          </div>
          <div>
            <label className="mb-1 block text-xs text-slate-400">
              Default Rate Limit (MiB/s, 0 = Unlimited)
            </label>
            <input
              type="number"
              min={0}
              value={defaultBwMbps}
              onChange={(e) => setDefaultBwMbps(Number(e.target.value))}
              className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
            />
          </div>
          <div>
            <label className="mb-1 block text-xs text-slate-400">
              Discovery Poll Interval (seconds)
            </label>
            <input
              type="number"
              min={5}
              value={pollSecs}
              onChange={(e) => setPollSecs(Number(e.target.value))}
              className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
            />
          </div>
        </div>

        {schedules.length > 0 && (
          <div className="space-y-2">
            {schedules.map((s, idx) => (
              <div
                key={s.id}
                className="flex flex-wrap items-center gap-3 rounded-lg border border-slate-800 bg-slate-950/70 p-3 text-xs"
              >
                <input
                  value={s.name}
                  onChange={(e) => {
                    const copy = [...schedules];
                    copy[idx] = { ...s, name: e.target.value };
                    setSchedules(copy);
                  }}
                  className="w-36 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-slate-100"
                />
                <div className="flex gap-1">
                  {DAY_LABELS.map((day, bit) => {
                    const active = (s.days_of_week_mask & (1 << bit)) !== 0;
                    return (
                      <button
                        type="button"
                        key={day}
                        onClick={() => {
                          const copy = [...schedules];
                          copy[idx] = {
                            ...s,
                            days_of_week_mask: s.days_of_week_mask ^ (1 << bit),
                          };
                          setSchedules(copy);
                        }}
                        className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                          active
                            ? "bg-sky-600 text-white"
                            : "bg-slate-800 text-slate-400"
                        }`}
                      >
                        {day}
                      </button>
                    );
                  })}
                </div>
                <input
                  type="time"
                  value={formatMinutes(s.start_minute)}
                  onChange={(e) => {
                    const copy = [...schedules];
                    copy[idx] = {
                      ...s,
                      start_minute: parseTimeToMinutes(e.target.value),
                    };
                    setSchedules(copy);
                  }}
                  className="rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono"
                />
                <span className="text-slate-500">to</span>
                <input
                  type="time"
                  value={formatMinutes(s.end_minute)}
                  onChange={(e) => {
                    const copy = [...schedules];
                    copy[idx] = {
                      ...s,
                      end_minute: parseTimeToMinutes(e.target.value),
                    };
                    setSchedules(copy);
                  }}
                  className="rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono"
                />
                <input
                  type="number"
                  min={0}
                  value={Math.round(s.max_bytes_per_sec / (1024 * 1024))}
                  onChange={(e) => {
                    const copy = [...schedules];
                    copy[idx] = {
                      ...s,
                      max_bytes_per_sec: Number(e.target.value) * 1024 * 1024,
                    };
                    setSchedules(copy);
                  }}
                  className="w-20 rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono"
                  title="MiB/s"
                />
                <span className="text-slate-400">
                  MiB/s ({formatRate(s.max_bytes_per_sec)})
                </span>
                <button
                  onClick={() =>
                    setSchedules(schedules.filter((x) => x.id !== s.id))
                  }
                  className="ml-auto text-rose-400 hover:text-rose-300"
                >
                  <Trash2 className="h-4 w-4" />
                </button>
              </div>
            ))}
          </div>
        )}

        <div className="flex justify-end">
          <button
            onClick={() =>
              saveSettingsMut.mutate({
                global: {
                  max_global_streams: maxStreams,
                  default_bandwidth_limit_bytes_per_sec:
                    defaultBwMbps * 1024 * 1024,
                  poll_interval_secs: pollSecs,
                  default_rule_action: settings?.global.default_rule_action ?? {
                    kind: "manual",
                  },
                },
                bandwidth_schedules: schedules,
              })
            }
            className="rounded-lg bg-sky-600 px-4 py-1.5 text-sm font-medium text-white hover:bg-sky-500"
          >
            Save Concurrency & Schedules
          </button>
        </div>
      </section>

      {/* Security & Backup */}
      <section className="grid grid-cols-1 gap-6 md:grid-cols-2">
        <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-5 space-y-4">
          <div className="flex items-center gap-2 text-sm font-semibold uppercase tracking-wider text-slate-300">
            <Shield className="h-4 w-4 text-sky-400" /> UI Authentication (*arr-style)
          </div>

          <div className="space-y-3">
            <div>
              <label className="mb-1 block text-xs text-slate-400">Auth Mode</label>
              <select
                value={authMode}
                onChange={(e) => setAuthMode(e.target.value as AuthMode)}
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
              >
                <option value="none">None (Trusted LAN / Reverse Proxy)</option>
                <option value="forms">Forms Login (Argon2id + API Key)</option>
              </select>
            </div>
            <div className="grid grid-cols-2 gap-2">
              <div>
                <label className="mb-1 block text-xs text-slate-400">Username</label>
                <input
                  value={authUser}
                  onChange={(e) => setAuthUser(e.target.value)}
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                />
              </div>
              <div>
                <label className="mb-1 block text-xs text-slate-400">
                  New Password {settings?.auth.has_password ? "(leave blank to keep)" : ""}
                </label>
                <input
                  type="password"
                  value={authNewPass}
                  onChange={(e) => setAuthNewPass(e.target.value)}
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm"
                />
              </div>
            </div>

            {settings?.auth.api_key && (
              <div className="rounded-lg border border-slate-800 bg-slate-950 p-2.5 text-xs">
                <div className="flex items-center justify-between text-slate-400">
                  <span className="inline-flex items-center gap-1">
                    <KeyRound className="h-3.5 w-3.5" /> API Key (X-Api-Key)
                  </span>
                  <button
                    onClick={() =>
                      saveSettingsMut.mutate({
                        auth: { mode: authMode, rotate_api_key: true },
                      })
                    }
                    className="inline-flex items-center gap-1 text-sky-400 hover:text-sky-300"
                  >
                    <RefreshCw className="h-3 w-3" /> Rotate
                  </button>
                </div>
                <p className="mt-1 truncate font-mono text-slate-200">
                  {settings.auth.api_key}
                </p>
              </div>
            )}

            <button
              onClick={() =>
                saveSettingsMut.mutate({
                  auth: {
                    mode: authMode,
                    username: authUser,
                    new_password: authNewPass || undefined,
                  },
                })
              }
              className="rounded-lg bg-sky-600 px-4 py-1.5 text-sm font-medium text-white hover:bg-sky-500"
            >
              Update Auth Settings
            </button>
          </div>
        </div>

        <div className="rounded-xl border border-slate-800 bg-slate-900/70 p-5 space-y-4">
          <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-300">
            Config Backup (JSON Export / Import)
          </h2>
          <p className="text-xs text-slate-400">
            Export global settings, bandwidth schedules, profiles, and auto-queue rules as
            JSON. Passwords and SSH keys are automatically redacted on export.
          </p>
          <div className="flex flex-wrap gap-3">
            <button
              onClick={handleExport}
              className="inline-flex items-center gap-2 rounded-lg border border-slate-700 bg-slate-800 px-3.5 py-2 text-sm text-slate-100 hover:bg-slate-700"
            >
              <Download className="h-4 w-4" /> Export JSON
            </button>
            <label className="inline-flex cursor-pointer items-center gap-2 rounded-lg border border-sky-700 bg-sky-950/60 px-3.5 py-2 text-sm text-sky-200 hover:bg-sky-900/60">
              <Upload className="h-4 w-4" /> Import JSON
              <input
                type="file"
                accept="application/json"
                className="hidden"
                onChange={(e) => {
                  const f = e.target.files?.[0];
                  if (f) handleImport(f);
                }}
              />
            </label>
          </div>
        </div>
      </section>
    </div>
  );
}
