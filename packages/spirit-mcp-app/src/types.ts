// Tolerant wire types. They mirror the StackSpirit snapshot / capacity / inbox JSON but every field the
// cockpit does not strictly need is optional, so an older or newer server never breaks first paint.

export type Dict = Record<string, unknown>;

export interface HostSample {
  mem_total_bytes?: number;
  mem_available_bytes?: number;
  load1?: number;
  /** Linux PSI `/proc/pressure/cpu` avg10 (0..100), when the host reports it. */
  pressure_cpu_avg10?: number | null;
  cpu_count?: number;
  cpu_quota_cores?: number | null;
  disk_free_home_bytes?: number;
  disk_total_home_bytes?: number | null;
}

export interface Brake {
  active?: boolean;
  reasons?: { code?: string; detail?: string }[];
  since?: string | null;
}

export interface Capacity {
  host?: HostSample | null;
  measured?: HostSample | null;
  target?: {
    target_workers?: number;
    advised_workers?: number | null;
    is_override?: boolean;
    mode?: string;
    reason?: string;
  };
  advised_target?: number | null;
  running?: { runs?: number; cpu_p90_cores?: number | null };
  brakes?: Brake;
  brake?: Brake;
  min_disk_bytes?: number;
  cpu?: { pressure_avg10?: number | null } | null;
}

export interface RunningCard {
  job: string;
  role?: string;
  kind?: string;
  executor?: string | null;
  node?: string;
  age_secs?: number;
  last_event_age_secs?: number | null;
  tokens_input?: number | null;
  tokens_output?: number | null;
  tokens_cache_read?: number | null;
  context_window?: number | null;
  cost_usd?: number | null;
  billing_mode?: string | null;
  branch?: string | null;
  worktree?: string | null;
}

export interface BlockedCard {
  job: string;
  state?: string;
  reason?: string;
  detail?: string;
  since?: string;
}

export interface QueueCard {
  job: string;
  title?: string;
  role?: string;
  kind?: string;
  state?: string;
  age_secs?: number;
  waiting_reason?: string | null;
  wait_reason?: unknown;
  needs?: string[];
  planned_executor?: string | null;
}

export interface ProjectSnap {
  name: string;
  state?: string;
  jobs_by_state?: Record<string, number>;
  running?: RunningCard[];
  blocked?: BlockedCard[];
  queue?: QueueCard[];
  last_merge?: { job: string; commit?: string; at?: string } | null;
}

export interface SurfaceOwner {
  kind?: string;
  label?: string | null;
  holder?: string;
  node?: string;
  activity?: string;
  epoch?: number;
  heartbeat_at?: string;
}

export interface SessionCard {
  id: string;
  project?: string | null;
  job_id?: string | null;
  role?: string | null;
  title?: string;
  state?: string;
  executor?: string | null;
  node?: string;
  owner?: SurfaceOwner | null;
  active_surface?: { kind?: string; holder?: string; node?: string; heartbeat_at?: string } | null;
  last_event_at?: string;
}

export interface Snapshot {
  home?: string;
  generated_at?: string;
  supervisor?: { running?: boolean; paused?: boolean; started_at?: string | null };
  projects?: ProjectSnap[];
  capacity?: Capacity;
  inbox?: InboxRow[];
  sessions?: SessionCard[];
}

export interface InboxRow {
  id: string;
  project?: string | null;
  job_id?: string | null;
  kind?: string;
  title?: string;
  body?: string;
  options?: string[];
  state?: string;
  created_at?: string;
}

export interface QueueRow {
  project: string;
  job: string;
  title?: string;
  role?: string;
  state?: string;
  age_secs?: number;
  waiting_reason?: string | null;
}

/** The `structuredContent` of `fleet_dashboard` and `fleet_ui_state`. */
export interface Dashboard {
  snapshot?: Snapshot | { snapshot?: Snapshot; stale?: boolean; fetched_at?: string; source?: string };
  capacity?: Capacity | null;
  queue?: QueueRow[];
  inbox?: InboxRow[];
  project_scope?: string | null;
  mode?: string;
  stale?: boolean;
  fetched_at?: string;
}
