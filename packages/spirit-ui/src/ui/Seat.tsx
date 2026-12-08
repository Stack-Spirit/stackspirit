import type { ButtonHTMLAttributes, ReactNode, Ref } from "react";
import { Chevron } from "./Chevron";

export interface SeatProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, "value"> {
  label: ReactNode;
  /** Secondary value (for example the effort); it shrinks first. */
  value?: ReactNode;
  ref?: Ref<HTMLButtonElement>;
}

/** Closed state of a picker: one 28px row `label value ⌄`. Spread Menu trigger props onto it. */
export function Seat({ label, value, className, ref, ...rest }: SeatProps) {
  return (
    <button type="button" {...rest} ref={ref} className={className ? `ui-seat ui-focusable ${className}` : "ui-seat ui-focusable"}>
      <span className="ui-seat__label">{label}</span>
      {value !== undefined ? <span className="ui-seat__value">{value}</span> : null}
      <Chevron className="ui-seat__chevron" />
    </button>
  );
}
