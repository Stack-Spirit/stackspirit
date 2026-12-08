import { describe, expect, it } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import type { HarnessTarget } from "../../bridge/wire";

const TARGETS: HarnessTarget[] = ["local", "home_vps"];

describe("settings bridge contract (mock)", () => {
  it("scans a deterministic CLI list covering every auth state", async () => {
    const bridge = new MockBridge();
    for (const target of TARGETS) {
      const report = await bridge.scanClis!(target);
      expect(report.target).toBe(target);
      expect(report.timed_out).toBe(false);
      expect(report).toEqual(await bridge.scanClis!(target));
      const auths = new Set(report.clis.map((c) => c.auth));
      expect(auths).toContain("signed_in");
      expect(auths).toContain("unknown");
      expect(auths).toContain("not_installed");
      const missing = report.clis.find((c) => c.auth === "not_installed")!;
      expect(missing.installed).toBe(false);
    }
  });

  it("lists an MCP inventory per target", async () => {
    const bridge = new MockBridge();
    const local = await bridge.listHarnessMcps!("local");
    const home = await bridge.listHarnessMcps!("home_vps");
    expect(local.target).toBe("local");
    expect(local.servers.length).toBeGreaterThan(home.servers.length);
    expect(home.servers.length).toBeGreaterThan(0);
  });

  it("toggles enabled_harnesses idempotently", async () => {
    const bridge = new MockBridge();
    const input = {
      target: "local" as const,
      harness_id: "codex",
      server_name: "docs-search",
      enabled: true,
    };
    const find = (inv: Awaited<ReturnType<NonNullable<typeof bridge.listHarnessMcps>>>) =>
      inv.servers.find((s) => s.name === "docs-search")!.enabled_harnesses;
    const once = await bridge.toggleHarnessMcp!(input);
    const twice = await bridge.toggleHarnessMcp!(input);
    expect(find(once)).toContain("codex");
    expect(find(twice)).toEqual(find(once));
    const off = await bridge.toggleHarnessMcp!({ ...input, enabled: false });
    const offAgain = await bridge.toggleHarnessMcp!({ ...input, enabled: false });
    expect(find(off)).not.toContain("codex");
    expect(find(offAgain)).toEqual(find(off));
    // Targets are independent.
    const home = await bridge.listHarnessMcps!("home_vps");
    expect(home.servers.every((s) => !s.enabled_harnesses.includes("codex"))).toBe(true);
  });

  it("rejects an unknown server", async () => {
    const bridge = new MockBridge();
    await expect(
      bridge.toggleHarnessMcp!({
        target: "local",
        harness_id: "codex",
        server_name: "nope",
        enabled: true,
      }),
    ).rejects.toMatchObject({ code: "not_found" });
  });

  it("carries no secret, userinfo, query, path or raw output", async () => {
    const bridge = new MockBridge();
    for (const target of TARGETS) {
      const text = JSON.stringify([
        await bridge.scanClis!(target),
        await bridge.listHarnessMcps!(target),
      ]);
      expect(text).not.toMatch(/token|secret|password|sk-|Bearer/i);
      expect(text).not.toMatch(/\/home\/|\/Users\/|[A-Za-z]:\\/);
      const inv = await bridge.listHarnessMcps!(target);
      for (const s of inv.servers) {
        if (s.url) {
          const u = new URL(s.url);
          expect(u.username).toBe("");
          expect(u.password).toBe("");
          expect(u.search).toBe("");
          expect(u.hash).toBe("");
        }
        // Names only: no `KEY=value` shapes.
        for (const k of [...s.env_keys, ...s.header_keys]) expect(k).not.toMatch(/[=:]/);
      }
    }
  });
});
