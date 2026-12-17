import type {
  AuthStatusResponse,
  BandwidthSchedule,
  GlobalSettings,
  Item,
  ItemChunksResponse,
  Profile,
  ProfileBrowseResponse,
  ProfileTestResponse,
  QueueRule,
  RuleEvaluation,
  SettingsResponse,
  StatusResponse,
  TransferEvent,
} from "./types";

export const API_BASE = (import.meta.env.VITE_API_BASE_URL ?? "").replace(
  /\/+$/,
  ""
);

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(`${API_BASE}${path}`, {
    credentials: API_BASE ? "include" : "same-origin",
    headers: {
      "Content-Type": "application/json",
      ...(init?.headers ?? {}),
    },
    ...init,
  });

  if (!res.ok) {
    let msg = `${res.status} ${res.statusText}`;
    try {
      const data = await res.json();
      if (data?.error) msg = data.error;
    } catch {
      // ignore non-json error bodies
    }
    throw new Error(msg);
  }

  if (res.status === 204) {
    return undefined as T;
  }
  return res.json() as Promise<T>;
}

export const api = {
  // Auth
  getAuthStatus: () => request<AuthStatusResponse>("/api/v1/auth/status"),
  login: (username: string, password: string) =>
    request<{ authenticated: boolean; username: string }>("/api/v1/auth/login", {
      method: "POST",
      body: JSON.stringify({ username, password }),
    }),
  logout: () =>
    request<{ authenticated: boolean }>("/api/v1/auth/logout", { method: "POST" }),

  // Status & Scheduler
  getStatus: () => request<StatusResponse>("/api/v1/status"),
  pauseScheduler: () => request("/api/v1/scheduler/pause", { method: "POST" }),
  resumeScheduler: () => request("/api/v1/scheduler/resume", { method: "POST" }),

  // Items
  getItems: (params?: { profile_id?: string; state?: string }) => {
    const qs = new URLSearchParams();
    if (params?.profile_id) qs.set("profile_id", params.profile_id);
    if (params?.state && params.state !== "all") qs.set("state", params.state);
    const suffix = qs.toString() ? `?${qs.toString()}` : "";
    return request<Item[]>(`/api/v1/items${suffix}`);
  },
  getItemChunks: (id: string) =>
    request<ItemChunksResponse>(`/api/v1/items/${id}/chunks`),
  queueItem: (id: string, priority?: number) =>
    request<Item>(`/api/v1/items/${id}/queue`, {
      method: "POST",
      body: JSON.stringify(priority !== undefined ? { priority } : {}),
    }),
  pauseItem: (id: string) =>
    request<Item>(`/api/v1/items/${id}/pause`, { method: "POST" }),
  resyncItem: (id: string) =>
    request<Item>(`/api/v1/items/${id}/resync`, { method: "POST" }),
  retryExtractItem: (id: string) =>
    request<Item>(`/api/v1/items/${id}/retry-extract`, { method: "POST" }),
  commitAsIsItem: (id: string) =>
    request<Item>(`/api/v1/items/${id}/commit-as-is`, { method: "POST" }),
  deleteItemLocal: (id: string) =>
    request<{ item_id: string; removed_paths: string[] }>(
      `/api/v1/items/${id}/local`,
      { method: "DELETE" }
    ),

  // Profiles
  getProfiles: () => request<Profile[]>("/api/v1/profiles"),
  createProfile: (payload: Record<string, unknown>) =>
    request<Profile>("/api/v1/profiles", {
      method: "POST",
      body: JSON.stringify(payload),
    }),
  updateProfile: (id: string, payload: Record<string, unknown>) =>
    request<Profile>(`/api/v1/profiles/${id}`, {
      method: "PUT",
      body: JSON.stringify(payload),
    }),
  deleteProfile: (id: string) =>
    request<void>(`/api/v1/profiles/${id}`, { method: "DELETE" }),
  testProfile: (id: string, sample_path?: string) =>
    request<ProfileTestResponse>(`/api/v1/profiles/${id}/test`, {
      method: "POST",
      body: JSON.stringify(sample_path ? { sample_path } : {}),
    }),
  scanProfile: (id: string) =>
    request<{ discovered_new: number; auto_queued: number; ignored: number }>(
      `/api/v1/profiles/${id}/scan`,
      { method: "POST" }
    ),
  browseProfile: (id: string, path = "") => {
    const qs = path ? `?path=${encodeURIComponent(path)}` : "";
    return request<ProfileBrowseResponse>(`/api/v1/profiles/${id}/browse${qs}`);
  },
  queueRemotePath: (id: string, path: string, is_dir: boolean) =>
    request<Item>(`/api/v1/profiles/${id}/browse/queue`, {
      method: "POST",
      body: JSON.stringify({ path, is_dir }),
    }),

  // Rules
  getRules: (profileId: string) =>
    request<QueueRule[]>(`/api/v1/profiles/${profileId}/rules`),
  createRule: (profileId: string, payload: Record<string, unknown>) =>
    request<QueueRule>(`/api/v1/profiles/${profileId}/rules`, {
      method: "POST",
      body: JSON.stringify(payload),
    }),
  updateRule: (profileId: string, ruleId: string, payload: Record<string, unknown>) =>
    request<QueueRule>(`/api/v1/profiles/${profileId}/rules/${ruleId}`, {
      method: "PUT",
      body: JSON.stringify(payload),
    }),
  deleteRule: (profileId: string, ruleId: string) =>
    request<void>(`/api/v1/profiles/${profileId}/rules/${ruleId}`, {
      method: "DELETE",
    }),
  reorderRules: (profileId: string, ruleIds: string[]) =>
    request<QueueRule[]>(`/api/v1/profiles/${profileId}/rules/reorder`, {
      method: "POST",
      body: JSON.stringify({ rule_ids: ruleIds }),
    }),
  previewRules: (profileId: string) =>
    request<RuleEvaluation[]>(`/api/v1/profiles/${profileId}/rules/preview`, {
      method: "POST",
      body: JSON.stringify({}),
    }),

  // Settings & History
  getSettings: () => request<SettingsResponse>("/api/v1/settings"),
  updateSettings: (payload: {
    global?: GlobalSettings;
    bandwidth_schedules?: BandwidthSchedule[];
    auth?: {
      mode: "none" | "forms";
      username?: string;
      new_password?: string;
      rotate_api_key?: boolean;
    };
  }) =>
    request<SettingsResponse>("/api/v1/settings", {
      method: "PUT",
      body: JSON.stringify(payload),
    }),
  exportSettings: () => request<unknown>("/api/v1/settings/export"),
  importSettings: (backup: unknown) =>
    request<{ imported_profiles: number }>("/api/v1/settings/import", {
      method: "POST",
      body: JSON.stringify(backup),
    }),
  getEventsHistory: (limit = 50) =>
    request<TransferEvent[]>(`/api/v1/events/history?limit=${limit}`),
};
