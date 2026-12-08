import { useEffect, useState, type CSSProperties } from "react";

import type { SpiritBridge } from "../bridge";
import { useConnection, useFleet, useFleetStore, useHosts, useSelectedHostId } from "../state/fleetStore";
import { RawDocumentDrawer } from "../views/capacity/RawDocumentDrawer";
import { AddHostWizard } from "../views/hosts/AddHostWizard";
import { InboxDrawer } from "../views/inbox/InboxDrawer";
import { SessionsDrawer } from "../views/sessions/SessionsDrawer";
import { AddProjectDialog } from "./AddProjectDialog";
import { ErrorNotice } from "./ErrorNotice";
import { InboxView } from "./InboxView";
import { EmptyState } from "../ui";
import { PageHeader } from "./PageHeader";
import { RemoteFilesView } from "./RemoteFilesView";
import { BrainView } from "./BrainView";
import { ChatView } from "./ChatView";
import { useCluster, useClusterStore } from "./clusterStore";
import { initializeConversations } from "./conversations";
import { ContextPanel } from "./ContextPanel";
import { WorkerTerminalView } from "./WorkerTerminalView";
import { FormClusterDialog } from "./FormClusterDialog";
import { PromoteBackupDialog } from "./PromoteBackupDialog";
import { ServerPage } from "./ServerPage";
import { SettingsModal } from "./SettingsModal";
import { SettingsView } from "./SettingsView";
import type { SettingsSectionId } from "./settingsSections";
import { useShellUi, type NextView } from "./shellUi";
import { Sidebar } from "./Sidebar";
import { SpiritMark } from "./SpiritMark";
import { useNextTheme } from "./themePreference";
import { useResizable } from "./useResizable";
import { ConnectPrompt, Welcome } from "./Welcome";
import { WorkersPage } from "./WorkersPage";
import "./theme.css";

/**
 * Calm startup: a centered mark that fades in, then the live cockpit fades in over the
 * same Meadow background on the first snapshot. Motion is dropped for reduced-motion users.
 */

async function resolveLocalNode(bridge: SpiritBridge): Promise<string | null> {
  try {
    const agent = await bridge.localOrchestrators?.agentStatus();
    return agent && agent.state === "connected" && agent.node ? agent.node : null;
  } catch {
    return null;
  }
}

/**
 * The redesigned desktop shell (Meadow theme, chat-first, DeepSeek Harness layout).
 *
 * - No saved server: a full-page welcome with "Add server" and "Set up with AI".
 * - A saved server that is not connected: sidebar + Connect and a local setup chat.
 * - Connected: sidebar (server health, global orchestrator, projects with their
 *   orchestrator and workers), the main view, and a details panel that is closed
 *   until it is toggled or something is opened in it.
 *
 * Main views: an orchestrator session, the server page, a project's workers page,
 * or settings. Hosts, connection, fleet and capacity come from the existing store
 * and bridge; orchestrator chat is driven by `bridge.chat` (see conversations.ts).
 */
export function NextShell({ bridge }: { bridge: SpiritBridge }) {
  const initialize = useFleetStore((state) => state.initialize);
  const hostsLoaded = useFleetStore((state) => state.hostsLoaded);
  const connect = useFleetStore((state) => state.connect);
  const hosts = useHosts();
  const selectedHostId = useSelectedHostId();
  const connection = useConnection();
  const closePanel = useShellUi((state) => state.closePanel);
  const panelOpen = useShellUi((state) => state.panel !== null);
  const fleet = useFleet();
  const cluster = useCluster();
  const loadCluster = useClusterStore((state) => state.loadCluster);
  const [theme, setTheme] = useNextTheme();
  const side = useResizable({ storageKey: "stackspirit.sidebarWidth", initial: 280, min: 220, max: 420, grows: "right" });
  const drawer = useResizable({ storageKey: "stackspirit.panelWidth", initial: 400, min: 320, max: 640, grows: "left" });
  const [addingProject, setAddingProject] = useState(false);
  // Phones: the sidebar is an off-canvas drawer opened from the mobile bar (CSS hides the
  // bar and keeps the sidebar docked on wider viewports).
  const [navOpen, setNavOpen] = useState(false);
  // The connected local node, resolved when the dialog opens; null without a connected agent.
  const [localNode, setLocalNode] = useState<string | null>(null);
  const [projectNotice, setProjectNotice] = useState<string | null>(null);
  const [clusterFormOpen, setClusterFormOpen] = useState(false);
  const [promoteOpen, setPromoteOpen] = useState(false);
  const [promoteTarget, setPromoteTarget] = useState<string | null>(null);
  // Classic drawers, reused unchanged: inbox answers, .asif sessions, raw document.
  const [inboxOpen, setInboxOpen] = useState(false);
  const [rawOpen, setRawOpen] = useState(false);
  const sessionsOpen = useFleetStore((state) => state.sessionsOpen);
  const sessionsIntent = useFleetStore((state) => state.sessionsIntent);
  const closeSessions = useFleetStore((state) => state.closeSessions);

  const connected = connection.state === "connected" || connection.state === "stale";
  // A saved cluster belongs to the saved servers, not to the active connection. Read it
  // once the bridge is initialized and again whenever the active server changes; the
  // store skips preview, and the background read never delays the shell.
  useEffect(() => {
    if (hostsLoaded) void loadCluster();
  }, [bridge, hostsLoaded, connection.host_id, connection.state, loadCluster]);
  // "global" shows the Connect prompt until a saved server is connected; the setup
  // assistant is opened explicitly from the welcome page, the Connect prompt or the
  // sidebar, and chats locally without connecting.
  const [view, setView] = useState<NextView>({ kind: "session", session: "global" });
  // The Brain tab of an orchestrator session: the session key it is open for, or null (Chat).
  const [brainFor, setBrainFor] = useState<string | null>(null);
  const [setupChosen, setSetupChosen] = useState(false);
  const [adding, setAdding] = useState(false);
  // Settings is a centered popup, not a main view: the shell and the open conversation
  // keep their place behind it. The section is remembered across opens.
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsSection, setSettingsSection] = useState<SettingsSectionId>("general");
  const openSettings = (section: SettingsSectionId = "general") => {
    setSettingsSection(section);
    setSettingsOpen(true);
    setNavOpen(false);
  };
  const navigate = (next: NextView) => {
    setView(next);
    setNavOpen(false);
  };

  useEffect(() => {
    let disposed = false;
    let unsubscribe: (() => void) | undefined;
    // Subscribe the conversation cache to the same bridge once. The returned cleanup
    // removes the chat event listener and the fleet listener together.
    const closeConversations = initializeConversations(bridge);
    void initialize(bridge).then((cleanup) => {
      if (disposed) cleanup();
      else unsubscribe = cleanup;
    });
    return () => {
      disposed = true;
      unsubscribe?.();
      closeConversations();
    };
  }, [bridge, initialize]);

  // Follow the connection: leave the setup assistant for the global orchestrator
  // once a server connects, and close the details panel when it disconnects.
  const [lastConnected, setLastConnected] = useState(connected);
  if (connected !== lastConnected) {
    setLastConnected(connected);
    if (connected && view.kind === "session" && view.session === "setup") {
      setView({ kind: "session", session: "global" });
    }
    if (!connected && (view.kind === "server" || view.kind === "workers" || view.kind === "workerSession" || view.kind === "inbox" || view.kind === "files")) {
      setView({ kind: "session", session: "global" });
    }
  }
  useEffect(() => {
    if (!connected) closePanel();
  }, [connected, closePanel]);

  const activeHost =
    hosts.find((host) => host.id === connection.host_id) ??
    hosts.find((host) => host.id === selectedHostId) ??
    hosts[0] ??
    null;

  if (!hostsLoaded) {
    return (
      <div className="nx-welcome nx-boot" aria-busy="true" role="status" data-testid="loading-shell">
        <SpiritMark size={36} />
        <EmptyState title="Starting StackSpirit…" />
      </div>
    );
  }

  const addServerDialog = adding ? <AddHostWizard title="Add a server" onClose={() => setAdding(false)} /> : null;
  const settingsDialog = (
    <SettingsModal open={settingsOpen} onClose={() => setSettingsOpen(false)}>
      <SettingsView
        theme={theme}
        onTheme={setTheme}
        onOpenRaw={() => setRawOpen(true)}
        initialSection={settingsSection}
        onOpenChat={(prompt) => {
          // Global Orchestrator when a Home is connected, otherwise Local Chat.
          const session = connected ? "global" : "local";
          setSettingsOpen(false);
          setView({ kind: "session", session });
          useShellUi.getState().setComposerDraft(session, prompt);
        }}
      />
    </SettingsModal>
  );

  if (hosts.length === 0 && !setupChosen) {
    return (
      <>
        <Welcome
          onAddServer={() => setAdding(true)}
          onSetupWithAi={() => {
            setSetupChosen(true);
            setView({ kind: "session", session: "setup" });
          }}
        />
        {addServerDialog}
        {settingsDialog}
      </>
    );
  }

  const openSession = (project: string | null) => {
    setView({ kind: "session", session: project ? `project:${project}` : "global" });
    setNavOpen(false);
  };
  const openWorkers = (project: string) => {
    setView({ kind: "workers", project });
    setNavOpen(false);
  };
  const openServer = () => {
    setView({ kind: "server" });
    setNavOpen(false);
  };

  const serverLabel = connected && activeHost ? activeHost.label : null;
  // The setup chat can show a saved server without connecting. It is read-only and
  // never exposes a key path; ChatView derives only the key file's name.
  const setupServer =
    view.kind === "session" && view.session === "setup" && hosts.length > 0 ? activeHost : null;
  const scopeProject =
    view.kind === "workers"
      ? view.project
      : view.kind === "workerSession"
        ? view.project
        : view.kind === "session" && view.session.startsWith("project:")
        ? view.session.slice("project:".length)
        : null;

  // `global` or the project of an orchestrator session; other sessions have no Brain tab.
  const brainScope =
    view.kind === "session" && view.session === "global"
      ? "global"
      : view.kind === "session" && view.session.startsWith("project:")
        ? view.session.slice("project:".length)
        : null;
  const showBrainTabs = connected && Boolean(bridge.brain) && brainScope !== null;
  const brainOpen = view.kind === "session" && brainFor === view.session;

  let main;
  if (view.kind === "server" && serverLabel) {
    main = (
      <ServerPage
        serverLabel={serverLabel}
        onOpenProject={openWorkers}
        onFormCluster={() => setClusterFormOpen(true)}
        onOpenInbox={() => setView({ kind: "inbox" })}
        onOpenFiles={bridge.files ? () => setView({ kind: "files" }) : undefined}
        onPromote={(target) => {
          setPromoteTarget(target);
          setPromoteOpen(true);
        }}
      />
    );
  } else if (view.kind === "files" && serverLabel && bridge.files) {
    main = <RemoteFilesView key={`files:${view.path ?? "~"}`} initialPath={view.path ?? "~"} onBack={openServer} />;
  } else if (view.kind === "inbox" && serverLabel) {
    main = (
      <section className="nx-main" aria-label="Inbox">
        <PageHeader title="Inbox" sub="Everything waiting for you, across the server and its projects" />
        <div className="nx-page">
          <div className="nx-page__inner">
            <InboxView scope="all" onOpenSession={openSession} />
          </div>
        </div>
      </section>
    );
  } else if (view.kind === "workerSession" && serverLabel) {
    main = (
      <WorkerTerminalView
        key={`wt:${view.sessionId}`}
        project={view.project}
        jobId={view.jobId}
        sessionId={view.sessionId}
        onBack={() => openWorkers(view.project)}
      />
    );
  } else if (view.kind === "workers" && serverLabel) {
    main = <WorkersPage key={`workers:${view.project}`} project={view.project} onOpenSession={() => openSession(view.project)} />;
  } else if (view.kind === "session" && connected && bridge.brain && brainFor === view.session && brainScope) {
    main = (
      <section className="nx-main" aria-label="Brain">
        <PageHeader title="Brain" sub={brainScope === "global" ? "Global Orchestrator" : `Project ${brainScope}`} />
        <div className="nx-page">
          <div className="nx-page__inner">
            <BrainView key={`brain:${brainScope}`} scope={brainScope} api={bridge.brain} />
          </div>
        </div>
      </section>
    );
  } else if (view.kind === "session" && (connected || view.session === "setup" || view.session === "local")) {
    main = (
      <ChatView
        key={`chat:${view.session}`}
        session={view.session}
        serverLabel={serverLabel}
        savedServer={setupServer}
        onOpenWorkers={openWorkers}
        onOpenEngineSettings={() => {
          openSettings("harnesses");
        }}
      />
    );
  } else if (activeHost) {
    main = (
      <ConnectPrompt
        serverLabel={activeHost.label}
        address={`${activeHost.ssh.user}@${activeHost.ssh.host}${activeHost.ssh.port !== 22 ? `:${activeHost.ssh.port}` : ""}`}
        state={connection.host_id === activeHost.id ? connection.state : "disconnected"}
        error={connection.host_id === activeHost.id ? (connection.error?.message ?? null) : null}
        onConnect={() => void connect(activeHost.id)}
        onChatWithSetupAssistant={() => setView({ kind: "session", session: "setup" })}
      />
    );
  } else {
    main = <ChatView key="chat:setup" session="setup" serverLabel={null} savedServer={null} />;
  }

  return (
    <div
      className={`nx nx-boot-enter${side.dragging || drawer.dragging ? " nx--resizing" : ""}${navOpen ? " nx--nav-open" : ""}`}
      data-testid="next-shell"
      style={{ "--nx-side-w": `${side.width}px`, "--nx-panel-w": `${drawer.width}px` } as CSSProperties}
    >
      <div className="nx-mobilebar" data-testid="mobile-bar">
        <button
          type="button"
          className="nx-mobilebar__menu"
          aria-label={navOpen ? "Close navigation" : "Open navigation"}
          aria-expanded={navOpen}
          data-testid="mobile-nav-toggle"
          onClick={() => setNavOpen((open) => !open)}
        >
          <span aria-hidden="true">☰</span>
        </button>
        <SpiritMark size={22} />
        <span className="nx-mobilebar__name">StackSpirit</span>
        {connected ? (
          <button
            type="button"
            className="nx-mobilebar__inbox"
            data-testid="mobile-inbox"
            onClick={() => navigate({ kind: "inbox" })}
          >
            Inbox
          </button>
        ) : null}
      </div>
      <button
        type="button"
        className="nx-scrim"
        aria-label="Close navigation"
        tabIndex={navOpen ? 0 : -1}
        data-testid="mobile-nav-scrim"
        onClick={() => setNavOpen(false)}
      />
      <Sidebar
        view={view}
        onNavigate={navigate}
        onAddServer={() => setAdding(true)}
        onAddProject={() => {
          setLocalNode(null);
          setProjectNotice(null);
          void resolveLocalNode(bridge).then((node) => {
            setLocalNode(node);
            setAddingProject(true);
          });
        }}
        onFormCluster={() => setClusterFormOpen(true)}
        onOpenSettings={openSettings}
        resizeHandle={side.handleProps}
        resizing={side.dragging}
        onOpenRaw={() => setRawOpen(true)}
      />
      <div className={`nx-stage${panelOpen ? " nx-stage--panel" : ""}`}>
        <div className="nx-column">
          <ErrorNotice />
          {projectNotice ? (
            <p className="nx-notice--status" role="status" data-testid="project-notice">
              {projectNotice}
            </p>
          ) : null}
          {showBrainTabs ? (
            <div className="nx-brain-tabs" role="tablist" aria-label="Orchestrator views" data-testid="brain-tabs">
              <button
                type="button"
                role="tab"
                aria-selected={!brainOpen}
                onClick={() => setBrainFor(null)}
              >
                Chat
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={brainOpen}
                data-testid="brain-tab"
                onClick={() => view.kind === "session" && setBrainFor(view.session)}
              >
                Brain
              </button>
            </div>
          ) : null}
          {main}
        </div>
        {connected ? (
          <ContextPanel
            project={scopeProject}
            onOpenServer={openServer}
            onOpenWorkers={openWorkers}
            onOpenSession={(project) => openSession(project)}
            onOpenWorkerSession={(project, jobId, sessionId) =>
              setView({ kind: "workerSession", project, jobId, sessionId })
            }
            onOpenInbox={() => setInboxOpen(true)}
            resizeHandle={drawer.handleProps}
          />
        ) : null}
      </div>
      {addServerDialog}
      {settingsDialog}
      {clusterFormOpen ? (
        <FormClusterDialog
          hosts={hosts}
          initial={cluster?.config ?? null}
          onClose={() => setClusterFormOpen(false)}
        />
      ) : null}
      {promoteOpen ? (
        <PromoteBackupDialog
          hosts={hosts}
          initialTarget={promoteTarget}
          onClose={() => setPromoteOpen(false)}
          onConnect={(hostId) => {
            void connect(hostId);
            setView({ kind: "server" });
          }}
        />
      ) : null}
      <InboxDrawer key={inboxOpen ? "inbox-open" : "inbox-closed"} open={inboxOpen} onClose={() => setInboxOpen(false)} />
      <RawDocumentDrawer open={rawOpen} onClose={() => setRawOpen(false)} />
      <SessionsDrawer
        key={`${sessionsOpen ? "open" : "closed"}-${sessionsIntent}`}
        open={sessionsOpen}
        onClose={closeSessions}
      />
      {addingProject && serverLabel ? (
        <AddProjectDialog
          serverLabel={serverLabel}
          existing={(fleet?.projects ?? []).map((project) => project.name)}
          onClose={() => setAddingProject(false)}
          localNode={localNode}
          onCreate={async (request, { local }) => {
            if (!bridge.projects) throw { message: "This bridge cannot add projects." };
            const outcome = await bridge.projects.add({ ...request, init: true, orchestrator: "chat" });
            let notice: string | null = null;
            if (local && localNode && outcome.orchestrator && bridge.localOrchestrators) {
              try {
                await bridge.localOrchestrators.orchestratorMove(outcome.orchestrator.name, {
                  kind: "node",
                  node: localNode,
                });
              } catch {
                notice = `Project ${outcome.project} was created, but its chat could not move to ${localNode} and stayed on Home.`;
              }
            }
            await bridge.fleet.refresh().catch(() => undefined);
            setProjectNotice(notice);
            setAddingProject(false);
            setView({ kind: "session", session: `project:${outcome.project}` });
          }}
        />
      ) : null}
    </div>
  );
}
