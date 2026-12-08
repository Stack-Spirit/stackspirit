import { describe, expect, it } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";

const bridge = () => new MockBridge("fresh");

describe("MockBridge settings persistence", () => {
  it("seeds a cached CLI report with local and remote sides", async () => {
    const report = await bridge().loadCachedClis!();
    expect(report).not.toBeNull();
    const ids = report!.clis.map((c) => c.id);
    expect(ids).toEqual(expect.arrayContaining(["opencode", "claude-code", "gh", "docker", "supabase"]));
    for (const c of report!.clis) {
      expect(c.local?.id).toBe(c.id);
      expect(c.remote?.id).toBe(c.id);
    }
    const supabase = report!.clis.find((c) => c.id === "supabase")!;
    expect(supabase.remote?.auth).toBe("not_installed");
    expect(JSON.stringify(report)).not.toMatch(/token|secret|\/home\//i);
  });

  it("rescan refreshes and persists for later cached loads", async () => {
    const b = bridge();
    const fresh = await b.rescanClis!();
    expect(fresh.clis.find((c) => c.id === "supabase")?.remote?.auth).toBe("signed_in");
    const cached = await b.loadCachedClis!();
    expect(cached).toEqual(fresh);
    expect(await bridge().loadCachedClis!()).not.toEqual(fresh);
  });

  it("lists a clear harness spread and probe matches it", async () => {
    const b = bridge();
    const entries = await b.loadCachedHarnesses!();
    const by = Object.fromEntries(entries.map((e) => [e.id, e]));
    expect(by.opencode).toMatchObject({ connection: "both", pinned: true });
    expect(by["claude-code"]?.connection).toBe("both");
    expect(by.codex?.connection).toBe("local");
    expect(by.cursor?.connection).toBe("disconnected");
    expect(await b.probeHarnesses!()).toEqual(entries);
  });

  it("refuses to disconnect OpenCode", async () => {
    const b = bridge();
    await expect(b.disconnectHarness!({ id: "opencode", target: "both" })).rejects.toMatchObject({
      code: "invalid_input",
    });
    const oc = (await b.loadCachedHarnesses!()).find((e) => e.id === "opencode");
    expect(oc?.connection).toBe("both");
  });

  it("disconnects by scope and is idempotent", async () => {
    const b = bridge();
    const find = (es: Awaited<ReturnType<NonNullable<typeof b.loadCachedHarnesses>>>, id: string) =>
      es.find((e) => e.id === id)!.connection;
    expect(find(await b.disconnectHarness!({ id: "claude-code", target: "remote" }), "claude-code")).toBe("local");
    expect(find(await b.disconnectHarness!({ id: "claude-code", target: "remote" }), "claude-code")).toBe("local");
    expect(find(await b.disconnectHarness!({ id: "claude-code", target: "local" }), "claude-code")).toBe("disconnected");
    expect(find(await b.disconnectHarness!({ id: "codex", target: "remote" }), "codex")).toBe("local");
    expect(find(await b.disconnectHarness!({ id: "cursor", target: "both" }), "cursor")).toBe("disconnected");
    expect(find(await b.loadCachedHarnesses!(), "claude-code")).toBe("disconnected");
  });
});
