import { test } from "node:test";
import assert from "node:assert/strict";
import { addMonths, formatUsd, isNegative, monthEnd, monthOf, monthStart, negate, parseUsd, today, toNumber } from "../src/money.ts";
import { seeded } from "./seeded.ts";

test("formats exact decimal strings", () => {
  assert.equal(formatUsd("1234.5"), "$1,234.50");
  assert.equal(formatUsd("-9007199254740993.01"), "-$9,007,199,254,740,993.01");
  assert.equal(formatUsd("0"), "$0.00");
  assert.equal(formatUsd(null), "—");
});

test("parses what people type", () => {
  assert.equal(parseUsd("$1,234.5"), "1234.50");
  assert.equal(parseUsd("(12)"), "-12.00");
  assert.equal(parseUsd("-0.05"), "-0.05");
  assert.equal(parseUsd(".5"), "0.50");
  assert.equal(parseUsd("-0"), "0.00");
  assert.equal(parseUsd("1.234"), null);
  assert.equal(parseUsd("1e3"), null);
  assert.equal(parseUsd(""), null);
});

test("requires the sign and dollar symbol to be in the right place", () => {
  assert.equal(parseUsd("($12.34)"), "-12.34");
  assert.equal(parseUsd("-$12.34"), "-12.34");
  assert.equal(parseUsd("$1,234.56"), "1234.56");
  for (const text of ["(-0.01)", "12$34", "$-12.34", "$$12.34", "12.34$"]) {
    assert.equal(parseUsd(text), null, text);
  }
});

test("month helpers", () => {
  assert.equal(addMonths("2026-11", 2), "2027-01");
  assert.equal(addMonths("2026-01", -1), "2025-12");
  assert.equal(monthEnd("2028-02"), "2028-02-29");
  assert.equal(negate("-12.34"), "12.34");
  assert.equal(negate("5.00"), "-5.00");
});

test("formats cents at the grouping and signed 64-bit boundaries", () => {
  assert.equal(formatUsd("999.99"), "$999.99");
  assert.equal(formatUsd("1000.00"), "$1,000.00");
  assert.equal(formatUsd("92233720368547758.07"), "$92,233,720,368,547,758.07");
  assert.equal(formatUsd("-92233720368547758.08"), "-$92,233,720,368,547,758.08");
  assert.equal(formatUsd(""), "—");
  assert.equal(formatUsd(undefined), "—");
});

test("normalizes accounting input and rejects incomplete amounts", () => {
  assert.equal(parseUsd("  ($ 001,234.5)  "), "-1234.50");
  assert.equal(parseUsd("(000.00)"), "0.00");
  assert.equal(parseUsd("001."), "1.00");
  for (const input of ["$", ".", "-", "()", "(12", "12)", "1.2.3", "2a"]) {
    assert.equal(parseUsd(input), null, input);
  }
});

test("generated signed cent amounts survive formatting and parsing exactly", () => {
  const next = seeded(0xa0e0);
  for (let i = 0; i < 256; i++) {
    const cents = BigInt.asIntN(64, (BigInt(next()) << 32n) | BigInt(next()));
    const magnitude = cents < 0n ? -cents : cents;
    const dollars = magnitude / 100n;
    const fraction = String(magnitude % 100n).padStart(2, "0");
    const amount = `${cents < 0n ? "-" : ""}${dollars}.${fraction}`;
    assert.equal(parseUsd(formatUsd(amount)), amount);
  }
});

test("zero never gains a minus sign or displays as a loss", () => {
  for (const zero of ["0", "0.00", "000.0"]) {
    assert.equal(negate(zero), zero);
    assert.equal(negate(`-${zero}`), zero);
    assert.equal(isNegative(`-${zero}`), false);
  }
  assert.equal(isNegative("-0.01"), true);
  assert.equal(isNegative("0.01"), false);
  for (const missing of [null, undefined, ""]) {
    assert.equal(isNegative(missing), false);
    assert.equal(toNumber(missing), 0);
  }
  assert.equal(toNumber("-0.01"), -0.01);
});

test("month boundaries respect leap centuries and thirty-day months", () => {
  assert.equal(monthStart("2000-02"), "2000-02-01");
  assert.equal(monthEnd("2000-02"), "2000-02-29");
  assert.equal(monthEnd("2100-02"), "2100-02-28");
  assert.equal(monthEnd("2026-04"), "2026-04-30");
  assert.equal(monthEnd("2026-12"), "2026-12-31");
});

test("today and monthOf use the local calendar at midnight", t => {
  const midnight = new Date(2030, 0, 1);
  const previousMinute = new Date(midnight.getTime() - 60_000);
  t.mock.timers.enable({ apis: ["Date"], now: previousMinute });
  assert.equal(monthOf(previousMinute), "2029-12");
  assert.equal(today(), "2029-12-31");
  t.mock.timers.setTime(midnight.getTime());
  assert.equal(today(), "2030-01-01");
});
