import { test } from "node:test";
import assert from "node:assert/strict";
import { ALL_ON, featuresOf, needsFirstRun, newProfile } from "../src/features.ts";

test("a vault without a profile keeps every feature", () => {
  assert.deepEqual(featuresOf(null), ALL_ON);
});

test("a retired profile starts with the decumulation pages and without the extras", () => {
  const f = featuresOf(newProfile(true));
  assert.equal(f.two_budgets, true);
  assert.equal(f.retirement, true);
  assert.equal(f.amazon, false);
  assert.equal(f.claude_handoff, false);
});

test("a choice the owner made wins over the default", () => {
  const f = featuresOf({ retired: false, features: { retirement: true } });
  assert.equal(f.retirement, true);
  assert.equal(f.two_budgets, false);
});

test("a new vault with no profile and no transactions asks the first-run questions", () => {
  assert.equal(needsFirstRun({ profile: null, has_data: false }, false), true);
  assert.equal(needsFirstRun({ profile: null, has_data: true }, false), false);
  assert.equal(needsFirstRun({ profile: newProfile(false), has_data: false }, false), false);
});

test("a read-only copy never asks, since it can't save the answers", () => {
  assert.equal(needsFirstRun({ profile: null, has_data: false }, true), false);
});

test("new profiles persist every switch, including disabled features", () => {
  for (const retired of [false, true]) {
    assert.deepEqual(newProfile(retired), { retired, features: {
      two_budgets: retired, retirement: retired, amazon: false, claude_handoff: false, guide: false,
    } });
  }
});

test("a partial retired profile can hide retirement and enable the guide", () => {
  const profile = { retired: true, features: { retirement: false, guide: true } };
  assert.deepEqual(featuresOf(profile), {
    two_budgets: true, retirement: false, amazon: false, claude_handoff: false, guide: true,
  });
});
