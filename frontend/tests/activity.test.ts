import { test } from "node:test";
import assert from "node:assert/strict";
import { trackVaultActivity } from "../src/activity.ts";

test("reading input touches once per burst and stops when the vault locks", t => {
  const target = new EventTarget();
  const touch = t.mock.fn(async () => {});
  let now = 0;
  t.mock.method(performance, "now", () => now);
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });

  const stop = trackVaultActivity(target, 1200, touch);
  assert.equal(touch.mock.callCount(), 0);
  assert.equal(target.dispatchEvent(new Event("wheel", { cancelable: true })), true);
  target.dispatchEvent(new Event("keydown"));
  target.dispatchEvent(new Event("pointermove"));
  assert.equal(touch.mock.callCount(), 1);

  now += 60_000;
  t.mock.timers.tick(60_000);
  assert.equal(touch.mock.callCount(), 1);
  target.dispatchEvent(new Event("keydown"));
  assert.equal(touch.mock.callCount(), 2);

  stop();
  now += 60_000;
  target.dispatchEvent(new Event("pointerdown"));
  target.dispatchEvent(new Event("wheel"));
  assert.equal(touch.mock.callCount(), 2);
});

test("pointer input can renew even a one-second idle timeout", t => {
  let now = 0;
  t.mock.method(performance, "now", () => now);
  const target = new EventTarget();
  const touch = t.mock.fn(async () => {});
  const stop = trackVaultActivity(target, 1, touch);
  target.dispatchEvent(new Event("pointerdown"));
  now = 100;
  target.dispatchEvent(new Event("pointermove"));
  assert.equal(touch.mock.callCount(), 1);
  now = 750;
  target.dispatchEvent(new Event("pointermove"));
  assert.equal(touch.mock.callCount(), 2);
  stop();
});
