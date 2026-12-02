import type { HistoryTrim } from "./api";

export type TrimSelection = { before: string; check?: HistoryTrim };
type TrimAction = { before: string } | { checked: TrimSelection; check?: HistoryTrim };

export function trimHistorySelection(current: TrimSelection, action: TrimAction): TrimSelection {
  if ("before" in action) return { before: action.before };
  // Re-selecting the same date still requires a fresh check.
  if (current !== action.checked) return current;
  return { ...current, check: action.check };
}
