// @vitest-environment jsdom
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act } from "react";
import { createRoot } from "react-dom/client";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Account, BasisPreview, JanuaryReview as Review, MergeTransaction, PacketFigures, PerformanceReport, Plan, RmdTracker as Tracker, SessionStatus, TaxPacket as Packet, TaxYear, TaxYearSettings } from "../src/api";
import type { CashForecast, RecurringBillsWatch } from "../src/api";
import { Unlock } from "../src/main";
import { Accounts } from "../src/pages/accounts";
import { CashForecastPage } from "../src/pages/cashforecast";
import { Import } from "../src/pages/import";
import { Investments } from "../src/pages/investments";
import { JanuaryReview } from "../src/pages/january";
import { Retirement } from "../src/pages/retirement";
import { RmdTracker } from "../src/pages/rmds";
import { Settings } from "../src/pages/settings";
import { TaxPacket } from "../src/pages/taxpacket";
import { ThisYear } from "../src/pages/taxyear";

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
  localStorage.clear();
  clearMocks();
  vi.unstubAllGlobals();
});

function field(label: string) {
  return container.querySelector<HTMLInputElement>(`input[aria-label="${label}"]`)!;
}

async function click(label: string, scope: ParentNode = container) {
  const button = [...scope.querySelectorAll("button")].find(b => b.textContent === label);
  expect(button, label).toBeDefined();
  await act(async () => button!.click());
}

async function commit(input: HTMLInputElement, text: string) {
  act(() => {
    input.focus();
    const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    setValue.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => input.blur());
}

function expectDraft(input: HTMLInputElement, text: string, error: RegExp) {
  expect(input.value).toBe(text);
  expect(input.getAttribute("aria-invalid")).toBe("true");
  expect(document.getElementById(input.getAttribute("aria-describedby")!)?.textContent).toMatch(error);
}

test("cash forecast applies a valid USD cushion and renders low balances and bills", async () => {
  const forecast: CashForecast = {
    as_of: "2027-01-31", horizon_days: 90, cushion: "0.00",
    starting_balance: "100.00", ending_balance: "-21.00", lowest_balance: "-21.00",
    lowest_date: "2027-02-01", first_below_cushion_date: "2027-02-01", below_cushion_days: 1,
    expected_inflows: "0.00", expected_outflows: "121.00", net_change: "-121.00",
    warnings: ["Projected cash falls below $0 on 2027-02-01."],
    daily_points: [{ date: "2027-02-01", delta: "-121.00", balance: "-21.00" }],
    events: [{ date: "2027-02-01", kind: "monthly_bill", category: "Utilities",
      name: "Power", amount_cents: "-121.00", running_balance: "-21.00" }],
  };
  const bills: RecurringBillsWatch = {
    as_of: "2027-01-31", monthly_total: "121.00", alerts: 1,
    bills: [{ name: "Power", category_id: 1, category: "Utilities", account: "Card",
      last_date: "2027-01-01", last_amount: "121.00", previous_amount: "100.00", expected_amount: "121.00",
      next_due_date: "2027-02-01", status: "changed", explanation: "Last charge rose by $21.00.", times_seen: 2 }],
  };
  const project = vi.fn(({ days, cushionCents }: { days: number; cushionCents: number }) => ({
    ...forecast, horizon_days: days, cushion: cushionCents === 123456 ? "1234.56" : "0.00",
  }));
  mockIPC((command, args) => {
    if (command === "cash_forecast") return project(args as Parameters<typeof project>[0]);
    if (command === "recurring_bills") return bills;
    throw new Error(`Unexpected command ${command}`);
  });

  await act(async () => root.render(<CashForecastPage navigate={() => {}} />));
  expect(project).toHaveBeenLastCalledWith(expect.objectContaining({ days: 90, cushionCents: 0 }));
  expect(container.textContent).toContain("Cash in 90 days");
  expect(container.textContent).toContain("Below cushion");
  expect(container.querySelector("details table")?.textContent).toContain("-$21.00");
  const tab = (label: string) => [...container.querySelectorAll<HTMLButtonElement>("[role=tab]")].find(b => b.textContent?.startsWith(label))!;
  await act(async () => tab("Upcoming").click());
  expect(container.textContent).toContain("Monthly bill");
  await act(async () => tab("Monthly bills").click());
  expect(container.textContent).toContain("Last charge rose by $21.00.");
  await act(async () => tab("Daily cash").click());

  const horizon = container.querySelector("select")!;
  await act(async () => { horizon.value = "180"; horizon.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(project).toHaveBeenLastCalledWith(expect.objectContaining({ days: 180, cushionCents: 0 }));
  expect(container.textContent).toContain("Cash in 180 days");

  const cushion = container.querySelector<HTMLInputElement>("input")!;
  const requestCount = project.mock.calls.length;
  await commit(cushion, "-5");
  await click("Apply cushion");
  expectDraft(cushion, "-5", /zero or a positive dollar amount/i);
  expect(project).toHaveBeenCalledTimes(requestCount);

  await commit(cushion, "90071992547409.92");
  await click("Apply cushion");
  expectDraft(cushion, "90071992547409.92", /enter a smaller safety cushion/i);
  expect(project).toHaveBeenCalledTimes(requestCount);

  await commit(cushion, "$1,234.56");
  await click("Apply cushion");
  expect(project).toHaveBeenLastCalledWith(expect.objectContaining({ days: 180, cushionCents: 123456 }));
  expect(cushion.getAttribute("aria-invalid")).not.toBe("true");
});

test("account merge shows holdings conflicts and saves each explicit overlap choice", async () => {
  const from: Account = {
    id: 1, name: "Export account", kind: "brokerage", institution: null, mask: null,
    tax_treatment: "taxable", archived: false, sources: [], balance: null, balance_as_of: null,
    transaction_count: 1, first_date: null, last_date: null, holdings_conflicts: ["2025-01-01"],
  };
  const into: Account = { ...from, id: 2, name: "Bank account", holdings_conflicts: [] };
  const first: MergeTransaction = {
    id: 41, account_id: 1, source: "finance", date: "2025-01-01", amount: "-10.00",
    description: "Fixture purchase", merchant: "Shop", note: "My note", annotated: true, split: true, owner_category: false,
    pending: true, same_source_match: null,
  };
  const overlaps: MergeTransaction[] = [
    first, { ...first, id: 42, account_id: 2, source: "ofx", note: null, annotated: false, split: false, pending: false },
  ];
  let conflicts = [
    "Transactions #41 and #42 have conflicting annotations.",
    "Cost basis differs for FUND on 2025-01-01.",
  ];
  const save = vi.fn((_args: unknown) => null);
  mockIPC((command, args) => {
    switch (command) {
      case "accounts": return save.mock.calls.length ? [into] : [from, into];
      case "balances": return [];
      case "merge_account_overlaps":
        expect(args).toEqual({ from: 1, into: 2 });
        return { rows: overlaps, generation: conflicts.length ? "blocked-review" : "reviewed-generation", conflicts };
      case "merge_accounts_reviewed": return save(args);
      default: throw new Error(`Unexpected command ${command}`);
    }
  });
  await act(async () => root.render(<Accounts />));
  expect(container.textContent).toContain("2025-01-01");
  const account = [...container.querySelectorAll("button")].find(b => b.textContent?.includes(from.name))!;
  await act(async () => account.click());
  const destination = [...container.querySelectorAll("select")].find(el => el.closest("label")?.textContent?.includes("Merge into"))!;
  await act(async () => { destination.value = "2"; destination.dispatchEvent(new Event("change", { bubbles: true })); });
  await click("Review merge");
  expect(container.textContent).toContain("conflicting annotations");
  expect(container.textContent).toContain("Cost basis differs for FUND");
  await click("Merge accounts");
  expect(save).not.toHaveBeenCalled();
  conflicts = [];
  await click("Review merge");
  expect(container.textContent).toContain("My note");
  expect(container.textContent).toContain("Pending");
  expect(container.textContent).toContain("Posted");
  const merge = [...container.querySelectorAll("button")].find(b => b.textContent === "Merge accounts")!;
  expect(merge.disabled).toBe(true);
  for (const [id, decision] of [[41, "42"], [42, "keep"]] as const) {
    const review = container.querySelector<HTMLButtonElement>(`button[aria-label="Review transaction #${id}"]`)!;
    await act(async () => review.click());
    const select = container.querySelector<HTMLSelectElement>(`select[aria-label="Decision for transaction #${id}"]`)!;
    await act(async () => { select.value = decision; select.dispatchEvent(new Event("change", { bubbles: true })); });
    expect(merge.disabled).toBe(id === 41);
  }
  await click("Merge accounts");
  expect(save).toHaveBeenCalledExactlyOnceWith({ from: 1, into: 2, generation: "reviewed-generation", choices: [[41, 42], [42, null]] });
  expect(container.textContent).not.toContain(from.name);
});

test("CSV source ID collisions show both payments and keep the accounts separate", async () => {
  const from: Account = {
    id: 1, name: "February CSV", kind: "checking", institution: null, mask: null,
    tax_treatment: "taxable", archived: false, sources: [], balance: null, balance_as_of: null,
    transaction_count: 1, first_date: null, last_date: null, holdings_conflicts: [],
  };
  const into = { ...from, id: 2, name: "January CSV" };
  const row: MergeTransaction = {
    id: 41, account_id: 1, source: "csv", date: "2025-02-01", amount: "-25.00",
    description: "Groceries", merchant: null, note: null, annotated: false, split: false,
    owner_category: false, pending: false, same_source_match: 42, conflicting_source_id: "1",
  };
  const write = vi.fn();
  mockIPC((command, args) => {
    switch (command) {
      case "accounts": return [from, into];
      case "balances": return [];
      case "merge_account_overlaps":
        expect(args).toEqual({ from: 1, into: 2 });
        return {
          generation: "synthetic collision",
          rows: [row, { ...row, id: 42, account_id: 2, date: "2025-01-01", amount: "-1000.00", description: "Rent", same_source_match: 41 }],
          conflicts: ["Transactions #41 and #42 share a source ID and have different payment details."],
        };
      case "merge_accounts_reviewed": return write(args);
      default: throw new Error(`Unexpected command ${command}`);
    }
  });
  await act(async () => root.render(<Accounts />));
  const account = [...container.querySelectorAll("button")].find(b => b.textContent?.includes(from.name))!;
  await act(async () => account.click());
  const destination = [...container.querySelectorAll("select")].find(el => el.closest("label")?.textContent?.includes("Merge into"))!;
  await act(async () => { destination.value = "2"; destination.dispatchEvent(new Event("change", { bubbles: true })); });
  await click("Review merge");
  expect(container.textContent).toContain("Groceries");
  expect(container.textContent).toContain("Rent");
  expect(container.textContent?.match(/Shared source ID 1/g)).toHaveLength(2);
  expect([...container.querySelectorAll("button")].find(b => b.textContent === "Merge accounts")?.disabled).toBe(true);
  await click("Keep accounts separate");
  expect(container.textContent).toContain("January CSV");
  expect(container.textContent).toContain("February CSV");
  expect(container.textContent).not.toContain("Shared source ID");
  expect(write).not.toHaveBeenCalled();
});

test("RMDs withhold the plan and owner balance until the custodian amount is entered", async () => {
  const year = new Date().getFullYear();
  const account: Tracker["accounts"][number] = {
    account_id: 9, name: "Second 401(k)", institution: null, owner: "owner",
    prior_year_end: "125000.00", required: "5000.00", required_source: "From your custodian",
    taken: null, taken_source: "From transfers", remaining: null,
    entered: { required: "5000.00", taken: null },
    rollover_warning: "Equal-amount transfers make rollover matches ambiguous for this account.",
  };
  const fixture: Tracker = {
    year, as_of: `${year}-06-03`, notes: [],
    accounts: [account],
    people: [{ id: "owner", name: "Owner", birth_year: 1950, age: year - 1950, rmd_age: 72, first_year: 2022,
      required: "5000.00", taken: null, remaining: null, deadline: `${year}-12-31`, note: "Due by year end." }],
  };
  const save = vi.fn((_args: unknown) => ({
    ...fixture,
    accounts: [{ ...account, taken: "0.00", remaining: "5000.00", rollover_warning: null, entered: { ...account.entered, taken: "0.00" } }],
    people: [{ ...fixture.people[0], taken: "0.00", remaining: "5000.00" }],
  }));
  mockIPC((command, args) => {
    if (command === "rmd_tracker") return fixture;
    if (command === "save_rmd_figures") return save(args);
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<RmdTracker />));
  const plan = container.querySelector("tbody tr")!;
  expect(plan.textContent).toContain("rollover matches ambiguous");
  expect(plan.children[4].textContent).toBe("Needs review");
  expect(container.textContent).toContain("Amount left pending rollover review");
  await commit(field("Taken from Second 401(k)"), "0.00");
  expect(save).toHaveBeenCalledWith({ year, accountId: 9, figures: { required: "5000.00", taken: "0.00" } });
  expect(plan.children[4].textContent).toBe("$5,000.00");
  expect(container.textContent).not.toContain("Needs review");
});

test("the pending final save uses takeover only when the owner chooses it", async () => {
  const status: SessionStatus = {
    exists: true, unlocked: false, reason: "stop-sharing", idle_seconds: 1200,
    sharing: {
      folder: "Synthetic share", name: "Owner", computer: "FIRST-PC", mode: "locked", read_only_from: null,
      holder: { name: "Other", computer: "SECOND-PC", session: "other", app_version: "fixture", since: "2025-01-01", heartbeat: 0 },
      holder_stale: true, last_saved: null, reachable: true, saving: false, stop_pending: true, notice: null, update: false,
    },
  };
  const opened = { ...status, unlocked: true, sharing: { ...status.sharing, mode: "local", folder: null, stop_pending: false } };
  const onUnlocked = vi.fn();
  const unlock = vi.fn(({ mode }: { mode: string | null }) => {
    if (mode === "take-over") return opened;
    throw "Other still holds the synthetic vault.";
  });
  mockIPC((command, args) => {
    if (command === "vault_status") return status;
    if (command === "unlock_vault") return unlock(args as { mode: string | null });
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Unlock status={status} onUnlocked={onUnlocked} />));
  expect(container.textContent).toContain("Choose Take over to resume it");
  const passphrase = container.querySelector<HTMLInputElement>('input[type="password"]')!;
  await commit(passphrase, "synthetic passphrase");
  await click("Unlock");
  expect(onUnlocked).not.toHaveBeenCalled();
  await commit(passphrase, "synthetic passphrase");
  await click("Take over");
  expect(unlock.mock.calls).toEqual([null, "take-over"].map(mode => [{ passphrase: "synthetic passphrase", mode }]));
  expect(onUnlocked).toHaveBeenCalledExactlyOnceWith(opened);
});

test("Settings keeps each opening cutoff when retrying a legacy backup restore", async () => {
  const backup = { id: "fixture", kind: "set-aside", created: "2025-01-01", bytes: 2048 };
  const openings = [
    { account_id: 7, opening_date: "2024-12-31", next_day: "2025-01-01", message: "Choose the checking opening." },
    { account_id: 8, opening_date: "2024-11-30", next_day: "2024-12-01", message: "Choose the savings opening." },
  ];
  const restore = vi.fn((_args: unknown) => {
    const opening = openings[restore.mock.calls.length - 1];
    throw opening ?? "The final staged check reached the fixture.";
  });
  mockIPC((command, args) => {
    if (command === "list_backups") return [backup];
    if (command === "restore_backup") return restore(args);
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Settings />));
  await click("Backups");
  await click("Restore…");
  await commit(container.querySelector<HTMLInputElement>('input[type="password"]')!, "synthetic passphrase");
  const replace = "Replace my data with this backup";
  await click(replace);
  for (const [index, opening] of openings.entries()) {
    expect(container.textContent).toContain(opening.message);
    const select = container.querySelector("select")!;
    expect([...select.options].map(o => o.value)).toEqual(["", opening.opening_date, opening.next_day]);
    expect([...container.querySelectorAll("button")].find(b => b.textContent === replace)?.disabled).toBe(true);
    await act(async () => { select.value = select.options[index + 1].value; select.dispatchEvent(new Event("change", { bubbles: true })); });
    await click(replace);
  }
  const first = { account_id: 7, opening_date: "2024-12-31", first_retained: "2024-12-31" };
  const second = { account_id: 8, opening_date: "2024-11-30", first_retained: "2024-12-01" };
  expect(restore.mock.calls).toEqual([[], [first], [first, second]].map(trimCutoffs => [
    { id: backup.id, passphrase: "synthetic passphrase", trimCutoffs },
  ]));
  expect(container.textContent).toContain("The final staged check reached the fixture.");
});

test("January leaves a loss-dependent target blank until the owner chooses an amount", async () => {
  const review: Omit<Review, "year"> = {
    plan_name: "Fixture", months: 12, spending: [], income: { label: "Income", actual: "0", plan: null },
    return_percent: null, plan_return_percent: null,
    guardrails: {
      portfolio: "950000.00", last_budget: "40000.00", inflated: "41000.00", rate: null, start_rate: 4,
      band_percent: 20, adjust_percent: 10, floor: null, ceiling: null, steps: [], suggested: null,
      verdict: "The Decum suggestion is waiting for the investment return.",
    },
    suggested_everyday_monthly: "3000.00", suggested_big_ticket_yearly: null, saved: null,
    income_monthly: null, plan_decum: null, so_far: null, notes: [],
  };
  const save = vi.fn(({ year }: { year: number }) => ({ ...review, year }));
  mockIPC((command, args) => {
    if (command === "january_review") return { ...review, year: (args as { year: number }).year };
    if (command === "decum_limits") return { floor: null, ceiling: null };
    if (command === "save_review_targets") return save(args as { year: number });
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<JanuaryReview />));
  const decum = [...container.querySelectorAll<HTMLInputElement>("input")].find(input => input.closest("label")?.textContent?.includes("Decum budget for the year"))!;
  const saveTarget = [...container.querySelectorAll("button")].find(b => /^Save \d+$/.test(b.textContent ?? ""))!;
  expect(container.textContent).toContain("Awaiting return");
  expect(decum.closest("label")?.textContent).toContain("The loss-year rule needs the investment return");
  expect(decum.value).toBe("");
  expect(saveTarget.disabled).toBe(true);
  await click(saveTarget.textContent!);
  expect(save).not.toHaveBeenCalled();
  await commit(decum, "40000.00");
  await click(saveTarget.textContent!);
  expect(save).toHaveBeenCalledExactlyOnceWith({
    year: Number(saveTarget.textContent!.substring(5)), everydayMonthly: "3000.00", bigTicketYearly: "40000.00",
  });
});

test("Settings keeps showing the shared folder until the final save succeeds", async () => {
  let status: SessionStatus = {
    exists: true, unlocked: true, reason: "unlocked", idle_seconds: 1200,
    sharing: {
      folder: "Synthetic shared folder", name: "Owner", computer: "PC", mode: "checked-out",
      read_only_from: null, holder: null, holder_stale: false, last_saved: null, reachable: true,
      saving: false, stop_pending: true, notice: null, update: false,
    },
  };
  const pending = Promise.withResolvers<SessionStatus>();
  const stop = vi.fn(() => pending.promise);
  mockIPC((command) => {
    if (command === "vault_status") return status;
    if (command === "stop_sharing") return stop();
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Settings />));
  await click("Shared vault");
  expect(container.textContent).toContain("The final shared save is pending");
  await click("Stop sharing on this computer…");
  await click("Stop sharing");
  expect(stop).toHaveBeenCalledOnce();
  expect(container.textContent).toContain("Saving final copy…");
  expect(container.textContent).toContain("Synthetic shared folder");
  expect(container.textContent).not.toContain("Move my vault to this folder");
  await act(async () => {
    status = { ...status, sharing: { ...status.sharing, folder: null, mode: "local", stop_pending: false } };
    pending.resolve(status);
  });
  expect(container.textContent).not.toContain("Synthetic shared folder");
  expect(container.textContent).toContain("Move my vault to this folder");
});

test("Settings hides shared-vault changes in the demo", async () => {
  const status: SessionStatus = {
    exists: true, unlocked: true, reason: "unlocked", idle_seconds: 1200, demo: true,
    sharing: {
      folder: null, name: "Owner", computer: "PC", mode: "local",
      read_only_from: null, holder: null, holder_stale: false, last_saved: null, reachable: true,
      saving: false, stop_pending: false, notice: null, update: false,
    },
  };
  mockIPC((command) => {
    if (command === "vault_status") return status;
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Settings />));
  await click("Shared vault");
  expect(container.textContent).toContain("can't be changed in the demo");
  expect(container.textContent).not.toContain("Move my vault to this folder");
  expect(container.querySelector("form")).toBeNull();
});

test.each([null, "2025-01-01"])("Investments confirms legacy history with cutoff %s and refreshes returns", async firstRetained => {
  const returns = { start: null, since_start: null, one_month: null, three_months: null };
  const warning = "Review the investment transfers from before the upgrade.";
  const report: PerformanceReport = {
    household: returns, accounts: [], history: [], uncategorized: 0, legacy_trim_warning: warning,
  };
  const save = vi.fn((_args: unknown) => null);
  mockIPC((command, args) => {
    if (command === "confirm_legacy_return_history") return save(args);
    if (command === "investments") return { holdings: [] };
    if (command === "performance") return save.mock.calls.length ? { ...report, legacy_trim_warning: null } : report;
    return null;
  });
  await act(async () => root.render(<Investments />));
  expect(container.textContent).toContain(warning);
  const useDate = [...container.querySelectorAll("button")].find(b => b.textContent === "Use cutoff")!;
  expect(useDate.disabled).toBe(true);
  expect(save).not.toHaveBeenCalled();
  if (firstRetained) {
    await commit(container.querySelector<HTMLInputElement>('input[type="date"]')!, firstRetained);
    await click("Use cutoff");
  } else {
    await click("Confirm complete history");
  }
  expect(save).toHaveBeenCalledExactlyOnceWith({ firstRetained });
  expect(container.textContent).not.toContain(warning);
});

test("Fidelity preview identifies the symbols that have partial cost basis", async () => {
  const preview: BasisPreview = { downloaded: null, accounts: [
    { account_number: "0001", account_name: "Brokerage", positions: 2, with_basis: 1, partial_symbols: ["VTI"], suggested_account_id: null },
  ] };
  mockIPC(command => {
    if (command === "investments") return { holdings: [] };
    if (command === "accounts") return [];
    if (command === "cost_basis_preview") return preview;
    return null;
  });
  await act(async () => root.render(<Investments />));
  await click("Add cost basis");
  const pick = container.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(pick, "files", { value: [{ name: "positions.csv", text: async () => "synthetic rows" }] });
  await act(async () => pick.dispatchEvent(new Event("change", { bubbles: true })));
  expect(container.textContent).toMatch(/VTI.*incomplete cost basis/i);
});

test("manual holdings can be saved only after entering a valid row", async () => {
  const save = vi.fn((_args: unknown) => null);
  mockIPC((command, args) => {
    switch (command) {
      case "accounts": return [{ id: 7, name: "Brokerage", kind: "brokerage" }];
      case "investments": return { holdings: [] };
      case "allocation":
      case "performance": return null;
      case "set_holdings": return save(args);
      default: throw new Error(`Unexpected command ${command}`);
    }
  });
  await act(async () => root.render(<Investments />));
  await click("Enter holdings");
  const button = [...container.querySelectorAll("button")].find(b => b.textContent === "Save holdings")!;
  expect(button.disabled).toBe(true);
  await click("Save holdings");
  await commit(field("symbol 1"), " VTI ");
  await commit(field("value 1"), "unknown");
  expect(button.disabled).toBe(true);
  expect(save).not.toHaveBeenCalled();

  await commit(field("value 1"), "0");
  expect(button.disabled).toBe(false);
  await click("Save holdings");
  expect(save).toHaveBeenCalledExactlyOnceWith({
    accountId: 7, asOf: expect.stringMatching(/^\d{4}-\d{2}-\d{2}$/),
    rows: [{ symbol: "VTI", quantity: "0", value: "0.00", cost_basis: null }],
  });
});

test("saving holdings validates every started row and ignores a fully blank row", async () => {
  const save = vi.fn((_args: unknown) => null);
  mockIPC((command, args) => {
    if (command === "set_holdings") return save(args);
    if (command === "accounts") return [{ id: 4, name: "Brokerage", kind: "brokerage" }];
    if (command === "investments") return { holdings: [] };
    return null;
  });
  await act(async () => root.render(<Investments />));
  await click("Enter holdings");
  await commit(field("symbol 1"), "VTI");
  await commit(field("value 1"), "100");
  await click("Add row");
  const button = [...container.querySelectorAll("button")].find(b => b.textContent === "Save holdings")!;
  expect(button.disabled).toBe(false);
  await commit(field("quantity 2"), "2");
  expect(button.disabled).toBe(true);
  await commit(field("value 2"), "900");
  expect(button.disabled).toBe(true);
  await click("Save holdings");
  await commit(field("symbol 2"), "BND");
  await commit(field("value 2"), "unknown");
  expect(button.disabled).toBe(true);
  await commit(field("value 2"), "900");
  await commit(field("cost_basis 2"), "unknown");
  expect(button.disabled).toBe(true);
  await click("Save holdings");
  expect(save).not.toHaveBeenCalled();

  await commit(field("cost_basis 2"), "800");
  await click("Add row");
  await commit(field("symbol 3"), "  ");
  await click("Save holdings");
  expect(save).toHaveBeenCalledExactlyOnceWith({
    accountId: 4, asOf: expect.any(String), rows: [
      { symbol: "VTI", quantity: "0", value: "100.00", cost_basis: null },
      { symbol: "BND", quantity: "2", value: "900.00", cost_basis: "800.00" },
    ],
  });
});

test("each same-name brokerage shows and saves the basis for its own VTI", async () => {
  localStorage.setItem("aureum-tab:investments", "holdings");
  const accounts = [
    { id: 11, tax: "taxable", asOf: "2026-01-31", shares: "2", basis: "75.00" },
    { id: 22, tax: "roth", asOf: "2026-02-28", shares: "5", basis: "90.00" },
  ];
  const basis = vi.fn((_args: unknown) => null);
  mockIPC((command, args) => {
    if (command === "set_cost_basis") return basis(args);
    if (command === "allocation") return { rows: [], unclassified: [] };
    if (command === "performance") return null;
    if (command === "investments") return {
      total_value: "200.00", known_cost_basis: "0.00", known_gain: "0.00", holdings_without_basis: 2,
      holdings: accounts.map(a => ({
        account_id: a.id, account: "Brokerage", tax_treatment: a.tax, as_of: a.asOf,
        symbol: "VTI", security_id: "VTI", name: null, quantity: a.shares, price: null,
        value: "100.00", cost_basis: null, gain: null, basis_from: null,
      })),
    };
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Investments />));
  const tabs = [...container.querySelectorAll<HTMLButtonElement>('[role="tab"]')].filter(t => t.textContent?.includes("Brokerage"));
  expect(tabs).toHaveLength(2);
  for (const account of accounts) {
    const tab = tabs.find(t => t.textContent?.includes(`#${account.id}`))!;
    await act(async () => tab.click());
    expect(tab.getAttribute("aria-selected")).toBe("true");
    const panel = container.querySelector('[role="tabpanel"] [role="tabpanel"]')!;
    expect(panel.textContent).toContain(account.tax);
    expect(panel.textContent).toContain(account.asOf);
    expect(panel.querySelectorAll("tbody tr")).toHaveLength(1);
    await click("Add", panel);
    const input = panel.querySelector("input")!;
    expect(input.getAttribute("aria-label")).toContain(`#${account.id}`);
    expect(input.value).toBe("");
    await commit(input, account.basis);
    await click("Save", panel);
    expect(basis).toHaveBeenLastCalledWith({
      accountId: account.id, symbol: "VTI", quantity: account.shares, costBasis: account.basis,
    });
  }
  expect(basis).toHaveBeenCalledTimes(2);
});

test("Investments displays a changed-share estimate and saves an independently entered total", async () => {
  localStorage.setItem("aureum-tab:investments", "holdings");
  const save = vi.fn((_args: unknown) => null);
  mockIPC((command, args) => {
    if (command === "set_cost_basis") return save(args);
    if (command === "allocation") return { rows: [], unclassified: [] };
    if (command === "performance") return null;
    if (command === "investments") {
      const confirmed = save.mock.calls.length > 0;
      return {
        total_value: "100000.00", known_cost_basis: confirmed ? "50000.00" : "0.00",
        known_gain: confirmed ? "50000.00" : "0.00", holdings_without_basis: confirmed ? 0 : 1,
        basis_estimates: confirmed ? [] : [
          { account_id: 11, symbol: "FUND", cost_basis: "100000.00", from: "Fidelity download, 2025-01-01" },
        ],
        holdings: [{
          account_id: 11, account: "Brokerage", tax_treatment: "taxable", as_of: "2025-02-01",
          symbol: "FUND", security_id: "FUND", name: null, quantity: "200", price: null,
          value: "100000.00", cost_basis: confirmed ? "50000.00" : null,
          gain: confirmed ? "50000.00" : null, basis_from: confirmed ? "Entered by you" : null,
        }],
      };
    }
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Investments />));
  const row = container.querySelector("tbody tr")!;
  expect(row.children[4].textContent).toContain("Estimated basis");
  expect(row.children[4].textContent).toContain("$100,000.00");
  expect(row.children[5].textContent).toBe("—");
  await click("Confirm basis");
  const input = field("Cost basis for FUND in Brokerage (#11)");
  expect(input.value).toBe("");
  await commit(input, "50000");
  await click("Save", row);
  expect(save).toHaveBeenCalledExactlyOnceWith({ accountId: 11, symbol: "FUND", quantity: "200", costBasis: "50000.00" });
  expect(row.children[4].textContent).not.toContain("Estimated");
  expect(row.children[5].textContent).toBe("$50,000.00");
  await click("Edit basis", row);
  expect(field("Cost basis for FUND in Brokerage (#11)").value).toBe("$50,000.00");
});

test("Investments shows the valuation dates when cash cannot be inferred", async () => {
  const warning = "Brokerage (#11) has holdings dated 2026-01-31 and a balance dated 2026-07-31. Cash was not inferred.";
  mockIPC(command => command === "investments" ? { holdings: [], valuation_warnings: [warning] } : null);
  await act(async () => root.render(<Investments />));
  expect(container.textContent).toContain(warning);
});

test("a liquidated portfolio still shows its recorded returns", async () => {
  const returns = { start: "2026-01-31", since_start: "2.00", one_month: null, three_months: null };
  mockIPC(command => {
    if (command === "investments") return { holdings: [], total_value: "0.00" };
    if (command === "performance") return {
      history: [{ date: "2026-01-31", value: "100.00" }], household: returns, uncategorized: 0,
      accounts: [{ account_id: 11, name: "Closed brokerage", value: "0.00", returns }],
    };
    return null;
  });
  await act(async () => root.render(<Investments />));
  expect(container.textContent).toContain("No current holdings");
  expect(container.textContent).toContain("Closed brokerage");
  expect(container.textContent).toContain("+2.00%");
});

test("history cleanup previews and applies balance-only deletions", async () => {
  const trim = vi.fn((_args: unknown) => ({ transactions: 0, balances: 2, accounts: [], preview: "checked-rows" }));
  mockIPC((command, args) => {
    if (command === "trim_history") return trim(args);
    if (command === "simplefin_status") return { connected: false, last_sync_at: null };
    return [];
  });
  await act(async () => root.render(<Import />));
  await click("Older history and cleanup");
  expect(trim).not.toHaveBeenCalled();
  await click("Check");
  expect(trim).toHaveBeenCalledExactlyOnceWith({ before: "2025-01-01", apply: false });
  expect(container.textContent).toContain("2 balances would be removed");
  await click("Remove history");
  expect(trim).toHaveBeenLastCalledWith({ before: "2025-01-01", apply: true, preview: "checked-rows" });
  expect(container.textContent).toContain("Removed 0 transactions and 2 balances");
});

test.each(["Empower transactions download", "Balance history file"])(
  "importing %s clears the trim preview while keeping its cutoff",
  async label => {
    const trim = vi.fn(() => ({ transactions: 1, balances: 0, accounts: [], preview: "checked-rows" }));
    const imported = vi.fn();
    mockIPC((command, args) => {
      switch (command) {
        case "trim_history": return trim();
        case "simplefin_status": return { connected: false, last_sync_at: null };
        case "empower_history_plan": return [{ empower_name: "Checking", rows: 2,
          first: "2024-01-01", last: "2024-01-02", account_id: null, kind: "checking", new_rows: 2, include: true }];
        case "import_empower_history":
          imported(args);
          return { import_id: 1, added: 2, updated: 0, skipped: 0, new_accounts: [], warnings: [] };
        case "import_balance_history":
          imported(args);
          return { added: 2, kept: 0, unknown_accounts: [] };
        default: return [];
      }
    });
    await act(async () => root.render(<Import />));
    await click("Older history and cleanup");
    const cutoff = container.querySelector<HTMLInputElement>("input[type=date]")!;
    const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    await act(async () => {
      setValue.call(cutoff, "2025-04-01");
      cutoff.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await click("Check");
    const remove = () => [...container.querySelectorAll("button")].find(b => b.textContent === "Remove history");
    expect(remove()).toBeDefined();

    const file = field(label);
    Object.defineProperty(file, "files", { value: [{ name: "sample.csv", text: async () => "synthetic" }] });
    await act(async () => {
      file.dispatchEvent(new Event("change", { bubbles: true }));
    });
    if (label === "Empower transactions download") await click("Import 1 accounts");
    expect(imported).toHaveBeenCalledTimes(1);
    expect(remove()).toBeUndefined();
    expect(cutoff.value).toBe("2025-04-01");
    await click("Check");
    expect(remove()).toBeDefined();
  },
);

const zero = "0.00";
const money = { currency: "USD" as const, amount: zero, cents: "0" };
const taxYear: TaxYear = {
  year: 2026, as_of: "2026-11-01", plan_name: "Sample", lines: [], notes: [],
  income: { social_security: zero, ordinary: zero, qualified_dividends: zero, capital_gains: zero },
  outcome: {
    agi: zero, taxable_social_security: zero, taxable_income: zero, federal_tax: zero,
    state_tax: zero, total_tax: zero, ordinary_rate: 0, gain_rate: 0, irmaa_tier: 0, irmaa_yearly: zero,
  },
  headroom: {
    bracket_percent: 10, next_bracket_percent: 12, conversion_to_bracket_top: zero,
    conversion_to_next_irmaa: null, conversion_to_senior_phaseout: null,
    gains_at_zero: zero, gains_to_twenty: zero, gains_to_next_irmaa: null, gains_to_surtax: zero,
  },
  choices: [], recommended: null, recommendation: "", focus: null, taxable_symbols: [], schedule: [],
  federal_payments: {
    tax: money, withholding: money, estimates_paid: money, balance: money, required_annual_payment: money,
    safe_harbor: "", january_payment: money, balance_after_january: money, notes: [],
  },
  virginia_payments: null, settings: { overrides: {}, payments: { federal_withholding: "42.00" } },
};

async function renderTaxYear(save: (settings: TaxYearSettings) => TaxYear | Promise<TaxYear>) {
  mockIPC((command, args) => {
    if (command === "tax_year") return taxYear;
    if (command === "save_tax_year_settings") return save((args as { settings: TaxYearSettings }).settings);
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<ThisYear />));
  const payments = [...container.querySelectorAll<HTMLButtonElement>("[role=tab]")].find(b => b.textContent === "Payments")!;
  await act(async () => payments.click());
}

test("Tax Year rejects negative federal withholding without saving and accepts zero or blank", async () => {
  const save = vi.fn((settings: TaxYearSettings) => ({ ...taxYear, settings }));
  await renderTaxYear(save);

  const withholding = field("Federal tax withheld");
  await commit(withholding, "-0.01");
  expect(save).not.toHaveBeenCalled();
  expectDraft(withholding, "-0.01", /zero or a positive dollar amount/);

  await commit(withholding, "0");
  expect(save).toHaveBeenLastCalledWith({ ...taxYear.settings, payments: { federal_withholding: zero } });
  expect(withholding.value).toBe(zero);
  expect(withholding.hasAttribute("aria-invalid")).toBe(false);
  await commit(withholding, "");
  expect(save).toHaveBeenLastCalledWith({ ...taxYear.settings, payments: { federal_withholding: null } });
});

test.each(["(-0.01)", "12$34"])("Tax Year keeps malformed withholding %s visible without saving", async (text) => {
  const save = vi.fn((settings: TaxYearSettings) => ({ ...taxYear, settings }));
  await renderTaxYear(save);

  const withholding = field("Federal tax withheld");
  await commit(withholding, text);
  expect(save).not.toHaveBeenCalled();
  expectDraft(withholding, text, /dollar amount/);
});

test("Tax Year keeps a rejected draft editable and clears the error after retrying", async () => {
  const { promise, reject } = Promise.withResolvers<TaxYear>();
  const message = "Temporary vault write error.";
  const save = vi.fn((settings: TaxYearSettings): TaxYear | Promise<TaxYear> => ({ ...taxYear, settings }))
    .mockReturnValueOnce(promise);
  await renderTaxYear(save);

  const withholding = field("Federal tax withheld");
  await commit(withholding, "48.5");
  expect(save).toHaveBeenCalledWith({ ...taxYear.settings, payments: { federal_withholding: "48.50" } });
  expect(withholding.readOnly).toBe(true);

  await act(async () => reject(message));
  expect(field("Federal tax withheld")).toBe(withholding);
  expect(withholding.readOnly).toBe(false);
  expect(withholding.disabled).toBe(false);
  expectDraft(withholding, "48.5", /Temporary vault write error/);

  await commit(withholding, "49.5");
  expect(save).toHaveBeenCalledTimes(2);
  expect(save).toHaveBeenLastCalledWith({ ...taxYear.settings, payments: { federal_withholding: "49.50" } });
  expect(withholding.value).toBe("49.50");
  expect(withholding.hasAttribute("aria-invalid")).toBe(false);
  expect(withholding.hasAttribute("aria-describedby")).toBe(false);
  expect(container.textContent).not.toContain(message);
});

test("Tax Packet blocks negative withholding and accepts zero alongside signed gains", async () => {
  const packet: Omit<Packet, "year"> = {
    as_of: "2026-11-01", complete: false, plan_name: "Sample", income: [],
    payments: [{ label: "Federal tax withheld", amount: "42.00", source: "As you entered it" }],
    spending: [], agency_payments: [], forms: [], missing: ["Enter figures from your forms."], notes: [],
  };
  const save = vi.fn(({ year }: { year: number; figures: PacketFigures }) => ({ ...packet, year }));
  mockIPC((command, args) => {
    if (command === "tax_packet") return { ...packet, year: (args as { year: number }).year };
    if (command === "save_tax_packet_figures") return save(args as Parameters<typeof save>[0]);
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<TaxPacket />));

  const withholding = field("Federal tax withheld");
  const saveButton = container.querySelector<HTMLButtonElement>("details button")!;
  await commit(withholding, "-0.01");
  await act(async () => saveButton.click());
  expect(save).not.toHaveBeenCalled();
  expect(saveButton.disabled).toBe(true);
  expectDraft(withholding, "-0.01", /zero or a positive dollar amount/);

  await commit(field("Long-term capital gains (net; negative for a loss)"), "($12.34)");
  await commit(field("Short-term capital gains (net)"), "-$0.50");
  await commit(withholding, "0");
  expect(withholding.hasAttribute("aria-invalid")).toBe(false);
  expect(withholding.hasAttribute("aria-describedby")).toBe(false);
  expect(saveButton.disabled).toBe(false);
  await act(async () => saveButton.click());
  expect(save).toHaveBeenLastCalledWith({
    year: expect.any(Number),
    figures: {
      realized_gains: "-12.34", short_term_gains: "-0.50", federal_withholding: "0.00",
      federal_estimates_paid: null, virginia_withholding: null, virginia_estimates_paid: null,
    },
  });
});

const plan: Plan = {
  name: "Sample plan", dollars_year: 2026, first_year: 2027, years: 30,
  people: [], accounts: [], income: [], monthly_spending: "100.00",
  assumptions: {
    inflation_percent: 2, stocks_return_percent: 7, bonds_return_percent: 4, cash_return_percent: 1,
    stocks_volatility_percent: 15, bonds_volatility_percent: 6, stocks_bonds_correlation: 0,
  },
  withdrawal_order: [], state: null, filing_status: null, survivor_spending_percent: 80,
  two_budgets: {
    everyday_monthly: "100.00", decum_rate_percent: 4,
    projects: [
      { year: 2028, name: "Sample project", amount: "100.00" },
      { year: 2028, name: "Sample project", amount: "100.00" },
    ],
  },
  roth_conversions: [{ year: 2027, amount: "100.00" }, { year: 2028, amount: "100.00" }],
};

async function renderRetirement() {
  mockIPC(command => {
    switch (command) {
      case "retirement_plans": return [{ id: 1, plan, updated_at: "2026-11-01", active: true }];
      case "decumulation_cockpit": throw new Error("A plan has one or two people.");
      case "retirement_template": return { plan: { ...plan, name: "New sample plan" }, notes: [] };
      case "accounts": return [];
      case "plan_decum": return [[], []];
      case "household": return { people: [], filing_status: "single", state: null };
      case "tier_report": return { months: [] };
      default: throw new Error(`Unexpected command ${command}`);
    }
  });
  await act(async () => root.render(<Retirement />));
  await click("Plans");
}

test.each([
  { tab: "Spending", selector: 'input[aria-label="Project cost"]', add: "Add a planned project" },
  { tab: "Roth conversions", selector: 'input[aria-label^="Conversion in "]', add: "Add a conversion year" },
])("$tab keeps rejected drafts with their own row when removing an item", async ({ tab, selector, add }) => {
  await renderRetirement();
  await click("Open");
  await click(tab);
  const inputs = () => [...container.querySelectorAll<HTMLInputElement>(selector)];
  const [first, second] = inputs();
  await commit(first, "bad amount");
  expectDraft(first, "bad amount", /dollar amount/);
  await click("Remove", first.closest("tr")!);
  expect(inputs()).toHaveLength(1);
  expect(inputs()[0]).toBe(second);
  expect(second.value).toBe("100.00");
  expect(second.hasAttribute("aria-invalid")).toBe(false);

  await click(add);
  const added = inputs()[1];
  await commit(added, "keep this draft");
  await click("Remove", second.closest("tr")!);
  expect(inputs()).toEqual([added]);
  expectDraft(added, "keep this draft", /dollar amount/);
});

test("opening or replacing a plan starts with clean fields even when the values match", async () => {
  await renderRetirement();
  await click("Open");
  await commit(field("Years"), "80");
  expectDraft(field("Years"), "80", /Enter a number from 1 to 60/);

  await click("Plans");
  await click("Copy");
  expect(field("Plan name").value).toBe("Sample plan (copy)");
  expect(field("Years").value).toBe("30");
  expect(field("Years").hasAttribute("aria-invalid")).toBe(false);

  await commit(field("Years"), "90");
  expectDraft(field("Years"), "90", /Enter a number from 1 to 60/);
  await click("New plan from my data");
  expect(field("Plan name").value).toBe("New sample plan");
  expect(field("Years").value).toBe("30");
  expect(field("Years").hasAttribute("aria-invalid")).toBe(false);
  expect(field("Years").hasAttribute("aria-describedby")).toBe(false);
});
