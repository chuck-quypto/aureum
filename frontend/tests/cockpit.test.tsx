// @vitest-environment jsdom
import { Blob as NodeBlob } from "node:buffer";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { CashFlowCalendarReport, CashFlowCalendarRequest, CheckInPacket, CheckInSnapshotDiff, LegacyHeirReport, LegacyHeirRequest, RmdScheduleReport, RmdScheduleRequest, SurvivorPenaltyReport, SurvivorPenaltyRequest } from "../src/api";
import type { ClaimingRequest, ClaimingStrategySummary, CockpitOverrides, CockpitReport, DrawdownOptionSummary, DrawdownStrategyReport, DrawdownStrategyRequest, HealthcareReport, HealthcareRequest, Plan, PlanRecord, RebalanceRefillReport, RothLadderReport, RothLadderRequest, SocialSecurityClaimingReport, StressRequest, StressTestReport } from "../src/api";
import { Cockpit } from "../src/pages/cockpit";
import { formatUsd } from "../src/money";
import { Retirement } from "../src/pages/retirement";

const record: PlanRecord = {
  id: 1, active: true, updated_at: "2026-11-23",
  plan: {
    name: "Sample plan", dollars_year: 2026, first_year: 2027, years: 25,
    people: [{ id: "a", name: "A", birth_year: 1958 }],
    accounts: [{ account_id: 1, name: "Checking", owner: "a", bucket: "cash", stocks_percent: 0 }],
    income: [], monthly_spending: "3500.00", withdrawal_order: ["cash", "taxable", "traditional", "hsa", "roth"],
    assumptions: {
      inflation_percent: 2, stocks_return_percent: 7, bonds_return_percent: 4, cash_return_percent: 1,
      stocks_volatility_percent: 15, bonds_volatility_percent: 6, stocks_bonds_correlation: 0,
    },
    roth_conversions: [], state: null, filing_status: "single", survivor_spending_percent: 80,
  },
};

function forecast(overrides: CockpitOverrides): CockpitReport {
  const changed = overrides.spending_delta_percent !== 0;
  const monthly = changed ? "3850.00" : "3500.00";
  const annual = changed ? "46200.00" : "42000.00";
  return {
    paycheck: { year: 2027, upcoming_year: 2027, lines: [
      { id: "cash", label: "Cash", group: "withdrawal", annual, monthly },
      { id: "net_spendable", label: "Net spendable", group: "total", annual, monthly },
      { id: "target", label: "Spending target", group: "total", annual, monthly },
      { id: "difference", label: "Surplus or shortfall", group: "total", annual: "0.00", monthly: "0.00" },
    ], accounts: [{ account_id: 1, name: "Checking", bucket: "cash", rmd: "0.00", withdrawal: annual }] },
    tax_window: {
      joint: false, bracket_percent: 22, ordinary_taxable: "95000.00", bracket_floor: "50400.00",
      bracket_ceiling: "105700.00", bracket_room: "10700.00", magi: "108000.00", premium_year: 2029,
      irmaa_table_year: 2026, irmaa_applies: true, irmaa_tier: 0, irmaa_floor: "0.00",
      next_irmaa_cliff: "109000.01", irmaa_distance: "1000.01", roth_conversion_headroom: "1000.00",
    },
    horizon: { last_year: 2051, ending_balance: "450000.00", depleted_year: null, shortfall_year: null,
      unshocked_ending_balance: "450000.00", unshocked_depleted_year: null },
    withdrawal_rate_percent: 3.4, effective_tax_rate_percent: 12, what_if_active: changed,
    conversion_requested: "0.00", conversion_projected: "0.00",
    guardrails: [
      { id: "spending", title: "Spending rate", status: changed ? "action" : "ok", summary: "Portfolio draw versus the screen.", metric: "3.4%" },
      { id: "cash", title: "Cash reserve runway", status: "watch", summary: "Cash covers eight months.", metric: "8.0 months" },
    ],
  };
}

function ladderForecast(request: RothLadderRequest = {
  start_year: 2027, end_year: 2030, strategy: { mode: "fill_bracket", target_bracket_percent: 22, respect_irmaa_cliff: true },
}): RothLadderReport {
  return {
    request, bracket_rates: [10, 12, 22, 24, 32, 35, 37], total_converted: "40000.00",
    baseline: {
      lifetime_tax: "100000.00", lifetime_irmaa: "9000.00", cumulative_rmd: "250000.00",
      peak_rmd: "20000.00", ending_net_worth: "450000.00", ending_roth_share_percent: 15,
    },
    ladder: {
      lifetime_tax: "95500.00", lifetime_irmaa: "9800.00", cumulative_rmd: "225000.00",
      peak_rmd: "17000.00", ending_net_worth: "453000.00", ending_roth_share_percent: 35,
    },
    lifetime_tax_delta: "-4500.00", lifetime_irmaa_delta: "800.00",
    cumulative_rmd_delta: "-25000.00", peak_rmd_delta: "-3000.00", ending_net_worth_delta: "3000.00",
    uses_projected_roth_account: false,
    years: [{
      year: 2027, ages: [69], joint: false, planned_conversion: "10000.00", irmaa_premium_year: 2029,
      baseline: { marginal_federal_rate: 12, federal_headroom: "1200.00", irmaa_headroom: "12500.00" },
      ladder: { marginal_federal_rate: 22, federal_headroom: "10450.00", irmaa_headroom: "2500.00" },
      tax_delta: "2350.00", rmd_before: "0.00", rmd_after: "0.00",
    }],
  };
}

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date(2026, 10, 29));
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
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const button = (label: string) => [...container.querySelectorAll("button")].find(element => element.textContent?.trim() === label)!;
const click = async (label: string) => { await act(async () => button(label).click()); };
const spendingSlider = () => container.querySelector<HTMLInputElement>('input[aria-label="Monthly spending adjustment"]')!;
const update = async (value: string) => {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(spendingSlider(), value);
    spendingSlider().dispatchEvent(new Event("input", { bubbles: true }));
  });
};
const finishDebounce = async () => { await act(async () => { await vi.advanceTimersByTimeAsync(250); }); };

test("Retirement opens the paycheck cockpit with funding, tax headroom and labeled guardrails", async () => {
  mockIPC((command, args) => {
    switch (command) {
      case "retirement_plans": return [record];
      case "accounts": return [];
      case "plan_decum": return [[], []];
      case "decumulation_cockpit": return forecast((args as { overrides: CockpitOverrides }).overrides);
      case "roth_ladder_preview": return ladderForecast();
      default: throw new Error(`Unexpected command ${command}`);
    }
  });

  await act(async () => root.render(<Retirement />));
  expect(container.querySelector('[role="tab"][aria-selected="true"]')?.textContent).toBe("Paycheck & Guardrails");
  expect(container.textContent).toContain("$3,500.00");
  expect(container.textContent).toContain("$42,000.00");
  expect(container.textContent).toContain("Checking");
  expect(container.textContent).toContain("$1,000.01");
  expect(container.querySelector('[aria-label="Spending rate"]')?.textContent).toContain("OK");
  expect(container.querySelector('[aria-label="Cash reserve runway"]')?.textContent).toContain("Watch");
});

test("slider changes debounce, update the preview and reset without saving", async () => {
  const preview = vi.fn(forecast);
  const save = vi.fn();
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return preview((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    return save(command);
  });
  await act(async () => root.render(<Cockpit record={record} onApplied={() => {}} />));
  await update("5");
  await update("10");
  expect(preview).toHaveBeenCalledTimes(1);
  await finishDebounce();
  expect(preview).toHaveBeenCalledTimes(2);
  expect(preview).toHaveBeenLastCalledWith(expect.objectContaining({ spending_delta_percent: 10 }));
  expect(container.textContent).toContain("$3,850.00");
  expect(container.querySelector('[aria-label="Spending rate"]')?.textContent).toContain("Action");
  await click("Reset sliders");
  expect(spendingSlider().value).toBe("0");
  expect(container.textContent).toContain("$3,500.00");
  expect(save).not.toHaveBeenCalled();
});

test("saving a slider adjustment requires separate confirmation", async () => {
  const updated = { ...record.plan, monthly_spending: "3850.00" };
  const save = vi.fn(() => updated);
  const onApplied = vi.fn();
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "apply_decumulation_cockpit") return save(args);
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Cockpit record={record} onApplied={onApplied} />));
  await update("10");
  await finishDebounce();
  await click("Apply spending/conversion to saved plan");
  expect(save).not.toHaveBeenCalled();
  await click("Cancel");
  expect(save).not.toHaveBeenCalled();
  await click("Apply spending/conversion to saved plan");
  await click("Confirm save");
  expect(save).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ id: record.id,
    overrides: expect.objectContaining({ spending_delta_percent: 10 }) }));
  expect(onApplied).toHaveBeenCalledExactlyOnceWith(updated);
});

test("an in-flight what-if response cannot replace a reset preview", async () => {
  let finish: (report: CockpitReport) => void = () => {};
  mockIPC((command, args) => {
    if (command === "roth_ladder_preview") return ladderForecast();
    expect(command).toBe("decumulation_cockpit");
    const { overrides } = args as { overrides: CockpitOverrides };
    if (overrides.spending_delta_percent === 0) return forecast(overrides);
    return new Promise<CockpitReport>(resolve => { finish = resolve; });
  });
  await act(async () => root.render(<Cockpit record={record} onApplied={() => {}} />));
  await update("10");
  await finishDebounce();
  await click("Reset sliders");
  await act(async () => finish(forecast({ spending_delta_percent: 10, retirement_year_shift: 0,
    first_year_market_shock_percent: 0, extra_roth_conversion_cents: 0 })));
  expect(container.textContent).toContain("$3,500.00");
  expect(container.textContent).not.toContain("$3,850.00");
  expect(button("Apply spending/conversion to saved plan").disabled).toBe(true);
});

test("read-only mode keeps what-if previews working while disabling Apply with a hint", async () => {
  mockIPC((command, args) => {
    if (command === "roth_ladder_preview") return ladderForecast();
    expect(command).toBe("decumulation_cockpit");
    return forecast((args as { overrides: CockpitOverrides }).overrides);
  });
  await act(async () => root.render(<Cockpit record={record} readOnly onApplied={() => {}} />));
  await update("10");
  await finishDebounce();
  expect(container.textContent).toContain("$3,850.00");
  expect(button("Apply spending/conversion to saved plan").disabled).toBe(true);
  expect(container.textContent).toContain("read-only copy");
});

test("the Roth ladder shows plan comparisons and expandable yearly headroom", async () => {
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Cockpit record={record} onApplied={() => {}} />));
  const panel = container.querySelector('[aria-label="Roth Conversion Ladder & Tax Headroom"]')!;
  expect(panel.textContent).toContain("Lifetime income tax");
  expect(panel.textContent).toContain("$4,500.00 less");
  expect(panel.textContent).toContain("$800.00 more");
  expect(panel.textContent).toContain("Peak annual RMD");
  expect(panel.textContent).toContain("15.0%");
  expect(panel.textContent).toContain("35.0%");
  const details = panel.querySelector("details")!;
  expect(details.open).toBe(false);
  await act(async () => details.querySelector("summary")!.click());
  expect(details.open).toBe(true);
  const table = details.querySelector('table[aria-label="Annual Roth conversion and tax headroom"]')!;
  expect(table.textContent).toContain("Federal headroom");
  expect(table.textContent).toContain("IRMAA headroom");
  expect(table.textContent).toContain("12%");
  expect(table.textContent).toContain("22%");
  expect(table.textContent).toContain("$10,450.00");
  expect(table.textContent).toContain("$2,500.00");
  expect(table.textContent).toContain("2029");
});

test("changing ladder strategies previews exact amounts in a read-only vault without saving", async () => {
  const preview = vi.fn(ladderForecast);
  const save = vi.fn();
  const onApplied = vi.fn();
  const original = structuredClone(record.plan);
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return preview((args as { request?: RothLadderRequest }).request);
    return save(command);
  });
  await act(async () => root.render(<Cockpit record={record} readOnly onApplied={onApplied} />));

  const strategy = container.querySelector<HTMLSelectElement>('select[name="strategy"]')!;
  const choose = async (mode: string) => {
    await act(async () => {
      strategy.value = mode;
      strategy.dispatchEvent(new Event("change", { bubbles: true }));
    });
  };
  const type = async (name: string, value: string) => {
    await act(async () => {
      const field = container.querySelector<HTMLInputElement>(`input[name="${name}"]`)!;
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, value);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
  };
  const irmaaToggle = () => container.querySelector<HTMLInputElement>('input[name="respect_irmaa_cliff"]');
  expect(irmaaToggle()?.checked).toBe(true);
  await act(async () => irmaaToggle()!.click());
  await click("Preview ladder");
  expect(preview).toHaveBeenLastCalledWith(expect.objectContaining({
    strategy: { mode: "fill_bracket", target_bracket_percent: 22, respect_irmaa_cliff: false },
  }));
  await choose("stay_below_irmaa");
  expect(irmaaToggle()).toBeNull();
  await click("Preview ladder");
  expect(preview).toHaveBeenLastCalledWith(expect.objectContaining({ strategy: { mode: "stay_below_irmaa" } }));

  await choose("fixed_annual");
  await type("annual_cap", "75,000.25");
  await type("start_year", "2028");
  await type("end_year", "2032");
  await click("Preview ladder");
  expect(preview).toHaveBeenLastCalledWith({
    start_year: 2028, end_year: 2032, strategy: { mode: "fixed_annual", annual_cap: "75000.25" },
  });
  expect(record.plan).toEqual(original);
  expect(save).not.toHaveBeenCalled();
  expect(onApplied).not.toHaveBeenCalled();
});

function stressForecast(request: StressRequest): StressTestReport {
  return {
    request, start_year: 2027, horizon_years: 25,
    baseline: { ending_net_worth: "450000.00", first_shortfall_year: null, funded_years: 25, worst_drawdown_percent: 8, cash_buffer_runway_years: 2.5 },
    stressed: { ending_net_worth: "50000.00", first_shortfall_year: 2047, funded_years: 20, worst_drawdown_percent: 55, cash_buffer_runway_years: 1.5 },
    ending_net_worth_delta: "-400000.00", max_guardrail_cut_annual: "4500.00",
    years: [{
      year: 2028, ages: [70], stock_return_percent: -17.25, portfolio_return_percent: -12,
      inflation_percent: 7.5, guardrail_spending_cut: "4500.00", planned_net_spendable: "42000.00",
      stressed_net_spendable: "39500.00", ending_portfolio_balance: "275000.00",
    }],
  };
}

test("a read-only cockpit switches stress scenarios and submits a custom shock without saving", async () => {
  const original = structuredClone(record.plan);
  const previews = vi.fn();
  const unexpected = vi.fn();
  const onApplied = vi.fn();
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "stress_test_preview") {
      previews(args);
      return stressForecast((args as { request: StressRequest }).request);
    }
    return unexpected(command);
  });
  await act(async () => root.render(<Cockpit record={record} readOnly onApplied={onApplied} />));
  const panel = container.querySelector<HTMLElement>('[aria-label="Stress-Test & Guardrail Explorer"]')!;
  const preset = panel.querySelector<HTMLSelectElement>('select[name="preset"]')!;
  const choose = async (value: string) => {
    await act(async () => {
      preset.value = value;
      preset.dispatchEvent(new Event("change", { bubbles: true }));
    });
  };
  const type = async (name: string, value: string) => {
    await act(async () => {
      const field = panel.querySelector<HTMLInputElement>(`input[name="${name}"]`)!;
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, value);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
  };
  expect([...preset.options].map(option => option.text)).toEqual(["1966 Stagflation", "2000 Dot-Com", "2008 GFC", "Custom Shock"]);
  expect(panel.querySelector('input[name="year1_return_percent"]')).toBeNull();
  await choose("dotcom_2000");
  await click("Run stress test");
  expect(previews).toHaveBeenLastCalledWith({ plan: original, upcomingYear: 2027, request: { scenario: { preset: "dotcom_2000" } } });
  expect(panel.textContent).toContain("2000 Dot-Com");

  await choose("custom");
  await type("year1_return_percent", "-30.5");
  await type("year2_return_percent", "-17.25");
  await type("inflation_spike_percent", "5.5");
  await act(async () => panel.querySelector<HTMLInputElement>('input[name="apply_cut"]')!.click());
  await type("cut_percent", "12.25");
  await click("Run stress test");
  expect(previews).toHaveBeenLastCalledWith({
    plan: original, upcomingYear: 2027,
    request: {
      scenario: { preset: "custom", year1_return_bps: -3050, year2_return_bps: -1725, inflation_spike_bps: 550 },
      guardrail_spending_cut_bps: 1225,
    },
  });
  expect(panel.textContent).toContain("Baseline vs. Stress-Test");
  expect(panel.textContent).toContain("$400,000.00 less");
  expect(panel.textContent).toContain("2047");
  expect(panel.textContent).toContain("20 / 25");
  expect(panel.textContent).toContain("55.0%");
  expect(panel.textContent).toContain("1.5 years");
  expect(panel.textContent).toContain("$4,500.00");
  const details = panel.querySelector("details")!;
  expect(details.open).toBe(false);
  await act(async () => details.querySelector("summary")!.click());
  expect(details.open).toBe(true);
  const table = details.querySelector('table[aria-label="Annual shock window"]')!;
  for (const value of ["2028", "70", "-17.25%", "7.5%", "$42,000.00", "$39,500.00", "$275,000.00"]) {
    expect(table.textContent).toContain(value);
  }
  expect(record.plan).toEqual(original);
  expect(unexpected).not.toHaveBeenCalled();
  expect(onApplied).not.toHaveBeenCalled();
});

test("a custom shock outside the input limits cannot start a preview", async () => {
  const preview = vi.fn();
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "stress_test_preview") return preview(args);
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Cockpit record={record} onApplied={() => {}} />));
  await act(async () => {
    const preset = container.querySelector<HTMLSelectElement>('select[name="preset"]')!;
    preset.value = "custom";
    preset.dispatchEvent(new Event("change", { bubbles: true }));
  });
  const input = container.querySelector<HTMLInputElement>('input[name="year1_return_percent"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "-60.01");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(input.validity.rangeUnderflow).toBe(true);
  await click("Run stress test");
  expect(preview).not.toHaveBeenCalled();
});

const claimingRecord: PlanRecord = {
  ...record,
  plan: { ...record.plan, income: [
    { id: "ss-a", name: "A's benefit", kind: "social_security", owner: "a", monthly: "3000.00", start: "2025-01", end: null, cola: true },
  ] },
};

function claimingForecast(plan: Plan, request?: ClaimingRequest): SocialSecurityClaimingReport {
  const joint = plan.people.length === 2;
  const summary = (id: ClaimingStrategySummary["id"], label: string, primary_age: number, spouse_age = joint ? primary_age : null): ClaimingStrategySummary => ({
    id, label, primary_age, spouse_age,
    first_full_year_benefit: "36000.00", lifetime_gross_ss: "720000.00", lifetime_after_tax_ss: "707000.00",
    lifetime_tax_and_irmaa_delta: id === "age_70" ? "1500.00" : "0.00",
    ending_net_worth: "455000.00", ending_net_worth_delta: id === "age_70" ? "5000.00" : "0.00",
    breakeven_age_vs_62: id === "age_62" ? null : id === "age_70" ? 80 : 78,
    survivor_annual_ss: joint ? "44640.00" : null,
  });
  return {
    has_social_security: true, baseline_primary_age: 67, baseline_spouse_age: joint ? 67 : null,
    uses_estimated_claim_dates: false, baseline: summary("baseline", "Saved plan", 67),
    strategies: [
      summary("age_62", "Age 62", 62), summary("fra_67", "FRA (67)", 67), summary("age_70", "Age 70", 70),
      ...(request ? [summary("custom", "Custom", request.primary_claim_age, request.spouse_claim_age ?? 67)] : []),
    ],
  };
}

function mockClaiming() {
  const preview = vi.fn(claimingForecast);
  const other = vi.fn((command: string) => { throw new Error(`Unexpected command ${command}`); });
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "ss_claiming_preview") {
      const { plan, request } = args as { plan: Plan; request?: ClaimingRequest };
      return preview(plan, request);
    }
    return other(command);
  });
  return { preview, other };
}

const claimingPanel = () => container.querySelector<HTMLElement>('[aria-label="Social Security Claiming & Survivor Explorer"]')!;
const claimingColumns = () => [...claimingPanel().querySelectorAll("th[scope=col]")].map(th => th.textContent);

const packet: CheckInPacket = {
  title: "Annual Retirement Check-In · 2027",
  generated_date: "2026-11-29",
  markdown: "# Annual Retirement Check-In · 2027\n\n## Monthly Paycheck & Funding Waterfall\n",
  html: "<!doctype html><title>Annual Retirement Check-In · 2027</title>",
  snapshot: {
    schema: "aureum-checkin-snapshot/1",
    generated_date: "2026-11-29", plan_name: "Synthetic check-in", upcoming_year: 2027,
    total_portfolio_cents: "110.00", taxable_cents: "40.00", pretax_cents: "32.00", roth_cents: "23.00", cash_cents: "15.00",
    annual_spending_cents: "6.00", withdrawal_rate_bps: 430, effective_tax_rate_bps: 1200,
    roth_headroom_cents: "12.00", irmaa_headroom_cents: "7.00",
    guardrail_statuses: [{ id: "spending", label: "Spending rate", status: "watch" }],
  },
};

function survivorForecast(request: SurvivorPenaltyRequest): SurvivorPenaltyReport {
  return {
    as_of_year: 2027, is_joint_plan: true,
    joint_spending_cents: "100000.00", survivor_spending_cents: "80000.00",
    joint_ss_income_cents: "60000.00", survivor_ss_income_cents: "36000.00", ss_income_drop_cents: "24000.00",
    joint_federal_tax_cents: "10000.00", survivor_federal_tax_cents: "12000.00", federal_tax_delta_cents: "2000.00",
    joint_irmaa_cents: "1000.00", survivor_irmaa_cents: "4000.00", irmaa_delta_cents: "3000.00",
    total_tax_and_irmaa_jump_cents: "5000.00", survivor_net_annual_gap_cents: "9000.00",
    conversion_mitigation: {
      applied_conversion_cents: request.pre_transition_roth_conversion_cents,
      estimated_annual_taxable_reduction_cents: "5000.00", mitigated_survivor_tax_cents: "11000.00",
      mitigated_survivor_irmaa_cents: "4000.00", annual_tax_and_irmaa_saved_cents: "1000.00",
      summary_note: "Synthetic conversion estimate; conversion tax is excluded.",
    },
    summary_note: "Synthetic joint-to-single comparison; IRMAA uses a two-year lookback.",
  };
}

test.each([false, true])("previews survivor stress, renders mitigation, and forwards the packet toggle with readOnly=%s", async (readOnly) => {
  const original = structuredClone(claimingRecord.plan);
  const onApplied = vi.fn();
  const preview = vi.fn((_args: { plan: Plan; upcomingYear: number; request: SurvivorPenaltyRequest }) =>
    survivorForecast(_args.request));
  const checkIn = vi.fn((_args: unknown) => packet);
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "ss_claiming_preview") {
      const { plan, request } = args as { plan: Plan; request?: ClaimingRequest };
      return claimingForecast(plan, request);
    }
    if (command === "survivor_penalty_preview") return preview(args as { plan: Plan; upcomingYear: number; request: SurvivorPenaltyRequest });
    if (command === "checkin_packet_preview") return checkIn(args);
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Cockpit record={claimingRecord} readOnly={readOnly} onApplied={onApplied} />));

  const survivorTool = [...container.querySelectorAll("summary")]
    .find(summary => summary.textContent?.includes("Survivor / Widow's Tax Penalty"))!.closest("details")!;
  await act(async () => survivorTool.querySelector("summary")!.click());
  const setInput = async (name: string, value: string) => {
    await act(async () => {
      const field = container.querySelector<HTMLInputElement>(`input[name="${name}"]`)!;
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, value);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
  };
  await setInput("survivor_spending_ratio", "75");
  await setInput("pre_transition_roth_conversion", "10000");
  await setInput("survivor_withdrawal_rate", "5.5");
  await click("Preview survivor stress");

  const request: SurvivorPenaltyRequest = {
    survivor_spending_ratio_bps: 7_500,
    pre_transition_roth_conversion_cents: "10000.00",
    withdrawal_rate_bps: 550,
  };
  expect(preview).toHaveBeenCalledWith({ plan: original, upcomingYear: 2027, request });
  const comparison = container.querySelector<HTMLElement>('[aria-label="Joint versus survivor comparison"]')!;
  for (const label of ["Federal tax jump", "IRMAA jump", "SS income drop", "Net annual cash-flow gap"]) {
    expect(comparison.textContent).toContain(label);
  }
  expect(comparison.textContent).toContain("+$2,000.00");
  expect(comparison.textContent).toContain("Roth conversion mitigation");
  expect(comparison.textContent).toContain("$1,000.00");

  const checkInTool = [...container.querySelectorAll("summary")]
    .find(summary => summary.textContent?.includes("Check-in packet"))!.closest("details")!;
  await act(async () => checkInTool.querySelector("summary")!.click());
  const include = container.querySelector<HTMLInputElement>('input[name="include_survivor"]')!;
  expect(include.checked).toBe(true);
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({
    plan: original, upcomingYear: 2027,
    request: {
      overrides: { spending_delta_percent: 0, retirement_year_shift: 0, first_year_market_shock_percent: 0, extra_roth_conversion_cents: 0 },
      survivor: request,
    },
  });
  await act(async () => include.click());
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({
    plan: original, upcomingYear: 2027,
    request: { overrides: { spending_delta_percent: 0, retirement_year_shift: 0, first_year_market_shock_percent: 0, extra_roth_conversion_cents: 0 } },
  });
  expect(claimingRecord.plan).toEqual(original);
  expect(onApplied).not.toHaveBeenCalled();
});

function calendarForecast(request: CashFlowCalendarRequest): CashFlowCalendarReport {
  const labels = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
  const dueLabels = new Map<number, string>([
    [4, "Q1 IRS estimated tax (Apr 15)"],
    [6, "Q2 IRS estimated tax (Jun 15)"],
    [9, "Q3 IRS estimated tax (Sep 15)"],
    [12, "Q4 IRS estimated tax reserve (Jan 15)"],
  ]);
  return {
    year: 2027,
    opening_cash_buffer_cents: request.opening_cash_buffer_cents ?? "15000.00",
    minimum_buffer_cents: "14000.00",
    total_inflows_cents: "54000.00",
    total_spending_cents: "42000.00",
    total_medicare_and_irmaa_cents: "2400.00",
    total_federal_tax_cents: "9600.00",
    lowest_cash_buffer_cents: "12600.00",
    lowest_buffer_month: 12,
    months_below_buffer: request.use_quarterly_estimated_tax ? 2 : 0,
    months: labels.map((label, index) => {
      const month = index + 1;
      const isQuarter = request.use_quarterly_estimated_tax && dueLabels.has(month);
      const tax = request.use_quarterly_estimated_tax ? (isQuarter ? "2400.00" : "0.00") : "800.00";
      const net = request.use_quarterly_estimated_tax ? (isQuarter ? "-1600.00" : "800.00") : "0.00";
      const ending = month === 12 ? "12600.00" : month === 9 ? "13400.00" : "15000.00";
      const below = request.use_quarterly_estimated_tax && (month === 9 || month === 12);
      return {
        month,
        label,
        inflows_cents: "4500.00",
        spending_cents: "3500.00",
        medicare_and_irmaa_cents: "200.00",
        federal_tax_payment_cents: tax,
        net_cash_change_cents: net,
        ending_cash_buffer_cents: ending,
        below_minimum_buffer: below,
        tax_due_label: isQuarter ? (dueLabels.get(month) ?? null) : null,
      };
    }),
    summary_note: "Federal income tax is scheduled across four quarterly IRS estimated dates.",
  };
}

test.each([false, true])("previews the 12-month cash-flow calendar, highlights low buffers and tax dates, and forwards packet toggle with readOnly=%s", async (readOnly) => {
  const original = structuredClone(record.plan);
  const onApplied = vi.fn();
  const preview = vi.fn((_args: { plan: Plan; upcomingYear: number; request: CashFlowCalendarRequest }) =>
    calendarForecast(_args.request));
  const checkIn = vi.fn((_args: unknown) => packet);
  const unexpected: string[] = [];
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "cash_flow_calendar_preview") return preview(args as { plan: Plan; upcomingYear: number; request: CashFlowCalendarRequest });
    if (command === "checkin_packet_preview") return checkIn(args);
    unexpected.push(command);
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Cockpit record={record} readOnly={readOnly} onApplied={onApplied} />));

  const panel = container.querySelector<HTMLElement>('[aria-label="12-Month Cash-Flow & Tax Calendar"]')!;
  expect(panel).not.toBeNull();
  const include = () => container.querySelector<HTMLInputElement>('input[name="include_calendar"]');
  expect(include()).toBeNull();
  expect(preview).not.toHaveBeenCalled();

  const field = (name: string) => panel.querySelector<HTMLInputElement>(`input[name="${name}"]`)!;
  const setInput = async (name: string, value: string) => {
    await act(async () => {
      const control = field(name);
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(control, value);
      control.dispatchEvent(new Event("input", { bubbles: true }));
    });
  };
  await setInput("minimum_buffer_months", "4");
  await setInput("opening_cash_buffer", "15000.00");
  await click("Preview cash-flow calendar");

  const quarterlyRequest: CashFlowCalendarRequest = {
    opening_cash_buffer_cents: "15000.00",
    minimum_buffer_months: 4,
    use_quarterly_estimated_tax: true,
  };
  expect(preview).toHaveBeenCalledWith({ plan: original, upcomingYear: 2027, request: quarterlyRequest });
  expect(panel.textContent).toContain("Lowest cash buffer");
  expect(panel.textContent).toContain("$12,600.00");
  expect(panel.textContent).toContain("2 / 12");
  expect(panel.textContent).toContain("$9,600.00");

  const rows = [...panel.querySelectorAll('table[aria-label="12-month cash-flow and tax schedule"] tbody tr')];
  expect(rows).toHaveLength(12);
  expect(rows[3].textContent).toContain("Apr");
  expect(rows[3].textContent).toContain("Q1 IRS estimated tax (Apr 15)");
  expect(rows[8].textContent).toContain("Below target");
  expect(rows[11].textContent).toContain("Q4 IRS estimated tax reserve (Jan 15)");

  expect(include()?.checked).toBe(true);
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({
    plan: original,
    upcomingYear: 2027,
    request: {
      overrides: { spending_delta_percent: 0, retirement_year_shift: 0, first_year_market_shock_percent: 0, extra_roth_conversion_cents: 0 },
      calendar: quarterlyRequest,
    },
  });

  await act(async () => field("use_quarterly_estimated_tax").click());
  await setInput("opening_cash_buffer", "");
  await click("Preview cash-flow calendar");
  const withholdingRequest: CashFlowCalendarRequest = {
    opening_cash_buffer_cents: null,
    minimum_buffer_months: 4,
    use_quarterly_estimated_tax: false,
  };
  expect(preview).toHaveBeenLastCalledWith({ plan: original, upcomingYear: 2027, request: withholdingRequest });
  expect(panel.textContent).toContain("0 / 12");

  await act(async () => include()!.click());
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({
    plan: original,
    upcomingYear: 2027,
    request: {
      overrides: { spending_delta_percent: 0, retirement_year_shift: 0, first_year_market_shock_percent: 0, extra_roth_conversion_cents: 0 },
    },
  });
  expect(record.plan).toEqual(original);
  expect(onApplied).not.toHaveBeenCalled();
  expect(unexpected).toEqual([]);
});

test.each([false, true])("compares withdrawal and spending strategies and exports the selected preview with readOnly=%s", async (readOnly) => {
  const { baseline, ladder, ending_net_worth_delta, lifetime_tax_delta } = ladderForecast();
  const current: DrawdownOptionSummary = {
    id: "plan_current", label: "Plan order", is_current: true,
    ending_net_worth: baseline.ending_net_worth, ending_net_worth_delta: "0.00",
    lifetime_taxes: baseline.lifetime_tax, lifetime_tax_delta: "0.00",
    lifetime_irmaa: baseline.lifetime_irmaa, lifetime_rmds: baseline.cumulative_rmd,
    total_spending: baseline.lifetime_tax, min_annual_spending: baseline.peak_rmd, first_shortfall_year: null,
  };
  const alternative: DrawdownOptionSummary = {
    ...current, id: "traditional_first", label: "Traditional first", is_current: false,
    ending_net_worth: ladder.ending_net_worth, ending_net_worth_delta,
    lifetime_taxes: ladder.lifetime_tax, lifetime_tax_delta,
    lifetime_irmaa: ladder.lifetime_irmaa, lifetime_rmds: ladder.cumulative_rmd,
  };
  const preview = vi.fn(({ request }: { request: DrawdownStrategyRequest }): DrawdownStrategyReport => ({
    baseline_order_id: "plan_current", baseline_spending_rule: "fixed",
    best_order_id: "traditional_first", best_spending_rule_id: "fixed",
    order_comparisons: [current, alternative],
    spending_comparisons: request.include_spending_rules ? [
      { ...current, id: "fixed", label: "Fixed real spending" },
      { ...alternative, id: "dynamic", label: "Vanguard Dynamic Spending", first_shortfall_year: record.plan.first_year + 5 },
    ] : [],
  }));
  const checkIn = vi.fn((_args: unknown) => packet);
  const onApplied = vi.fn();
  const original = structuredClone(record.plan);
  const unexpectedCommands: string[] = [];
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "drawdown_strategy_preview") return preview(args as { request: DrawdownStrategyRequest });
    if (command === "checkin_packet_preview") return checkIn(args);
    unexpectedCommands.push(command);
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Cockpit record={record} readOnly={readOnly} onApplied={onApplied} />));
  await click("Preview strategies");

  const initialRequest = { include_spending_rules: true };
  expect(preview).toHaveBeenLastCalledWith({ plan: original, upcomingYear: 2027, request: initialRequest });
  const orders = container.querySelector('[aria-label="Withdrawal orders"]')!;
  const rules = () => container.querySelector('[aria-label="Spending rules"]');
  const orderHeaders = [...orders.querySelectorAll('th[scope="col"]')].map(c => c.textContent);
  expect(orderHeaders).toEqual(expect.arrayContaining([expect.stringContaining("Current plan"), expect.stringContaining("Highest ending wealth")]));
  for (const value of ["$453,000.00", "$3,000.00", "$95,500.00", "-$4,500.00", "$9,800.00", "$225,000.00", "$20,000.00", "None projected"]) {
    expect(orders.textContent).toContain(value);
  }
  expect(rules()?.textContent).toContain("Vanguard Dynamic Spending");
  expect(rules()?.textContent).toContain(String(record.plan.first_year + 5));
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({ plan: original, upcomingYear: 2027, request: { overrides: expect.any(Object), drawdown: initialRequest } });

  const toggle = async (name: string) => {
    await act(async () => container.querySelector<HTMLInputElement>(`input[name="${name}"]`)!.click());
  };
  await toggle("include_drawdown");
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({ plan: original, upcomingYear: 2027, request: { overrides: expect.any(Object) } });

  await toggle("include_drawdown");
  await toggle("include_spending_rules");
  await toggle("use_what_if");
  await update("10");
  const request = { include_spending_rules: false, what_if: expect.objectContaining({ spending_delta_percent: 10 }) };
  expect(container.textContent).toContain("Showing the last preview");
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({ plan: original, upcomingYear: 2027, request: { overrides: request.what_if, drawdown: initialRequest } });

  await click("Preview strategies");
  expect(preview).toHaveBeenLastCalledWith({ plan: original, upcomingYear: 2027, request });
  expect(rules()).toBeNull();
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({ plan: original, upcomingYear: 2027, request: { overrides: request.what_if, drawdown: request } });
  expect(record.plan).toEqual(original);
  expect(onApplied).not.toHaveBeenCalled();
  expect(unexpectedCommands).toEqual([]);
});

test.each([false, true])("previews cash refill and drift and forwards the selected options with readOnly=%s", async (readOnly) => {
  const report: RebalanceRefillReport = {
    current_cash: "3.00", current_cash_months: 3, target_cash: "12.00", cash_gap: "9.00",
    cash_refill_steps: [
      { source_bucket: "Taxable", amount: "6.00", tax_note: "Check long-term gains.", rationale: "Trim overweight holdings first." },
      { source_bucket: "Traditional", amount: "3.00", tax_note: "Taxable as ordinary income.", rationale: "Use after taxable proceeds." },
    ],
    allocation_drifts: [
      {
        asset_class: "Stocks", current_value: "60.00", target_value: "50.00", current_bps: 6000, target_bps: 5000,
        drift_bps: 1000, action: "trim", suggested_trade: "-10.00", exceeds_band: true, preferred_trade_bucket: "Traditional",
      },
      {
        asset_class: "Bonds", current_value: "40.00", target_value: "50.00", current_bps: 4000, target_bps: 5000,
        drift_bps: -1000, action: "add", suggested_trade: "10.00", exceeds_band: true, preferred_trade_bucket: null,
      },
    ],
    has_allocation_policy: true, max_abs_drift_bps: 1000, rebalance_needed: true,
    summary_note: "Some asset classes are outside the selected drift band.",
  };
  const preview = vi.fn((_args: unknown) => report);
  const checkIn = vi.fn((_args: unknown) => packet);
  const onApplied = vi.fn();
  const original = structuredClone(record.plan);
  const unexpectedCommands: string[] = [];
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "rebalance_refill_preview") return preview(args);
    if (command === "checkin_packet_preview") return checkIn(args);
    unexpectedCommands.push(command);
    throw new Error("Unexpected command " + command);
  });
  await act(async () => root.render(<Cockpit record={record} readOnly={readOnly} onApplied={onApplied} />));

  const include = () => container.querySelector<HTMLInputElement>('input[name="include_rebalance"]');
  expect(include()).toBeNull();
  await click("Preview refill and rebalancing");
  const initialRequest = { target_cash_months: 12, drift_threshold_bps: 500, prefer_tax_sheltered_rebalance: true };
  expect(preview).toHaveBeenLastCalledWith({ plan: original, upcomingYear: 2027, request: initialRequest });
  const panel = container.querySelector('[aria-label="Cash Refill & Rebalancing Planner"]')!;
  expect(panel.textContent).toContain("3.0 months");
  expect(panel.textContent).toContain("$12.00");
  expect(panel.textContent).toContain("$9.00");
  const steps = [...panel.querySelectorAll('[aria-label="Cash refill steps"] li')];
  expect(steps.map(step => step.querySelector("strong")?.textContent)).toEqual(["Taxable", "Traditional"]);
  expect(steps[0].textContent).toContain("Check long-term gains.");
  const drift = panel.querySelector('[aria-label="Asset-class drift"]')!;
  for (const value of ["Stocks", "60.00%", "50.00%", "+10.00 pp", "Trim", "-$10.00", "Traditional", "Bonds", "Add", "Outside band"]) {
    expect(drift.textContent).toContain(value);
  }
  expect(include()?.checked).toBe(true);

  const change = async (name: string, value: string) => {
    await act(async () => {
      const field = panel.querySelector<HTMLInputElement>('input[name="' + name + '"]')!;
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, value);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
  };
  await change("target_cash_months", "18");
  await change("drift_band", "6.25");
  await act(async () => panel.querySelector<HTMLInputElement>('input[name="prefer_tax_sheltered_rebalance"]')!.click());
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({ plan: original, upcomingYear: 2027, request: { overrides: expect.any(Object), rebalance: initialRequest } });

  await click("Preview refill and rebalancing");
  const updatedRequest = { target_cash_months: 18, drift_threshold_bps: 625, prefer_tax_sheltered_rebalance: false };
  expect(preview).toHaveBeenLastCalledWith({ plan: original, upcomingYear: 2027, request: updatedRequest });
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({ plan: original, upcomingYear: 2027, request: { overrides: expect.any(Object), rebalance: updatedRequest } });
  await act(async () => include()!.click());
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({ plan: original, upcomingYear: 2027, request: { overrides: expect.any(Object) } });
  expect(record.plan).toEqual(original);
  expect(onApplied).not.toHaveBeenCalled();
  expect(unexpectedCommands).toEqual([]);
});

test.each([false, true])("previews losses and includes the selected harvest settings with readOnly=%s", async (readOnly) => {
  const request = { min_loss_threshold: "125.25", marginal_tax_rate_bps: 2625, annual_ordinary_offset_cap: "2500.50" };
  const report = {
    as_of_date: "2026-11-29", taxable_holdings_scanned: 3, candidates_found: 2,
    total_harvestable_loss: "5000.00", unmatched_harvestable_loss: "3500.00", wash_sale_blocked_loss: "1500.00",
    estimated_tax_savings: "656.38", ordinary_offset_used: "2500.50", carryforward_loss: "999.50",
    candidates: [
      { account_name: "Sample brokerage", symbol: "SYN1", cost_basis: "4500.00", market_value: "1000.00",
        unrealized_loss: "3500.00", wash_sale_risk: false, wash_sale_note: "No matching acquisition in recorded activity.",
        safe_after_date: null, estimated_tax_savings: "656.38" },
      { account_name: "Sample brokerage", symbol: "SYN2", cost_basis: "2000.00", market_value: "500.00",
        unrealized_loss: "1500.00", wash_sale_risk: true, wash_sale_note: "Matching purchase in Sample Roth IRA.",
        safe_after_date: "2026-12-20", estimated_tax_savings: "0.00" },
    ],
    coverage_note: "Coverage is incomplete. Synthetic coverage note.",
    summary_note: "Holdings skipped for unavailable cost basis.",
  };
  const preview = vi.fn((_args: unknown) => report);
  const checkIn = vi.fn((_args: unknown) => packet);
  const onApplied = vi.fn();
  const original = structuredClone(record.plan);
  const unexpected: string[] = [];
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "harvest_planner_preview") return preview(args);
    if (command === "checkin_packet_preview") return checkIn(args);
    unexpected.push(command);
    throw new Error("Unexpected command " + command);
  });
  await act(async () => root.render(<Cockpit record={record} readOnly={readOnly} onApplied={onApplied} />));

  const panel = container.querySelector('[aria-label="Tax-Loss Harvesting & Wash-Sale Guardrail"]')!;
  const field = (name: string) => panel.querySelector<HTMLInputElement>(`input[name="${name}"]`)!;
  const include = () => container.querySelector<HTMLInputElement>('input[name="include_harvest"]');
  expect(panel).not.toBeNull();
  expect(include()).toBeNull();
  expect(button("Preview tax-loss harvesting").disabled).toBe(false);
  for (const [name, value] of [
    ["min_loss_threshold", request.min_loss_threshold],
    ["marginal_tax_rate", "26.25"],
    ["annual_ordinary_offset_cap", request.annual_ordinary_offset_cap],
  ]) {
    await act(async () => {
      const control = field(name);
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(control, value);
      control.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }
  await click("Preview tax-loss harvesting");
  expect(preview).toHaveBeenCalledExactlyOnceWith({ request });
  for (const [label, value] of [
    ["Loss without a recorded matching acquisition", report.unmatched_harvestable_loss],
    ["Wash-sale blocked", report.wash_sale_blocked_loss],
    ["Tax savings if no wash sale applies", report.estimated_tax_savings],
    ["Carryforward loss", report.carryforward_loss],
  ]) {
    const card = [...panel.querySelectorAll("dt")].find(term => term.textContent === label);
    expect(card?.nextElementSibling?.textContent).toBe(formatUsd(value));
  }
  expect(panel.textContent).not.toMatch(/safe harvestable/i);
  expect(panel.querySelector('[role="note"]')?.textContent).toBe(report.coverage_note);
  const candidates = panel.querySelector('table[aria-label="Tax-loss harvesting candidates"]')!;
  for (const text of ["Sample brokerage", "SYN1", "SYN2", "No recorded match", "Wash-sale risk", "Sample Roth IRA", "2026-12-20"]) {
    expect(candidates.textContent).toContain(text);
  }
  expect(panel.textContent).toContain(report.summary_note);
  expect(include()?.checked).toBe(true);
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({ plan: original, upcomingYear: original.first_year, request: { overrides: expect.any(Object), harvest: request } });
  await act(async () => include()!.click());
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({ plan: original, upcomingYear: original.first_year, request: { overrides: expect.any(Object) } });
  expect(record.plan).toEqual(original);
  expect(onApplied).not.toHaveBeenCalled();
  expect(unexpected).toEqual([]);
});

test.each([false, true])("previews the RMD schedule and exports the selected settings with readOnly=%s", async (readOnly) => {
  const original = structuredClone(record.plan);
  original.people[0].birth_year = 1953;
  original.accounts[0].bucket = "traditional";
  const request: RmdScheduleRequest = {
    horizon_years: 2, planned_annual_qcd_cents: "100.25", planned_annual_roth_conversion_cents: "2000.50",
    expected_growth_bps: -275, ytd_rmd_taken_cents: "99.75",
  };
  const report: RmdScheduleReport = {
    as_of_year: 2026, rmd_start_age: 73, current_owner_age: 73, starting_pretax_cents: "26500.00",
    current_year_rmd_required_cents: "1000.00", current_year_rmd_taken_cents: "99.75",
    current_year_rmd_remaining_cents: "900.25", potential_penalty_25pct_cents: "225.06",
    corrected_penalty_10pct_cents: "90.03", total_baseline_rmd_cents: "1972.50",
    total_planned_rmd_cents: "1896.21", total_qcd_applied_cents: "200.50",
    total_taxable_rmd_cents: "1695.71", taxable_rmd_reduction_cents: "276.79",
    rows: [
      { year: 2026, owner_age: 73, start_pretax_cents: "26500.00", rmd_required_cents: "1000.00",
        qcd_applied_cents: "100.25", taxable_rmd_cents: "899.75", roth_conversion_cents: "2000.50", end_pretax_cents: "22853.26" },
      { year: 2027, owner_age: 74, start_pretax_cents: "22853.26", rmd_required_cents: "896.21",
        qcd_applied_cents: "100.25", taxable_rmd_cents: "795.96", roth_conversion_cents: "2000.50", end_pretax_cents: "19407.74" },
    ],
    summary_note: "This schedule covers the pre-tax accounts assigned to A.",
  };
  const preview = vi.fn((_args: unknown) => report);
  const checkIn = vi.fn((_args: unknown) => packet);
  const onApplied = vi.fn();
  const unexpected: string[] = [];
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "rmd_schedule_preview") return preview(args);
    if (command === "checkin_packet_preview") return checkIn(args);
    unexpected.push(command);
    throw new Error("Unexpected command " + command);
  });
  const plan = structuredClone(original);
  await act(async () => root.render(<Cockpit record={{ ...record, plan }} readOnly={readOnly} onApplied={onApplied} />));

  const panel = container.querySelector('[aria-label="RMD & QCD Schedule"]')!;
  const field = (name: string) => panel.querySelector<HTMLInputElement>(`input[name="${name}"]`)!;
  const include = () => container.querySelector<HTMLInputElement>('input[name="include_rmd_schedule"]');
  expect(panel).not.toBeNull();
  expect(include()).toBeNull();
  expect(button("Preview RMD schedule").disabled).toBe(false);
  for (const [name, initial, value] of [
    ["horizon_years", "10", "2"],
    ["planned_annual_qcd_cents", "0", request.planned_annual_qcd_cents],
    ["planned_annual_roth_conversion_cents", "0", request.planned_annual_roth_conversion_cents],
    ["expected_growth_percent", "5", "-2.75"],
    ["ytd_rmd_taken_cents", "0", request.ytd_rmd_taken_cents],
  ]) {
    const control = field(name);
    expect(control.value).toBe(initial);
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(control, value);
      control.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }
  await click("Preview RMD schedule");
  expect(preview).toHaveBeenCalledExactlyOnceWith({ plan: original, request });
  for (const [label, value] of [
    ["Current-year RMD remaining", formatUsd(report.current_year_rmd_remaining_cents)],
    ["25% / 10% penalty exposure", `${formatUsd(report.potential_penalty_25pct_cents)} / ${formatUsd(report.corrected_penalty_10pct_cents)}`],
    ["Cumulative taxable RMD", formatUsd(report.total_taxable_rmd_cents)],
    ["Taxable RMD saved", formatUsd(report.taxable_rmd_reduction_cents)],
  ]) {
    const card = [...panel.querySelectorAll("dt")].find(term => term.textContent === label);
    expect(card?.nextElementSibling?.textContent).toBe(value);
  }
  const rows = [...panel.querySelectorAll('table[aria-label="Projected RMD and QCD schedule"] tbody tr')];
  expect(rows).toHaveLength(request.horizon_years);
  expect([...rows[0].cells].map(cell => cell.textContent)).toEqual([
    "2026", "73", "$26,500.00", "$1,000.00", "$100.25", "$899.75", "$2,000.50", "$22,853.26",
  ]);
  expect(rows[1].textContent).toContain("$896.21");
  expect(panel.textContent).toContain(report.summary_note);
  expect(include()?.checked).toBe(true);
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({
    plan: original, upcomingYear: original.first_year, request: { overrides: expect.any(Object), rmd_schedule: request },
  });
  await act(async () => include()!.click());
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({
    plan: original, upcomingYear: original.first_year, request: { overrides: expect.any(Object) },
  });
  expect(plan).toEqual(original);
  expect(onApplied).not.toHaveBeenCalled();
  expect(unexpected).toEqual([]);
});

test.each([false, true])("previews the heir tax burden and forwards the selected legacy settings with readOnly=%s", async (readOnly) => {
  const request: LegacyHeirRequest = {
    heir_marginal_tax_bps: 2750, heir_state_tax_bps: 525, number_of_heirs: 3, spread_years: 8,
    conversion_shift_cents: "120.25", donor_conversion_tax_bps: 2250,
  };
  const report: LegacyHeirReport = {
    as_of_year: record.plan.first_year, combined_heir_tax_bps: 3275, number_of_heirs: 3, spread_years: 8,
    gross_bequest_cents: "420.00", taxable_cents: "60.00", pretax_cents: "240.00", roth_cents: "100.00", cash_cents: "20.00",
    buckets: [
      { bucket: "Taxable", gross_cents: "60.00", estimated_heir_tax_cents: "0.00", net_to_heirs_cents: "60.00", tax_treatment_note: "A step-up in basis at death." },
      { bucket: "Pre-Tax / Traditional", gross_cents: "240.00", estimated_heir_tax_cents: "78.60", net_to_heirs_cents: "161.40", tax_treatment_note: "Taxed as ordinary income." },
      { bucket: "Roth", gross_cents: "100.00", estimated_heir_tax_cents: "0.00", net_to_heirs_cents: "100.00", tax_treatment_note: "Qualified distributions are tax-free." },
      { bucket: "Cash", gross_cents: "20.00", estimated_heir_tax_cents: "0.00", net_to_heirs_cents: "20.00", tax_treatment_note: "Cash principal carries no heir income tax." },
    ],
    total_heir_tax_cents: "78.60", net_after_tax_bequest_cents: "341.40", net_per_heir_cents: "113.80",
    annual_pretax_distribution_per_heir_cents: "10.00",
    conversion_comparison: {
      requested_shift_cents: "120.25", applied_shift_cents: "120.25", donor_tax_paid_cents: "27.06",
      heir_tax_saved_cents: "39.38", projected_net_bequest_cents: "353.72", net_family_bequest_delta_cents: "12.32",
      summary_note: "The donor pays the conversion tax from taxable assets and cash.",
    },
    summary_note: "The heirs receive equal shares.",
  };
  const preview = vi.fn((_args: unknown) => report);
  const checkIn = vi.fn((_args: unknown) => packet);
  const onApplied = vi.fn();
  const original = structuredClone(record.plan);
  const unexpected: string[] = [];
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "legacy_heir_preview") return preview(args);
    if (command === "checkin_packet_preview") return checkIn(args);
    unexpected.push(command);
    throw new Error("Unexpected command " + command);
  });
  await act(async () => root.render(<Cockpit record={record} readOnly={readOnly} onApplied={onApplied} />));

  const panel = container.querySelector('[aria-label="Legacy & Inherited-IRA Heir Tax Planner"]')!;
  const include = () => container.querySelector<HTMLInputElement>('input[name="include_legacy"]');
  expect(panel).not.toBeNull();
  expect(include()).toBeNull();
  expect(preview).not.toHaveBeenCalled();
  expect(button("Preview heir tax burden").disabled).toBe(false);
  for (const [name, value] of [
    ["heir_marginal_tax_percent", "27.50"], ["heir_state_tax_percent", "5.25"],
    ["number_of_heirs", "3"], ["spread_years", "8"],
    ["conversion_shift", request.conversion_shift_cents], ["donor_conversion_tax_percent", "22.50"],
  ]) {
    panel.querySelector<HTMLInputElement>('input[name="' + name + '"]')!.value = value;
  }
  await click("Preview heir tax burden");
  expect(preview).toHaveBeenCalledExactlyOnceWith({ plan: original, upcomingYear: original.first_year, request });
  for (const [label, value] of [
    ["Gross bequest", report.gross_bequest_cents], ["Estimated heir tax", report.total_heir_tax_cents],
    ["Net after-tax bequest", report.net_after_tax_bequest_cents], ["Net per heir", report.net_per_heir_cents],
  ]) {
    const card = [...panel.querySelectorAll("dt")].find(term => term.textContent === label);
    expect(card?.nextElementSibling?.textContent).toBe(formatUsd(value));
  }
  expect(panel.textContent).toContain("32.75%");
  expect(panel.textContent).toContain("3 heirs · 8-year spread");
  expect(panel.textContent).toContain("$10.00");
  const rows = [...panel.querySelectorAll('table[aria-label="Inherited assets by bucket"] tbody tr')];
  expect(rows.map(row => row.querySelector('th[scope="row"]')?.textContent)).toEqual(report.buckets.map(row => row.bucket));
  expect(rows[0].textContent).toContain("step-up in basis");
  expect(rows[1].textContent).toContain("$78.60");
  expect(rows[2].textContent).toContain("tax-free");
  const comparison = panel.querySelector('[aria-label="Roth conversion comparison"]');
  for (const value of ["$120.25", "$27.06", "$39.38", "$353.72", "$12.32 more"]) {
    expect(comparison?.textContent).toContain(value);
  }

  expect(include()?.checked).toBe(true);
  panel.querySelector<HTMLInputElement>('input[name="spread_years"]')!.value = "10";
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({ plan: original, upcomingYear: original.first_year, request: { overrides: expect.any(Object), legacy: request } });
  await act(async () => include()!.click());
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({ plan: original, upcomingYear: original.first_year, request: { overrides: expect.any(Object) } });
  expect(record.plan).toEqual(original);
  expect(onApplied).not.toHaveBeenCalled();
  expect(unexpected).toEqual([]);
});

test.each([false, true])("previews giving and gains and forwards the selected request with readOnly=%s", async (readOnly) => {
  const sample = (pennies: number) => (record.id + pennies / 100).toFixed(2);
  const year = record.plan.first_year;
  const request = { annual_giving: sample(5), bunch_years: 4, use_qcd: false, extra_ltcg_harvest: sample(25) };
  const report = {
    plan_year: year, filing_joint: false, qcd_eligible: true, baseline_magi: sample(1),
    ltcg_zero_headroom: sample(2), ltcg_fifteen_headroom: sample(3),
    next_irmaa_cliff: sample(4), irmaa_headroom: sample(6),
    strategies: [
      { id: "annual_standard", label: "Annual cash giving", eligible: true, total_gift_over_window: sample(7),
        tax_savings_vs_annual: "0.00", irmaa_savings_vs_annual: "0.00", net_after_tax_cost: sample(8), note: "Standard deduction" },
      { id: "daf_bunched", label: "DAF bunching", eligible: true, total_gift_over_window: sample(7),
        tax_savings_vs_annual: sample(9), irmaa_savings_vs_annual: "0.00", net_after_tax_cost: sample(10), note: "Uses itemized deductions" },
      { id: "qcd_direct", label: "Direct QCD", eligible: false, total_gift_over_window: sample(7),
        tax_savings_vs_annual: "0.00", irmaa_savings_vs_annual: "0.00", net_after_tax_cost: sample(7), note: "QCD modeling is turned off." },
    ],
    cap_gain_preview: { harvest_amount: request.extra_ltcg_harvest, tax_added: sample(11), effective_rate_bps: 1500,
      crosses_zero_bracket: true, crosses_irmaa_cliff: true },
  };
  const preview = vi.fn((_args: unknown) => report);
  const checkIn = vi.fn((_args: unknown) => packet);
  const onApplied = vi.fn();
  const original = structuredClone(record.plan);
  const unexpected: string[] = [];
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "giving_capgains_preview") return preview(args);
    if (command === "checkin_packet_preview") return checkIn(args);
    unexpected.push(command);
    throw new Error("Unexpected command " + command);
  });
  await act(async () => root.render(<Cockpit record={record} readOnly={readOnly} onApplied={onApplied} />));

  const panel = container.querySelector('[aria-label="Giving & Tax-Bracket Headroom"]')!;
  const field = (name: string) => panel.querySelector<HTMLInputElement>(`input[name="${name}"]`)!;
  const include = () => container.querySelector<HTMLInputElement>('input[name="include_giving"]');
  expect(panel).not.toBeNull();
  expect(include()).toBeNull();
  expect(field("use_qcd").checked).toBe(true);
  const change = async (name: string, value: string) => {
    await act(async () => {
      const control = field(name);
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(control, value);
      control.dispatchEvent(new Event("input", { bubbles: true }));
    });
  };
  await change("annual_giving", request.annual_giving);
  await change("bunch_years", String(request.bunch_years));
  await change("extra_ltcg_harvest", request.extra_ltcg_harvest);
  await act(async () => field("use_qcd").click());
  await click("Preview giving and gains");
  expect(preview).toHaveBeenCalledExactlyOnceWith({ plan: original, upcomingYear: year, request });
  for (const [label, value] of [
    ["0% LTCG headroom", report.ltcg_zero_headroom],
    ["Headroom through 15% LTCG", report.ltcg_fifteen_headroom],
    ["IRMAA headroom", report.irmaa_headroom],
  ]) {
    const card = [...panel.querySelectorAll("dt")].find(term => term.textContent === label);
    expect(card?.nextElementSibling?.textContent).toBe(formatUsd(value));
  }
  expect(panel.textContent).toContain(formatUsd(report.next_irmaa_cliff));
  const comparison = panel.querySelector('table[aria-label="Giving strategy comparison"]')!;
  expect(comparison.textContent).toContain("Annual cash giving");
  expect(comparison.textContent).toContain("DAF bunching");
  expect(comparison.textContent).toContain(formatUsd(report.strategies[1].tax_savings_vs_annual));
  expect(comparison.textContent).toContain("QCD modeling is turned off.");
  expect(panel.textContent).toContain("15.00%");
  expect(panel.textContent).toContain("Crosses the 0% ceiling");
  expect(panel.textContent).toContain("Crosses an IRMAA cliff");

  expect(include()?.checked).toBe(true);
  await change("extra_ltcg_harvest", sample(50));
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({ plan: original, upcomingYear: year, request: { overrides: expect.any(Object), giving: request } });
  await act(async () => include()!.click());
  await click("Generate packet");
  expect(checkIn).toHaveBeenLastCalledWith({ plan: original, upcomingYear: year, request: { overrides: expect.any(Object) } });
  expect(record.plan).toEqual(original);
  expect(onApplied).not.toHaveBeenCalled();
  expect(unexpected).toEqual([]);
});

test.each([false, true])("previews healthcare costs and forwards the successful scenario with readOnly=%s", async (readOnly) => {
  const request: HealthcareRequest = {
    pre65_annual_per_person: "1250.50", healthcare_excess_inflation_bps: 275,
    ltc_start_age: 75, ltc_years: 2, ltc_annual_cost: "10000.00",
  };
  const healthcare = vi.fn((_args: unknown): HealthcareReport => ({
    total_pre65_bridge_cost: "2501.00",
    lifetime_healthcare_and_irmaa: "38000.00", lifetime_healthcare_delta: "28000.00",
    ending_net_worth: "420000.00", ending_net_worth_delta: "-30000.00",
    baseline_first_shortfall_year: null, modeled_first_shortfall_year: 2042,
    recommended_ltc_reserve: "22000.00",
    years: [{
      year: 2033, age: 75, pre65_bridge: "0.00", medicare_and_irmaa: "3000.00",
      ltc_cost: "12000.00", total_healthcare: "15000.00", ending_balance: "450000.00",
    }],
  }));
  const checkIn = vi.fn((_args: unknown) => packet);
  const onApplied = vi.fn();
  const original = structuredClone(record.plan);
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "healthcare_preview") return healthcare(args);
    if (command === "checkin_packet_preview") return checkIn(args);
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Cockpit record={record} readOnly={readOnly} onApplied={onApplied} />));
  const panel = container.querySelector<HTMLElement>('[aria-label="Healthcare & LTC Cushion"]')!;
  expect(panel).toBeTruthy();
  const field = (name: string) => panel.querySelector<HTMLInputElement>(`input[name="${name}"]`)!;
  await act(async () => field("include_ltc").click());
  field("pre65_annual_per_person").value = request.pre65_annual_per_person;
  field("healthcare_excess_inflation_percent").value = "2.75";
  field("ltc_start_age").value = String(request.ltc_start_age);
  field("ltc_years").value = String(request.ltc_years);
  field("ltc_annual_cost").value = request.ltc_annual_cost;
  await click("Preview healthcare costs");

  expect(healthcare).toHaveBeenCalledOnce();
  expect(healthcare).toHaveBeenCalledWith({ plan: original, upcomingYear: 2027, request });
  for (const value of ["$2,501.00", "$28,000.00 more", "$30,000.00 less", "$22,000.00", "2042", "$12,000.00"]) {
    expect(panel.textContent).toContain(value);
  }
  field("ltc_years").value = "3";
  await click("Generate packet");
  expect(checkIn).toHaveBeenCalledWith({
    plan: original, upcomingYear: 2027, request: { overrides: expect.any(Object), healthcare: request },
  });
  expect(record.plan).toEqual(original);
  expect(onApplied).not.toHaveBeenCalled();
});

test("generating a packet before running comparisons uses the standard presets", async () => {
  const preview = vi.fn(() => packet);
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "checkin_packet_preview") return preview(args);
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Cockpit record={record} onApplied={() => {}} />));
  await click("Generate packet");
  expect(preview).toHaveBeenCalledWith({
    plan: record.plan, upcomingYear: 2027,
    request: { overrides: { spending_delta_percent: 0, retirement_year_shift: 0, first_year_market_shock_percent: 0, extra_roth_conversion_cents: 0 } },
  });
  expect(container.querySelector<HTMLTextAreaElement>('[aria-label="Packet Markdown preview"]')?.value).toBe(packet.markdown);
});

test("a read-only cockpit copies and downloads its packet and versioned snapshot", async () => {
  const preview = vi.fn(() => packet);
  const original = structuredClone(claimingRecord.plan);
  const onApplied = vi.fn();
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast((args as { request?: RothLadderRequest }).request);
    if (command === "stress_test_preview") return stressForecast((args as { request: StressRequest }).request);
    if (command === "ss_claiming_preview") {
      const { plan, request } = args as { plan: Plan; request?: ClaimingRequest };
      return claimingForecast(plan, request);
    }
    if (command === "checkin_packet_preview") return preview(args);
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Cockpit record={claimingRecord} readOnly onApplied={onApplied} />));
  expect(button("Generate packet").disabled).toBe(false);
  await update("5");
  await act(async () => {
    const end = container.querySelector<HTMLInputElement>('input[name="end_year"]')!;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(end, "2034");
    end.dispatchEvent(new Event("input", { bubbles: true }));
    const preset = container.querySelector<HTMLSelectElement>('select[name="preset"]')!;
    preset.value = "gfc_2008";
    preset.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await click("Preview ladder");
  await click("Run stress test");
  claimingPanel().querySelector<HTMLInputElement>('input[name="primary_claim_age"]')!.value = "69";
  await click("Preview custom ages");
  await click("Generate packet");
  expect(preview).toHaveBeenCalledWith({
    plan: original, upcomingYear: 2027,
    request: {
      overrides: { spending_delta_percent: 5, retirement_year_shift: 0, first_year_market_shock_percent: 0, extra_roth_conversion_cents: 0 },
      roth_ladder: { start_year: 2027, end_year: 2034, strategy: ladderForecast().request.strategy },
      stress_test: { scenario: { preset: "gfc_2008" } },
      ss_claiming: { primary_claim_age: 69 },
    },
  });

  const writeText = vi.fn(async (_text: string) => {});
  const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  try {
    await click("Copy Markdown");
    expect(writeText).toHaveBeenCalledWith(packet.markdown);
    expect(container.textContent).toContain("Markdown copied.");
    await click("Copy snapshot JSON");
    expect(writeText).toHaveBeenLastCalledWith(JSON.stringify(packet.snapshot));
    expect(container.textContent).toContain("Snapshot JSON copied.");
  } finally {
    if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
  }

  const createObjectURL = vi.fn((_blob: NodeBlob) => "blob:checkin-packet");
  const revokeObjectURL = vi.fn();
  vi.stubGlobal("Blob", NodeBlob);
  vi.stubGlobal("URL", class extends URL {
    static createObjectURL = createObjectURL;
    static revokeObjectURL = revokeObjectURL;
  });
  const downloaded = vi.fn();
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) {
    downloaded(this.href, this.download);
  });
  await click("Download printable HTML");
  expect(downloaded).toHaveBeenCalledWith("blob:checkin-packet", "annual-retirement-check-in-2026-11-29.html");
  const blob = createObjectURL.mock.calls[0][0];
  expect(blob.type).toBe("text/html;charset=utf-8");
  expect(await blob.text()).toBe(packet.html);
  await click("Download snapshot JSON");
  expect(downloaded).toHaveBeenLastCalledWith("blob:checkin-packet", "aureum-checkin-snapshot-2026-11-29.json");
  const snapshotBlob = createObjectURL.mock.calls[1][0];
  expect(snapshotBlob.type).toBe("application/json");
  expect(JSON.parse(await snapshotBlob.text())).toEqual(packet.snapshot);
  await act(async () => { await vi.runOnlyPendingTimersAsync(); });
  expect(revokeObjectURL).toHaveBeenCalledWith("blob:checkin-packet");

  await update("6");
  expect(container.textContent).toContain("Generate again to include the latest previews.");
  expect(button("Copy Markdown")).toBeUndefined();
  expect(button("Download printable HTML")).toBeUndefined();
  expect(button("Download snapshot JSON")).toBeUndefined();
  expect(claimingRecord.plan).toEqual(original);
  expect(onApplied).not.toHaveBeenCalled();
});

test.each([false, true])("compares a pasted or loaded snapshot and copies the diff with readOnly=%s", async (readOnly) => {
  const prior = {
    ...packet.snapshot,
    generated_date: "2026-08-29", plan_name: "Synthetic earlier check-in",
    total_portfolio_cents: "100.00", taxable_cents: "30.00", pretax_cents: "35.00", roth_cents: "20.00",
    annual_spending_cents: "5.50", withdrawal_rate_bps: 450, effective_tax_rate_bps: 1150,
    roth_headroom_cents: "10.00", irmaa_headroom_cents: "10.00",
    guardrail_statuses: [
      { id: "spending", label: "Spending rate", status: "ok" },
      { id: "old", label: "Old guardrail", status: "watch" },
    ],
  };
  const diff: CheckInSnapshotDiff = {
    prior_date: prior.generated_date, current_date: packet.snapshot.generated_date,
    prior_plan_name: prior.plan_name, current_plan_name: packet.snapshot.plan_name,
    portfolio_delta_cents: "10.00", portfolio_delta_bps: 1000,
    taxable_delta_cents: "10.00", pretax_delta_cents: "-3.00", roth_delta_cents: "3.00", cash_delta_cents: "0.00",
    spending_delta_cents: "0.50", withdrawal_rate_delta_bps: -20, effective_tax_rate_delta_bps: 50,
    roth_headroom_delta_cents: "2.00", irmaa_headroom_delta_cents: "-3.00",
    guardrail_changes: [
      { id: "spending", label: "Spending rate", prior_status: "ok", current_status: "watch", changed: true },
      { id: "old", label: "Old guardrail", prior_status: "watch", current_status: null, changed: true },
      { id: "new", label: "New guardrail", prior_status: null, current_status: "action", changed: true },
    ],
    markdown: "# What Changed Since Last Check-In\n\n- Portfolio +$10.00 (+10.00%)\n",
  };
  const compare = vi.fn((args: { priorJson: string }) => {
    if (args.priorJson === "{") throw new Error("Use valid Check-In Snapshot JSON exported by Aureum.");
    return diff;
  });
  const onApplied = vi.fn();
  mockIPC((command, args) => {
    if (command === "decumulation_cockpit") return forecast((args as { overrides: CockpitOverrides }).overrides);
    if (command === "roth_ladder_preview") return ladderForecast();
    if (command === "checkin_snapshot_diff_preview") return compare(args as { priorJson: string });
    throw new Error(`Unexpected command ${command}`);
  });
  await act(async () => root.render(<Cockpit record={record} readOnly={readOnly} onApplied={onApplied} />));
  await update("5");
  const panel = container.querySelector('[aria-label="What Changed Since Last Check-In"]')!;
  const field = panel.querySelector("textarea")!;
  const paste = (text: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, text);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });

  const priorJson = JSON.stringify(prior);
  if (readOnly) {
    const picker = panel.querySelector<HTMLInputElement>('input[type="file"]')!;
    const file = new File([priorJson], "prior.json", { type: "application/json" });
    Object.defineProperty(file, "text", { value: async () => priorJson });
    Object.defineProperty(picker, "files", { value: [file] });
    await act(async () => { picker.dispatchEvent(new Event("change", { bubbles: true })); });
  } else {
    await paste(priorJson);
  }
  expect(field.value).toBe(priorJson);
  await click("Compare snapshot");
  expect(compare).toHaveBeenCalledWith({
    priorJson, plan: record.plan, upcomingYear: 2027,
    request: { overrides: expect.objectContaining({ spending_delta_percent: 5 }) },
  });
  for (const value of [prior.generated_date, packet.generated_date, "+$10.00", "+10.00%", "+$0.50", "-0.20 pp", "+0.50 pp", "+$2.00", "-$3.00"]) {
    expect(panel.textContent).toContain(value);
  }
  const table = panel.querySelector('table[aria-label="Bucket mix changes"]')!;
  for (const label of ["Taxable", "Pre-Tax", "Roth", "Cash"]) expect(table.textContent).toContain(label);
  const guardrails = panel.querySelector('ul[aria-label="Guardrail changes"]')!;
  const transitions = [...guardrails.querySelectorAll("li")].map(row => row.textContent);
  expect(transitions[0]).toMatch(/Spending rate.*OK.*→.*Watch/);
  expect(transitions[1]).toMatch(/Old guardrail.*Watch.*→.*Not present/);
  expect(transitions[2]).toMatch(/New guardrail.*Not present.*→.*Action/);

  const writeText = vi.fn(async (_text: string) => {});
  const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  try {
    await click("Copy diff Markdown");
    expect(writeText).toHaveBeenCalledWith(diff.markdown);
  } finally {
    if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
  }

  await update("6");
  expect(panel.textContent).toContain("Compare again to use the current settings.");
  expect(button("Copy diff Markdown")).toBeUndefined();
  await paste("{");
  await click("Compare snapshot");
  expect(panel.querySelector('[role="alert"]')?.textContent).toContain("Use valid Check-In Snapshot JSON");
  expect(panel.querySelector("table")).toBeNull();
  expect(onApplied).not.toHaveBeenCalled();
});

test("the Social Security explorer compares the saved plan with age 62, FRA and age 70", async () => {
  mockClaiming();
  await act(async () => root.render(<Cockpit record={claimingRecord} onApplied={() => {}} />));
  expect(claimingColumns()).toEqual(["Measure", "Saved plan", "Age 62", "FRA (67)", "Age 70"]);
  expect(claimingPanel().textContent).toContain("$707,000.00");
  expect(claimingPanel().textContent).toContain("Age 80");
  expect(claimingPanel().textContent).toContain("$1,500.00 more");
  expect(claimingPanel().textContent).toContain("$5,000.00 more");
  expect(claimingPanel().querySelector('input[name="spouse_claim_age"]')).toBeNull();
});

test("a read-only joint plan previews custom claiming ages without saving", async () => {
  const { preview, other } = mockClaiming();
  const plan: Plan = {
    ...claimingRecord.plan, filing_status: "married_filing_jointly",
    people: [...claimingRecord.plan.people, { id: "b", name: "B", birth_year: 1961 }],
    income: [...claimingRecord.plan.income, { ...claimingRecord.plan.income[0], id: "ss-b", owner: "b" }],
  };
  const onApplied = vi.fn();
  await act(async () => root.render(<Cockpit record={{ ...claimingRecord, plan }} readOnly onApplied={onApplied} />));
  expect(claimingPanel().textContent).toContain("Survivor Social Security");
  expect(claimingPanel().textContent).toContain("$44,640.00");
  claimingPanel().querySelector<HTMLInputElement>('input[name="primary_claim_age"]')!.value = "69";
  claimingPanel().querySelector<HTMLInputElement>('input[name="spouse_claim_age"]')!.value = "64";
  await click("Preview custom ages");
  expect(preview).toHaveBeenCalledTimes(2);
  expect(preview).toHaveBeenLastCalledWith(plan, { primary_claim_age: 69, spouse_claim_age: 64 });
  expect(claimingColumns().at(-1)).toBe("Custom");
  expect(onApplied).not.toHaveBeenCalled();
  expect(other).not.toHaveBeenCalled();
});

test("the Social Security explorer directs a plan without benefits to the Income tab", async () => {
  const { preview } = mockClaiming();
  await act(async () => root.render(<Cockpit record={record} onApplied={() => {}} />));
  expect(claimingPanel().textContent).toContain("Add a Social Security stream under Income in the saved plan");
  expect(claimingPanel().querySelector("table")).toBeNull();
  expect(preview).not.toHaveBeenCalled();
});
