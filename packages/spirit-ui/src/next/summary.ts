import { harnessLabel, executorProviderLabel } from "../domain/executor";
import type {
  FleetView,
  MergeView,
  InboxItemView,
  JobCardView,
  JobLanes,
  WorkerCardView,
} from "../bridge/wire";

/** What the sidebar tree and the server page show for one project. */
export interface ProjectSummary {
  name: string;
  state: string;
  running: number;
  /** Ready-lane jobs whose dependencies are met. */
  ready: number;
  /** Ready-lane jobs queued behind another job (`pending`). */
  queued: number;
  review: number;
  blocked: number;
  /** Real completed count from `jobs_by_state` (done + replanned). */
  done: number;
  cancelled: number;
  lastMerge: MergeView | null;
  inbox: number;
}

export type LaneKey = "running" | "ready" | "review_fix" | "parked_blocked" | "done";
export type NodeTone = "ok" | "neutral" | "info" | "warn" | "danger" | "faint";

/** Lanes in the order the node map and row filters show them. */
export const LANE_INFO: ReadonlyArray<{ key: LaneKey; label: string; tone: NodeTone }> = [
  { key: "running", label: "Running", tone: "ok" },
  { key: "ready", label: "Ready / Queued", tone: "neutral" },
  { key: "review_fix", label: "In review / fixing", tone: "info" },
  { key: "parked_blocked", label: "Needs attention", tone: "warn" },
  { key: "done", label: "Done", tone: "faint" },
];

/** Lanes shown by default; `done` lives behind the History tab. */
export const ACTIVE_LANES: ReadonlyArray<LaneKey> = ["running", "ready", "review_fix", "parked_blocked"];

export interface ProjectJob {
  lane: LaneKey;
  job: JobCardView;
  /** Set on the promoted Review/Fix card: the calm `Build ✓ → Review` stage trail. */
  stageTrail?: string;
  /** The finished parent job this promoted active stage replaced in Active views. */
  promotedFrom?: string;
}

export function openInbox(fleet: FleetView | null, project?: string | null): InboxItemView[] {
  if (!fleet) return [];
  return fleet.inbox.filter(
    (item) => item.state === "open" && (project === undefined || item.project === project),
  );
}

function laneJobs(lanes: JobLanes, key: LaneKey): JobCardView[] {
  return lanes[key];
}

/** Rank of a `-fix-N` / `-verify-N[-gK][-rM]` attempt: generation, then index, then retry. */
function childRank(jobId: string): { parent: string; kind: string; rank: [number, number, number] } | null {
  const match = /^(.+)-(fix|verify)-(\d+)(?:-g(\d+))?(?:-r(\d+))?$/.exec(jobId);
  if (!match) return null;
  return {
    parent: match[1] ?? "",
    kind: match[2] ?? "",
    rank: [Number(match[4] ?? 0), Number(match[3]), Number(match[5] ?? 0)],
  };
}

function rankGreater(a: [number, number, number], b: [number, number, number]): boolean {
  for (let i = 0; i < 3; i += 1) {
    if (a[i] !== b[i]) return (a[i] ?? 0) > (b[i] ?? 0);
  }
  return false;
}

/**
 * A retired failed/cancelled/stalled `*-fix-N` or `*-verify-N` child: it can no longer need a
 * decision, so Needs attention and the work graph hide it. It is retired unless its parent is
 * still active (running, ready, review/fix, or parked) and no newer sibling attempt exists.
 * Parked jobs and non-child jobs always stay visible. Mirrors the MCP App's `withoutRetired`.
 */
export function isRetiredChild(job: JobCardView, fleet: FleetView): boolean {
  if (!/fail|cancel|stall/i.test(job.state)) return false;
  const child = childRank(job.job_id);
  if (!child) return false;
  const sameProject = (card: JobCardView) => card.project === job.project;
  const parentActive =
    [...fleet.lanes.running, ...fleet.lanes.ready, ...fleet.lanes.review_fix].some(
      (card) => sameProject(card) && card.job_id === child.parent,
    ) ||
    fleet.lanes.parked_blocked.some(
      (card) => sameProject(card) && card.job_id === child.parent && card.state === "parked",
    );
  if (!parentActive) return true;
  const cards = [
    ...fleet.lanes.running,
    ...fleet.lanes.ready,
    ...fleet.lanes.review_fix,
    ...fleet.lanes.parked_blocked,
    ...fleet.lanes.done,
    ...(fleet.lanes.history ?? []),
  ];
  return cards.some((card) => {
    if (!sameProject(card)) return false;
    const other = childRank(card.job_id);
    return (
      other !== null &&
      other.parent === child.parent &&
      other.kind === child.kind &&
      rankGreater(other.rank, child.rank)
    );
  });
}

/** Every active job of a project, before any stage promotion. */
function rawProjectJobs(fleet: FleetView | null, project: string | null): ProjectJob[] {
  if (!fleet) return [];
  return LANE_INFO.filter(({ key }) => ACTIVE_LANES.includes(key)).flatMap(({ key }) =>
    laneJobs(fleet.lanes, key)
      .filter((job) => project === null || job.project === project)
      .filter((job) => key !== "parked_blocked" || !isRetiredChild(job, fleet))
      .map((job) => ({ lane: key, job })),
  );
}

/** A `*-verify-N` / `*-fix-N` child split into its parent and loop position. */
export interface StageChild {
  parentId: string;
  stage: "review" | "fix";
  round: number;
}

const STAGE_CHILD = /^(.+)-(verify|fix)-(\d+)(?:-g\d+)?(?:-r\d+)?$/;

/** Parses a Review/Fix child id, including StackSpirit's `-gN` generation and `-rN` retry suffixes. */
export function parseStageChild(jobId: string): StageChild | null {
  const match = STAGE_CHILD.exec(jobId);
  if (!match) return null;
  const round = Number.parseInt(match[3] ?? "", 10);
  if (!Number.isSafeInteger(round) || round < 0) return null;
  return {
    parentId: match[1] ?? "",
    stage: match[2] === "fix" ? "fix" : "review",
    round,
  };
}

function isExecutingStage(item: ProjectJob): boolean {
  return item.lane === "running" || item.lane === "review_fix";
}

interface StagePromotion {
  parent: ProjectJob;
  child: ProjectJob;
  stage: StageChild;
}

function isLaterStage(candidate: StageChild, current: StageChild): boolean {
  if (candidate.round !== current.round) return candidate.round > current.round;
  return candidate.stage === "fix" && current.stage === "review";
}

/** One active Review/Fix child per finished parent, choosing the latest loop round. */
function stagePromotions(jobs: ProjectJob[]): Map<string, StagePromotion> {
  const byId = new Map<string, ProjectJob>();
  for (const item of jobs) if (!byId.has(item.job.job_id)) byId.set(item.job.job_id, item);
  const promotions = new Map<string, StagePromotion>();
  for (const child of jobs) {
    if (!isExecutingStage(child)) continue;
    const stage = parseStageChild(child.job.job_id);
    if (!stage) continue;
    const parent = byId.get(stage.parentId);
    if (!parent || !isExecutingStage(parent)) continue;
    const current = promotions.get(stage.parentId);
    if (!current || isLaterStage(stage, current.stage)) {
      promotions.set(stage.parentId, { parent, child, stage });
    }
  }
  return promotions;
}

/** `Build ✓ → Review` / `Build ✓ → Review ✗ → Fix 1` for a promoted active stage. */
export function stageTrailLabel(parent: JobCardView, stage: StageChild): string {
  const parts = [`${KIND_LABEL[dagKind(parent.kind)]} ✓`];
  if (stage.stage === "fix") {
    for (let round = 0; round < stage.round; round += 1) {
      parts.push("Review ✗");
      if (round < stage.round - 1) parts.push(`Fix ${round + 1} ✓`);
    }
    parts.push(`Fix ${stage.round}`);
  } else {
    for (let round = 0; round < stage.round; round += 1) {
      parts.push("Review ✗", `Fix ${round + 1} ✓`);
    }
    parts.push("Review");
  }
  return parts.join(" → ");
}

/**
 * Promotes a finished parent's active Review/Fix child into the parent's place:
 * the parent leaves the Active graph, the child inherits the parent's upstream needs,
 * and downstream jobs that needed the parent now follow the active stage.
 */
export function promoteActiveStages(jobs: ProjectJob[]): ProjectJob[] {
  const promotions = stagePromotions(jobs);
  if (promotions.size === 0) return jobs;
  const byChild = new Map<string, StagePromotion>();
  for (const promotion of promotions.values()) byChild.set(promotion.child.job.job_id, promotion);

  const resolveNeed = (need: string, selfId: string): string[] => {
    const promotion = promotions.get(need);
    if (!promotion) return need === selfId ? [] : [need];
    if (promotion.child.job.job_id === selfId) {
      return (promotion.parent.job.needs ?? []).flatMap((upstream) =>
        resolveNeed(upstream, selfId),
      );
    }
    return [promotion.child.job.job_id];
  };

  const rewrite = (item: ProjectJob, promotion?: StagePromotion): ProjectJob => {
    const ownNeeds = item.job.needs ?? [];
    const parentId = promotion?.parent.job.job_id;
    const source = promotion
      ? [...(promotion.parent.job.needs ?? []), ...ownNeeds.filter((need) => need !== parentId)]
      : ownNeeds;
    const needs: string[] = [];
    for (const need of source) {
      for (const resolved of resolveNeed(need, item.job.job_id)) {
        if (!needs.includes(resolved)) needs.push(resolved);
      }
    }
    const changed = needs.length !== ownNeeds.length || needs.some((need, index) => need !== ownNeeds[index]);
    const next: ProjectJob = {
      lane: item.lane,
      job: changed ? { ...item.job, needs } : item.job,
    };
    if (promotion) {
      next.stageTrail = stageTrailLabel(promotion.parent.job, promotion.stage);
      next.promotedFrom = promotion.parent.job.job_id;
    } else if (item.stageTrail) {
      next.stageTrail = item.stageTrail;
      next.promotedFrom = item.promotedFrom;
    }
    return next;
  };

  const out: ProjectJob[] = [];
  const inserted = new Set<string>();
  for (const item of jobs) {
    const id = item.job.job_id;
    const promotion = promotions.get(id);
    if (promotion) {
      if (!inserted.has(promotion.child.job.job_id)) {
        out.push(rewrite(promotion.child, promotion));
        inserted.add(promotion.child.job.job_id);
      }
      continue;
    }
    // A promoted child is placed at its parent's slot, never where it happened to sort.
    if (byChild.has(id)) continue;
    out.push(rewrite(item));
    inserted.add(id);
  }
  for (const promotion of promotions.values()) {
    if (inserted.has(promotion.child.job.job_id)) continue;
    out.push(rewrite(promotion.child, promotion));
    inserted.add(promotion.child.job.job_id);
  }
  return out;
}

/** Every job of a project (or of all projects when `project` is null), tagged with its lane. */
export function projectJobs(fleet: FleetView | null, project: string | null): ProjectJob[] {
  return promoteActiveStages(rawProjectJobs(fleet, project));
}

/** Given workers exclude a parent that is only waiting for its active Review/Fix child. */
export function activeRunningWorkers(
  fleet: FleetView | null,
  project: string | null = null,
): WorkerCardView[] {
  if (!fleet) return [];
  const names = project ? [project] : fleet.projects.map((item) => item.name);
  const hidden = new Set<string>();
  for (const name of names) {
    for (const parentId of stagePromotions(rawProjectJobs(fleet, name)).keys()) {
      hidden.add(`${name}\u0000${parentId}`);
    }
  }
  return fleet.running.filter(
    (worker) =>
      (project === null || worker.project === project) &&
      !hidden.has(`${worker.project}\u0000${worker.job_id}`),
  );
}

/** Historical work for the History tab: cancelled jobs and past gate failures. */
export function historyJobs(fleet: FleetView | null, project: string | null): JobCardView[] {
  if (!fleet) return [];
  return [...(fleet.lanes.history ?? []), ...fleet.lanes.done].filter(
    (job) => project === null || job.project === project,
  );
}

export function findJob(fleet: FleetView | null, project: string, jobId: string): ProjectJob | null {
  const active = projectJobs(fleet, project).find((item) => item.job.job_id === jobId);
  if (active) return active;
  // A finished parent leaves Active views but stays inspectable when it is selected.
  return rawProjectJobs(fleet, project).find((item) => item.job.job_id === jobId) ?? null;
}

/** A job reads as failed when StackSpirit put it in the attention lane with a failure state. */
export function jobTone(item: ProjectJob): NodeTone {
  if (item.lane === "parked_blocked" && /fail|error|crash/i.test(item.job.state)) return "danger";
  return LANE_INFO.find((lane) => lane.key === item.lane)?.tone ?? "neutral";
}

/** Concise provider and model for an active job, or null when no executor is known. */
export function providerModel(job: JobCardView): string | null {
  const executor = job.executor;
  if (!executor) return null;
  const display = executor.display || executor.model;
  if (!display) return null;
  const parts = [executorProviderLabel(executor.provider), harnessLabel(executor.harness), display].filter(
    (part, index, all) => part && part !== "unknown" && all.indexOf(part) === index,
  );
  return parts.join(" · ");
}

/** Current phase of an active job: running, stalled, gating, reviewing or fixing. */
export function jobPhase(item: ProjectJob): string | null {
  const { job } = item;
  if (item.lane === "running") return job.state === "stalled" ? "stalled" : "running";
  if (item.lane === "review_fix") return /^(gating|reviewing|fixing)$/.test(job.state) ? job.state : "gating";
  return null;
}

/** Why the dispatcher holds a queued job. Unknown kinds from newer runtimes fall back to StackSpirit text. */
export interface WaitReasonView {
  kind: "slots" | "owns" | "deps" | "provider" | "profile" | "limit" | "capacity" | (string & {});
  /** Jobs or providers involved: blocking jobs, unmet dependencies, the limited provider. */
  with?: string[];
  /** Safe extra text, such as overlapping globs. */
  detail?: string | null;
}

/** A job card that may carry the typed `wait_reason`; older bridges omit it. */
export type JobWithWait = JobCardView & { wait_reason?: WaitReasonView | null };

/**
 * Why a queued job is waiting. Prefers the runtime's typed `wait_reason`, then StackSpirit's
 * `waiting_reason` text, then the queue state. `freeWorkers` (when known) stops the fallback
 * from ever claiming a slot shortage while slots are free.
 */
export function waitReason(job: JobWithWait, freeWorkers?: number): string {
  const typed = job.wait_reason;
  const who = typed?.with?.filter(Boolean).join(", ") ?? "";
  switch (typed?.kind) {
    case "owns":
      if (who) return `Held for shared files in use by ${who}`;
      break;
    case "deps":
      if (who) return `Queued behind ${who}`;
      break;
    case "slots":
      return "No free worker slot yet";
    case "limit":
      return who ? `The ${who} limit has to reset first` : "A provider limit has to reset first";
    case "provider":
      return who ? `No free ${who} session yet` : "No free provider session yet";
    case "profile":
      return who ? `The ${who} profile has to be configured first` : "Its profile has to be configured first";
    case "capacity":
      return "No free capacity yet";
  }
  const reason = job.reason?.trim();
  if (reason) return reason;
  if (job.state === "pending") return "Queued behind its dependencies";
  return freeWorkers !== undefined && freeWorkers > 0
    ? "Ready; the dispatcher has not started it yet"
    : "No free worker slot yet";
}

/** Job state wording: `pending` (held by `needs`) is Queued; anything else in the ready lane is Ready. */
export function readyOrQueued(job: JobCardView): "Ready" | "Queued" {
  return job.state === "pending" ? "Queued" : "Ready";
}

/** Badge label for a job: Ready/Queued for the ready lane, otherwise its lane label. */
export function jobStateLabel(item: ProjectJob): string {
  if (item.lane === "ready") return readyOrQueued(item.job);
  return LANE_INFO.find((entry) => entry.key === item.lane)?.label ?? item.job.state;
}

export function jobName(job: JobCardView): string {
  return job.title?.trim() || job.job_id;
}

export function projectSummaries(fleet: FleetView | null): ProjectSummary[] {
  if (!fleet) return [];
  const count = (list: Array<{ project: string }>, name: string) =>
    list.filter((item) => item.project === name).length;
  const running = activeRunningWorkers(fleet);
  return fleet.projects.map((project) => ({
    name: project.name,
    state: project.state,
    running: count(running, project.name),
    ready: count(fleet.lanes.ready.filter((job) => job.state !== "pending"), project.name),
    queued: count(fleet.lanes.ready.filter((job) => job.state === "pending"), project.name),
    review:
      (project.jobs_by_state.gating ?? 0) +
      (project.jobs_by_state.reviewing ?? 0) +
      (project.jobs_by_state.fixing ?? 0),
    blocked: fleet.lanes.parked_blocked.filter(
      (job) => job.project === project.name && !isRetiredChild(job, fleet),
    ).length,
    done: (project.jobs_by_state.done ?? 0) + (project.jobs_by_state.replanned ?? 0),
    cancelled: project.jobs_by_state.cancelled ?? 0,
    lastMerge: project.last_merge ?? null,
    inbox: openInbox(fleet, project.name).length,
  }));
}

/** Fraction used, clamped to 0..1, or null when the total is unknown. */
export function usedRatio(free: number | null | undefined, total: number | null | undefined): number | null {
  if (free == null || total == null || total <= 0) return null;
  return Math.min(1, Math.max(0, 1 - free / total));
}

export function meterTone(ratio: number | null): "" | "warn" | "danger" {
  if (ratio == null) return "";
  if (ratio >= 0.9) return "danger";
  if (ratio >= 0.75) return "warn";
  return "";
}

// ---- Dependency-DAG layout (Structure map and Whiteboard) ----
/** What kind of session a node is: the orchestrator root, a Build worker, a Review verifier, or a Fix round. */
export type DagKind = "root" | "build" | "review" | "fix";
/** Whether the session is running now, waiting in the queue, or stopped and needing a decision. */
export type DagState = "root" | "active" | "queued" | "attention";

export interface DagNode {
  id: string;
  label: string;
  /** Short title shown in compact mode next to the id. */
  title: string;
  kind: DagKind;
  state: DagState;
  /** Badge wording: Ready or Queued for waiting jobs, else the state label. */
  stateLabel: string;
  tone: NodeTone;
  /** Verbose metadata line: phase, provider, harness and model, or the wait reason. */
  sub: string;
  /** Provider · harness · model, when an executor is known. */
  model: string | null;
  wait: string | null;
  /** Compact Build ✓ → Review trail when this node is a promoted active stage. */
  stageTrail: string | null;
  col: number;
  row: number;
  x: number;
  y: number;
  needs: string[];
}

export interface DagEdge {
  id: string;
  from: string;
  to: string;
  /** SVG cubic Bézier path from the parent's right edge to the child's left edge. */
  path: string;
}

export interface DagLayout {
  nodes: DagNode[];
  edges: DagEdge[];
  width: number;
  height: number;
  nodeW: number;
  nodeH: number;
  /** Number of job nodes, excluding the root. */
  jobCount: number;
}

/** More than this many job nodes switches the embedded map to compact nodes. */
export const COMPACT_JOB_THRESHOLD = 5;
/** Container widths below this (px) also switch to compact nodes. */
export const COMPACT_WIDTH = 520;

const PAD = 18;
const COL_GAP = 64;
const ROW_GAP = 12;
const SIZES = {
  full: { w: 236, h: 62 },
  compact: { w: 156, h: 30 },
};

export function dagKind(kind: string): DagKind {
  if (kind === "verify") return "review";
  if (kind === "fix") return "fix";
  return "build";
}

export const KIND_LABEL: Record<DagKind, string> = { root: "Orchestrator", build: "Build", review: "Review", fix: "Fix" };
export const STATE_LABEL: Record<DagState, string> = {
  root: "Active",
  active: "Active",
  queued: "Ready / Queued",
  attention: "Needs attention",
};

function dagState(item: ProjectJob): DagState {
  if (item.lane === "running" || item.lane === "review_fix") return "active";
  if (item.lane === "ready") return "queued";
  return "attention";
}

/**
 * Lays active and queued jobs out as a left-to-right dependency DAG. The orchestrator
 * is column 0; a job sits one column right of its deepest upstream job that is itself
 * in the graph. Jobs with no upstream in the graph (active work, and queued work that
 * waits only on capacity) hang directly off the root in column 1. Upstream ids that
 * are not in the graph (finished jobs) are ignored.
 */
export function layoutDag(
  project: string,
  rootSub: string,
  jobs: ProjectJob[],
  compact: boolean,
): DagLayout {
  const stagedJobs = promoteActiveStages(jobs);
  // A compact card with a stage trail needs one extra line; every node in the graph
  // shares the height so the columns stay aligned.
  const stageHeight = stagedJobs.some((item) => item.stageTrail) ? 14 : 0;
  const size = compact ? { ...SIZES.compact, h: SIZES.compact.h + stageHeight } : SIZES.full;
  const byId = new Map<string, ProjectJob>();
  for (const item of stagedJobs) if (!byId.has(item.job.job_id)) byId.set(item.job.job_id, item);
  const upstream = (id: string): string[] =>
    (byId.get(id)?.job.needs ?? []).filter((need, i, all) => need !== id && byId.has(need) && all.indexOf(need) === i);

  const colOf = new Map<string, number>();
  const visiting = new Set<string>();
  const column = (id: string): number => {
    const known = colOf.get(id);
    if (known !== undefined) return known;
    if (visiting.has(id)) return 1; // dependency cycle: break it
    visiting.add(id);
    const col = upstream(id).reduce((max, need) => Math.max(max, column(need) + 1), 1);
    visiting.delete(id);
    colOf.set(id, col);
    return col;
  };
  for (const id of byId.keys()) column(id);

  const maxCol = Math.max(0, ...colOf.values());
  const columns: string[][] = Array.from({ length: maxCol + 1 }, () => []);
  for (const id of byId.keys()) columns[colOf.get(id) ?? 1]?.push(id);

  // Order each column by the mean row of its parents so edges cross as little as possible.
  const rowOf = new Map<string, number>();
  columns.forEach((ids, col) => {
    if (col === 0) return;
    const score = (id: string) => {
      const parents = upstream(id);
      if (parents.length === 0) return -1;
      return parents.reduce((sum, p) => sum + (rowOf.get(p) ?? 0), 0) / parents.length;
    };
    const order = new Map(ids.map((id, i) => [id, i]));
    ids.sort((a, b) => score(a) - score(b) || (order.get(a) ?? 0) - (order.get(b) ?? 0));
    ids.forEach((id, row) => rowOf.set(id, row));
  });

  const tallest = Math.max(1, ...columns.slice(1).map((ids) => ids.length));
  const innerH = tallest * size.h + (tallest - 1) * ROW_GAP;
  const colX = (col: number) => PAD + col * (size.w + COL_GAP);
  const colY = (col: number, row: number) => {
    const count = columns[col]?.length ?? 1;
    const colH = count * size.h + (count - 1) * ROW_GAP;
    return PAD + (innerH - colH) / 2 + row * (size.h + ROW_GAP);
  };

  const nodes: DagNode[] = [
    {
      id: "orchestrator",
      label: `${project} orchestrator`,
      title: `${project} orchestrator`,
      kind: "root",
      state: "root",
      stateLabel: STATE_LABEL.root,
      tone: "ok",
      sub: rootSub,
      model: null,
      wait: null,
      stageTrail: null,
      col: 0,
      row: 0,
      x: colX(0),
      y: PAD + (innerH - size.h) / 2,
      needs: [],
    },
  ];
  for (const [id, item] of byId) {
    const col = colOf.get(id) ?? 1;
    const row = rowOf.get(id) ?? 0;
    const state = dagState(item);
    const model = providerModel(item.job);
    const wait = state === "queued" ? waitReason(item.job) : null;
    const phase = jobPhase(item);
    nodes.push({
      id,
      label: id,
      title: jobName(item.job),
      kind: dagKind(item.job.kind),
      state,
      stateLabel: state === "queued" ? readyOrQueued(item.job) : STATE_LABEL[state],
      tone: jobTone(item),
      sub:
        wait !== null
          ? wait
          : [phase, model].filter(Boolean).join(" · ") ||
            (state === "attention" ? (item.job.reason ?? "needs attention") : `${item.job.kind} · ${item.job.role}`),
      model,
      wait,
      stageTrail: item.stageTrail ?? null,
      col,
      row,
      x: colX(col),
      y: colY(col, row),
      needs: upstream(id),
    });
  }

  const at = new Map(nodes.map((n) => [n.id, n]));
  const edges: DagEdge[] = [];
  const connect = (from: DagNode, to: DagNode) => {
    const x1 = from.x + size.w;
    const y1 = from.y + size.h / 2;
    const x2 = to.x;
    const y2 = to.y + size.h / 2;
    const dx = Math.max(24, (x2 - x1) / 2);
    edges.push({
      id: `${from.id}->${to.id}`,
      from: from.id,
      to: to.id,
      path: `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`,
    });
  };
  const root = nodes[0] as DagNode;
  for (const node of nodes.slice(1)) {
    if (node.needs.length === 0) connect(root, node);
    else for (const need of node.needs) connect(at.get(need) as DagNode, node);
  }

  return {
    nodes,
    edges,
    width: PAD * 2 + (maxCol + 1) * size.w + maxCol * COL_GAP,
    height: PAD * 2 + innerH,
    nodeW: size.w,
    nodeH: size.h,
    jobCount: byId.size,
  };
}
