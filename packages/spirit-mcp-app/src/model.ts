import type {
  Brake,
  Capacity,
  Dashboard,
  InboxRow,
  ProjectSnap,
  QueueRow,
  SessionCard,
  Snapshot,
} from "./types";

export type Lane = "waiting" | "ready" | "running" | "verifying" | "blocked";
export const LANES: Lane[] = ["waiting", "ready", "running", "verifying", "blocked"];

export interface Job {
  project: string;
  id: string;
  title: string;
  role: string;
  lane: Lane;
  state: string;
  executor: string | null;
  ageSecs: number | null;
  /** Seconds since the job last did anything (running card) or since it was blocked (blocked card). */
  lastActiveSecs: number | null;
  kind: string | null;
  needs: string[];
  /** Waiting / block reason with any leading "waiting:" stripped, so views add the prefix exactly once. */
  waitingReason: string | null;
  node?: string | null;
  tokensInput?: number | null;
  tokensOutput?: number | null;
  tokensCacheRead?: number | null;
  costUsd?: number | null;
  billingMode?: string | null;
  branch?: string | null;
}

export interface Slot {
  job: Job | null;
}

export interface Machine {
  workersBusy: number;
  workersTarget: number;
  advised: number | null;
  override: boolean;
  ramPct: number | null;
  ramAvailGiB: number | null;
  ramTotalGiB: number | null;
  /** CPU cores in use (p90 of running jobs when reported, else load1); informational, never metered. */
  coresUsed: number | null;
  cores: number | null;
  diskFreeGiB: number | null;
  diskTotalGiB: number | null;
  diskUsedGiB: number | null;
  /** Used share of the disk when the total is known; otherwise null. */
  diskUsedPct: number | null;
  /** Headroom over the reserve floor; the fallback gauge when no total is known. */
  diskPct: number | null;
  brake: { active: boolean; reasons: string[] };
}

export interface ProjectHealth {
  name: string;
  state: string;
  running: number;
  ready: number;
  blocked: number;
  done: number;
  waiting: number;
  lastMerge: { job: string; commit: string } | null;
}

export interface Model {
  home: string;
  supervisor: "running" | "paused" | "stopped";
  uptimeSecs: number | null;
  stale: boolean;
  generatedAt: string | null;
  projectScope: string | null;
  mode: string;
  machine: Machine;
  projects: ProjectHealth[];
  jobs: Job[];
  inbox: InboxRow[];
  sessions: SessionCard[];
  slots: Slot[];
  /** Wall-clock ms when this snapshot reached the view; ages are measured against it. */
  receivedAt: number;
}

const GIB = 1024 ** 3;
const VERIFYING = new Set(["gating", "reviewing", "fixing", "merging"]);
const DONE = new Set(["done"]);
const BLOCKED = new Set(["parked", "failed", "stalled"]);

const num = (value: unknown): number | null =>
  typeof value === "number" && Number.isFinite(value) ? value : null;
const str = (value: unknown): string | null => (typeof value === "string" && value ? value : null);
const rec = (value: unknown): Record<string, unknown> | null =>
  value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
const arr = <T>(value: unknown): T[] => (Array.isArray(value) ? (value as T[]) : []);

/** Strips repeated leading "waiting:" prefixes the backend already adds to its reasons. */
export function normalizeReason(value: unknown): string | null {
  const text = str(value);
  if (!text) return null;
  const clean = text.replace(/^(?:\s*waiting\s*:\s*)+/i, "").trim();
  return clean || null;
}

export function laneOf(state: string | undefined): Lane {
  const s = (state ?? "").toLowerCase();
  if (s === "running") return "running";
  if (s === "ready") return "ready";
  if (VERIFYING.has(s)) return "verifying";
  if (BLOCKED.has(s)) return "blocked";
  return "waiting";
}

/** Unwraps `{snapshot: FleetStatus}` or `{snapshot: Snapshot}` and the freshness marker. */
function unwrapSnapshot(raw: Dashboard): { snap: Snapshot; stale: boolean } {
  const outer = rec(raw.snapshot) ?? {};
  const inner = rec(outer.snapshot);
  const snap = (inner ?? outer) as Snapshot;
  const stale = raw.stale === true || outer.stale === true;
  return { snap, stale };
}

function machineOf(snap: Snapshot, capacity: Capacity | null | undefined, busy: number): Machine {
  const cap: Capacity = capacity ?? snap.capacity ?? {};
  const host = cap.host ?? cap.measured ?? snap.capacity?.measured ?? null;
  const target = cap.target ?? snap.capacity?.target ?? {};
  const brake: Brake = cap.brakes ?? cap.brake ?? snap.capacity?.brake ?? {};
  const total = num(host?.mem_total_bytes);
  const avail = num(host?.mem_available_bytes);
  const free = num(host?.disk_free_home_bytes);
  const diskTotal = num(host?.disk_total_home_bytes);
  const reserve = num(cap.min_disk_bytes) ?? 5 * GIB;
  const cores = num(host?.cpu_quota_cores) ?? num(host?.cpu_count);
  const coresUsed = num(cap.running?.cpu_p90_cores) ?? num(host?.load1);
  return {
    workersBusy: busy,
    workersTarget: num(target.target_workers) ?? 0,
    advised: num(target.advised_workers) ?? num(cap.advised_target),
    override: target.is_override === true,
    ramPct: total && avail !== null ? Math.round(((total - avail) / total) * 100) : null,
    ramAvailGiB: avail !== null ? avail / GIB : null,
    ramTotalGiB: total !== null ? total / GIB : null,
    coresUsed,
    cores,
    diskTotalGiB: diskTotal ? diskTotal / GIB : null,
    diskUsedGiB: diskTotal && free !== null ? Math.max(0, diskTotal - free) / GIB : null,
    diskUsedPct:
      diskTotal && free !== null
        ? Math.max(0, Math.min(100, Math.round(((diskTotal - free) / diskTotal) * 100)))
        : null,
    diskFreeGiB: free !== null ? free / GIB : null,
    diskPct: free !== null ? Math.max(0, Math.min(100, Math.round((free / (reserve * 4)) * 100))) : null,
    brake: {
      active: brake.active === true,
      reasons: arr<{ code?: string; detail?: string }>(brake.reasons).map((r) =>
        [r.code, r.detail].filter(Boolean).join(": "),
      ),
    },
  };
}

/** Seconds between an ISO timestamp and now (null when absent or unparsable). */
function sinceSecs(iso: string | undefined | null): number | null {
  const t = iso ? Date.parse(iso) : NaN;
  return Number.isFinite(t) ? Math.max(0, Math.floor((Date.now() - t) / 1000)) : null;
}

function jobsOf(projects: ProjectSnap[], queue: QueueRow[]): Job[] {
  const jobs = new Map<string, Job>();
  const put = (job: Job) => {
    const key = `${job.project}/${job.id}`;
    if (!jobs.has(key)) jobs.set(key, job);
  };
  for (const p of projects) {
    for (const r of arr<NonNullable<ProjectSnap["running"]>[number]>(p.running)) {
      put({
        project: p.name,
        id: r.job,
        title: "",
        role: r.role ?? "worker",
        lane: "running",
        state: "running",
        executor: r.executor ?? null,
        ageSecs: num(r.age_secs),
        lastActiveSecs: num(r.last_event_age_secs),
        kind: str(r.kind),
        needs: [],
        waitingReason: null,
        node: str(r.node),
        tokensInput: num(r.tokens_input),
        tokensOutput: num(r.tokens_output),
        tokensCacheRead: num(r.tokens_cache_read),
        costUsd: num(r.cost_usd),
        billingMode: str(r.billing_mode),
        branch: str(r.branch) ?? str(r.worktree),
      });
    }
    for (const q of arr<NonNullable<ProjectSnap["queue"]>[number]>(p.queue)) {
      put({
        project: p.name,
        id: q.job,
        title: q.title ?? "",
        role: q.role ?? "worker",
        lane: laneOf(q.state),
        state: q.state ?? "pending",
        executor: q.planned_executor ?? null,
        ageSecs: num(q.age_secs),
        lastActiveSecs: null,
        kind: str(q.kind),
        needs: arr<string>(q.needs),
        waitingReason: normalizeReason(q.waiting_reason),
      });
    }
    for (const b of arr<NonNullable<ProjectSnap["blocked"]>[number]>(p.blocked)) {
      put({
        project: p.name,
        id: b.job,
        title: "",
        role: "worker",
        lane: "blocked",
        state: b.state ?? "parked",
        executor: null,
        ageSecs: null,
        lastActiveSecs: sinceSecs(b.since),
        kind: null,
        needs: [],
        waitingReason: normalizeReason(b.reason) ?? normalizeReason(b.detail),
      });
    }
  }
  for (const row of queue) {
    put({
      project: row.project,
      id: row.job,
      title: row.title ?? "",
      role: row.role ?? "worker",
      lane: laneOf(row.state),
      state: row.state ?? "pending",
      executor: null,
      ageSecs: num(row.age_secs),
      lastActiveSecs: null,
      kind: null,
      needs: [],
      waitingReason: normalizeReason(row.waiting_reason),
    });
  }
  // Running cards carry no title; borrow it from a queue card of the same job when there is one.
  for (const row of queue) {
    const job = jobs.get(`${row.project}/${row.job}`);
    if (job && !job.title && row.title) job.title = row.title;
  }
  return withoutRetired([...jobs.values()]);
}

const CHILD_JOB = /^(.*)-(fix|verify)-(\d+)(?:-g(\d+))?$/;

function childOf(id: string): { parent: string; kind: string; index: number; gen: number } | null {
  const m = CHILD_JOB.exec(id);
  return m ? { parent: m[1] as string, kind: m[2] as string, index: Number(m[3]), gen: Number(m[4] ?? 0) } : null;
}

/**
 * Drops failed/cancelled/stalled retry or verifier children (`<parent>-fix-N`, `<parent>-verify-N`,
 * optional `-gK` generation) that are retired: their parent is no longer in flight (it merged,
 * finished or was cancelled), or a newer sibling attempt exists. Parked jobs still need the owner
 * and always stay.
 */
export function withoutRetired(jobs: Job[]): Job[] {
  const active = new Set<string>();
  const latest = new Map<string, { index: number; gen: number }>();
  for (const j of jobs) {
    if (j.lane !== "blocked") active.add(`${j.project}/${j.id}`);
    else if (j.state === "parked") active.add(`${j.project}/${j.id}`);
    const c = childOf(j.id);
    if (c) {
      const k = `${j.project}/${c.parent}/${c.kind}`;
      const cur = latest.get(k);
      if (!cur || c.gen > cur.gen || (c.gen === cur.gen && c.index > cur.index)) latest.set(k, { index: c.index, gen: c.gen });
    }
  }
  return jobs.filter((j) => {
    if (j.lane !== "blocked" || j.state === "parked") return true;
    const c = childOf(j.id);
    if (!c) return true;
    if (!active.has(`${j.project}/${c.parent}`)) return false;
    const top = latest.get(`${j.project}/${c.parent}/${c.kind}`);
    return !(top && (top.gen > c.gen || (top.gen === c.gen && top.index > c.index)));
  });
}

function healthOf(p: ProjectSnap, jobs: Job[]): ProjectHealth {
  const by = p.jobs_by_state ?? {};
  let running = 0;
  let ready = 0;
  let rawBlocked = 0;
  let done = 0;
  let waiting = 0;
  for (const [state, count] of Object.entries(by)) {
    const n = num(count) ?? 0;
    const s = state.toLowerCase();
    if (s === "running" || VERIFYING.has(s)) running += n;
    else if (s === "ready") ready += n;
    else if (BLOCKED.has(s)) rawBlocked += n;
    else if (DONE.has(s)) done += n;
    else if (s === "pending") waiting += n;
  }
  // Count the filtered blocked jobs so retired verifier/fix children never inflate the number.
  const blocked = Array.isArray(p.blocked) || Array.isArray(p.queue)
    ? jobs.filter((j) => j.project === p.name && j.lane === "blocked").length
    : rawBlocked;
  const m = p.last_merge;
  return {
    name: p.name,
    state: p.state ?? "active",
    running,
    ready,
    blocked,
    done,
    waiting,
    lastMerge: m ? { job: m.job, commit: (m.commit ?? "").slice(0, 7) } : null,
  };
}

/** Whether a session is a live orchestrator surface (owned, not closed). */
export function isLiveSession(s: SessionCard): boolean {
  if (s.state === "closed") return false;
  return Boolean(s.owner ?? s.active_surface);
}

export function normalize(raw: unknown): Model {
  const dash = (rec(raw) ?? {}) as Dashboard;
  const { snap, stale } = unwrapSnapshot(dash);
  const projects = arr<ProjectSnap>(snap.projects);
  const jobs = jobsOf(projects, arr<QueueRow>(dash.queue));
  const busy = jobs.filter((j) => j.lane === "running").length;
  const machine = machineOf(snap, dash.capacity, busy);
  const sup = snap.supervisor ?? {};
  const supervisor = sup.paused ? "paused" : sup.running ? "running" : "stopped";
  const started = sup.started_at ? Date.parse(sup.started_at) : NaN;
  const at = snap.generated_at ? Date.parse(snap.generated_at) : NaN;
  const inboxSource = Array.isArray(dash.inbox) ? dash.inbox : arr<InboxRow>(snap.inbox);
  const inbox = inboxSource.filter((i) => !i.state || i.state === "open");
  const scope = str(dash.project_scope);
  const slotCount = Math.max(machine.workersTarget, busy);
  const running = jobs.filter((j) => j.lane === "running");
  return {
    home: snap.home ?? "Always-On Machine",
    supervisor,
    uptimeSecs:
      Number.isFinite(started) && Number.isFinite(at) && at >= started ? Math.floor((at - started) / 1000) : null,
    stale,
    generatedAt: snap.generated_at ?? null,
    projectScope: scope,
    mode: str(dash.mode) ?? (scope ? "project" : "global"),
    machine,
    projects: projects.map((p) => healthOf(p, jobs)),
    jobs,
    inbox,
    sessions: arr<SessionCard>(snap.sessions).filter(isLiveSession),
    slots: Array.from({ length: slotCount }, (_, i) => ({ job: running[i] ?? null })),
    receivedAt: Date.now(),
  };
}

export interface GraphNode {
  key: string;
  job: Job;
  col: number;
  row: number;
}
export interface GraphEdge {
  from: string;
  to: string;
}

/** Lays jobs out in columns by dependency depth; edges run from a needed job to the job that needs it. */
export function workerGraph(jobs: Job[]): { nodes: GraphNode[]; edges: GraphEdge[]; cols: number } {
  const byKey = new Map(jobs.map((j) => [`${j.project}/${j.id}`, j]));
  const edges: GraphEdge[] = [];
  for (const j of jobs) {
    for (const need of j.needs) {
      const from = byKey.has(`${j.project}/${need}`) ? `${j.project}/${need}` : null;
      if (from) edges.push({ from, to: `${j.project}/${j.id}` });
    }
  }
  const depth = new Map<string, number>();
  const visit = (key: string, seen: Set<string>): number => {
    const known = depth.get(key);
    if (known !== undefined) return known;
    if (seen.has(key)) return 0;
    seen.add(key);
    const parents = edges.filter((e) => e.to === key).map((e) => visit(e.from, seen));
    const d = parents.length ? Math.max(...parents) + 1 : 0;
    depth.set(key, d);
    return d;
  };
  const rows = new Map<number, number>();
  const nodes = jobs.map((job) => {
    const key = `${job.project}/${job.id}`;
    const col = visit(key, new Set());
    const row = rows.get(col) ?? 0;
    rows.set(col, row + 1);
    return { key, job, col, row };
  });
  return { nodes, edges, cols: nodes.length ? Math.max(...nodes.map((n) => n.col)) + 1 : 0 };
}

export type Tone = "ok" | "warn" | "neutral" | "faint";
export interface StructureLeaf {
  id: string;
  label: string;
  sub: string;
  tone: Tone;
}
export interface StructureBranch {
  name: string;
  sub: string;
  tone: Tone;
  leaves: StructureLeaf[];
  more: number;
}
export const STRUCTURE_LEAVES = 3;

/** Server -> projects -> the jobs that matter most (blocked first, then running), like the desktop Structure map. */
export function structureOf(model: Model, scope: string | null): StructureBranch[] {
  const rank = (j: Job) => (j.lane === "blocked" ? 0 : j.lane === "running" ? 1 : j.lane === "verifying" ? 2 : 3);
  return model.projects
    .filter((p) => !scope || p.name === scope)
    .map((p) => {
      const jobs = model.jobs
        .filter((j) => j.project === p.name && j.lane !== "waiting" && j.lane !== "ready")
        .sort((a, b) => rank(a) - rank(b));
      const tone: Tone = p.state !== "active" ? "faint" : p.blocked ? "warn" : p.running ? "ok" : "neutral";
      return {
        name: p.name,
        sub: `${p.state} · ${p.running} running · ${p.ready} ready${p.blocked ? ` · ${p.blocked} blocked` : ""}`,
        tone,
        leaves: jobs.slice(0, STRUCTURE_LEAVES).map((j) => ({
          id: j.id,
          label: j.id,
          sub: j.state,
          tone: (j.lane === "blocked" ? "warn" : "ok") as Tone,
        })),
        more: Math.max(0, jobs.length - STRUCTURE_LEAVES),
      };
    });
}

export type Stage = "running" | "reviewing" | "fixing" | "queued" | "waiting" | "blocked";
export const STAGE_LABEL: Record<Stage, string> = {
  running: "Running",
  reviewing: "Review",
  fixing: "Fix",
  // Keys are CSS/stage ids: "queued" = lane ready, "waiting" = dependency-held.
  queued: "Ready",
  waiting: "Queued",
  blocked: "Blocked",
};
const STAGE_RANK: Record<Stage, number> = { blocked: 0, running: 1, fixing: 2, reviewing: 3, queued: 4, waiting: 5 };

/** The Desktop-style pipeline stage of a job: building, reviewing, fixing, queued, waiting or blocked. */
export function stageOf(job: Job): Stage {
  if (job.lane === "blocked") return "blocked";
  const child = childOf(job.id);
  const role = job.role.toLowerCase();
  const state = job.state.toLowerCase();
  const fixing = state === "fixing" || child?.kind === "fix" || role === "fixer" || role === "fix";
  const reviewing =
    state === "reviewing" || state === "gating" || child?.kind === "verify" || role === "verifier" || role === "reviewer";
  if (job.lane === "running" || job.lane === "verifying") {
    if (fixing) return "fixing";
    if (reviewing) return "reviewing";
    return job.lane === "running" ? "running" : "reviewing";
  }
  return job.lane === "ready" ? "queued" : "waiting";
}

export interface GraphBox {
  key: string;
  kind: "home" | "project" | "job";
  col: number;
  /** Vertical position in row units; fractional for parents centered on their children. */
  row: number;
  label: string;
  sub: string;
  stage?: Stage;
  job?: Job;
  tone?: Tone;
}
export interface ProjectGraph {
  boxes: GraphBox[];
  edges: GraphEdge[];
  cols: number;
  rows: number;
}

/**
 * Project-rooted worker graph like the Desktop Structure + Project Worker Graph: the home (only when no
 * project is selected) branches to each project, each project to the jobs that do not wait on another
 * job in view, and `needs` chain further jobs to the right.
 */
export function projectGraph(model: Model, jobs: Job[], scope: string | null): ProjectGraph {
  const boxes: GraphBox[] = [];
  const edges: GraphEdge[] = [];
  const projects = model.projects.filter((p) => !scope || p.name === scope);
  const offset = scope ? 0 : 1;
  let row = 0;
  const projectRows: number[] = [];
  let maxCol = scope ? 1 : 2;
  for (const p of projects) {
    const mine = jobs
      .filter((j) => j.project === p.name)
      .sort((a, b) => STAGE_RANK[stageOf(a)] - STAGE_RANK[stageOf(b)]);
    const g = workerGraph(mine);
    const height = Math.max(1, g.nodes.length ? Math.max(...g.nodes.map((n) => n.row)) + 1 : 1);
    const pKey = `project:${p.name}`;
    boxes.push({
      key: pKey,
      kind: "project",
      col: offset,
      row,
      label: p.name,
      sub: `${p.running} run · ${p.ready} ready · ${p.waiting} queued · ${p.blocked} attn`,
      tone: p.state !== "active" ? "faint" : p.blocked ? "warn" : p.running ? "ok" : "neutral",
    });
    const hasNeed = new Set(g.edges.map((e) => e.to));
    const direct = g.nodes.filter((n) => !hasNeed.has(n.key));
    const span = (direct.length ? direct : g.nodes).map((n) => row + n.row);
    // Center the project box on the vertical span of its worker children.
    const center = span.length ? (Math.min(...span) + Math.max(...span)) / 2 : row;
    boxes[boxes.length - 1]!.row = center;
    projectRows.push(center);
    for (const n of g.nodes) {
      const col = offset + 1 + n.col;
      maxCol = Math.max(maxCol, col + 1);
      boxes.push({
        key: n.key,
        kind: "job",
        col,
        row: row + n.row,
        label: n.job.id,
        sub: n.job.title || n.job.role,
        stage: stageOf(n.job),
        job: n.job,
      });
      if (!hasNeed.has(n.key)) edges.push({ from: pKey, to: n.key });
    }
    for (const e of g.edges) edges.push(e);
    row += height;
  }
  if (!scope && projects.length) {
    const mid = projectRows.length ? ((projectRows[0] ?? 0) + (projectRows[projectRows.length - 1] ?? 0)) / 2 : 0;
    boxes.unshift({
      key: "home",
      kind: "home",
      col: 0,
      row: mid,
      label: model.home,
      sub: `${projects.length} ${projects.length === 1 ? "project" : "projects"}`,
      tone: model.stale ? "warn" : "ok",
    });
    for (const p of projects) edges.push({ from: "home", to: `project:${p.name}` });
  }
  return { boxes, edges, cols: projects.length ? maxCol : 0, rows: Math.max(row, 1) };
}
