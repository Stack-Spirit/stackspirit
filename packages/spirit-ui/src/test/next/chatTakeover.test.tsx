import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { afterEach, describe, expect, it, vi } from "vitest";

import { MockBridge, type MockScenario } from "../../bridge/MockBridge";
import type {
  SessionTakeoverCapability,
  SpiritBridge,
} from "../../bridge/SpiritBridge";
import type {
  ChatAccess,
  ChatOwnershipView,
  ChatSessionView,
  ChatWriterView,
} from "../../bridge/wire";
import { resetConversations } from "../../next/conversations";
import { NextShell } from "../../next/NextShell";
import { resetShellUi } from "../../next/shellUi";
import { resetFleetStore, useFleetStore } from "../../state/fleetStore";

const WCAG_TAGS = ["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"];

const FOREIGN_OWNER: ChatOwnershipView = {
  kind: "opencode",
  label: "OpenCode · macbook",
  holder: "macbook",
  node: "macbook",
  mode: "interactive",
  state: "active",
  activity: "working",
};

const STACKSPIRIT_OWNER: ChatOwnershipView = {
  kind: "desktop_ui",
  label: "StackSpirit · macbook",
  holder: "stackspirit",
  node: "macbook",
  mode: "interactive",
  state: "active",
  activity: "idle",
};

const AVAILABLE_WRITER: ChatWriterView = {
  state: "available",
  can_take_over: true,
  can_release: false,
};

const HELD_WRITER: ChatWriterView = {
  state: "held",
  can_take_over: false,
  can_release: true,
};

interface WriterPatch {
  writer?: ChatWriterView;
  ownership?: ChatOwnershipView | null;
  access?: ChatAccess;
  /** Extra wire fields planted by a test; the UI must never render them. */
  leak?: Record<string, unknown>;
  releaseError?: unknown;
  /** The host's up-front capability; absent keeps an older bridge. */
  capability?: SessionTakeoverCapability;
}

const bridges: MockBridge[] = [];

/**
 * Adds writer fields and deterministic take/release results to the preview bridge.
 * It never fabricates a lease outside the test process: the returned held view is the
 * same safe wire shape a real Tauri command returns.
 */
function patchWriter(bridge: MockBridge, patch: WriterPatch) {
  const chat = bridge.chat;
  if (!chat) throw new Error("the mock has no chat surface");
  let latest: ChatSessionView | null = null;

  const decorate = (view: ChatSessionView): ChatSessionView => ({
    ...view,
    ...(patch.writer ? { writer: patch.writer } : {}),
    ...(patch.ownership !== undefined
      ? { ownership: patch.ownership ?? undefined }
      : {}),
    ...(patch.access ? { access: patch.access } : {}),
    ...(patch.leak ?? {}),
  });

  const start = chat.start.bind(chat);
  chat.start = async (input) => {
    const next = decorate(await start(input));
    latest = next;
    return next;
  };
  const attach = chat.attach.bind(chat);
  chat.attach = async (session) => {
    const next = decorate(await attach(session));
    latest = next;
    return next;
  };

  const readCapability = vi.fn(async () => patch.capability as SessionTakeoverCapability);
  const ensure = vi.fn(async (_session: string): Promise<SessionTakeoverCapability> => {
    void _session;
    return { ...(patch.capability as SessionTakeoverCapability), local_agent_state: "running" };
  });
  const sessions = bridge.sessions as unknown as Record<string, unknown> | undefined;
  if (patch.capability && sessions) {
    sessions.takeoverCapability = readCapability;
    sessions.ensureTakeover = ensure;
  }

  const requireLatest = (): ChatSessionView => {
    if (!latest) throw new Error("chat.start must run before a writer action");
    return latest;
  };

  const takeOver = vi.fn(
    async (_session: string, _replaceHolder?: boolean): Promise<ChatSessionView> => {
      void _session;
      void _replaceHolder;
      const held: ChatSessionView = {
        ...requireLatest(),
        state: "ready",
        attached: true,
        error: null,
        ownership: STACKSPIRIT_OWNER,
        access: "owner",
        writer: HELD_WRITER,
        ...(patch.leak ?? {}),
      };
      latest = held;
      return held;
    },
  );
  chat.takeOver = takeOver;

  const releaseWriter = vi.fn(async (_session: string): Promise<ChatSessionView> => {
    void _session;
    if (patch.releaseError) throw patch.releaseError;
    const available: ChatSessionView = {
      ...requireLatest(),
      state: "ready",
      attached: true,
      error: null,
      ownership: FOREIGN_OWNER,
      access: "read_only",
      writer: AVAILABLE_WRITER,
    };
    latest = available;
    return available;
  });
  chat.releaseWriter = releaseWriter;

  return { takeOver, releaseWriter, readCapability, ensure };
}

async function openGlobal(patch: WriterPatch = {}, scenario: MockScenario = "busy") {
  resetFleetStore();
  resetConversations();
  const bridge = new MockBridge(scenario);
  const writer = patchWriter(bridge, patch);
  bridges.push(bridge);
  const user = userEvent.setup();
  const result = render(<NextShell bridge={bridge as SpiritBridge} />);
  await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
  await user.click(screen.getByTestId("connect-prompt-connect"));
  await waitFor(() =>
    expect(useFleetStore.getState().connection.state).toBe("connected"),
  );
  await screen.findByRole("heading", { name: "Global orchestrator", level: 1 });
  return { bridge, user, ...writer, ...result };
}

async function expectNoWcagViolations() {
  const results = await axe.run(document.body, {
    runOnly: { type: "tag", values: WCAG_TAGS },
  });
  expect(results.violations).toEqual([]);
}

afterEach(() => {
  for (const bridge of bridges.splice(0)) bridge.dispose?.();
  resetConversations();
  resetShellUi();
  resetFleetStore();
  delete document.documentElement.dataset.ui;
  delete document.documentElement.dataset.theme;
});

describe("chat owner surface identity", () => {
  const cases: Array<[string, string | undefined, string, string]> = [
    ["opencode_desktop", "OpenCode Desktop · macbook", "OpenCode Desktop · macbook", "OpenCode Desktop"],
    ["opencode_cli", "OpenCode CLI · macbook", "OpenCode CLI · macbook", "OpenCode CLI"],
    ["opencode_web", "OpenCode Web · macbook", "OpenCode Web · macbook", "OpenCode Web"],
    ["desktop", "StackSpirit Desktop · macbook", "StackSpirit Desktop · macbook", "StackSpirit Desktop"],
    // Legacy rows render unqualified; an unknown kind shows verbatim (title-cased).
    ["opencode", "OpenCode · macbook", "OpenCode · macbook", "OpenCode"],
    ["future-surface", undefined as unknown as string, "Future Surface · macbook", "Future Surface"],
  ];
  it.each(cases)(
    "names a %s owner with its qualified kind in the header chip",
    async (kind, label, expected) => {
      await openGlobal({
        writer: AVAILABLE_WRITER,
        ownership: { ...FOREIGN_OWNER, kind, label: label ?? undefined },
        access: "read_only",
      });
      const chip = await screen.findByTestId("session-ownership");
      expect(chip).toHaveTextContent(expected as string);
    },
  );
});

describe("chat writer takeover", () => {
  it("takes over an eligible session, names the holder, then releases", async () => {
    const { user, takeOver, releaseWriter } = await openGlobal({
      writer: AVAILABLE_WRITER,
      ownership: FOREIGN_OWNER,
      access: "read_only",
    });

    const notice = await screen.findByTestId("readonly-notice");
    expect(within(notice).queryByRole("button")).not.toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Message" })).toBeDisabled();

    await user.click(await screen.findByTestId("writer-take-over"));
    const dialog = await screen.findByRole("alertdialog", {
      name: "Take over from macbook?",
    });
    expect(dialog).toHaveTextContent(
      "OpenCode · macbook is writing in this session. (Working) Taking over makes the other app read-only.",
    );
    expect(dialog).toHaveTextContent(
      "A turn is running. It may be interrupted after a few seconds.",
    );
    expect(dialog).toHaveTextContent(
      "A window that connects to the orchestrator directly may keep working until it notices.",
    );
    expect(dialog).not.toHaveTextContent(/fence|stopped/i);

    await user.click(within(dialog).getByRole("button", { name: "Take over" }));

    expect(await screen.findByTestId("writer-release")).toBeInTheDocument();
    expect(takeOver).toHaveBeenCalledWith("global", true);
    expect(screen.getByTestId("session-writer")).toHaveTextContent("StackSpirit");
    // No second banner row: the bar's chip and Release button say it.
    expect(screen.queryByTestId("chat-head-note")?.textContent ?? "").toBe("");
    // Local <-> Home: while this Mac writes, the one badge says so; one Take over only.
    expect(screen.getByTestId("surface-badge")).toHaveTextContent(
      "StackSpirit Desktop · macbook",
    );
    expect(screen.queryByTestId("ownership-error")).not.toBeInTheDocument();
    expect(screen.queryByText(/Pair this computer as a local node/)).not.toBeInTheDocument();
    expect(screen.queryByTestId("readonly-notice")).not.toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Message" })).toBeEnabled();

    await user.click(screen.getByTestId("writer-release"));

    expect(await screen.findByTestId("writer-take-over")).toBeInTheDocument();
    expect(releaseWriter).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("session-writer")).not.toBeInTheDocument();
    expect(screen.getByTestId("readonly-notice")).toBeInTheDocument();
    expect(screen.queryByTestId("surface-badge")).not.toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Message" })).toBeDisabled();
  });

  it("renders only the held card while this app holds the lease, even with a foreign fleet owner", async () => {
    await openGlobal(
      { writer: HELD_WRITER, ownership: STACKSPIRIT_OWNER, access: "owner" },
      "owner-idle",
    );
    expect(await screen.findByTestId("writer-release")).toBeInTheDocument();
    expect(screen.getByTestId("surface-badge")).toHaveTextContent(
      "StackSpirit Desktop · macbook",
    );
    expect(screen.queryByTestId("ownership-banner")).not.toBeInTheDocument();
    expect(screen.queryByText(/Active on OpenCode/)).not.toBeInTheDocument();
  });

  it("keeps the lease when the chat view is left and reopened", async () => {
    const { user, releaseWriter } = await openGlobal({
      writer: HELD_WRITER,
      ownership: STACKSPIRIT_OWNER,
      access: "owner",
    });
    expect(await screen.findByTestId("writer-release")).toBeInTheDocument();
    const sidebar = screen.getByRole("navigation", { name: "Sessions" });
    // Leave the orchestrator for the Local chat, then come back.
    await user.click(within(sidebar).getByRole("button", { name: /^Local chat/ }));
    await user.click(within(sidebar).getByRole("button", { name: /^Global orchestrator/ }));
    expect(await screen.findByTestId("writer-release")).toBeInTheDocument();
    expect(releaseWriter).not.toHaveBeenCalled();
  });

  it("attaches without the replace flag or a dialog when no one is writing", async () => {
    const { user, takeOver } = await openGlobal({
      writer: AVAILABLE_WRITER,
      ownership: null,
      access: "read_only",
    });

    await user.click(await screen.findByTestId("writer-take-over"));

    await waitFor(() => expect(takeOver).toHaveBeenCalledWith("global", false));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(await screen.findByTestId("writer-release")).toBeInTheDocument();
  });

  it("takes over in one click when this Mac is paired and never attaches on load", async () => {
    const { user, takeOver, ensure, readCapability } = await openGlobal({
      writer: AVAILABLE_WRITER,
      ownership: null,
      access: "read_only",
      capability: {
        can_take_over: true,
        local_node: "macbook",
        local_agent_state: "running",
        reason: null,
      },
    });

    const button = await screen.findByTestId("writer-take-over");
    expect(button).toHaveTextContent("Take over");
    await waitFor(() => expect(readCapability).toHaveBeenCalled());
    expect(takeOver).not.toHaveBeenCalled();
    expect(ensure).not.toHaveBeenCalled();

    await user.click(button);

    expect(await screen.findByTestId("writer-release")).toBeInTheDocument();
    expect(takeOver).toHaveBeenCalledTimes(1);
    expect(takeOver).toHaveBeenCalledWith("global", false);
    expect(ensure).not.toHaveBeenCalled();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  it("pairs this Mac as part of the click, then takes over", async () => {
    const { user, takeOver, ensure } = await openGlobal({
      writer: AVAILABLE_WRITER,
      ownership: null,
      access: "read_only",
      capability: {
        can_take_over: true,
        local_node: "macbook",
        local_agent_state: "unpaired",
        reason: "This Mac is not paired; Take over pairs it first.",
      },
    });

    const button = await screen.findByTestId("writer-take-over");
    expect(button).toHaveTextContent("Pair this Mac");
    expect(ensure).not.toHaveBeenCalled();
    expect(takeOver).not.toHaveBeenCalled();

    await user.click(button);

    expect(await screen.findByTestId("writer-release")).toBeInTheDocument();
    expect(ensure).toHaveBeenCalledWith("global");
    expect(takeOver).toHaveBeenCalledWith("global", false);
    expect(ensure.mock.invocationCallOrder[0]).toBeLessThan(
      takeOver.mock.invocationCallOrder[0] as number,
    );
  });

  it("asks once before taking over from a node that is actively writing", async () => {
    const { user, takeOver, ensure } = await openGlobal({
      writer: AVAILABLE_WRITER,
      ownership: FOREIGN_OWNER,
      access: "read_only",
      capability: {
        can_take_over: true,
        local_node: "macbook",
        local_agent_state: "stopped",
        reason: "The local agent is stopped; Take over starts it.",
      },
    });

    await user.click(await screen.findByTestId("writer-take-over"));
    const dialog = await screen.findByRole("alertdialog", {
      name: "Take over from macbook?",
    });
    expect(takeOver).not.toHaveBeenCalled();
    expect(ensure).not.toHaveBeenCalled();

    await user.click(within(dialog).getByRole("button", { name: "Take over" }));

    expect(await screen.findByTestId("writer-release")).toBeInTheDocument();
    expect(ensure).toHaveBeenCalledTimes(1);
    expect(takeOver).toHaveBeenCalledWith("global", true);
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  it("always confirms before taking over from another app the fleet reports as owner", async () => {
    const { user, takeOver } = await openGlobal({
      writer: AVAILABLE_WRITER,
      ownership: null,
      access: "read_only",
    });
    const fleet = useFleetStore.getState().fleet!;
    const orchestrator = {
      name: "global",
      session_id: "01JCF5WQ8ZK3M2V7N4P6R8T0AB",
      project: null,
      app: "opencode",
      state: "running",
      node: null,
    } as never as (typeof fleet.orchestrators)[number];
    useFleetStore.setState({
      fleet: {
        ...fleet,
        orchestrators: [orchestrator],
        session_owners: [
          {
            session_id: orchestrator.session_id,
            kind: "opencode",
            label: "OpenCode · macbook",
            holder: "macbook",
            node: "macbook",
            activity: "idle",
          } as never,
        ],
      },
    });

    // Take over lives in the one header bar (no owner card).
    await screen.findByTestId("ownership-banner");
    await user.click(await screen.findByTestId("writer-take-over"));
    const dialog = await screen.findByRole("alertdialog");
    expect(takeOver).not.toHaveBeenCalled();
    expect(within(dialog).getByTestId("takeover-foreign-owner")).toHaveTextContent(
      "OpenCode · macbook is active. Taking over will disconnect its writes and switch the session here. Take over anyway?",
    );

    await user.click(within(dialog).getByRole("button", { name: "Take over" }));
    await waitFor(() => expect(takeOver).toHaveBeenCalledWith("global", true));
  });

  it("shows a one-click Resume card, not a dead-end gate box, when a project chat is gated as stopped", async () => {
    resetFleetStore();
    resetConversations();
    const bridge = new MockBridge("chat-project-not-configured");
    bridges.push(bridge);
    const gated = {
      code: "gate",
      message: "chat_gated: the stackspirit orchestrator is stopped; resume it in StackSpirit and retry",
      hint: "Start or resume an opencode orchestrator in StackSpirit, then retry.",
      retryable: false,
    };
    bridge.chat!.start = async () => {
      throw gated;
    };
    bridge.chat!.attach = async () => {
      throw gated;
    };
    const user = userEvent.setup();
    render(<NextShell bridge={bridge as SpiritBridge} />);
    await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
    const prompt = screen.queryByTestId("connect-prompt-connect");
    if (prompt) await user.click(prompt);
    await waitFor(() =>
      expect(useFleetStore.getState().connection.state).toBe("connected"),
    );
    const local = bridge.localOrchestrators!;
    await local.orchestratorNew({
      node: "local-mac",
      app: "opencode",
      project: "stackspirit",
      name: "local-stackspirit",
    });
    await local.orchestratorStop("local-stackspirit");
    const sidebar = screen.getByRole("navigation", { name: "Sessions" });
    await user.click(within(sidebar).getByRole("button", { name: /^stackspirit/ }));
    await user.click(within(sidebar).getByRole("button", { name: /^Orchestrator/ }));

    const card = await screen.findByTestId("start-orchestrator");
    expect(
      within(card).getByRole("button", { name: "Resume stackspirit orchestrator" }),
    ).toBeInTheDocument();
    expect(screen.queryByText("A capability gate is not ready")).not.toBeInTheDocument();
    expect(screen.queryByTestId("chat-error")).not.toBeInTheDocument();
  });

  it("shows the node-hosted reason and never offers a takeover action for a remote node", async () => {
    await openGlobal({
      writer: {
        state: "unavailable",
        can_take_over: false,
        can_release: false,
        reason: "node_hosted",
      },
      ownership: null,
      access: "read_only",
    });

    const reason = await screen.findByTestId("writer-reason");
    expect(reason).toHaveTextContent("runs on a node");
    expect(reason).toHaveTextContent("home-hosted orchestrator");
    expect(screen.queryByTestId("writer-take-over")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Take over" })).not.toBeInTheDocument();

    const notice = screen.getByTestId("readonly-notice");
    expect(within(notice).queryByRole("button")).not.toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Message" })).toBeDisabled();
  });

  it("offers Take over for a co-located node writer and names the node in the confirm dialog", async () => {
    // Core reports a co-located node orchestrator as `available` with `can_take_over`.
    const { user, takeOver } = await openGlobal({
      writer: AVAILABLE_WRITER,
      ownership: FOREIGN_OWNER,
      access: "read_only",
    });

    expect(screen.queryByTestId("writer-reason")).not.toBeInTheDocument();
    const button = await screen.findByTestId("writer-take-over");
    expect(button).toHaveTextContent("Take over");
    await user.click(button);
    const dialog = await screen.findByRole("alertdialog", {
      name: "Take over from macbook?",
    });
    await user.click(within(dialog).getByRole("button", { name: "Take over" }));
    await waitFor(() => expect(takeOver).toHaveBeenCalledWith("global", true));
  });

  it("lets only the can_take_over boolean lift a node_hosted reason", async () => {
    // A node_hosted reason with can_take_over true and state available is takeable...
    const { unmount } = await openGlobal({
      writer: {
        state: "available",
        can_take_over: true,
        can_release: false,
        reason: "node_hosted",
      },
      ownership: null,
      access: "read_only",
    });
    expect(await screen.findByTestId("writer-take-over")).toBeInTheDocument();
    unmount();
    resetFleetStore();

    // ...but a node_hosted reason without the boolean never is, even when available.
    await openGlobal({
      writer: {
        state: "available",
        can_take_over: false,
        can_release: false,
        reason: "node_hosted",
      },
      ownership: null,
      access: "read_only",
    });
    expect(await screen.findByTestId("writer-reason")).toHaveTextContent("runs on a node");
    expect(screen.queryByTestId("writer-take-over")).not.toBeInTheDocument();
  });

  it("shows an unavailable reason with no action", async () => {
    await openGlobal({
      writer: {
        state: "unavailable",
        can_take_over: false,
        can_release: false,
        reason: "stackspirit_too_old",
      },
      ownership: null,
      access: "read_only",
    });

    expect(await screen.findByTestId("writer-reason")).toHaveTextContent(
      "newer stackspirit-agent",
    );
    expect(screen.queryByTestId("writer-take-over")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Take over" })).not.toBeInTheDocument();
  });

  it("shows the not-configured reason with no action when the app is not on the home", async () => {
    await openGlobal({
      writer: {
        state: "unavailable",
        can_take_over: false,
        can_release: false,
        reason: "not_home",
      },
      ownership: null,
      access: "read_only",
    });

    expect(await screen.findByTestId("writer-reason")).toHaveTextContent(
      "not configured for takeover here",
    );
    expect(screen.queryByTestId("writer-take-over")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Take over" })).not.toBeInTheDocument();
  });

  it("traps Tab, cancels with Cancel and Escape, and returns focus to Take over", async () => {
    const { user } = await openGlobal({
      writer: AVAILABLE_WRITER,
      ownership: FOREIGN_OWNER,
      access: "read_only",
    });
    const trigger = await screen.findByTestId("writer-take-over");

    await user.click(trigger);
    let dialog = await screen.findByRole("alertdialog", {
      name: "Take over from macbook?",
    });
    const cancel = within(dialog).getByRole("button", { name: "Cancel" });
    const confirm = within(dialog).getByRole("button", { name: "Take over" });
    expect(cancel).toHaveFocus();

    await user.tab({ shift: true });
    expect(confirm).toHaveFocus();
    await user.tab();
    expect(cancel).toHaveFocus();

    await user.click(cancel);
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();

    await user.click(trigger);
    dialog = await screen.findByRole("alertdialog", {
      name: "Take over from macbook?",
    });
    expect(within(dialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  it("keeps the held writer when release fails with a typed error", async () => {
    const { user, releaseWriter } = await openGlobal({
      writer: HELD_WRITER,
      ownership: STACKSPIRIT_OWNER,
      access: "owner",
      releaseError: {
        code: "chat_writer_lost",
        message: "raw lease text that must not render",
        hint: "raw hint that must not render",
        retryable: false,
      },
    });

    await screen.findByTestId("writer-release");
    await user.click(screen.getByTestId("writer-release"));

    const error = await screen.findByTestId("writer-error");
    expect(error).toHaveAttribute("data-code", "chat_writer_lost");
    expect(error).toHaveTextContent("Another writer took this session over.");
    expect(error).not.toHaveTextContent("raw lease text");
    expect(error).not.toHaveTextContent("raw hint");
    expect(releaseWriter).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("session-writer")).toBeInTheDocument();
    expect(screen.getByTestId("writer-release")).toBeInTheDocument();
  });

  it("never renders lease identifiers, URLs, ports or paths", async () => {
    const leak = {
      token: "canary-lease-token-9f3",
      surface_id: "canary-surface-id-9f3",
      url: "canary-url-9f3",
      port: "canary-port-9f3",
      native_session_id: "canary-native-session-9f3",
      epoch: "canary-epoch-9f3",
      expires_at: "canary-expiry-9f3",
      path: "canary-path-9f3",
    };
    const { user } = await openGlobal({
      writer: AVAILABLE_WRITER,
      ownership: FOREIGN_OWNER,
      access: "read_only",
      leak,
    });

    const markup = () => document.documentElement.outerHTML;
    const expectNoLeaks = () => {
      for (const value of Object.values(leak)) {
        expect(markup()).not.toContain(value);
      }
      expect(markup()).not.toContain("127.0.0.1");
      expect(markup()).not.toContain("http://");
      expect(markup()).not.toContain("https://");
      expect(markup()).not.toContain("Authorization");
      expect(markup()).not.toContain("Bearer");
    };

    await screen.findByTestId("writer-take-over");
    expectNoLeaks();

    await user.click(screen.getByTestId("writer-take-over"));
    await screen.findByRole("alertdialog", { name: "Take over from macbook?" });
    expectNoLeaks();

    await user.click(
      within(screen.getByRole("alertdialog")).getByRole("button", {
        name: "Take over",
      }),
    );
    await screen.findByTestId("writer-release");
    expectNoLeaks();
  });

  for (const theme of ["light", "dark"] as const) {
    it(`meets WCAG 2.2 AA for the action, dialog and held state in ${theme}`, async () => {
      document.documentElement.dataset.theme = theme;
      const { user } = await openGlobal({
        writer: AVAILABLE_WRITER,
        ownership: FOREIGN_OWNER,
        access: "read_only",
      });

      await screen.findByTestId("writer-take-over");
      await expectNoWcagViolations();

      await user.click(screen.getByTestId("writer-take-over"));
      await screen.findByRole("alertdialog", { name: "Take over from macbook?" });
      await expectNoWcagViolations();

      await user.click(
        within(screen.getByRole("alertdialog")).getByRole("button", {
          name: "Take over",
        }),
      );
      await screen.findByTestId("writer-release");
      await expectNoWcagViolations();
    });
  }

  it("puts Take over in the header bar, with the owner and the calm notice on one line under it", async () => {
    const { user } = await openGlobal({
      writer: AVAILABLE_WRITER,
      ownership: null,
      access: "read_only",
    });
    const fleet = useFleetStore.getState().fleet!;
    const orchestrator = {
      name: "global",
      session_id: "01JCF5WQ8ZK3M2V7N4P6R8T0AB",
      project: null,
      app: "opencode",
      state: "running",
      node: null,
    } as never as (typeof fleet.orchestrators)[number];
    useFleetStore.setState({
      fleet: {
        ...fleet,
        orchestrators: [orchestrator],
        session_owners: [
          {
            session_id: orchestrator.session_id,
            kind: "opencode",
            label: "OpenCode · macbook",
            holder: "macbook",
            node: "macbook",
            activity: "idle",
          } as never,
        ],
      },
    });
    const card = await screen.findByTestId("ownership-banner");
    const head = screen.getByRole("banner", { hidden: true });
    const button = await within(head).findByTestId("writer-take-over");
    // One thin bar: the owner indicator is inline in the bar, Take over sits in the bar's right
    // group just before the panel toggle; there is no second ownership row.
    const bar = head.querySelector(".nx-chat-head__bar")!;
    expect(bar).toContainElement(card);
    expect(bar).toContainElement(button);
    expect(head.querySelector(".nx-chat-head__note")?.textContent ?? "").toBe("");
    expect(button.closest(".nx-chat-head__actions")?.lastElementChild).toBe(
      screen.getByTestId("panel-toggle"),
    );
    expect(card).toHaveAttribute("title", expect.stringContaining("Take over to write from this window."));
    expect(screen.queryByTestId("writer-status")).toBeNull();
    expect(within(card).getByTestId("ownership-where")).toBeInTheDocument();
    expect(within(card).getByTestId("ownership-activity")).toHaveTextContent("Idle");
    expect(within(card).getByTestId("ownership-takeover-hint")).toHaveTextContent(
      "Take over to write from this window.",
    );
    // One control only, and the read-only notice itself stays button-free.
    expect(screen.getAllByTestId("writer-take-over")).toHaveLength(1);
    const notice = screen.queryByTestId("readonly-notice");
    if (notice) expect(within(notice).queryByRole("button")).toBeNull();
    expect(button).toBeEnabled();
    void user;
  });
});
