// Which rule set a transaction's category, in words.

import type { Rule } from "./api";

export const RULE_FIELDS: [Rule["field"], string][] = [["description", "Description"], ["merchant", "Merchant"], ["source_category", "Bank's category"]];

export function ruleLabel(ruleId: number | null, rules: Pick<Rule, "id" | "field" | "pattern">[] | undefined): string {
  if (ruleId === null || rules === undefined) return "set by a rule";
  const rule = rules.find(r => r.id === ruleId);
  if (!rule) return "set by a rule that has since been deleted";
  const field = RULE_FIELDS.find(([f]) => f === rule.field)?.[1] ?? rule.field;
  return `set by the rule: ${field} contains "${rule.pattern}"`;
}
