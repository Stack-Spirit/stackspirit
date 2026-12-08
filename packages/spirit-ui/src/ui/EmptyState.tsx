import type { ReactNode } from "react";

/** One empty-state pattern: a title, one sentence and at most one action. */
export function EmptyState({ title, description, action }: { title: string; description?: string; action?: ReactNode }) {
  return (
    <div className="ui-empty">
      <h3 className="ui-empty__title">{title}</h3>
      {description ? <p className="ui-empty__text">{description}</p> : null}
      {action}
    </div>
  );
}
