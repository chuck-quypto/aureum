import assert from "node:assert/strict";
import { test } from "node:test";
import type { HistoryTrim } from "../src/api.ts";
import { trimHistorySelection, type TrimSelection } from "../src/trim-history.ts";

test("only the checked cutoff can show a removal count", () => {
  const first = { before: "2025-01-01" };
  const counts = { transactions: 3, balances: 1, accounts: ["Closed account"] };
  const preview = trimHistorySelection(first, { checked: first, check: counts });
  assert.deepEqual(preview, { before: first.before, check: counts });

  const second = trimHistorySelection(preview, { before: "2026-01-01" });
  assert.deepEqual(second, { before: "2026-01-01" });
  assert.equal(trimHistorySelection(second, { checked: first, check: counts }), second);
});

test("a late preview is discarded even after returning to the original date", async () => {
  const first = { before: "2025-01-01" };
  let current: TrimSelection = first;
  const pending = Promise.withResolvers<HistoryTrim>();
  const lateCheck = pending.promise.then(check => {
    current = trimHistorySelection(current, { checked: first, check });
  });

  current = trimHistorySelection(current, { before: "2026-01-01" });
  current = trimHistorySelection(current, { before: first.before });
  assert.equal(current.check, undefined);
  pending.resolve({ transactions: 99, balances: 2, accounts: [] });
  await lateCheck;
  assert.deepEqual(current, { before: "2025-01-01" });
});
