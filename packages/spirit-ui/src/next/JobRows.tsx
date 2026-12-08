import { useId, useState } from "react";

import { EmptyState, Row, ScrollRegion, Toolbar } from "../ui";

import { formatAge } from "../domain/format";
import { UsageInline } from "./ContextPanel";
import { jobName, jobPhase, jobStateLabel, jobTone, LANE_INFO, readyOrQueued, providerModel, type JobWithWait, type LaneKey, type ProjectJob, waitReason } from "./summary";

export interface JobRowsProps {
  jobs: ProjectJob[];
  selectedId: string | null;
  onSelect: (item: ProjectJob) => void;
  showProject: boolean;
}

type Filter = "all" | LaneKey | "queued";

/** Rows are fixed height, so a page of this many stays cheap; the rest sits behind "Show more". */
export const JOB_PAGE_SIZE = 100;

/**
 * Jobs as rows, like DeepSeek Harness's Automation page: search, a status filter,
 * and one summary line per row. Selecting a row opens it in the details panel.
 */
/** Filter keys: the ready lane splits into Ready and Queued so the filter matches each row's badge. */
const FILTER_INFO: ReadonlyArray<{ key: Filter; label: string }> = LANE_INFO.flatMap((lane): Array<{ key: Filter; label: string }> =>
  lane.key === "ready"
    ? [
        { key: "ready", label: "Ready" },
        { key: "queued", label: "Queued" },
      ]
    : [{ key: lane.key, label: lane.label }],
);

function filterKey(item: ProjectJob): string {
  return item.lane === "ready" ? readyOrQueued(item.job).toLowerCase() : item.lane;
}

export function JobRows({ jobs, selectedId, onSelect, showProject }: JobRowsProps) {
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<Filter>("all");
  const [limit, setLimit] = useState(JOB_PAGE_SIZE);
  const searchId = useId();
  const needle = query.trim().toLowerCase();

  const visible = jobs.filter((item) => {
    if (filter !== "all" && filterKey(item) !== filter) return false;
    if (!needle) return true;
    const { job } = item;
    return [job.job_id, job.title ?? "", job.project, job.kind, job.role, job.reason ?? ""]
      .join(" ")
      .toLowerCase()
      .includes(needle);
  });

  // Only lanes that have jobs get a filter, so an empty "Needs attention" never shows.
  const filterKeys = FILTER_INFO.map((entry) => entry.key).filter((key) => jobs.some((item) => filterKey(item) === key));
  const count = (key: Filter) => (key === "all" ? jobs.length : jobs.filter((item) => filterKey(item) === key).length);

  return (
    <section className="nx-rows" aria-label="Jobs">
      <Toolbar
        label="Job filters"
        className="nx-rows__bar"
        title={
          <>
            <label htmlFor={searchId} className="nx-sr">
              Search jobs
            </label>
            <input
              id={searchId}
              className="nx-search"
              type="search"
              placeholder="Search jobs"
              value={query}
              onChange={(event) => {
                setQuery(event.target.value);
                setLimit(JOB_PAGE_SIZE);
              }}
            />
          </>
        }
        actions={(["all", ...filterKeys] as Filter[]).map((key) => (
          <button
            key={key}
            type="button"
            className="nx-btn nx-btn--quiet nx-btn--sm"
            aria-pressed={filter === key}
            onClick={() => {
              setFilter(key);
              setLimit(JOB_PAGE_SIZE);
            }}
          >
            {key === "all" ? "All" : FILTER_INFO.find((entry) => entry.key === key)?.label}
            <span className="nx-segment__count">{count(key)}</span>
          </button>
        ))}
      />

      {visible.length === 0 ? (
        <EmptyState
          title={jobs.length === 0 ? "No active or queued jobs" : "No jobs match"}
          description={jobs.length === 0 ? "Jobs appear here as soon as the orchestrator queues work." : "Try another search or status."}
          action={
            jobs.length > 0 ? (
              <button
                type="button"
                className="nx-btn nx-btn--quiet nx-btn--sm"
                onClick={() => {
                  setQuery("");
                  setFilter("all");
                }}
              >
                Clear filters
              </button>
            ) : undefined
          }
        />
      ) : (
        <ScrollRegion maxHeight="560px" aria-label="Job list" className="nx-rows__list">
          {visible.slice(0, limit).map((item) => {
            const { job } = item;
            const summary = [
              showProject ? job.project : null,
              job.kind === "unknown" && job.role === "unknown" ? null : `${job.kind} · ${job.role}`,
            ]
              .filter(Boolean)
              .join(" · ");
            const model = providerModel(job);
            const planned =
              item.lane === "ready" && !job.executor && job.planned_executor
                ? providerModel({ ...job, executor: job.planned_executor })
                : null;
            const phase = jobPhase(item);
            const detail =
              item.lane === "ready" ? (
                <span className="nx-row__reason" data-testid="job-wait-reason" title={(job as JobWithWait).wait_reason?.detail ?? undefined}>
                  {waitReason(job)}
                </span>
              ) : item.lane === "running" ? (
                <UsageInline job={job} />
              ) : (
                (job.reason ?? summary)
              );
            return (
              <Row
                className="nx-job-row"
                key={`${job.project}:${job.job_id}`}
                lines={2}
                selected={selectedId === job.job_id}
                onSelect={() => onSelect(item)}
                title={
                  <>
                    <span className="nx-row__head">
                    <span className={`nx-row__dot nx-tone--${jobTone(item)}`} aria-hidden="true" />
                    <span className="nx-row__name" title={jobName(job)}>{jobName(job)}</span>
                    {item.stageTrail ? (
                      <span
                        className="nx-chip nx-chip--muted nx-chip--stage"
                        data-testid="job-stage-trail"
                        title={item.promotedFrom ? `Replaces finished ${item.promotedFrom}` : undefined}
                      >
                        {item.stageTrail}
                      </span>
                    ) : null}
                    {phase ? (
                      <span className="nx-chip nx-chip--muted" data-testid="job-phase">
                        {phase}
                      </span>
                    ) : null}
                    {model ? (
                      <span className="nx-chip nx-chip--muted" data-testid="job-model">
                        {model}
                      </span>
                    ) : null}
                    {planned ? (
                      <span className="nx-chip nx-chip--muted" data-testid="job-planned">
                        Planned: {planned}
                      </span>
                    ) : null}
                    </span>
                  </>
                }
                detail={detail}
                meta={
                  <>
                    <div>{[jobStateLabel(item), `${formatAge(job.age_secs)} old`].filter(Boolean).join(" · ")}</div>
                    {jobName(job) !== job.job_id ? <div title={job.job_id}>{job.job_id}</div> : null}
                  </>
                }
              />
            );
          })}
          {visible.length > limit ? (
            <button type="button" className="nx-btn nx-btn--quiet nx-btn--sm" onClick={() => setLimit((n) => n + JOB_PAGE_SIZE)}>
              Show more ({visible.length - limit} left)
            </button>
          ) : null}
        </ScrollRegion>
      )}
    </section>
  );
}
