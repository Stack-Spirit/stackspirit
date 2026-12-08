/** Slash commands of the chat composer (`/compact`, `/model`, `/stop`, `/new`, `/handoff`). */

export type SlashCommandId = "compact" | "model" | "stop" | "new" | "handoff";

export interface SlashCommand {
  id: SlashCommandId;
  /** Typed name without the slash. */
  name: string;
  description: string;
}

export const SLASH_COMMANDS: readonly SlashCommand[] = [
  { id: "compact", name: "compact", description: "Summarize the conversation to free context" },
  { id: "model", name: "model", description: "Choose the model" },
  { id: "stop", name: "stop", description: "Stop the current turn" },
  { id: "new", name: "new", description: "Start a new Local chat conversation" },
  { id: "handoff", name: "handoff", description: "Transfer this session to another surface" },
];

/**
 * The palette query for the input: the text after a leading `/` while the first line is a
 * single word, else null (no palette). `"/co"` → `"co"`; `"hi /co"` and `"/compact now"` → null.
 */
export function slashQuery(text: string): string | null {
  const match = /^\/([a-z]*)$/i.exec(text);
  return match?.[1] !== undefined ? match[1].toLowerCase() : null;
}

/** Commands whose name starts with the query (prefix matches first, then substring). */
export function filterSlashCommands(
  query: string,
  commands: readonly SlashCommand[] = SLASH_COMMANDS,
): SlashCommand[] {
  const q = query.toLowerCase();
  const starts = commands.filter((c) => c.name.startsWith(q));
  const contains = commands.filter((c) => !c.name.startsWith(q) && c.name.includes(q));
  return [...starts, ...contains];
}

/** The command a fully typed input (`"/compact"`, surrounding space allowed) names exactly. */
export function exactSlashCommand(text: string): SlashCommand | null {
  const q = slashQuery(text.trim());
  if (q === null) return null;
  return SLASH_COMMANDS.find((c) => c.name === q) ?? null;
}
