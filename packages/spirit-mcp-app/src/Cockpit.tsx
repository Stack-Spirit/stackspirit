import { useHostStyles } from "@modelcontextprotocol/ext-apps/react";
import { useEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react";

import type { App } from "@modelcontextprotocol/ext-apps";

import { INTERVALS, type Controller } from "./controller";
import { ageSince, duration, gib, kindLabel, tokens, usd } from "./format";
import {
  LANES,
  projectGraph,
  STAGE_LABEL,
  stageOf,
  structureOf,
  type GraphBox,
  type Job,
  type Lane,
  type Model,
  type ProjectHealth,
} from "./model";
import { SpiritMark } from "./SpiritMark";
import type { InboxRow, SessionCard } from "./types";

type TabId = "overview" | "workers" | "inbox" | "sessions";
type StateFilter = "all" | "running" | "ready" | "blocked" | "waiting";

const LANE_LABEL: Record<Lane, string> = {
  waiting: "Queued",
  ready: "Ready",
  running: "Running",
  verifying: "Verifying",
  blocked: "Blocked",
};

function intervalLabel(ms: number): string {
  return ms === 0 ? "Off" : `${ms / 1000}s`;
}

// --- server name --------------------------------------------------------------------------------
const FALLBACK_SERVER = "Always-On Machine";
const nameKey = (home: string) => `stackspirit.serverName:${home}`;

/** localStorage can throw in sandboxed iframes; every access is guarded. */
function readName(home: string): string | null {
  try {
    const v = window.localStorage.getItem(nameKey(home));
    return v && v.trim() ? v.trim() : null;
  } catch {
    return null;
  }
}
function writeName(home: string, name: string | null) {
  try {
    if (name) window.localStorage.setItem(nameKey(home), name);
    else window.localStorage.removeItem(nameKey(home));
  } catch {
    /* sandboxed: the rename lasts for this session only */
  }
}

/** A friendly host label: a path becomes its last segment. */
export function friendlyHost(home: string | null | undefined): string {
  const h = (home ?? "").trim();
  if (!h) return FALLBACK_SERVER;
  const last = h.split(/[\\/]+/).filter(Boolean).pop();
  return last ?? h;
}

/** The adjustable server display name, keyed by the server's home. */
function useServerName(home: string): { name: string; custom: boolean; rename: (next: string) => void } {
  // The override is remembered with the home it belongs to, so a different server re-reads its own name.
  const [override, setOverride] = useState<{ home: string; name: string | null } | null>(null);
  const custom = override && override.home === home ? override.name : readName(home);
  return {
    name: custom ?? friendlyHost(home),
    custom: custom !== null,
    rename: (next) => {
      const clean = next.trim().slice(0, 60);
      writeName(home, clean || null);
      setOverride({ home, name: clean || null });
    },
  };
}

function ServerName({ name, onRename }: { name: string; onRename: (next: string) => void }) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(name);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (editing) input.current?.select();
  }, [editing]);
  const save = () => {
    onRename(draft);
    setEditing(false);
  };
  if (editing) {
    return (
      <span className="server-edit">
        <input
          ref={input}
          className="server-input"
          aria-label="Server name"
          value={draft}
          maxLength={60}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") save();
            if (e.key === "Escape") setEditing(false);
          }}
        />
        <button type="button" className="btn btn-quiet server-btn" onClick={save}>Save</button>
      </span>
    );
  }
  return (
    <span className="server-name">
      <strong className="home" data-testid="server-name">{name}</strong>
      <button
        type="button"
        className="icon-btn"
        aria-label="Rename server"
        title="Rename server"
        onClick={() => {
          setDraft(name);
          setEditing(true);
        }}
      >
        <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round">
          <path d="M11 2.5l2.5 2.5L5.5 13 2 14l1-3.5z" />
        </svg>
      </button>
    </span>
  );
}

// --- chat action -------------------------------------------------------------------------------
function ChatAction({
  controller,
  label,
  prompt,
  context,
}: {
  controller: Controller;
  label: "Discuss in chat" | "Answer in chat";
  prompt: string;
  context: Record<string, unknown>;
}) {
  const [outcome, setOutcome] = useState<"sent" | "copied" | "shown" | null>(null);
  const direct = controller.canMessage();
  return (
    <div className="chat-action">
      <button
        type="button"
        className="btn"
        onClick={() => {
          void controller.discuss(prompt, context).then(setOutcome);
        }}
      >
        {label}
      </button>
      {outcome === "sent" && <span className="hint" role="status">Sent to chat</span>}
      {outcome === "copied" && <span className="hint" role="status">Copied. Paste it into chat.</span>}
      {(!direct || outcome === "shown") && (
        <input
          className="prompt-line"
          readOnly
          aria-label="Prompt to paste into chat"
          value={prompt}
          onFocus={(e) => e.currentTarget.select()}
        />
      )}
    </div>
  );
}

// --- small pieces -------------------------------------------------------------------------------
function Bar({ pct, label, tone }: { pct: number | null; label: string; tone?: "warn" }) {
  return (
    <div
      className={`bar${tone ? ` bar-${tone}` : ""}`}
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={pct ?? undefined}
    >
      <span style={{ width: `${pct ?? 0}%` }} />
    </div>
  );
}

function Pill({ children, tone }: { children: ReactNode; tone?: string }) {
  return <span className={`pill${tone ? ` pill-${tone}` : ""}`}>{children}</span>;
}

// --- top bar -------------------------------------------------------------------------------------
function TopBar({ model, serverName, onRename, controller, filter, locked, intervalMs, refreshing }: {
  model: Model;
  serverName: string;
  onRename: (next: string) => void;
  controller: Controller;
  filter: string | null;
  locked: boolean;
  intervalMs: number;
  refreshing: boolean;
}) {
  return (
    <header className="topbar">
      <div className="topbar-id">
        <SpiritMark />
        <span className={`dot dot-${model.supervisor}`} aria-hidden="true" />
        <ServerName name={serverName} onRename={onRename} />
        <span className="muted" data-testid="supervisor">{model.supervisor}</span>
        <span className="muted num">up {duration(model.uptimeSecs)}</span>
        <Pill tone={model.stale ? "warn" : "ok"}>{model.stale ? "stale" : "fresh"}</Pill>
      </div>
      <div className="topbar-controls">
        {locked ? (
          <Pill>{filter ?? "All projects"}</Pill>
        ) : (
          <select
            className="select"
            aria-label="Project scope"
            value={filter ?? ""}
            onChange={(e) => controller.setFilter(e.target.value || null)}
          >
            <option value="">All projects</option>
            {model.projects.map((p) => (
              <option key={p.name} value={p.name}>{p.name}</option>
            ))}
          </select>
        )}
        <select
          className="select"
          aria-label="Refresh interval"
          value={intervalMs}
          onChange={(e) => controller.setInterval(Number(e.target.value))}
        >
          {INTERVALS.map((ms) => (
            <option key={ms} value={ms}>{intervalLabel(ms)}</option>
          ))}
        </select>
        <button type="button" className="btn btn-quiet" onClick={() => void controller.refresh()} disabled={refreshing}>
          {refreshing ? "Refreshing" : "Refresh"}
        </button>
        <Pill>Read-only</Pill>
      </div>
    </header>
  );
}

// --- overview ------------------------------------------------------------------------------------
function Metric({ name, value, detail, pct, tone }: {
  name: string;
  value: string;
  detail?: string;
  pct: number | null;
  tone?: "warn";
}) {
  return (
    <div className="metric">
      <div className="metric-head">
        <span className="metric-name">{name}</span>
        <span className="num metric-value">{value}</span>
      </div>
      <Bar pct={pct} label={name} tone={tone} />
      {detail && <div className="muted num small">{detail}</div>}
    </div>
  );
}

function MachineCard({ model }: { model: Model }) {
  const m = model.machine;
  const workersPct = m.workersTarget ? Math.min(100, Math.round((m.workersBusy / m.workersTarget) * 100)) : 0;
  const advisedNote =
    m.advised !== null ? `advised ${m.advised}${m.override ? ", override active" : ""}` : m.override ? "override active" : "";
  const ramText = m.ramTotalGiB === null ? "" : `${gib(m.ramAvailGiB)} available of ${gib(m.ramTotalGiB)}`;
  const coresText =
    m.coresUsed === null
      ? ""
      : `${m.coresUsed.toFixed(1)}${m.cores === null ? "" : ` / ${m.cores}`} cores used`;
  const ramDetail = [ramText, coresText].filter(Boolean).join(" · ") || undefined;
  return (
    <section className="card" aria-label={`${model.home} health`}>
      <h2>{model.home}</h2>
      {m.brake.active && (
        <div className="brake" role="alert">
          <strong>Brake active</strong>
          <span>{m.brake.reasons.length ? m.brake.reasons.join(" · ") : "Capacity is being held back."}</span>
        </div>
      )}
      <div className="metrics">
        <Metric name="Workers" value={`${m.workersBusy} / ${m.workersTarget}`} detail={advisedNote} pct={workersPct} />
        <Metric
          name="RAM"
          value={m.ramPct === null ? "–" : `${m.ramPct}%`}
          detail={ramDetail}
          pct={m.ramPct}
          tone={m.ramPct !== null && m.ramPct >= 90 ? "warn" : undefined}
        />
        {m.diskUsedPct !== null ? (
          <Metric
            name="Disk"
            value={`${m.diskUsedPct}%`}
            detail={`${gib(m.diskUsedGiB)} used of ${gib(m.diskTotalGiB)} · ${gib(m.diskFreeGiB)} free`}
            pct={m.diskUsedPct}
            tone={m.diskUsedPct >= 90 ? "warn" : undefined}
          />
        ) : (
          <Metric name="Disk" value={gib(m.diskFreeGiB) + " free"} detail="total size not reported" pct={m.diskPct} />
        )}
      </div>
    </section>
  );
}

function Segments({ p }: { p: ProjectHealth }) {
  const total = p.running + p.ready + p.blocked + p.done;
  const w = (n: number) => `${total ? (n / total) * 100 : 0}%`;
  return (
    <div className="seg" role="img" aria-label={`${p.running} running, ${p.ready} ready, ${p.blocked} blocked, ${p.done} done`}>
      <span className="seg-running" style={{ width: w(p.running) }} />
      <span className="seg-ready" style={{ width: w(p.ready) }} />
      <span className="seg-blocked" style={{ width: w(p.blocked) }} />
      <span className="seg-done" style={{ width: w(p.done) }} />
    </div>
  );
}

function ProjectCard({ p, onOpen }: { p: ProjectHealth; onOpen: () => void }) {
  return (
    <button type="button" className="card project" onClick={onOpen} aria-label={`Open ${p.name} in Workers & Queue`}>
      <div className="project-head">
        <strong>{p.name}</strong>
        <Pill tone={p.state === "active" ? "ok" : "warn"}>{p.state}</Pill>
      </div>
      <Segments p={p} />
      <div className="counts num small">
        <span>{p.running} running</span>
        <span>{p.ready} ready</span>
        <span>{p.waiting} queued</span>
        <span>{p.blocked} blocked</span>
        <span>{p.done} done</span>
      </div>
      <div className="muted small">
        {p.lastMerge ? (
          <>
            Merged {p.lastMerge.job}
            {p.lastMerge.commit && <code> {p.lastMerge.commit}</code>}
          </>
        ) : (
          "Nothing merged yet"
        )}
      </div>
    </button>
  );
}

function StructureMap({ model, filter }: { model: Model; filter: string | null }) {
  const branches = structureOf(model, filter);
  if (branches.length === 0) return <p className="empty">No projects on this server yet.</p>;
  return (
    <div className="smap" role="group" aria-label="Server structure">
      <div className={`smap-node tone-${model.stale ? "warn" : "ok"}`}>
        <strong>{model.home}</strong>
        <span className="muted small">{branches.length} {branches.length === 1 ? "project" : "projects"}</span>
      </div>
      <div className="smap-branches">
        {branches.map((b) => (
          <div className="smap-branch" key={b.name} data-testid="structure-project">
            <div className={`smap-node tone-${b.tone}`}>
              <strong>{b.name}</strong>
              <span className="muted small">{b.sub}</span>
            </div>
            <div className="smap-leaves">
              {b.leaves.map((l) => (
                <div className={`smap-node smap-leaf tone-${l.tone}`} key={l.id}>
                  <span>{l.label}</span>
                  <span className="muted small">{l.sub}</span>
                </div>
              ))}
              {b.more > 0 && <span className="muted small">+{b.more} more</span>}
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}

function Overview({ model, filter, onInbox, onProject }: {
  model: Model;
  filter: string | null;
  onInbox: () => void;
  onProject: (name: string) => void;
}) {
  const projects = filter ? model.projects.filter((p) => p.name === filter) : model.projects;
  return (
    <div className="stack">
      {model.inbox.length > 0 && (
        <button type="button" className="callout" onClick={onInbox}>
          <strong className="num">{model.inbox.length}</strong>
          <span>{model.inbox.length === 1 ? "open question needs you" : "open questions need you"}</span>
          <span className="callout-go">Open Inbox</span>
        </button>
      )}
      <MachineCard model={model} />
      <section aria-label="Structure">
        <h2>Structure</h2>
        <StructureMap model={model} filter={filter} />
      </section>
      <section aria-label="Projects health">
        <h2>Projects</h2>
        {projects.length === 0 ? (
          <p className="empty">No projects yet.</p>
        ) : (
          <div className="grid">
            {projects.map((p) => (
              <ProjectCard key={p.name} p={p} onOpen={() => onProject(p.name)} />
            ))}
          </div>
        )}
      </section>
    </div>
  );
}

// --- workers & queue -----------------------------------------------------------------------------
const ago = (secs: number | null) => (secs === null ? "–" : `${duration(secs)} ago`);

function tokenLine(job: Job): string {
  const parts = [
    job.tokensInput != null ? `${tokens(job.tokensInput)} in` : null,
    job.tokensOutput != null ? `${tokens(job.tokensOutput)} out` : null,
    job.tokensCacheRead != null ? `${tokens(job.tokensCacheRead)} cache` : null,
  ].filter(Boolean);
  return parts.join(" · ");
}

function activeMeta(job: Job): string {
  const parts = [
    job.executor ?? null,
    job.ageSecs !== null ? `running ${duration(job.ageSecs)}` : null,
    job.lastActiveSecs !== null ? `active ${ago(job.lastActiveSecs)}` : null,
  ].filter(Boolean);
  return parts.join(" · ");
}

function SlotCard({ index, job }: { index: number; job: Job | null }) {
  if (!job) {
    return (
      <div className="slot slot-idle" aria-label={`Slot ${index} idle`}>
        <span className="muted small">Slot {index}</span>
        <span className="muted">Idle</span>
      </div>
    );
  }
  return (
    <div className="slot slot-active" aria-label={`Slot ${index} running ${job.id}`}>
      <div className="slot-head">
        <span className="dot dot-running pulse" aria-hidden="true" />
        <strong>{job.id}</strong>
        <StageBadge job={job} />
      </div>
      {job.title ? <div className="small">{job.title}</div> : null}
      <div className="muted small">{[job.project, job.role, job.executor ?? "executor pending"].filter(Boolean).join(" · ")}</div>
      <div className="slot-meta muted small num">
        <span>running {duration(job.ageSecs)}</span>
        {job.lastActiveSecs !== null ? <span>active {ago(job.lastActiveSecs)}</span> : null}
        {tokenLine(job) ? <span>{tokenLine(job)}</span> : null}
        {job.costUsd != null ? <span>{usd(job.costUsd)}</span> : null}
      </div>
    </div>
  );
}

function StageBadge({ job }: { job: Job }) {
  const stage = stageOf(job);
  return <span className={`stage stage-${stage}`}>{STAGE_LABEL[stage]}</span>;
}

type DetailRow = [label: string, value: ReactNode, num?: boolean];

function Rows({ rows }: { rows: (DetailRow | null | false)[] }) {
  return (
    <dl>
      {rows.filter((r): r is DetailRow => Boolean(r)).map(([label, value, isNum]) => (
        <DetailPair key={label} label={label} value={value} isNum={isNum} />
      ))}
    </dl>
  );
}

function DetailPair({ label, value, isNum }: { label: string; value: ReactNode; isNum?: boolean }) {
  return (
    <>
      <dt>{label}</dt>
      <dd className={isNum ? "num" : undefined}>{value}</dd>
    </>
  );
}

function JobDetail({ job, controller, testId }: { job: Job; controller: Controller; testId?: string }) {
  const inFlight = job.lane === "running" || job.lane === "verifying";
  const tok = tokenLine(job);
  const where = [job.node, job.branch].filter(Boolean).join(" · ");
  return (
    <div className="job-detail small" data-testid={testId}>
      <Rows
        rows={[
          ["Title", job.title || "No title"],
          ["Job ID", job.id],
          ["Project", job.project],
          ["Stage", <><StageBadge job={job} /> <span className="muted">{job.state}</span></>],
          ["Role", job.kind ? `${job.role} · ${job.kind}` : job.role],
          ["Model", job.executor ?? "executor pending"],
          [inFlight ? "Running age" : "Age in queue", duration(job.ageSecs), true],
          ["Last active", ago(job.lastActiveSecs), true],
          tok ? ["Tokens", tok, true] : null,
          job.costUsd != null
            ? ["Cost", <>{usd(job.costUsd)}{job.billingMode ? <span className="muted"> · {job.billingMode}</span> : null}</>, true]
            : null,
          where ? ["Node / branch", where] : null,
          [job.lane === "waiting" ? "Queued behind" : "Needs", job.needs.length ? job.needs.join(", ") : "–"],
          [job.lane === "blocked" ? "Block reason" : "Hold reason", job.waitingReason ?? "–"],
        ]}
      />
      <ChatAction
        controller={controller}
        label="Discuss in chat"
        prompt={`Discuss job ${job.id} in project ${job.project} (${job.state}). What is its status and what should happen next?`}
        context={{ kind: "job", project: job.project, job_id: job.id, state: job.state }}
      />
    </div>
  );
}

function JobRow({ job, controller }: { job: Job; controller: Controller }) {
  const [open, setOpen] = useState(false);
  const active = job.lane === "running" || job.lane === "verifying";
  const liveLine = active ? [activeMeta(job), tokenLine(job), job.costUsd != null ? usd(job.costUsd) : ""].filter(Boolean).join(" · ") : "";
  const reason = job.waitingReason ? job.waitingReason.replace(/^(?:\s*waiting\s*:\s*)+/i, "") : "";
  return (
    <li className={`job${active ? " job-active" : ""}`}>
      <button type="button" className="job-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        {active ? <span className="dot dot-running pulse" aria-hidden="true" /> : null}
        <span className="job-id">{job.id}</span>
        <StageBadge job={job} />
      </button>
      <div className="job-title">{job.title || job.project}</div>
      {job.executor ? <div className="job-meta small muted">{job.executor}</div> : null}
      {liveLine ? <div className="job-live small muted num">{liveLine}</div> : null}
      {job.needs.length > 0 && <div className="small muted">{job.lane === "waiting" ? "queued behind" : "needs"} {job.needs.join(", ")}</div>}
      {reason && <div className="small muted">{job.lane === "blocked" ? "blocked" : "hold"}: {reason}</div>}
      {open && <JobDetail job={job} controller={controller} />}
    </li>
  );
}

const BOX_W = 228;
const BOX_H = 60;
const GAP_X = 44;
const GAP_Y = 14;
const COL_W = BOX_W + GAP_X;
const ROW_H = BOX_H + GAP_Y;

function RootDetail({ box, model, jobs }: { box: GraphBox; model: Model; jobs: Job[] }) {
  const m = model.machine;
  const p = model.projects.find((x) => `project:${x.name}` === box.key);
  const merge = p?.lastMerge ? `${p.lastMerge.job}${p.lastMerge.commit ? ` · ${p.lastMerge.commit}` : ""}` : "Nothing merged yet";
  const rows: DetailRow[] =
    box.kind === "project"
      ? [
          ["Project", box.label],
          ["State", p?.state ?? "active"],
          ["Running", String(p?.running ?? 0), true],
          ["Ready", String(p?.ready ?? 0), true],
          ["Queued", String(p?.waiting ?? 0), true],
          ["Attention", String(p?.blocked ?? 0), true],
          ["Done", String(p?.done ?? 0), true],
          ["Last merge", merge],
          ["Workers shown", String(jobs.filter((j) => `project:${j.project}` === box.key).length), true],
        ]
      : [
          ["Server", box.label],
          ["Supervisor", model.supervisor],
          ["Workers", `${m.workersBusy} / ${m.workersTarget}`, true],
          ["RAM", m.ramPct === null ? "–" : `${m.ramPct}%`, true],
          ["Projects", String(model.projects.length), true],
        ];
  return (
    <div className="job-detail small">
      <Rows rows={rows} />
    </div>
  );
}

function WorkerGraph({ model, jobs, filter, controller }: {
  model: Model;
  jobs: Job[];
  filter: string | null;
  controller: Controller;
}) {
  const [selected, setSelected] = useState<string | null>(null);
  const { boxes, edges, cols, rows } = projectGraph(model, jobs, filter);
  if (boxes.length === 0) return <p className="empty">No jobs to graph.</p>;
  const pos = new Map(boxes.map((b) => [b.key, b]));
  const w = cols * COL_W - GAP_X + 8;
  const h = rows * ROW_H - GAP_Y + 8;
  const x = (b: GraphBox) => b.col * COL_W + 4;
  const y = (b: GraphBox) => b.row * ROW_H + 4;
  const pickedBox = selected ? pos.get(selected) ?? null : null;
  const picked = pickedBox?.job ?? null;
  const clip = (t: string, n: number) => (t.length > n ? `${t.slice(0, n - 1)}…` : t);
  const toggle = (key: string) => setSelected(selected === key ? null : key);
  return (
    <>
      <div className="graph-scroll">
        <svg className="graph" width={w} height={h} viewBox={`0 0 ${w} ${h}`} role="img" aria-label="Worker graph">
          {edges.map((e) => {
            const a = pos.get(e.from);
            const b = pos.get(e.to);
            if (!a || !b) return null;
            const x1 = x(a) + BOX_W;
            const y1 = y(a) + BOX_H / 2;
            const x2 = x(b);
            const y2 = y(b) + BOX_H / 2;
            const dx = (x2 - x1) / 2;
            return (
              <path
                key={`${e.from}>${e.to}`}
                className="graph-edge"
                data-testid="graph-edge"
                d={`M${x1} ${y1} C${x1 + dx} ${y1} ${x2 - dx} ${y2} ${x2} ${y2}`}
              />
            );
          })}
          {boxes.map((b) => {
            const transform = `translate(${x(b)} ${y(b)})`;
            if (!b.job) {
              return (
                <g
                  key={b.key}
                  data-testid={b.kind === "home" ? "graph-home" : "graph-project"}
                  className={`graph-node graph-root tone-${b.tone ?? "neutral"}${selected === b.key ? " graph-selected" : ""}`}
                  role="button"
                  tabIndex={0}
                  aria-label={`${b.kind === "home" ? "Server" : "Project"} ${b.label}`}
                  onClick={() => toggle(b.key)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") toggle(b.key);
                  }}
                  transform={transform}
                >
                  <rect width={BOX_W} height={BOX_H} rx="6" />
                  <text x="10" y="21" className="graph-id">{clip(b.label, 26)}</text>
                  <text x="10" y="38" className="graph-sub">{clip(b.sub, 38)}</text>
                </g>
              );
            }
            const job = b.job;
            const stage = b.stage ?? "queued";
            const active = stage === "running" || stage === "reviewing" || stage === "fixing";
            const metaLine = active
              ? activeMeta(job) || [job.state, job.executor].filter(Boolean).join(" · ")
              : [job.state, job.executor].filter(Boolean).join(" · ");
            return (
              <g
                key={b.key}
                className={`graph-node stage-${stage}${selected === b.key ? " graph-selected" : ""}`}
                data-testid="graph-node"
                role="button"
                tabIndex={0}
                aria-label={`Job ${job.id}, ${job.state}`}
                transform={transform}
                onClick={() => toggle(b.key)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") toggle(b.key);
                }}
              >
                <title>{`${job.id} · ${job.project} · ${job.state}${metaLine ? ` · ${metaLine}` : ""}`}</title>
                <rect width={BOX_W} height={BOX_H} rx="6" />
                {active && <circle cx="12" cy="14" r="3.5" className="graph-dot pulse" />}
                <text x={active ? 22 : 10} y="18" className="graph-id">{clip(job.id, 17)}</text>
                <text x={BOX_W - 8} y="18" textAnchor="end" className="graph-badge">{STAGE_LABEL[stage]}</text>
                <text x="10" y="34" className="graph-sub">{clip(job.title || job.role, 31)}</text>
                <text x="10" y="50" className="graph-sub">{clip(metaLine, 31)}</text>
              </g>
            );
          })}
        </svg>
      </div>
      {picked && (
        <div className="card graph-detail" data-testid="graph-detail">
          <JobDetail job={picked} controller={controller} />
        </div>
      )}
      {pickedBox && !picked && (
        <div className="card graph-detail" data-testid="graph-detail">
          <RootDetail box={pickedBox} model={model} jobs={jobs} />
        </div>
      )}
    </>
  );
}

function Workers({ model, filter, controller }: { model: Model; filter: string | null; controller: Controller }) {
  const [state, setState] = useState<StateFilter>("all");
  const [view, setView] = useState<"list" | "graph">("graph");
  const inProject = (j: Job) => !filter || j.project === filter;
  const slots = model.slots.filter((s) => !s.job || inProject(s.job) || !filter);
  const jobs = model.jobs.filter(inProject).filter((j) => state === "all" || j.lane === state);
  const listProjects = [...new Set(jobs.map((j) => j.project))];
  return (
    <div className="stack">
      <section aria-label="Worker slots">
        <h2>Worker slots</h2>
        {slots.length === 0 ? (
          <p className="empty">No worker slots configured.</p>
        ) : (
          <div className="grid grid-slots">
            {slots.map((s, i) => (
              <SlotCard key={i} index={i + 1} job={s.job} />
            ))}
          </div>
        )}
      </section>
      <section aria-label="Pipeline and queue">
        <div className="row-between pipeline-head">
          <h2>Pipeline</h2>
          <div className="seg-toggle" role="group" aria-label="Pipeline view">
            <button type="button" className="btn" aria-pressed={view === "graph"} onClick={() => setView("graph")}>
              Graph
            </button>
            <button type="button" className="btn" aria-pressed={view === "list"} onClick={() => setView("list")}>
              List
            </button>
          </div>
          <select
            className="select"
            aria-label="State filter"
            value={state}
            onChange={(e) => setState(e.target.value as StateFilter)}
          >
            <option value="all">All states</option>
            <option value="running">Running</option>
            <option value="ready">Ready</option>
            <option value="waiting">Queued</option>
            <option value="blocked">Blocked</option>
          </select>
        </div>
        {view === "graph" ? (
          <WorkerGraph model={model} jobs={jobs} filter={filter} controller={controller} />
        ) : listProjects.length === 0 ? (
          <p className="empty">No jobs to list.</p>
        ) : (
          listProjects.map((project) => (
            <div className="lanes-project" key={project} data-project={project}>
              {!filter && <h3 className="lanes-title">{project}</h3>}
              <div className="lanes">
                {LANES.map((lane) => {
                  const inLane = jobs.filter((j) => j.project === project && j.lane === lane);
                  if (inLane.length === 0) return null;
                  return (
                    <div className="lane" key={lane} data-lane={lane}>
                      <h3>
                        {LANE_LABEL[lane]} <span className="num muted">{inLane.length}</span>
                      </h3>
                      <ul>
                        {inLane.map((j) => (
                          <JobRow key={`${j.project}/${j.id}`} job={j} controller={controller} />
                        ))}
                      </ul>
                    </div>
                  );
                })}
              </div>
            </div>
          ))
        )}
      </section>
    </div>
  );
}

// --- inbox ---------------------------------------------------------------------------------------
function InboxTab({ model, filter, controller }: { model: Model; filter: string | null; controller: Controller }) {
  const items = model.inbox.filter((i) => !filter || i.project === filter);
  if (items.length === 0) {
    return (
      <div className="empty-state">
        <strong>Nothing needs you</strong>
        <p className="muted">Open questions and approvals show up here.</p>
      </div>
    );
  }
  const groups = new Map<string, InboxRow[]>();
  for (const item of items) {
    const key = item.project ?? "Global";
    groups.set(key, [...(groups.get(key) ?? []), item]);
  }
  const now = model.receivedAt;
  return (
    <div className="stack">
      {[...groups.entries()].map(([project, rows]) => (
        <section key={project} aria-label={`Inbox for ${project}`}>
          <h2>{project}</h2>
          <ul className="inbox">
            {rows.map((i) => {
              const text = i.body || i.title || "";
              const prompt = `Answer inbox item ${i.id}${i.project ? ` in project ${i.project}` : ""}${
                i.job_id ? ` (job ${i.job_id})` : ""
              }: "${i.title ?? text}". My answer: `;
              return (
                <li key={i.id} className="card">
                  <div className="row-between small muted">
                    <span>{[i.id, i.job_id].filter(Boolean).join(" · ")}</span>
                    <span className="num">{ageSince(i.created_at, now)} ago</span>
                  </div>
                  <p className="inbox-text">{text}</p>
                  {i.options && i.options.length > 0 && <div className="small muted">Options: {i.options.join(" / ")}</div>}
                  <ChatAction
                    controller={controller}
                    label="Answer in chat"
                    prompt={prompt}
                    context={{ kind: "inbox", project: i.project ?? null, inbox_id: i.id, job_id: i.job_id ?? null }}
                  />
                </li>
              );
            })}
          </ul>
        </section>
      ))}
    </div>
  );
}

// --- sessions ------------------------------------------------------------------------------------
function SessionRow({ s, now }: { s: SessionCard; now: number }) {
  const o = s.owner;
  const kind = o?.kind ?? s.active_surface?.kind;
  const node = o?.node ?? s.active_surface?.node ?? s.node;
  const name = o?.label || kindLabel(kind);
  const activity = o?.activity ?? (s.state === "running" ? "working" : "idle");
  const heartbeat = o?.heartbeat_at ?? s.active_surface?.heartbeat_at;
  return (
    <li className="card session">
      <div className="row-between">
        <strong>{[name, node].filter(Boolean).join(" · ")}</strong>
        <Pill tone={activity === "idle" ? undefined : "ok"}>{activity === "idle" ? "Idle" : "Running"}</Pill>
      </div>
      <div className="small muted">{s.title || s.id}{s.project ? ` · ${s.project}` : ""}</div>
      <div className="small num muted">
        {kindLabel(kind)} · epoch {o?.epoch ?? "–"} · heartbeat {ageSince(heartbeat, now)} ago
      </div>
    </li>
  );
}

function Sessions({ model, filter }: { model: Model; filter: string | null }) {
  const now = model.receivedAt;
  const sessions = model.sessions.filter((s) => !filter || s.project === filter);
  if (sessions.length === 0) {
    return (
      <div className="empty-state">
        <strong>No live sessions</strong>
        <p className="muted">Orchestrators that are connected right now appear here.</p>
      </div>
    );
  }
  return (
    <ul className="stack">
      {sessions.map((s) => (
        <SessionRow key={s.id} s={s} now={now} />
      ))}
    </ul>
  );
}

// --- shell ---------------------------------------------------------------------------------------
export function Cockpit({ controller, app }: { controller: Controller; app: App | null }) {
  const state = useSyncExternalStore(controller.subscribe, controller.getState);
  useHostStyles(app, state.hostContext);
  const [tab, setTab] = useState<TabId>("overview");
  const { model: rawModel, filter } = state;
  const server = useServerName(rawModel?.home ?? "");
  // Views show the adjustable display name wherever they would show the server's home.
  const model = useMemo(() => (rawModel ? { ...rawModel, home: server.name } : rawModel), [rawModel, server.name]);

  const inboxCount = useMemo(
    () => (model ? model.inbox.filter((i) => !filter || i.project === filter).length : 0),
    [model, filter],
  );

  if (!model) {
    return (
      <main className="shell">
        <div className="empty-state" role="status">
          <strong>{state.error ? "Can't reach StackSpirit" : "Loading fleet"}</strong>
          <p className="muted">{state.error ?? "Waiting for the first snapshot."}</p>
        </div>
      </main>
    );
  }

  const tabs: { id: TabId; label: string; badge?: number }[] = [
    { id: "overview", label: "Overview" },
    { id: "workers", label: "Workers & Queue" },
    { id: "inbox", label: "Inbox", badge: inboxCount },
    { id: "sessions", label: "Sessions & Surfaces" },
  ];

  return (
    <main className="shell">
      <TopBar
        model={model}
        serverName={server.name}
        onRename={server.rename}
        controller={controller}
        filter={filter}
        locked={state.scopeLocked}
        intervalMs={state.intervalMs}
        refreshing={state.refreshing}
      />
      {state.error && <div className="notice" role="status">{state.error} Showing the last snapshot.</div>}
      {state.cancelled && <div className="notice" role="status">The host cancelled the tool call.</div>}
      <div className="body">
        <nav className="tabs" role="tablist" aria-label="Sections">
          {tabs.map((t) => (
            <button
              key={t.id}
              type="button"
              role="tab"
              id={`tab-${t.id}`}
              aria-selected={tab === t.id}
              aria-controls={`panel-${t.id}`}
              className={`tab${tab === t.id ? " tab-on" : ""}`}
              onClick={() => setTab(t.id)}
            >
              {t.label}
              {t.badge ? <span className="badge num">{t.badge}</span> : null}
            </button>
          ))}
        </nav>
        <div className="panel" role="tabpanel" id={`panel-${tab}`} aria-labelledby={`tab-${tab}`}>
          {tab === "overview" && (
            <Overview
              model={model}
              filter={filter}
              onInbox={() => setTab("inbox")}
              onProject={(name) => {
                controller.setFilter(name);
                setTab("workers");
              }}
            />
          )}
          {tab === "workers" && <Workers model={model} filter={filter} controller={controller} />}
          {tab === "inbox" && <InboxTab model={model} filter={filter} controller={controller} />}
          {tab === "sessions" && <Sessions model={model} filter={filter} />}
        </div>
      </div>
    </main>
  );
}
