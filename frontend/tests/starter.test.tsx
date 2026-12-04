// @vitest-environment jsdom
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { ImportSummary } from "../src/api";
import { Import } from "../src/pages/import";

const summary: ImportSummary = {
  import_id: 1, added: 8, updated: 0, skipped: 0, pending_replaced: 0, balances: 1,
  holdings: 0, new_accounts: [], categorized_by_rules: 0, transfers_matched: 0,
  categorized_by_merchant_list: 0, categorized_by_suggester: 0, income_streams_matched: 0,
  warnings: [], coverage: [],
};
const bundle = {
  as_of: "2026-10-31", budget_month: "2026-11",
  bills: [
    { key: "3:netflix", name: "Netflix", account: "Checking", expected_amount: "16.00" },
    { key: "4:verizon", name: "Verizon", account: "Checking", expected_amount: "60.00" },
  ],
  income: [
    {
      transaction_id: 9, kind: "paycheck", amount: "1000.00",
      stream: { name: "Acme payroll", account: "Checking", biweekly_anchor: "2026-10-30" },
    },
  ],
  budgets: [{ category_id: 8, category: "Food", amount: "450.00" }],
  retirement_plan: {
    plan: {
      name: "Quick-Start retirement plan", first_year: 2027, monthly_spending: "3200.00",
      accounts: [{ name: "Checking" }], income: [{ id: "ss", name: "Social Security", monthly: "1700.00" }],
    },
    notes: ["Check the household birth dates."],
  },
  retirement_note: null,
};

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  HTMLElement.prototype.scrollIntoView = () => {};
  container = document.body.appendChild(document.createElement("div"));
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  clearMocks();
  localStorage.clear();
  vi.unstubAllGlobals();
});

function button(label: string) {
  return [...container.querySelectorAll("button")].find(element => element.textContent === label)!;
}

function checkbox(label: string) {
  return [...container.querySelectorAll("label")].find(element => element.textContent?.includes(label))!
    .querySelector<HTMLInputElement>("input[type=checkbox]")!;
}

async function click(label: string) {
  await act(async () => button(label).click());
}

function install(mock: (command: string, args: unknown) => unknown) {
  mockIPC((command, args) => {
    switch (command) {
      case "import_history":
      case "coverage":
      case "accounts": return [];
      case "simplefin_status": return { connected: false, last_sync_at: null };
      default: return mock(command, args);
    }
  });
}

test("reviews each section, saves only checked items, and opens the destination pages", async () => {
  const navigate = vi.fn();
  const apply = vi.fn((_args: unknown) => ({ bills: 1, income: 0, budgets: 1, retirement_plan_id: 12 }));
  install((command, args) => {
    if (command === "preview_post_import_starter") return bundle;
    if (command === "apply_post_import_starter") return apply(args);
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Import navigate={navigate} />));
  await click("Preview setup");
  expect(container.textContent).toContain("Quick start from your imported data");
  expect(container.textContent).toContain("Recurring bills (2)");
  expect(container.textContent).toContain("Income streams (1)");
  expect(container.textContent).toContain("Starter budgets (1)");
  expect(container.textContent).toContain("Every two weeks");
  expect(container.textContent).toContain("$3,200.00");
  expect(checkbox("Retirement plan (1)").checked).toBe(false);
  await act(async () => {
    checkbox("Netflix").click();
    checkbox("Income streams (1)").click();
    checkbox("Retirement plan (1)").click();
  });
  expect(checkbox("Acme payroll").checked).toBe(false);
  await click("Apply selected setup");
  expect(apply).toHaveBeenCalledExactlyOnceWith({
    selection: {
      apply_bills: true, apply_income: false, apply_budgets: true, apply_retirement_plan: true,
      bill_keys: ["4:verizon"], income_transaction_ids: [], budget_category_ids: [8],
    },
  });
  expect(container.textContent).toContain("Retirement plan saved");
  await click("Open Retirement Cockpit");
  expect(navigate).toHaveBeenLastCalledWith("retirement");
  await click("Open Cash forecast");
  expect(navigate).toHaveBeenLastCalledWith("cashforecast");
});

test("read-only vaults can preview but cannot apply", async () => {
  const apply = vi.fn();
  install(command => {
    if (command === "preview_post_import_starter") return bundle;
    if (command === "apply_post_import_starter") return apply();
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Import readOnly />));
  await click("Preview setup");
  expect(container.textContent).toContain("read-only copy");
  expect(button("Apply selected setup").disabled).toBe(true);
  await click("Apply selected setup");
  expect(apply).not.toHaveBeenCalled();
});

test("connecting SimpleFIN syncs once and opens the preview with the imported data", async () => {
  const calls: string[] = [];
  install(command => {
    calls.push(command);
    switch (command) {
      case "simplefin_connect": return { connected: true, last_sync_at: null };
      case "simplefin_sync": return summary;
      case "preview_post_import_starter": return bundle;
      default: throw new Error(`Unexpected command ${command}`);
    }
  });
  await act(async () => root.render(<Import />));
  const token = container.querySelector<HTMLInputElement>('input[type="password"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(token, "fixture-token");
    token.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await click("Connect and sync");
  expect(calls).toEqual(["simplefin_connect", "simplefin_sync", "preview_post_import_starter"]);
  expect(container.textContent).toContain("Recurring bills (2)");
});

test("a committed OFX import opens Quick-Start while a file preview leaves it closed", async () => {
  const calls: string[] = [];
  install(command => {
    calls.push(command);
    switch (command) {
      case "preview_import": return { summary: { ...summary, import_id: null }, batch_coverage: [] };
      case "commit_import": return summary;
      case "preview_post_import_starter": return bundle;
      default: throw new Error(`Unexpected command ${command}`);
    }
  });
  await act(async () => root.render(<Import />));
  await click("Import a file");
  await click("OFX or QFX download");
  const file = container.querySelector<HTMLInputElement>('input[type="file"]')!;
  await act(async () => {
    Object.defineProperty(file, "files", { value: [{ name: "sample.ofx", text: async () => "<OFX>" }] });
    file.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await click("Preview");
  expect(calls).toEqual(["preview_import"]);
  await click("Import");
  expect(calls).toEqual(["preview_import", "commit_import", "preview_post_import_starter"]);
  expect(container.textContent).toContain("Recurring bills (2)");
});
