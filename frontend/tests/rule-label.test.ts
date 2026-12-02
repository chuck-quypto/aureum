import { test } from "node:test";
import assert from "node:assert/strict";
import { ruleLabel } from "../src/rule-label.ts";

const rules = [{ id: 7, field: "description" as const, pattern: "county" }, { id: 9, field: "source_category" as const, pattern: "Taxes" }];

test("names the rule that set the category", () => {
  assert.equal(ruleLabel(7, rules), 'set by the rule: Description contains "county"');
  assert.equal(ruleLabel(9, rules), `set by the rule: Bank's category contains "Taxes"`);
});

test("says when that rule has been deleted", () => {
  assert.equal(ruleLabel(42, rules), "set by a rule that has since been deleted");
});

test("falls back when the rule isn't known", () => {
  assert.equal(ruleLabel(null, rules), "set by a rule");
  assert.equal(ruleLabel(7, undefined), "set by a rule");
});

test("displays the merchant pattern verbatim, including punctuation and accents", () => {
  const merchant = { id: 3, field: "merchant" as const, pattern: "Café & Co." };
  assert.equal(ruleLabel(3, [merchant]), 'set by the rule: Merchant contains "Café & Co."');
});

test("an unfamiliar field from the backend keeps its name in the label", () => {
  const received = JSON.parse('[{"id":11,"field":"memo","pattern":"train"}]');
  assert.equal(ruleLabel(11, received), 'set by the rule: memo contains "train"');
});
