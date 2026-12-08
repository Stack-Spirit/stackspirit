import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";

import type { SpiritBridge } from "../bridge";
import { toSpiritError } from "../bridge/errors";
import {
  BRAIN_NODE_FILTERS,
  BrainGraph,
  BrainGraphBlank,
  BrainGraphSkeleton,
  type BrainNodeFilter,
} from "./BrainGraph";
import type {
  BrainGraphView,
  BrainModelView,
  BrainRecallView,
  BrainReflectView,
  BrainSnapshotView,
  BrainStatusView,
  ModelChoice,
} from "../bridge/wire";

type BrainApi = NonNullable<SpiritBridge["brain"]>;

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  return `${(bytes / 1024).toFixed(1)} KiB`;
}

function errorText(error: unknown): string {
  const normalized = toSpiritError(error);
  return `${normalized.message}${normalized.hint ? ` ${normalized.hint}` : ""}`;
}

/** Strips ANSI escapes, control bytes and box-drawing glyphs from CLI-sourced status text. */
export function cleanStatusText(text: string): string {
  /* eslint-disable no-control-regex */
  return text
    .replace(/\u001b\[[0-9;?]*[ -/]*[@-~]/g, "")
    .replace(/\u001b[@-Z\\-_]/g, "")
    .replace(/[\u0000-\u0008\u000b-\u001f\u007f]/g, "")
    .replace(/[\u2500-\u257f]+/g, " ")
    .replace(/\s+/g, " ")
    .trim();
  /* eslint-enable no-control-regex */
}

/** Human label for the sidecar mode: Hindsight serving, or the hot-tier fallback. */
export function brainModeLabel(status: BrainStatusView): "Active" | "Hot-tier fallback" {
  return status.hindsight.installed && status.mode === "hindsight" ? "Active" : "Hot-tier fallback";
}

export const LOCAL_ONLY = "local-only";

/** Honest status for the saved Brain model: configured is never claimed as live routing. */
export function brainModelStatus(model: BrainModelView | null): string {
  if (!model) return "Loading model…";
  if (model.mode === "local_only") return "Local-Only · no semantic graph";
  if (model.mode === "hindsight") return "Configured · not routing";
  return "Not configured";
}

/** Command hint shown while Hindsight is not serving: model selection and one-command repair. */
export const BRAIN_MODEL_HINT =
  "Pick the Brain model with `stackspirit brain model set provider/model` (the same ids as the model picker; " +
  "`stackspirit brain model default` uses OpenCode's free model, `stackspirit brain model local-only` opts out of " +
  "the semantic graph). Repair with `stackspirit brain doctor --repair`.";

function Standing({ title, text, empty }: { title: string; text: string | null; empty: string }) {
  return (
    <section className="nx-brain__card" aria-label={title}>
      <h3 className="nx-brain__card-title">{title}</h3>
      {text && text.trim() ? (
        <pre className="nx-brain__text">{text}</pre>
      ) : (
        <p className="nx-brain__empty">{empty}</p>
      )}
    </section>
  );
}

/**
 * The Shared Brain of one orchestrator scope (`global` or a project): sidecar status with a
 * one-click Install/Refresh, the standing Mental Model / MEMORY.md / DECISIONS.md snapshot,
 * a Recall search and **Run Reflect**. Reads run when the tab opens; Install and Reflect run
 * only on click. Hindsight is optional: without it the hot tier and local index still answer.
 */
export function BrainView({ scope, api }: { scope: string; api: BrainApi | undefined }) {
  const [status, setStatus] = useState<BrainStatusView | null>(null);
  const [snapshot, setSnapshot] = useState<BrainSnapshotView | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [installError, setInstallError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [recall, setRecall] = useState<BrainRecallView | null>(null);
  const [recalling, setRecalling] = useState(false);
  const [recallError, setRecallError] = useState<string | null>(null);
  const [reflecting, setReflecting] = useState(false);
  const [reflect, setReflect] = useState<BrainReflectView | null>(null);
  const [reflectError, setReflectError] = useState<string | null>(null);
  const [tab, setTab] = useState<"graph" | "documents">("documents");
  const [nodeFilter, setNodeFilter] = useState<BrainNodeFilter>("all");
  const [graph, setGraph] = useState<BrainGraphView | null>(null);
  const [graphError, setGraphError] = useState<string | null>(null);
  const [recallActive, setRecallActive] = useState(false);
  const [brainModel, setBrainModel] = useState<BrainModelView | null>(null);
  const [models, setModels] = useState<ModelChoice[] | null>(null);
  const [modelChoice, setModelChoice] = useState<string | null>(null);
  const [modelSaving, setModelSaving] = useState(false);
  const [modelError, setModelError] = useState<string | null>(null);
  const alive = useRef(true);
  // Scope the graph was last requested for, and the recall query to fetch it with (if any).
  const graphFor = useRef<string | null>(null);
  const recallQuery = useRef<string | undefined>(undefined);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const load = useCallback(async () => {
    if (!api) return;
    setLoading(true);
    setLoadError(null);
    try {
      const [nextStatus, nextSnapshot] = await Promise.all([api.status(scope), api.snapshot(scope)]);
      if (!alive.current) return;
      setStatus(nextStatus);
      setSnapshot(nextSnapshot);
      // The model picker loads independently: a failure here must not blank the documents.
      const [nextModel, nextModels] = await Promise.allSettled([api.model(), api.models()]);
      if (!alive.current) return;
      if (nextModel.status === "fulfilled") setBrainModel(nextModel.value);
      else setModelError(errorText(nextModel.reason));
      if (nextModels.status === "fulfilled") setModels(nextModels.value);
      else setModelError(errorText(nextModels.reason));
    } catch (error) {
      if (alive.current) setLoadError(errorText(error));
    } finally {
      if (alive.current) setLoading(false);
    }
  }, [api, scope]);

  const loadGraph = useCallback(
    async (text?: string) => {
      if (!api) return;
      setGraphError(null);
      try {
        const next = await api.graph(scope, text);
        if (alive.current) setGraph(next);
      } catch (error) {
        if (alive.current) setGraphError(errorText(error));
      }
    },
    [api, scope],
  );

  // The graph is fetched lazily: only once the Graph tab is opened (or the scope changes under it).
  useEffect(() => {
    if (tab !== "graph" || graphFor.current === scope) return;
    graphFor.current = scope;
    void Promise.resolve().then(() => {
      if (!alive.current) return;
      setGraph(null);
      setRecallActive(recallQuery.current !== undefined);
      return loadGraph(recallQuery.current);
    });
  }, [tab, scope, loadGraph]);

  useEffect(() => {
    // Defer to a microtask so the effect itself never sets state synchronously.
    void Promise.resolve().then(load);
  }, [load]);

  if (!api) {
    return (
      <p className="nx-brain__empty" role="status" data-testid="brain-unavailable">
        The Shared Brain is not available on this connection.
      </p>
    );
  }

  const installed = status?.hindsight.installed ?? false;

  const install = async () => {
    setInstalling(true);
    setInstallError(null);
    try {
      await api.install(scope);
      if (alive.current) await load();
    } catch (error) {
      if (alive.current) setInstallError(errorText(error));
    } finally {
      if (alive.current) setInstalling(false);
    }
  };

  const savedChoice =
    brainModel?.mode === "local_only" ? LOCAL_ONLY : brainModel?.mode === "hindsight" ? (brainModel.model ?? "") : "";
  const selected = modelChoice ?? savedChoice;
  const modelIds = (models ?? []).map((m) => m.id);
  const extraSaved = savedChoice && savedChoice !== LOCAL_ONLY && !modelIds.includes(savedChoice);

  const applyModel = async () => {
    if (!selected) return;
    setModelSaving(true);
    setModelError(null);
    try {
      const next = await api.setModel(selected);
      if (!alive.current) return;
      setBrainModel(next);
      setModelChoice(null);
    } catch (error) {
      if (alive.current) setModelError(errorText(error));
    } finally {
      if (alive.current) setModelSaving(false);
    }
  };

  const search = async (event: FormEvent) => {
    event.preventDefault();
    const text = query.trim();
    if (!text) return;
    setRecalling(true);
    setRecallError(null);
    try {
      recallQuery.current = text;
      if (tab === "graph") {
        const [result] = await Promise.all([api.recall(scope, text), loadGraph(text)]);
        if (alive.current) {
          setRecall(result);
          setRecallActive(true);
        }
      } else {
        // Graph not open: skip the fetch, and build it with this query when it is first opened.
        const result = await api.recall(scope, text);
        graphFor.current = null;
        if (alive.current) {
          setRecall(result);
          setGraph(null);
        }
      }
    } catch (error) {
      if (alive.current) setRecallError(errorText(error));
    } finally {
      if (alive.current) setRecalling(false);
    }
  };

  const runReflect = async () => {
    setReflecting(true);
    setReflectError(null);
    try {
      const result = await api.reflect(scope);
      if (!alive.current) return;
      setReflect(result);
      await load();
    } catch (error) {
      if (alive.current) setReflectError(errorText(error));
    } finally {
      if (alive.current) setReflecting(false);
    }
  };

  return (
    <div className="nx-brain" data-testid="brain-view" data-scope={scope}>
      <section className="nx-brain__status" aria-label="Brain status">
        <div className="nx-brain__status-main">
          {status ? (
            <span
              className={`nx-brain__chip${installed ? " nx-brain__chip--active" : ""}`}
              data-testid="brain-mode"
            >
              {brainModeLabel(status)}
            </span>
          ) : (
            <span className="nx-brain__chip" role="status">
              {loading ? "Loading…" : "Unknown"}
            </span>
          )}
          {status ? (
            <span className="nx-brain__meta">
              {installed
                ? `Hindsight ${status.hindsight.version ?? ""}`.trim()
                : "Hindsight is not installed; recall uses the local index."}
              {" · "}
              {status.retained_entries} retained
              {status.unsynced_entries > 0 ? `, ${status.unsynced_entries} unsynced` : ""}
              {" · MEMORY "}
              {formatBytes(status.memory_bytes)}
              {", DECISIONS "}
              {formatBytes(status.decisions_bytes)}
            </span>
          ) : null}
        </div>
        <div className="nx-brain__actions">
          {!installed ? (
            <button
              type="button"
              className="nx-btn"
              disabled={installing}
              onClick={() => void install()}
            >
              {installing ? "Installing…" : "Install Hindsight"}
            </button>
          ) : null}
          <button type="button" className="nx-btn nx-btn--quiet" disabled={loading} onClick={() => void load()}>
            {loading ? "Refreshing…" : "Refresh"}
          </button>
        </div>
      </section>
      <section className="nx-brain__card" aria-label="Brain model" data-testid="brain-model">
        <div className="nx-brain__row">
          <h3 className="nx-brain__card-title">Brain model</h3>
          <span className="nx-brain__chip" role="status" data-testid="brain-model-status">
            {brainModelStatus(brainModel)}
          </span>
        </div>
        {models && brainModel ? (
          <div className="nx-brain__search">
            <select
              className="nx-search"
              aria-label="Brain model"
              value={selected}
              disabled={modelSaving}
              onChange={(event) => setModelChoice(event.target.value)}
            >
              {savedChoice === "" ? (
                <option value="" disabled>
                  Choose a model…
                </option>
              ) : null}
              {extraSaved ? <option value={savedChoice}>{savedChoice}</option> : null}
              {models.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.label || m.id}
                </option>
              ))}
              <option value={LOCAL_ONLY}>Local-Only (no semantic graph)</option>
            </select>
            <button
              type="button"
              className="nx-btn nx-btn--quiet"
              disabled={modelSaving || !selected || selected === savedChoice}
              onClick={() => void applyModel()}
            >
              {modelSaving ? "Saving…" : "Apply"}
            </button>
          </div>
        ) : (
          <p className="nx-brain__empty" data-testid="brain-model-loading">
            {loading ? "Loading models…" : "Models are not loaded."}
          </p>
        )}
        <p className="nx-brain__empty" data-testid="brain-model-hint">
          Same models as chat. Saving syncs the Hindsight profile; live routing is verified separately.
          Repair with `stackspirit brain doctor --repair`.
        </p>
        {modelError ? (
          <p className="nx-brain__error" role="alert" data-testid="brain-model-error">
            {modelError}
          </p>
        ) : null}
      </section>
      {installError ? (
        <p className="nx-brain__error" role="alert" data-testid="brain-install-error">
          {installError}
        </p>
      ) : null}
      {loadError ? (
        <p className="nx-brain__error" role="alert" data-testid="brain-load-error">
          {loadError}
        </p>
      ) : null}

      <div role="tablist" aria-label="Brain views" className="nx-brain-tabs nx-brain-tabs--view">
        <button type="button" role="tab" aria-selected={tab === "documents"} onClick={() => setTab("documents")}>
          Documents
        </button>
        <button type="button" role="tab" aria-selected={tab === "graph"} onClick={() => setTab("graph")}>
          {graph ? `Graph · ${graph.nodes.length}` : "Graph"}
        </button>
      </div>

      {tab === "graph" ? (
        <section className="nx-brain__card" aria-label="Knowledge graph">
          <div className="nx-bg__bar" role="group" aria-label="Node type filter">
            {BRAIN_NODE_FILTERS.map((f) => (
              <button
                key={f.id}
                type="button"
                className="nx-bg__chip"
                aria-pressed={nodeFilter === f.id}
                onClick={() => setNodeFilter(f.id)}
              >
                {f.label}
              </button>
            ))}
            {recallActive ? (
              <button
                type="button"
                className="nx-bg__chip"
                onClick={() => {
                  setRecallActive(false);
                  recallQuery.current = undefined;
                  void loadGraph();
                }}
              >
                Clear recall highlight
              </button>
            ) : null}
          </div>
          {graphError ? (
            <p className="nx-brain__error" role="alert" data-testid="brain-graph-error">
              {graphError}{" "}
              <button type="button" className="nx-btn nx-btn--quiet" onClick={() => void loadGraph(recallQuery.current)}>
                Retry
              </button>
            </p>
          ) : null}
          {!graph && !graphError ? (
            <BrainGraphSkeleton />
          ) : graph ? (
            graph.nodes.length === 0 ? (
              <BrainGraphBlank />
            ) : (
              <BrainGraph graph={graph} filter={nodeFilter} highlightActive={recallActive} />
            )
          ) : null}
        </section>
      ) : (
        <div className="nx-brain__grid">
          <Standing
            title="Mental model"
            text={snapshot?.mental_model ?? null}
            empty="No mental model yet. Run Reflect to build one."
          />
          <Standing title="MEMORY.md" text={snapshot?.memory ?? null} empty="MEMORY.md is empty." />
          <Standing title="DECISIONS.md" text={snapshot?.decisions ?? null} empty="DECISIONS.md is empty." />
        </div>
      )}

      <section className="nx-brain__card" aria-label="Reflect">
        <div className="nx-brain__row">
          <h3 className="nx-brain__card-title">Reflect</h3>
          <button
            type="button"
            className="nx-btn nx-btn--quiet"
            disabled={reflecting}
            onClick={() => void runReflect()}
          >
            {reflecting ? "Reflecting…" : "Run Reflect"}
          </button>
        </div>
        {reflect ? (
          <p className="nx-brain__meta" role="status" data-testid="brain-reflect-result">
            Mental model refreshed via {reflect.via} ({formatBytes(reflect.mental_model_bytes)})
            {reflect.fallback_reason ? `. ${cleanStatusText(reflect.fallback_reason)}` : ""}
          </p>
        ) : null}
        {reflectError ? (
          <p className="nx-brain__error" role="alert" data-testid="brain-reflect-error">
            {reflectError}
          </p>
        ) : null}
      </section>

      <section className="nx-brain__card" aria-label="Recall">
        <h3 className="nx-brain__card-title">Recall</h3>
        <form className="nx-brain__search" onSubmit={(event) => void search(event)}>
          <input
            type="search"
            className="nx-search"
            aria-label="Recall search"
            placeholder="Search what the brain remembers…"
            value={query}
            maxLength={500}
            onChange={(event) => setQuery(event.target.value)}
          />
          <button type="submit" className="nx-btn nx-btn--quiet" disabled={recalling || !query.trim()}>
            {recalling ? "Searching…" : "Recall"}
          </button>
        </form>
        {recallError ? (
          <p className="nx-brain__error" role="alert" data-testid="brain-recall-error">
            {recallError}
          </p>
        ) : null}
        {recall ? (
          recall.hits.length === 0 ? (
            <p className="nx-brain__empty" data-testid="brain-recall-empty">
              Nothing matched “{recall.query}”.
            </p>
          ) : (
            <ul className="nx-brain__hits" data-testid="brain-hits">
              {recall.hits.map((hit, index) => (
                <li key={`${index}-${hit.text.slice(0, 24)}`} className="nx-brain__hit">
                  <span className="nx-brain__hit-tag">
                    {hit.kind} · {hit.source}
                  </span>
                  <span>{hit.text}</span>
                </li>
              ))}
            </ul>
          )
        ) : null}
      </section>
    </div>
  );
}
