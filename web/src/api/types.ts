export type ItemState =
  | "discovered"
  | "ignored"
  | "queued"
  | "downloading"
  | "verifying"
  | "extracting"
  | "committing"
  | "committed"
  | "paused"
  | "failed";

export type ChunkState = "pending" | "in_flight" | "written" | "failed";
export type ArchiveRetentionPolicy = "keep_archives" | "discard_archives";
export type QueueRuleActionKind = "auto_queue" | "ignore" | "manual";
export type AuthMode = "none" | "forms";

export type SchedulerStatus =
  | "running"
  | "paused_manual"
  | {
      paused_low_disk: {
        required_bytes: number;
        available_bytes: number;
        buffer_bytes: number;
      };
    };

export interface AuthStatusResponse {
  mode: AuthMode;
  authenticated: boolean;
  username: string | null;
}

export interface BandwidthSchedule {
  id: string;
  name: string;
  days_of_week_mask: number;
  start_minute: number;
  end_minute: number;
  max_bytes_per_sec: number;
  enabled: boolean;
}

export interface ToolAvailability {
  unrar: string | null;
  seven_zip: string | null;
}

export interface PathDiskStatus {
  profile_id: string;
  profile_name: string;
  staging_dir: string;
  staging_available_bytes: number | null;
  staging_is_fuse: boolean;
  destination_dir: string;
  destination_available_bytes: number | null;
  min_free_space_bytes: number;
}

export interface ItemCounts {
  discovered: number;
  queued: number;
  active: number;
  committed: number;
  ignored: number;
  paused: number;
  failed: number;
}

export interface StatusResponse {
  version: string;
  throughput_bytes_per_sec: number;
  active_streams: number;
  max_global_streams: number;
  effective_bandwidth_limit_bytes_per_sec: number;
  active_bandwidth_schedule: BandwidthSchedule | null;
  scheduler_status: SchedulerStatus;
  tools: ToolAvailability;
  disks: PathDiskStatus[];
  fuse_warnings: string[];
  item_counts: ItemCounts;
}

export interface ItemMetadata {
  category?: string | null;
  tags: string[];
  tracker?: string | null;
  remote_mtime?: string | null;
  save_path?: string | null;
}

export interface Item {
  id: string;
  profile_id: string;
  external_id: string;
  name: string;
  remote_root: string;
  state: ItemState;
  priority: number;
  total_size: number;
  bytes_downloaded: number;
  destination_override?: string | null;
  auto_extract_override?: boolean | null;
  error_message?: string | null;
  metadata: ItemMetadata;
  discovered_at: string;
  queued_at?: string | null;
  committed_at?: string | null;
  updated_at: string;
}

export interface FileTask {
  id: string;
  item_id: string;
  relative_path: string;
  remote_path: string;
  size: number;
  chunk_size: number;
  state: string;
  local_hash?: string | null;
  remote_hash?: string | null;
  hash_algorithm?: string | null;
  verify_attempts: number;
  error_message?: string | null;
}

export interface ChunkRecord {
  index: number;
  offset: number;
  length: number;
  state: ChunkState;
  attempts: number;
  last_error?: string | null;
}

export interface ItemChunksResponse {
  item_id: string;
  files: {
    file_task: FileTask;
    chunks: ChunkRecord[];
  }[];
}

export interface Profile {
  id: string;
  name: string;
  enabled: boolean;
  source_config: Record<string, unknown>;
  transport_config: Record<string, unknown>;
  verifier_config: Record<string, unknown>;
  staging_dir: string;
  destination_dir: string;
  archive_policy: ArchiveRetentionPolicy;
  auto_extract: boolean;
  file_excludes: string[];
  max_streams_per_file: number | null;
  chunk_size_bytes: number | null;
  min_free_space_bytes: number;
  created_at: string;
  updated_at: string;
}

export interface ProfileTestResponse {
  profile_id: string;
  transport_ok: boolean;
  probe: {
    transport_kind: string;
    reachable: boolean;
    auth_ok: boolean;
    range_supported: boolean;
    server_banner?: string | null;
    latency_ms: number;
    details: string[];
  } | null;
  transport_error: string | null;
  ssh_hasher_detected: string | null;
  ssh_hasher_error: string | null;
  staging_is_fuse: boolean;
  staging_available_bytes: number | null;
  destination_available_bytes: number | null;
}

export interface RemoteEntry {
  path: string;
  is_dir: boolean;
  size: number;
  modified_at?: string | null;
  etag?: string | null;
}

export interface ProfileBrowseResponse {
  profile_id: string;
  path: string;
  entries: RemoteEntry[];
}

export interface RuleMatcher {
  name_glob?: string | null;
  name_regex?: string | null;
  path_glob?: string | null;
  path_regex?: string | null;
  source_category?: string | null;
  required_tags: string[];
  excluded_tags: string[];
  min_size?: number | null;
  max_size?: number | null;
}

export interface QueueRule {
  id: string;
  profile_id: string;
  position: number;
  name: string;
  matcher: RuleMatcher;
  action: QueueRuleActionKind;
  priority: number;
  destination_override?: string | null;
  auto_extract?: boolean | null;
  enabled: boolean;
}

export interface RuleEvaluation {
  external_id: string;
  item_name: string;
  matched_rule_id: string | null;
  matched_rule_name: string | null;
  used_default: boolean;
  action:
    | { kind: "auto_queue"; priority: number; destination_override?: string | null }
    | { kind: "ignore" }
    | { kind: "manual" };
}

export interface GlobalSettings {
  max_global_streams: number;
  default_bandwidth_limit_bytes_per_sec: number;
  poll_interval_secs: number;
  default_rule_action:
    | { kind: "manual" }
    | { kind: "ignore" }
    | { kind: "auto_queue"; priority: number };
}

export interface PublicAuthSettings {
  mode: AuthMode;
  username: string;
  has_password: boolean;
  api_key: string;
}

export interface SettingsResponse {
  global: GlobalSettings;
  bandwidth_schedules: BandwidthSchedule[];
  auth: PublicAuthSettings;
}

export interface TransferEvent {
  id: number;
  profile_id: string | null;
  item_id: string | null;
  file_task_id: string | null;
  level: "info" | "warn" | "error";
  event_type: string;
  message: string;
  created_at: string;
}

export interface ActiveItemTelemetry {
  id: string;
  profile_id: string;
  name: string;
  state: ItemState;
  total_size: number;
  bytes_downloaded: number;
  priority: number;
  error_message?: string | null;
  updated_at: string;
}

export interface TelemetrySnapshot {
  timestamp: string;
  throughput_bytes_per_sec: number;
  active_streams: number;
  max_global_streams: number;
  effective_bandwidth_limit_bytes_per_sec: number;
  scheduler_status: SchedulerStatus;
  active_items: ActiveItemTelemetry[];
  queued_count: number;
  failed_count: number;
}
