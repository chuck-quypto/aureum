import { test, type TestContext } from "node:test";
import assert from "node:assert/strict";
import { mockIPC } from "@tauri-apps/api/mocks";
import { api } from "../src/api.ts";

function mockWindow(t: TestContext) {
  // Tauri installs its mock transport on window, which Node doesn't provide.
  Object.defineProperty(globalThis, "window", { configurable: true, value: {} });
  t.after(() => { Reflect.deleteProperty(globalThis, "window"); });
}

test("unlock sends the selected sharing mode and surfaces a vault error", async t => {
  mockWindow(t);
  for (const mode of [undefined, "read-only", "take-over"] as const) {
    mockIPC((cmd, args) => {
      assert.equal(cmd, "unlock_vault");
      assert.deepEqual(args, { passphrase: "synthetic", mode: mode ?? null });
      throw new Error("Vault is unavailable");
    });
    await assert.rejects(api.unlock("synthetic", mode), /^Error: Vault is unavailable$/);
  }
});

test("unlock retry sends each opening's cutoff with the original sharing mode", async t => {
  mockWindow(t);
  const cutoffs = [
    { account_id: 11, opening_date: "2025-01-01", first_retained: "2025-01-01" },
    { account_id: 12, opening_date: "2025-01-01", first_retained: "2025-01-02" },
  ];
  mockIPC((cmd, args) => {
    assert.equal(cmd, "unlock_vault");
    assert.deepEqual(args, { passphrase: "synthetic", mode: "read-only", trimCutoffs: cutoffs });
    return { unlocked: true };
  });
  assert.deepEqual(await api.unlock("synthetic", "read-only", cutoffs), { unlocked: true });
});

test("big-ticket candidates use the backend default or pass the exact decimal threshold", async t => {
  mockWindow(t);
  const from = "2026-01-01";
  const to = "2026-12-31";
  const rows = [{ transaction_id: 1, date: from, description: "Example", category: "Travel",
    account: "Checking", amount: "-25.00", moved: false, project_id: null }];
  for (const threshold of [undefined, "0.00", "9007199254740993.01"]) {
    mockIPC((cmd, args) => {
      assert.equal(cmd, "big_ticket_candidates");
      assert.deepEqual(args, { from, to, threshold: threshold ?? null });
      return rows;
    });
    assert.deepEqual(await api.bigTicketCandidates(from, to, threshold), rows);
  }
});

test("Claude Apply sends the ID of the preview on screen", async t => {
  mockWindow(t);
  mockIPC((cmd, args) => {
    assert.equal(cmd, "apply_claude_edits");
    assert.deepEqual(args, { previewId: "4:2" });
    return { problems: [] };
  });
  assert.deepEqual(await api.applyClaudeEdits("4:2"), { problems: [] });
});

test("Guide Apply sends the ID of the preview on screen", async t => {
  mockWindow(t);
  mockIPC((cmd, args) => {
    assert.equal(cmd, "guide_apply");
    assert.deepEqual(args, { previewId: "4:3" });
    return { problems: [] };
  });
  assert.deepEqual(await api.guideApply("4:3"), { problems: [] });
});

test("a chosen OFX card is passed to the desktop for preview and import", async t => {
  mockWindow(t);
  const file = { name: "card.qfx", text: "Synthetic statement" };
  const request = { kind: "ofx", file, account_id: 17 } as const;
  const preview = { summary: { added: 1 }, batch_coverage: [] };
  for (const apply of [false, true]) {
    mockIPC((cmd, args) => {
      assert.equal(cmd, "update_account");
      assert.deepEqual(args, { id: 17, update: {}, ofxCard: { file, apply } });
      return preview;
    });
    assert.deepEqual(apply ? await api.commitImport(request) : await api.previewImport(request),
      apply ? preview.summary : preview);
  }
});
