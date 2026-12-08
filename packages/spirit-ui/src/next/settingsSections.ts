/**
 * The left navigation rail inside the Settings modal.
 *
 * The order is deliberate: everyday appearance first, then account and machines,
 * with harnesses, your CLIs, your MCPs, and the StackSpirit connection last. Keep labels short enough to fit the
 * fixed rail at the smallest desktop width.
 */
export const SETTINGS_SECTIONS = [
  {
    id: "general",
    label: "General",
    hint: "Theme, appearance and workspace defaults",
  },
  {
    id: "account",
    label: "Account",
    hint: "Sign in, synced Homes and managed plans",
  },
  {
    id: "server",
    label: "Server & Machines",
    hint: "Home server, relay, machines and backups",
  },
  {
    id: "harnesses",
    label: "Harnesses",
    hint: "OpenCode plus one-click external harnesses",
  },
  {
    id: "clis",
    label: "Your CLIs",
    hint: "Harness and developer CLIs on This Mac and your Server",
  },
  {
    id: "mcps",
    label: "Your MCPs",
    hint: "MCP servers and which harnesses have them attached",
  },
  {
    id: "connect",
    label: "Connect to StackSpirit",
    hint: "One StackSpirit MCP config for your other harnesses",
  },
] as const;

export type SettingsSectionId = (typeof SETTINGS_SECTIONS)[number]["id"];

export function isSettingsSection(value: string): value is SettingsSectionId {
  return SETTINGS_SECTIONS.some((section) => section.id === value);
}
