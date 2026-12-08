import { formatGiB } from "../domain/format";
import { useCapacity, useFleet } from "../state/fleetStore";
import { activeRunningWorkers, meterTone, usedRatio } from "./summary";

/** The server numbers the sidebar card, details panel and server page share. */
export interface ServerHealth {
  running: number;
  target: number | null;
  advised: number | null;
  slots: number;
  ramRatio: number | null;
  ramText: string;
  diskText: string;
  diskFloorText: string | null;
  /** CPU cores in use, e.g. "2.4 / 8 cores used". Informational only: no bar, no limit. */
  coresUsedText: string | null;
  /** RAM share used, the one number the sidebar card shows as "load". */
  load: { ratio: number; source: "RAM" } | null;
  /** Short disk number for compact places, e.g. "42 GiB free". */
  diskShort: string;
  brake: boolean;
  brakeReasons: string[];
  stale: boolean;
}

/** The slice of a host sample the cores line needs. */
export interface CpuSample {
  load1: number;
  cpu_count: number;
  cpu_quota_cores?: number | null;
}

/**
 * Cores in use as a quiet subline under RAM, e.g. `2.4 / 8 cores used`. The 1-minute load
 * average stands for cores busy; the total is the cgroup quota when set, else the core
 * count. No sample (or no core count) gives `null`, never a made-up `0 cores`.
 */
export function coresUsedDisplay(sample: CpuSample | null | undefined, runningCores?: number | null): string | null {
  if (!sample) return null;
  const total = sample.cpu_quota_cores && sample.cpu_quota_cores > 0 ? sample.cpu_quota_cores : sample.cpu_count;
  const used = runningCores != null && Number.isFinite(runningCores) ? runningCores : sample.load1;
  if (!(total > 0) || !Number.isFinite(used)) return null;
  const totalText = Number.isInteger(total) ? String(total) : total.toFixed(1);
  return `${Math.max(0, used).toFixed(1)} / ${totalText} cores used`;
}

export function useServerHealth(): ServerHealth {
  const fleet = useFleet();
  const capacity = useCapacity() ?? fleet?.capacity ?? null;
  const sample = capacity?.host ?? null;
  const running = activeRunningWorkers(fleet).length;
  const target = capacity?.target.target_workers ?? null;
  // `capacity.disk` is zero-filled when there is no host sample, so the sample is the
  // only honest source here; a missing sample gives "unknown", never "0 B free".
  const diskFree = sample?.disk_free_home_bytes ?? null;
  const ramRatio = usedRatio(sample?.mem_available_bytes, sample?.mem_total_bytes);
  const load = ramRatio == null ? null : { ratio: ramRatio, source: "RAM" as const };
  return {
    running,
    target,
    advised: capacity?.advised_workers ?? null,
    slots: Math.max(target ?? 0, running),
    load,
    diskShort: diskFree != null ? `${Math.round(diskFree / 1024 ** 3)} GiB free` : "disk unknown",
    ramRatio,
    ramText: sample
      ? `${formatGiB(sample.mem_total_bytes - sample.mem_available_bytes)} of ${formatGiB(sample.mem_total_bytes)}`
      : "—",
    diskText: diskFree != null ? `${formatGiB(diskFree)} free` : "unknown",
    diskFloorText: capacity ? `keeps ${formatGiB(capacity.disk.floor_bytes)} free` : null,
    coresUsedText: coresUsedDisplay(sample),
    brake: capacity?.brake.active ?? false,
    brakeReasons: capacity?.brake.reasons.map((reason) => reason.detail || reason.code) ?? [],
    stale: fleet?.stale ?? false,
  };
}

export function Meter({
  label,
  ratio,
  value,
  detail,
  compact = false,
}: {
  label: string;
  ratio: number | null;
  value: string;
  /** Quiet secondary line under the meter (no bar, no tone). */
  detail?: string | null;
  compact?: boolean;
}) {
  const tone = meterTone(ratio);
  return (
    <div className={`nx-meter${compact ? " nx-meter--compact" : ""}`}>
      <div className="nx-meter__label">
        <span>{label}</span>
        <span>{value}</span>
      </div>
      {ratio != null ? (
        <div
          className="nx-meter__track"
          role="meter"
          aria-label={label}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.round(ratio * 100)}
        >
          <div
            className={`nx-meter__fill${tone ? ` nx-meter__fill--${tone}` : ""}`}
            style={{ width: `${Math.round(ratio * 100)}%` }}
          />
        </div>
      ) : null}
      {detail ? <span className="nx-meter__detail">{detail}</span> : null}
    </div>
  );
}

export function Slots({ running, slots }: { running: number; slots: number }) {
  if (slots <= 0) return null;
  return (
    <div className="nx-slots" aria-hidden="true">
      {Array.from({ length: slots }, (_, index) => (
        <span key={index} className={`nx-slot${index < running ? " nx-slot--on" : ""}`} />
      ))}
    </div>
  );
}
