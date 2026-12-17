import { useEffect, useState, type FormEvent } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  Archive,
  ArrowUp,
  Check,
  CheckCircle2,
  Copy,
  Download,
  Folder,
  FolderOpen,
  FolderSearch,
  Globe,
  HardDrive,
  KeyRound,
  Pencil,
  Plus,
  RefreshCw,
  Shield,
  ShieldCheck,
  Tag,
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
  Profile,
  ProfileTestResponse,
  StatusResponse,
} from "../api/types";
import {
  Button,
  Card,
  Field,
  FormSection,
  Input,
  SectionHeader,
  Select,
} from "../components/ui/primitives";
import {
  formatBytes,
  formatMinutes,
  formatRate,
  parseTimeToMinutes,
} from "../lib/format";

export type SettingsSection =
  | "profiles"
  | "bandwidth"
  | "security"
  | "diagnostics";

export const SETTINGS_SECTIONS: {
  id: SettingsSection;
  label: string;
  description: string;
}[] = [
  {
    id: "profiles",
    label: "Sync Profiles",
    description: "Remote transports, source discovery, and local staging paths",
  },
  {
    id: "bandwidth",
    label: "Bandwidth & Limits",
    description: "Global stream cap, poll interval, and rate schedule windows",
  },
  {
    id: "security",
    label: "Security & Backup",
    description: "Web UI authentication, API key, and JSON config export/import",
  },
  {
    id: "diagnostics",
    label: "Diagnostics",
    description: "Host extraction binaries and staging/destination mount health",
  },
];

interface SettingsViewProps {
  status: StatusResponse | undefined;
  section: SettingsSection;
  onSelectSection: (section: SettingsSection) => void;
}

const DAY_LABELS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

export function SettingsView({
  status,
  section,
  onSelectSection,
}: SettingsViewProps) {
  const qc = useQueryClient();
  const [notice, setNotice] = useState<string | null>(null);
  const [testResults, setTestResults] = useState<Record<string, ProfileTestResponse>>({});
  const [copiedKey, setCopiedKey] = useState(false);

  // Profile Wizard state (shared for create & edit)
  const [showWizard, setShowWizard] = useState(false);
  const [editingProfileId, setEditingProfileId] = useState<string | null>(null);
  const [showDirPicker, setShowDirPicker] = useState(false);
  const [pickerPath, setPickerPath] = useState("");
  const [pName, setPName] = useState("");
  const [pEnabled, setPEnabled] = useState(true);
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

  const { data: profiles = [] } = useQuery({
    queryKey: ["profiles"],
    queryFn: api.getProfiles,
  });
  const { data: settings } = useQuery({
    queryKey: ["settings"],
    queryFn: api.getSettings,
  });

  const {
    data: pickerData,
    isLoading: pickerLoading,
    error: pickerError,
  } = useQuery({
    queryKey: ["profile-dir-picker", editingProfileId, pickerPath],
    queryFn: () => api.browseProfile(editingProfileId!, pickerPath),
    enabled: Boolean(showDirPicker && editingProfileId),
    retry: false,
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

  function resetProfileForm() {
    setEditingProfileId(null);
    setShowDirPicker(false);
    setPickerPath("");
    setPName("");
    setPEnabled(true);
    setPTransportKind("webdav");
    setPWebDavUrl("https://");
    setPWebDavUser("");
    setPWebDavPass("");
    setPSftpHost("");
    setPSftpPort(22);
    setPSftpUser("");
    setPSftpPass("");
    setPSftpKeyPath("");
    setPSftpRoot("");
    setPSourceKind("directory");
    setPDirRoot("/");
    setPSettleSecs(30);
    setPQbitUrl("https://");
    setPQbitUser("");
    setPQbitPass("");
    setPQbitFrom("/home/user/downloads");
    setPQbitTo("downloads");
    setPQbitTag("interseed-synced");
    setPVerifierKind("size_only");
    setPSshHost("");
    setPSshUser("");
    setPSshPass("");
    setPSshKeyPath("");
    setPStagingDir("/mnt/staging/interseed");
    setPDestDir("/mnt/media/downloads");
    setPArchivePolicy("keep_archives");
    setPAutoExtract(true);
    setPExcludes("**/Sample/**, *.exe, *.url");
  }

  function openCreateProfile() {
    resetProfileForm();
    setShowWizard(true);
  }

  function openEditProfile(p: Profile) {
    resetProfileForm();
    setEditingProfileId(p.id);
    setPName(p.name);
    setPEnabled(p.enabled);

    const tc = p.transport_config;
    if (tc.kind === "sftp") {
      setPTransportKind("sftp");
      setPSftpHost(String(tc.host ?? ""));
      setPSftpPort(Number(tc.port ?? 22));
      setPSftpUser(String(tc.username ?? ""));
      setPSftpKeyPath(String(tc.private_key_path ?? ""));
      setPSftpRoot(String(tc.root_dir ?? ""));
    } else {
      setPTransportKind("webdav");
      setPWebDavUrl(String(tc.base_url ?? "https://"));
      setPWebDavUser(String(tc.username ?? ""));
    }

    const sc = p.source_config;
    if (sc.kind === "qbittorrent") {
      setPSourceKind("qbittorrent");
      setPQbitUrl(String(sc.base_url ?? "https://"));
      setPQbitUser(String(sc.username ?? ""));
      setPQbitFrom(String(sc.remote_path_from ?? ""));
      setPQbitTo(String(sc.remote_path_to ?? ""));
      setPQbitTag(String(sc.post_commit_tag ?? ""));
    } else {
      setPSourceKind("directory");
      setPDirRoot(String(sc.remote_root ?? "/"));
      setPSettleSecs(Number(sc.settle_window_secs ?? 30));
    }

    const vc = p.verifier_config;
    if (vc.kind === "ssh_hash") {
      setPVerifierKind("ssh_hash");
      setPSshHost(String(vc.host ?? ""));
      setPSshUser(String(vc.username ?? ""));
      setPSshKeyPath(String(vc.private_key_path ?? ""));
    } else {
      setPVerifierKind("size_only");
    }

    setPStagingDir(p.staging_dir);
    setPDestDir(p.destination_dir);
    setPArchivePolicy(p.archive_policy);
    setPAutoExtract(p.auto_extract);
    setPExcludes(p.file_excludes.join(", "));
    setShowWizard(true);
    window.scrollTo({ top: 0, behavior: "smooth" });
  }

  const createProfileMut = useMutation({
    mutationFn: api.createProfile,
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["profiles"] });
      qc.invalidateQueries({ queryKey: ["status"] });
      setShowWizard(false);
      resetProfileForm();
      setNotice("Profile created (credentials encrypted at rest in SQLite).");
    },
    onError: (err: Error) => setNotice(`Error: ${err.message}`),
  });

  const updateProfileMut = useMutation({
    mutationFn: ({ id, payload }: { id: string; payload: Record<string, unknown> }) =>
      api.updateProfile(id, payload),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["profiles"] });
      qc.invalidateQueries({ queryKey: ["items"] });
      qc.invalidateQueries({ queryKey: ["status"] });
      setShowWizard(false);
      resetProfileForm();
      setNotice("Profile updated.");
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

  function handleSaveProfile(e: FormEvent) {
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

    const payload = {
      name: pName,
      enabled: pEnabled,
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
    };

    if (editingProfileId) {
      updateProfileMut.mutate({ id: editingProfileId, payload });
    } else {
      createProfileMut.mutate(payload);
    }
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

  async function handleCopyApiKey(key: string) {
    try {
      await navigator.clipboard.writeText(key);
      setCopiedKey(true);
      setTimeout(() => setCopiedKey(false), 1800);
    } catch {
      setNotice("Could not copy API key to clipboard.");
    }
  }

  return (
    <div className="mx-auto max-w-4xl space-y-6">
      {/* Mobile / narrow-viewport subpage switcher */}
      <div className="flex flex-wrap gap-1.5 md:hidden">
        {SETTINGS_SECTIONS.map((s) => (
          <button
            key={s.id}
            type="button"
            onClick={() => onSelectSection(s.id)}
            className={`rounded-md border px-2.5 py-1 text-xs font-medium transition-colors ${
              section === s.id
                ? "border-accent/40 bg-accent/12 text-accent-bright"
                : "border-border-subtle bg-surface text-ink-muted hover:text-ink"
            }`}
          >
            {s.label}
          </button>
        ))}
      </div>

      {notice && (
        <div className="flex items-center justify-between rounded-md border border-accent/40 bg-accent/10 px-4 py-2.5 text-xs text-accent-bright">
          <span>{notice}</span>
          <button
            onClick={() => setNotice(null)}
            className="text-ink-muted hover:text-ink"
          >
            Dismiss
          </button>
        </div>
      )}

      {/* Diagnostics Subpage */}
      {section === "diagnostics" && (
        <section className="space-y-4">
          <SectionHeader
            title="System & Diagnostics"
            description="Verify host extraction binaries and inspect disk availability and FUSE mount status for each profile."
          />
          <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
            <Card className="p-5 space-y-3">
              <div className="space-y-1">
                <div className="flex items-center gap-2 text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  <Wrench className="h-3.5 w-3.5 text-accent-bright" /> Extraction Tools
                </div>
                <p className="text-xs text-ink-dim">
                  Host binaries used for auto-extracting RAR and 7z archives in staging.
                </p>
              </div>
              <div className="flex flex-wrap gap-2.5 text-xs font-mono">
                <span
                  className={`rounded-md border px-2.5 py-1 ${
                    status?.tools.unrar
                      ? "border-ok/40 bg-ok/12 text-ok-ink"
                      : "border-warn/40 bg-warn/12 text-warn-ink"
                  }`}
                >
                  unrar: {status?.tools.unrar ?? "not found"}
                </span>
                <span
                  className={`rounded-md border px-2.5 py-1 ${
                    status?.tools.seven_zip
                      ? "border-ok/40 bg-ok/12 text-ok-ink"
                      : "border-warn/40 bg-warn/12 text-warn-ink"
                  }`}
                >
                  7zz/7z: {status?.tools.seven_zip ?? "not found"}
                </span>
              </div>
            </Card>

            <Card className="p-5 space-y-3">
              <div className="space-y-1">
                <div className="flex items-center gap-2 text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  <HardDrive className="h-3.5 w-3.5 text-accent-bright" /> Storage & FUSE Guard
                </div>
                <p className="text-xs text-ink-dim">
                  Free space per profile. FUSE staging mounts are flagged because they slow
                  multi-stream writes.
                </p>
              </div>
              {status && status.disks.length > 0 ? (
                <div className="space-y-1.5 text-xs font-mono">
                  {status.disks.map((d) => (
                    <div key={d.profile_id} className="flex items-center justify-between gap-2">
                      <span className="truncate text-ink">
                        {d.profile_name}
                        {d.staging_is_fuse && (
                          <span className="ml-1.5 rounded border border-warn/40 bg-warn/15 px-1.5 py-0.5 text-[10px] text-warn-ink">
                            FUSE STAGING
                          </span>
                        )}
                      </span>
                      <span className="shrink-0 text-ink-muted">
                        stage: {formatBytes(d.staging_available_bytes)} · dest:{" "}
                        {formatBytes(d.destination_available_bytes)}
                      </span>
                    </div>
                  ))}
                </div>
              ) : (
                <p className="text-xs text-ink-dim">
                  Add a profile to inspect staging & destination mounts.
                </p>
              )}
            </Card>
          </div>
        </section>
      )}

      {/* Profiles Subpage */}
      {section === "profiles" && (
      <section className="space-y-4">
        <SectionHeader
          title={`Sync Profiles (${profiles.length})`}
          description="Each profile connects a remote seedbox transport and discovery source to local staging and destination paths."
          right={
            <Button
              variant="primary"
              size="sm"
              onClick={() => {
                if (showWizard && !editingProfileId) {
                  setShowWizard(false);
                } else {
                  openCreateProfile();
                }
              }}
            >
              <Plus className="h-3.5 w-3.5" />{" "}
              {showWizard && !editingProfileId ? "Close Form" : "Add Profile"}
            </Button>
          }
        />

        {showWizard && (
          <Card className="p-6">
            <form onSubmit={handleSaveProfile} className="space-y-6">
              <div className="space-y-1 border-b border-border-subtle pb-4">
                <h3 className="text-base font-semibold text-ink">
                  {editingProfileId ? `Edit Sync Profile` : "New Sync Profile"}
                </h3>
                <p className="text-xs text-ink-muted">
                  {editingProfileId
                    ? "Update transport, discovery, storage, or post-processing settings. Leave password fields blank to keep existing saved credentials."
                    : "Configure how interseed discovers remote items, downloads them over multiple streams, verifies integrity, and commits them locally."}
                </p>
              </div>

              {/* 1. Identity */}
              <FormSection
                title="1. Profile Identity"
                description="A recognizable name for this seedbox or library pipeline."
                icon={<Tag className="h-3.5 w-3.5 text-accent-bright" />}
              >
                <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 items-start">
                  <Field
                    label="Profile Name"
                    hint="Shown in Activity, Remote Explorer, and Auto-Queue Rules."
                  >
                    <Input
                      required
                      value={pName}
                      onChange={(e) => setPName(e.target.value)}
                      placeholder="e.g. Ultra.cc TV"
                    />
                  </Field>
                  <div className="rounded-md border border-border-subtle bg-canvas/60 p-3.5 sm:mt-5">
                    <label className="flex cursor-pointer items-start gap-3">
                      <input
                        type="checkbox"
                        checked={pEnabled}
                        onChange={(e) => setPEnabled(e.target.checked)}
                        className="mt-0.5 h-4 w-4 accent-accent"
                      />
                      <span className="space-y-0.5">
                        <span className="block text-xs font-medium text-ink">
                          Profile enabled
                        </span>
                        <span className="block text-[11px] text-ink-muted">
                          Disabled profiles are skipped during scheduled polling.
                        </span>
                      </span>
                    </label>
                  </div>
                </div>
              </FormSection>

              {/* 2. Remote Transport */}
              <FormSection
                title="2. Remote Transport"
                description="How file bytes are transferred from your remote server to local staging."
                icon={<Globe className="h-3.5 w-3.5 text-accent-bright" />}
              >
                <div className="max-w-md">
                  <Field
                    label="Transport Protocol"
                    hint={
                      pTransportKind === "webdav"
                        ? "Uses parallel HTTP Range requests — fastest when your seedbox exposes HTTPS/WebDAV."
                        : "Uses pooled pipelined SFTP connections over SSH — ideal when WebDAV is unavailable."
                    }
                  >
                    <Select
                      className="w-full"
                      value={pTransportKind}
                      onChange={(e) =>
                        setPTransportKind(e.target.value as "webdav" | "sftp")
                      }
                    >
                      <option value="webdav">WebDAV / HTTPS (Multi-Range)</option>
                      <option value="sftp">Native SFTP (Pooled Pipelined)</option>
                    </Select>
                  </Field>
                </div>

                {pTransportKind === "webdav" ? (
                  <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                    <Field
                      label="WebDAV Base URL"
                      hint="Root HTTPS endpoint of your WebDAV share (e.g. https://user.seedbox.tld/files)."
                      className="sm:col-span-2"
                    >
                      <Input
                        required
                        className="font-mono"
                        value={pWebDavUrl}
                        onChange={(e) => setPWebDavUrl(e.target.value)}
                        placeholder="https://user.seedbox.tld/files"
                      />
                    </Field>
                    <Field
                      label="Username"
                      optional
                      hint="HTTP Basic authentication username, if your endpoint requires login."
                    >
                      <Input
                        value={pWebDavUser}
                        onChange={(e) => setPWebDavUser(e.target.value)}
                        autoComplete="username"
                      />
                    </Field>
                    <Field
                      label="Password"
                      optional
                      hint={
                        editingProfileId
                          ? "Leave blank to keep the existing saved password."
                          : "Encrypted at rest in the local SQLite database."
                      }
                    >
                      <Input
                        type="password"
                        value={pWebDavPass}
                        onChange={(e) => setPWebDavPass(e.target.value)}
                        placeholder={editingProfileId ? "•••••••• (unchanged)" : undefined}
                        autoComplete="new-password"
                      />
                    </Field>
                  </div>
                ) : (
                  <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                    <Field
                      label="SFTP Host"
                      hint="Hostname or IP address of the remote SSH server."
                    >
                      <Input
                        required
                        className="font-mono"
                        value={pSftpHost}
                        onChange={(e) => setPSftpHost(e.target.value)}
                        placeholder="box.seedbox.tld"
                      />
                    </Field>
                    <Field label="SSH Port" hint="Usually 22 unless your host uses a custom port.">
                      <Input
                        type="number"
                        min={1}
                        max={65535}
                        className="font-mono"
                        value={pSftpPort}
                        onChange={(e) => setPSftpPort(Number(e.target.value))}
                      />
                    </Field>
                    <Field label="Username" hint="Remote SSH account username.">
                      <Input
                        required
                        value={pSftpUser}
                        onChange={(e) => setPSftpUser(e.target.value)}
                        placeholder="username"
                      />
                    </Field>
                    <Field
                      label="SFTP Root Directory"
                      optional
                      hint="Base remote folder that relative transport paths resolve against."
                    >
                      <Input
                        className="font-mono"
                        value={pSftpRoot}
                        onChange={(e) => setPSftpRoot(e.target.value)}
                        placeholder="/home/user/downloads"
                      />
                    </Field>
                    <Field
                      label="Password"
                      optional
                      hint={
                        editingProfileId
                          ? "Leave blank to keep the existing saved password."
                          : "Leave blank if authenticating with an SSH private key."
                      }
                    >
                      <Input
                        type="password"
                        value={pSftpPass}
                        onChange={(e) => setPSftpPass(e.target.value)}
                        placeholder={editingProfileId ? "•••••••• (unchanged)" : undefined}
                        autoComplete="new-password"
                      />
                    </Field>
                    <Field
                      label="Private Key Path"
                      optional
                      hint="Local path on this host/container to an OpenSSH private key."
                    >
                      <Input
                        className="font-mono"
                        value={pSftpKeyPath}
                        onChange={(e) => setPSftpKeyPath(e.target.value)}
                        placeholder="/config/id_ed25519"
                      />
                    </Field>
                  </div>
                )}
              </FormSection>

              {/* 3. Source Discovery */}
              <FormSection
                title="3. Source Discovery"
                description="How interseed detects new items ready to sync."
                icon={<FolderSearch className="h-3.5 w-3.5 text-accent-bright" />}
              >
                <div className="max-w-md">
                  <Field
                    label="Discovery Mode"
                    hint={
                      pSourceKind === "directory"
                        ? "Polls a remote folder over your configured transport and discovers files/folders directly."
                        : "Queries qBittorrent for completed torrents, preserving category, tags, and tracker metadata for rules."
                    }
                  >
                    <Select
                      className="w-full"
                      value={pSourceKind}
                      onChange={(e) =>
                        setPSourceKind(e.target.value as "directory" | "qbittorrent")
                      }
                    >
                      <option value="directory">Remote Directory Scan</option>
                      <option value="qbittorrent">qBittorrent Web API v2</option>
                    </Select>
                  </Field>
                </div>

                {pSourceKind === "directory" ? (
                  <div className="space-y-4">
                    <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                      <Field
                        label="Remote Root Directory"
                        hint="Each direct file or subfolder inside this folder becomes one syncable item (e.g. downloads/qbittorrent, not downloads)."
                      >
                        <div className="flex gap-2">
                          <Input
                            className="font-mono"
                            value={pDirRoot}
                            onChange={(e) => setPDirRoot(e.target.value)}
                            placeholder="downloads/qbittorrent"
                          />
                          {editingProfileId && (
                            <Button
                              type="button"
                              variant="secondary"
                              size="sm"
                              className="shrink-0"
                              onClick={() => {
                                setPickerPath(pDirRoot.replace(/^\/+|\/+$/g, ""));
                                setShowDirPicker((v) => !v);
                              }}
                            >
                              <FolderOpen className="h-3.5 w-3.5" /> Browse
                            </Button>
                          )}
                        </div>
                      </Field>
                      <Field
                        label="Settle Window (seconds)"
                        hint="Waits until a file's size and timestamp stop changing for this long before queuing, preventing partial grabs. Set to 0 for immediate discovery."
                      >
                        <Input
                          type="number"
                          min={0}
                          value={pSettleSecs}
                          onChange={(e) => setPSettleSecs(Number(e.target.value))}
                        />
                      </Field>
                    </div>

                    {showDirPicker && editingProfileId && (
                      <div className="rounded-md border border-border-strong bg-canvas p-3.5 space-y-3">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex items-center gap-2 text-xs font-mono text-ink">
                            <Button
                              type="button"
                              variant="subtle"
                              size="sm"
                              disabled={!pickerPath}
                              onClick={() => {
                                const parts = pickerPath.split("/").filter(Boolean);
                                parts.pop();
                                setPickerPath(parts.join("/"));
                              }}
                            >
                              <ArrowUp className="h-3 w-3" /> Up
                            </Button>
                            <span className="truncate text-ink-muted">
                              /{pickerPath}
                            </span>
                          </div>
                          <div className="flex items-center gap-2">
                            <Button
                              type="button"
                              variant="primary"
                              size="sm"
                              onClick={() => {
                                setPDirRoot(pickerPath || "/");
                                setShowDirPicker(false);
                              }}
                            >
                              Use This Folder
                            </Button>
                            <Button
                              type="button"
                              variant="subtle"
                              size="sm"
                              onClick={() => setShowDirPicker(false)}
                            >
                              Close
                            </Button>
                          </div>
                        </div>

                        {pickerLoading ? (
                          <p className="text-xs text-ink-dim">Listing folders…</p>
                        ) : pickerError ? (
                          <p className="text-xs text-err-ink">
                            {pickerError instanceof Error
                              ? pickerError.message
                              : String(pickerError)}
                          </p>
                        ) : (
                          <div className="max-h-48 overflow-y-auto rounded border border-border-subtle bg-surface divide-y divide-border-subtle">
                            {(pickerData?.entries ?? []).filter((e) => e.is_dir)
                              .length === 0 ? (
                              <div className="px-3 py-3 text-xs text-ink-dim">
                                No subfolders here (click &ldquo;Use This Folder&rdquo; to
                                watch this path).
                              </div>
                            ) : (
                              (pickerData?.entries ?? [])
                                .filter((e) => e.is_dir)
                                .map((dir) => {
                                  const label =
                                    dir.path.split("/").pop() ?? dir.path;
                                  return (
                                    <button
                                      key={dir.path}
                                      type="button"
                                      onClick={() => setPickerPath(dir.path)}
                                      className="flex w-full items-center gap-2 px-3 py-1.5 text-left text-xs font-mono text-ink hover:bg-elevated"
                                    >
                                      <Folder className="h-3.5 w-3.5 shrink-0 text-accent-bright" />
                                      <span className="truncate">{label}/</span>
                                    </button>
                                  );
                                })
                            )}
                          </div>
                        )}
                      </div>
                    )}
                  </div>
                ) : (
                  <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                    <Field
                      label="qBittorrent Web UI URL"
                      hint="Base URL of your qBittorrent Web UI (without /api/v2)."
                      className="sm:col-span-2"
                    >
                      <Input
                        required
                        className="font-mono"
                        value={pQbitUrl}
                        onChange={(e) => setPQbitUrl(e.target.value)}
                        placeholder="https://user.seedbox.tld/qbittorrent"
                      />
                    </Field>
                    <Field label="qBittorrent Username" hint="Web UI login username.">
                      <Input
                        required
                        value={pQbitUser}
                        onChange={(e) => setPQbitUser(e.target.value)}
                      />
                    </Field>
                    <Field
                      label="qBittorrent Password"
                      optional={Boolean(editingProfileId)}
                      hint={
                        editingProfileId
                          ? "Leave blank to keep the existing saved password."
                          : "Web UI login password (encrypted at rest)."
                      }
                    >
                      <Input
                        type="password"
                        value={pQbitPass}
                        onChange={(e) => setPQbitPass(e.target.value)}
                        placeholder={editingProfileId ? "•••••••• (unchanged)" : undefined}
                        autoComplete="new-password"
                      />
                    </Field>
                    <Field
                      label="Path Map From (qBittorrent)"
                      hint="Save path prefix reported by qBittorrent on the seedbox."
                    >
                      <Input
                        required
                        className="font-mono"
                        value={pQbitFrom}
                        onChange={(e) => setPQbitFrom(e.target.value)}
                        placeholder="/home/user/downloads"
                      />
                    </Field>
                    <Field
                      label="Path Map To (Transport)"
                      hint="Matching prefix as exposed by your WebDAV/SFTP transport."
                    >
                      <Input
                        required
                        className="font-mono"
                        value={pQbitTo}
                        onChange={(e) => setPQbitTo(e.target.value)}
                        placeholder="downloads"
                      />
                    </Field>
                    <Field
                      label="Post-Commit Tag"
                      optional
                      hint="Tag added to the torrent in qBittorrent once verified and committed locally."
                    >
                      <Input
                        className="font-mono"
                        value={pQbitTag}
                        onChange={(e) => setPQbitTag(e.target.value)}
                        placeholder="interseed-synced"
                      />
                    </Field>
                  </div>
                )}
              </FormSection>

              {/* 4. Local Storage & Verification */}
              <FormSection
                title="4. Local Storage & Integrity Verification"
                description="Where chunks are assembled locally, where finished items land, and how downloads are verified."
                icon={<ShieldCheck className="h-3.5 w-3.5 text-accent-bright" />}
              >
                <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                  <Field
                    label="Local Staging Directory"
                    hint="Use a fast local disk (SSD/NVMe, not FUSE) for multi-stream random writes and extraction."
                  >
                    <Input
                      required
                      className="font-mono"
                      value={pStagingDir}
                      onChange={(e) => setPStagingDir(e.target.value)}
                    />
                  </Field>
                  <Field
                    label="Local Destination Directory"
                    hint="Final path where verified items are atomically committed (e.g. your *arr import folder)."
                  >
                    <Input
                      required
                      className="font-mono"
                      value={pDestDir}
                      onChange={(e) => setPDestDir(e.target.value)}
                    />
                  </Field>
                </div>

                <div className="max-w-md">
                  <Field
                    label="Integrity Verifier"
                    hint={
                      pVerifierKind === "size_only"
                        ? "Confirms every chunk offset in the ledger and exact final byte size."
                        : "Runs b3sum, xxhsum, or sha256sum remotely over SSH and compares against the local file."
                    }
                  >
                    <Select
                      className="w-full"
                      value={pVerifierKind}
                      onChange={(e) =>
                        setPVerifierKind(e.target.value as "size_only" | "ssh_hash")
                      }
                    >
                      <option value="size_only">Chunk Ledger + Size Check</option>
                      <option value="ssh_hash">
                        Remote SSH Hash (b3sum / xxhsum / sha256)
                      </option>
                    </Select>
                  </Field>
                </div>

                {pVerifierKind === "ssh_hash" && (
                  <div className="rounded-md border border-border-subtle bg-canvas/70 p-4 space-y-3">
                    <p className="text-xs font-medium text-ink">
                      Remote SSH Hash Credentials
                    </p>
                    <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                      <Field label="SSH Host" hint="Hostname used to invoke the remote hasher.">
                        <Input
                          required
                          placeholder="box.seedbox.tld"
                          className="font-mono"
                          value={pSshHost}
                          onChange={(e) => setPSshHost(e.target.value)}
                        />
                      </Field>
                      <Field label="SSH Username">
                        <Input
                          required
                          placeholder="username"
                          value={pSshUser}
                          onChange={(e) => setPSshUser(e.target.value)}
                        />
                      </Field>
                      <Field
                        label="SSH Password"
                        optional
                        hint={
                          editingProfileId
                            ? "Leave blank to keep the existing saved password."
                            : undefined
                        }
                      >
                        <Input
                          type="password"
                          placeholder={
                            editingProfileId
                              ? "•••••••• (unchanged)"
                              : "Leave blank if using a key"
                          }
                          value={pSshPass}
                          onChange={(e) => setPSshPass(e.target.value)}
                          autoComplete="new-password"
                        />
                      </Field>
                      <Field label="Private Key Path" optional>
                        <Input
                          placeholder="/config/id_ed25519"
                          className="font-mono"
                          value={pSshKeyPath}
                          onChange={(e) => setPSshKeyPath(e.target.value)}
                        />
                      </Field>
                    </div>
                  </div>
                )}
              </FormSection>

              {/* 5. Post-Processing & Filtering */}
              <FormSection
                title="5. Post-Processing & File Filtering"
                description="Control archive extraction in staging and skip unwanted files before downloading."
                icon={<Archive className="h-3.5 w-3.5 text-accent-bright" />}
              >
                <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                  <div className="rounded-md border border-border-subtle bg-canvas/60 p-3.5">
                    <label className="flex cursor-pointer items-start gap-3">
                      <input
                        type="checkbox"
                        checked={pAutoExtract}
                        onChange={(e) => setPAutoExtract(e.target.checked)}
                        className="mt-0.5 h-4 w-4 accent-accent"
                      />
                      <span className="space-y-1">
                        <span className="block text-xs font-medium text-ink">
                          Auto-extract archives in staging
                        </span>
                        <span className="block text-[11px] leading-relaxed text-ink-muted">
                          Automatically unpack RAR, ZIP, and 7z releases in staging before
                          committing to the destination directory.
                        </span>
                      </span>
                    </label>
                  </div>

                  <Field
                    label="Archive Retention"
                    hint={
                      pAutoExtract
                        ? "Decide whether original archive volumes are kept or deleted after a clean extract."
                        : "Only applies when auto-extract is enabled."
                    }
                  >
                    <Select
                      className="w-full disabled:opacity-50"
                      value={pArchivePolicy}
                      disabled={!pAutoExtract}
                      onChange={(e) =>
                        setPArchivePolicy(e.target.value as ArchiveRetentionPolicy)
                      }
                    >
                      <option value="keep_archives">Keep Archives (default)</option>
                      <option value="discard_archives">
                        Discard Archives After Extract
                      </option>
                    </Select>
                  </Field>

                  <Field
                    label="File Excludes"
                    optional
                    hint="Comma-separated glob patterns to skip during download (e.g. **/Sample/**, *.exe, *.url)."
                    className="sm:col-span-2"
                  >
                    <Input
                      className="font-mono"
                      value={pExcludes}
                      onChange={(e) => setPExcludes(e.target.value)}
                    />
                  </Field>
                </div>
              </FormSection>

              <div className="flex items-center justify-end gap-2.5 border-t border-border-subtle pt-4">
                <Button
                  type="button"
                  variant="subtle"
                  onClick={() => {
                    setShowWizard(false);
                    resetProfileForm();
                  }}
                >
                  Cancel
                </Button>
                <Button
                  type="submit"
                  variant="primary"
                  disabled={createProfileMut.isPending || updateProfileMut.isPending}
                >
                  {editingProfileId ? "Save Changes" : "Create Profile"}
                </Button>
              </div>
            </form>
          </Card>
        )}

        <div className="space-y-3">
          {profiles.length === 0 && !showWizard && (
            <Card className="p-6 text-center">
              <p className="text-sm text-ink-muted">No sync profiles configured yet.</p>
              <p className="mt-1 text-xs text-ink-dim">
                Click <span className="text-ink">Add Profile</span> above to connect your
                first seedbox transport and local destination.
              </p>
            </Card>
          )}
          {profiles.map((p) => {
            const probe = testResults[p.id];
            const isEditing = editingProfileId === p.id && showWizard;
            return (
              <Card
                key={p.id}
                className={`p-4 space-y-2.5 transition-colors ${
                  isEditing ? "border-accent/60" : ""
                }`}
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-semibold text-ink">{p.name}</span>
                      {!p.enabled && (
                        <span className="rounded border border-border-strong bg-canvas px-1.5 py-0.5 text-[10px] font-mono uppercase text-ink-dim">
                          Disabled
                        </span>
                      )}
                      <span className="rounded bg-accent/12 px-2 py-0.5 text-[11px] font-mono text-accent-bright">
                        {String(p.transport_config.kind ?? "unknown")}
                      </span>
                      <span className="rounded bg-elevated px-2 py-0.5 text-[11px] font-mono text-ink-muted">
                        {String(p.source_config.kind ?? "unknown")}
                      </span>
                      <span className="rounded bg-elevated px-2 py-0.5 text-[11px] font-mono text-ink-dim">
                        {String(p.verifier_config.kind ?? "size_only")}
                      </span>
                    </div>
                    <p className="mt-1 text-xs font-mono text-ink-muted">
                      staging: {p.staging_dir} → dest: {p.destination_dir}
                    </p>
                  </div>
                  <div className="flex items-center gap-2">
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() => openEditProfile(p)}
                    >
                      <Pencil className="h-3.5 w-3.5" /> Edit
                    </Button>
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() => testProfileMut.mutate(p.id)}
                      disabled={testProfileMut.isPending}
                    >
                      <Wifi className="h-3.5 w-3.5 text-accent-bright" /> Test Connection
                      & Probe
                    </Button>
                    <Button
                      variant="danger"
                      size="sm"
                      onClick={() => {
                        if (editingProfileId === p.id) {
                          setShowWizard(false);
                          resetProfileForm();
                        }
                        deleteProfileMut.mutate(p.id);
                      }}
                      title="Delete Profile"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </Button>
                  </div>
                </div>

                {probe && (
                  <div className="rounded-md border border-border-subtle bg-canvas p-3 text-xs font-mono space-y-1">
                    <div className="flex flex-wrap items-center gap-3">
                      <span
                        className={`inline-flex items-center gap-1 ${
                          probe.transport_ok ? "text-ok-ink" : "text-err-ink"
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
                          <span className="text-ink-muted">
                            206 Range:{" "}
                            <span
                              className={
                                probe.probe.range_supported
                                  ? "text-ok-ink"
                                  : "text-warn-ink"
                              }
                            >
                              {probe.probe.range_supported ? "Yes" : "No"}
                            </span>
                          </span>
                          <span className="text-ink-muted">
                            Latency:{" "}
                            <span className="text-ink">{probe.probe.latency_ms}ms</span>
                          </span>
                        </>
                      )}
                      {probe.ssh_hasher_detected && (
                        <span className="text-ok-ink">
                          SSH Hasher: {probe.ssh_hasher_detected}
                        </span>
                      )}
                      {probe.ssh_hasher_error && (
                        <span className="text-err-ink">
                          SSH Hasher: {probe.ssh_hasher_error}
                        </span>
                      )}
                      {probe.staging_is_fuse && (
                        <span className="text-accent-bright">⚠ Staging is FUSE</span>
                      )}
                    </div>
                  </div>
                )}
              </Card>
            );
          })}
        </div>
      </section>
      )}

      {/* Global Concurrency & Bandwidth Scheduler Subpage */}
      {section === "bandwidth" && (
      <Card className="p-6 space-y-6">
        <SectionHeader
          title="Global Concurrency & Bandwidth Scheduler"
          description="Tune total parallel download connections, fallback bandwidth limits, and time-of-day throttling windows."
        />

        <div className="grid grid-cols-1 gap-5 md:grid-cols-3">
          <Field
            label="Global Stream Cap"
            hint="Hard ceiling on simultaneous HTTP/SFTP streams across all active files (1–64)."
          >
            <Input
              type="number"
              min={1}
              max={64}
              className="font-mono"
              value={maxStreams}
              onChange={(e) => setMaxStreams(Number(e.target.value))}
            />
          </Field>
          <Field
            label="Default Rate Limit (MiB/s)"
            hint="Applied whenever no schedule window is active. Set to 0 for unlimited."
          >
            <Input
              type="number"
              min={0}
              className="font-mono"
              value={defaultBwMbps}
              onChange={(e) => setDefaultBwMbps(Number(e.target.value))}
            />
          </Field>
          <Field
            label="Discovery Poll Interval (sec)"
            hint="How often sources are checked for newly completed items (minimum 5s)."
          >
            <Input
              type="number"
              min={5}
              className="font-mono"
              value={pollSecs}
              onChange={(e) => setPollSecs(Number(e.target.value))}
            />
          </Field>
        </div>

        {/* Bandwidth Schedule Windows */}
        <div className="space-y-3 border-t border-border-subtle pt-5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h3 className="text-xs font-semibold text-ink">
                Scheduled Bandwidth Windows
              </h3>
              <p className="text-xs text-ink-muted">
                Override the default rate limit during specific days and hours (e.g. cap
                during evening streaming hours).
              </p>
            </div>
            <Button variant="secondary" size="sm" onClick={addSchedule}>
              <Plus className="h-3.5 w-3.5" /> Add Schedule Window
            </Button>
          </div>

          {schedules.length === 0 ? (
            <div className="rounded-md border border-dashed border-border-subtle bg-canvas/50 px-4 py-4 text-xs text-ink-dim">
              No schedule windows configured. Transfers will use the default rate limit
              at all times.
            </div>
          ) : (
            <div className="space-y-3">
              {schedules.map((s, idx) => (
                <div
                  key={s.id}
                  className="rounded-md border border-border-subtle bg-canvas p-4 space-y-3"
                >
                  <div className="flex items-center justify-between gap-3">
                    <div className="flex-1 max-w-xs">
                      <label className="mb-1 block text-[11px] text-ink-muted">
                        Window Name
                      </label>
                      <Input
                        value={s.name}
                        onChange={(e) => {
                          const copy = [...schedules];
                          copy[idx] = { ...s, name: e.target.value };
                          setSchedules(copy);
                        }}
                        placeholder="Prime Time Limit"
                        className="py-1 text-xs"
                      />
                    </div>
                    <Button
                      type="button"
                      variant="danger"
                      size="sm"
                      onClick={() =>
                        setSchedules(schedules.filter((x) => x.id !== s.id))
                      }
                      title="Remove Schedule Window"
                      className="self-end"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </Button>
                  </div>

                  <div className="grid grid-cols-1 gap-4 md:grid-cols-3">
                    <div className="space-y-1.5">
                      <span className="block text-[11px] text-ink-muted">
                        Active Days
                      </span>
                      <div className="flex flex-wrap gap-1">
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
                              className={`rounded px-2 py-1 text-[11px] font-semibold transition ${
                                active
                                  ? "bg-accent text-on-accent"
                                  : "bg-elevated text-ink-muted hover:text-ink"
                              }`}
                            >
                              {day}
                            </button>
                          );
                        })}
                      </div>
                    </div>

                    <div className="space-y-1.5">
                      <span className="block text-[11px] text-ink-muted">
                        Time Window (local server time)
                      </span>
                      <div className="flex items-center gap-2 text-xs">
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
                          className="rounded-md border border-border-strong bg-surface px-2.5 py-1.5 font-mono text-xs text-ink outline-none focus:border-accent"
                        />
                        <span className="text-ink-dim">to</span>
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
                          className="rounded-md border border-border-strong bg-surface px-2.5 py-1.5 font-mono text-xs text-ink outline-none focus:border-accent"
                        />
                      </div>
                    </div>

                    <div className="space-y-1.5">
                      <span className="block text-[11px] text-ink-muted">
                        Speed Cap (MiB/s, 0 = Unlimited)
                      </span>
                      <div className="flex items-center gap-2 text-xs">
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
                          className="w-24 rounded-md border border-border-strong bg-surface px-2.5 py-1.5 font-mono text-xs text-ink outline-none focus:border-accent"
                        />
                        <span className="font-mono text-ink-muted">
                          {s.max_bytes_per_sec === 0
                            ? "Unlimited"
                            : formatRate(s.max_bytes_per_sec)}
                        </span>
                      </div>
                    </div>
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>

        <div className="flex justify-end border-t border-border-subtle pt-4">
          <Button
            variant="primary"
            disabled={saveSettingsMut.isPending}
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
          >
            Save Concurrency & Schedules
          </Button>
        </div>
      </Card>
      )}

      {/* Security & Backup Subpage */}
      {section === "security" && (
      <section className="space-y-6">
        <Card className="p-6 space-y-5">
          <div className="space-y-1">
            <div className="flex items-center gap-2 text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
              <Shield className="h-4 w-4 text-accent-bright" /> UI Authentication
            </div>
            <p className="text-xs text-ink-dim leading-relaxed">
              Control access to the web UI and API. Choose None only when protected by a
              trusted LAN or reverse proxy.
            </p>
          </div>

          <div className="space-y-4">
            <Field
              label="Authentication Mode"
              hint={
                authMode === "none"
                  ? "Anyone who can reach this port can view and modify interseed."
                  : "Requires a username/password session cookie or X-Api-Key header."
              }
            >
              <Select
                className="w-full"
                value={authMode}
                onChange={(e) => setAuthMode(e.target.value as AuthMode)}
              >
                <option value="none">None (Trusted LAN / Reverse Proxy)</option>
                <option value="forms">Forms Login (Argon2id + API Key)</option>
              </Select>
            </Field>

            {authMode === "forms" && (
              <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                <Field label="Username" hint="Admin account for web sign-in.">
                  <Input
                    value={authUser}
                    onChange={(e) => setAuthUser(e.target.value)}
                    autoComplete="username"
                  />
                </Field>
                <Field
                  label="New Password"
                  optional={settings?.auth.has_password}
                  hint={
                    settings?.auth.has_password
                      ? "Leave blank to keep the existing password."
                      : "Stored hashed with Argon2id."
                  }
                >
                  <Input
                    type="password"
                    value={authNewPass}
                    onChange={(e) => setAuthNewPass(e.target.value)}
                    autoComplete="new-password"
                  />
                </Field>
              </div>
            )}

            {settings?.auth.api_key && (
              <div className="rounded-md border border-border-subtle bg-canvas p-3 text-xs space-y-1.5">
                <div className="flex items-center justify-between gap-2 text-ink-muted">
                  <span className="inline-flex items-center gap-1.5 font-medium text-ink">
                    <KeyRound className="h-3.5 w-3.5 text-accent-bright" /> API Key
                    <span className="font-mono text-[11px] text-ink-dim">
                      (X-Api-Key)
                    </span>
                  </span>
                  <div className="flex items-center gap-3">
                    <button
                      type="button"
                      onClick={() => handleCopyApiKey(settings.auth.api_key)}
                      className="inline-flex items-center gap-1 text-ink-muted hover:text-ink"
                    >
                      {copiedKey ? (
                        <>
                          <Check className="h-3 w-3 text-ok" /> Copied
                        </>
                      ) : (
                        <>
                          <Copy className="h-3 w-3" /> Copy
                        </>
                      )}
                    </button>
                    <button
                      type="button"
                      onClick={() =>
                        saveSettingsMut.mutate({
                          auth: { mode: authMode, rotate_api_key: true },
                        })
                      }
                      className="inline-flex items-center gap-1 text-accent-bright hover:underline"
                    >
                      <RefreshCw className="h-3 w-3" /> Rotate
                    </button>
                  </div>
                </div>
                <p className="truncate font-mono text-ink">{settings.auth.api_key}</p>
                <p className="text-[11px] text-ink-dim">
                  Pass in the <code className="text-ink-muted">X-Api-Key</code> header for
                  scripts and headless automation.
                </p>
              </div>
            )}

            <div className="pt-1">
              <Button
                variant="primary"
                disabled={saveSettingsMut.isPending}
                onClick={() =>
                  saveSettingsMut.mutate({
                    auth: {
                      mode: authMode,
                      username: authUser,
                      new_password: authNewPass || undefined,
                    },
                  })
                }
              >
                Update Auth Settings
              </Button>
            </div>
          </div>
        </Card>

        <Card className="p-6 flex flex-col justify-between space-y-5">
          <div className="space-y-3">
            <SectionHeader
              title="Config Backup (JSON Export / Import)"
              description="Port or back up your configuration between hosts."
            />
            <p className="text-xs text-ink-muted leading-relaxed">
              Export global settings, bandwidth schedules, sync profiles, and auto-queue
              rules as JSON. Passwords and SSH private keys are automatically redacted on
              export so backups can be safely stored.
            </p>
          </div>
          <div className="flex flex-wrap gap-3 border-t border-border-subtle pt-4">
            <Button variant="secondary" onClick={handleExport}>
              <Download className="h-4 w-4" /> Export JSON
            </Button>
            <label className="inline-flex cursor-pointer items-center gap-2 rounded-md border border-accent/45 bg-accent/12 px-3.5 py-1.5 text-sm font-medium text-accent-bright transition hover:bg-accent/20">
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
        </Card>
      </section>
      )}
    </div>
  );
}
