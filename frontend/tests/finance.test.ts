import { test } from "node:test";
import assert from "node:assert/strict";
import { trimExport } from "../src/finance.ts";

test("keeps only conversations with Finance results", () => {
  const exportText = JSON.stringify([
    { title: "Recipes", mapping: { a: { message: { content: { parts: ["soup"] } } } } },
    { title: "Money", mapping: { b: { message: { content: { parts: [JSON.stringify({ query_type: "transactions", result: [] })] } } } } },
  ]);
  const trimmed = trimExport(exportText);
  assert.equal(trimmed?.kept, 1);
  assert.equal(trimmed?.total, 2);
  assert.match(trimmed!.text, /Money/);
  assert.doesNotMatch(trimmed!.text, /Recipes/);
});

test("leaves other files alone", () => {
  assert.equal(trimExport('{"mapping": {}}'), null);
  assert.equal(trimExport("[1, 2]"), null);
  assert.equal(trimExport("not json"), null);
});

test("keeps whole conversations in export order for each supported Finance marker", () => {
  const finance = ["query_type", "normalized_amount", "list_transactions", "get_user_profile", "account_id"]
    .map((marker, i) => ({ title: `Example ${i}`, mapping: { a: { message: { content: { parts: [marker] } } } } }));
  const unrelated = { title: "Recipes", mapping: {} };
  const trimmed = trimExport(" \n" + JSON.stringify([finance[0], unrelated, ...finance.slice(1)]));
  assert.ok(trimmed);
  assert.equal(trimmed.kept, 5);
  assert.equal(trimmed.total, 6);
  assert.deepEqual(JSON.parse(trimmed.text), finance);
});

test("distinguishes an empty or unrelated export from a malformed export", () => {
  assert.deepEqual(trimExport("[]"), { text: "[]", kept: 0, total: 0 });
  assert.deepEqual(trimExport('[{"mapping":{}}]'), { text: "[]", kept: 0, total: 1 });
  assert.equal(trimExport('[{"mapping":{}},null]'), null);
  assert.equal(trimExport('[{"mapping":{}},{}]'), null);
  assert.equal(trimExport('[{"mapping":'), null);
});
