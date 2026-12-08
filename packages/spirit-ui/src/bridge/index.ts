/**
 * Shared bridge surface. Host-specific adapters (Tauri, HTTP/SSE) live outside this
 * package and implement `SpiritBridge`; nothing here may import a host runtime.
 */
export type {
  ChatBridgeSurface,
  SpiritBridge,
  TerminalBridge,
  TerminalInfoView,
  TerminalMode,
  TerminalHandoffView,
  TerminalOpenResult,
} from "./SpiritBridge";
export { decodeBase64, encodeBase64 } from "./base64";
export { MOCK_SCENARIOS, MockBridge, type MockScenario } from "./MockBridge";
export * from "./errors";
export * from "./wire";
