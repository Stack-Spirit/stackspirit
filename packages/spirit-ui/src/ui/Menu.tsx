import { createContext, useCallback, useContext, useEffect, useId, useRef, useState, type ButtonHTMLAttributes, type KeyboardEvent, type ReactNode } from "react";
import { Chevron } from "./Chevron";
import { ScrollRegion } from "./ScrollRegion";

const ITEM = '[role^="menuitem"]:not([aria-disabled="true"])';

interface MenuContextValue {
  close: (returnFocus?: boolean) => void;
}
const MenuContext = createContext<MenuContextValue>({ close: () => undefined });

export interface MenuTriggerProps {
  "aria-haspopup": "menu";
  "aria-expanded": boolean;
  "aria-controls": string;
  onClick: () => void;
  onKeyDown: (event: KeyboardEvent) => void;
}

export interface MenuProps {
  /** Renders the trigger; spread the props onto a button (a `Seat` works). */
  trigger: (props: MenuTriggerProps) => ReactNode;
  label: string;
  /** Default "above" matches the composer seat. */
  placement?: "above" | "below";
  align?: "start" | "end";
  onOpenChange?: (open: boolean) => void;
  children: ReactNode;
}

/**
 * Bounded popover menu. Arrow keys/Home/End move between items, a letter jumps to the next item
 * starting with it, Escape closes and returns focus to the trigger, Tab and outside clicks close.
 */
export function Menu({ trigger, label, placement = "below", align = "start", onOpenChange, children }: MenuProps) {
  const [open, setOpenState] = useState(false);
  const id = useId();
  const root = useRef<HTMLDivElement>(null);

  const setOpen = useCallback(
    (next: boolean) => {
      setOpenState(next);
      onOpenChange?.(next);
    },
    [onOpenChange],
  );

  const close = useCallback(
    (returnFocus = true) => {
      setOpen(false);
      if (returnFocus) root.current?.querySelector<HTMLElement>("[aria-haspopup]")?.focus();
    },
    [setOpen],
  );

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: PointerEvent) => {
      if (!root.current?.contains(event.target as Node)) setOpen(false);
    };
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        close();
      }
    };
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    const items = root.current?.querySelectorAll<HTMLElement>(ITEM);
    const start = root.current?.querySelector<HTMLElement>(`${ITEM}[data-selected="true"]`) ?? items?.[0];
    start?.focus();
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [open, close, setOpen]);

  const onMenuKey = (event: KeyboardEvent<HTMLDivElement>) => {
    const items = [...event.currentTarget.querySelectorAll<HTMLElement>(ITEM)];
    if (event.key === "Tab") {
      setOpen(false);
      return;
    }
    if (items.length === 0) return;
    const index = items.indexOf(document.activeElement as HTMLElement);
    let next: number | null = null;
    if (event.key === "ArrowDown") next = (index + 1) % items.length;
    else if (event.key === "ArrowUp") next = index <= 0 ? items.length - 1 : index - 1;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = items.length - 1;
    else if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey && event.key !== " ") {
      const letter = event.key.toLowerCase();
      for (let step = 1; step <= items.length; step += 1) {
        const candidate = (index + step) % items.length;
        if (items[candidate]?.textContent?.trim().toLowerCase().startsWith(letter)) {
          next = candidate;
          break;
        }
      }
    }
    if (next !== null) {
      event.preventDefault();
      items[next]?.focus();
    }
  };

  return (
    <MenuContext.Provider value={{ close }}>
      <div className="ui-menu-root" ref={root}>
        {trigger({
          "aria-haspopup": "menu",
          "aria-expanded": open,
          "aria-controls": id,
          onClick: () => setOpen(!open),
          onKeyDown: (event) => {
            if (event.key === "ArrowDown" && !open) {
              event.preventDefault();
              setOpen(true);
            }
          },
        })}
        {open ? (
          <ScrollRegion
            id={id}
            role="menu"
            aria-label={label}
            focusable={false}
            className="ui-menu"
            data-placement={placement}
            data-align={align}
            onKeyDown={onMenuKey}
          >
            {children}
          </ScrollRegion>
        ) : null}
      </div>
    </MenuContext.Provider>
  );
}

export interface MenuItemProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, "onSelect" | "value"> {
  icon?: ReactNode;
  /** Right-aligned value, forming a `label … value ›` row. */
  value?: ReactNode;
  /** Show the trailing › (the row opens something). */
  chevron?: boolean;
  selected?: boolean;
  disabled?: boolean;
  /** Keep the menu open after selecting. */
  keepOpen?: boolean;
  onSelect?: () => void;
}

export function MenuItem({ icon, children, value, chevron = false, selected = false, disabled = false, keepOpen = false, onSelect, ...rest }: MenuItemProps) {
  const { close } = useContext(MenuContext);
  return (
    <button
      type="button"
      {...rest}
      role="menuitem"
      tabIndex={-1}
      aria-disabled={disabled || undefined}
      data-selected={selected || undefined}
      className="ui-menu-item ui-focusable"
      onClick={(event) => {
        if (disabled) {
          event.preventDefault();
          return;
        }
        onSelect?.();
        if (!keepOpen) close();
      }}
    >
      {icon}
      <span className="ui-menu-item__label">{children}</span>
      {value !== undefined ? <span className="ui-menu-item__value">{value}</span> : null}
      {chevron ? <Chevron className="ui-menu-item__chevron" direction="right" /> : null}
    </button>
  );
}

/** A named section; its heading sticks to the top of the menu's scroll region. */
export function MenuGroup({ label, children }: { label: string; children?: ReactNode }) {
  const headingId = useId();
  return (
    <section role="group" aria-labelledby={headingId} className="ui-menu-group">
      <div id={headingId} className="ui-menu-group__heading">
        {label}
      </div>
      {children}
    </section>
  );
}
