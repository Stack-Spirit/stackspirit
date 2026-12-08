import { describe, expect, it } from "vitest";

import { isRetiredChild } from "../../next/summary";
import type { FleetView, JobCardView } from "../../bridge/wire";

function card(job_id: string, state: string): JobCardView {
  return { job_id, title: job_id, project: "p", kind: "build", role: "worker", age_secs: 1, state } as unknown as JobCardView;
}

function fleet(lanes: Partial<Record<"running" | "ready" | "review_fix" | "parked_blocked" | "done" | "history", JobCardView[]>>) {
  return {
    lanes: { running: [], ready: [], review_fix: [], parked_blocked: [], done: [], history: [], ...lanes },
  } as unknown as FleetView;
}

describe("isRetiredChild", () => {
  it("hides a failed child whose parent is cancelled", () => {
    const child = card("ss-1-fix-1", "failed");
    expect(isRetiredChild(child, fleet({ done: [card("ss-1", "cancelled")], parked_blocked: [child] }))).toBe(true);
  });

  it("hides a failed child whose parent scrolled out of every lane", () => {
    const child = card("ss-1-verify-0", "failed");
    expect(isRetiredChild(child, fleet({ parked_blocked: [child] }))).toBe(true);
  });

  it("hides a failed child superseded by a newer sibling attempt", () => {
    const parent = card("ss-1", "running");
    const old = card("ss-1-verify-0", "failed");
    expect(isRetiredChild(old, fleet({ running: [parent], parked_blocked: [old, card("ss-1-verify-1", "failed")] }))).toBe(true);
    expect(isRetiredChild(old, fleet({ running: [parent], parked_blocked: [old, card("ss-1-verify-0-g1", "failed")] }))).toBe(true);
  });

  it("keeps the newest failed child when the parent is still active", () => {
    const child = card("ss-1-fix-1", "failed");
    for (const lanes of [
      { running: [card("ss-1", "running")] },
      { ready: [card("ss-1", "ready")] },
      { review_fix: [card("ss-1", "fixing")] },
      { parked_blocked: [card("ss-1", "parked")] },
    ]) {
      expect(isRetiredChild(child, fleet({ ...lanes }))).toBe(false);
    }
  });

  it("never hides a parked child", () => {
    const child = card("ss-1-fix-1", "parked");
    expect(isRetiredChild(child, fleet({ done: [card("ss-1", "done")] }))).toBe(false);
  });

  it("never hides a non-child failed job", () => {
    expect(isRetiredChild(card("ss-1", "failed"), fleet({}))).toBe(false);
    expect(isRetiredChild(card("ss-1-fixture", "failed"), fleet({}))).toBe(false);
  });
});
