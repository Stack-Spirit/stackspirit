import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import { decodeBase64, encodeBase64, type SpiritBridge, type TerminalBridge, type TerminalHandoffView, type TerminalInfoView, type TerminalOpenResult } from "@stackspirit/ui";

type TerminalWireEvent =
  | { kind: "data"; terminal_id: string; seq: number; data: string }
  | { kind: "exit"; terminal_id: string; code: number | null };

type ToolsApi = NonNullable<SpiritBridge["tools"]>;
import { toSpiritError } from "@stackspirit/ui";
import type {
  CliScanReport,
  ConnectionScope,
  HarnessConnectionEntry,
  McpInventory,
  ToggleHarnessMcpInput,
  UnifiedCliReport,
} from "./settingsTypes";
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
  EngineStatus,
  ExternalHarness,
  ExternalHarnessKind,
  FleetView,
  GateSnapshot,
  GcReportView,
  HarnessConnectOutcome,
  HarnessConnectStarted,
  HarnessListView,
  HarnessManifest,
  HarnessProbeReport,
  HarnessTarget,
  BrainGraphView,
  BrainModelView,
  BrainRecallView,
  BrainReflectView,
  BrainSidecarView,
  BrainSnapshotView,
  BrainStatusView,
  HeadroomStatusView,
  HistoryJobView,
  HostDraft,
  HostKeyPin,
  HostKeyScan,
  HostProfile,
  HostProfilePatch,
  HostProbe,
  InboxItemView,
  JobAction,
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
} from "@stackspirit/ui";

async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (error) {
    throw toSpiritError(error);
  }
}

/**
 * The only file in the renderer allowed to import `@tauri-apps/api`.
 * Every method is a thin adapter over a `spirit-core` command.
 */
export class TauriBridge implements SpiritBridge {
  readonly kind = "tauri" as const;
  readonly preview = false;

  hosts = {
    list: (): Promise<HostProfile[]> => call("list_hosts"),
    add: (input: NewHostProfile): Promise<HostProfile> => call("add_host", { input }),
    update: (id: string, patch: HostProfilePatch): Promise<HostProfile> =>
      call("update_host", { id, patch }),
    remove: (id: string): Promise<void> => call("remove_host", { id }),
    scanFingerprint: (input: HostDraft): Promise<HostKeyScan> =>
      call("scan_fingerprint", { draft: input }),
    trustFingerprint: (id: string, pin: HostKeyPin): Promise<HostProfile> =>
      call("trust_fingerprint", { id, pin }),
    probe: (input: HostDraft, pin?: HostKeyPin | null): Promise<HostProbe> =>
      call("probe_host", { draft: input, pin: pin ?? null }),
  };

  onboarding = {
    keyStatus: (): Promise<AppKeyView> => call("onboarding_key_status"),
    createKey: (): Promise<AppKeyView> => call("onboarding_create_key"),
    installKey: async (input: OnboardingInstallInput): Promise<OnboardingInstallOutcome> => {
      // The one-time password never leaves the renderer on an invalid request. The
      // guard throws the normal typed error shape; nothing is invoked.
      if (typeof input.password !== "string" || input.password.trim().length === 0) {
        throw toSpiritError({
          code: "invalid_input",
          message: "password: must not be empty",
          hint: "Enter the one-time server password, then retry.",
          retryable: false,
        });
      }
      return call("onboarding_install_key", { input });
    },
    installedHosts: async (): Promise<string[]> => {
      const view = await call<AppKeyView>("onboarding_key_status");
      return view.installed_host_ids ?? [];
    },
  };

  secrets = {
    list: (): Promise<SecretListView> => call("secrets_list"),
    set: async (input: SecretSetInput): Promise<SecretSetOutcome> => {
      // The write-only value never leaves the renderer on an invalid request. The guard
      // throws the normal typed error shape; nothing is invoked and the value is not
      // included in the error.
      if (typeof input.name !== "string" || input.name.trim().length === 0) {
        throw toSpiritError({
          code: "invalid_input",
          message: "name: must not be empty",
          hint: "Use an uppercase name such as OPENAI_API_KEY.",
          retryable: false,
        });
      }
      if (typeof input.value !== "string" || input.value.trim().length === 0) {
        throw toSpiritError({
          code: "invalid_input",
          message: "value: must not be empty",
          hint: "Enter the secret value, then retry.",
          retryable: false,
        });
      }
      return call("secrets_set", { input });
    },
    remove: async (name: string): Promise<SecretRemoveOutcome> => {
      if (typeof name !== "string" || name.trim().length === 0) {
        throw toSpiritError({
          code: "invalid_input",
          message: "name: must not be empty",
          hint: "Choose a stored secret to remove.",
          retryable: false,
        });
      }
      return call("secrets_remove", { name });
    },
  };

  files = {
    list: (path: string): Promise<RemoteDirListing> => call("files_list", { path }),
    preview: (path: string, reveal = false): Promise<RemotePreview> =>
      call("files_preview", { input: { path, reveal } }),
    mkdir: (path: string): Promise<RemoteFileOutcome> => call("files_mkdir", { path }),
    move: (input: RemoteMoveInput): Promise<RemoteFileOutcome> =>
      call("files_move", {
        input: { from: input.from, to: input.to, confirm_protected: input.confirm_protected ?? false },
      }),
    delete: (input: RemoteDeleteInput): Promise<RemoteFileOutcome> =>
      call("files_delete", {
        input: {
          path: input.path,
          recursive: input.recursive ?? false,
          confirm_protected: input.confirm_protected ?? false,
        },
      }),
    upload: (remoteDir: string): Promise<RemoteUploadOutcome | null> =>
      call("files_upload", { remoteDir }),
    download: (remotePath: string): Promise<RemoteDownloadOutcome | null> =>
      call("files_download", { remotePath }),
  };

  projects = {
    add: (input: ProjectAddInput): Promise<ProjectAddOutcome> =>
      call("project_add", { input }),
  };

  brain = {
    status: (scope: string): Promise<BrainStatusView> => call("brain_status", { scope }),
    snapshot: (scope: string): Promise<BrainSnapshotView> => call("brain_snapshot", { scope }),
    recall: (scope: string, query: string): Promise<BrainRecallView> =>
      call("brain_recall", { scope, query }),
    reflect: (scope: string): Promise<BrainReflectView> => call("brain_reflect", { scope }),
    install: (scope: string): Promise<BrainSidecarView> => call("brain_install", { scope }),
    model: (): Promise<BrainModelView> => call("brain_model"),
    setModel: (model: string): Promise<BrainModelView> => call("brain_model_set", { model }),
    models: (): Promise<ModelChoice[]> => this.engine.models(),
    graph: (scope: string, query?: string): Promise<BrainGraphView> =>
      call("brain_graph", { scope, query: query ?? null }),
  };

  headroomStatus = (): Promise<HeadroomStatusView> => call("headroom_status");
  headroomToggle = (enabled: boolean): Promise<HeadroomStatusView> =>
    call("headroom_toggle", { enabled });
  headroomInstall = (): Promise<HeadroomStatusView> => call("headroom_install");

  history = {
    load: (project: string): Promise<HistoryJobView[]> =>
      call("project_history", { project }),
    gcPreview: (project: string): Promise<GcReportView> =>
      call("project_gc_preview", { project }),
    gcApply: (project: string): Promise<GcReportView> =>
      call("project_gc_apply", { project, confirmed: true }),
  };

  cluster = {
    form: (input: ClusterFormInput): Promise<ClusterFormedView> =>
      call("cluster_form", { input }),
    health: (): Promise<ClusterStateView> => call("cluster_health"),
    promote: (input: ClusterPromoteInput): Promise<ClusterPromoteOutcome> =>
      call("cluster_promote", { input }),
    backupPolicy: (): Promise<BackupPolicyView | null> => call("cluster_backup_policy"),
    removeWorker: (hostId: string): Promise<ClusterConfigView> =>
      call("cluster_remove_worker", { hostId }),
  };

  connection = {
    connect: (hostId: string): Promise<ConnectionSnapshot> => call("connect_host", { hostId }),
    disconnect: async (hostId: string): Promise<void> => {
      await call<ConnectionSnapshot>("disconnect_host", { hostId });
    },
    status: (): Promise<ConnectionSnapshot> => call("connection_status"),
    subscribe: (listener: (event: StateEvent) => void): (() => void) => {
      let disposed = false;
      let unlisten: UnlistenFn | undefined;
      void listen<StateEvent>("spirit://state", (event) => listener(event.payload))
        .then((stop) => {
          if (disposed) stop();
          else unlisten = stop;
        })
        .catch(() => {
          // The window can close while the subscription is still starting.
        });
      return () => {
        disposed = true;
        unlisten?.();
      };
    },
  };

  fleet = {
    get: (): Promise<FleetView | null> => call("fleet_get"),
    refresh: (): Promise<FleetView> => call("fleet_refresh"),
    capacity: async (): Promise<CapacityView | null> => {
      const fleet = await call<FleetView | null>("fleet_get");
      return fleet?.capacity ?? null;
    },
    setJobExecutor: (project: string, jobId: string, executor: string): Promise<void> =>
      call("set_job_executor", { project, jobId, executor }),
    jobAction: (
      jobId: string,
      action: JobAction,
      reason?: string | null,
    ): Promise<ActionResult> => call("job_action", { jobId, action, reason: reason ?? null }),
    inbox: (all: boolean): Promise<InboxItemView[]> => call("fleet_inbox", { all }),
    answerInbox: (id: string, answer: string): Promise<InboxItemView> =>
      call("answer_inbox", { id, answer }),
    dismissInbox: (id: string): Promise<InboxItemView> => call("dismiss_inbox", { id }),
    setTarget: (input: SetTargetInput): Promise<CapacityTargetView> =>
      call("set_target", { input }),
    sessionTail: (
      project: string,
      sessionId: string,
      afterSeq?: number | null,
    ): Promise<SessionTailView> =>
      call("session_tail", { project, sessionId, afterSeq: afterSeq ?? null }),
    rawDocument: (): Promise<RawDocument | null> => call("fleet_raw_document"),
  };

  engine = {
    status: (): Promise<EngineStatus> => call("engine_status"),
    models: (): Promise<ModelChoice[]> => call("engine_models"),
    selectModel: (id: string): Promise<EngineStatus> => call("select_model", { modelId: id }),
    storeKey: (provider: string, secret: string): Promise<KeyStatus> =>
      call("store_key", { provider, secret }),
    verifyKey: (provider: string): Promise<KeyStatus> => call("verify_key", { provider }),
    deleteKey: (provider: string): Promise<KeyStatus> => call("delete_key", { provider }),
    keyStatus: (): Promise<KeyStatus[]> => call("key_status"),
    scanExternal: (): Promise<ExternalHarness[]> => call("scan_external"),
    selectExternal: (kind: ExternalHarnessKind, path: string): Promise<EngineStatus> =>
      call("select_external", { kind, path }),
    useBundled: (): Promise<EngineStatus> => call("use_bundled"),
    restart: (): Promise<EngineStatus> => call("restart_engine"),
  };

  gates = {
    get: (): Promise<GateSnapshot> => call("gates_get"),
    probe: (): Promise<GateSnapshot> => call("probe_gates"),
  };

  // The tool types live beside `ToolsSurface`; derive them so this adapter stays typed
  // without widening the package's public type exports.
  tools: ToolsApi = {
    list: () => call("tools_list"),
    probe: (input) => call("tools_probe", { input }),
    connect: (input) => call("tools_connect", { input }),
    saveCustom: (entry) => call("tools_save_custom", { entry }),
    deleteCustom: (id) => call("tools_delete_custom", { id }),
    installStackspiritMcp: (input) => call("tools_install_stackspirit_mcp", { input }),
  };

  harnesses = {
    list: (): Promise<HarnessListView> => call("harnesses_list"),
    saveCustom: (manifest: HarnessManifest): Promise<HarnessManifest> =>
      call("harnesses_save_custom", { manifest }),
    deleteCustom: (id: string): Promise<boolean> => call("harnesses_delete_custom", { id }),
    probe: (input: { id: string; target: HarnessTarget }): Promise<HarnessProbeReport> =>
      call("harnesses_probe", { input }),
    connectStart: (input: {
      id: string;
      target: HarnessTarget;
      cols?: number;
      rows?: number;
    }): Promise<HarnessConnectStarted> => call("harnesses_connect_start", { input }),
    connectFinish: (input: {
      id: string;
      target: HarnessTarget;
      exit_code: number | null;
    }): Promise<HarnessConnectOutcome> => call("harnesses_connect_finish", { input }),
  };

  /** Scans the common developer CLIs on This Mac or the connected Home. */
  scanClis = (target: HarnessTarget): Promise<CliScanReport> =>
    call("scan_clis", { input: { target } });

  loadCachedClis = (): Promise<UnifiedCliReport | null> => call("load_cached_clis");
  loadCachedHarnesses = (): Promise<HarnessConnectionEntry[]> => call("load_cached_harnesses");
  rescanClis = (): Promise<UnifiedCliReport> => call("rescan_clis");
  probeHarnesses = (): Promise<HarnessConnectionEntry[]> => call("probe_harnesses");
  disconnectHarness = (input: {
    id: string;
    target: ConnectionScope;
  }): Promise<HarnessConnectionEntry[]> => call("disconnect_harness", { input });

  /** Harness-scoped, secret-redacted MCP inventory for one machine. */
  listHarnessMcps = (target: HarnessTarget): Promise<McpInventory> =>
    call("list_harness_mcps", { input: { target } });

  /** Attaches or detaches one MCP server on one harness. */
  toggleHarnessMcp = (input: ToggleHarnessMcpInput): Promise<McpInventory> =>
    call("toggle_harness_mcp", { input });

  chat = {
    start: (input: ChatStartInput): Promise<ChatSessionView> =>
      call("chat_start", { input }),
    attach: (session: SessionId): Promise<ChatSessionView> =>
      call("chat_attach", { session }),
    harnessSettings: (): Promise<ChatHarnessSettingsView> =>
      call("chat_harness_settings"),
    harnessCapture: (session: SessionId): Promise<ChatHarnessView | null> =>
      call("chat_harness_capture", { session }),
    setDefaultHarness: (harnessId: string): Promise<ChatHarnessSettingsView> =>
      call("chat_set_default_harness", { input: { harness_id: harnessId } }),
    provisionOrchestrator: (project: string): Promise<ChatSessionView> =>
      call("chat_provision_orchestrator", { project }),
    send: async (input: ChatSendInput): Promise<ChatSendReceipt> => {
      // Blank text never leaves the renderer: the guard throws the normal typed error
      // shape and nothing is invoked.
      if (typeof input.text !== "string" || input.text.trim().length === 0) {
        throw toSpiritError({
          code: "invalid_input",
          message: "invalid_text: enter a message before sending",
          hint: "Type a message, then retry.",
          retryable: false,
        });
      }
      return call("chat_send", { input });
    },
    stop: (session: SessionId): Promise<ChatSessionView> =>
      call("chat_stop", { session }),
    setModel: (session: SessionId, modelId: string): Promise<ChatSessionView> =>
      call("chat_set_model", { session, modelId }),
    compact: (session: SessionId): Promise<ChatSessionView> =>
      call("chat_compact", { session }),
    replyPermission: (
      session: SessionId,
      permissionId: string,
      decision: ChatPermissionDecision,
    ): Promise<ChatSessionView> =>
      call("chat_reply_permission", { session, permissionId, decision }),
    takeOver: (session: SessionId, takeover = false): Promise<ChatSessionView> =>
      call("chat_take_over", { session, takeover }),
    releaseWriter: (session: SessionId): Promise<ChatSessionView> =>
      call("chat_release_writer", { session }),
    log: (session: SessionId, query?: ChatLogQuery): Promise<ChatLogPage> =>
      call("chat_log", { session, query: query ?? null }),
    subscribe: (listener: (event: ChatEvent) => void): (() => void) => {
      let disposed = false;
      let unlisten: UnlistenFn | undefined;
      void listen<ChatEvent>("spirit://chat", (event) => listener(event.payload))
        .then((stop) => {
          if (disposed) stop();
          else unlisten = stop;
        })
        .catch(() => {
          // The window can close while the subscription is still starting.
        });
      return () => {
        if (disposed) return;
        disposed = true;
        unlisten?.();
      };
    },
  };

  sessions = {
    list: async (): Promise<SessionCardView[]> => {
      const fleet = await call<FleetView | null>("fleet_get");
      return fleet?.sessions ?? [];
    },
    exportAsif: (
      sessionId: string,
      options: AsifExportOptions,
    ): Promise<AsifExportResult | null> =>
      call("asif_export", { sessionId, options }),
    importAsif: (options: AsifImportOptions): Promise<AsifImportResult | null> =>
      call("asif_import", { options }),
    takeoverSession: (sessionId: string): Promise<SessionTakeoverResult> =>
      call("session_takeover", { sessionId }),
    takeoverCapability: (): ReturnType<
      NonNullable<NonNullable<SpiritBridge["sessions"]>["takeoverCapability"]>
    > => call("session_takeover", { action: "capability" }),
    ensureTakeover: (
      sessionId: string,
    ): ReturnType<
      NonNullable<NonNullable<SpiritBridge["sessions"]>["ensureTakeover"]>
    > => call("session_takeover", { sessionId, action: "ensure" }),
    readTerminal: (
      sessionId: string,
      scrollback?: number,
    ): ReturnType<NonNullable<NonNullable<SpiritBridge["sessions"]>["readTerminal"]>> =>
      call("session_terminal_read", { sessionId, scrollback: scrollback ?? null }),
    streamTerminal: (
      sessionId: string,
      onSnapshot: Parameters<NonNullable<NonNullable<SpiritBridge["sessions"]>["streamTerminal"]>>[1],
      onError?: (error: unknown) => void,
      intervalMs = 1500,
    ): (() => void) => {
      let stopped = false;
      let timer: ReturnType<typeof setTimeout> | undefined;
      const tick = async () => {
        try {
          const snapshot = await this.sessions.readTerminal(sessionId);
          if (!stopped) onSnapshot(snapshot);
        } catch (error) {
          if (!stopped) onError?.(error);
        }
        if (!stopped) timer = setTimeout(() => void tick(), intervalMs);
      };
      void tick();
      return () => {
        stopped = true;
        if (timer) clearTimeout(timer);
      };
    },
  };

  /** One `spirit://terminal` listener fans out to every subscriber. */
  private readonly terminalDataListeners = new Set<(id: string, bytes: Uint8Array) => void>();
  private readonly terminalExitListeners = new Set<(id: string, code: number | null) => void>();
  private terminalListening: Promise<void> | undefined;

  private ensureTerminalListener(): void {
    if (this.terminalListening) return;
    this.terminalListening = listen<TerminalWireEvent>("spirit://terminal", (event) => {
      const payload = event.payload;
      if (payload.kind === "data") {
        const bytes = decodeBase64(payload.data);
        for (const listener of this.terminalDataListeners) listener(payload.terminal_id, bytes);
      } else {
        for (const listener of this.terminalExitListeners) listener(payload.terminal_id, payload.code ?? null);
      }
    }).then(
      () => {
        // The listener lives for the whole app session.
      },
      () => {
        this.terminalListening = undefined;
      },
    );
  }

  terminal: TerminalBridge = {
    open: (sessionId, mode, cols, rows) => {
      this.ensureTerminalListener();
      // Await the listener so no early output is lost.
      return (this.terminalListening ?? Promise.resolve()).then(() =>
        call<TerminalOpenResult>("terminal_open", { sessionId, mode, cols, rows }),
      );
    },
    write: (terminalId, data) => call("terminal_write", { terminalId, data: encodeBase64(data) }),
    resize: (terminalId, cols, rows) => call("terminal_resize", { terminalId, cols, rows }),
    close: (terminalId) => call("terminal_close", { terminalId }),
    info: (sessionId) => call<TerminalInfoView>("terminal_info", { sessionId }),
    takeOver: (sessionId) => call<TerminalHandoffView>("terminal_handoff", { sessionId, action: "take_over" }),
    resume: (sessionId) => call<TerminalHandoffView>("terminal_handoff", { sessionId, action: "resume" }),
    release: (sessionId) => call<TerminalHandoffView>("terminal_handoff", { sessionId, action: "release" }),
    onData: (listener) => {
      this.ensureTerminalListener();
      this.terminalDataListeners.add(listener);
      return () => {
        this.terminalDataListeners.delete(listener);
      };
    },
    onExit: (listener) => {
      this.ensureTerminalListener();
      this.terminalExitListeners.add(listener);
      return () => {
        this.terminalExitListeners.delete(listener);
      };
    },
  };

  localOrchestrators = {
    overview: (): Promise<LocalOrchestratorOverview> =>
      call("local_orchestrator_overview"),
    agentStatus: (): Promise<LocalAgentView> => call("local_agent_status"),
    agentPair: (input: AgentPairInput): Promise<AgentPairing> =>
      call("local_agent_pair", { input }),
    agentPaths: (): Promise<AgentPathView[]> => call("local_agent_paths"),
    agentPathAdd: (input: AgentPathAddInput): Promise<AgentPathView> =>
      call("local_agent_path_add", { input }),
    agentPathRemove: async (project: string): Promise<void> => {
      await call<void>("local_agent_path_remove", { project });
    },
    surfacePair: (input: SurfacePairInput): Promise<SurfacePairResult> =>
      call("local_surface_pair", { input }),
    surfaceList: (node?: string | null): Promise<SurfaceEntryView[]> =>
      call("local_surface_list", { node: node ?? null }),
    surfaceRotate: (input: SurfaceRotateInput): Promise<SurfaceRotateResult> =>
      call("local_surface_rotate", { input }),
    surfaceRevoke: (surface: string): Promise<SurfaceRevokeResult> =>
      call("local_surface_revoke", { surface }),
    orchestratorNew: (input: OrchestratorNewInput): Promise<OrchestratorView> =>
      call("local_orchestrator_new", { input }),
    orchestratorList: (): Promise<OrchestratorView[]> => call("local_orchestrator_list"),
    orchestratorStop: (name: string): Promise<OrchestratorView> =>
      call("local_orchestrator_stop", { name }),
    orchestratorResume: (
      name: string,
      project?: string | null,
      node?: string | null,
    ): Promise<OrchestratorView> =>
      call("local_orchestrator_resume", {
        name,
        project: project ?? null,
        node: node ?? null,
      }),
    orchestratorMove: (
      name: string,
      target: OrchestratorMoveTarget,
    ): Promise<OrchestratorView> =>
      call("local_orchestrator_move", { name, target }),
  };
}
