import type {
  EngineProvider,
  HarnessAuthMode,
  HarnessManifest,
  HarnessProbe,
  HarnessTarget,
} from "../bridge/wire";

/**
 * The provider catalog shown under Settings → Harnesses (`docs/HARNESS-PROVIDERS.md`).
 *
 * `connected` is only ever set from evidence the host or the engine actually produced:
 * the engine's own `connected` flag, or a name the harness's own status command listed.
 * Nothing here guesses.
 */
export type ProviderAuthMode = "api_key" | "subscription" | "free";
export type ProviderState = "connected" | "available" | "unavailable";

export interface ProviderEntry {
  id: string;
  name: string;
  /** Null when the source cannot count models. */
  modelCount: number | null;
  freeModelCount: number;
  authMode: ProviderAuthMode;
  state: ProviderState;
  /** Where the proof (or the lack of it) comes from; shown to the owner. */
  evidence: string;
}

const SUBSCRIPTION_PROVIDERS = new Set(["github-copilot"]);

function normalize(value: string): string {
  return value.toLowerCase().replaceAll(/[^a-z0-9]/g, "");
}

function providerAuthMode(provider: EngineProvider): ProviderAuthMode {
  const free = provider.free_model_count ?? 0;
  const total = provider.model_count ?? 0;
  // OpenCode's own provider serves its free models without a key; any other provider is
  // free only when every model it lists is.
  if (free > 0 && (provider.id === "opencode" || free === total)) return "free";
  if (SUBSCRIPTION_PROVIDERS.has(provider.id)) return "subscription";
  return "api_key";
}

function manifestAuthMode(manifest: HarnessManifest): ProviderAuthMode {
  const modes: HarnessAuthMode[] = manifest.auth_modes;
  return modes.includes("api_key") ? "api_key" : "subscription";
}

/**
 * OpenCode (`opencode-http`): the engine's provider catalog for this Mac, plus every
 * name `opencode auth list` proved on the probed target. The Home has no engine
 * catalog in the desktop host, so its list is exactly what the probe proved.
 */
export function buildOpenCodeCatalog(input: {
  target: HarnessTarget;
  engineProviders: EngineProvider[];
  probe: HarnessProbe | null;
}): ProviderEntry[] {
  const entries: ProviderEntry[] = [];
  if (input.target === "local") {
    for (const provider of input.engineProviders) {
      entries.push({
        id: provider.id,
        name: provider.label,
        modelCount: provider.model_count ?? null,
        freeModelCount: provider.free_model_count ?? 0,
        authMode: providerAuthMode(provider),
        state: provider.connected === true ? "connected" : "available",
        evidence:
          provider.connected === true
            ? "The engine reports this provider connected."
            : "In the engine catalog; no sign-in or key proven.",
      });
    }
  }
  const proved = input.probe?.auth === "configured" ? (input.probe.auth_providers ?? []) : [];
  for (const name of proved) {
    const key = normalize(name);
    const existing = entries.find(
      (entry) => normalize(entry.id) === key || normalize(entry.name) === key,
    );
    if (existing) {
      if (existing.state !== "connected") {
        existing.state = "connected";
        existing.evidence = "`opencode auth list` shows a stored sign-in.";
      }
    } else {
      entries.push({
        id: key,
        name,
        modelCount: null,
        freeModelCount: 0,
        authMode: "api_key",
        state: "connected",
        evidence: "`opencode auth list` shows a stored sign-in.",
      });
    }
  }
  return sortProviders(entries);
}

/** Any other harness: the manifest plus exactly what the probe proved. */
export function buildManifestCatalog(
  manifest: HarnessManifest,
  probe: HarnessProbe | null,
): ProviderEntry[] {
  let state: ProviderState = "available";
  let evidence = "The harness has not been probed yet.";
  if (probe) {
    if (probe.binary === "missing") {
      state = "unavailable";
      evidence = `${manifest.binary} is not installed on this target.`;
    } else if (probe.auth === "configured") {
      state = "connected";
      evidence = "The harness's own status command reported a stored sign-in.";
    } else if (probe.binary === "unknown") {
      state = "unavailable";
      evidence = "The target could not be reached to check the harness.";
    } else {
      evidence =
        probe.auth === "missing"
          ? "The harness reported no stored sign-in."
          : "Installed; its sign-in state cannot be proven non-interactively.";
    }
  }
  return [
    {
      id: manifest.id,
      name: manifest.name,
      modelCount: null,
      freeModelCount: 0,
      authMode: manifestAuthMode(manifest),
      state,
      evidence,
    },
  ];
}

function rank(entry: ProviderEntry): number {
  const free = entry.authMode === "free";
  if (entry.state === "connected") return free ? 0 : 1;
  if (entry.state === "available") return free ? 2 : 3;
  return 4;
}

/** Free-and-connected first, then connected, then available, then unavailable. */
export function sortProviders(entries: ProviderEntry[]): ProviderEntry[] {
  return [...entries].sort(
    (left, right) => rank(left) - rank(right) || left.name.localeCompare(right.name),
  );
}

/** Case-insensitive match over provider name and id. */
export function filterProviders(entries: ProviderEntry[], query: string): ProviderEntry[] {
  const needle = query.trim().toLowerCase();
  if (!needle) return entries;
  return entries.filter(
    (entry) =>
      entry.name.toLowerCase().includes(needle) || entry.id.toLowerCase().includes(needle),
  );
}

/** True when some provider is proven usable, so no "Connect a provider" prompt is needed. */
export function hasUsableProvider(entries: ProviderEntry[]): boolean {
  return entries.some((entry) => entry.state === "connected");
}

export const AUTH_MODE_LABELS: Record<ProviderAuthMode, string> = {
  api_key: "API key",
  subscription: "Subscription",
  free: "Free",
};
