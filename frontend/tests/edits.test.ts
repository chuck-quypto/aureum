import { test } from "node:test";
import assert from "node:assert/strict";
import type { EditsPreview } from "../src/api.ts";
import { editsCount, editsSummary, proposalToShow } from "../src/edits.ts";

const none: EditsPreview = { categories: [], transactions: [], set_asides: [], rules: [], expected_payments: [], budgets: [], problems: [] };

const withNewKinds: EditsPreview = {
  ...none,
  rules: [{ pattern: "corner bakery", category: "Food / Bakery", places: 3 }],
  expected_payments: [{ name: "Pension", payer: "acme", account: null, min: "900.00", max: "900.00", day: 1, category: null, start_month: null }],
  budgets: [{ category: "Food / Bakery", month: "2026-11", amount: "50.00" }, { category: "Food / Coffee", month: "2026-11", amount: "20.00" }],
};

test("rules, expected payments and budgets count as changes", () => {
  assert.equal(editsCount(withNewKinds), 4);
});

test("the applied summary names rules, expected payments and budgets", () => {
  assert.equal(editsSummary(withNewKinds), "1 rule, 1 expected payment and 2 budgets");
  assert.equal(editsSummary({ ...none, categories: [{ path: "Food", tier: null, added: true }] }), "1 category");
  assert.equal(editsSummary(none), "no changes");
});

test("a proposal with only problems is still shown, so its problems are", () => {
  const onlyProblems = { ...none, problems: ["Rule \"x\": there is no \"Nope\" category."] };
  assert.equal(proposalToShow(onlyProblems), onlyProblems);
  assert.equal(proposalToShow(withNewKinds), withNewKinds);
  assert.equal(proposalToShow(none), null);
  assert.equal(proposalToShow(null), null);
});

test("older previews count each change and omit missing kinds from the summary", () => {
  const preview: EditsPreview = {
    categories: [{ path: "Food", tier: null, added: true }, { path: "Travel", tier: null, added: false }],
    transactions: [{ id: 1, date: "2026-02-03", description: "Fare", amount: "-2.50",
      from_category: null, to_category: "Travel", note: null, big_ticket: null }],
    set_asides: [{ name: "Ticket", category: "Travel", amount: "25.00", start_month: "2026-02", end_month: null }],
    problems: ["One other change could not be applied."],
  };
  assert.equal(editsCount(preview), 4);
  assert.equal(editsSummary(preview), "2 categories, 1 transaction and 1 set-aside");
  assert.equal(proposalToShow(preview), preview);
  assert.equal(proposalToShow(undefined), null);
});
