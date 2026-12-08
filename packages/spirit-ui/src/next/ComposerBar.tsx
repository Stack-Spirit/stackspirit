import {
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type DragEvent,
  type KeyboardEvent,
} from "react";

import type {
  ChatAttachment,
  ChatModelView,
  SessionId,
  SpiritErrorDto,
} from "../bridge/wire";
import { Modal } from "../components/Modal";
import { MenuGroup, MenuItem, ScrollRegion, Seat } from "../ui";
import type { TelemetryUsage } from "./ContextMeter";
import { ComposerDock, surfaceOf } from "./ComposerStats";
import type { HeadroomStatusView } from "../bridge/wire";
import { useFleetStore } from "../state/fleetStore";
import {
  SLASH_COMMANDS,
  exactSlashCommand,
  filterSlashCommands,
  slashQuery,
  type SlashCommand,
  type SlashCommandId,
} from "./slashCommands";

export { ComposerDock, ComposerStats } from "./ComposerStats";
import { SettingsPage } from "./SettingsPage";

/**
 * How a model is named in the composer. Included free models are labelled with the
 * bundled engine's OpenCode free tier; a BYOK or orchestrator-owned choice never
 * borrows that label.
 */
export function modelDisplayLabel(model: ChatModelView | null): string {
  if (!model) return "No model";
  if (model.tier === "included") return `OpenCode free · ${model.label}`;
  if (model.tier === "byok") return `BYOK · ${model.label}`;
  if (model.tier === "orchestrator") return `Orchestrator · ${model.label}`;
  return model.label;
}

/**
 * The reasoning effort a model starts on, like OpenCode: `medium`, else `high`, else the
 * first variant the model declares. A model without variants has no effort (`null`).
 */
export function defaultVariant(variants: string[]): string | null {
  if (variants.length === 0) return null;
  if (variants.includes("medium")) return "medium";
  if (variants.includes("high")) return "high";
  return variants[0]!;
}

/**
 * Provider order the connect dialog uses (mirrors `POPULAR_PROVIDER_IDS` in
 * `crates/spirit-core/src/engine/providers.rs`). Connected sections follow it, then
 * fall back to alphabetical by display label.
 */
export const POPULAR_PROVIDER_IDS = [
  "opencode",
  "opencode-go",
  "anthropic",
  "github-copilot",
  "openai",
  "google",
  "openrouter",
  "vercel",
] as const;

const PROVIDER_LABELS: Record<string, string> = {
  opencode: "OpenCode",
  "opencode-go": "OpenCode Go",
  anthropic: "Anthropic",
  openai: "OpenAI",
  google: "Google",
  openrouter: "OpenRouter",
  deepseek: "DeepSeek",
  "github-copilot": "GitHub Copilot",
  vercel: "Vercel",
};

/** A readable provider name for a provider id the engine reports. */
export function providerDisplayLabel(provider: string): string {
  const known = PROVIDER_LABELS[provider];
  if (known) return known;
  return provider ? provider.charAt(0).toUpperCase() + provider.slice(1) : "Other";
}

export interface ChatModelGroup {
  /** `included` for the bundled free models, otherwise the provider id. */
  id: string;
  title: string;
  tier: "included" | "byok" | "orchestrator";
  models: ChatModelView[];
}

function popularRank(provider: string): number {
  const index = (POPULAR_PROVIDER_IDS as readonly string[]).indexOf(provider);
  return index === -1 ? POPULAR_PROVIDER_IDS.length : index;
}

/**
 * Groups the verified chat model list the way the picker shows it: the bundled free
 * models first under "OpenCode Free", then one named section per connected provider,
 * popular providers first and the rest alphabetical. Empty groups are never produced.
 */
export function groupChatModels(models: ChatModelView[]): ChatModelGroup[] {
  const included = models.filter((model) => model.tier === "included");
  const byProvider = new Map<string, ChatModelView[]>();
  for (const model of models) {
    if (model.tier === "included") continue;
    const list = byProvider.get(model.provider) ?? [];
    list.push(model);
    byProvider.set(model.provider, list);
  }
  const sections: ChatModelGroup[] = [...byProvider.entries()].map(([provider, list]) => ({
    id: provider,
    title: providerDisplayLabel(provider),
    tier: list.every((model) => model.tier === "orchestrator") ? "orchestrator" : "byok",
    models: list,
  }));
  sections.sort(
    (a, b) =>
      popularRank(a.id) - popularRank(b.id) ||
      a.title.localeCompare(b.title, undefined, { sensitivity: "base" }),
  );
  return [
    ...(included.length > 0
      ? [{ id: "included", title: "OpenCode Free", tier: "included" as const, models: included }]
      : []),
    ...sections,
  ];
}

/** Case-insensitive, multi-word substring match over label, id and provider name/id. */
export function filterChatModels(models: ChatModelView[], query: string): ChatModelView[] {
  const tokens = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (tokens.length === 0) return models;
  return models.filter((model) => {
    const haystack = [
      model.label,
      model.id,
      model.provider,
      providerDisplayLabel(model.provider),
      model.tier === "included" ? "opencode free" : "",
    ]
      .join(" ")
      .toLowerCase();
    return tokens.every((token) => haystack.includes(token));
  });
}

/** The secondary id line: the id without its provider prefix, when it adds information. */
function modelSubId(model: ChatModelView): string | null {
  if (model.tier === "included") return null;
  const prefix = `${model.provider}/`;
  const rest = model.id.startsWith(prefix) ? model.id.slice(prefix.length) : model.id;
  return rest && rest !== model.label ? rest : null;
}

function tierBadge(tier: ChatModelGroup["tier"]): string {
  if (tier === "included") return "Free";
  if (tier === "orchestrator") return "Orchestrator";
  return "Connected";
}

/** Largest single attachment, in bytes. */
export const MAX_ATTACHMENT_BYTES = 5 * 1024 * 1024;
/** Most attachments on one turn. */
export const MAX_ATTACHMENTS = 8;
const ACCEPT =
  "image/*,application/pdf,text/*,.md,.json,.yaml,.yml,.toml,.rs,.ts,.tsx,.js,.jsx,.py,.go,.java,.c,.cpp,.h,.sh,.css,.html,.sql,.log";

/** Reads one file as a `data:` URI attachment. */
function readAttachment(file: File): Promise<ChatAttachment> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(new Error(`Could not read ${file.name}.`));
    reader.onload = () => {
      const mime = file.type || "text/plain";
      let url = String(reader.result);
      // Some platforms leave the MIME empty in the data URI.
      if (url.startsWith("data:;")) url = `data:${mime};${url.slice(6)}`;
      resolve({ filename: file.name || "pasted-image", mime, url });
    };
    reader.readAsDataURL(file);
  });
}

/** `1.2 MB` style size for an attachment chip. */
export function formatFileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** True when a drag carries files (not selected text or a link). */
function hasFiles(event: { dataTransfer?: DataTransfer | null }): boolean {
  const types = event.dataTransfer?.types;
  return types ? Array.from(types).includes("Files") : false;
}

function capitalize(value: string): string {
  return value.charAt(0).toUpperCase() + value.slice(1);
}

interface PendingAttachment extends ChatAttachment {
  key: string;
  size: number;
}

export interface ComposerBarProps {
  session: SessionId;
  placeholder: string;
  /** The model the session reports, or null when it reports none. */
  model: ChatModelView | null;
  /**
   * The verified usable list. `undefined` means the transport cannot list models
   * (an orchestrator owns its config); an empty array is an honest "none".
   */
  models?: ChatModelView[];
  /** True only when the engine genuinely reports zero usable models. */
  modelMissing: boolean;
  /** Seat text when no model can be read; an orchestrator reads "Orchestrator default". */
  noModelLabel?: string;
  disabled: boolean;
  streaming: boolean;
  /** A turn is being accepted; the primary button shows a spinner. */
  sending?: boolean;
  stopped: boolean;
  /**
   * Keep the inline model picker usable while the composer is otherwise locked
   * (a retrying turn or a recoverable error). The textarea and Send stay disabled.
   */
  allowModelSwitch?: boolean;
  /** Bump this counter to open and focus the model picker from a recovery notice. */
  openModelPickerRequest?: number;
  /** True while the card sits in the centered hero; false when docked. */
  hero?: boolean;
  usage?: TelemetryUsage | null;
  /** Workspace / project / server label shown in the stats bar. */
  workspace?: string | null;
  /** May return the acceptance promise so the primary button can show a spinner. */
  onSend: (
    text: string,
    options?: { variant?: string | null; attachments?: ChatAttachment[] },
  ) => void | Promise<void>;
  onStop: () => void;
  onStart: () => void;
  onSelectModel?: (modelId: string) => void;
  /** Reveals the app-owned secure server card; never opens it on its own. */
  onConnectServer?: () => void;
  showConnectServer?: boolean;
  onOpenEngineSettings?: () => void;
  /**
   * The Harness selector. `onSelect` sets the default for new chats; `lockedReason` makes it
   * display-only with a short explanation (an attached orchestrator cannot switch harness).
   */
  harness?: {
    id: string;
    options: string[];
    onSelect?: (id: string) => void;
    lockedReason?: string | null;
  };
  /** An editable draft to place in the field (e.g. an inbox discussion). Applied once per nonce. */
  draft?: { text: string; nonce: number } | null;
  onDraftApplied?: () => void;
  /** `/compact` and the context-ring button; resolves when compaction finished, rejects on failure. */
  onCompact?: () => Promise<void>;
  /** In-flight compaction from the conversation store (the per-session guard). */
  compactBusy?: boolean;
  /** Typed failure of the last compaction from the store. */
  compactError?: SpiritErrorDto | null;
  /** `/model`: open the inline model picker. */
  onOpenModelPicker?: () => void;
  /** `/handoff`: open the handoff / surface-transfer flow. Absent means "not available yet". */
  onHandoff?: () => void;
  /** The session is read-only (another writer holds the lease). */
  readOnly?: boolean;
}

interface SlashItem extends SlashCommand {
  /** Why the command cannot run right now; selecting it shows this instead. */
  unavailable: string | null;
}

/**
 * The elevated Meadow composer card.
 *
 * One instance stays mounted in the empty hero and in the docked layout, so moving
 * from the centre to the bottom of the chat never remounts the textarea. If a turn
 * disables it, the field regains focus when the session returns to ready. The left
 * control row owns the inline model picker and the compact connect action; the right
 * owns the single 32 px circular Send / Stop button.
 */
export function ComposerBar({
  session,
  placeholder,
  model,
  models,
  modelMissing,
  noModelLabel,
  disabled,
  streaming,
  sending = false,
  stopped,
  allowModelSwitch = false,
  openModelPickerRequest = 0,
  hero = false,
  usage,
  workspace,
  onSend,
  onStop,
  onStart,
  onSelectModel,
  onConnectServer,
  showConnectServer = false,
  onOpenEngineSettings,
  harness,
  draft = null,
  onDraftApplied,
  onCompact,
  compactBusy = false,
  compactError = null,
  onOpenModelPicker,
  onHandoff,
  readOnly = false,
}: ComposerBarProps) {
  const [text, setText] = useState("");
  const compacting = compactBusy;
  const headroomStatus = useFleetStore((state) => state.bridge?.headroomStatus);
  const [headroom, setHeadroom] = useState<HeadroomStatusView | null>(null);
  useEffect(() => {
    if (!headroomStatus) return;
    let live = true;
    headroomStatus().then(
      (view) => live && setHeadroom(view),
      () => live && setHeadroom(null),
    );
    return () => {
      live = false;
    };
  }, [headroomStatus, usage]);
  const [notice, setNotice] = useState<{ kind: "ok" | "error" | "info"; text: string } | null>(null);
  const [slashIndex, setSlashIndex] = useState(0);
  const [dismissedFor, setDismissedFor] = useState<string | null>(null);
  const listId = useId();
  const [submitting, setSubmitting] = useState(false);
  const [providerSettingsOpen, setProviderSettingsOpen] = useState(false);
  const [attachments, setAttachments] = useState<PendingAttachment[]>([]);
  const [attachError, setAttachError] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [variantByModel, setVariantByModel] = useState<Record<string, string>>({});
  const fileInput = useRef<HTMLInputElement>(null);
  const textarea = useRef<HTMLTextAreaElement>(null);
  /** True while the Message field owns (or is about to regain) focus. */
  const restoreFocus = useRef(false);
  /** True after the Stop button click, so the field regains focus when the turn ends. */
  const stopRequested = useRef(false);
  const id = useId();

  useEffect(() => {
    const element = textarea.current;
    if (!element) return;
    element.style.height = "auto";
    const next = Math.min(Math.max(element.scrollHeight, 24), 200);
    element.style.height = `${next}px`;
    // `hero` is a dependency so the two-line hero floor collapses back to the
    // one-line docked height when the first turn moves the card down.
  }, [text, hero]);

  // A disabled control cannot keep DOM focus. When a turn starts the field is
  // disabled, so the browser moves focus to BODY; return it once the session is
  // ready again, unless the owner deliberately focused another control meanwhile.
  useEffect(() => {
    const element = textarea.current;
    if (!element || disabled || !restoreFocus.current) return;
    restoreFocus.current = false;
    if (document.activeElement === document.body) element.focus();
  }, [disabled]);

  useEffect(() => {
    const element = textarea.current;
    if (!element || disabled || !stopRequested.current) return;
    stopRequested.current = false;
    element.focus();
  }, [disabled]);

  const appliedDraft = useRef(0);
  useEffect(() => {
    if (!draft || draft.nonce === appliedDraft.current) return;
    appliedDraft.current = draft.nonce;
    setText(draft.text);
    onDraftApplied?.();
    const element = textarea.current;
    if (element && !element.disabled) {
      element.focus();
      element.setSelectionRange(draft.text.length, draft.text.length);
    }
  }, [draft, onDraftApplied]);

  // Reasoning effort is strictly the selected model's own declared variants.
  const modelVariants = useMemo(() => {
    const found = models?.find((candidate) => candidate.id === model?.id) ?? model;
    return found?.variants ?? [];
  }, [models, model]);
  const chosen = model ? variantByModel[model.id] : undefined;
  const activeVariant =
    chosen && modelVariants.includes(chosen) ? chosen : defaultVariant(modelVariants);

  async function addFiles(files: File[]) {
    if (files.length === 0) return;
    setAttachError(null);
    const next: PendingAttachment[] = [];
    for (const file of files) {
      if (attachments.length + next.length >= MAX_ATTACHMENTS) {
        setAttachError(`You can attach up to ${MAX_ATTACHMENTS} files per message.`);
        break;
      }
      if (file.size > MAX_ATTACHMENT_BYTES) {
        setAttachError(
          `${file.name || "File"} is too large. The limit is ${MAX_ATTACHMENT_BYTES / (1024 * 1024)} MB per file.`,
        );
        continue;
      }
      try {
        const item = await readAttachment(file);
        next.push({ ...item, size: file.size, key: `${Date.now()}-${Math.random().toString(36).slice(2)}` });
      } catch (caught) {
        setAttachError(caught instanceof Error ? caught.message : "Could not read the file.");
      }
    }
    if (next.length > 0) setAttachments((current) => [...current, ...next]);
  }

  function onPaste(event: ClipboardEvent<HTMLTextAreaElement>) {
    if (disabled) return;
    const files = Array.from(event.clipboardData?.files ?? []);
    if (files.length === 0) return;
    event.preventDefault();
    void addFiles(files);
  }

  // Dragging a file anywhere over the window lights the dropzone; dropping it anywhere
  // outside the composer is caught too, so the webview never navigates to the file.
  const dragDepth = useRef(0);
  const addFilesRef = useRef(addFiles);
  addFilesRef.current = addFiles;
  if (disabled && dragging) setDragging(false);
  useEffect(() => {
    if (disabled) {
      dragDepth.current = 0;
      return;
    }
    const enter = (event: globalThis.DragEvent) => {
      if (!hasFiles(event)) return;
      dragDepth.current += 1;
      setDragging(true);
    };
    const leave = (event: globalThis.DragEvent) => {
      if (!hasFiles(event)) return;
      dragDepth.current = Math.max(0, dragDepth.current - 1);
      if (dragDepth.current === 0) setDragging(false);
    };
    const over = (event: globalThis.DragEvent) => {
      if (hasFiles(event)) event.preventDefault();
    };
    const drop = (event: globalThis.DragEvent) => {
      if (!hasFiles(event)) return;
      dragDepth.current = 0;
      setDragging(false);
      // The composer form already handled (and prevented) its own drop.
      if (event.defaultPrevented) return;
      event.preventDefault();
      void addFilesRef.current(Array.from(event.dataTransfer?.files ?? []));
    };
    window.addEventListener("dragenter", enter);
    window.addEventListener("dragleave", leave);
    window.addEventListener("dragover", over);
    window.addEventListener("drop", drop);
    return () => {
      window.removeEventListener("dragenter", enter);
      window.removeEventListener("dragleave", leave);
      window.removeEventListener("dragover", over);
      window.removeEventListener("drop", drop);
    };
  }, [disabled]);

  function onDrop(event: DragEvent<HTMLFormElement>) {
    event.preventDefault();
    dragDepth.current = 0;
    setDragging(false);
    if (disabled) return;
    void addFiles(Array.from(event.dataTransfer?.files ?? []));
  }

  const isOrchestratorSurface = session !== "local" && session !== "setup";
  const slashItems: SlashItem[] = useMemo(() => {
    const reasons: Record<SlashCommandId, string | null> = {
      compact: !onCompact
        ? "Compaction is not available on this bridge."
        : readOnly
          ? "This session is read-only here."
          : compacting
            ? "Already compacting."
            : null,
      model: onOpenModelPicker ? null : "This session cannot switch model here.",
      stop: streaming ? null : "No turn is running.",
      new:
        session === "local"
          ? null
          : "Global and Project chats continue one session; use /handoff to move it.",
      handoff: isOrchestratorSurface ? null : "Handoff applies to orchestrator sessions.",
    };
    return SLASH_COMMANDS.map((command) => ({ ...command, unavailable: reasons[command.id] }));
  }, [onCompact, readOnly, compacting, onOpenModelPicker, streaming, session, isOrchestratorSurface]);

  const query = slashQuery(text);
  const matches = useMemo(
    () => (query === null ? [] : filterSlashCommands(query).flatMap((c) => slashItems.filter((i) => i.id === c.id))),
    [query, slashItems],
  );
  const paletteOpen = !disabled && query !== null && matches.length > 0 && dismissedFor !== text;
  const activeIndex = Math.min(slashIndex, Math.max(matches.length - 1, 0));
  const activeItem: SlashItem | undefined = matches[activeIndex];

  async function runSlash(item: SlashItem) {
    setText("");
    setDismissedFor(null);
    setSlashIndex(0);
    if (item.unavailable) {
      setNotice({ kind: "info", text: `/${item.name}: ${item.unavailable}` });
      return;
    }
    setNotice(null);
    switch (item.id) {
      case "compact":
        await compact();
        break;
      case "model":
        onOpenModelPicker?.();
        break;
      case "stop":
        onStop();
        break;
      case "new":
        onStart();
        break;
      case "handoff":
        if (onHandoff) onHandoff();
        else
          setNotice({
            kind: "info",
            text: "Handoff needs the ASIF surface transfer, which is not available yet.",
          });
        break;
    }
  }

  async function compact() {
    if (!onCompact || readOnly || compacting) return;
    setNotice(null);
    await onCompact();
    setNotice({ kind: "ok", text: "Session compacted." });
  }

  async function submit() {
    if (disabled || sending || submitting) return;
    // A typed command never travels as a chat message, even with the palette closed.
    const exact = exactSlashCommand(text);
    if (exact) {
      const item = slashItems.find((i) => i.id === exact.id);
      if (item) await runSlash(item);
      return;
    }
    if (streaming) return;
    const trimmed = text.trim();
    if (!trimmed) return;
    setText("");
    const sentAttachments = attachments.map(({ filename, mime, url }) => ({
      filename,
      mime,
      url,
    }));
    setAttachments([]);
    setAttachError(null);
    const pending = onSend(trimmed, {
      variant: activeVariant,
      ...(sentAttachments.length > 0 ? { attachments: sentAttachments } : {}),
    });
    if (pending) {
      setSubmitting(true);
      try {
        await pending;
      } finally {
        setSubmitting(false);
      }
    }
  }

  function onKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (paletteOpen) {
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        const step = event.key === "ArrowDown" ? 1 : -1;
        setSlashIndex((activeIndex + step + matches.length) % matches.length);
        return;
      }
      if (event.key === "Escape") {
        event.preventDefault();
        setDismissedFor(text);
        return;
      }
      if (event.key === "Tab" && !event.shiftKey) {
        event.preventDefault();
        if (activeItem) setText(`/${activeItem.name}`);
        return;
      }
      if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
        event.preventDefault();
        if (activeItem) void runSlash(activeItem);
        return;
      }
    }
    if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      void submit();
    }
  }

  const busy = sending || submitting;
  const canSend = !disabled && !streaming && !busy && text.trim() !== "";
  // One seat holds the harness, model and reasoning rows. Without models to pick from it
  // still renders (read-only model row) so the harness stays reachable and the layout is stable.
  const showSeat = Boolean(harness) || !modelMissing;
  const connect = session === "setup" && onConnectServer !== undefined && showConnectServer;

  return (
    <div className="nx-composer-shell">
      {paletteOpen ? (
        <div className="nx-slash" data-testid="slash-palette">
          <ul id={listId} role="listbox" aria-label="Commands" className="nx-slash__list">
            {matches.map((item, index) => (
              <li
                key={item.id}
                id={`${listId}-${item.id}`}
                role="option"
                aria-selected={index === activeIndex}
                aria-disabled={item.unavailable ? true : undefined}
                data-testid={`slash-option-${item.id}`}
                className={`nx-slash__item${index === activeIndex ? " is-active" : ""}${
                  item.unavailable ? " is-disabled" : ""
                }`}
                onMouseEnter={() => setSlashIndex(index)}
                // mousedown would blur the field; keep focus there.
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => void runSlash(item)}
              >
                <span className="nx-slash__name">/{item.name}</span>
                <span className="nx-slash__desc">{item.unavailable ?? item.description}</span>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {compacting || compactError || notice ? (
        <div
          className={`nx-slash-notice nx-slash-notice--${compacting ? "busy" : compactError ? "error" : notice?.kind}`}
          role={compactError || notice?.kind === "error" ? "alert" : "status"}
          data-testid="slash-notice"
        >
          {compacting
            ? "Compacting…"
            : compactError
              ? `Compact failed: ${compactError.message || "unknown error"}`
              : notice?.text}
        </div>
      ) : null}
      <form
        className={`nx-composer${disabled ? " nx-composer--disabled" : ""}${
          dragging ? " nx-composer--drag" : ""
        }`}
        aria-busy={sending}
        data-testid="composer-form"
        onDragOver={(event) => {
          if (disabled) return;
          event.preventDefault();
        }}
        onDrop={onDrop}
        onSubmit={(event) => {
          event.preventDefault();
          void submit();
        }}
      >
      {dragging ? (
        <div className="nx-dropzone" data-testid="composer-dropzone" aria-hidden="true">
          <span className="nx-dropzone__icon">⇪</span>
          <span className="nx-dropzone__title">Drop to attach</span>
          <span className="nx-dropzone__hint">Images and files, up to {MAX_ATTACHMENTS}</span>
        </div>
      ) : null}
      {attachments.length > 0 ? (
        <ul className="nx-attachments" aria-label="Attachments" data-testid="composer-attachments">
          {attachments.map((item) => {
            const image = item.mime.startsWith("image/");
            return (
              <li
                key={item.key}
                className={`nx-attachment${image ? " nx-attachment--image" : " nx-attachment--file"}`}
                data-testid={image ? "attachment-image" : "attachment-file"}
              >
                {image ? (
                  <img className="nx-attachment__thumb" src={item.url} alt="" />
                ) : (
                  <span className="nx-attachment__icon" aria-hidden="true">
                    ▤
                  </span>
                )}
                <span className="nx-attachment__meta">
                  <span className="nx-attachment__name" title={item.filename}>
                    {item.filename}
                  </span>
                  <span className="nx-attachment__size" data-testid="attachment-size">
                    {formatFileSize(item.size)}
                  </span>
                </span>
                <button
                  type="button"
                  className="nx-attachment__remove"
                  aria-label={`Remove ${item.filename}`}
                  onClick={() =>
                    setAttachments((current) => current.filter((entry) => entry.key !== item.key))
                  }
                >
                  ×
                </button>
              </li>
            );
          })}
        </ul>
      ) : null}
      {attachError ? (
        <p className="nx-attachments__error" role="alert" data-testid="composer-attach-error">
          {attachError}
        </p>
      ) : null}
      <label htmlFor={id} className="nx-sr">
        Message
      </label>
      <textarea
        ref={textarea}
        id={id}
        rows={1}
        value={text}
        placeholder={placeholder}
        disabled={disabled}
        onChange={(event) => {
          setText(event.target.value);
          setSlashIndex(0);
          setNotice(null);
        }}
        aria-controls={paletteOpen ? listId : undefined}
        aria-activedescendant={paletteOpen && activeItem ? `${listId}-${activeItem.id}` : undefined}
        onFocus={() => {
          restoreFocus.current = true;
        }}
        onBlur={(event) => {
          // The browser blurs the field as it becomes disabled; remember the
          // intent so it can be focused again when the turn finishes. A real
          // focus move while enabled clears it.
          if (!event.currentTarget.disabled) restoreFocus.current = false;
        }}
        onKeyDown={onKeyDown}
        onPaste={onPaste}
      />
      <div className="nx-composer__controls">
        <div className="nx-composer__left">
          <input
            ref={fileInput}
            type="file"
            multiple
            hidden
            accept={ACCEPT}
            data-testid="composer-file-input"
            aria-label="Attach files"
            tabIndex={-1}
            onChange={(event) => {
              const files = Array.from(event.target.files ?? []);
              event.target.value = "";
              void addFiles(files);
            }}
          />
          <button
            type="button"
            className="nx-composer__attach"
            data-testid="composer-attach"
            aria-label="Attach images or files"
            title="Attach images or files"
            disabled={disabled}
            onClick={() => fileInput.current?.click()}
          >
            <span aria-hidden="true">+</span>
          </button>
          {modelMissing ? (
            <button
              type="button"
              className="nx-composer__setup"
              data-testid="composer-setup-model"
              onClick={onOpenEngineSettings}
              disabled={!onOpenEngineSettings}
            >
              Set up a model
            </button>
          ) : null}
          {connect ? (
            <button
              type="button"
              className="nx-composer__connect"
              data-testid="composer-connect-server"
              onClick={onConnectServer}
            >
              <span aria-hidden="true">＋</span>
              Connect server
            </button>
          ) : null}
          {stopped ? (
            <button type="button" className="nx-composer__start" onClick={onStart}>
              Start
            </button>
          ) : null}
        </div>
        <div className="nx-composer__right">
          {showSeat ? (
            <ModelSeat
              model={model}
              models={models}
              noModelLabel={noModelLabel}
              variants={modelVariants}
              variant={activeVariant}
              onSelectVariant={(value) =>
                model && setVariantByModel((current) => ({ ...current, [model.id]: value }))
              }
              harness={harness}
              disabled={disabled && !allowModelSwitch}
              openRequest={openModelPickerRequest}
              onSelect={onSelectModel}
              onConnectProvider={() => setProviderSettingsOpen(true)}
              onManageModels={() => setProviderSettingsOpen(true)}
            />
          ) : null}
          {streaming ? (
            <button
              type="button"
              className="nx-send nx-send--stop"
              aria-label="Stop"
              onClick={() => {
                stopRequested.current = true;
                onStop();
              }}
            >
              <span className="nx-send__stop" aria-hidden="true" />
            </button>
          ) : (
            <button
              type="submit"
              className="nx-send"
              aria-label="Send"
              disabled={!canSend}
            >
              {busy ? (
                <span className="nx-send__spinner" aria-hidden="true" />
              ) : (
                <svg
                  width="16"
                  height="16"
                  viewBox="0 0 16 16"
                  aria-hidden="true"
                  focusable="false"
                >
                  <path
                    d="M8 13V3M4 7l4-4 4 4"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.8"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  />
                </svg>
              )}
            </button>
          )}
        </div>
        </div>
      </form>
      <ComposerDock
        usage={usage}
        surface={surfaceOf(session)}
        model={model?.label ?? null}
        effort={modelVariants.length > 0 ? activeVariant : null}
        workspace={workspace ?? null}
        onCompact={onCompact ? () => void compact() : undefined}
        compacting={compacting}
        readOnly={readOnly}
        headroom={headroomStatus ? headroom : null}
      />
      {providerSettingsOpen ? (
        <Modal
          open
          title="Engine & Models"
          onClose={() => setProviderSettingsOpen(false)}
        >
          <SettingsPage />
        </Modal>
      ) : null}
    </div>
  );
}

type SeatView = "root" | "model" | "reasoning" | "harness";

/** Search appears once the catalog is above four entries (DeepSeek `ModelSelect`). */
const SEARCH_THRESHOLD = 4;

function harnessLabel(id: string): string {
  return id === "opencode" ? "OpenCode" : id;
}

interface HarnessSeat {
  id: string;
  options: string[];
  onSelect?: (id: string) => void;
  lockedReason?: string | null;
}

/**
 * The composer's single model seat: a closed `Model  Effort ⌄` trigger that opens a compact
 * popover of stacked `label … value ›` rows (Harness, Model, Reasoning). Model, Reasoning and
 * Harness open nested lists inside the same popover. Mirrors the DeepSeek harness
 * `ModelSelect` look; the catalog grouping follows OpenCode.
 */
function ModelSeat({
  model,
  models,
  noModelLabel,
  variants = [],
  variant = null,
  onSelectVariant,
  harness,
  disabled,
  openRequest = 0,
  onSelect,
  onConnectProvider,
  onManageModels,
}: {
  model: ChatModelView | null;
  models: ChatModelView[] | undefined;
  noModelLabel?: string;
  variants?: string[];
  variant?: string | null;
  onSelectVariant?: (variant: string) => void;
  harness?: HarnessSeat;
  disabled: boolean;
  openRequest?: number;
  onSelect?: (modelId: string) => void;
  onConnectProvider?: () => void;
  onManageModels?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [view, setView] = useState<SeatView>("root");
  const [query, setQuery] = useState("");
  const [active, setActive] = useState<string | null>(null);
  const [maxHeight, setMaxHeight] = useState<number | null>(null);
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const search = useRef<HTMLInputElement>(null);

  const catalog = models ?? [];
  // A locked composer (no live turn to switch) keeps the seat open for the Harness row,
  // which sets the default for new chats; model and reasoning are inert meanwhile.
  const canPickModel =
    !disabled && models !== undefined && models.length > 0 && onSelect !== undefined;
  const showSearch = catalog.length > SEARCH_THRESHOLD;
  const harnessLocked = Boolean(harness?.lockedReason) || !harness?.onSelect;
  const harnessIds = harness ? [...new Set([harness.id, ...harness.options])] : [];

  function openSeat(next: SeatView = "root") {
    setQuery("");
    setActive(null);
    setView(next);
    setOpen(true);
  }

  function close(refocus: boolean) {
    setOpen(false);
    if (refocus) trigger.current?.focus();
  }

  useEffect(() => {
    if (openRequest <= 0) return;
    // A recovery notice asks for the picker after its click handler; defer one tick so
    // the popover can measure the trigger before it opens.
    const timer = setTimeout(() => openSeat(canPickModel ? "model" : "root"), 0);
    return () => clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [openRequest]);

  // Cap the popover to the room between the trigger and the page header so the
  // sticky search field never slides under the server banner; only the list scrolls.
  useLayoutEffect(() => {
    if (!open) return;
    const measure = () => {
      const top = trigger.current?.getBoundingClientRect().top;
      if (top === undefined) return;
      let inset = 0;
      const clip = trigger.current?.closest(".nx-chat");
      if (clip) inset = clip.getBoundingClientRect().top;
      for (const head of document.querySelectorAll(".nx-chat-head")) {
        inset = Math.max(inset, head.getBoundingClientRect().bottom);
      }
      setMaxHeight(Math.max(140, Math.floor(top - inset - 6 - 8)));
    };
    measure();
    window.addEventListener("resize", measure);
    return () => window.removeEventListener("resize", measure);
  }, [open]);

  // Move focus into the active view: the search field, else the first navigable control.
  useEffect(() => {
    if (!open) return;
    if (view === "model") {
      (showSearch ? search.current : panel.current?.querySelector<HTMLElement>("[data-list]"))?.focus();
      return;
    }
    const target =
      panel.current?.querySelector<HTMLElement>("[data-nav][data-selected='true']") ??
      panel.current?.querySelector<HTMLElement>("[data-nav]");
    target?.focus();
  }, [open, view, showSearch]);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: PointerEvent) => {
      if (!root.current?.contains(event.target as Node)) setOpen(false);
    };
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") close(true);
    };
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const groups = useMemo(
    () => (open && view === "model" ? groupChatModels(filterChatModels(catalog, query)) : []),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [open, view, models, query],
  );
  const visible = useMemo(() => groups.flatMap((group) => group.models), [groups]);
  const highlighted =
    visible.find((candidate) => candidate.id === active)?.id ??
    visible.find((candidate) => candidate.id === model?.id && query.trim() === "")?.id ??
    visible[0]?.id ??
    null;
  const optionId = (modelId: string) => `${id}-opt-${modelId}`;

  useEffect(() => {
    if (!open || view !== "model" || !highlighted) return;
    document.getElementById(`${id}-opt-${highlighted}`)?.scrollIntoView?.({ block: "nearest" });
  }, [open, view, highlighted, id]);

  function choose(modelId: string) {
    close(true);
    onSelect?.(modelId);
  }

  function onPanelKeyDown(event: KeyboardEvent<HTMLElement>) {
    const vertical = event.key === "ArrowDown" || event.key === "ArrowUp";
    if (view === "model") {
      const onList = event.target === search.current || event.target === event.currentTarget.querySelector("[data-list]");
      if (!onList) {
        if (vertical) moveFocus(event);
        return;
      }
      if (vertical) {
        event.preventDefault();
        if (visible.length === 0) return;
        const index = visible.findIndex((candidate) => candidate.id === highlighted);
        const step = event.key === "ArrowDown" ? 1 : -1;
        setActive(visible[(index + step + visible.length) % visible.length]!.id);
      } else if (event.key === "Enter") {
        event.preventDefault();
        if (highlighted) choose(highlighted);
      }
      return;
    }
    if (vertical) moveFocus(event);
  }

  function moveFocus(event: KeyboardEvent<HTMLElement>) {
    const items = Array.from(panel.current?.querySelectorAll<HTMLElement>("[data-nav]") ?? []);
    if (items.length === 0) return;
    event.preventDefault();
    const index = items.indexOf(document.activeElement as HTMLElement);
    const step = event.key === "ArrowDown" ? 1 : -1;
    items[(index + step + items.length) % items.length]!.focus();
  }

  const modelLabel = model
    ? model.label
    : (noModelLabel ??
      (models === undefined ? "Orchestrator default" : models.length === 0 ? "No model" : "Choose a model"));
  const modelValue = model ? modelDisplayLabel(model) : modelLabel;
  const effortLabel = variant ? capitalize(variant) : null;
  const seatText = effortLabel ? `${modelLabel} ${effortLabel}` : modelLabel;
  const trimmed = query.trim();
  const title =
    view === "model" ? "Model" : view === "reasoning" ? "Reasoning" : view === "harness" ? "Harness" : null;

  return (
    <div className="ui-menu-root nx-model-picker" ref={root}>
      <Seat
        ref={trigger}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        aria-label={`Model: ${seatText}`}
        data-testid="composer-model"
        title={seatText}
        onClick={() => (open ? close(false) : openSeat("root"))}
        label={effortLabel ? `${modelLabel} ` : modelLabel}
        value={
          effortLabel ? <span data-testid="composer-model-effort">{effortLabel}</span> : undefined
        }
      />
      {open ? (
        <div
          id={id}
          ref={panel}
          className={`ui-menu nx-model-menu${view === "root" ? " nx-model-menu--root" : ""}`}
          data-placement="above"
          data-align="end"
          role="dialog"
          aria-label={view === "model" ? "Choose a model" : "Model settings"}
          data-testid="model-picker-popover"
          data-view={view}
          style={maxHeight === null ? undefined : { maxHeight }}
          onKeyDown={onPanelKeyDown}
        >
          {view === "root" ? (
            <div className="nx-model-menu__root" role="menu" aria-label="Model settings">
              {harness ? (
                <MenuItem
                  data-nav
                  data-testid="composer-row-harness"
                  aria-label={`Harness: ${harnessLabel(harness.id)}`}
                  value={harnessLabel(harness.id)}
                  chevron
                  keepOpen
                  disabled={harnessLocked}
                  onSelect={() => setView("harness")}
                >
                  Harness
                </MenuItem>
              ) : null}
              {harness?.lockedReason ? (
                <p className="nx-model-menu__reason" data-testid="composer-harness-reason">
                  {harness.lockedReason}
                </p>
              ) : null}
              <MenuItem
                data-nav
                data-testid="composer-row-model"
                aria-label={`Model: ${modelValue}`}
                value={modelValue}
                chevron
                keepOpen
                disabled={!canPickModel}
                onSelect={() => setView("model")}
              >
                Model
              </MenuItem>
              {variants.length > 0 ? (
                <MenuItem
                  data-nav
                  data-testid="composer-row-reasoning"
                  aria-label={`Reasoning: ${variant ? capitalize(variant) : "Default"}`}
                  value={variant ? capitalize(variant) : "Default"}
                  chevron
                  keepOpen
                  disabled={disabled}
                  onSelect={() => setView("reasoning")}
                >
                  Reasoning
                </MenuItem>
              ) : null}
            </div>
          ) : (
            <button
              type="button"
              className="nx-model-menu__back"
              data-nav
              data-testid="composer-seat-back"
              aria-label={`Back from ${title}`}
              onClick={() => setView("root")}
            >
              <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true" focusable="false">
                <path d="M6 2L3 5l3 3" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" />
              </svg>
              {title}
            </button>
          )}
          {view === "harness" ? (
            <div className="nx-model-menu__effort" role="group" aria-label="Harness">
              {harnessIds.map((hid) => (
                <MenuItem
                  key={hid}
                  data-nav
                  selected={hid === harness?.id}
                  aria-current={hid === harness?.id ? "true" : undefined}
                  data-testid={`harness-${hid}`}
                  onSelect={() => {
                    close(true);
                    if (hid !== harness?.id) harness?.onSelect?.(hid);
                  }}
                >
                  {harnessLabel(hid)}
                </MenuItem>
              ))}
            </div>
          ) : null}
          {view === "reasoning" ? (
            <div
              className="nx-model-menu__effort"
              role="group"
              aria-label="Reasoning effort"
              data-testid="reasoning-effort"
            >
              {variants.map((name) => (
                <MenuItem
                  key={name}
                  data-nav
                  selected={variant === name}
                  aria-current={variant === name ? "true" : undefined}
                  data-testid={`reasoning-${name}`}
                  onSelect={() => {
                    onSelectVariant?.(name);
                    close(true);
                  }}
                >
                  {capitalize(name)}
                </MenuItem>
              ))}
            </div>
          ) : null}
          {view === "model" ? (
            <>
              {showSearch ? (
                <div className="nx-model-menu__search">
                  <input
                    ref={search}
                    type="search"
                    aria-controls={visible.length > 0 ? `${id}-list` : undefined}
                    aria-activedescendant={highlighted ? optionId(highlighted) : undefined}
                    aria-autocomplete="list"
                    aria-label="Search models"
                    placeholder="Search models…"
                    autoComplete="off"
                    spellCheck={false}
                    data-testid="composer-model-search"
                    value={query}
                    onChange={(event) => {
                      setQuery(event.target.value);
                      setActive(null);
                    }}
                  />
                </div>
              ) : null}
              <ScrollRegion
                className="nx-model-menu__scroll"
                role="region"
                aria-label="Models"
                focusable={showSearch}
                data-testid="model-picker-scroll"
              >
                {visible.length === 0 ? (
                  <p className="nx-model-menu__empty" role="status">
                    {`No models match “${trimmed}”.`}
                  </p>
                ) : (
                  <div
                    id={`${id}-list`}
                    role="listbox"
                    aria-label="Model list"
                    className="nx-model-menu__list"
                    data-list
                    tabIndex={showSearch ? -1 : 0}
                    aria-activedescendant={!showSearch && highlighted ? optionId(highlighted) : undefined}
                  >
                    {groups.map((group) => (
                      <MenuGroup key={group.id} label={group.title}>
                        {group.models.map((candidate) => {
                          const selected = candidate.id === model?.id;
                          const sub = modelSubId(candidate);
                          return (
                            <div
                              key={candidate.id}
                              id={optionId(candidate.id)}
                              role="option"
                              aria-selected={selected}
                              className={`nx-model-menu__item${
                                candidate.id === highlighted ? " is-active" : ""
                              }${selected ? " is-selected" : ""}`}
                              onPointerMove={() => {
                                if (candidate.id !== highlighted) setActive(candidate.id);
                              }}
                              onClick={() => choose(candidate.id)}
                            >
                              <span className="nx-menu__icon" aria-hidden="true">
                                {selected ? "✓" : ""}
                              </span>
                              <span className="nx-model-menu__name">
                                <span className="nx-model-menu__label">{candidate.label}</span>
                                {sub ? <span className="nx-model-menu__sub">{sub}</span> : null}
                              </span>
                              <span className="nx-model-menu__badge">
                                {tierBadge(candidate.tier ?? "byok")}
                              </span>
                            </div>
                          );
                        })}
                      </MenuGroup>
                    ))}
                  </div>
                )}
              </ScrollRegion>
              <div className="nx-model-menu__footer">
                <button
                  type="button"
                  className="nx-menu__item nx-model-menu__action"
                  data-nav
                  data-testid="composer-manage-models"
                  disabled={!onManageModels}
                  onClick={() => {
                    close(false);
                    onManageModels?.();
                  }}
                >
                  <span className="nx-menu__text">Manage models</span>
                </button>
                <button
                  type="button"
                  className="nx-menu__item nx-model-menu__action"
                  data-nav
                  data-testid="composer-connect-provider"
                  disabled={!onConnectProvider}
                  onClick={() => {
                    close(false);
                    onConnectProvider?.();
                  }}
                >
                  <span className="nx-menu__icon" aria-hidden="true">
                    ＋
                  </span>
                  <span className="nx-menu__text">Connect another provider…</span>
                </button>
              </div>
            </>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
