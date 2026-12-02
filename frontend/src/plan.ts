import { api } from "./api.ts";
import { addMonths, monthOf } from "./money.ts";

export async function recentEverydayAverage(month = monthOf(new Date())) {
  const report = await api.tierReport(addMonths(month, -12), addMonths(month, -1));
  return report.average_monthly_everyday;
}

/** Months since year 0 for "YYYY-MM". */
export function monthIndex(month: string): number {
  const [y, m] = month.split("-").map(Number);
  return y * 12 + m - 1;
}

export function fromIndex(index: number): string {
  return `${Math.floor(index / 12)}-${String((index % 12) + 1).padStart(2, "0")}`;
}
