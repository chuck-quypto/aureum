import { test } from "node:test";
import assert from "node:assert/strict";
import { api } from "../src/api.ts";
import { fromIndex, monthIndex, recentEverydayAverage } from "../src/plan.ts";
import { addMonths } from "../src/money.ts";
import { seeded } from "./seeded.ts";

test("month index round trips", () => {
  assert.equal(monthIndex("2026-11"), 2026 * 12 + 10);
  assert.equal(fromIndex(monthIndex("2026-11") + 2), "2027-01");
  assert.equal(fromIndex(monthIndex("2026-01") - 1), "2025-12");
});

test("generated month indices and offsets round trip across calendar years", () => {
  const next = seeded(0x202611);
  for (let i = 0; i < 256; i++) {
    const year = 1900 + next() % 201;
    const month = 1 + next() % 12;
    const offset = (next() % 241) - 120;
    const date = `${year}-${String(month).padStart(2, "0")}`;
    const index = monthIndex(date);
    assert.equal(index, year * 12 + month - 1, date);
    assert.equal(fromIndex(index), date);
    const shifted = new Date(Date.UTC(year, month - 1 + offset, 1)).toISOString().slice(0, 7);
    assert.equal(fromIndex(index + offset), shifted);
    assert.equal(addMonths(date, offset), shifted);
    assert.equal(addMonths(shifted, -offset), date);
  }
});

test("retirement takes the exact average for the last 12 full months", async (t) => {
  let average: string | null;
  t.mock.method(api, "tierReport", async (from: string, to: string) => {
    assert.deepEqual([from, to], ["2025-01", "2025-12"]);
    return { average_monthly_everyday: average };
  });
  for (average of ["90071992547409.93", "0.00", null]) {
    assert.equal(await recentEverydayAverage("2026-01"), average);
  }
});
