import { ArrowDownLeft, ArrowUpRight } from "lucide-react";

/** A change as lime or coral with an arrow, never colour alone (DESIGN.md). */
export function Delta({ v, unit = "" }: { v: number; unit?: string }) {
  if (v === 0) return <span className="delta is-flat">±0{unit}</span>;
  const up = v > 0;
  return (
    <span className={`delta ${up ? "is-up" : "is-down"}`}>
      {up ? <ArrowUpRight size={13} strokeWidth={2.2} aria-hidden /> : <ArrowDownLeft size={13} strokeWidth={2.2} aria-hidden />}
      {up ? "+" : "−"}{Math.abs(v)}{unit}
    </span>
  );
}
