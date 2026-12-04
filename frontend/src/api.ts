// Typed wrappers for the Rust commands. Money is always a decimal string
// such as "-12.34"; the frontend formats it but never does arithmetic on it.
import { invoke } from "@tauri-apps/api/core";

export type Money = string;

export type ProviderStatus = { id: string; label: string; default_model: string; effort: string; key_prefix: string; configured: boolean; model: string | null };
export type SuggesterStatus = { configured: boolean; provider: string; label: string; providers: ProviderStatus[] };

export type HealthMerchant = { field: string; key: string; total: Money; count: number };
export type HealthProposal = {
  key: string; kind: "split" | "merge" | "remove" | "rule" | "budget"; category_id: number; category: string; reason: string;
  target_id: number | null; target: string | null; rule_id: number | null; amount: Money | null; merchants: HealthMerchant[];
};
export type HealthChoice = { field?: string; key?: string; name?: string };

export type Holder = { name: string; computer: string; session: string; app_version: string; since: string; heartbeat: number };
export type ShareInfo = { generation: number; saved_by: string; computer: string; saved: string; app_version: string };
export type SharingStatus = {
  folder: string | null; name: string; computer: string;
  mode: "local" | "locked" | "checked-out" | "read-only"; read_only_from: string | null;
  holder: Holder | null; holder_stale: boolean; last_saved: ShareInfo | null;
  reachable: boolean | null; saving: boolean; stop_pending: boolean; notice: string | null;
  update: boolean;
};
export type SessionStatus = { exists: boolean; unlocked: boolean; reason: string; idle_seconds: number; sharing: SharingStatus; demo?: boolean };
export type LegacyTrimOpening = { account_id: number; opening_date: string; next_day: string; message: string };
export type LegacyTrimCutoff = Pick<LegacyTrimOpening, "account_id" | "opening_date"> & { first_retained: string };
export type BackupInfo = { id: string; kind: string; created: string; bytes: number };

export type Account = {
  id: number; name: string; kind: string; institution: string | null; mask: string | null;
  tax_treatment: string; archived: boolean; sources: string[];
  balance: Money | null; balance_as_of: string | null;
  transaction_count: number; first_date: string | null; last_date: string | null;
  holdings_conflicts: string[];
};
export type MergeTransaction = {
  id: number; account_id: number; source: string; date: string; amount: Money;
  description: string; merchant: string | null; note: string | null;
  annotated: boolean; split: boolean; owner_category: boolean;
  pending: boolean; same_source_match: number | null;
  conflicting_source_id?: string;
};
export type AccountMergeReview = { generation: string; rows: MergeTransaction[]; conflicts: string[] };
export type MergeChoice = [transactionId: number, keepInstead: number | null];
export type NewAccount = { name: string; kind: string; institution?: string | null; tax_treatment?: string | null };
export type AccountUpdate = Partial<{ name: string; kind: string; institution: string; tax_treatment: string; archived: boolean }>;
export type BalancePoint = { as_of: string; balance: Money; source: string };

export type Category = { id: number; parent_id: number | null; name: string; kind: string; path: string; tier: string | null; recurring: boolean | null; counts_as_recurring: boolean };
export type Rule = {
  id: number; priority: number; field: "description" | "merchant" | "source_category"; pattern: string;
  account_id: number | null; category_id: number | null; merchant: string | null; month_day?: number | null;
};
export type RuleMatch = { transaction_id: number; date: string; description: string; rule_id: number; category_id: number | null; merchant: string | null };
export type RuleRun = { matches: RuleMatch[]; applied: boolean };

export type IncomeStream = {
  id: number; name: string; account_id: number | null; account: string | null; payer: string;
  min: Money; max: Money; day: number; window_days: number; category_id: number | null; category: string | null;
  start_month: string | null; end_month: string | null; biweekly_anchor?: string | null;
};
export type Deposit = { transaction_id: number; date: string; account: string; description: string; amount: Money; category: string | null };
export type EverydayIncome = {
  month: string;
  streams: { stream: IncomeStream; due: string; status: "received" | "expected" | "late" | "not_paying"; received_date: string | null; received: Money | null; expected: Money; months_due: number; months_placed: number; extras: Deposit[] }[];
  accounts: { account_id: number; name: string; everyday_interest: boolean; interest: Money }[];
  interest: Money; expected_total: Money; received_total: Money; everyday_budget: Money; everyday_spent: Money; left_after_budget: Money;
  loose: Deposit[];
};
export type ReviewGroup = {
  field: "merchant" | "description"; key: string; account_id: number; account: string; amount: Money; ids: number[];
  count: number; total: Money; size: Money;
  first_date: string; last_date: string; samples: string[];
  suggestion: { category_id: number; category: string; confidence: number; suggester: string } | null;
};
export type AmazonImport = {
  items: number; unmatched: number; items_categorized: number; applied: boolean;
  matches: { transaction_id: number; date: string; amount: Money; order_id: string; parts: { name: string; amount: Money; category: string | null }[] }[];
};
export type SuggestRun = { asked: number; suggested: number; placed: number; rules_added: number };
export type ReviewQueue = {
  groups: ReviewGroup[]; uncategorized_count: number; uncategorized_size: Money; total_size: Money;
  categorized_percent: string; starter_rules_available: number;
  merchant_list_available: number; merchant_list_size: number; merchants_to_suggest: number;
};
export type TransferMatch = { out_id: number; in_id: number; date: string; amount: Money; out_account: string; in_account: string; category_id: number; in_category_id: number };
export type RuleSuggestion = { field: Rule["field"]; pattern: string; category: string; merchant?: string | null; origin?: string | null };
export type CheckedSuggestion = { suggestion: RuleSuggestion; category_id: number | null; matches: number; size: Money; problem: string | null };

export type EmpowerAccountPlan = {
  empower_name: string; rows: number; first: string; last: string;
  account_id: number | null; kind: string; new_rows: number; include: boolean;
};
export type BalanceHistory = { added: number; kept: number; unknown_accounts: string[] };
export type HistoryTrim = { transactions: number; balances: number; accounts: string[] };
export type EmpowerChoice = { empower_name: string; account_id: number | null; include: boolean };
export type EmpowerHints = { rows: number; matched: number; unmatched_in_range: number; suggestions: CheckedSuggestion[] };

export type Split = { category_id: number | null; amount: Money; note: string | null };
export type TransactionRow = {
  id: number; account_id: number; account_name: string; date: string; budget_date?: string | null; amount: Money;
  description: string; merchant: string | null; category_id: number | null; category: string | null;
  category_by: string | null; confidence: number | null; rule_id: number | null; note: string | null; pending: boolean; source: string;
  decum_project_id?: number | null; decum_project?: string | null; income_stream?: string | null;
  source_category: string | null; splits: Split[];
};
export type VirtualSchedule = {
  id: number; name: string; kind: "gross_up" | "set_aside"; amount: Money; day: number;
  start_month: string; end_month: string | null; category_id: number; income_category_id: number | null;
};
export type VirtualScheduleRow = VirtualSchedule & { charged: Money; paid: Money; reserve: Money };
export type FundingOption = {
  key: string; title: string; source: string; draw: Money; taxable: Money; added_tax: Money; added_irmaa: Money;
  cost: Money; cost_percent: number; enough: boolean; note: string;
};
export type Funding = {
  amount: Money; year: number; cash: Money; cushion: Money; options: FundingOption[];
  recommended: string | null; recommendation: string; notes: string[];
};
export type WatchedIncome = {
  name: string; category: string; account: string; last_date: string; last_amount: Money; previous_amount: Money;
  next_date: string; status: "on_track" | "changed" | "late"; explanation: string; times_seen: number;
};
export type IncomeWatch = {
  as_of: string; streams: WatchedIncome[]; monthly_total: Money;
  upcoming: { name: string; start: string; end: string | null; monthly: Money }[]; alerts: number;
};
export type RecurringBill = {
  key: string; tracked: boolean;
  name: string; category_id: number; category: string; account: string; last_date: string;
  last_amount: Money; previous_amount: Money; expected_amount: Money; next_due_date: string;
  status: "on_track" | "changed" | "overdue"; explanation: string; times_seen: number;
};
export type RecurringBillsWatch = {
  as_of: string; bills: RecurringBill[]; monthly_total: Money; alerts: number;
};
export type ForecastDay = { date: string; delta: Money; balance: Money };
export type ForecastEvent = {
  date: string; kind: "income" | "monthly_bill" | "lumpy_bill"; name: string; category: string;
  amount_cents: Money; running_balance: Money;
};
export type CashForecast = {
  as_of: string; horizon_days: number; cushion: Money; starting_balance: Money; ending_balance: Money;
  lowest_balance: Money; lowest_date: string; below_cushion_days: number; first_below_cushion_date: string | null;
  expected_inflows: Money; expected_outflows: Money; net_change: Money;
  daily_points: ForecastDay[]; events: ForecastEvent[]; warnings: string[];
};
export type FlowItem = { name: string; amount: Money };
export type MoneyFlow = {
  month: string; sources: FlowItem[]; income: Money; everyday: Money; big_ticket: Money;
  everyday_categories: FlowItem[]; big_ticket_categories: FlowItem[]; left_over: Money;
};
export type Outlook = {
  plan_name: string; coverage: { year: number; income: Money; everyday: Money; coverage_percent: number | null }[];
  spending: { month: string; actual: Money; plan: Money }[]; plan_year: Money; variance: Money; notes: string[];
};
export type ChangeItem = { kind: string; title: string; detail: string; page: string; date: string | null; new: boolean };
export type WhatChanged = { since: string | null; items: ChangeItem[]; new_count: number };
export type RmdFigures = { required: Money | null; taken: Money | null };
export type RmdTracker = {
  year: number; as_of: string; notes: string[];
  people: { id: string; name: string; birth_year: number; age: number; rmd_age: number; first_year: number; required: Money; taken: Money | null; remaining: Money | null; deadline: string | null; note: string }[];
  accounts: { account_id: number; name: string; institution: string | null; owner: string; prior_year_end: Money | null; required: Money; required_source: string; taken: Money | null; taken_source: string; remaining: Money | null; rollover_warning: string | null; entered: RmdFigures }[];
};
export type SurvivorYear = { year: number; income: Money; everyday: Money; coverage_percent: number | null; income_tax: Money; joint: boolean };
export type SurvivorScenario = { label: string; dies: string | null; years: SurvivorYear[]; runs_short: number | null; ending_today: Money; lifetime_tax: Money; income_lost: Money };
export type SurvivorView = { plan_name: string; death_year: number; scenarios: SurvivorScenario[]; notes: string[] };
export type ReviewLine = { label: string; actual: Money; plan: Money | null };
export type ReviewTargets = { everyday_monthly: Money; big_ticket_yearly: Money; withdrawal_rate: number | null; decum_rate: number | null; saved_on: string };
export type Guardrails = {
  portfolio: Money; last_budget: Money; inflated: Money; rate: number | null; start_rate: number | null;
  band_percent: number; adjust_percent: number; floor: Money | null; ceiling: Money | null; steps: string[]; suggested: Money | null; verdict: string;
};
export type DecumYear = { year: number; budget: Money | null; budget_from: string; rate: number | null; spent: Money; funded: Money; net_borrowed: Money; unused: Money | null; projects: number; finished: boolean };
export type DecumLimits = { floor: Money | null; ceiling: Money | null };
export type DecumFunding = { id: number | null; transaction_id: number | null; year: number; date: string; amount: Money; kind: string; source: string; note: string | null };
export type JanuaryReview = {
  year: number; plan_name: string | null; months: number; spending: ReviewLine[]; income: ReviewLine;
  return_percent: number | null; plan_return_percent: number | null; guardrails: Guardrails | null;
  suggested_everyday_monthly: Money; suggested_big_ticket_yearly: Money | null; saved: ReviewTargets | null; income_monthly: Money | null; plan_decum: PlanDecum | null;
  so_far: { months: number; everyday: Money; big_ticket: Money; everyday_budget: Money } | null; notes: string[];
};
export type SummaryNotes = { contacts: Record<string, string>; notes: string };
export type HouseholdSummary = {
  as_of: string; people: { name: string; birth_date: string | null }[];
  accounts: { key: string; name: string; institution: string | null; mask: string | null; kind: string; tax_treatment: string; owner: string | null; balance: Money | null; balance_as_of: string | null; contact: string }[];
  total: Money;
  streams: { key: string; name: string; kind: IncomeKind; owner: string; monthly: Money; start: string; end: string | null; if_owner_dies: string; contact: string }[];
  monthly: { months: number; income: Money; everyday: Money; big_ticket: Money };
  plan: { name: string; monthly_spending: Money; runs_short: number | null; ending_today: Money; last_year: number } | null;
  notes: string; warnings: string[];
};
export type PacketFigures = { realized_gains: Money | null; short_term_gains: Money | null; federal_withholding: Money | null; federal_estimates_paid: Money | null; virginia_withholding: Money | null; virginia_estimates_paid: Money | null };
export type TaxPacket = {
  year: number; as_of: string; complete: boolean; plan_name: string;
  income: { label: string; taxed_as: string; amount: Money | null; source: string; form: string }[];
  payments: { label: string; amount: Money | null; source: string }[];
  spending: { label: string; amount: Money; count: number; source: string }[];
  agency_payments: { date: string; description: string; account: string; amount: Money }[];
  forms: { form: string; from: string; covers: string }[];
  missing: string[]; notes: string[];
};
export type LumpyBill = {
  name: string; category_id: number; category: string; period_months: number; times_paid: number;
  last_date: string; last_amount: Money; next_due: string; monthly: Money; other_in_category: Money;
  set_aside: string | null; reserve: Money | null; reserve_needed: Money | null; funded: boolean | null;
};
export type VirtualEntry = { schedule_id: number; name: string; date: string; category_id: number | null; category: string | null; amount: Money; role: "charge" | "income" | "paid" };
export type TransactionPage = { rows: TransactionRow[]; total: number; sum: Money };
export type EditsPreview = {
  categories: { path: string; tier: string | null; added: boolean }[];
  transactions: { id: number; date: string; description: string; amount: Money; from_category: string | null; to_category: string; note: string | null; big_ticket: boolean | null }[];
  set_asides: { name: string; category: string; amount: Money; start_month: string; end_month: string | null }[];
  rules?: { pattern: string; category: string; places: number }[];
  expected_payments?: { name: string; payer: string; account: string | null; min: Money; max: Money; day: number; category: string | null; start_month: string | null }[];
  budgets?: { category: string; month: string; amount: Money }[];
  problems: string[];
};
export type GuideStep = "history" | "categories" | "income" | "budgets" | "plan";
export type GuideTurn = { role: "user" | "assistant"; text: string };
export type GuideReply = { message: string; preview_id: string | null; preview: EditsPreview; raw: string };
export type TransactionFilter = Partial<{
  account_id: number; from: string; to: string; category_id: number; uncategorized: boolean; categorized_by: string; min_amount: Money;
  search: string; limit: number; offset: number;
}>;
export type TransactionUpdate = Partial<{
  category_id: number; clear_category: boolean; merchant: string; note: string;
  date: string; amount: Money; description: string;
}>;
export type NewTransaction = { account_id: number; date: string; amount: Money; description: string; category_id?: number | null; note?: string | null };

export type BudgetLine = { category_id: number; category: string; budgeted: Money; carried_in: Money; spent: Money; remaining: Money; rollover: boolean; average: Money };
export type UnbudgetedLine = { category_id: number; category: string; spent: Money; average: Money; partly_budgeted: boolean };
export type BudgetReport = { month: string; lines: BudgetLine[]; total_budgeted: Money; total_spent: Money; unbudgeted_spent: Money; unbudgeted: UnbudgetedLine[] };
export type CashFlowMonth = { month: string; income: Money; expenses: Money; uncategorized_in: Money; uncategorized_out: Money; net: Money };
export type CategoryTotal = { category_id: number | null; category: string; kind: string; total: Money; children: CategoryTotal[] };
export type NetWorthPoint = { date: string; assets: Money; liabilities: Money; net_worth: Money; unknown_accounts: string[]; by_treatment: Record<string, Money>; savings_and_investments: Money };

export type HoldingRow = {
  account_id: number; account: string; tax_treatment: string; as_of: string; symbol: string; security_id: string;
  name: string | null; quantity: string; price: string | null; value: Money; cost_basis: Money | null; gain: Money | null; basis_from: string | null;
};
export type Returns = { one_month: string | null; three_months: string | null; since_start: string | null; start: string | null };
export type PerformanceReport = {
  household: Returns; history: { date: string; value: Money }[]; uncategorized: number;
  accounts: { account_id: number; name: string; tax_treatment: string; value: Money | null; returns: Returns }[];
  legacy_trim_warning: string | null;
};
export type MixTarget = { stocks: string; bonds: string; cash: string };
export type BasisAccount = { account_number: string; account_name: string; positions: number; with_basis: number; partial_symbols: string[]; suggested_account_id: number | null };
export type BasisPreview = { downloaded: string | null; accounts: BasisAccount[] };
export type HoldingInput = { symbol: string; name?: string | null; quantity: string; price?: string | null; value: Money; cost_basis?: Money | null };
export type BasisEstimate = { account_id: number; symbol: string; cost_basis: Money; from: string };
export type InvestmentSummary = { holdings: HoldingRow[]; total_value: Money; known_cost_basis: Money; known_gain: Money; holdings_without_basis: number; basis_estimates: BasisEstimate[]; valuation_warnings: string[] };
export type AllocationRow = { class_id: string; name: string; value: Money; actual_percent: string; target_percent: string | null; drift: Money | null };
export type SecurityClass = { security_id: string; symbol: string; name: string | null; value: Money; class_id: string | null; basis: string | null };
export type ClassShare = { class_id: string; value: Money; percent: string };
export type Breakdown = { key: string; name: string; total: Money; percent_of_total: string; classes: ClassShare[] };
export type AllocationReport = {
  total: Money; rows: AllocationRow[]; unclassified: string[];
  securities: SecurityClass[]; by_account: Breakdown[]; by_tax_treatment: Breakdown[]; mix: AllocationRow[];
  concentration: {
    largest: { symbol: string; name: string | null; value: Money; percent: string; single_stock: boolean }[];
    top_ten_percent: string; single_stocks_value: Money; single_stocks_percent: string;
  };
};
export type AllocationPolicy = {
  note: string;
  classes: { id: string; name: string }[];
  mappings: { security_id: string; class_id: string | null; reason: string }[];
  overrides: { security_id: string; class_id: string | null; reason: string }[];
  targets: { class_id: string; percent: string }[];
};

export type Bucket = "cash" | "taxable" | "traditional" | "roth" | "hsa";
export type IncomeKind = "social_security" | "deferred_comp" | "pension" | "other";
export type HouseholdPerson = { id: string; name: string; birth_date: string | null };
export type Profile = { retired: boolean; features: Record<string, boolean> };
export type ProfileStatus = { profile: Profile | null; has_data: boolean };
export type Household = {
  people: HouseholdPerson[]; filing_status: string; state: string | null;
  state_tax_override_bps?: number | null; monthly_spending_floor?: Money | null;
};
export type PlanPerson = { id: string; name: string; birth_year: number; through_age?: number | null };
export type PlanAccount = { account_id: number; name: string; owner: string; bucket: Bucket; stocks_percent: number; gain_percent?: number | null; inherited?: boolean };
export type Stream = { id: string; name: string; kind: IncomeKind; owner: string; monthly: Money; start: string; end: string | null; cola: boolean; earns_percent?: number | null; already_paying?: boolean | null };
export type Assumptions = {
  inflation_percent: number; stocks_return_percent: number; bonds_return_percent: number; cash_return_percent: number;
  stocks_volatility_percent: number; bonds_volatility_percent: number; stocks_bonds_correlation: number;
  next_cola_percent?: number | null;
};
export type SpendingRule = "fixed" | "market_years" | "guardrails" | "dynamic";
export type Spending = {
  rule: SpendingRule; great_year_percent: number; guardrail_percent: number; adjust_percent: number; ceiling_percent: number; floor_percent: number;
};
export type Plan = {
  name: string; dollars_year: number; first_year: number; years: number;
  people: PlanPerson[]; accounts: PlanAccount[]; income: Stream[]; monthly_spending: Money;
  assumptions: Assumptions; withdrawal_order: Bucket[]; roth_conversions: { year: number; amount: Money }[]; state: string | null; filing_status: string | null;
  survivor_spending_percent: number;
  spending?: Spending;
  part_b_monthly?: Money | null;
  two_budgets?: TwoBudgetPlan | null;
};
export type PlannedProject = { year: number; name: string; amount: Money };
export type TwoBudgetPlan = { everyday_monthly: Money; decum_rate_percent: number; projects: PlannedProject[]; spend_down?: boolean };
export type PlanRecord = { id: number; plan: Plan; updated_at: string; active: boolean };
export type CockpitOverrides = {
  spending_delta_percent: number; retirement_year_shift: number;
  first_year_market_shock_percent: number; extra_roth_conversion_cents: number;
};
export type PaycheckLine = {
  id: string; label: string; group: "income" | "withdrawal" | "cost" | "total"; annual: Money; monthly: Money;
};
export type CockpitReport = {
  paycheck: {
    year: number; upcoming_year: number; lines: PaycheckLine[];
    accounts: { account_id: number; name: string; bucket: Bucket; rmd: Money; withdrawal: Money }[];
  };
  tax_window: {
    joint: boolean; bracket_percent: number; ordinary_taxable: Money; bracket_floor: Money;
    bracket_ceiling: Money | null; bracket_room: Money | null; magi: Money; premium_year: number;
    irmaa_table_year: number; irmaa_applies: boolean; irmaa_tier: number; irmaa_floor: Money;
    next_irmaa_cliff: Money | null; irmaa_distance: Money | null; roth_conversion_headroom: Money;
  };
  guardrails: { id: string; title: string; status: "ok" | "watch" | "action"; summary: string; metric: string }[];
  horizon: {
    last_year: number; depleted_year: number | null; shortfall_year: number | null; ending_balance: Money;
    unshocked_ending_balance: Money; unshocked_depleted_year: number | null;
  };
  effective_tax_rate_percent: number | null; withdrawal_rate_percent: number | null; what_if_active: boolean;
  conversion_requested: Money; conversion_projected: Money;
};
export type ClaimingRequest = { primary_claim_age: number; spouse_claim_age?: number };
export type ClaimingStrategySummary = {
  id: "baseline" | "age_62" | "fra_67" | "age_70" | "custom"; label: string;
  primary_age: number | null; spouse_age: number | null;
  first_full_year_benefit: Money; lifetime_gross_ss: Money; lifetime_after_tax_ss: Money;
  lifetime_tax_and_irmaa_delta: Money; ending_net_worth: Money; ending_net_worth_delta: Money;
  breakeven_age_vs_62: number | null; survivor_annual_ss: Money | null;
};
export type SocialSecurityClaimingReport = {
  has_social_security: boolean; baseline_primary_age: number | null; baseline_spouse_age: number | null;
  uses_estimated_claim_dates: boolean; baseline: ClaimingStrategySummary | null; strategies: ClaimingStrategySummary[];
};
export type RothLadderStrategy =
  | { mode: "fill_bracket"; target_bracket_percent: number; respect_irmaa_cliff: boolean }
  | { mode: "stay_below_irmaa" }
  | { mode: "fixed_annual"; annual_cap: Money };
export type RothLadderRequest = { start_year: number; end_year: number; strategy: RothLadderStrategy };
type RothLadderTotals = {
  lifetime_tax: Money; lifetime_irmaa: Money; cumulative_rmd: Money; peak_rmd: Money;
  ending_net_worth: Money; ending_roth_share_percent: number | null;
};
type RothHeadroom = { marginal_federal_rate: number; federal_headroom: Money | null; irmaa_headroom: Money | null };
export type RothLadderReport = {
  request: RothLadderRequest; bracket_rates: number[]; total_converted: Money;
  baseline: RothLadderTotals; ladder: RothLadderTotals; uses_projected_roth_account: boolean;
  lifetime_tax_delta: Money; lifetime_irmaa_delta: Money; cumulative_rmd_delta: Money; peak_rmd_delta: Money;
  ending_net_worth_delta: Money;
  years: {
    year: number; ages: number[]; joint: boolean; planned_conversion: Money; irmaa_premium_year: number | null;
    baseline: RothHeadroom; ladder: RothHeadroom; tax_delta: Money; rmd_before: Money; rmd_after: Money;
  }[];
};
type HistoricalStressPreset = "stagflation_1966" | "dotcom_2000" | "gfc_2008";
export type StressScenario =
  | { preset: HistoricalStressPreset }
  | { preset: "custom"; year1_return_bps: number; year2_return_bps: number; inflation_spike_bps: number };
export type StressRequest = { scenario: StressScenario; guardrail_spending_cut_bps?: number | null };
type StressSummary = {
  ending_net_worth: Money; first_shortfall_year: number | null; funded_years: number;
  worst_drawdown_percent: number; cash_buffer_runway_years: number | null;
};
export type StressTestReport = {
  request: StressRequest; start_year: number; horizon_years: number;
  baseline: StressSummary; stressed: StressSummary;
  ending_net_worth_delta: Money; max_guardrail_cut_annual: Money;
  years: {
    year: number; ages: number[]; stock_return_percent: number; portfolio_return_percent: number; inflation_percent: number;
    guardrail_spending_cut: Money; planned_net_spendable: Money; stressed_net_spendable: Money; ending_portfolio_balance: Money;
  }[];
};
export type HealthcareRequest = {
  pre65_annual_per_person: Money;
  healthcare_excess_inflation_bps: number;
  ltc_start_age: number | null;
  ltc_years: number;
  ltc_annual_cost: Money;
};
export type HealthcareReport = {
  total_pre65_bridge_cost: Money;
  lifetime_healthcare_and_irmaa: Money;
  lifetime_healthcare_delta: Money;
  ending_net_worth: Money;
  ending_net_worth_delta: Money;
  baseline_first_shortfall_year: number | null;
  modeled_first_shortfall_year: number | null;
  recommended_ltc_reserve: Money;
  years: {
    year: number; age: number | null; pre65_bridge: Money; medicare_and_irmaa: Money;
    ltc_cost: Money; total_healthcare: Money; ending_balance: Money;
  }[];
};
export type DrawdownStrategyRequest = { what_if?: CockpitOverrides; include_spending_rules?: boolean };
export type DrawdownOptionSummary = {
  id: string; label: string; is_current: boolean;
  ending_net_worth: Money; ending_net_worth_delta: Money;
  lifetime_taxes: Money; lifetime_tax_delta: Money; lifetime_irmaa: Money; lifetime_rmds: Money;
  total_spending: Money; min_annual_spending: Money; first_shortfall_year: number | null;
};
export type DrawdownStrategyReport = {
  baseline_order_id: string; baseline_spending_rule: string;
  order_comparisons: DrawdownOptionSummary[]; spending_comparisons: DrawdownOptionSummary[];
  best_order_id: string; best_spending_rule_id: string;
};
export type RebalanceRefillRequest = {
  target_cash_months: number;
  drift_threshold_bps: number;
  prefer_tax_sheltered_rebalance: boolean;
};
export type RebalanceRefillReport = {
  current_cash: Money;
  current_cash_months: number | null;
  target_cash: Money;
  cash_gap: Money;
  cash_refill_steps: { source_bucket: string; amount: Money; tax_note: string; rationale: string }[];
  allocation_drifts: {
    asset_class: string; current_value: Money; target_value: Money;
    current_bps: number; target_bps: number; drift_bps: number;
    action: "trim" | "add" | "hold"; suggested_trade: Money; exceeds_band: boolean;
    preferred_trade_bucket: string | null;
  }[];
  has_allocation_policy: boolean;
  max_abs_drift_bps: number;
  rebalance_needed: boolean;
  summary_note: string;
};
export type GivingCapGainsRequest = {
  annual_giving: Money; bunch_years: number; use_qcd: boolean; extra_ltcg_harvest: Money;
};
export type GivingCapGainsReport = {
  plan_year: number; filing_joint: boolean; qcd_eligible: boolean; baseline_magi: Money;
  ltcg_zero_headroom: Money; ltcg_fifteen_headroom: Money;
  next_irmaa_cliff: Money | null; irmaa_headroom: Money | null;
  strategies: {
    id: string; label: string; eligible: boolean; total_gift_over_window: Money;
    tax_savings_vs_annual: Money; irmaa_savings_vs_annual: Money; net_after_tax_cost: Money; note: string;
  }[];
  cap_gain_preview: {
    harvest_amount: Money; tax_added: Money; effective_rate_bps: number;
    crosses_zero_bracket: boolean; crosses_irmaa_cliff: boolean;
  };
};
export type HarvestPlannerRequest = {
  min_loss_threshold: Money; marginal_tax_rate_bps: number; annual_ordinary_offset_cap: Money;
};
export type HarvestCandidateRow = {
  account_name: string; symbol: string; cost_basis: Money; market_value: Money; unrealized_loss: Money;
  wash_sale_risk: boolean; wash_sale_note: string; safe_after_date: string | null; estimated_tax_savings: Money;
};
export type HarvestPlannerReport = {
  as_of_date: string; taxable_holdings_scanned: number; candidates_found: number;
  total_harvestable_loss: Money; unmatched_harvestable_loss: Money; coverage_note: string; wash_sale_blocked_loss: Money;
  estimated_tax_savings: Money; ordinary_offset_used: Money; carryforward_loss: Money;
  candidates: HarvestCandidateRow[]; summary_note: string;
};
export type LegacyHeirRequest = {
  heir_marginal_tax_bps: number; heir_state_tax_bps: number; number_of_heirs: number; spread_years: number;
  conversion_shift_cents: Money; donor_conversion_tax_bps: number;
};
export type LegacyBucketRow = {
  bucket: string; gross_cents: Money; estimated_heir_tax_cents: Money; net_to_heirs_cents: Money; tax_treatment_note: string;
};
export type LegacyConversionComparison = {
  requested_shift_cents: Money; applied_shift_cents: Money; donor_tax_paid_cents: Money; heir_tax_saved_cents: Money;
  projected_net_bequest_cents: Money; net_family_bequest_delta_cents: Money; summary_note: string;
};
export type LegacyHeirReport = {
  as_of_year: number; combined_heir_tax_bps: number; number_of_heirs: number; spread_years: number;
  gross_bequest_cents: Money; taxable_cents: Money; pretax_cents: Money; roth_cents: Money; cash_cents: Money;
  buckets: LegacyBucketRow[]; total_heir_tax_cents: Money; net_after_tax_bequest_cents: Money; net_per_heir_cents: Money;
  annual_pretax_distribution_per_heir_cents: Money; conversion_comparison: LegacyConversionComparison | null; summary_note: string;
};
export type RmdScheduleRequest = {
  horizon_years: number; planned_annual_qcd_cents: Money; planned_annual_roth_conversion_cents: Money;
  expected_growth_bps: number; ytd_rmd_taken_cents: Money;
};
export type RmdScheduleYearRow = {
  year: number; owner_age: number | null; start_pretax_cents: Money; rmd_required_cents: Money;
  qcd_applied_cents: Money; taxable_rmd_cents: Money; roth_conversion_cents: Money; end_pretax_cents: Money;
};
export type RmdScheduleReport = {
  as_of_year: number; rmd_start_age: number; current_owner_age: number | null; starting_pretax_cents: Money;
  current_year_rmd_required_cents: Money; current_year_rmd_taken_cents: Money; current_year_rmd_remaining_cents: Money;
  potential_penalty_25pct_cents: Money; corrected_penalty_10pct_cents: Money;
  total_baseline_rmd_cents: Money; total_planned_rmd_cents: Money; total_qcd_applied_cents: Money;
  total_taxable_rmd_cents: Money; taxable_rmd_reduction_cents: Money; rows: RmdScheduleYearRow[]; summary_note: string;
};
export type SurvivorPenaltyRequest = {
  survivor_spending_ratio_bps: number; pre_transition_roth_conversion_cents: Money; withdrawal_rate_bps: number;
};
export type SurvivorConversionMitigation = {
  applied_conversion_cents: Money; estimated_annual_taxable_reduction_cents: Money;
  mitigated_survivor_tax_cents: Money; mitigated_survivor_irmaa_cents: Money;
  annual_tax_and_irmaa_saved_cents: Money; summary_note: string;
};
export type SurvivorPenaltyReport = {
  as_of_year: number; is_joint_plan: boolean;
  joint_spending_cents: Money; survivor_spending_cents: Money;
  joint_ss_income_cents: Money; survivor_ss_income_cents: Money; ss_income_drop_cents: Money;
  joint_federal_tax_cents: Money; survivor_federal_tax_cents: Money; federal_tax_delta_cents: Money;
  joint_irmaa_cents: Money; survivor_irmaa_cents: Money; irmaa_delta_cents: Money;
  total_tax_and_irmaa_jump_cents: Money; survivor_net_annual_gap_cents: Money;
  conversion_mitigation: SurvivorConversionMitigation | null; summary_note: string;
};
export type CashFlowCalendarRequest = {
  year?: number | null; opening_cash_buffer_cents?: Money | null;
  minimum_buffer_months: number; use_quarterly_estimated_tax: boolean;
};
export type CalendarMonthRow = {
  month: number; label: string; inflows_cents: Money; spending_cents: Money;
  medicare_and_irmaa_cents: Money; federal_tax_payment_cents: Money;
  net_cash_change_cents: Money; ending_cash_buffer_cents: Money;
  below_minimum_buffer: boolean; tax_due_label: string | null;
};
export type CashFlowCalendarReport = {
  year: number; opening_cash_buffer_cents: Money; minimum_buffer_cents: Money;
  total_inflows_cents: Money; total_spending_cents: Money;
  total_medicare_and_irmaa_cents: Money; total_federal_tax_cents: Money;
  lowest_cash_buffer_cents: Money; lowest_buffer_month: number;
  months_below_buffer: number; months: CalendarMonthRow[]; summary_note: string;
};
export type CheckInRequest = {
  overrides?: CockpitOverrides;
  roth_ladder?: RothLadderRequest;
  stress_test?: StressRequest;
  ss_claiming?: ClaimingRequest;
  healthcare?: HealthcareRequest;
  drawdown?: DrawdownStrategyRequest;
  rebalance?: RebalanceRefillRequest;
  giving?: GivingCapGainsRequest;
  harvest?: HarvestPlannerRequest;
  legacy?: LegacyHeirRequest;
  rmd_schedule?: RmdScheduleRequest;
  survivor?: SurvivorPenaltyRequest;
  calendar?: CashFlowCalendarRequest;
};
type SnapshotGuardrail = { id: string; label: string; status: CockpitReport["guardrails"][number]["status"] };
export type CheckInSnapshot = {
  schema: "aureum-checkin-snapshot/1"; generated_date: string; plan_name: string; upcoming_year: number;
  total_portfolio_cents: Money; taxable_cents: Money; pretax_cents: Money; roth_cents: Money; cash_cents: Money;
  annual_spending_cents: Money; withdrawal_rate_bps: number | null; effective_tax_rate_bps: number | null;
  roth_headroom_cents: Money | null; irmaa_headroom_cents: Money | null; guardrail_statuses: SnapshotGuardrail[];
};
export type CheckInPacket = { title: string; generated_date: string; markdown: string; html: string; snapshot: CheckInSnapshot };
type GuardrailTransition = {
  id: string; label: string; prior_status: SnapshotGuardrail["status"] | null;
  current_status: SnapshotGuardrail["status"] | null; changed: boolean;
};
export type CheckInSnapshotDiff = {
  prior_date: string; current_date: string; prior_plan_name: string; current_plan_name: string;
  portfolio_delta_cents: Money; portfolio_delta_bps: number | null;
  taxable_delta_cents: Money; pretax_delta_cents: Money; roth_delta_cents: Money; cash_delta_cents: Money;
  spending_delta_cents: Money; withdrawal_rate_delta_bps: number | null; effective_tax_rate_delta_bps: number | null;
  roth_headroom_delta_cents: Money | null; irmaa_headroom_delta_cents: Money | null;
  guardrail_changes: GuardrailTransition[]; markdown: string;
};
export type PlanTemplate = { plan: Plan; notes: string[] };
export type PlanYear = {
  year: number; ages: number[]; social_security: Money; other_income: Money; spending: Money; everyday: Money; decum: Money; projects: Money; irmaa: Money; medicare: Money; rmd: Money; conversions: Money;
  withdrawals: Partial<Record<Bucket, Money>>; withdrawn: Money; federal_tax: Money; state_tax: Money; income_tax: Money; agi: Money; taxable_social_security: Money; capital_gains: Money;
  shortfall: Money; ending: Partial<Record<Bucket, Money>>; ending_total: Money; ending_total_today: Money; return_percent: number;
};
export type EarlyConversion = { year: number; amount: Money; added_tax: Money; agi: Money };
export type PlanProjection = { years: PlanYear[]; starting_total: Money; runs_short: number | null; conversion_before_start: EarlyConversion | null; lifetime_tax: Money };
export type PlanBand = { year: number; ages: number[]; low: Money; median: Money; high: Money };
export type MonteCarlo = { paths: number; success_percent: number; bands: PlanBand[]; bad_case_runs_out: number | null; median_lifetime_tax: Money; median_spending: Money; low_spending: Money; decum_bands: PlanBand[] };

export type MoneyOutput = { currency: "USD"; amount: string; cents: string };
export type TaxEstimate = Record<string, MoneyOutput | string>;
export type TaxReport = { tax_year: number; projection_year?: number; available: boolean; gaps: string[]; limitations: string[]; estimate: TaxEstimate | null };
export type TierMonth = {
  month: string; recurring_income: Money; other_income: Money; invested_income: Money; everyday: Money; big_ticket: Money;
  left_after_everyday: Money; coverage_percent: number | null;
};
export type TierReport = { months: TierMonth[]; total: TierMonth; average_monthly_everyday: Money | null };
export type BigTicketCandidate = { transaction_id: number; date: string; description: string; category: string; account: string; amount: Money; moved: boolean; project_id: number | null };
export type DecumProject = { id: number; year: number; name: string; planned: Money; status: "idea" | "committed" | "done"; spent: Money; transactions: number };
export type DecumTransaction = { transaction_id: number; date: string; description: string; category: string; account: string; amount: Money };
export type DecumMonth = { month: string; recurring_income: Money; other_income: Money; everyday: Money; decum: Money; borrowed: Money; repaid: Money; loan_balance: Money; complete: boolean };
export type PlanDecum = { plan_id: number; plan_name: string; year: number; split: boolean; portfolio: Money; spending: Money; income: Money; decum: Money; tax: Money; from_portfolio: Money; rate_percent: number | null; explanation: string };
export type TwoBudgets = {
  year: number; months: DecumMonth[]; recurring_income: Money; other_income: Money; everyday: Money; everyday_left: Money; through: string | null;
  loan_start: Money; borrowed: Money; repaid: Money; loan_balance: Money; budget: Money | null; budget_from: string;
  spent: Money; not_in_projects: Money; left: Money | null; expected: Money; likely_unspent: Money | null; likely_unspent_percent: number | null;
  plan: PlanDecum | null; funding: DecumFunding[]; funded: Money; projects: DecumProject[]; unassigned: DecumTransaction[]; notes: string[];
};
export type TaxOutcome = {
  tax: MoneyOutput; withholding: MoneyOutput; estimates_paid: MoneyOutput; balance: MoneyOutput;
  required_annual_payment: MoneyOutput; safe_harbor: string; january_payment: MoneyOutput; balance_after_january: MoneyOutput; notes: string[];
};
export type TaxYearIncome = { social_security: Money; ordinary: Money; qualified_dividends: Money; capital_gains: Money };
export type TaxYearOutcome = {
  agi: Money; taxable_social_security: Money; taxable_income: Money; federal_tax: Money; state_tax: Money; total_tax: Money;
  ordinary_rate: number; gain_rate: number; irmaa_tier: number; irmaa_yearly: Money;
};
export type TaxYearHeadroom = {
  bracket_percent: number; next_bracket_percent: number | null; conversion_to_bracket_top: Money;
  conversion_to_next_irmaa: Money | null; conversion_to_senior_phaseout: Money | null;
  gains_at_zero: Money; gains_to_twenty: Money; gains_to_next_irmaa: Money | null; gains_to_surtax: Money;
};
export type TaxYearLine = {
  key: string; label: string; taxed_as: string; so_far: Money; rest_of_year: Money; total: Money; source: string; overridden: boolean;
};
export type TaxYearChoice = {
  key: string; title: string; explanation: string; conversion: Money;
  sale: { account: string; symbol: string; proceeds: Money; gain: Money } | null;
  outcome: TaxYearOutcome; added_tax: Money; added_irmaa: Money; cost_percent: number;
  lifetime: { lifetime_tax_change: Money; ending_change: Money } | null;
};
export type TaxYearSettings = {
  overrides: Record<string, Money>; qualified_percent?: number | null; focus_symbol?: string | null;
  target_percent?: number | null; custom_conversion?: Money | null; custom_sale?: Money | null;
  payments?: Record<string, string | null> | null;
};
export type TaxYear = {
  year: number; as_of: string; plan_name: string; lines: TaxYearLine[]; income: TaxYearIncome;
  outcome: TaxYearOutcome; headroom: TaxYearHeadroom; choices: TaxYearChoice[];
  recommended: string | null; recommendation: string;
  focus: { symbol: string; accounts: string[]; value: Money; basis: Money | null; share_percent: number; target_percent: number; target_value: Money } | null;
  taxable_symbols: string[];
  schedule: { year: number; proceeds: Money; gain: Money; added_tax: Money; remaining: Money }[];
  federal_payments: TaxOutcome; virginia_payments: TaxOutcome | null;
  household?: { state: string | null; state_tax_override_bps?: number | null };
  settings: TaxYearSettings; notes: string[];
};

export type StateEstimate = {
  code: string; used_override: boolean; no_income_tax: boolean;
  adjusted_gross_income: MoneyOutput; social_security_subtracted: MoneyOutput;
  standard_deduction: MoneyOutput; exemptions: MoneyOutput; age_deduction: MoneyOutput;
  taxable_income: MoneyOutput; tax: MoneyOutput;
};

export type TaxProjection = {
  federal: TaxReport; federal_outcome: TaxOutcome | null;
  virginia: Record<string, MoneyOutput> | null; virginia_outcome: TaxOutcome | null; limitations: string[];
  state: StateEstimate | null;
};

export type AccountCoverage = { account_id: number; account: string; first_date: string | null; last_date: string | null; transactions: number; gaps: [string, string][] };
export type BatchCoverage = { source_account_id: string; name: string; first_date: string | null; last_date: string | null; rows: number; gaps: { after: string; before: string; days: number }[] };
export type ImportSummary = {
  import_id: number | null; added: number; updated: number; skipped: number; pending_replaced: number;
  balances: number; holdings: number; new_accounts: string[]; categorized_by_rules: number; transfers_matched: number; categorized_by_merchant_list: number; categorized_by_suggester: number; income_streams_matched: number;
  warnings: string[]; coverage: AccountCoverage[];
};
export type SimplefinStatus = { connected: boolean; last_sync_at: string | null };
export type ImportPreview = { summary: ImportSummary; batch_coverage: BatchCoverage[] };
export type StarterPreview = {
  as_of: string; budget_month: string; bills: RecurringBill[];
  income: { transaction_id: number; kind: "paycheck" | "social_security" | "pension" | "dividend"; amount: Money; stream: IncomeStream; investment: boolean }[];
  budgets: { category_id: number; category: string; amount: Money }[];
  retirement_plan: PlanTemplate | null; retirement_note: string | null;
};
export type StarterSelection = {
  apply_bills: boolean; apply_income: boolean; apply_budgets: boolean; apply_retirement_plan: boolean;
  bill_keys?: string[]; income_transaction_ids?: number[]; budget_category_ids?: number[];
};
export type StarterApplied = { bills: number; income: number; budgets: number; retirement_plan_id: number | null };
export type ImportRecord = { id: number; source: string; file_name: string | null; imported_at: string; added: number; updated: number; skipped: number; warnings: string[] };
export type ImportFile = { name: string; text: string };
export type CsvMapping = {
  skip_lines: number; date_column: string; date_format: "ymd" | "mdy" | "dmy";
  amount: { kind: "signed"; column: string; negate: boolean } | { kind: "debit_credit"; debit: string; credit: string };
  description_column: string; id_column: string | null;
};
export type ImportRequest =
  | { kind: "finance_conversations"; files: ImportFile[] }
  | { kind: "finance_transactions"; response: ImportFile; profile: ImportFile | null }
  | { kind: "csv"; file: ImportFile; mapping: CsvMapping; target: { account_id?: number; name?: string; kind?: string; create_new?: boolean }; save_mapping_as: string | null }
  | { kind: "ofx"; file: ImportFile; account_id?: number }
  | { kind: "aureum"; file: ImportFile };

function importOfxCard(id: number, file: ImportFile, apply: boolean) {
  return invoke<ImportPreview>("update_account", { id, update: {}, ofxCard: { file, apply } });
}

export const api = {
  status: () => invoke<SessionStatus>("vault_status"),
  create: (passphrase: string) => invoke<SessionStatus>("create_vault", { passphrase }),
  unlock: (passphrase: string, mode?: "read-only" | "take-over", trimCutoffs?: LegacyTrimCutoff[]) =>
    invoke<SessionStatus>("unlock_vault", { passphrase, mode: mode ?? null, ...(trimCutoffs?.length ? { trimCutoffs } : {}) }),
  startSharing: (folder: string) => invoke<SessionStatus>("start_sharing", { folder }),
  useSharedVault: (folder: string) => invoke<SessionStatus>("use_shared_vault", { folder }),
  stopSharing: () => invoke<SessionStatus>("stop_sharing"),
  setSharingName: (name: string) => invoke<SessionStatus>("set_sharing_name", { name }),
  dismissSharingNotice: () => invoke<SessionStatus>("dismiss_sharing_notice"),
  lock: () => invoke<SessionStatus>("lock_vault"),
  touch: () => invoke<void>("touch_session"),
  backupNow: () => invoke<BackupInfo>("backup_now"),
  backups: () => invoke<BackupInfo[]>("list_backups"),
  restore: (id: string, passphrase: string, trimCutoffs?: LegacyTrimCutoff[]) =>
    invoke<SessionStatus>("restore_backup", { id, passphrase, trimCutoffs }),
  changePassphrase: (current: string, newPassphrase: string) => invoke<void>("change_passphrase", { current, newPassphrase }),

  accounts: () => invoke<Account[]>("accounts"),
  addAccount: (account: NewAccount) => invoke<number>("add_account", { account }),
  updateAccount: (id: number, update: AccountUpdate) => invoke<void>("update_account", { id, update }),
  deleteAccount: (id: number) => invoke<void>("delete_account", { id }),
  mergeAccounts: (from: number, into: number) => invoke<void>("merge_accounts", { from, into }),
  mergeAccountOverlaps: (from: number, into: number) => invoke<AccountMergeReview>("merge_account_overlaps", { from, into }),
  mergeAccountsReviewed: (from: number, into: number, generation: string, choices: MergeChoice[]) =>
    invoke<void>("merge_accounts_reviewed", { from, into, generation, choices }),
  balances: (accountId: number) => invoke<BalancePoint[]>("balances", { accountId }),
  setBalance: (accountId: number, asOf: string, balance: Money) => invoke<void>("set_balance", { accountId, asOf, balance }),
  deleteBalance: (accountId: number, asOf: string) => invoke<void>("delete_balance", { accountId, asOf }),

  transactions: (filter: TransactionFilter) => invoke<TransactionPage>("transactions", { filter }),
  updateTransaction: (id: number, update: TransactionUpdate) => invoke<void>("update_transaction", { id, update }),
  addTransaction: (transaction: NewTransaction) => invoke<number>("add_transaction", { transaction }),
  deleteTransaction: (id: number) => invoke<void>("delete_transaction", { id }),
  setSplits: (id: number, parts: { category_id: number | null; amount: Money; note?: string | null }[]) => invoke<void>("set_splits", { id, parts }),

  categories: () => invoke<Category[]>("categories"),
  addCategory: (name: string, parentId: number | null, kind: string) => invoke<number>("add_category", { name, parentId, kind }),
  renameCategory: (id: number, name: string) => invoke<void>("rename_category", { id, name }),
  setCategoryKind: (id: number, kind: string) => invoke<void>("set_category_kind", { id, kind }),
  deleteCategory: (id: number) => invoke<void>("delete_category", { id }),
  rules: () => invoke<Rule[]>("rules"),
  saveRule: (rule: Rule) => invoke<number>("save_rule", { rule }),
  deleteRule: (id: number) => invoke<void>("delete_rule", { id }),
  virtualSchedules: () => invoke<VirtualScheduleRow[]>("virtual_schedules"),
  saveVirtualSchedule: (schedule: VirtualSchedule) => invoke<number>("save_virtual_schedule", { schedule }),
  deleteVirtualSchedule: (id: number) => invoke<void>("delete_virtual_schedule", { id }),
  bigTicketFunding: (amount: Money) => invoke<Funding>("big_ticket_funding", { amount }),
  incomeWatch: () => invoke<IncomeWatch>("income_watch"),
  recurringBills: (today?: string) => invoke<RecurringBillsWatch>("recurring_bills", { today }),
  cashForecast: (options: { today?: string; days?: number; cushionCents?: number } = {}) =>
    invoke<CashForecast>("cash_forecast", options),
  moneyFlow: (month: string) => invoke<MoneyFlow>("money_flow", { month }),
  outlook: (lastYear: number) => invoke<Outlook>("outlook", { lastYear }),
  whatChanged: () => invoke<WhatChanged>("what_changed"),
  taxPacket: (year: number) => invoke<TaxPacket>("tax_packet", { year }),
  householdSummary: () => invoke<HouseholdSummary>("household_summary"),
  saveSummaryNotes: (notes: SummaryNotes) => invoke<HouseholdSummary>("save_summary_notes", { notes }),
  survivorView: () => invoke<SurvivorView>("survivor_view"),
  januaryReview: (year: number) => invoke<JanuaryReview>("january_review", { year }),
  saveReviewTargets: (year: number, everydayMonthly: Money, bigTicketYearly: Money) =>
    invoke<JanuaryReview>("save_review_targets", { year, everydayMonthly, bigTicketYearly }),
  rmdTracker: (year: number) => invoke<RmdTracker>("rmd_tracker", { year }),
  saveRmdFigures: (year: number, accountId: number, figures: RmdFigures) => invoke<RmdTracker>("save_rmd_figures", { year, accountId, figures }),
  saveTaxPacketFigures: (year: number, figures: PacketFigures) => invoke<TaxPacket>("save_tax_packet_figures", { year, figures }),
  markChangesSeen: () => invoke<void>("mark_changes_seen"),
  lumpyBills: () => invoke<LumpyBill[]>("lumpy_bills"),
  virtualEntries: (from: string, to: string, categoryId: number | null) => invoke<VirtualEntry[]>("virtual_entries", { from, to, categoryId }),
  runRules: (apply: boolean) => invoke<RuleRun>("run_rules", { apply }),
  reviewQueue: () => invoke<ReviewQueue>("review_queue"),
  categorizeGroup: (field: string, key: string, ids: number[], categoryId: number, always: boolean) => invoke<number>("categorize_group", { field, key, ids, categoryId, always }),
  addStarterRules: () => invoke<number>("add_starter_rules"),
  applyMerchantList: () => invoke<number>("apply_merchant_list"),
  categoryHealth: () => invoke<HealthProposal[]>("category_health"),
  acceptHealthProposal: (key: string, choice: HealthChoice) => invoke<number>("accept_health_proposal", { key, choice }),
  dismissHealthProposal: (key: string) => invoke<void>("dismiss_health_proposal", { key }),
  importAmazonOrders: (text: string, apply: boolean) => invoke<AmazonImport>("import_amazon_orders", { text, apply }),
  matchTransfers: (apply: boolean) => invoke<TransferMatch[]>("match_transfers", { apply }),
  saveMerchantNames: () => invoke<string>("save_merchant_names"),
  saveTransactionsCopy: (filter: TransactionFilter) => invoke<string>("save_transactions_copy", { filter }),
  guideSummary: (step: GuideStep) => invoke<{ step: string; text: string }>("guide_summary", { step }),
  guideAsk: (step: GuideStep, turns: GuideTurn[]) => invoke<GuideReply>("guide_ask", { step, turns }),
  guideApply: (previewId: string) => invoke<EditsPreview>("guide_apply", { previewId }),
  previewClaudeEdits: () => invoke<EditsPreview & { preview_id: string }>("preview_claude_edits"),
  applyClaudeEdits: (previewId: string) => invoke<EditsPreview>("apply_claude_edits", { previewId }),
  saveReviewCopy: (fromMonth: string, toMonth: string) => invoke<string>("save_review_copy", { fromMonth, toMonth }),
  checkRuleSuggestions: (text: string) => invoke<CheckedSuggestion[]>("check_rule_suggestions", { text }),
  applyEmpowerHints: (text: string) => invoke<EmpowerHints>("apply_empower_hints", { text }),
  empowerHistoryPlan: (text: string) => invoke<EmpowerAccountPlan[]>("empower_history_plan", { text }),
  importBalanceHistory: (text: string) => invoke<BalanceHistory>("import_balance_history", { text }),
  trimHistory: (before: string, apply: boolean) => invoke<HistoryTrim>("trim_history", { before, apply }),
  importEmpowerHistory: (text: string, choices: EmpowerChoice[]) => invoke<ImportSummary>("import_empower_history", { text, choices }),
  addRuleSuggestions: (suggestions: RuleSuggestion[]) => invoke<number>("add_rule_suggestions", { suggestions }),

  budget: (month: string) => invoke<BudgetReport>("budget_report", { month }),
  setBudget: (categoryId: number, month: string, amount: Money, rollover: boolean) => invoke<void>("set_budget", { categoryId, month, amount, rollover }),
  deleteBudget: (categoryId: number, month: string) => invoke<void>("delete_budget", { categoryId, month }),
  budgetsFromAverage: (month: string) => invoke<number>("budgets_from_average", { month }),
  copyBudgets: (from: string, to: string) => invoke<number>("copy_budgets", { from, to }),
  cashFlow: (from: string, to: string) => invoke<CashFlowMonth[]>("cash_flow", { from, to }),
  categoryTotals: (from: string, to: string) => invoke<CategoryTotal[]>("category_totals", { from, to }),
  netWorth: (from: string, to: string) => invoke<NetWorthPoint[]>("net_worth", { from, to }),

  investments: () => invoke<InvestmentSummary>("investments"),
  setHoldings: (accountId: number, asOf: string, rows: HoldingInput[]) => invoke<void>("set_holdings", { accountId, asOf, rows }),
  allocation: () => invoke<AllocationReport>("allocation"),
  allocationPolicy: () => invoke<AllocationPolicy>("allocation_policy"),
  setAllocationPolicy: (policy: AllocationPolicy) => invoke<void>("set_allocation_policy", { policy }),
  mixTarget: () => invoke<MixTarget | null>("mix_target"),
  setMixTarget: (target: MixTarget) => invoke<void>("set_mix_target", { target }),
  performance: () => invoke<PerformanceReport>("performance"),
  confirmLegacyReturnHistory: (firstRetained: string | null) => invoke<void>("confirm_legacy_return_history", { firstRetained }),
  setCostBasis: (accountId: number, symbol: string, quantity: string, costBasis: Money) => invoke<void>("set_cost_basis", { accountId, symbol, quantity, costBasis }),
  costBasisPreview: (text: string) => invoke<BasisPreview>("cost_basis_preview", { text }),
  saveCostBasis: (text: string, asOf: string, links: { account_number: string; account_id: number }[]) => invoke<number>("save_cost_basis", { text, asOf, links }),

  profile: () => invoke<ProfileStatus>("profile"),
  saveProfile: (profile: Profile) => invoke<void>("save_profile", { profile }),
  finishSetup: (profile: Profile, state: string | null, stateTaxOverrideBps: number | null, monthlySpendingFloor: Money | null) =>
    invoke<ProfileStatus>("finish_setup", { profile, state, stateTaxOverrideBps, monthlySpendingFloor }),
  /** Opens a freshly built demo household; opening it again starts it over. */
  openDemo: () => invoke<SessionStatus>("open_demo"),
  household: () => invoke<Household>("household"),
  saveHousehold: (household: Household) => invoke<void>("save_household", { household }),
  retirementPlans: () => invoke<PlanRecord[]>("retirement_plans"),
  retirementTemplate: () => invoke<PlanTemplate>("retirement_template"),
  saveRetirementPlan: (id: number, plan: Plan) => invoke<number>("save_retirement_plan", { id, plan }),
  deleteRetirementPlan: (id: number) => invoke<void>("delete_retirement_plan", { id }),
  setActiveRetirementPlan: (id: number) => invoke<void>("set_active_retirement_plan", { id }),
  decumHistory: () => invoke<DecumYear[]>("decum_history"),
  decumLimits: () => invoke<DecumLimits>("decum_limits"),
  saveDecumLimits: (limits: DecumLimits) => invoke<void>("save_decum_limits", { limits }),
  saveDecumFunding: (funding: DecumFunding) => invoke<number>("save_decum_funding", { funding }),
  deleteDecumFunding: (id: number) => invoke<void>("delete_decum_funding", { id }),
  planDecum: (years: number[]) => invoke<[PlanDecum[], string[]]>("plan_decum", { years }),
  retirementProjection: (plan: Plan) => invoke<PlanProjection>("retirement_projection", { plan }),
  decumulationCockpit: (plan: Plan, upcomingYear: number, overrides: CockpitOverrides) =>
    invoke<CockpitReport>("decumulation_cockpit", { plan, upcomingYear, overrides }),
  ssClaimingPreview: (plan: Plan, request?: ClaimingRequest) =>
    invoke<SocialSecurityClaimingReport>("ss_claiming_preview", { plan, request }),
  rothLadderPreview: (plan: Plan, upcomingYear: number, request?: RothLadderRequest) =>
    invoke<RothLadderReport>("roth_ladder_preview", { plan, upcomingYear, request }),
  stressTestPreview: (plan: Plan, upcomingYear: number, request: StressRequest) =>
    invoke<StressTestReport>("stress_test_preview", { plan, upcomingYear, request }),
  healthcarePreview: (plan: Plan, upcomingYear: number, request: HealthcareRequest) =>
    invoke<HealthcareReport>("healthcare_preview", { plan, upcomingYear, request }),
  drawdownStrategyPreview: (plan: Plan, upcomingYear: number, request: DrawdownStrategyRequest) =>
    invoke<DrawdownStrategyReport>("drawdown_strategy_preview", { plan, upcomingYear, request }),
  rebalanceRefillPreview: (plan: Plan, upcomingYear: number, request: RebalanceRefillRequest) =>
    invoke<RebalanceRefillReport>("rebalance_refill_preview", { plan, upcomingYear, request }),
  givingCapGainsPreview: (plan: Plan, upcomingYear: number, request: GivingCapGainsRequest) =>
    invoke<GivingCapGainsReport>("giving_capgains_preview", { plan, upcomingYear, request }),
  harvestPlannerPreview: (request: HarvestPlannerRequest) =>
    invoke<HarvestPlannerReport>("harvest_planner_preview", { request }),
  legacyHeirPreview: (plan: Plan, upcomingYear: number, request: LegacyHeirRequest) =>
    invoke<LegacyHeirReport>("legacy_heir_preview", { plan, upcomingYear, request }),
  rmdSchedulePreview: (plan: Plan, request: RmdScheduleRequest) =>
    invoke<RmdScheduleReport>("rmd_schedule_preview", { plan, request }),
  survivorPenaltyPreview: (plan: Plan, upcomingYear: number, request: SurvivorPenaltyRequest) =>
    invoke<SurvivorPenaltyReport>("survivor_penalty_preview", { plan, upcomingYear, request }),
  cashFlowCalendarPreview: (plan: Plan, upcomingYear: number, request: CashFlowCalendarRequest) =>
    invoke<CashFlowCalendarReport>("cash_flow_calendar_preview", { plan, upcomingYear, request }),
  checkinPacketPreview: (plan: Plan, upcomingYear: number, request?: CheckInRequest) =>
    invoke<CheckInPacket>("checkin_packet_preview", { plan, upcomingYear, request }),
  checkinSnapshotDiffPreview: (plan: Plan, upcomingYear: number, priorJson: string, request?: CheckInRequest) =>
    invoke<CheckInSnapshotDiff>("checkin_snapshot_diff_preview", { plan, upcomingYear, priorJson, request }),
  applyDecumulationCockpit: (id: number, plan: Plan, upcomingYear: number, overrides: CockpitOverrides) =>
    invoke<Plan>("apply_decumulation_cockpit", { id, plan, upcomingYear, overrides }),
  sustainableDecumRate: (plan: Plan) => invoke<number | null>("sustainable_decum_rate", { plan }),
  retirementMonteCarlo: (plan: Plan, seed: number) => invoke<MonteCarlo>("retirement_monte_carlo", { plan, seed }),
  taxFacts: () => invoke<unknown | null>("tax_facts"),
  saveTaxFacts: (facts: unknown) => invoke<void>("save_tax_facts", { facts }),
  taxProjection: (facts: unknown) => invoke<TaxProjection>("tax_projection", { facts }),
  taxYear: () => invoke<TaxYear>("tax_year"),
  setCategoryTier: (categoryId: number, tier: string | null) => invoke<void>("set_category_tier", { categoryId, tier }),
  setTransactionBigTicket: (transactionId: number, bigTicket: boolean | null) => invoke<void>("set_transaction_big_ticket", { transactionId, bigTicket }),
  setCategoryRecurring: (categoryId: number, recurring: boolean | null) => invoke<void>("set_category_recurring", { categoryId, recurring }),
  incomeStreams: () => invoke<IncomeStream[]>("income_streams"),
  saveIncomeStream: (stream: IncomeStream) => invoke<number>("save_income_stream", { stream }),
  deleteIncomeStream: (id: number) => invoke<void>("delete_income_stream", { id }),
  draftIncomeStreams: () => invoke<IncomeStream[]>("draft_income_streams"),
  matchIncomeStreams: () => invoke<number>("match_income_streams"),
  countTowardIncomeStream: (transactionId: number, streamId: number | null) => invoke<void>("count_toward_income_stream", { transactionId, streamId }),
  setEverydayInterest: (accountId: number, everyday: boolean) => invoke<void>("set_everyday_interest", { accountId, everyday }),
  everydayIncome: (month: string) => invoke<EverydayIncome>("everyday_income", { month }),
  twoBudgets: (year: number) => invoke<TwoBudgets>("two_budgets", { year }),
  saveDecumProject: (project: DecumProject) => invoke<number>("save_decum_project", { project }),
  decumProjects: (year: number) => invoke<DecumProject[]>("decum_projects", { year }),
  deleteDecumProject: (id: number) => invoke<void>("delete_decum_project", { id }),
  setTransactionDecumProject: (transactionId: number, projectId: number | null) => invoke<void>("set_transaction_decum_project", { transactionId, projectId }),
  draftTiers: (apply: boolean) => invoke<{ category_id: number; path: string }[]>("draft_tiers", { apply }),
  tierReport: (fromMonth: string, toMonth: string) => invoke<TierReport>("tier_report", { fromMonth, toMonth }),
  bigTicketCandidates: (from: string, to: string, threshold?: Money) => invoke<BigTicketCandidate[]>("big_ticket_candidates", { from, to, threshold: threshold ?? null }),
  saveTaxYearSettings: (settings: TaxYearSettings) => invoke<TaxYear>("save_tax_year_settings", { settings }),

  previewImport: (request: ImportRequest) => request.kind === "ofx" && request.account_id !== undefined
    ? importOfxCard(request.account_id, request.file, false)
    : invoke<ImportPreview>("preview_import", { request }),
  commitImport: (request: ImportRequest) => request.kind === "ofx" && request.account_id !== undefined
    ? importOfxCard(request.account_id, request.file, true).then(result => result.summary)
    : invoke<ImportSummary>("commit_import", { request }),
  importHistory: () => invoke<ImportRecord[]>("import_history"),
  previewPostImportStarter: () => invoke<StarterPreview>("preview_post_import_starter"),
  applyPostImportStarter: (selection: StarterSelection) => invoke<StarterApplied>("apply_post_import_starter", { selection }),
  coverage: () => invoke<AccountCoverage[]>("coverage"),
  csvColumns: (file: ImportFile, skipLines: number) => invoke<string[]>("csv_columns", { file, skipLines }),
  csvMappings: () => invoke<Record<string, CsvMapping>>("csv_mappings"),
  simplefinStatus: () => invoke<SimplefinStatus>("simplefin_status"),
  simplefinConnect: (setupToken: string) => invoke<SimplefinStatus>("simplefin_connect", { setupToken }),
  simplefinSync: () => invoke<ImportSummary>("simplefin_sync"),
  simplefinDisconnect: () => invoke<void>("simplefin_disconnect"),
  suggesterStatus: () => invoke<SuggesterStatus>("suggester_status"),
  setSuggesterProvider: (provider: string) => invoke<SuggesterStatus>("set_suggester_provider", { provider }),
  saveProviderKey: (provider: string, key: string) => invoke<SuggesterStatus>("save_provider_key", { provider, key }),
  setProviderModel: (provider: string, model: string) => invoke<SuggesterStatus>("set_provider_model", { provider, model }),
  suggestCategories: () => invoke<SuggestRun>("suggest_categories"),
};
