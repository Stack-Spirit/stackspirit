import type { App } from "@modelcontextprotocol/ext-apps";
import { applyDocumentTheme } from "@modelcontextprotocol/ext-apps/react";

import { normalize, type Model } from "./model";

export type AppLike = Pick<
  App,
  | "ontoolinput"
  | "ontoolresult"
  | "ontoolcancelled"
  | "onhostcontextchanged"
  | "callServerTool"
  | "getHostCapabilities"
  | "getHostContext"
  | "sendMessage"
  | "updateModelContext"
>;

/** The only server tools this UI ever calls. Every one is a read. */
export const READ_TOOLS = ["fleet_ui_state", "fleet_status", "fleet_queue", "inbox_list"] as const;
export const INTERVALS = [0, 5000, 10000, 30000] as const;
export const DEFAULT_INTERVAL = 10000;

export interface ControllerState {
  model: Model | null;
  error: string | null;
  cancelled: boolean;
  intervalMs: number;
  /** Project filter; fixed to `project_scope` when the host opened a project orchestrator. */
  filter: string | null;
  scopeLocked: boolean;
  refreshing: boolean;
  hostContext: ReturnType<App["getHostContext"]> | null;
}

type Result = Awaited<ReturnType<App["callServerTool"]>>;

/** Pulls the JSON payload out of a tool result: `structuredContent`, else a JSON text item. */
export function payload(result: Result | undefined): unknown {
  if (!result || result.isError) return undefined;
  if (result.structuredContent) return result.structuredContent;
  for (const item of result.content ?? []) {
    if (item.type === "text") {
      try {
        return JSON.parse(item.text);
      } catch {
        /* Markdown text (fleet_dashboard) is not JSON. */
      }
    }
  }
  return undefined;
}

export class Controller {
  private state: ControllerState;
  private listeners = new Set<() => void>();
  private timer: ReturnType<typeof setTimeout> | null = null;
  private inFlight = false;
  private again = false;
  private started = false;
  private uiStateAbsent = false;
  private readonly onVisibility = () => {
    if (document.hidden) this.clearTimer();
    else if (this.started) void this.refresh();
  };

  constructor(private readonly app: AppLike) {
    this.state = {
      model: null,
      error: null,
      cancelled: false,
      intervalMs: DEFAULT_INTERVAL,
      filter: null,
      scopeLocked: false,
      refreshing: false,
      hostContext: null,
    };
    // All handlers are registered here, before the caller runs `app.connect()`.
    app.ontoolinput = (params) => {
      const project = params.arguments?.project;
      if (typeof project === "string" && project && !this.state.model) {
        this.set({ filter: project, scopeLocked: true });
      }
    };
    app.ontoolresult = (result) => {
      this.ingest(payload(result));
    };
    app.ontoolcancelled = () => {
      this.set({ cancelled: true });
    };
    app.onhostcontextchanged = (ctx) => {
      if (ctx.theme) applyDocumentTheme(ctx.theme);
      this.set({ hostContext: { ...this.state.hostContext, ...ctx } });
    };
    document.addEventListener("visibilitychange", this.onVisibility);
  }

  // --- store -------------------------------------------------------------------------------
  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };
  getState = (): ControllerState => this.state;

  private set(patch: Partial<ControllerState>) {
    this.state = { ...this.state, ...patch };
    for (const l of this.listeners) l();
  }

  // --- lifecycle ---------------------------------------------------------------------------
  /** Call once `app.connect()` resolved. */
  start() {
    if (this.started) return;
    this.started = true;
    const ctx = this.app.getHostContext() ?? null;
    if (ctx?.theme) applyDocumentTheme(ctx.theme);
    this.set({ hostContext: ctx });
    if (this.state.model) this.schedule();
    else void this.refresh();
  }

  dispose() {
    this.started = false;
    this.clearTimer();
    document.removeEventListener("visibilitychange", this.onVisibility);
  }

  // --- data --------------------------------------------------------------------------------
  private ingest(raw: unknown) {
    if (raw === undefined) return;
    const model = normalize(raw);
    const locked = this.state.scopeLocked || model.projectScope !== null;
    this.set({
      model,
      error: null,
      cancelled: false,
      scopeLocked: locked,
      filter: model.projectScope ?? this.state.filter,
    });
    if (this.started) this.schedule();
  }

  private scope(): string | null {
    return this.state.model?.projectScope ?? (this.state.scopeLocked ? this.state.filter : null);
  }

  /** A read-only call; anything outside {@link READ_TOOLS} is refused before it leaves the view. */
  private read(name: (typeof READ_TOOLS)[number], args: Record<string, unknown>) {
    if (!READ_TOOLS.includes(name)) throw new Error(`refused non-read tool ${name}`);
    return this.app.callServerTool({ name, arguments: args });
  }

  /** One serialized refresh loop: a call that arrives while one is running just queues a rerun. */
  async refresh(): Promise<void> {
    if (this.inFlight) {
      this.again = true;
      return;
    }
    this.inFlight = true;
    this.clearTimer();
    this.set({ refreshing: true });
    try {
      const raw = await this.fetchState();
      if (raw !== undefined) this.ingest(raw);
      else this.set({ error: "No data from the StackSpirit server." });
    } catch (e) {
      this.set({ error: e instanceof Error ? e.message : "Refresh failed." });
    } finally {
      this.inFlight = false;
      this.set({ refreshing: false });
      if (this.again) {
        this.again = false;
        void this.refresh();
      } else if (this.started) {
        this.schedule();
      }
    }
  }

  private async fetchState(): Promise<unknown> {
    const scope = this.scope();
    const args = scope ? { project: scope } : {};
    if (!this.uiStateAbsent) {
      try {
        const result = await this.read("fleet_ui_state", args);
        const data = payload(result);
        if (data !== undefined) return data;
        this.uiStateAbsent = true;
      } catch {
        this.uiStateAbsent = true;
      }
    }
    // Fallback: two reads in flight at most, then the inbox.
    const [status, queue] = await Promise.all([
      this.read("fleet_status", args),
      this.read("fleet_queue", args),
    ]);
    const inbox = await this.read("inbox_list", args);
    const snapshot = payload(status);
    if (snapshot === undefined) return undefined;
    return {
      snapshot,
      queue: payload(queue) ?? [],
      inbox: payload(inbox) ?? [],
      project_scope: scope,
      mode: scope ? "project" : "global",
    };
  }

  // --- timer -------------------------------------------------------------------------------
  private clearTimer() {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
  }

  private schedule() {
    this.clearTimer();
    const ms = this.state.intervalMs;
    if (!ms || document.hidden || !this.started) return;
    this.timer = setTimeout(() => void this.refresh(), ms);
  }

  setInterval(ms: number) {
    this.set({ intervalMs: ms });
    if (ms) this.schedule();
    else this.clearTimer();
  }

  setFilter(project: string | null) {
    if (this.state.scopeLocked) return;
    this.set({ filter: project });
  }

  // --- chat actions (never a write tool) --------------------------------------------------
  /**
   * Hands a prompt to the user's conversation. Returns how it went:
   * `sent` (host accepted a message), `copied` (clipboard), or `shown` (copy unavailable).
   */
  async discuss(prompt: string, context: Record<string, unknown>): Promise<"sent" | "copied" | "shown"> {
    const caps = this.app.getHostCapabilities();
    if (caps?.message) {
      try {
        await this.app.sendMessage({ role: "user", content: [{ type: "text", text: prompt }] });
        return "sent";
      } catch {
        /* fall through to copy */
      }
    }
    if (caps?.updateModelContext) {
      try {
        await this.app.updateModelContext({
          content: [{ type: "text", text: prompt }],
          structuredContent: context,
        });
      } catch {
        /* context is best effort */
      }
    }
    try {
      await navigator.clipboard.writeText(prompt);
      return "copied";
    } catch {
      return "shown";
    }
  }

  canMessage(): boolean {
    return Boolean(this.app.getHostCapabilities()?.message);
  }
}
