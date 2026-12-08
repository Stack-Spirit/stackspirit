import type {
  ActionResult,
  AgentPairInput,
  AgentPairing,
  AgentPathAddInput,
  AgentPathView,
  AppKeyView,
  AsifExportOptions,
  AsifExportResult,
  AsifImportOptions,
  AsifImportResult,
  BackupPolicyView,
  BridgeCapabilities,
  CapacityTargetView,
  CapacityView,
  ChatEvent,
  ChatHarnessSettingsView,
  ChatHarnessView,
  ChatLogPage,
  ChatLogQuery,
  ChatPermissionDecision,
  ChatSendInput,
  ChatSendReceipt,
  ChatSessionView,
  ChatStartInput,
  ClusterConfigView,
  ClusterFormInput,
  ClusterFormedView,
  ClusterPromoteInput,
  ClusterPromoteOutcome,
  ClusterStateView,
  ConnectionSnapshot,
  DaemonHealth,
  EngineStatus,
  ExternalHarness,
  ExternalHarnessKind,
  FleetView,
  GateSnapshot,
  HarnessConnectOutcome,
  HarnessConnectStarted,
  HarnessListView,
  HarnessManifest,
  CliScanReport,
  ConnectionScope,
  HarnessConnectionEntry,
  UnifiedCliReport,
  HarnessProbeReport,
  McpInventory,
  ToggleHarnessMcpInput,
  HarnessTarget,
  HostDraft,
  HostKeyPin,
  HostKeyScan,
  HostProfile,
  HostProfilePatch,
  HostProbe,
  InboxItemView,
  JobAction,
  JobDetailView,
  KeyStatus,
  LocalAgentView,
  LocalOrchestratorOverview,
  ModelChoice,
  NewHostProfile,
  OnboardingInstallInput,
  OnboardingInstallOutcome,
  OrchestratorMoveTarget,
  OrchestratorNewInput,
  OrchestratorView,
  ProjectAddInput,
  GcReportView,
  BrainGraphView,
  BrainModelView,
  BrainRecallView,
  BrainReflectView,
  BrainSidecarView,
  BrainSnapshotView,
  BrainStatusView,
  HeadroomStatusView,
  HistoryJobView,
  ProjectAddOutcome,
  RawDocument,
  RemoteDeleteInput,
  RemoteDirListing,
  RemoteDownloadOutcome,
  RemoteFileOutcome,
  RemoteMoveInput,
  RemotePreview,
  RemoteUploadOutcome,
  SecretListView,
  SecretRemoveOutcome,
  SecretSetInput,
  SecretSetOutcome,
  SessionCardView,
  SessionTailView,
  SessionTakeoverResult,
  SessionId,
  SetTargetInput,
  StateEvent,
  SurfaceEntryView,
  SurfacePairInput,
  SurfacePairResult,
  SurfaceRevokeResult,
  SurfaceRotateInput,
  SurfaceRotateResult,
  WebBridgeStatus,
  WebFleetView,
} from "./wire";

/**
 * The optional orchestrator chat surface (`docs/ORCHESTRATOR-CHAT.md` §4.3).
 *
 * Presence is the capability: desktop `TauriBridge` and `MockBridge` implement it;
 * `HttpSseBridge`/`WebMockBridge` omit it and keep the Web shell read-only.
 *
 * Gate semantics: `setup` runs on the bundled StackSpirit Engine. `global` and
 * `project:<name>` attach only to the orchestrator server StackSpirit reports. They stay gated
 * until StackSpirit 0.5's `stackspirit orchestrator endpoint` ships or the owner approves the
 * app-owned SSH forward; a gated call rejects with a typed `chat_gated`/
 * `chat_not_mirrored`/`chat_not_configured` error and never invents an assistant reply.
 *
 * Preview honesty: only `MockBridge` produces `origin: "preview"` messages. Every
 * preview assistant message says it is a preview in its first paragraph; a real bridge
 * never constructs that origin.
 */
/** The host's up-front answer to "can this Mac take over?". Safe fields only. */
/** One sanitized capture of a stock CLI's live tmux pane (SGR colour only; read-only). */
export interface TerminalSnapshotView {
  text: string;
  lines: number;
  truncated: boolean;
}

/** `read_only` rejects every write; `interactive` forwards typed input to the session. */
export type TerminalMode = "read_only" | "interactive";

/** What `terminal.open` returns. */
export interface TerminalOpenResult {
  terminal_id: string;
  /** Fixed worker slot, or `null` for an overflow window. */
  slot_index: number | null;
  window_index: number;
  mode: TerminalMode;
}

/** The server's description of a session's managed terminal. Ids, indexes and booleans only. */
export interface TerminalInfoView {
  session_id: string;
  node: string;
  slot_index: number | null;
  window_index: number;
  mode: string;
  /** The tmux window still exists and its process is running. */
  alive: boolean;
  can_takeover: boolean;
  /** The process is gone, so the session may be resumed in a terminal (ss-230). */
  can_resume: boolean;
  attach_hint: string;
}

/** What `takeOver`, `resume` and `release` report. Ids, indexes and counters only. */
export interface TerminalHandoffView {
  session_id: string;
  /** Fixed worker slot `1..N`; `null` for an overflow window or after a release. */
  slot_index: number | null;
  /** tmux window index; `null` after a release. */
  window_index: number | null;
  /** The window is an auto-closing `N+1…` overflow window. */
  overflow: boolean;
  /** Native transcript turns synced into the session log (release). */
  ingested: number;
  note: string | null;
}

/**
 * The embedded terminal surface. Bytes stream as raw PTY output so a real terminal
 * emulator (xterm.js) can render them; the Web bridge can later back this with a WebSocket.
 */
export interface TerminalBridge {
  open(sessionId: string, mode: TerminalMode, cols: number, rows: number): Promise<TerminalOpenResult>;
  /** Sends input. Rejects with a typed error when the terminal is read-only. */
  write(terminalId: string, data: Uint8Array): Promise<void>;
  resize(terminalId: string, cols: number, rows: number): Promise<void>;
  /** Idempotent. */
  close(terminalId: string): Promise<void>;
  info(sessionId: string): Promise<TerminalInfoView>;
  /**
   * Cancels the automated turn, respawns the worker's slot with the stock interactive CLI
   * and takes the session lease. Reopen the PTY with `mode: "interactive"` afterwards.
   */
  takeOver(sessionId: string): Promise<TerminalHandoffView>;
  /** Opens a finished session in an idle slot, or an `N+1…` overflow window when all are busy. */
  resume(sessionId: string): Promise<TerminalHandoffView>;
  /** Syncs the native transcript into the session log, releases the lease and frees the window. */
  release(sessionId: string): Promise<TerminalHandoffView>;
  /** Raw output for every open terminal; filter on `terminalId`. Returns an unsubscribe. */
  onData(listener: (terminalId: string, bytes: Uint8Array) => void): () => void;
  /** Fires once when the attach process ends. Returns an unsubscribe. */
  onExit(listener: (terminalId: string, code: number | null) => void): () => void;
}

export interface SessionTakeoverCapability {
  can_take_over: boolean;
  local_node: string | null;
  local_agent_state: "running" | "stopped" | "unpaired";
  reason: string | null;
}

export interface ChatBridgeSurface {
  /** Ensure the engine/endpoint and attach/create the native session; idempotent. */
  start(input: ChatStartInput): Promise<ChatSessionView>;
  /**
   * One-click Start for a project orchestrator that has no local record yet. The host
   * attaches StackSpirit's local endpoint when it exists, otherwise starts a project-scoped
   * session on the bundled engine with the owner's connected models. Idempotent.
   * Optional: an older bridge may omit it.
   */
  provisionOrchestrator?(project: string): Promise<ChatSessionView>;
  /** Reuse the stored native session; never creates one. */
  attach(session: SessionId): Promise<ChatSessionView>;
  /**
   * Reads the persisted default harness for new app-owned chats and its typed gate.
   *
   * A fresh profile reports OpenCode as `ready`. The view carries only a registry id
   * and the gate; never a path, endpoint, port, token or native id. Optional: an older
   * bridge may omit it, and absence keeps the documented OpenCode default.
   */
  harnessSettings?(): Promise<ChatHarnessSettingsView>;
  /**
   * Reads the harness binding captured by a session, or `null` when it holds none.
   *
   * Derived from the session record, never from a renderer toggle. Only the registry id
   * and protocol. Optional: an older bridge may omit it, and the chat then shows no
   * harness chip.
   */
  harnessCapture?(session: SessionId): Promise<ChatHarnessView | null>;
  /**
   * Saves the default harness for new app-owned chats and returns the refreshed view.
   *
   * Only `ready` and `harness_not_wired` selections are accepted. A missing, worker-only
   * or unsupported-protocol id rejects with its typed gate error, and an unreadable
   * settings file is never overwritten. Optional: an older bridge may omit it.
   */
  setDefaultHarness?(harnessId: string): Promise<ChatHarnessSettingsView>;
  /**
   * Accept one user turn; assistant text arrives via `subscribe`. Rejects while the
   * session is `streaming` with `chat_busy` (there is no queue) and rejects empty or
   * over-long text with `invalid_input`. `accepted` means accepted locally, not
   * answered by a model.
   */
  send(input: ChatSendInput): Promise<ChatSendReceipt>;
  /**
   * Abort the current turn (when supported) and return the stopped view. It never stops
   * the engine, the StackSpirit orchestrator or the server, and never deletes a session.
   */
  stop(session: SessionId): Promise<ChatSessionView>;
  /**
   * Switch the setup assistant's model to one in `available_models` and return the
   * updated view. An explicit choice is persisted locally and never written to StackSpirit. An
   * orchestrator owns its own model config, so that session rejects rather than
   * pretending the app can change it. Optional: an older bridge may omit it.
   */
  setModel?(session: SessionId, modelId: string): Promise<ChatSessionView>;
  /**
   * Compact the session's LLM context (`/compact` and the Compact button) and return the
   * refreshed view, so the context ring and token counters reflect the compacted state.
   * An orchestrator session needs the writer lease. Optional: an older bridge may omit it.
   */
  compact?(session: SessionId): Promise<ChatSessionView>;
  /**
   * Answer one pending permission request (`ChatSessionView.pending_permissions`) from an
   * owner click and return the refreshed view. Nothing is ever approved implicitly. A
   * request that is already gone resolves with the current view. Optional: an older
   * bridge may omit it.
   */
  replyPermission?(
    session: SessionId,
    permissionId: string,
    decision: ChatPermissionDecision,
  ): Promise<ChatSessionView>;
  /**
   * Takes the cooperative writer lease for an attached local StackSpirit orchestrator.
   *
   * Phase 2 plumbing from `docs/SESSION-TAKEOVER.md` §2.8 only: the read-only notice
   * keeps no action and no UI calls this yet. `takeover` must be true only after the
   * owner explicitly confirmed replacing a live holder; absent or false attaches a free
   * or stale lease. The renderer sends only the shell session id and that confirmation;
   * the host resolves the orchestrator, holder, label, home and grant. Setup,
   * engine-backed and server-gated sessions reject with a typed error. The reply is the
   * safe `ChatSessionView` and never contains a token, surface id, URL, port, native
   * session id, epoch or path. Optional: an older bridge and the read-only Web bridge
   * omit it.
   */
  takeOver?(session: SessionId, takeover?: boolean): Promise<ChatSessionView>;
  /**
   * Releases this app's writer lease and returns the refreshed safe view.
   *
   * Release is not Stop: a running turn may continue on the orchestrator. Releasing a
   * session that is not held is an idempotent no-op. Optional: an older bridge and the
   * read-only Web bridge omit it.
   */
  releaseWriter?(session: SessionId): Promise<ChatSessionView>;
  /** Read the conversation log; pages move backward from newest, each oldest-first. */
  log(session: SessionId, query?: ChatLogQuery): Promise<ChatLogPage>;
  /**
   * Returns an unsubscribe function; callers must clean up on unmount. This is one
   * in-process subscription, not a second SSE connection per caller. Each event carries
   * a monotonic `revision`; a gap means call `log` and replace the messages.
   */
  subscribe(listener: (event: ChatEvent) => void): () => void;
}

/**
 * The optional Universal Harness Registry surface (`docs/HARNESSES.md`).
 *
 * Presence is the capability: the desktop `TauriBridge` implements it; `MockBridge`
 * lists the built-in presets but returns a typed `preview_unavailable` error for every
 * change, probe and connect; the read-only Web bridge omits it.
 *
 * The registry lives in `spirit-core`: built-ins ship in code and owner manifests are
 * read from `~/.stackspirit/harnesses/<id>.toml`. A manifest has no credential field,
 * and no method here reads, stores or returns a key or token value. Probe results are
 * path-free and never contain raw command output.
 */
export interface HarnessesSurface {
  /** Built-in presets first, then valid custom manifests, plus safe warnings. */
  list(): Promise<HarnessListView>;
  /** Save one custom manifest; a built-in id or `builtin: true` is rejected. */
  saveCustom(manifest: HarnessManifest): Promise<HarnessManifest>;
  /** Delete one custom manifest; a built-in id is rejected; missing returns false. */
  deleteCustom(id: string): Promise<boolean>;
  /** Probe one target; never reads a credential value or returns raw output. */
  probe(input: { id: string; target: HarnessTarget }): Promise<HarnessProbeReport>;
  /**
   * Open the harness's own login command in the embedded terminal (`terminal_id` in the
   * result; stream it through `SpiritBridge.terminal`). A Home VPS harness with a loopback
   * OAuth callback also gets a temporary SSH forward owned by the host. Preview and Web
   * bridges never fake this call.
   */
  connectStart(input: {
    id: string;
    target: HarnessTarget;
    cols?: number;
    rows?: number;
  }): Promise<HarnessConnectStarted>;
  /**
   * Report how the login terminal ended. The host stops the forward, types the exit
   * status and re-probes auth; a provider is `connected` only when the probe proves it.
   */
  connectFinish?(input: {
    id: string;
    target: HarnessTarget;
    exit_code: number | null;
  }): Promise<HarnessConnectOutcome>;
}

/** Catalog category wire id; mirrors `spirit_core::tools::ToolCategory`. */
export type ToolsCategory =
  | "deploy_cloud"
  | "code_issues"
  | "communication_calendar"
  | "databases"
  | "browser_docs"
  | "custom";
/** Where a tool is connected; `both` is the recommended default. */
export type ToolsTarget = "both" | "local" | "home";
/** Connection state of one side. */
export type ToolsSideState = "not_connected" | "connected" | "needs_attention";
export interface ToolsStatus {
  mac: ToolsSideState;
  home: ToolsSideState;
}
export interface ToolsCliSpec {
  binary: string;
  install_cmd: string;
  auth_cmd: string;
}
export interface ToolsMcpSpec {
  transport: "stdio" | "http" | "sse";
  command: string;
  args: string[];
  url: string;
}
/** A catalog entry. It never holds a secret value. */
export interface ToolsEntry {
  id: string;
  name: string;
  category: ToolsCategory;
  description: string;
  cli: ToolsCliSpec | null;
  mcp: ToolsMcpSpec | null;
  builtin: boolean;
}
/** A catalog entry plus its selected target and current Mac/Home status. */
export interface ToolsView extends ToolsEntry {
  target: ToolsTarget;
  status: ToolsStatus;
}
export interface ToolsListView {
  tools: ToolsView[];
  warnings: string[];
  home_connected: boolean;
}
export interface ToolsSideProbe {
  checked: boolean;
  binary: "found" | "missing" | "unknown";
  version: string | null;
  readiness: "ready" | "install_required" | "auth_required" | "unknown";
  detail: string;
}
export interface ToolsProbeReport {
  id: string;
  mac: ToolsSideProbe;
  home: ToolsSideProbe;
  status: ToolsStatus;
}
export interface ToolsConnectResult {
  id: string;
  target: ToolsTarget;
  status: ToolsStatus;
  auth_started: boolean;
  browser_opened: boolean;
  forward_port: number | null;
  messages: string[];
}
export type StackspiritMcpClient =
  | "claude_desktop"
  | "claude_code"
  | "antigravity"
  | "cursor"
  | "opencode";
/** `local` is account-free stdio `stackspirit mcp`; `remote` is hosted OAuth. */
export type StackspiritMcpMode = "local" | "remote";
export interface StackspiritMcpInstallResult {
  client: StackspiritMcpClient;
  mode: StackspiritMcpMode;
  /** False when a `stackspirit` entry already existed and was left untouched. */
  installed: boolean;
  message: string;
}

/**
 * The optional CLI & MCP tools surface (Settings -> CLI Tools and MCP).
 *
 * Presence is the capability: the desktop `TauriBridge` implements every method;
 * `MockBridge` lists nothing live and refuses every change with `preview_unavailable`;
 * the read-only Web bridge omits it. No method reads, stores or returns a secret value or
 * OAuth token, and probe results are path-free with no raw command output.
 */
export interface ToolsSurface {
  /** Built-in plus custom tools with their target and Mac/Home status. */
  list(): Promise<ToolsListView>;
  /** Check binary/config presence on the selected sides; updates the status. */
  probe(input: { id: string; target?: ToolsTarget }): Promise<ToolsProbeReport>;
  /** Run the connect plan on the chosen target and return the updated status. */
  connect(input: { id: string; target: ToolsTarget }): Promise<ToolsConnectResult>;
  /** Save a custom entry to `~/.stackspirit/tools/<id>.toml`. */
  saveCustom(entry: ToolsEntry): Promise<ToolsEntry>;
  /** Delete a custom entry; a built-in is rejected; missing returns false. */
  deleteCustom(id: string): Promise<boolean>;
  /** Merge the StackSpirit MCP into a client config without overwriting entries. */
  installStackspiritMcp(input: {
    client: StackspiritMcpClient;
    mode: StackspiritMcpMode;
  }): Promise<StackspiritMcpInstallResult>;
}

/** The only surface the UI may call. Tauri, Mock, and the Web HTTP/SSE bridge implement it. */
export interface SpiritBridge {
  /** Which transport is behind this bridge. */
  readonly kind: "tauri" | "mock" | "http-sse";
  /** True only for preview data. The shell always shows a persistent badge. */
  readonly preview: boolean;
  /**
   * Optional capability map. Desktop bridges may omit it; the shared desktop shell keeps
   * its existing behaviour. The Web shell reads it instead of branching on `kind`.
   */
  readonly capabilities?: BridgeCapabilities;

  /** Embedded terminal (portable-pty + xterm.js). Absent on bridges without a PTY host. */
  terminal?: TerminalBridge;

  hosts: {
    list(): Promise<HostProfile[]>;
    add(input: NewHostProfile): Promise<HostProfile>;
    update(id: string, patch: HostProfilePatch): Promise<HostProfile>;
    remove(id: string): Promise<void>;
    scanFingerprint(input: HostDraft): Promise<HostKeyScan>;
    /** Re-pin only; the caller must have verified the fingerprint out of band. */
    trustFingerprint(id: string, pin: HostKeyPin): Promise<HostProfile>;
    /**
     * Runs the add-wizard checklist. When a confirmed pin is supplied, the host key
     * stage is included and the implementation may install the app-private
     * `known_hosts` entry after verifying the pin against a fresh scan.
     */
    probe(input: HostDraft, pin?: HostKeyPin | null): Promise<HostProbe>;
  };

  /**
   * Optional one-time-password onboarding for the app-owned SSH key. Present on the
   * desktop host and on the preview bridge, which reports a typed `preview_unavailable`
   * error instead of pretending to install anything.
   *
   * `installKey` receives the owner's one-time server password. The host command
   * consumes it once for the password bootstrap, then forgets it: it is never stored,
   * never returned, and never included in an error. The renderer never supplies the
   * app key path; the host resolves its own app-private key.
   */
  onboarding?: {
    /** Returns the existing app key, or `exists: false` when none was created yet. */
    keyStatus(): Promise<AppKeyView>;
    /** Idempotent: returns the existing app key or creates one. */
    createKey(): Promise<AppKeyView>;
    /**
     * Installs the app key with the one-time password and saves the pinned host
     * profile first, so a failed install leaves a profile that can be retried.
     */
    installKey(input: OnboardingInstallInput): Promise<OnboardingInstallOutcome>;
    /**
     * Ids of saved hosts whose profile points at the app-owned key, so Settings can
     * offer the optional password-login retry without exposing the key path. Hosts
     * saved before a failed install are included; their pin is already trusted.
     */
    installedHosts?(): Promise<string[]>;
  };

  /**
   * Optional server secret vault over StackSpirit's `stackspirit secret` commands. Present on the
   * desktop host; the preview bridge reports a typed `preview_unavailable` error because
   * preview mode has no host and never pretends to store a key.
   *
   * The value is **write-only**: `set` accepts it once, the host moves it into zeroizing
   * storage and sends it over verified SSH stdin, and no read ever returns it. The
   * renderer only receives names, the last four characters and timestamps. A secret is
   * always sent on stdin, never argv or a log, and the AI only ever sees metadata.
   */
  secrets?: {
    /** Reads `stackspirit --json secret ls`; metadata only, never a value. */
    list(): Promise<SecretListView>;
    /** Stores one secret and returns only `{name,last4}`. */
    set(input: SecretSetInput): Promise<SecretSetOutcome>;
    /** Removes one secret through `stackspirit secret rm NAME --yes`. */
    remove(name: string): Promise<SecretRemoveOutcome>;
  };

  /**
   * Optional Finder-style file manager for the connected server. Present on the desktop
   * host and the preview bridge (a virtual filesystem); the read-only Web bridge omits it.
   *
   * Paths are absolute or start with `~/`; `~` is expanded on the server. Every change is
   * an explicit user action. Secret-like files preview as `masked: true` without being
   * read unless `reveal` is passed by the local user, and contents are never logged or
   * sent to the AI. A protected live StackSpirit path (`stackspirit.db*`, `stackspirit.toml`, `.ssh`, a
   * worktree) rejects with `conflict` / `protected_path` until `confirm_protected` is set.
   * `upload` and `download` open the native picker on the host (`null` = cancelled); the
   * renderer never supplies a local path.
   */
  files?: {
    list(path: string): Promise<RemoteDirListing>;
    preview(path: string, reveal?: boolean): Promise<RemotePreview>;
    mkdir(path: string): Promise<RemoteFileOutcome>;
    move(input: RemoteMoveInput): Promise<RemoteFileOutcome>;
    delete(input: RemoteDeleteInput): Promise<RemoteFileOutcome>;
    upload(remoteDir: string): Promise<RemoteUploadOutcome | null>;
    download(remotePath: string): Promise<RemoteDownloadOutcome | null>;
  };

  /**
   * One-step project bootstrap through `stackspirit project add`. Absent on the read-only Web
   * bridge. The outcome never carries the home-side path, and the call only happens on
   * an explicit user action, never on connect or render.
   */
  projects?: {
    add(input: ProjectAddInput): Promise<ProjectAddOutcome>;
  };

  /**
   * On-demand History tab calls. Never invoked on connect or render: `load` runs when the
   * user clicks **Load history**; `gcPreview` lists what the 1-day clean-up would remove
   * and deletes nothing; `gcApply` runs it only after the user confirmed the preview. The
   * pass never touches active work or the job database. Absent on read-only bridges.
   */
  history?: {
    load(project: string): Promise<HistoryJobView[]>;
    gcPreview(project: string): Promise<GcReportView>;
    gcApply(project: string): Promise<GcReportView>;
  };

  /**
   * The Shared Brain (`stackspirit --json brain ...` on the Home gateway). `scope` is `global`
   * or a project name. Calls run on an explicit user action or when the Brain tab opens;
   * `install` and `reflect` write. Absent on read-only bridges.
   */
  brain?: {
    status(scope: string): Promise<BrainStatusView>;
    snapshot(scope: string): Promise<BrainSnapshotView>;
    recall(scope: string, query: string): Promise<BrainRecallView>;
    reflect(scope: string): Promise<BrainReflectView>;
    install(scope: string): Promise<BrainSidecarView>;
    /** The saved Brain / Hindsight model (global; not per scope). */
    model(): Promise<BrainModelView>;
    /** Sets `provider/model` or `local-only` and syncs Hindsight. */
    setModel(model: string): Promise<BrainModelView>;
    /** The same OpenCode model list as local chat (`engine.models()`). */
    models(): Promise<ModelChoice[]>;
    /** Knowledge graph; with `query`, the matching subgraph is flagged `highlighted`. */
    graph(scope: string, query?: string): Promise<BrainGraphView>;
  };

  /**
   * The managed Headroom context-compression sidecar (`stackspirit --json headroom ...`).
   * Routing is fail-open: a missing, down or slow proxy is bypassed with no error.
   */
  headroomStatus?(): Promise<HeadroomStatusView>;
  headroomToggle?(enabled: boolean): Promise<HeadroomStatusView>;
  headroomInstall?(): Promise<HeadroomStatusView>;

  connection: {
    connect(hostId: string): Promise<ConnectionSnapshot>;
    disconnect(hostId: string): Promise<void>;
    status(): Promise<ConnectionSnapshot>;
    /** Returns an unsubscribe function; callers must clean up on unmount. */
    subscribe(listener: (event: StateEvent) => void): () => void;
  };

  fleet: {
    get(): Promise<FleetView | null>;
    refresh(): Promise<FleetView>;
    capacity(): Promise<CapacityView | null>;
    jobAction(jobId: string, action: JobAction, reason?: string | null): Promise<ActionResult>;
    /**
     * Changes the executor of a queued job, or hands a running one to another executor
     * (`stackspirit job set-executor`). `executor` is the canonical `harness:model[@effort][#variant]`.
     */
    setJobExecutor(project: string, jobId: string, executor: string): Promise<void>;
    inbox(all: boolean): Promise<InboxItemView[]>;
    answerInbox(id: string, answer: string): Promise<InboxItemView>;
    /** Dismisses an item without an answer (`stackspirit inbox dismiss`); the only way to clear a notice. */
    dismissInbox(id: string): Promise<InboxItemView>;
    setTarget(input: SetTargetInput): Promise<CapacityTargetView>;
    /**
     * Optional read-only detail for one job: the full `Job` fields the drawer needs, its
     * runs oldest first, and the gate results of its newest attempt. Present on the Web
     * and preview bridges; desktop bridges may omit it until the desktop drawer adopts it.
     * A 404 is a typed `not_found`, not a missing route.
     */
    job?(id: string): Promise<JobDetailView>;
    /**
     * Optional read-only tail of one worker session's event log. Incremental through
     * `afterSeq`; never writes to the session. Absent on bridges that cannot reach StackSpirit.
     */
    sessionTail?(
      project: string,
      sessionId: string,
      afterSeq?: number | null,
    ): Promise<SessionTailView>;
    /** Parsed StackSpirit documents plus every `WireWarning` from the last parse. */
    rawDocument(): Promise<RawDocument | null>;
    /**
     * Optional honest Web read model. Desktop bridges omit it; the Web bridge returns
     * `null` only before its first successful snapshot. `refresh` forces a full read.
     */
    snapshot?(refresh?: boolean): Promise<WebFleetView | null>;
    /** Optional push for new Web snapshots. Returns an unsubscribe function. */
    watch?(listener: (snapshot: WebFleetView) => void): () => void;
    /** Optional transport/liveness detail for the stale and polling notices. */
    webStatus?(): WebBridgeStatus;
  };

  /** Optional daemon health read. Present on the Web and preview bridges. */
  daemon?: {
    health(): Promise<DaemonHealth>;
  };

  /**
   * Optional Settings backend methods. Absence means an older bridge: the UI must
   * disable the action rather than fake a result.
   */
  /** Scans the target for installed agent CLIs and their sign-in state. */
  scanClis?(target: HarnessTarget): Promise<CliScanReport>;
  /** Last persisted CLI scan for This Mac + Home / VPS; instant, never probes. */
  loadCachedClis?(): Promise<UnifiedCliReport | null>;
  /** Last persisted harness connection states; instant, never probes. */
  loadCachedHarnesses?(): Promise<HarnessConnectionEntry[]>;
  /** Rescans both machines' CLIs, persists and returns the result. */
  rescanClis?(): Promise<UnifiedCliReport>;
  /** Re-probes every harness on both machines, persists and returns the states. */
  probeHarnesses?(): Promise<HarnessConnectionEntry[]>;
  /** Detaches a harness on both, local or remote. Bundled OpenCode is refused. */
  disconnectHarness?(input: {
    id: string;
    target: ConnectionScope;
  }): Promise<HarnessConnectionEntry[]>;
  /** Lists MCP servers and which harnesses enable them. Never carries secret values. */
  listHarnessMcps?(target: HarnessTarget): Promise<McpInventory>;
  /** Enables or disables one MCP server for one harness; returns the new inventory. */
  toggleHarnessMcp?(input: ToggleHarnessMcpInput): Promise<McpInventory>;

  /** Releases streams, timers, and in-flight requests. Safe to call more than once. */
  dispose?(): void;

  engine: {
    status(): Promise<EngineStatus>;
    models(): Promise<ModelChoice[]>;
    selectModel(id: string): Promise<EngineStatus>;
    storeKey(provider: string, secret: string): Promise<KeyStatus>;
    verifyKey(provider: string): Promise<KeyStatus>;
    deleteKey(provider: string): Promise<KeyStatus>;
    keyStatus(): Promise<KeyStatus[]>;
    scanExternal(): Promise<ExternalHarness[]>;
    selectExternal(kind: ExternalHarnessKind, path: string): Promise<EngineStatus>;
    useBundled(): Promise<EngineStatus>;
    restart(): Promise<EngineStatus>;
  };

  gates: {
    get(): Promise<GateSnapshot>;
    probe(): Promise<GateSnapshot>;
  };

  /**
   * Optional Universal Harness Registry. Presence is the capability. The desktop host
   * implements every method; the preview bridge lists the built-in presets and refuses
   * every probe or change with `preview_unavailable`; Web/read-only bridges omit it.
   * See `HarnessesSurface` and `docs/HARNESSES.md`.
   */
  harnesses?: HarnessesSurface;

  /** Optional CLI & MCP tools hub. Presence is the capability. See `ToolsSurface`. */
  tools?: ToolsSurface;

  /**
   * Optional orchestrator chat. Presence is the capability; the Web bridge omits it.
   * Desktop `TauriBridge` and `MockBridge` implement it. See `ChatBridgeSurface` for
   * the gate and preview-honesty rules.
   */
  chat?: ChatBridgeSurface;

  /**
   * Optional pooled-compute and failover cluster surface. Present on the desktop host
   * and on the preview bridge, which reports a typed `preview_unavailable` error
   * instead of inventing a cluster.
   *
   * `form` and `promote` mutate real servers over verified SSH and are gated by an
   * explicit owner confirmation; the host re-checks it. `health` reads the saved
   * cluster; a failed read comes back as `health_error` with the saved config still
   * present. No value returned here carries an SSH target, absolute path, backup
   * destination, pairing code or token; form inputs use remote paths only once and the
   * host never stores them.
   */
  cluster?: {
    /** Enrolls every worker, enables pooled compute and registers Home backups. */
    form(input: ClusterFormInput): Promise<ClusterFormedView>;
    /** Reads the saved cluster and its pooled health; never forms anything. */
    health(): Promise<ClusterStateView>;
    /** Promotes one worker's backup to Home after the exact confirmation token. */
    promote(input: ClusterPromoteInput): Promise<ClusterPromoteOutcome>;
    /** Reads the saved backup policy, or null when no cluster is configured. */
    backupPolicy(): Promise<BackupPolicyView | null>;
    /**
     * Removes one worker from the local cluster record. This never revokes that
     * worker's StackSpirit agent credentials and never touches Home's backup schedule.
     */
    removeWorker(hostId: string): Promise<ClusterConfigView>;
  };

  /**
   * Optional read/action surface for StackSpirit sessions. Present on the desktop and preview
   * bridges; the read-only Web bridge omits it.
   *
   * Every action requires the ASIF gate snapshot to be `ready` for that direction and
   * `features.asif_actions` to be true. The renderer never receives a remote path,
   * package bytes, token, or provider key.
   */
  sessions?: {
    /** Sessions from the last snapshot; read-only and never a fresh remote read. */
    list(): Promise<SessionCardView[]>;
    /**
     * Exports one session to a local `.asif.zip`. The host opens the native save dialog
     * unless `options.path` is supplied, then returns a safe summary. `null` means the
     * user cancelled the picker; nothing was exported.
     */
    exportAsif(
      sessionId: string,
      options: AsifExportOptions,
    ): Promise<AsifExportResult | null>;
    /**
     * Imports one local `.asif.zip` as a new idle session. The host opens the native
     * open dialog unless `options.path` is supplied. `null` means the user cancelled.
     */
    importAsif(options: AsifImportOptions): Promise<AsifImportResult | null>;
    /**
     * Takes a session over for StackSpirit (`stackspirit session takeover`). The host resolves
     * the local node, the session's project and the surface label; the renderer sends
     * only the session id. The idle-versus-running confirmation is the caller's job. An
     * older StackSpirit rejects with a `not_supported` or `chat_gated` error and ownership is
     * never faked.
     */
    takeoverSession(sessionId: string): Promise<SessionTakeoverResult>;
    /**
     * Reads, without side effects, what Take over would need on this Mac. Called when a
     * chat view loads; it never attaches, starts the agent or pairs.
     */
    takeoverCapability?(): Promise<SessionTakeoverCapability>;
    /**
     * The ensure half of Take over: starts the local agent when stopped and pairs this
     * Mac when unpaired, then returns the refreshed capability. The caller acquires the
     * writer lease afterwards.
     */
    ensureTakeover?(sessionId: string): Promise<SessionTakeoverCapability>;
    /**
     * Reads the exact live terminal (tmux pane) of a worker or stock-CLI session on the
     * Always-On Machine. Read-only: nothing is ever sent to the pane. The output is
     * sanitized to SGR colour sequences and bounded.
     */
    readTerminal?(sessionId: string, scrollback?: number): Promise<TerminalSnapshotView>;
    /**
     * Follows the live terminal: calls `onSnapshot` with each fresh capture (and `onError`
     * on a failed read) until the returned function is called.
     */
    streamTerminal?(
      sessionId: string,
      onSnapshot: (snapshot: TerminalSnapshotView) => void,
      onError?: (error: unknown) => void,
      intervalMs?: number,
    ): () => void;
  };

  /**
   * Optional D6 local-orchestrator surface. Present on the desktop and preview bridges;
   * the read-only Web bridge omits it.
   *
   * Read methods stay available while the gate is `Waiting` so the owner can see which
   * prerequisite is missing. Start/stop/resume/rotate/pair actions require the
   * `LocalOrchestratorGate` to be `ready`, `features.local_orchestrator_actions` to be
   * true and the local agent to be `connected`; the backend re-checks all three on every
   * call. Explicit cleanup (`revoke`, `stop`) remains available while the gate is
   * waiting. The renderer never receives an absolute Mac path, a surface token, a token
   * file or a key fingerprint.
   */
  localOrchestrators?: {
    /** Safe agent status, node card, surfaces, orchestrators and path maps. */
    overview(): Promise<LocalOrchestratorOverview>;
    /** Reads `stackspirit agent status --json` on this Mac. */
    agentStatus(): Promise<LocalAgentView>;
    /** Redeems a one-time pairing code on this Mac. */
    agentPair(input: AgentPairInput): Promise<AgentPairing>;
    /** Reads the Mac path map and records its validity for the action guard. */
    agentPaths(): Promise<AgentPathView[]>;
    /** Adds or updates one Mac path-map row. */
    agentPathAdd(input: AgentPathAddInput): Promise<AgentPathView>;
    /** Removes one Mac path-map row. */
    agentPathRemove(project: string): Promise<void>;
    /** Creates a pending home surface and returns its one-time pairing code. */
    surfacePair(input: SurfacePairInput): Promise<SurfacePairResult>;
    /** Lists home surfaces; available while the gate is waiting. */
    surfaceList(node?: string | null): Promise<SurfaceEntryView[]>;
    /** Rotates one surface token. */
    surfaceRotate(input: SurfaceRotateInput): Promise<SurfaceRotateResult>;
    /** Revokes one surface and every token it holds. */
    surfaceRevoke(surface: string): Promise<SurfaceRevokeResult>;
    /** Creates a local app host through `stackspirit orchestrator new --node ...`. */
    orchestratorNew(input: OrchestratorNewInput): Promise<OrchestratorView>;
    /** Lists orchestrators; available while the gate is waiting. */
    orchestratorList(): Promise<OrchestratorView[]>;
    /** Stops a local app host; explicit cleanup remains available when gated off. */
    orchestratorStop(name: string): Promise<OrchestratorView>;
    /** Resumes a local app host after re-checking every D6 prerequisite. */
    orchestratorResume(
      name: string,
      project?: string | null,
      node?: string | null,
    ): Promise<OrchestratorView>;
    /**
     * Moves an orchestrator to a node or back home. The backend re-checks the D6 gate
     * and the connected agent; the result is only the card StackSpirit printed.
     */
    orchestratorMove(
      name: string,
      target: OrchestratorMoveTarget,
    ): Promise<OrchestratorView>;
  };
}
