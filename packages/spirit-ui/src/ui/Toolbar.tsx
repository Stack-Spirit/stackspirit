import type { KeyboardEvent, ReactNode } from "react";

/** Title left, actions right, one divider. Arrow keys / Home / End move between actions. */
export function Toolbar({ title, label, actions, className }: { title: ReactNode; label: string; actions?: ReactNode; className?: string }) {
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const items = [...event.currentTarget.querySelectorAll<HTMLElement>("button:not([disabled]), [href], input:not([disabled])")];
    if (items.length === 0) return;
    const index = items.indexOf(document.activeElement as HTMLElement);
    let next: number | null = null;
    if (event.key === "ArrowRight") next = (index + 1) % items.length;
    else if (event.key === "ArrowLeft") next = index <= 0 ? items.length - 1 : index - 1;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = items.length - 1;
    if (next !== null) {
      event.preventDefault();
      items[next]?.focus();
    }
  };
  return (
    <div role="toolbar" aria-label={label} className={`ui-toolbar${className ? ` ${className}` : ""}`} onKeyDown={onKeyDown}>
      <div className="ui-toolbar__title">{title}</div>
      {actions ? <div className="ui-toolbar__actions">{actions}</div> : null}
    </div>
  );
}
