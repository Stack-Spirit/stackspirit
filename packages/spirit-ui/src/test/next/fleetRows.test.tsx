import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { JobRows, JOB_PAGE_SIZE } from "../../next/JobRows";
import type { ProjectJob } from "../../next/summary";

function makeJob(i: number): ProjectJob {
  return {
    lane: "ready",
    job: {
      job_id: `ss-${i}`,
      title: `Job ${i}`,
      project: "stackspirit",
      kind: "build",
      role: "worker",
      age_secs: 60,
      state: "queued",
    },
  } as unknown as ProjectJob;
}

describe("JobRows density", () => {
  it("renders an empty state with no jobs", () => {
    render(<JobRows jobs={[]} selectedId={null} onSelect={() => undefined} showProject={false} />);
    expect(screen.getByText("No active or queued jobs")).toBeInTheDocument();
  });

  it("renders bordered block rows with the filter bar and no second Jobs heading", () => {
    render(<JobRows jobs={[makeJob(1), makeJob(2)]} selectedId="ss-1" onSelect={() => undefined} showProject={false} />);
    const bar = screen.getByRole("toolbar", { name: "Job filters" });
    expect(bar).toHaveClass("nx-rows__bar");
    expect(bar.querySelector(".ui-toolbar__actions")).toContainElement(screen.getByRole("button", { name: /All/ }));
    expect(bar.querySelector(".ui-toolbar__title")?.textContent).not.toBe("Jobs");
    const rows = document.querySelectorAll(".nx-job-row");
    expect(rows).toHaveLength(2);
    expect(document.querySelectorAll('.nx-job-row [data-selected="true"], .nx-job-row[data-selected="true"]')).toHaveLength(1);
    expect(rows[0]?.querySelector(".nx-row__name")).not.toBeNull();
  });

  it("pages 150 rows and marks the selected row", async () => {
    const onSelect = vi.fn();
    const jobs = Array.from({ length: 150 }, (_, i) => makeJob(i));
    render(<JobRows jobs={jobs} selectedId="ss-3" onSelect={onSelect} showProject={false} />);
    expect(screen.getAllByTestId("job-wait-reason")).toHaveLength(JOB_PAGE_SIZE);
    expect(document.querySelector('[data-selected="true"]')).not.toBeNull();
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: /Show more/ }));
    expect(screen.getAllByTestId("job-wait-reason")).toHaveLength(150);
    await user.click(screen.getByText("Job 5"));
    expect(onSelect).toHaveBeenCalledTimes(1);
  });
});
