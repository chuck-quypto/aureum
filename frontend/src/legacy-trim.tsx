import type { LegacyTrimCutoff, LegacyTrimOpening } from "./api";
import { Field, input } from "./ui";

export function isLegacyTrimOpening(error: unknown): error is LegacyTrimOpening {
  return typeof error === "object" && error !== null
    && "account_id" in error && typeof error.account_id === "number"
    && "opening_date" in error && typeof error.opening_date === "string"
    && "next_day" in error && typeof error.next_day === "string"
    && "message" in error && typeof error.message === "string";
}

export function legacyTrimChoice(opening: LegacyTrimOpening, firstRetained: string): LegacyTrimCutoff {
  return { account_id: opening.account_id, opening_date: opening.opening_date, first_retained: firstRetained };
}

export function LegacyTrimSelect({ opening, value, onChange }: {
  opening: LegacyTrimOpening; value: string; onChange: (date: string) => void;
}) {
  return (
    <Field label="First date kept for this opening" hint={opening.message}>
      <select className={input} value={value} onChange={e => onChange(e.target.value)}>
        <option value="">Choose the cutoff</option>
        {[opening.opening_date, opening.next_day].map(date => <option key={date}>{date}</option>)}
      </select>
    </Field>
  );
}
