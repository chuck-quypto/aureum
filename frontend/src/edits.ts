import type { EditsPreview } from "./api";

/** Every kind of change an edits file or a guide proposal can hold, in the order they're shown. */
export const EDIT_KINDS = [
  { key: "categories", one: "category", many: "categories" },
  { key: "transactions", one: "transaction", many: "transactions" },
  { key: "set_asides", one: "set-aside", many: "set-asides" },
  { key: "rules", one: "rule", many: "rules" },
  { key: "expected_payments", one: "expected payment", many: "expected payments" },
  { key: "budgets", one: "budget", many: "budgets" },
] as const;

const sizeOf = (p: EditsPreview, key: typeof EDIT_KINDS[number]["key"]) => p[key]?.length ?? 0;

/** How many changes the preview holds, of every kind. */
export function editsCount(p: EditsPreview): number {
  return EDIT_KINDS.reduce((n, k) => n + sizeOf(p, k.key), 0);
}

/** "2 categories, 1 rule and 3 budgets": what was applied, leaving out kinds with none. */
export function editsSummary(p: EditsPreview): string {
  const parts = EDIT_KINDS.filter(k => sizeOf(p, k.key) > 0).map(k => {
    const n = sizeOf(p, k.key);
    return `${n} ${n === 1 ? k.one : k.many}`;
  });
  if (parts.length === 0) return "no changes";
  if (parts.length === 1) return parts[0];
  return `${parts.slice(0, -1).join(", ")} and ${parts[parts.length - 1]}`;
}

/** The preview to show for a reply: when it has changes, and also when it only has problems, so the owner sees why nothing can be applied. */
export function proposalToShow(p: EditsPreview | null | undefined): EditsPreview | null {
  if (!p) return null;
  return editsCount(p) > 0 || p.problems.length > 0 ? p : null;
}
