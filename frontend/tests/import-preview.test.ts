import assert from "node:assert/strict";
import { test } from "node:test";
import type { ImportPreview } from "../src/api.ts";
import { changeImport, finishFileRead, finishImport, importRequest, initialImport, submitImport } from "../src/import-preview.ts";

const csv = changeImport(initialImport, {
  source: "csv", files: { contents: [{ name: "example.csv", text: "Date,Amount,Description\n11/01/2026,1.00,Example" }] },
  target: { account_id: 17 }, saveAs: "Bank",
});
const preview: ImportPreview = {
  summary: { import_id: null, added: 1, updated: 0, skipped: 0, pending_replaced: 0, balances: 0, holdings: 0,
    new_accounts: [], categorized_by_rules: 0, transfers_matched: 0, categorized_by_merchant_list: 0,
    categorized_by_suggester: 0, income_streams_matched: 0, warnings: [], coverage: [] },
  batch_coverage: [],
};

test("only the exact successfully previewed request can be committed", async () => {
  let requested: ReturnType<typeof importRequest> = null;
  const ipc: Parameters<typeof submitImport>[2] = {
    previewImport: async request => { requested = request; return preview; },
    commitImport: async request => { assert.ok(requested); assert.equal(request, requested); return preview.summary; },
  };
  const checked = await submitImport(csv, "preview", ipc);
  const request = checked.preview?.request;
  assert.deepEqual(request, {
    kind: "csv", file: csv.files.contents![0], mapping: csv.mapping, target: { account_id: 17 }, save_mapping_as: "Bank",
  });
  const reviewed = finishImport(csv, csv, checked);
  assert.equal(reviewed.preview?.request, request);
  assert.equal(reviewed.preview?.result, preview);
  const receipt = await submitImport(reviewed, "commit", ipc);
  assert.equal(receipt.done, preview.summary);
  for (const edit of [
    { source: "ofx" as const }, { files: { contents: [] } }, { target: { account_id: 42 } },
    { mapping: { ...csv.mapping, date_format: "dmy" as const } }, { saveAs: "New bank" },
  ]) {
    const changed = changeImport(reviewed, edit);
    assert.equal(changed.preview, null);
    assert.equal(finishImport(changed, csv, checked).preview, null);
    assert.equal(finishImport(changed, reviewed, receipt).done, null);
    assert.deepEqual(await submitImport(changed, "commit", ipc), {});
  }
});

test("a rejected preview clears authorization and its error belongs to the submitted form", async () => {
  const failure = new Error("Example file is invalid.");
  const ipc: Parameters<typeof submitImport>[2] = {
    previewImport: async () => { throw failure; },
    commitImport: async () => assert.fail("an invalid preview cannot commit"),
  };
  const checked = { ...csv, preview: { request: importRequest(csv)!, result: preview } };
  const rejected = await submitImport(checked, "preview", ipc);
  const failed = finishImport(checked, checked, rejected);
  assert.equal(failed.preview, null);
  assert.equal(failed.error, failure);
  assert.deepEqual(await submitImport(failed, "commit", ipc), {});
  const edited = changeImport(checked, { saveAs: "" });
  assert.equal(finishImport(edited, checked, rejected), edited);
  assert.equal(edited.error, null);
});

test("confirming a separate CSV account applies only to the previewed file and name", async () => {
  const named = changeImport(csv, { target: { name: "Savings A" } });
  const separate = changeImport(named, { target: { ...named.target, create_new: true } });
  const ipc: Parameters<typeof submitImport>[2] = {
    previewImport: async request => {
      assert.deepEqual(request.kind === "csv" && request.target, { name: "Savings A", create_new: true });
      return preview;
    },
    commitImport: async request => {
      assert.deepEqual(request.kind === "csv" && request.target, { name: "Savings A", create_new: true });
      return preview.summary;
    },
  };
  const checked = finishImport(separate, separate, await submitImport(separate, "preview", ipc));
  assert.equal((await submitImport(checked, "commit", ipc)).done, preview.summary);
  for (const edit of [{ target: { ...checked.target, name: "Savings.B" } }, { files: { contents: [] } }, { source: "ofx" as const }]) {
    const changed = changeImport(checked, edit);
    assert.ok(!changed.target.create_new);
    assert.equal(changed.preview, null);
  }
  const existing = changeImport(named, { target: { account_id: 17, name: "Savings A" } });
  assert.deepEqual(changeImport(existing, { files: { contents: [] } }).target, { account_id: 17 });
});

test("a replaced response or profile must finish reading before another preview", () => {
  const form = changeImport(csv, { source: "finance_transactions" });
  const request = importRequest(form)!;
  const checked = { preview: { request, result: preview } };
  const reviewed = finishImport(form, form, checked);
  for (const field of ["files", "profile"] as const) {
    const first = { contents: null };
    const latest = { contents: null };
    const reading = changeImport(changeImport(reviewed, { [field]: first }), { [field]: latest });
    assert.equal(reading.preview, null);
    assert.equal(importRequest(reading), null);
    assert.equal(finishImport(reading, form, checked).preview, null);
    const picked = { contents: [{ name: "new.json", text: "{}" }] };
    assert.equal(finishFileRead(reading, field, first, picked), reading);
    const ready = finishFileRead(reading, field, latest, picked);
    const next = importRequest(ready);
    assert.equal(next?.kind, "finance_transactions");
    if (next?.kind === "finance_transactions") {
      assert.equal(field === "files" ? next.response : next.profile, picked.contents[0]);
    }
  }
});

test("changing the masked card destination or file requires another preview", async () => {
  const file = { name: "card.qfx", text: "Synthetic statement" };
  const picked = changeImport(initialImport, { source: "ofx", files: { contents: [file] } });
  const selected = changeImport(picked, { ofxAccountId: 17 });
  const ipc: Parameters<typeof submitImport>[2] = {
    previewImport: async request => {
      assert.deepEqual(request, { kind: "ofx", file, account_id: 17 });
      return preview;
    },
    commitImport: async () => assert.fail("a changed selection requires another preview"),
  };
  const checked = finishImport(selected, selected, await submitImport(selected, "preview", ipc));
  assert.ok(checked.preview);
  const differentCard = changeImport(checked, { ofxAccountId: 38 });
  assert.equal(differentCard.preview, null);
  assert.deepEqual(await submitImport(differentCard, "commit", ipc), {});
  const nextFile = { name: "next.qfx", text: "Another synthetic statement" };
  const replaced = changeImport(checked, { files: { contents: [nextFile] } });
  assert.equal(replaced.preview, null);
  assert.deepEqual(importRequest(replaced), { kind: "ofx", file: nextFile });
});
