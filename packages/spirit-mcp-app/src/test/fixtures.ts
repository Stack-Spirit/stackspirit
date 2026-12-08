import { vi } from "vitest";

import type { App } from "@modelcontextprotocol/ext-apps";

import type { Controller } from "../controller";

const GIB = 1024 ** 3;
const NOW = "2026-12-02T12:00:00Z";

export function dashboard(scope: string | null = null): Record<string, unknown> {
  const all = [
    {
      name: "alpha",
      state: "active",
      jobs_by_state: { running: 1, ready: 2, pending: 1, done: 5, parked: 1 },
      running: [{ job: "a-1", role: "worker", executor: "claude-sonnet", node: "home", age_secs: 3725 }],
      blocked: [{ job: "a-9", state: "parked", reason: "needs owner", detail: "", since: NOW }],
      queue: [
        { job: "a-2", title: "Add parser", role: "worker", state: "ready", age_secs: 60 },
        { job: "a-3", title: "Wire parser", role: "worker", state: "pending", age_secs: 30, needs: ["a-2"], waiting_reason: "deps" },
        { job: "a-4", title: "Check parser", role: "verifier", state: "reviewing", age_secs: 10 },
      ],
      last_merge: { job: "a-0", commit: "deadbeefcafe", at: NOW },
    },
    {
      name: "beta",
      state: "active",
      jobs_by_state: { ready: 1, done: 2 },
      running: [],
      blocked: [],
      queue: [{ job: "b-1", title: "Beta thing", role: "worker", state: "ready", age_secs: 5 }],
      last_merge: null,
    },
  ];
  const projects = scope ? all.filter((p) => p.name === scope) : all;
  return {
    snapshot: {
      snapshot: {
        home: "vps-meadow",
        generated_at: NOW,
        supervisor: { running: true, paused: false, started_at: "2026-12-02T09:00:00Z" },
        projects,
        sessions: [
          {
            id: "s1",
            project: "alpha",
            role: "keeper",
            title: "alpha orchestrator",
            state: "running",
            node: "home",
            owner: {
              kind: "antigravity",
              label: "Antigravity",
              node: "macbook",
              activity: "working",
              epoch: 7,
              heartbeat_at: "2026-12-02T11:59:30Z",
            },
          },
          {
            id: "s2",
            project: null,
            title: "global orchestrator",
            state: "idle",
            node: "home",
            owner: { kind: "desktop", node: "macbook", activity: "idle", epoch: 2, heartbeat_at: "2026-12-02T11:59:00Z" },
          },
          { id: "s3", title: "old transcript", state: "closed", node: "home", owner: { kind: "chat" } },
        ],
      },
      source: "local",
      fetched_at: NOW,
      stale: false,
    },
    capacity: {
      host: {
        mem_total_bytes: 16 * GIB,
        mem_available_bytes: 4 * GIB,
        load1: 1.5,
        cpu_count: 4,
        disk_free_home_bytes: 42 * GIB,
        disk_total_home_bytes: 100 * GIB,
      },
      target: { target_workers: 3, advised_workers: 2, is_override: true },
      brakes: { active: false, reasons: [] },
      min_disk_bytes: 5 * GIB,
    },
    queue: [],
    inbox: [
      { id: "ibx-1", project: "alpha", job_id: "a-1", kind: "question", title: "Pick a db", body: "Postgres or SQLite?", options: ["Postgres", "SQLite"], state: "open", created_at: "2026-12-02T11:00:00Z" },
      { id: "ibx-2", project: "beta", job_id: null, kind: "approval", title: "Approve deploy", body: "Ship beta?", state: "open", created_at: "2026-12-02T11:30:00Z" },
      { id: "ibx-0", project: "alpha", kind: "question", title: "Old answered", body: "ancient", state: "answered", created_at: "2026-12-01T11:00:00Z" },
    ],
    project_scope: scope,
    mode: scope ? "project" : "global",
  };
}

export function toolResult(data: unknown) {
  return { content: [{ type: "text", text: "ok" }], structuredContent: data as Record<string, unknown> };
}

type Handler<T> = ((p: T) => void) | undefined;

export interface FakeApp {
  app: App;
  calls: { name: string; arguments?: Record<string, unknown> }[];
  callServerTool: ReturnType<typeof vi.fn>;
  sendMessage: ReturnType<typeof vi.fn>;
  updateModelContext: ReturnType<typeof vi.fn>;
  fireResult(data: unknown): void;
  fireContext(ctx: Record<string, unknown>): void;
  handlers: {
    ontoolinput: Handler<{ arguments?: Record<string, unknown> }>;
    ontoolresult: Handler<unknown>;
    ontoolcancelled: Handler<unknown>;
    onhostcontextchanged: Handler<Record<string, unknown>>;
  };
}

export function fakeApp(opts: { caps?: Record<string, unknown>; ctx?: Record<string, unknown>; respond?: (name: string, args: Record<string, unknown>) => unknown } = {}): FakeApp {
  const calls: FakeApp["calls"] = [];
  const listeners = new Set<(c: Record<string, unknown>) => void>();
  const callServerTool = vi.fn(async (params: { name: string; arguments?: Record<string, unknown> }) => {
    calls.push(params);
    const out = opts.respond ? opts.respond(params.name, params.arguments ?? {}) : toolResult(dashboard(null));
    if (out instanceof Error) throw out;
    return out;
  });
  const sendMessage = vi.fn(async () => ({}));
  const updateModelContext = vi.fn(async () => ({}));
  const fake = {
    ontoolinput: undefined as Handler<{ arguments?: Record<string, unknown> }>,
    ontoolresult: undefined as Handler<unknown>,
    ontoolcancelled: undefined as Handler<unknown>,
    onhostcontextchanged: undefined as Handler<Record<string, unknown>>,
    callServerTool,
    sendMessage,
    updateModelContext,
    getHostCapabilities: () => opts.caps ?? { message: { text: {} }, updateModelContext: { text: {} } },
    getHostContext: () => opts.ctx ?? { theme: "light" },
    addEventListener: (_n: string, l: (c: Record<string, unknown>) => void) => listeners.add(l),
    removeEventListener: (_n: string, l: (c: Record<string, unknown>) => void) => listeners.delete(l),
  };
  return {
    app: fake as unknown as App,
    calls,
    callServerTool,
    sendMessage,
    updateModelContext,
    fireResult: (data) => fake.ontoolresult?.(toolResult(data)),
    fireContext: (ctx) => {
      fake.onhostcontextchanged?.(ctx);
      for (const l of listeners) l(ctx);
    },
    get handlers() {
      return fake;
    },
  } as FakeApp;
}

export type { Controller };
