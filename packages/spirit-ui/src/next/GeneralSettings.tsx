import { useCallback, useEffect, useState } from "react";

import type { HeadroomStatusView } from "../bridge/wire";
import {
  HEADROOM_STATE_LABEL,
  headroomModeLabel,
  headroomState,
} from "./ComposerStats";
import {
  useConnection,
  useFleetStore,
  useHosts,
  useSelectedHostId,
} from "../state/fleetStore";
import type { ThemePreference } from "./themePreference";

/** The Headroom slice of the bridge; defaults to the connected bridge. */
export interface HeadroomApi {
  headroomStatus?: () => Promise<HeadroomStatusView>;
  headroomToggle?: (enabled: boolean) => Promise<HeadroomStatusView>;
  headroomInstall?: () => Promise<HeadroomStatusView>;
}

const NO_HEADROOM: HeadroomApi = {};

function errorText(error: unknown): string {
  if (error && typeof error === "object" && "message" in error) {
    return String((error as { message: unknown }).message);
  }
  return "The request failed.";
}

function HeadroomCard({ api }: { api: HeadroomApi }) {
  const [status, setStatus] = useState<HeadroomStatusView | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const available = Boolean(api.headroomStatus);

  const run = useCallback(async (call?: () => Promise<HeadroomStatusView>) => {
    if (!call) return;
    setBusy(true);
    try {
      await call();
      // Always re-read: the typed status, not the action's reply, is the truth shown.
      const next = await api.headroomStatus?.();
      if (next) setStatus(next);
      setFailure(null);
    } catch (error) {
      setFailure(errorText(error));
    } finally {
      setBusy(false);
    }
  }, [api]);

  useEffect(() => {
    let live = true;
    api.headroomStatus?.().then(
      (view) => {
        if (live) setStatus(view);
      },
      (error) => {
        if (live) setFailure(errorText(error));
      },
    );
    return () => {
      live = false;
    };
  }, [api]);

  const state = headroomState(status);
  const label = state ? HEADROOM_STATE_LABEL[state] : null;
  const statusText =
    state === "active" && status
      ? `Active · ${headroomModeLabel(status.mode)}`
      : label ?? (failure ? "Status unavailable" : available ? "Checking…" : "Unavailable");

  return (
    <section className="nx-settings__card" aria-labelledby="settings-headroom" data-testid="headroom-card">
      <h4 id="settings-headroom">Context Compression (Headroom)</h4>
      <div className="nx-settings__row">
        <span>
          Status
          <small>
            Headroom is an external uv / headroom-ai sidecar; it is never bundled inside the app.
            {state === "bypassed" || !available
              ? " It is not available here, so traffic is not compressed."
              : ""}
          </small>
        </span>
        <span className="nx-chip nx-chip--muted" data-testid="headroom-status">{statusText}</span>
      </div>
      {status && state === "active" ? (
        <div className="nx-settings__row" data-testid="headroom-savings">
          <span>
            Token savings
            <small>
              {status.compression_ratio != null
                ? `Compression ratio ${status.compression_ratio.toFixed(2)}`
                : "Reported by the sidecar"}
            </small>
          </span>
          <span className="nx-chip nx-chip--local">{status.tokens_saved.toLocaleString("en-US")} tok saved</span>
        </div>
      ) : null}
      <div className="nx-settings__row">
        <span>
          Compression
          <small>Routing is fail-open: a missing or slow sidecar is bypassed.</small>
        </span>
        <span className="nx-settings__actions">
          <button
            type="button"
            role="switch"
            aria-checked={Boolean(status?.enabled)}
            aria-label="Enable Headroom"
            className="nx-btn nx-btn--quiet nx-btn--sm"
            disabled={busy || !api.headroomToggle || !status}
            onClick={() => void run(() => api.headroomToggle!(!status?.enabled))}
          >
            {status?.enabled ? "On" : "Off"}
          </button>
          <button
            type="button"
            className="nx-btn nx-btn--quiet nx-btn--sm"
            disabled={busy || !api.headroomInstall}
            onClick={() => void run(api.headroomInstall)}
          >
            {status?.installed ? "Refresh" : "Install"}
          </button>
        </span>
      </div>
      {failure ? (
        <p role="alert" className="nx-settings__error" data-testid="headroom-error">
          Headroom: {failure}
        </p>
      ) : null}
    </section>
  );
}

export interface GeneralSettingsProps {
  /** Overrides the bridge's Headroom calls (tests). */
  headroomApi?: HeadroomApi;
  theme: ThemePreference;
  onTheme: (theme: ThemePreference) => void;
  onOpenRaw?: () => void;
}

const THEME_OPTIONS: Array<{ value: ThemePreference; label: string }> = [
  { value: "system", label: "System" },
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
];

/**
 * Settings → General. Appearance is limited to facts the shell actually applies
 * (the Meadow theme switch); workspace defaults point at the saved server the app
 * already remembers. Session export and the raw document stay here because they are
 * data controls, not machine setup.
 */
export function GeneralSettings({ theme, onTheme, onOpenRaw, headroomApi }: GeneralSettingsProps) {
  const bridge = useFleetStore((state) => state.bridge);
  const hosts = useHosts();
  const connection = useConnection();
  const selectedHostId = useSelectedHostId();
  const selectHost = useFleetStore((state) => state.selectHost);
  const openSessions = useFleetStore((state) => state.openSessions);
  const sessionsAvailable = useFleetStore((state) => Boolean(state.bridge?.sessions));
  const connected = connection.state === "connected" || connection.state === "stale";
  const activeHost =
    hosts.find((host) => host.id === connection.host_id) ??
    hosts.find((host) => host.id === selectedHostId) ??
    hosts[0] ??
    null;

  return (
    <div className="nx-settings-section" data-testid="settings-general">
      <header className="nx-settings-section__head">
        <h3>General</h3>
        <p>Theme, the shell's everyday appearance and the workspace StackSpirit opens.</p>
      </header>

      <section className="nx-settings__card" aria-labelledby="settings-appearance">
        <h4 id="settings-appearance">Appearance</h4>
        <div className="nx-settings__row">
          <span>
            Theme
            <small>System follows your computer's light or dark setting.</small>
          </span>
          <div className="nx-segment" role="group" aria-label="Theme">
            {THEME_OPTIONS.map((option) => (
              <button
                key={option.value}
                type="button"
                aria-pressed={theme === option.value}
                onClick={() => onTheme(option.value)}
              >
                {option.label}
              </button>
            ))}
          </div>
        </div>
        <div className="nx-settings__row">
          <span>
            Interface
            <small>Meadow is the calm, chat-first shell built for long sessions.</small>
          </span>
          <span className="nx-chip nx-chip--server">Meadow</span>
        </div>
      </section>

      <section className="nx-settings__card" aria-labelledby="settings-workspace">
        <h4 id="settings-workspace">Workspace defaults</h4>
        <label className="nx-settings__row" htmlFor="settings-default-server">
          <span>
            Default server
            <small>The saved server the sidebar and Server page open first.</small>
          </span>
          <select
            id="settings-default-server"
            className="nx-select"
            value={activeHost?.id ?? ""}
            disabled={hosts.length === 0}
            onChange={(event) => selectHost(event.target.value)}
          >
            {hosts.length === 0 ? <option value="">No saved server</option> : null}
            {hosts.map((host) => (
              <option key={host.id} value={host.id}>
                {host.label}
              </option>
            ))}
          </select>
        </label>
        <div className="nx-settings__row">
          <span>
            New project chats
            <small>
              A project chat is created on this Mac when its local agent is connected;
              otherwise it stays on Home.
            </small>
          </span>
          <span className="nx-chip nx-chip--local">Local first</span>
        </div>
        <div className="nx-settings__row">
          <span>
            Global chat
            <small>Global sessions stay on Local until Home chat transport is approved.</small>
          </span>
          <span className="nx-chip nx-chip--local">Local · this Mac</span>
        </div>
      </section>

      <HeadroomCard api={headroomApi ?? bridge ?? NO_HEADROOM} />

      <section className="nx-settings__card" aria-labelledby="settings-data">
        <h4 id="settings-data">Sessions &amp; data</h4>
        <div className="nx-settings__row">
          <span>
            Portable sessions
            <small>Export and import .asif.zip session packages for a connected Home.</small>
          </span>
          <span className="nx-settings__actions">
            <button
              type="button"
              className="nx-btn nx-btn--quiet nx-btn--sm"
              disabled={!sessionsAvailable || !connected}
              onClick={() => openSessions("list")}
            >
              Sessions
            </button>
            {onOpenRaw ? (
              <button
                type="button"
                className="nx-btn nx-btn--quiet nx-btn--sm"
                disabled={!connected}
                onClick={onOpenRaw}
              >
                Raw StackSpirit document
              </button>
            ) : null}
          </span>
        </div>
      </section>
    </div>
  );
}
