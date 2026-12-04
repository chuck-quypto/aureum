import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import type { CashFlowCalendarReport, CashFlowCalendarRequest, CheckInSnapshotDiff, HarvestPlannerReport, HarvestPlannerRequest, LegacyHeirReport, LegacyHeirRequest, RmdScheduleReport, RmdScheduleRequest, SurvivorPenaltyReport, SurvivorPenaltyRequest } from "../api";
import { api, type CheckInPacket, type CheckInRequest, type ClaimingRequest, type ClaimingStrategySummary, type CockpitOverrides, type CockpitReport, type DrawdownOptionSummary, type DrawdownStrategyReport, type DrawdownStrategyRequest, type GivingCapGainsReport, type GivingCapGainsRequest, type HealthcareReport, type HealthcareRequest, type Money as Amount, type Plan, type PlanRecord, type RebalanceRefillReport, type RebalanceRefillRequest, type RothLadderReport, type RothLadderStrategy, type SocialSecurityClaimingReport, type StressRequest, type StressScenario, type StressTestReport } from "../api";
import { formatUsd, isNegative, negate, parseUsd, toNumber } from "../money";
import { button, ErrorText, errorText, Field, input, Loading, Money, Panel, quiet, useAction } from "../ui";

const reset: CockpitOverrides = {
  spending_delta_percent: 0, retirement_year_shift: 0,
  first_year_market_shock_percent: 0, extra_roth_conversion_cents: 0,
};

const colors: Record<string, string> = {
  social_security: "bg-emerald-400", pension: "bg-teal-400", deferred_comp: "bg-green-300", other_income: "bg-lime-300",
  rmd: "bg-amber-300", cash: "bg-sky-300", taxable: "bg-sky-500", traditional: "bg-indigo-400", roth: "bg-violet-400", hsa: "bg-fuchsia-300",
};

const guardrailStyle = {
  ok: { label: "OK", color: "border-emerald-500/60 text-emerald-300" },
  watch: { label: "Watch", color: "border-amber-400/60 text-amber-200" },
  action: { label: "Action", color: "border-rose-400/60 text-rose-300" },
};

function Summary({ report }: { report: CockpitReport }) {
  const { paycheck, horizon, effective_tax_rate_percent: tax, withdrawal_rate_percent: draw } = report;
  const monthly = (id: string) => paycheck.lines.find(line => line.id === id)?.monthly;
  const difference = paycheck.lines.find(line => line.id === "difference");
  const shortfall = isNegative(difference?.annual);
  return <Panel title={paycheck.year === paycheck.upcoming_year ? `Next-year monthly paycheck · ${paycheck.year}` : `First retirement paycheck · ${paycheck.year}`}>
    <div className="grid items-end gap-4 sm:grid-cols-2 xl:grid-cols-[2fr_1.35fr_1fr_1fr]">
      <div>
        <p className="text-3xl font-semibold text-accent-text"><Money value={monthly("net_spendable")} /><span className="ml-1 text-base font-normal text-slate-300">/ month</span></p>
        <p className="mt-1 text-sm text-slate-300">Target <Money value={monthly("target")} /> / month</p>
        <p className={`text-sm ${shortfall ? "text-rose-300" : "text-emerald-300"}`}>
          {difference?.annual === "0.00" ? "Spending target covered" : <>
            <Money value={difference?.monthly === "0.00" ? difference.annual : difference?.monthly} />
            {difference?.monthly === "0.00" ? " / year " : " / month "}{shortfall ? "shortfall" : "surplus"}
          </>}
        </p>
      </div>
      <div>
        <p className="text-sm text-slate-400">Plan through {horizon.last_year}</p>
        <p className="mt-1 text-xl font-semibold"><Money value={horizon.ending_balance} /></p>
        <p className="text-xs text-slate-400">{horizon.shortfall_year != null ? `First shortfall in ${horizon.shortfall_year}` : "Projected ending balance"}</p>
        {horizon.depleted_year != null && <p className="text-xs text-slate-400">Savings reach $0 in {horizon.depleted_year}</p>}
      </div>
      <div>
        <p className="text-sm text-slate-400">Portfolio withdrawal rate</p>
        <p className="mt-1 text-xl font-semibold">{draw == null ? "N/A" : `${draw.toFixed(2)}%`}</p>
        <p className="text-xs text-slate-400">Planned draw / starting balance</p>
      </div>
      <div>
        <p className="text-sm text-slate-400">Effective income tax</p>
        <p className="mt-1 text-xl font-semibold">{tax == null ? "N/A" : `${tax.toFixed(2)}%`}</p>
        <p className="text-xs text-slate-400">Federal and state / projected AGI</p>
      </div>
    </div>
  </Panel>;
}

function Waterfall({ paycheck }: { paycheck: CockpitReport["paycheck"] }) {
  const funding = paycheck.lines.filter(line => line.id in colors && toNumber(line.annual) > 0);
  const headings = { income: "Guaranteed income", withdrawal: "Portfolio distributions", cost: "Tax and Medicare", total: "" };
  return <Panel title="Paycheck breakdown">
    {funding.length > 0 && <>
      <p className="mb-2 text-xs text-slate-400">Funding mix before taxes and Medicare</p>
      <div className="mb-4 flex h-3 overflow-hidden rounded-full bg-slate-800" aria-hidden="true">
        {funding.map(line => <span key={line.id} className={colors[line.id]} style={{ flex: `${toNumber(line.annual)} 1 0%` }} />)}
      </div>
    </>}
    <div className="overflow-x-auto">
      <table className="w-full text-sm" aria-label="Monthly and annual paycheck breakdown">
        <thead><tr><th scope="col">Source or cost</th><th scope="col" className="text-right">Monthly average</th><th scope="col" className="text-right">Annual</th></tr></thead>
        <tbody>{paycheck.lines.map((line, i) => <PaycheckRow key={line.id} line={line}
          heading={line.group !== paycheck.lines[i - 1]?.group ? headings[line.group] : ""} />)}</tbody>
      </table>
    </div>
    {paycheck.accounts.length > 0 && <details className="mt-4 text-sm">
      <summary className="cursor-pointer font-medium text-slate-200">Withdrawals by account</summary>
      <div className="mt-2 overflow-x-auto">
        <table className="w-full" aria-label="Annual withdrawals by account">
          <thead><tr><th scope="col">Account</th><th scope="col" className="text-right">Annual RMD</th><th scope="col" className="text-right">Other annual withdrawal</th></tr></thead>
          <tbody>{paycheck.accounts.map(account => <tr key={account.account_id}>
            <th scope="row">{account.name}</th>
            <td className="text-right"><Money value={account.rmd} /></td>
            <td className="text-right"><Money value={account.withdrawal} /></td>
          </tr>)}</tbody>
        </table>
      </div>
    </details>}
  </Panel>;
}

function PaycheckRow({ line, heading }: { line: CockpitReport["paycheck"]["lines"][number]; heading: string }) {
  const net = line.id === "net_spendable";
  const highlight = net ? "bg-accent-soft font-semibold text-accent-text" : line.group === "total" ? "font-semibold" : "";
  return <>
    {heading && <tr><th colSpan={3} className="bg-slate-800/60 text-xs font-semibold text-slate-200">{heading}</th></tr>}
    <tr className={highlight}>
      <th scope="row" className={net ? "font-semibold text-accent-text" : "text-slate-200"}>
        {colors[line.id] && <span className={`mr-2 inline-block h-2 w-2 rounded-sm ${colors[line.id]}`} aria-hidden="true" />}{line.label}
      </th>
      <td className="text-right"><Money value={line.monthly} /></td>
      <td className="text-right"><Money value={line.annual} /></td>
    </tr>
  </>;
}

function RoomMeter({ label, value, floor, ceiling }: { label: string; value: Amount; floor: Amount; ceiling: Amount | null }) {
  const min = toNumber(floor);
  const max = toNumber(ceiling);
  if (ceiling == null || max <= min) return null;
  return <meter className="h-3 w-full" aria-label={label} min={min} max={max} value={Math.min(max, Math.max(min, toNumber(value)))} />;
}

function TaxWindow({ report }: { report: CockpitReport }) {
  const tax = report.tax_window;
  return <Panel title="Federal bracket & Medicare IRMAA">
    <div className="space-y-4 text-sm">
      <div>
        <p className="font-medium">{tax.bracket_percent}% federal bracket <span className="text-xs text-slate-400">· {tax.joint ? "Married filing jointly" : "Single"}</span></p>
        <RoomMeter label="Income in the current federal bracket" value={tax.ordinary_taxable} floor={tax.bracket_floor} ceiling={tax.bracket_ceiling} />
        <p className="text-slate-300">{tax.bracket_room == null ? "Top federal bracket" : <><Money value={tax.bracket_room} /> of taxable income room</>}</p>
      </div>
      <div>
        <p className="font-medium">Medicare MAGI <Money value={tax.magi} /></p>
        {tax.irmaa_applies ? <>
          <RoomMeter label="MAGI in the current Medicare tier" value={tax.magi} floor={tax.irmaa_floor} ceiling={tax.next_irmaa_cliff} />
          <p className="text-slate-300">{tax.irmaa_distance == null ? "Top IRMAA tier" : <><Money value={tax.irmaa_distance} /> to the next cliff at <Money value={tax.next_irmaa_cliff} /></>}</p>
          <p className="mt-1 text-xs text-slate-400">{report.paycheck.year} income sets {tax.premium_year} premiums. Thresholds project the {tax.irmaa_table_year} table using plan inflation.</p>
        </> : <p className="text-slate-400">Zero people are projected to reach Medicare eligibility by {tax.premium_year}.</p>}
        <p className="mt-1 text-xs text-slate-400">Medicare MAGI includes tax-exempt interest. This plan estimates MAGI from adjusted gross income.</p>
      </div>
      <div className="border-t border-slate-700 pt-3">
        <p className="font-medium text-accent-text">Additional Roth conversion room <Money value={tax.roth_conversion_headroom} /></p>
        <p className="mt-1 text-xs text-slate-400">Within the modeled bracket and applicable Medicare tier, including the withdrawals needed to pay tax.</p>
      </div>
    </div>
  </Panel>;
}

function amountChange(delta: Amount) {
  if (delta === "0.00") return "No change";
  return isNegative(delta) ? `${formatUsd(negate(delta))} less` : `${formatUsd(delta)} more`;
}

const claimingTitle = "Social Security Claiming & Survivor Explorer";

type ComparisonSelections = Omit<CheckInRequest, "overrides">;
type ComparisonPreview = { onPreview: (selections: ComparisonSelections) => void };

function ClaimingComparison({ report, joint }: { report: SocialSecurityClaimingReport; joint: boolean }) {
  const columns = report.baseline ? [report.baseline, ...report.strategies] : report.strategies;
  const rows = [
    { label: "Primary claiming age", value: (s: ClaimingStrategySummary) => s.primary_age ?? "—" },
    ...(joint ? [{ label: "Spouse claiming age", value: (s: ClaimingStrategySummary) => s.spouse_age ?? "—" }] : []),
    { label: "Gross benefit in first full year", value: (s: ClaimingStrategySummary) => formatUsd(s.first_full_year_benefit) },
    { label: "Lifetime gross Social Security", value: (s: ClaimingStrategySummary) => formatUsd(s.lifetime_gross_ss) },
    { label: "Lifetime after-tax Social Security", value: (s: ClaimingStrategySummary) => formatUsd(s.lifetime_after_tax_ss) },
    { label: "Breakeven vs. Age 62", value: (s: ClaimingStrategySummary) => s.breakeven_age_vs_62 != null ? `Age ${s.breakeven_age_vs_62}` : s.id === "age_62" ? "—" : "No crossover", emphasis: true },
    { label: "Lifetime tax & IRMAA change", value: (s: ClaimingStrategySummary) => amountChange(s.lifetime_tax_and_irmaa_delta), emphasis: true },
    { label: "Ending net worth", value: (s: ClaimingStrategySummary) => formatUsd(s.ending_net_worth) },
    { label: "Ending net worth change", value: (s: ClaimingStrategySummary) => amountChange(s.ending_net_worth_delta), emphasis: true },
    ...(joint ? [{ label: "Survivor Social Security per year", value: (s: ClaimingStrategySummary) => formatUsd(s.survivor_annual_ss), emphasis: true }] : []),
  ];
  return <div className="mt-4 overflow-x-auto" role="region" aria-label="Claiming age comparison" tabIndex={0}>
    <table aria-label="Social Security claiming strategies" className="w-full whitespace-nowrap text-sm">
      <thead><tr>
        <th scope="col">Measure</th>
        {columns.map(s => <th scope="col" key={s.id} className="text-right">{s.label}</th>)}
      </tr></thead>
      <tbody>{rows.map(row => <tr key={row.label}>
        <th scope="row">{row.label}</th>
        {columns.map(s => <td key={s.id} className={`text-right tabular-nums ${row.emphasis ? "font-semibold text-slate-100" : ""}`}>
          {row.value(s)}
        </td>)}
      </tr>)}</tbody>
    </table>
  </div>;
}

function ClaimingControls({ plan, initial, onPreview }: { plan: Plan; initial: SocialSecurityClaimingReport } & ComparisonPreview) {
  const [report, setReport] = useState(initial);
  const [changed, setChanged] = useState(false);
  const preview = useAction();
  const joint = plan.people.length === 2 && plan.filing_status !== "single";
  const primaryAge = initial.baseline_primary_age ?? 67;
  const submit = async (form: HTMLFormElement) => {
    const values = new FormData(form);
    const spouse = values.get("spouse_claim_age");
    const request: ClaimingRequest = { primary_claim_age: Number(values.get("primary_claim_age") ?? primaryAge) };
    if (spouse) request.spouse_claim_age = Number(spouse);
    const next = await preview.run(() => api.ssClaimingPreview(plan, request));
    if (next) {
      setReport(next);
      setChanged(false);
      onPreview({ ss_claiming: request });
    }
  };
  return <>
    <p className="mb-3 text-sm text-slate-300">Compare claiming ages with your saved plan using a full retirement age of 67.</p>
    <form onSubmit={event => { event.preventDefault(); void submit(event.currentTarget); }} onChange={() => { setChanged(true); preview.setError(""); }}>
      <fieldset disabled={preview.busy} className="flex flex-wrap items-end gap-3">
        <Field label="Primary claiming age">
          <input name="primary_claim_age" type="number" min={62} max={70} step={1} required className={`${input} w-28`}
            defaultValue={initial.baseline_primary_age ?? undefined} placeholder={initial.baseline_primary_age == null ? "No benefit" : undefined}
            disabled={initial.baseline_primary_age == null} />
        </Field>
        {joint && <Field label="Spouse claiming age (optional)">
          <input name="spouse_claim_age" type="number" min={62} max={70} step={1} className={`${input} w-28`}
            placeholder={initial.baseline_spouse_age == null ? "No benefit" : "Saved age"} disabled={initial.baseline_spouse_age == null} />
        </Field>}
        <button type="submit" className={button}>Preview custom ages</button>
      </fieldset>
      <div className="mt-2 text-xs text-slate-400" role="status">
        {preview.busy ? "Updating comparison…" : changed && report.strategies.some(s => s.id === "custom") ? "Preview again to compare the edited ages." : ""}
      </div>
      <ErrorText>{preview.error}</ErrorText>
    </form>
    <ClaimingComparison report={report} joint={joint} />
    <p className="mt-3 text-xs text-slate-400">
      Totals cover {plan.first_year}–{plan.first_year + plan.years - 1} in each year’s dollars. Breakeven shows the primary person’s age at year-end when cumulative gross benefits in that window catch up to Age 62.
      After-tax benefits subtract the federal and state income tax attributable to Social Security. Changes in cost and net worth compare with the saved plan.
      {joint && " The survivor figure annualizes the largest modeled monthly benefit for either spouse."}
    </p>
    {report.uses_estimated_claim_dates && <p className="mt-2 text-xs text-amber-200">
      Check birth dates in Household and benefit start months in your plan’s Income tab. The preview estimates missing birth months from the first saved payment and limits inferred ages to 62–70.
    </p>}
  </>;
}

function SocialSecurityExplorer({ plan, onPreview }: { plan: Plan } & ComparisonPreview) {
  const hasStreams = plan.income.some(stream => stream.kind === "social_security");
  const [response, setResponse] = useState<{ plan: Plan; report?: SocialSecurityClaimingReport; error?: string }>();
  useEffect(() => {
    if (!hasStreams) return;
    let stale = false;
    api.ssClaimingPreview(plan).then(
      report => { if (!stale) setResponse({ plan, report }); },
      error => { if (!stale) setResponse({ plan, error: errorText(error) }); },
    );
    return () => { stale = true; };
  }, [plan, hasStreams]);
  const current = response?.plan === plan ? response : undefined;
  return <section aria-label={claimingTitle}>
    <Panel title={claimingTitle}>
      {(!hasStreams || current?.report?.has_social_security === false) && <p className="text-sm text-slate-300">
        Add a Social Security stream under Income in the saved plan to compare claiming ages.
      </p>}
      <Loading when={hasStreams && !current} />
      <ErrorText>{current?.error}</ErrorText>
      {current?.report?.has_social_security && <ClaimingControls plan={plan} initial={current.report} onPreview={onPreview} />}
    </Panel>
  </section>;
}

function LadderResults({ report }: { report: RothLadderReport }) {
  const { baseline, ladder, request, years } = report;
  const share = (value: number | null) => value == null ? "N/A" : `${value.toFixed(1)}%`;
  const cards = [
    { label: "Lifetime income tax (federal + state)", before: formatUsd(baseline.lifetime_tax), after: formatUsd(ladder.lifetime_tax), change: amountChange(report.lifetime_tax_delta) },
    { label: "Lifetime Medicare IRMAA", before: formatUsd(baseline.lifetime_irmaa), after: formatUsd(ladder.lifetime_irmaa), change: amountChange(report.lifetime_irmaa_delta) },
    { label: "Peak annual RMD", before: formatUsd(baseline.peak_rmd), after: formatUsd(ladder.peak_rmd), change: amountChange(report.peak_rmd_delta) },
    { label: "Cumulative RMDs", before: formatUsd(baseline.cumulative_rmd), after: formatUsd(ladder.cumulative_rmd), change: amountChange(report.cumulative_rmd_delta) },
    { label: "Ending plan balance", before: formatUsd(baseline.ending_net_worth), after: formatUsd(ladder.ending_net_worth), change: amountChange(report.ending_net_worth_delta) },
    { label: "Ending Roth share of savings", before: share(baseline.ending_roth_share_percent), after: share(ladder.ending_roth_share_percent), change: null },
  ];
  return <div className="mt-5 space-y-3">
    <h3 className="font-semibold">Baseline vs. Ladder</h3>
    <p className="text-sm text-slate-300"><Money value={report.total_converted} /> in additional conversions, {request.start_year}–{request.end_year}. Lifetime totals run through {years.at(-1)?.year} in each year’s dollars.</p>
    {report.uses_projected_roth_account && <p className="text-sm text-slate-300">The preview models a new Roth account using the first Traditional account’s investment mix.</p>}
    <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
      {cards.map(card => <article key={card.label} className="rounded-lg border border-slate-700 p-3">
        <h4 className="text-sm text-slate-300">{card.label}</h4>
        <p className="mt-1 text-lg font-semibold">{card.change ?? `${card.before} → ${card.after}`}</p>
        {card.change != null && <p className="mt-1 flex flex-wrap gap-x-3 text-xs text-slate-300"><span>Baseline {card.before}</span><span>Ladder {card.after}</span></p>}
      </article>)}
    </div>
    <details className="rounded-lg border border-slate-700 p-3 text-sm">
      <summary className="cursor-pointer font-medium">Year-by-year conversions and headroom</summary>
      <p className="mt-2 text-xs text-slate-300">Pairs show baseline → ladder. Federal headroom is ordinary taxable income room. Estimated Medicare MAGI uses projected AGI and sets premiums two years later.</p>
      <div className="mt-2 overflow-x-auto" tabIndex={0}>
        <table className="w-full whitespace-nowrap" aria-label="Annual Roth conversion and tax headroom">
          <thead><tr>
            <th scope="col">Year</th><th scope="col">Age</th><th scope="col">Filing</th><th scope="col">Conversion added</th>
            <th scope="col">Federal bracket</th><th scope="col">Federal headroom</th>
            <th scope="col">IRMAA headroom</th><th scope="col">Premium year</th><th scope="col">Income tax change</th><th scope="col">RMD</th>
          </tr></thead>
          <tbody>{years.map(row => {
            const federal = (room: Amount | null) => room == null ? "Top bracket" : formatUsd(room);
            const irmaa = (room: Amount | null) => room == null ? "Top tier" : formatUsd(room);
            return <tr key={row.year}>
              <th scope="row">{row.year}</th><td>{row.ages.join(" / ")}</td><td>{row.joint ? "Joint" : "Single"}</td>
              <td><Money value={row.planned_conversion} /></td>
              <td>{row.baseline.marginal_federal_rate}% → {row.ladder.marginal_federal_rate}%</td>
              <td>{federal(row.baseline.federal_headroom)} → {federal(row.ladder.federal_headroom)}</td>
              <td>{row.irmaa_premium_year == null ? "N/A" : `${irmaa(row.baseline.irmaa_headroom)} → ${irmaa(row.ladder.irmaa_headroom)}`}</td>
              <td>{row.irmaa_premium_year ?? "N/A"}</td>
              <td>{amountChange(row.tax_delta)}</td>
              <td><Money value={row.rmd_before} /> → <Money value={row.rmd_after} /></td>
            </tr>;
          })}</tbody>
        </table>
      </div>
    </details>
  </div>;
}

type PlanPreviewProps = { plan: Plan; upcomingYear: number };

function LadderControls({ plan, upcomingYear, initial, onPreview }: PlanPreviewProps & { initial: RothLadderReport } & ComparisonPreview) {
  const [report, setReport] = useState(initial);
  const [start, setStart] = useState(String(initial.request.start_year));
  const [end, setEnd] = useState(String(initial.request.end_year));
  const [mode, setMode] = useState<RothLadderStrategy["mode"]>(initial.request.strategy.mode);
  const fill = initial.request.strategy.mode === "fill_bracket" ? initial.request.strategy : null;
  const [target, setTarget] = useState(fill?.target_bracket_percent ?? initial.bracket_rates[0]);
  const [capIrmaa, setCapIrmaa] = useState(fill?.respect_irmaa_cliff ?? true);
  const [cap, setCap] = useState("");
  const [changed, setChanged] = useState(false);
  const preview = useAction();
  const lastYear = plan.first_year + plan.years - 1;
  const control = `${input} w-full`;
  const submit = async () => {
    const start_year = Number(start);
    const end_year = Number(end);
    if (!Number.isInteger(start_year) || !Number.isInteger(end_year) ||
        start_year < plan.first_year || end_year > lastYear || start_year > end_year) {
      preview.setError(`Choose an ordered year range within ${plan.first_year}–${lastYear}.`);
      return;
    }
    const annualCap = parseUsd(cap);
    let strategy: RothLadderStrategy;
    if (mode === "fixed_annual") {
      if (annualCap == null || isNegative(annualCap)) {
        preview.setError("Enter a nonnegative dollar amount with up to two decimal places.");
        return;
      }
      strategy = { mode, annual_cap: annualCap };
    } else if (mode === "fill_bracket") {
      strategy = { mode, target_bracket_percent: target, respect_irmaa_cliff: capIrmaa };
    } else {
      strategy = { mode };
    }
    const next = await preview.run(() => api.rothLadderPreview(plan, upcomingYear, { start_year, end_year, strategy }));
    if (next) {
      setReport(next);
      setChanged(false);
      onPreview({ roth_ladder: next.request });
    }
  };
  return <>
    <p className="mb-3 text-sm text-slate-300">Compare additional Roth conversions against the saved plan.</p>
    {initial.uses_projected_roth_account && plan.roth_conversions.length > 0 &&
      <p className="mb-3 text-sm text-slate-300">The saved conversion schedule needs a Roth account in the plan to contribute to the baseline.</p>}
    <form onSubmit={event => { event.preventDefault(); void submit(); }} onChange={() => { setChanged(true); preview.setError(""); }}>
      <fieldset disabled={preview.busy} className="space-y-3">
        <div className="grid gap-3 text-sm sm:grid-cols-2 lg:grid-cols-4">
          <label>Strategy<select name="strategy" className={control} value={mode} onChange={e => setMode(e.currentTarget.value as RothLadderStrategy["mode"])}>
            <option value="fill_bracket">Fill a federal bracket</option>
            <option value="stay_below_irmaa">Stay below the next IRMAA tier</option>
            <option value="fixed_annual">Fixed annual conversion</option>
          </select></label>
          <label>Start year<input name="start_year" type="number" required min={plan.first_year} max={lastYear} className={control} value={start} onChange={e => setStart(e.currentTarget.value)} /></label>
          <label>End year<input name="end_year" type="number" required min={plan.first_year} max={lastYear} className={control} value={end} onChange={e => setEnd(e.currentTarget.value)} /></label>
          {mode === "fill_bracket" && <label>Federal bracket ceiling<select name="target_bracket_percent" className={control} value={target} onChange={e => setTarget(Number(e.currentTarget.value))}>
            {initial.bracket_rates.map(rate => <option key={rate} value={rate}>{rate}%</option>)}
          </select></label>}
          {mode === "fixed_annual" && <label>Annual conversion cap<input name="annual_cap" inputMode="decimal" required className={control} value={cap} onChange={e => setCap(e.currentTarget.value)} /></label>}
        </div>
        {mode === "fill_bracket" && <label className="flex items-center gap-2 text-sm">
          <input type="checkbox" name="respect_irmaa_cliff" checked={capIrmaa} onChange={e => setCapIrmaa(e.currentTarget.checked)} /> Cap at the next applicable IRMAA tier
        </label>}
        {mode === "stay_below_irmaa" && <p className="text-sm text-slate-300">Conversions are scheduled only in years with an applicable next Medicare tier.</p>}
        <div className="flex flex-wrap items-center gap-3">
          <button className={button} type="submit">Preview ladder</button>
          <span role="status" className="text-sm text-slate-300">{preview.busy ? "Updating projection…" : changed ? "Showing the last preview. Run a preview for the selected inputs." : ""}</span>
        </div>
      </fieldset>
      <ErrorText>{preview.error}</ErrorText>
    </form>
    <LadderResults report={report} />
  </>;
}

const ladderTitle = "Roth Conversion Ladder & Tax Headroom";

function RothLadder({ plan, upcomingYear, onPreview }: PlanPreviewProps & ComparisonPreview) {
  const [response, setResponse] = useState<PlanPreviewProps & { report?: RothLadderReport; error?: string }>();
  useEffect(() => {
    let stale = false;
    api.rothLadderPreview(plan, upcomingYear).then(
      report => { if (!stale) setResponse({ plan, upcomingYear, report }); },
      error => { if (!stale) setResponse({ plan, upcomingYear, error: errorText(error) }); },
    );
    return () => { stale = true; };
  }, [plan, upcomingYear]);
  const current = response?.plan === plan && response.upcomingYear === upcomingYear ? response : undefined;
  return <section aria-label={ladderTitle}>
    <Panel title={ladderTitle}>
      <Loading when={!current} />
      <ErrorText>{current?.error}</ErrorText>
      {current?.report && <LadderControls plan={plan} upcomingYear={upcomingYear} initial={current.report} onPreview={onPreview} />}
    </Panel>
  </section>;
}

const stressTitle = "Stress-Test & Guardrail Explorer";
const stressPresets: Record<StressScenario["preset"], string> = {
  stagflation_1966: "1966 Stagflation",
  dotcom_2000: "2000 Dot-Com",
  gfc_2008: "2008 GFC",
  custom: "Custom Shock",
};

function StressResults({ report }: { report: StressTestReport }) {
  const { baseline, stressed, horizon_years: horizon, start_year: start } = report;
  const cutBps = report.request.guardrail_spending_cut_bps ?? 0;
  const runway = (years: number | null) => years == null ? "No draw needed" : years >= horizon ? "Covers full horizon" : `${years.toFixed(1)} years`;
  const cards = [
    { label: "Ending plan balance", before: formatUsd(baseline.ending_net_worth), after: formatUsd(stressed.ending_net_worth), detail: amountChange(report.ending_net_worth_delta) },
    { label: "First shortfall year", before: baseline.first_shortfall_year ?? "None", after: stressed.first_shortfall_year ?? "None" },
    { label: "Years funded before a shortfall", before: `${baseline.funded_years} / ${horizon}`, after: `${stressed.funded_years} / ${horizon}` },
    { label: "Worst balance drawdown", before: `${baseline.worst_drawdown_percent.toFixed(1)}%`, after: `${stressed.worst_drawdown_percent.toFixed(1)}%`, detail: "Peak to trough, including withdrawals" },
    { label: "Cash-buffer runway", before: runway(baseline.cash_buffer_runway_years), after: runway(stressed.cash_buffer_runway_years) },
    { label: "Largest temporary spending cut", before: formatUsd("0.00"), after: formatUsd(report.max_guardrail_cut_annual) },
  ];
  const percent = (value: number) => `${Number(value.toFixed(2))}%`;
  return <div className="mt-5 space-y-3">
    <h3 className="font-semibold">Baseline vs. Stress-Test</h3>
    <p className="text-sm text-slate-300">{stressPresets[report.request.scenario.preset]} · {start}–{start + horizon - 1} · Projected dollars
      {cutBps > 0 && ` · ${percent(cutBps / 100)} cut allowed`}
    </p>
    <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
      {cards.map(card => <article key={card.label} className="rounded-lg border border-slate-700 p-3">
        <h4 className="text-sm text-slate-300">{card.label}</h4>
        <div className="mt-2 grid grid-cols-2 gap-2">
          <div><p className="text-xs text-slate-400">Baseline</p><p className="font-semibold">{card.before}</p></div>
          <div><p className="text-xs text-slate-400">Stress test</p><p className="font-semibold">{card.after}</p></div>
        </div>
        {card.detail && <p className="mt-2 text-xs text-slate-300">{card.detail}</p>}
      </article>)}
    </div>
    <p className="text-xs text-slate-400">Runway estimates how long opening cash and taxable balances could cover planned withdrawals beyond RMDs, assuming zero growth on the buffer.</p>
    <details className="rounded-lg border border-slate-700 p-3 text-sm">
      <summary className="cursor-pointer font-medium">Year-by-year shock window</summary>
      <div className="mt-2 overflow-x-auto" tabIndex={0}>
        <table className="w-full whitespace-nowrap text-right" aria-label="Annual shock window">
          <thead><tr>
            <th scope="col">Year</th><th scope="col">Age</th><th scope="col">Stock return</th><th scope="col">Portfolio return</th>
            <th scope="col">Inflation</th><th scope="col">Spending cut</th><th scope="col">Planned annual paycheck</th>
            <th scope="col">Stressed annual paycheck</th><th scope="col">Ending portfolio</th>
          </tr></thead>
          <tbody>{report.years.map(row => <tr key={row.year}>
            <th scope="row">{row.year}</th><td>{row.ages.join(" / ")}</td><td>{percent(row.stock_return_percent)}</td>
            <td>{percent(row.portfolio_return_percent)}</td><td>{percent(row.inflation_percent)}</td>
            <td><Money value={row.guardrail_spending_cut} /></td><td><Money value={row.planned_net_spendable} /></td>
            <td><Money value={row.stressed_net_spendable} /></td><td><Money value={row.ending_portfolio_balance} /></td>
          </tr>)}</tbody>
        </table>
      </div>
      <p className="mt-2 text-xs text-slate-400">Paychecks show annual income and withdrawals after taxes and Medicare.</p>
    </details>
  </div>;
}

function StressExplorer({ plan, upcomingYear, onPreview }: PlanPreviewProps & ComparisonPreview) {
  const [preset, setPreset] = useState<StressScenario["preset"]>("stagflation_1966");
  const [useCut, setUseCut] = useState(false);
  const [changed, setChanged] = useState(false);
  const [response, setResponse] = useState<(PlanPreviewProps & { report: StressTestReport })>();
  const preview = useAction();
  const report = response?.plan === plan && response.upcomingYear === upcomingYear ? response.report : undefined;
  const submit = async (form: HTMLFormElement) => {
    const values = new FormData(form);
    const bps = (name: string) => Math.round(Number(values.get(name)) * 100);
    const scenario: StressScenario = preset === "custom"
      ? { preset, year1_return_bps: bps("year1_return_percent"), year2_return_bps: bps("year2_return_percent"), inflation_spike_bps: bps("inflation_spike_percent") }
      : { preset };
    const request: StressRequest = useCut ? { scenario, guardrail_spending_cut_bps: bps("cut_percent") } : { scenario };
    const next = await preview.run(() => api.stressTestPreview(plan, upcomingYear, request));
    if (next) {
      setResponse({ plan, upcomingYear, report: next });
      setChanged(false);
      onPreview({ stress_test: next.request });
    }
  };
  const control = `${input} w-full`;
  return <section aria-label={stressTitle}>
    <Panel title={stressTitle}>
      <p className="mb-3 text-sm text-slate-300">Explore illustrative market shocks starting in {Math.max(plan.first_year, upcomingYear)} using the saved plan and latest balances.</p>
      <form onSubmit={event => { event.preventDefault(); void submit(event.currentTarget); }} onChange={() => { setChanged(true); preview.setError(""); }}>
        <fieldset disabled={preview.busy} className="space-y-3">
          <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
            <Field label="Scenario"><select name="preset" className={control} value={preset} onChange={e => setPreset(e.currentTarget.value as StressScenario["preset"])}>
              {Object.entries(stressPresets).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
            </select></Field>
            {preset === "custom" && <>
              <Field label="Year 1 stock return (%)">
                <input name="year1_return_percent" type="number" required min={-60} max={30} step={0.01} defaultValue={-30} className={control} />
              </Field>
              <Field label="Year 2 stock return (%)">
                <input name="year2_return_percent" type="number" required min={-60} max={30} step={0.01} defaultValue={-15} className={control} />
              </Field>
              <Field label="Added inflation in years 1 and 2 (percentage points)">
                <input name="inflation_spike_percent" type="number" required min={0} max={12} step={0.01} defaultValue={5} className={control} />
              </Field>
            </>}
          </div>
          <label className="flex items-center gap-2 text-sm">
            <input name="apply_cut" type="checkbox" checked={useCut} onChange={e => setUseCut(e.currentTarget.checked)} /> Allow a temporary guardrail spending cut
          </label>
          {useCut && <div className="grid items-center gap-3 sm:grid-cols-[12rem_1fr]">
            <Field label="Spending cut (%)">
              <input name="cut_percent" type="number" required min={0} max={25} step={0.01} defaultValue={10} className={control} />
            </Field>
            <p className="text-xs text-slate-400">
              During shock years, the cut applies when the opening balance is more than {plan.spending?.guardrail_percent ?? 20}% below the baseline.
              {plan.two_budgets ? " It trims Decum above planned projects and protects Everyday spending." : " It trims the annual spending target."}
            </p>
          </div>}
          <div className="flex flex-wrap items-center gap-3">
            <button className={button} type="submit">Run stress test</button>
            <span role="status" className="text-sm text-slate-300">{preview.busy ? "Running stress test…" : report && changed ? "Run again to preview these changes." : ""}</span>
          </div>
        </fieldset>
        <ErrorText>{preview.error}</ErrorText>
      </form>
      {report && <StressResults report={report} />}
    </Panel>
  </section>;
}

const healthcareTitle = "Healthcare & LTC Cushion";

function HealthcareResults({ report, dollarsYear }: { report: HealthcareReport; dollarsYear: number }) {
  const cards = [
    { label: "Pre-65 bridge total", value: formatUsd(report.total_pre65_bridge_cost) },
    { label: "Lifetime healthcare & IRMAA", value: amountChange(report.lifetime_healthcare_delta),
      detail: `${formatUsd(report.lifetime_healthcare_and_irmaa)} modeled total` },
    { label: "Ending net worth impact", value: amountChange(report.ending_net_worth_delta),
      detail: `${formatUsd(report.ending_net_worth)} projected ending balance` },
    { label: "Recommended LTC reserve", value: formatUsd(report.recommended_ltc_reserve),
      detail: `In ${dollarsYear} dollars with no real investment growth assumed` },
    { label: "First shortfall year", value: report.modeled_first_shortfall_year ?? "None projected",
      detail: `Baseline ${report.baseline_first_shortfall_year ?? "has no projected shortfall"}` },
  ];
  return <div className="mt-5 space-y-3">
    <h3 className="font-semibold">Baseline vs. modeled healthcare</h3>
    <p className="text-sm text-slate-300">Costs and balances are in projected dollars. The reserve covers LTC years within the plan.</p>
    <dl className="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
      {cards.map(card => <div key={card.label} className="rounded-lg border border-slate-700 p-3">
        <dt className="text-sm text-slate-300">{card.label}</dt>
        <dd className="mt-1 text-lg font-semibold tabular-nums">{card.value}</dd>
        {card.detail && <dd className="text-xs text-slate-400">{card.detail}</dd>}
      </div>)}
    </dl>
    <details>
      <summary className="cursor-pointer text-sm font-medium">Annual milestones and LTC years</summary>
      <div className="mt-2 overflow-x-auto">
        <table className="w-full whitespace-nowrap text-sm" aria-label="Healthcare costs by milestone year">
          <thead><tr>
            <th scope="col">Year</th><th scope="col">Primary age</th>
            {["Pre-65 bridge", "Medicare & IRMAA", "LTC", "Total healthcare", "Ending balance"].map(label =>
              <th key={label} scope="col" className="text-right">{label}</th>)}
          </tr></thead>
          <tbody>{report.years.map(row => <tr key={row.year}>
            <th scope="row">{row.year}</th><td>{row.age ?? "—"}</td>
            <td className="text-right"><Money value={row.pre65_bridge} /></td>
            <td className="text-right"><Money value={row.medicare_and_irmaa} /></td>
            <td className="text-right"><Money value={row.ltc_cost} /></td>
            <td className="text-right"><Money value={row.total_healthcare} /></td>
            <td className="text-right"><Money value={row.ending_balance} /></td>
          </tr>)}</tbody>
        </table>
      </div>
    </details>
  </div>;
}

function HealthcareExplorer({ plan, upcomingYear, onPreview }: PlanPreviewProps & ComparisonPreview) {
  const [includeLtc, setIncludeLtc] = useState(false);
  const [changed, setChanged] = useState(false);
  const [response, setResponse] = useState<PlanPreviewProps & { report: HealthcareReport }>();
  const preview = useAction();
  const report = response?.plan === plan && response.upcomingYear === upcomingYear ? response.report : undefined;
  const submit = async (form: HTMLFormElement) => {
    const values = new FormData(form);
    const pre65 = parseUsd(String(values.get("pre65_annual_per_person")));
    const ltcCost = includeLtc ? parseUsd(String(values.get("ltc_annual_cost"))) : "0.00";
    if (pre65 === null || ltcCost === null) {
      preview.setError("Enter annual healthcare costs in dollars and cents.");
      return;
    }
    const request: HealthcareRequest = {
      pre65_annual_per_person: pre65,
      healthcare_excess_inflation_bps: Math.round(Number(values.get("healthcare_excess_inflation_percent")) * 100),
      ltc_start_age: includeLtc ? Number(values.get("ltc_start_age")) : null,
      ltc_years: includeLtc ? Number(values.get("ltc_years")) : 0,
      ltc_annual_cost: ltcCost,
    };
    const next = await preview.run(() => api.healthcarePreview(plan, upcomingYear, request));
    if (next) {
      setResponse({ plan, upcomingYear, report: next });
      setChanged(false);
      onPreview({ healthcare: request });
    }
  };
  const control = `${input} w-full`;
  return <section aria-label={healthcareTitle}>
    <Panel title={healthcareTitle}>
      <p className="mb-3 text-sm text-slate-300">
        Compare costs with the saved plan from {Math.max(plan.first_year, upcomingYear)}. Enter extra costs in {plan.dollars_year} dollars.
        {" "}Excess inflation applies to bridge costs, LTC, and any Part B premium entered in the plan.
        {plan.two_budgets?.spend_down && " Higher healthcare costs can reduce planned discretionary spending in spend-down years."}
      </p>
      <form onSubmit={event => { event.preventDefault(); void submit(event.currentTarget); }} onChange={() => { setChanged(true); preview.setError(""); }}>
        <fieldset disabled={preview.busy} className="space-y-3">
          <div className="grid gap-3 sm:grid-cols-2">
            <Field label="Annual pre-65 bridge per person ($)">
              <input name="pre65_annual_per_person" type="number" required min={0} max={250000} step={0.01} defaultValue={0} className={control} />
            </Field>
            <Field label="Excess healthcare inflation (percentage points)">
              <input name="healthcare_excess_inflation_percent" type="number" required min={0} max={6} step={0.01} defaultValue={0} className={control} />
            </Field>
          </div>
          <label className="flex items-center gap-2 text-sm">
            <input name="include_ltc" type="checkbox" checked={includeLtc} onChange={event => setIncludeLtc(event.currentTarget.checked)} /> Include long-term care for the primary person
          </label>
          {includeLtc && <div className="grid gap-3 sm:grid-cols-3">
            <Field label="LTC start age">
              <input name="ltc_start_age" type="number" required min={65} max={100} className={control} />
            </Field>
            <Field label="LTC duration (years)">
              <input name="ltc_years" type="number" required min={1} max={10} className={control} />
            </Field>
            <Field label="Annual LTC cost ($)">
              <input name="ltc_annual_cost" type="number" required min={0} max={500000} step={0.01} className={control} />
            </Field>
          </div>}
          <div className="flex flex-wrap items-center gap-3">
            <button className={button} type="submit">Preview healthcare costs</button>
            <span role="status" className="text-sm text-slate-300">{preview.busy ? "Modeling healthcare costs…" : report && (changed ? "Preview again to include these changes." : "Preview ready.")}</span>
          </div>
        </fieldset>
        <ErrorText>{preview.error}</ErrorText>
      </form>
      {report && <HealthcareResults report={report} dollarsYear={plan.dollars_year} />}
    </Panel>
  </section>;
}

const drawdownTitle = "Withdrawal & Spending Strategy";
const drawdownMetrics = [
  ["Ending net worth", "ending_net_worth"],
  ["Ending net worth change", "ending_net_worth_delta"],
  ["Lifetime income tax", "lifetime_taxes"],
  ["Lifetime tax change", "lifetime_tax_delta"],
  ["Lifetime IRMAA", "lifetime_irmaa"],
  ["Lifetime RMDs", "lifetime_rmds"],
  ["Total spending target", "total_spending"],
  ["Minimum annual spending target", "min_annual_spending"],
] as const;

function DrawdownTable({ title, options, best }: { title: string; options: DrawdownOptionSummary[]; best: string }) {
  const highlight = (option: DrawdownOptionSummary) => option.id === best ? "bg-accent-soft" : option.is_current ? "bg-slate-800/60" : "";
  return <div className="min-w-0">
    <h3 className="font-semibold">{title}</h3>
    <div className="mt-2 overflow-x-auto">
      <table aria-label={title} className="w-full text-sm tabular-nums">
        <thead><tr className="border-b border-slate-700">
          <th scope="col" className="px-2 py-2 text-left align-top">Measure</th>
          {options.map(option => <th key={option.id} scope="col" className={`min-w-24 px-2 py-2 text-right align-top ${highlight(option)}`}>
            {option.label}
            {option.is_current && <span className="mt-1 block text-xs font-normal text-slate-300">Current plan</span>}
            {option.id === best && <span className="mt-1 block text-xs font-medium text-emerald-300">Highest ending wealth</span>}
          </th>)}
        </tr></thead>
        <tbody>
          {drawdownMetrics.map(([label, key]) => <tr key={key} className="border-b border-slate-800">
            <th scope="row" className="min-w-32 px-2 py-2 text-left font-normal text-slate-300">{label}</th>
            {options.map(option => <td key={option.id} className={`whitespace-nowrap px-2 py-2 text-right ${highlight(option)}`}>
              <Money value={option[key]} />
            </td>)}
          </tr>)}
          <tr>
            <th scope="row" className="px-2 py-2 text-left font-normal text-slate-300">First shortfall year</th>
            {options.map(option => <td key={option.id} className={`px-2 py-2 text-right ${highlight(option)}`}>
              {option.first_shortfall_year ?? "None projected"}
            </td>)}
          </tr>
        </tbody>
      </table>
    </div>
  </div>;
}

function DrawdownComparator({ plan, upcomingYear, overrides, onPreview }: PlanPreviewProps & ComparisonPreview & {
  overrides: CockpitOverrides;
}) {
  const [includeSpending, setIncludeSpending] = useState(true);
  const [useWhatIf, setUseWhatIf] = useState(false);
  const [response, setResponse] = useState<PlanPreviewProps & { request: DrawdownStrategyRequest; report: DrawdownStrategyReport }>();
  const preview = useAction();
  const current = response?.plan === plan && response.upcomingYear === upcomingYear ? response : undefined;
  const whatIf = useWhatIf ? overrides : undefined;
  const changed = current && (current.request.include_spending_rules !== includeSpending || current.request.what_if !== whatIf);
  const submit = async () => {
    const request: DrawdownStrategyRequest = {
      include_spending_rules: includeSpending,
      ...(whatIf && { what_if: whatIf }),
    };
    const report = await preview.run(() => api.drawdownStrategyPreview(plan, upcomingYear, request));
    if (report) {
      setResponse({ plan, upcomingYear, request, report });
      onPreview({ drawdown: request });
    }
  };
  return <section aria-label={drawdownTitle}>
    <Panel title={drawdownTitle}>
      <form onSubmit={event => { event.preventDefault(); void submit(); }} onChange={() => preview.setError("")}>
        <fieldset disabled={preview.busy} className="flex flex-wrap items-center gap-x-5 gap-y-3 text-sm">
          <label className="flex items-center gap-2">
            <input type="checkbox" name="include_spending_rules" checked={includeSpending} onChange={event => setIncludeSpending(event.currentTarget.checked)} /> Include spending rules
          </label>
          <label className="flex items-center gap-2">
            <input type="checkbox" name="use_what_if" checked={useWhatIf} onChange={event => setUseWhatIf(event.currentTarget.checked)} /> Use cockpit what-if sliders
          </label>
          <button className={button} type="submit">Preview strategies</button>
        </fieldset>
        <span role="status" className="block text-sm text-slate-300">
          {preview.busy ? "Comparing strategies…" : changed ? "Showing the last preview. Preview again to use the selected inputs." : ""}
        </span>
        <ErrorText>{preview.error}</ErrorText>
      </form>
      {current && <div className="mt-4 space-y-3">
        <p className="text-sm text-slate-300">
          Amounts use projected dollars. Changes compare each strategy with the current plan under the same assumptions.
          {" "}The highest ending wealth is highlighted among strategies that stay funded at least as long as the current plan.
        </p>
        {plan.two_budgets && current.report.spending_comparisons.length > 0 && <p className="text-sm text-slate-300">
          Spending alternatives apply to Decum and keep Everyday and planned projects in the forecast.
          {plan.two_budgets.spend_down && " The current strategy uses spend-down. Alternatives start at the plan’s Decum rate."}
        </p>}
        <div className={`grid gap-4 ${current.report.spending_comparisons.length ? "2xl:grid-cols-2" : ""}`}>
          <DrawdownTable title="Withdrawal orders" options={current.report.order_comparisons} best={current.report.best_order_id} />
          {current.report.spending_comparisons.length > 0 && <DrawdownTable title="Spending rules" options={current.report.spending_comparisons} best={current.report.best_spending_rule_id} />}
        </div>
      </div>}
    </Panel>
  </section>;
}

const rebalanceTitle = "Cash Refill & Rebalancing Planner";
const rebalanceAction = { trim: "Trim", add: "Add", hold: "Hold" };

function CashRefillResult({ report, request }: {
  report: RebalanceRefillReport; request: RebalanceRefillRequest;
}) {
  const surplus = isNegative(report.cash_gap);
  return <div className="mt-4 space-y-4">
    <dl className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
      {[
        { label: "Liquid cash", value: <Money value={report.current_cash} /> },
        { label: "Cash runway", value: report.current_cash_months == null ? "No planned spending" : report.current_cash_months.toFixed(1) + " months" },
        { label: "Target cash (" + request.target_cash_months + " months)", value: <Money value={report.target_cash} /> },
        { label: surplus ? "Cash above target" : "Cash to refill", value: <Money value={surplus ? negate(report.cash_gap) : report.cash_gap} /> },
      ].map(card => <div key={card.label} className="rounded-lg border border-slate-700 p-3">
        <dt className="text-sm text-slate-300">{card.label}</dt>
        <dd className="mt-1 text-lg font-semibold text-accent-text">{card.value}</dd>
      </div>)}
    </dl>
    <p className="text-sm text-slate-300">{report.summary_note}</p>
    {report.cash_refill_steps.length > 0 && <div>
      <h3 className="font-medium">Cash refill steps</h3>
      <ol aria-label="Cash refill steps" className="mt-2 list-decimal space-y-2 pl-6 text-sm">
        {report.cash_refill_steps.map(step => <li key={step.source_bucket} className="pl-1">
          <strong>{step.source_bucket}</strong> · <Money value={step.amount} />
          <p className="text-slate-300">{step.rationale} {step.tax_note}</p>
        </li>)}
      </ol>
    </div>}
    {report.allocation_drifts.length > 0 && <div>
      <h3 className="font-medium">Asset-class drift</h3>
      <p className="mt-1 text-sm text-slate-300">
        Band ±{(request.drift_threshold_bps / 100).toFixed(2)}% · Largest drift {(report.max_abs_drift_bps / 100).toFixed(2)} percentage points
      </p>
      <p className="mt-1 text-xs text-slate-400">Drift reflects holdings before the refill. Pair trims and adds inside the same account where possible.</p>
      <div className="mt-2 overflow-x-auto">
        <table className="w-full text-sm" aria-label="Asset-class drift">
          <thead><tr>
            <th scope="col">Asset class</th>
            <th scope="col" className="text-right">Current</th>
            <th scope="col" className="text-right">Target</th>
            <th scope="col" className="text-right">Drift</th>
            <th scope="col">Action</th>
            <th scope="col" className="text-right">Suggested trade</th>
            <th scope="col">Start trim in</th>
          </tr></thead>
          <tbody>{report.allocation_drifts.map((row, index) => <tr key={row.asset_class + index}>
            <th scope="row">{row.asset_class}</th>
            <td className="text-right">{(row.current_bps / 100).toFixed(2)}%<div className="text-xs text-slate-400"><Money value={row.current_value} /></div></td>
            <td className="text-right">{(row.target_bps / 100).toFixed(2)}%<div className="text-xs text-slate-400"><Money value={row.target_value} /></div></td>
            <td className="text-right">
              {row.drift_bps > 0 && "+"}{(row.drift_bps / 100).toFixed(2)} pp
              {row.exceeds_band && <div className="text-xs text-amber-200">Outside band</div>}
            </td>
            <td>{rebalanceAction[row.action]}</td>
            <td className="text-right"><Money value={row.suggested_trade} /></td>
            <td>{row.preferred_trade_bucket ?? "—"}</td>
          </tr>)}</tbody>
        </table>
      </div>
    </div>}
  </div>;
}

function CashRefillPlanner({ plan, upcomingYear, onPreview }: PlanPreviewProps & ComparisonPreview) {
  const [months, setMonths] = useState("12");
  const [band, setBand] = useState("5");
  const [preferSheltered, setPreferSheltered] = useState(true);
  const [response, setResponse] = useState<PlanPreviewProps & { request: RebalanceRefillRequest; report: RebalanceRefillReport }>();
  const preview = useAction();
  const current = response?.plan === plan && response.upcomingYear === upcomingYear ? response : undefined;
  const request: RebalanceRefillRequest = {
    target_cash_months: Number(months),
    drift_threshold_bps: Math.round(Number(band) * 100),
    prefer_tax_sheltered_rebalance: preferSheltered,
  };
  const changed = current && (!months || !band ||
    current.request.target_cash_months !== request.target_cash_months ||
    current.request.drift_threshold_bps !== request.drift_threshold_bps ||
    current.request.prefer_tax_sheltered_rebalance !== request.prefer_tax_sheltered_rebalance);
  const submit = async () => {
    const report = await preview.run(() => api.rebalanceRefillPreview(plan, upcomingYear, request));
    if (report) {
      setResponse({ plan, upcomingYear, request, report });
      onPreview({ rebalance: request });
    }
  };
  return <section aria-label={rebalanceTitle}>
    <Panel title={rebalanceTitle}>
      <p className="mb-3 text-sm text-slate-300">Runway compares liquid balances in the plan’s cash accounts with spending in its first projected paycheck year.</p>
      <form onSubmit={event => { event.preventDefault(); void submit(); }} onChange={() => preview.setError("")}>
        <fieldset disabled={preview.busy} className="flex flex-wrap items-end gap-3">
          <Field label="Target cash runway (months)">
            <input type="number" name="target_cash_months" className={input + " w-32"} min={0} max={60} step={1} required
              value={months} onChange={event => setMonths(event.currentTarget.value)} />
          </Field>
          <Field label="Drift band (%)">
            <input type="number" name="drift_band" className={input + " w-32"} min={0.5} max={20} step={0.01} required
              value={band} onChange={event => setBand(event.currentTarget.value)} />
          </Field>
          <label className="flex min-h-10 items-center gap-2 text-sm">
            <input type="checkbox" name="prefer_tax_sheltered_rebalance" checked={preferSheltered}
              onChange={event => setPreferSheltered(event.currentTarget.checked)} /> Prefer tax-sheltered rebalancing
          </label>
          <button className={button} type="submit">Preview refill and rebalancing</button>
        </fieldset>
        <p role="status" className="text-sm text-slate-300">
          {preview.busy ? "Calculating refill and drift…" : changed ? "Showing the last preview. Preview again to use the selected inputs." : ""}
        </p>
        <ErrorText>{preview.error}</ErrorText>
      </form>
      {current && <CashRefillResult report={current.report} request={current.request} />}
    </Panel>
  </section>;
}

const givingTitle = "Giving & Tax-Bracket Headroom";

function GivingResults({ report, years }: { report: GivingCapGainsReport; years: number }) {
  const harvest = report.cap_gain_preview;
  return <div className="mt-4 space-y-3">
    <p className="text-sm text-slate-300">
      {report.plan_year} · {report.filing_joint ? "Married filing jointly" : "Single"} · Baseline Medicare MAGI <Money value={report.baseline_magi} />
    </p>
    <dl className="grid gap-3 sm:grid-cols-3">
      {[
        ["0% LTCG headroom", report.ltcg_zero_headroom],
        ["Headroom through 15% LTCG", report.ltcg_fifteen_headroom],
        ["IRMAA headroom", report.irmaa_headroom],
      ].map(([label, value]) => <div key={label} className="rounded-lg border border-slate-700 p-3">
        <dt className="text-sm text-slate-300">{label}</dt>
        <dd className="mt-1 text-xl font-semibold"><Money value={value} /></dd>
        {label === "IRMAA headroom" && <dd className="mt-1 text-xs text-slate-400">
          {report.next_irmaa_cliff == null ? "No higher applicable tier" : <>Next cliff at <Money value={report.next_irmaa_cliff} /> MAGI</>}
        </dd>}
      </div>)}
    </dl>
    <div className="overflow-x-auto" role="region" aria-label="Giving strategies" tabIndex={0}>
      <table className="w-full text-sm" aria-label="Giving strategy comparison">
        <caption className="pb-2 text-left text-slate-300">Giving over {years} {years === 1 ? "year" : "years"}</caption>
        <thead><tr><th scope="col">Strategy</th><th scope="col" className="text-right">Total gift</th>
          <th scope="col" className="text-right">Tax savings vs. annual</th><th scope="col" className="text-right">IRMAA savings vs. annual</th>
          <th scope="col" className="text-right">Net after-tax cost</th></tr></thead>
        <tbody>{report.strategies.map(strategy => <tr key={strategy.id}>
          <th scope="row" className="min-w-48">
            {strategy.label}<p className="mt-1 text-xs font-normal text-slate-400">{strategy.note}</p>
          </th>
          {strategy.eligible ? <>
            <td className="text-right"><Money value={strategy.total_gift_over_window} /></td>
            <td className="text-right"><Money value={strategy.tax_savings_vs_annual} signed /></td>
            <td className="text-right"><Money value={strategy.irmaa_savings_vs_annual} signed /></td>
            <td className="text-right"><Money value={strategy.net_after_tax_cost} /></td>
          </> : <td colSpan={4} className="text-slate-400">Unavailable</td>}
        </tr>)}</tbody>
      </table>
    </div>
    <div className="rounded-lg border border-slate-700 p-3 text-sm">
      <h3 className="font-semibold">Long-term gain harvest</h3>
      <p className="mt-1 text-slate-300">
        <Money value={harvest.harvest_amount} /> realized · <Money value={harvest.tax_added} /> added income tax · {(harvest.effective_rate_bps / 100).toFixed(2)}% effective rate
      </p>
      <p className={harvest.crosses_zero_bracket || harvest.crosses_irmaa_cliff ? "mt-1 text-amber-200" : "mt-1 text-slate-400"}>
        {harvest.crosses_zero_bracket ? "Crosses the 0% ceiling" : "No 0% ceiling crossing"}
        {" · "}{harvest.crosses_irmaa_cliff ? "Crosses an IRMAA cliff" : "No IRMAA cliff crossed"}
      </p>
    </div>
  </div>;
}

function GivingPlanner({ plan, upcomingYear, onPreview }: PlanPreviewProps & ComparisonPreview) {
  const [changed, setChanged] = useState(false);
  const [response, setResponse] = useState<PlanPreviewProps & { years: number; report: GivingCapGainsReport }>();
  const preview = useAction();
  const current = response?.plan === plan && response.upcomingYear === upcomingYear ? response : undefined;
  const firstYear = Math.max(upcomingYear, plan.first_year);
  const maxYears = Math.max(1, Math.min(5, plan.first_year + plan.years - firstYear));
  const submit = async (form: HTMLFormElement) => {
    const values = new FormData(form);
    const annualGiving = parseUsd(String(values.get("annual_giving")));
    const harvest = parseUsd(String(values.get("extra_ltcg_harvest") || "0"));
    if (annualGiving === null || harvest === null) {
      preview.setError("Enter giving and harvest amounts in dollars and cents.");
      return;
    }
    const request: GivingCapGainsRequest = {
      annual_giving: annualGiving, bunch_years: Number(values.get("bunch_years")),
      use_qcd: values.has("use_qcd"), extra_ltcg_harvest: harvest,
    };
    const report = await preview.run(() => api.givingCapGainsPreview(plan, upcomingYear, request));
    if (report) {
      setResponse({ plan, upcomingYear, years: request.bunch_years, report });
      setChanged(false);
      onPreview({ giving: request });
    }
  };
  const control = `${input} w-full`;
  return <section aria-label={givingTitle}>
    <Panel title={givingTitle}>
      <p className="mb-3 text-sm text-slate-300">
        Compare cash gifts, donor-advised fund (DAF) bunching and qualified charitable distributions (QCDs) from {firstYear}.
        Estimates use the saved plan’s projected income, withdrawals and balances. DAF cash is the sole itemized deduction.
      </p>
      <form onSubmit={event => { event.preventDefault(); void submit(event.currentTarget); }} onChange={() => { setChanged(true); preview.setError(""); }}>
        <fieldset disabled={preview.busy} className="space-y-3">
          <div className="grid gap-3 sm:grid-cols-3">
            <Field label="Annual giving ($)"><input name="annual_giving" type="number" required min={0} max={2000000} step={0.01} defaultValue={0} className={control} /></Field>
            <Field label="DAF bunching years"><input name="bunch_years" type="number" required min={1} max={maxYears} step={1} defaultValue={Math.min(3, maxYears)} className={control} /></Field>
            <Field label="Extra long-term gain ($)"><input name="extra_ltcg_harvest" type="number" min={0} max={5000000} step={0.01} defaultValue={0} className={control} /></Field>
          </div>
          <label className="flex items-center gap-2 text-sm">
            <input name="use_qcd" type="checkbox" defaultChecked /> Include direct QCDs when eligible
          </label>
          <div className="flex flex-wrap items-center gap-3">
            <button className={button} type="submit">Preview giving and gains</button>
            <span role="status" className="text-sm text-slate-300">
              {preview.busy ? "Comparing giving and gains…" : current && (changed ? "Showing the last preview. Preview again to use the edited inputs." : "Preview ready.")}
            </span>
          </div>
        </fieldset>
        <ErrorText>{preview.error}</ErrorText>
      </form>
      {current && <GivingResults report={current.report} years={current.years} />}
    </Panel>
  </section>;
}

const harvestTitle = "Tax-Loss Harvesting & Wash-Sale Guardrail";

function HarvestResults({ report }: { report: HarvestPlannerReport }) {
  return <div className="mt-4 space-y-3">
    <dl className="grid grid-cols-2 gap-3 lg:grid-cols-4">
      {([
        ["Loss without a recorded matching acquisition", report.unmatched_harvestable_loss],
        ["Wash-sale blocked", report.wash_sale_blocked_loss],
        ["Tax savings if no wash sale applies", report.estimated_tax_savings],
        ["Carryforward loss", report.carryforward_loss],
      ] as const).map(([label, value]) => <div key={label} className="rounded-lg border border-slate-700 p-3">
        <dt className="text-sm text-slate-400">{label}</dt>
        <dd className="mt-1 text-lg font-semibold"><Money value={value} /></dd>
      </div>)}
    </dl>
    <p className="text-sm text-slate-300">
      As of <time dateTime={report.as_of_date}>{report.as_of_date}</time> · {report.candidates_found} candidates from {report.taxable_holdings_scanned} taxable holdings · <Money value={report.ordinary_offset_used} /> ordinary-income offset
    </p>
    <p role="note" className="rounded-lg border border-amber-500/40 p-3 text-sm text-amber-100">{report.coverage_note}</p>
    <p className="text-sm text-slate-300">{report.summary_note}</p>
    {report.candidates.length > 0 && <div className="overflow-x-auto" role="region" aria-label="Harvest candidates" tabIndex={0}>
      <table className="w-full text-sm" aria-label="Tax-loss harvesting candidates">
        <thead><tr>
          <th scope="col">Symbol</th>
          <th scope="col">Account</th>
          <th scope="col" className="text-right">Cost basis</th>
          <th scope="col" className="text-right">Market value</th>
          <th scope="col" className="text-right">Unrealized loss</th>
          <th scope="col">Wash-sale check</th>
          <th scope="col">Recorded match clears</th>
          <th scope="col" className="text-right">Tax savings if no wash sale</th>
        </tr></thead>
        <tbody>{report.candidates.map((row, index) => <tr key={index} className="align-top">
          <th scope="row">{row.symbol}</th>
          <td>{row.account_name}</td>
          <td className="text-right"><Money value={row.cost_basis} /></td>
          <td className="text-right"><Money value={row.market_value} /></td>
          <td className="text-right"><Money value={row.unrealized_loss} /></td>
          <td className="min-w-48">
            <span className={`inline-block rounded-full border px-2 py-0.5 text-xs ${row.wash_sale_risk ? guardrailStyle.watch.color : "border-slate-600 text-slate-300"}`}>
              {row.wash_sale_risk ? "Wash-sale risk" : "No recorded match"}
            </span>
            <p className="mt-1 text-xs text-slate-300">{row.wash_sale_note}</p>
          </td>
          <td className="whitespace-nowrap">{row.safe_after_date ? <time dateTime={row.safe_after_date}>{row.safe_after_date}</time> : "—"}</td>
          <td className="text-right"><Money value={row.estimated_tax_savings} /></td>
        </tr>)}</tbody>
      </table>
    </div>}
  </div>;
}

function HarvestPlanner({ plan, upcomingYear, onPreview }: PlanPreviewProps & ComparisonPreview) {
  const preview = useAction();
  const [response, setResponse] = useState<PlanPreviewProps & { report: HarvestPlannerReport }>();
  const [changed, setChanged] = useState(false);
  const current = response?.plan === plan && response.upcomingYear === upcomingYear ? response.report : undefined;
  const control = `${input} w-full`;
  const calculate = async (values: FormData) => {
    const threshold = parseUsd(String(values.get("min_loss_threshold")));
    const rate = parseUsd(String(values.get("marginal_tax_rate")));
    const cap = parseUsd(String(values.get("annual_ordinary_offset_cap")));
    if (threshold === null || rate === null || cap === null) {
      preview.setError("Use up to two decimal places for the amounts and the rate.");
      return;
    }
    const request: HarvestPlannerRequest = {
      min_loss_threshold: threshold, marginal_tax_rate_bps: Number(rate.replace(".", "")), annual_ordinary_offset_cap: cap,
    };
    const report = await preview.run(() => api.harvestPlannerPreview(request));
    if (report) {
      setResponse({ plan, upcomingYear, report });
      setChanged(false);
      onPreview({ harvest: request });
    }
  };

  return <section aria-label={harvestTitle}>
    <Panel title={harvestTitle}>
      <form onSubmit={event => { event.preventDefault(); void calculate(new FormData(event.currentTarget)); }}
        onChange={() => { setChanged(true); preview.setError(""); }}>
        <fieldset disabled={preview.busy} className="space-y-3">
          <div className="grid gap-3 sm:grid-cols-3">
            <Field label="Minimum loss ($)"><input name="min_loss_threshold" type="number" required min={0} max={1000000} step={0.01} defaultValue={500} className={control} /></Field>
            <Field label="Combined marginal tax rate (%)"><input name="marginal_tax_rate" type="number" required min={0} max={60} step={0.01} defaultValue={24} className={control} /></Field>
            <Field label="Ordinary-income offset cap ($)"><input name="annual_ordinary_offset_cap" type="number" required min={0} max={3000} step={0.01} defaultValue={3000} className={control} /></Field>
          </div>
          <div className="flex flex-wrap items-center gap-3">
            <button className={button} type="submit">Preview tax-loss harvesting</button>
            <span role="status" className="text-sm text-slate-300">
              {preview.busy ? "Checking holdings and acquisitions…" : current && (changed ? "Showing the last preview. Preview again to use the edited inputs." : "Preview ready.")}
            </span>
          </div>
        </fieldset>
        <ErrorText>{preview.error}</ErrorText>
      </form>
      {current && <HarvestResults report={current} />}
    </Panel>
  </section>;
}

const rmdScheduleTitle = "RMD & QCD Schedule";

function RmdScheduleResults({ report }: { report: RmdScheduleReport }) {
  const shortfall = report.current_year_rmd_remaining_cents !== "0.00";
  const cards = [
    {
      label: "Current-year RMD remaining",
      value: <Money value={report.current_year_rmd_remaining_cents} />,
      detail: <><Money value={report.current_year_rmd_required_cents} /> required · <Money value={report.current_year_rmd_taken_cents} /> taken</>,
    },
    {
      label: "25% / 10% penalty exposure",
      value: <><Money value={report.potential_penalty_25pct_cents} /> / <Money value={report.corrected_penalty_10pct_cents} /></>,
      detail: "Shortfall at the deadline / after qualifying timely correction",
    },
    {
      label: "Cumulative taxable RMD",
      value: <Money value={report.total_taxable_rmd_cents} />,
      detail: "Roth conversion income is separate",
    },
    {
      label: "Taxable RMD saved",
      value: <Money value={report.taxable_rmd_reduction_cents} />,
      detail: "Reduction from the baseline with the same growth",
    },
  ];
  return <div className="mt-4 space-y-3">
    <dl className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
      {cards.map(({ label, value, detail }, index) => <div key={label}
        className={`rounded-lg border bg-[var(--cnd-surface-raised)] p-3 ${shortfall && index < 2 ? guardrailStyle.watch.color : "border-[var(--cnd-line)]"}`}>
        <dt className="text-sm text-slate-300">{label}</dt>
        <dd className="mt-1 text-lg font-semibold">{value}</dd>
        <dd className="mt-1 text-xs text-slate-400">{detail}</dd>
      </div>)}
    </dl>
    <p className="text-sm text-slate-300">
      {report.as_of_year}{report.current_owner_age != null && ` · Age ${report.current_owner_age}`} · SECURE 2.0 reference age {report.rmd_start_age}
    </p>
    <p className="text-sm text-slate-300">{report.summary_note}</p>
    <p className="text-sm text-slate-300">
      Total required RMD · <Money value={report.total_baseline_rmd_cents} /> baseline · <Money value={report.total_planned_rmd_cents} /> with the preview · <Money value={report.total_qcd_applied_cents} /> covered by QCDs
    </p>
    <div className="overflow-x-auto rounded-lg border border-[var(--cnd-line)]" role="region" aria-label="RMD schedule by year" tabIndex={0}>
      <table className="w-full whitespace-nowrap text-sm" aria-label="Projected RMD and QCD schedule">
        <thead><tr>
          <th scope="col">Year</th>
          <th scope="col" className="text-right">Age</th>
          {["Starting pre-tax", "Required RMD", "QCD applied", "Taxable RMD", "Roth conversion", "Ending pre-tax"].map(label =>
            <th key={label} scope="col" className="text-right">{label}</th>)}
        </tr></thead>
        <tbody>{report.rows.map(row => <tr key={row.year} className={row.year === report.as_of_year ? "bg-accent-soft" : undefined}>
          <th scope="row">{row.year}</th>
          <td className="text-right">{row.owner_age ?? "—"}</td>
          <td className="text-right"><Money value={row.start_pretax_cents} /></td>
          <td className="text-right"><Money value={row.rmd_required_cents} /></td>
          <td className="text-right"><Money value={row.qcd_applied_cents} /></td>
          <td className="text-right"><Money value={row.taxable_rmd_cents} /></td>
          <td className="text-right"><Money value={row.roth_conversion_cents} /></td>
          <td className="text-right"><Money value={row.end_pretax_cents} /></td>
        </tr>)}</tbody>
      </table>
    </div>
    <p className="text-xs text-slate-400">
      Opening balances use the last saved value on or before December 31 of the prior year. Where history starts later, the latest balance stands in. Use the RMD Tracker for account-level amounts and deadlines.
    </p>
  </div>;
}

function RmdSchedulePlanner({ plan, upcomingYear, onPreview }: PlanPreviewProps & ComparisonPreview) {
  const preview = useAction();
  const [response, setResponse] = useState<PlanPreviewProps & { report: RmdScheduleReport }>();
  const [changed, setChanged] = useState(false);
  const current = response?.plan === plan && response.upcomingYear === upcomingYear ? response.report : undefined;
  const control = `${input} w-full`;
  const calculate = async (values: FormData) => {
    const qcd = parseUsd(String(values.get("planned_annual_qcd_cents")));
    const conversion = parseUsd(String(values.get("planned_annual_roth_conversion_cents")));
    const growth = parseUsd(String(values.get("expected_growth_percent")));
    const taken = parseUsd(String(values.get("ytd_rmd_taken_cents")));
    if (qcd === null || conversion === null || growth === null || taken === null) {
      preview.setError("Use up to two decimal places for the amounts and growth rate.");
      return;
    }
    const request: RmdScheduleRequest = {
      horizon_years: Number(values.get("horizon_years")),
      planned_annual_qcd_cents: qcd,
      planned_annual_roth_conversion_cents: conversion,
      expected_growth_bps: Number(growth.replace(".", "")),
      ytd_rmd_taken_cents: taken,
    };
    const report = await preview.run(() => api.rmdSchedulePreview(plan, request));
    if (report) {
      setResponse({ plan, upcomingYear, report });
      setChanged(false);
      onPreview({ rmd_schedule: request });
    }
  };

  return <section aria-label={rmdScheduleTitle}>
    <Panel title={rmdScheduleTitle}>
      <form onSubmit={event => { event.preventDefault(); void calculate(new FormData(event.currentTarget)); }}
        onChange={() => { setChanged(true); preview.setError(""); }}>
        <fieldset disabled={preview.busy} className="space-y-3">
          <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
            <Field label="Horizon years" hint="Begins with the current calendar year.">
              <input name="horizon_years" type="number" required min={1} max={15} step={1} defaultValue={10} className={control} />
            </Field>
            <Field label="Planned annual QCD ($)" hint="Enter gifts your eligible IRAs can fund directly at age 70½ or older.">
              <input name="planned_annual_qcd_cents" type="number" required min={0} max={200000} step={0.01} defaultValue={0} className={control} />
            </Field>
            <Field label="Planned annual Roth conversion ($)" hint="Applied after the full RMD.">
              <input name="planned_annual_roth_conversion_cents" type="number" required min={0} max={500000} step={0.01} defaultValue={0} className={control} />
            </Field>
            <Field label="Expected growth (%)" hint="Applied after each year’s distribution and conversion.">
              <input name="expected_growth_percent" type="number" required min={-5} max={12} step={0.01} defaultValue={5} className={control} />
            </Field>
            <Field label="YTD RMD taken ($)" hint="Amounts already taken count as taxable. Planned QCDs cover the remaining RMD.">
              <input name="ytd_rmd_taken_cents" type="number" required min={0} max={1000000} step={0.01} defaultValue={0} className={control} />
            </Field>
          </div>
          <div className="flex flex-wrap items-center gap-3">
            <button className={button} type="submit">Preview RMD schedule</button>
            <span role="status" className="text-sm text-slate-300">
              {preview.busy ? "Projecting distributions…" : current && (changed ? "Showing the last preview. Preview again to use the edited inputs." : "Preview ready.")}
            </span>
          </div>
        </fieldset>
        <ErrorText>{preview.error}</ErrorText>
      </form>
      {current && <RmdScheduleResults report={current} />}
    </Panel>
  </section>;
}

const legacyTitle = "Legacy & Inherited-IRA Heir Tax Planner";

function LegacyResults({ report }: { report: LegacyHeirReport }) {
  const comparison = report.conversion_comparison;
  return <div className="mt-4 space-y-4">
    <dl className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
      {[
        ["Gross bequest", report.gross_bequest_cents],
        ["Estimated heir tax", report.total_heir_tax_cents],
        ["Net after-tax bequest", report.net_after_tax_bequest_cents],
        ["Net per heir", report.net_per_heir_cents],
      ].map(([label, value]) => <div key={label} className="rounded-lg border border-slate-700 p-3">
        <dt className="text-sm text-slate-300">{label}</dt>
        <dd className="mt-1 text-lg font-semibold"><Money value={value} /></dd>
      </div>)}
    </dl>
    <p className="text-sm text-slate-300">
      Opening balances for {report.as_of_year} · {(report.combined_heir_tax_bps / 100).toFixed(2)}% combined heir tax rate
      {` · ${report.number_of_heirs} ${report.number_of_heirs === 1 ? "heir" : "heirs"} · ${report.spread_years}-year spread`}
      <br />Annual pre-tax distribution per heir <Money value={report.annual_pretax_distribution_per_heir_cents} />
    </p>
    <div className="overflow-x-auto" role="region" aria-label="Inherited asset breakdown" tabIndex={0}>
      <table className="w-full text-sm" aria-label="Inherited assets by bucket">
        <thead className="border-b border-slate-700 text-slate-300"><tr>
          <th scope="col" className="py-2 pr-3 text-left">Bucket</th>
          <th scope="col" className="py-2 pr-3 text-right">Gross</th>
          <th scope="col" className="py-2 pr-3 text-right">Estimated heir tax</th>
          <th scope="col" className="py-2 pr-3 text-right">Net to heirs</th>
          <th scope="col" className="py-2 text-left">Tax treatment</th>
        </tr></thead>
        <tbody>{report.buckets.map(row => <tr key={row.bucket} className="border-b border-slate-800 align-top">
          <th scope="row" className="py-2 pr-3 text-left font-medium">{row.bucket}</th>
          <td className="py-2 pr-3 text-right"><Money value={row.gross_cents} /></td>
          <td className="py-2 pr-3 text-right"><Money value={row.estimated_heir_tax_cents} /></td>
          <td className="py-2 pr-3 text-right"><Money value={row.net_to_heirs_cents} /></td>
          <td className="py-2 text-slate-300">{row.tax_treatment_note}</td>
        </tr>)}</tbody>
      </table>
    </div>
    <p className="text-sm text-slate-300">{report.summary_note}</p>
    {comparison && <section aria-label="Roth conversion comparison" className="space-y-2 rounded-lg border border-slate-700 p-3">
      <h3 className="font-semibold">Roth conversion comparison</h3>
      <dl className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
        {[
          ["Requested shift", formatUsd(comparison.requested_shift_cents)],
          ["Applied gross shift", formatUsd(comparison.applied_shift_cents)],
          ["Donor conversion tax", formatUsd(comparison.donor_tax_paid_cents)],
          ["Heir tax saved", formatUsd(comparison.heir_tax_saved_cents)],
          ["Projected net bequest", formatUsd(comparison.projected_net_bequest_cents)],
          ["Change in family bequest", amountChange(comparison.net_family_bequest_delta_cents)],
        ].map(([label, value]) => <div key={label}>
          <dt className="text-sm text-slate-300">{label}</dt>
          <dd className="amount font-semibold">{value}</dd>
        </div>)}
      </dl>
      <p className="text-sm text-slate-300">{comparison.summary_note}</p>
    </section>}
  </div>;
}

function LegacyPlanner({ plan, upcomingYear, onPreview }: PlanPreviewProps & ComparisonPreview) {
  const preview = useAction();
  const [response, setResponse] = useState<PlanPreviewProps & { report: LegacyHeirReport }>();
  const [changed, setChanged] = useState(false);
  const current = response?.plan === plan && response.upcomingYear === upcomingYear ? response.report : undefined;
  const control = `${input} w-full`;
  const calculate = async (values: FormData) => {
    const federal = parseUsd(String(values.get("heir_marginal_tax_percent")));
    const state = parseUsd(String(values.get("heir_state_tax_percent")));
    const donor = parseUsd(String(values.get("donor_conversion_tax_percent")));
    const shift = parseUsd(String(values.get("conversion_shift") || "0"));
    if (federal === null || state === null || donor === null || shift === null) {
      preview.setError("Use up to two decimal places for tax rates and the conversion amount.");
      return;
    }
    const request: LegacyHeirRequest = {
      heir_marginal_tax_bps: Number(federal.replace(".", "")),
      heir_state_tax_bps: Number(state.replace(".", "")),
      number_of_heirs: Number(values.get("number_of_heirs")),
      spread_years: Number(values.get("spread_years")),
      conversion_shift_cents: shift,
      donor_conversion_tax_bps: Number(donor.replace(".", "")),
    };
    const report = await preview.run(() => api.legacyHeirPreview(plan, upcomingYear, request));
    if (report) {
      setResponse({ plan, upcomingYear, report });
      setChanged(false);
      onPreview({ legacy: request });
    }
  };

  return <section aria-label={legacyTitle}>
    <Panel title={legacyTitle}>
      <p className="mb-3 text-sm text-slate-300">
        Estimate what heirs could receive using the plan’s latest available balances. The SECURE Act’s 10-year withdrawal rule applies to most non-spouse beneficiaries.
      </p>
      <form onSubmit={event => { event.preventDefault(); void calculate(new FormData(event.currentTarget)); }}
        onChange={() => { setChanged(true); preview.setError(""); }}>
        <fieldset disabled={preview.busy} className="space-y-3">
          <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
            <Field label="Heir federal marginal tax rate (%)"><input name="heir_marginal_tax_percent" type="number" required min={0} max={60} step={0.01} defaultValue={32} className={control} /></Field>
            <Field label="Heir state tax rate (%)"><input name="heir_state_tax_percent" type="number" required min={0} max={15} step={0.01} defaultValue={5} className={control} /></Field>
            <Field label="Number of heirs"><input name="number_of_heirs" type="number" required min={1} max={10} step={1} defaultValue={1} className={control} /></Field>
            <Field label="Withdrawal spread (years)"><input name="spread_years" type="number" required min={1} max={10} step={1} defaultValue={10} className={control} /></Field>
            <Field label="Optional Roth conversion shift ($)"><input name="conversion_shift" type="number" min={0} max={500000} step={0.01} defaultValue={0} className={control} /></Field>
            <Field label="Donor conversion tax rate (%)"><input name="donor_conversion_tax_percent" type="number" required min={0} max={60} step={0.01} defaultValue={24} className={control} /></Field>
          </div>
          <div className="flex flex-wrap items-center gap-3">
            <button className={button} type="submit">Preview heir tax burden</button>
            <span role="status" className="text-sm text-slate-300">
              {preview.busy ? "Estimating the bequest…" : current && (changed ? "Showing the last preview. Preview again to use the edited inputs." : "Preview ready.")}
            </span>
          </div>
        </fieldset>
        <ErrorText>{preview.error}</ErrorText>
      </form>
      {current && <LegacyResults report={current} />}
    </Panel>
  </section>;
}

async function copyText(text: string, preview?: HTMLTextAreaElement | null) {
  try {
    if (navigator.clipboard) {
      await navigator.clipboard.writeText(text);
      return;
    }
  } catch {
    // Some WebViews support selection-based copying when Clipboard API access fails.
  }
  const field = preview?.isConnected ? preview : document.createElement("textarea");
  const temporary = field !== preview;
  const focused = document.activeElement;
  if (temporary) {
    field.value = text;
    field.readOnly = true;
    field.tabIndex = -1;
    field.className = "fixed left-0 top-0 opacity-0";
    document.body.append(field);
  }
  try {
    field.focus({ preventScroll: true });
    field.select();
    if (document.execCommand?.("copy")) return;
  } finally {
    if (temporary) {
      field.remove();
      if (focused instanceof HTMLElement) focused.focus({ preventScroll: true });
    }
  }
  throw new Error(preview ? "Could not copy Markdown. You can copy it from the preview." : "Could not copy to the clipboard.");
}

function downloadText(text: string, type: string, filename: string) {
  const link = document.createElement("a");
  const url = URL.createObjectURL(new Blob([text], { type }));
  try {
    link.href = url;
    link.download = filename;
    document.body.append(link);
    link.click();
  } finally {
    link.remove();
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
  }
}

function SurvivorPenaltyPlanner({ plan, upcomingYear, onPreview }: PlanPreviewProps & ComparisonPreview) {
  const [spendingRatio, setSpendingRatio] = useState("80");
  const [conversion, setConversion] = useState("0.00");
  const [withdrawalRate, setWithdrawalRate] = useState("4");
  const [changed, setChanged] = useState(false);
  const [result, setResult] = useState<{
    plan: Plan; upcomingYear: number; request: SurvivorPenaltyRequest; report: SurvivorPenaltyReport;
  }>();
  const preview = useAction();
  const report = result?.plan === plan && result.upcomingYear === upcomingYear ? result.report : undefined;

  const submit = async (form: HTMLFormElement) => {
    const values = new FormData(form);
    const next = await preview.run(async () => {
      const ratio = Number(values.get("survivor_spending_ratio"));
      const withdrawal = Number(values.get("survivor_withdrawal_rate"));
      const conversionCents = parseUsd(String(values.get("pre_transition_roth_conversion") ?? ""));
      if (!Number.isFinite(ratio) || ratio < 50 || ratio > 100) throw new Error("Set survivor spending between 50% and 100%.");
      if (!Number.isFinite(withdrawal) || withdrawal < 1 || withdrawal > 10) throw new Error("Set the assumed draw rate between 1% and 10%.");
      if (conversionCents == null || Number(conversionCents) < 0 || Number(conversionCents) > 500_000) {
        throw new Error("Set the Roth conversion between $0 and $500,000.");
      }
      const request: SurvivorPenaltyRequest = {
        survivor_spending_ratio_bps: Math.round(ratio * 100),
        pre_transition_roth_conversion_cents: conversionCents,
        withdrawal_rate_bps: Math.round(withdrawal * 100),
      };
      const report = await api.survivorPenaltyPreview(plan, upcomingYear, request);
      return { request, report };
    });
    if (next) {
      setResult({ plan, upcomingYear, ...next });
      setChanged(false);
      onPreview({ survivor: next.request });
    }
  };

  const jointLabel = report?.is_joint_plan ? "Joint" : "Current plan";
  const survivorLabel = report?.is_joint_plan ? "Survivor" : "Single baseline";
  const cards = report ? [
    { label: "Federal tax jump", value: moneyDelta(report.federal_tax_delta_cents), detail: `${jointLabel} ${formatUsd(report.joint_federal_tax_cents)} · ${survivorLabel} ${formatUsd(report.survivor_federal_tax_cents)}` },
    { label: "IRMAA jump", value: moneyDelta(report.irmaa_delta_cents), detail: `${jointLabel} ${formatUsd(report.joint_irmaa_cents)} · ${survivorLabel} ${formatUsd(report.survivor_irmaa_cents)}` },
    { label: "SS income drop", value: formatUsd(report.ss_income_drop_cents), detail: `${jointLabel} ${formatUsd(report.joint_ss_income_cents)} · ${survivorLabel} ${formatUsd(report.survivor_ss_income_cents)}` },
    { label: "Net annual cash-flow gap", value: moneyDelta(report.survivor_net_annual_gap_cents), detail: "Estimated extra portfolio draw after lower spending, lost Social Security, tax and IRMAA." },
  ] : [];

  return <Panel title="Survivor / Widow's Tax Penalty">
    <p className="mb-3 text-sm text-slate-300">Compare a joint plan with the surviving spouse filing Single. This preview never changes the saved plan and works in read-only copies.</p>
    <form onSubmit={event => { event.preventDefault(); void submit(event.currentTarget); }} onChange={() => { setChanged(true); preview.setError(""); }}>
      <fieldset disabled={preview.busy} className="grid gap-3 sm:grid-cols-3">
        <Field label="Survivor spending (% of joint)">
          <input name="survivor_spending_ratio" type="number" min={50} max={100} step={1} required
            value={spendingRatio} onChange={event => setSpendingRatio(event.currentTarget.value)} className={`${input} w-full`} />
        </Field>
        <Field label="Pre-transition Roth conversion ($)" hint="Optional; estimated annual taxable reduction uses the draw rate below.">
          <input name="pre_transition_roth_conversion" type="number" min={0} max={500_000} step={0.01} required
            value={conversion} onChange={event => setConversion(event.currentTarget.value)} className={`${input} w-full`} />
        </Field>
        <Field label="Assumed draw rate (%)">
          <input name="survivor_withdrawal_rate" type="number" min={1} max={10} step={0.1} required
            value={withdrawalRate} onChange={event => setWithdrawalRate(event.currentTarget.value)} className={`${input} w-full`} />
        </Field>
      </fieldset>
      <div className="mt-3 flex flex-wrap items-center gap-3">
        <button type="submit" className={button} disabled={preview.busy}>Preview survivor stress</button>
        <span role="status" className="text-sm text-slate-300">
          {preview.busy ? "Calculating survivor taxes…" : report && (changed ? "Showing the last preview. Preview again to use the edited inputs." : "Preview ready.")}
        </span>
      </div>
      <ErrorText>{preview.error}</ErrorText>
    </form>
    {report && <div className="mt-4 space-y-3" aria-label="Joint versus survivor comparison">
      <h3 className="font-semibold">{report.is_joint_plan ? "Joint vs. Survivor filing Single" : "Already files Single"} · {report.as_of_year}</h3>
      <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
        {cards.map(card => <article key={card.label} className="rounded-lg border border-[var(--cnd-line)] bg-[var(--cnd-surface-raised)] p-3">
          <h4 className="text-sm text-slate-400">{card.label}</h4>
          <p className="mt-1 text-xl font-semibold tabular-nums text-accent-text">{card.value}</p>
          <p className="mt-1 text-xs text-slate-300">{card.detail}</p>
        </article>)}
      </div>
      <p className="text-sm text-slate-300">{report.summary_note}</p>
      {report.conversion_mitigation && <article aria-label="Roth conversion mitigation" className="rounded-lg border border-[var(--cnd-line)] bg-accent-soft p-3">
        <h4 className="font-semibold">Roth conversion mitigation</h4>
        <dl className="mt-2 grid gap-2 text-sm sm:grid-cols-2 lg:grid-cols-3">
          <div><dt className="text-slate-400">Applied conversion</dt><dd className="font-medium"><Money value={report.conversion_mitigation.applied_conversion_cents} /></dd></div>
          <div><dt className="text-slate-400">Annual taxable reduction</dt><dd className="font-medium"><Money value={report.conversion_mitigation.estimated_annual_taxable_reduction_cents} /></dd></div>
          <div><dt className="text-slate-400">Annual tax &amp; IRMAA saved</dt><dd className="font-medium"><Money value={report.conversion_mitigation.annual_tax_and_irmaa_saved_cents} /></dd></div>
        </dl>
        <p className="mt-2 text-sm text-slate-300">{report.conversion_mitigation.summary_note}</p>
      </article>}
    </div>}
  </Panel>;
}

const calendarTitle = "12-Month Cash-Flow & Tax Calendar";

function CashFlowCalendarResults({ report, request }: { report: CashFlowCalendarReport; request: CashFlowCalendarRequest }) {
  const lowestLabel = report.months[report.lowest_buffer_month - 1]?.label ?? `Month ${report.lowest_buffer_month}`;
  const yearEndBuffer = report.months.at(-1)?.ending_cash_buffer_cents;
  return <div className="mt-4 space-y-3">
    <dl className="grid gap-3 sm:grid-cols-3">
      <div className={`rounded-lg border bg-[var(--cnd-surface-raised)] p-3 ${report.months_below_buffer > 0 ? guardrailStyle.watch.color : "border-[var(--cnd-line)]"}`}>
        <dt className="text-sm text-slate-300">Lowest cash buffer</dt>
        <dd className="mt-1 text-xl font-semibold text-accent-text"><Money value={report.lowest_cash_buffer_cents} /></dd>
        <dd className="mt-1 text-xs text-slate-400">
          {lowestLabel} {report.year} · Target <Money value={report.minimum_buffer_cents} /> ({request.minimum_buffer_months} mo)
        </dd>
      </div>
      <div className={`rounded-lg border bg-[var(--cnd-surface-raised)] p-3 ${report.months_below_buffer > 0 ? guardrailStyle.action.color : "border-[var(--cnd-line)]"}`}>
        <dt className="text-sm text-slate-300">Months below target</dt>
        <dd className="mt-1 text-xl font-semibold tabular-nums">{report.months_below_buffer} / 12</dd>
        <dd className="mt-1 text-xs text-slate-400">Opening cash <Money value={report.opening_cash_buffer_cents} /></dd>
      </div>
      <div className="rounded-lg border border-[var(--cnd-line)] bg-[var(--cnd-surface-raised)] p-3">
        <dt className="text-sm text-slate-300">Total tax payments</dt>
        <dd className="mt-1 text-xl font-semibold text-accent-text"><Money value={report.total_federal_tax_cents} /></dd>
        <dd className="mt-1 text-xs text-slate-400">
          {request.use_quarterly_estimated_tax ? "Quarterly IRS estimated dates" : "Monthly withholding"} · Medicare &amp; IRMAA <Money value={report.total_medicare_and_irmaa_cents} />
        </dd>
      </div>
    </dl>
    <p className="text-sm text-slate-300">{report.summary_note}</p>
    <div className="overflow-x-auto rounded-lg border border-[var(--cnd-line)]" role="region" aria-label="12-month cash-flow calendar" tabIndex={0}>
      <table className="w-full whitespace-nowrap text-sm" aria-label="12-month cash-flow and tax schedule">
        <thead><tr>
          <th scope="col">Month</th>
          <th scope="col" className="text-right">Inflows</th>
          <th scope="col" className="text-right">Spending</th>
          <th scope="col" className="text-right">Medicare &amp; IRMAA</th>
          <th scope="col" className="text-right">Federal tax</th>
          <th scope="col" className="text-right">Net change</th>
          <th scope="col" className="text-right">Ending buffer</th>
          <th scope="col">Buffer &amp; tax dates</th>
        </tr></thead>
        <tbody>{report.months.map(row => {
          const highlight = row.below_minimum_buffer ? "bg-rose-950/35" : row.tax_due_label ? "bg-accent-soft" : undefined;
          return <tr key={row.month} className={highlight}>
            <th scope="row">{row.label}</th>
            <td className="text-right"><Money value={row.inflows_cents} /></td>
            <td className="text-right"><Money value={row.spending_cents} /></td>
            <td className="text-right"><Money value={row.medicare_and_irmaa_cents} /></td>
            <td className="text-right"><Money value={row.federal_tax_payment_cents} /></td>
            <td className="text-right"><Money value={row.net_cash_change_cents} signed /></td>
            <td className="text-right"><Money value={row.ending_cash_buffer_cents} /></td>
            <td>
              <div className="flex flex-wrap gap-1.5">
                {row.below_minimum_buffer && <span className={`inline-block rounded-full border px-2 py-0.5 text-xs ${guardrailStyle.action.color}`}>Below target</span>}
                {row.tax_due_label && <span className="inline-block rounded-full border border-[var(--cnd-accent)] px-2 py-0.5 text-xs text-accent-text">{row.tax_due_label}</span>}
                {!row.below_minimum_buffer && !row.tax_due_label && <span className="text-slate-400">On target</span>}
              </div>
            </td>
          </tr>;
        })}</tbody>
        <tfoot className="border-t border-[var(--cnd-line)] font-semibold">
          <tr>
            <th scope="row">Annual total</th>
            <td className="text-right"><Money value={report.total_inflows_cents} /></td>
            <td className="text-right"><Money value={report.total_spending_cents} /></td>
            <td className="text-right"><Money value={report.total_medicare_and_irmaa_cents} /></td>
            <td className="text-right"><Money value={report.total_federal_tax_cents} /></td>
            <td className="text-right">—</td>
            <td className="text-right"><Money value={yearEndBuffer} /></td>
            <td className="text-xs font-normal text-slate-300">{report.year} schedule</td>
          </tr>
        </tfoot>
      </table>
    </div>
  </div>;
}

function CashFlowCalendarPlanner({ plan, upcomingYear, onPreview }: PlanPreviewProps & ComparisonPreview) {
  const [bufferMonths, setBufferMonths] = useState("3");
  const [openingCash, setOpeningCash] = useState("");
  const [quarterlyTax, setQuarterlyTax] = useState(true);
  const [changed, setChanged] = useState(false);
  const [result, setResult] = useState<{
    plan: Plan; upcomingYear: number; request: CashFlowCalendarRequest; report: CashFlowCalendarReport;
  }>();
  const preview = useAction();
  const current = result?.plan === plan && result.upcomingYear === upcomingYear ? result : undefined;

  const submit = async (form: HTMLFormElement) => {
    const values = new FormData(form);
    const next = await preview.run(async () => {
      const months = Number(values.get("minimum_buffer_months"));
      if (!Number.isInteger(months) || months < 1 || months > 24) {
        throw new Error("Set the minimum cash buffer between 1 and 24 months.");
      }
      const rawOpening = String(values.get("opening_cash_buffer") ?? "").trim();
      let openingCents: Amount | null = null;
      if (rawOpening !== "") {
        const parsed = parseUsd(rawOpening);
        if (parsed === null || isNegative(parsed)) {
          throw new Error("Enter a non-negative opening cash override with up to two decimal places.");
        }
        openingCents = parsed;
      }
      const request: CashFlowCalendarRequest = {
        opening_cash_buffer_cents: openingCents,
        minimum_buffer_months: months,
        use_quarterly_estimated_tax: values.has("use_quarterly_estimated_tax"),
      };
      const report = await api.cashFlowCalendarPreview(plan, upcomingYear, request);
      return { request, report };
    });
    if (next) {
      setResult({ plan, upcomingYear, ...next });
      setChanged(false);
      onPreview({ calendar: next.request });
    }
  };

  return <section aria-label={calendarTitle}>
    <Panel title={calendarTitle}>
      <p className="mb-3 text-sm text-slate-300">
        Project a 12-month cash buffer for {Math.max(plan.first_year, upcomingYear)} using the plan’s annual inflows, spending, Medicare, IRMAA, and federal tax timing. This preview works in read-only copies without saving.
      </p>
      <form onSubmit={event => { event.preventDefault(); void submit(event.currentTarget); }} onChange={() => { setChanged(true); preview.setError(""); }}>
        <fieldset disabled={preview.busy} className="space-y-3">
          <div className="grid gap-3 sm:grid-cols-2">
            <Field label="Minimum cash buffer (months)" hint="Target months of planned annual spending to keep on hand.">
              <input name="minimum_buffer_months" type="number" min={1} max={24} step={1} required
                value={bufferMonths} onChange={event => setBufferMonths(event.currentTarget.value)} className={`${input} w-full`} />
            </Field>
            <Field label="Opening cash override ($)" hint="Optional; leave blank to sum the plan’s Cash accounts.">
              <input name="opening_cash_buffer" type="number" min={0} step={0.01} placeholder="Plan cash accounts"
                value={openingCash} onChange={event => setOpeningCash(event.currentTarget.value)} className={`${input} w-full`} />
            </Field>
          </div>
          <label className="flex items-center gap-2 text-sm">
            <input name="use_quarterly_estimated_tax" type="checkbox" checked={quarterlyTax}
              onChange={event => setQuarterlyTax(event.currentTarget.checked)} />
            Schedule quarterly IRS estimated tax payments (Apr, Jun, Sep, and Dec Q4 reserve)
          </label>
          <div className="flex flex-wrap items-center gap-3">
            <button type="submit" className={button} disabled={preview.busy}>Preview cash-flow calendar</button>
            <span role="status" className="text-sm text-slate-300">
              {preview.busy ? "Building 12-month calendar…" : current && (changed ? "Showing the last preview. Preview again to use the edited inputs." : "Preview ready.")}
            </span>
          </div>
        </fieldset>
        <ErrorText>{preview.error}</ErrorText>
      </form>
      {current && <CashFlowCalendarResults report={current.report} request={current.request} />}
    </Panel>
  </section>;
}

function AnnualCheckInPacket({ plan, upcomingYear, overrides, selections }: PlanPreviewProps & {
  overrides: CockpitOverrides; selections: ComparisonSelections;
}) {
  const [includeDrawdown, setIncludeDrawdown] = useState(true);
  const [includeRebalance, setIncludeRebalance] = useState(true);
  const [includeGiving, setIncludeGiving] = useState(true);
  const [includeHarvest, setIncludeHarvest] = useState(true);
  const [includeLegacy, setIncludeLegacy] = useState(true);
  const [includeRmdSchedule, setIncludeRmdSchedule] = useState(true);
  const [includeSurvivor, setIncludeSurvivor] = useState(true);
  const [includeCalendar, setIncludeCalendar] = useState(true);
  const selection = useMemo(() => {
    const { drawdown, rebalance, giving, harvest, legacy, rmd_schedule, survivor, calendar, ...otherComparisons } = selections;
    return { plan, upcomingYear, request: {
      overrides, ...otherComparisons,
      ...(includeDrawdown && drawdown ? { drawdown } : {}),
      ...(includeRebalance && rebalance ? { rebalance } : {}),
      ...(includeGiving && giving ? { giving } : {}),
      ...(includeHarvest && harvest ? { harvest } : {}),
      ...(includeLegacy && legacy ? { legacy } : {}),
      ...(includeRmdSchedule && rmd_schedule ? { rmd_schedule } : {}),
      ...(includeSurvivor && survivor ? { survivor } : {}),
      ...(includeCalendar && calendar ? { calendar } : {}),
    } };
  }, [plan, upcomingYear, overrides, selections, includeDrawdown, includeRebalance, includeGiving, includeHarvest, includeLegacy, includeRmdSchedule, includeSurvivor, includeCalendar]);
  const [result, setResult] = useState<{ selection: typeof selection; packet: CheckInPacket }>();
  const [copied, setCopied] = useState("");
  const markdownField = useRef<HTMLTextAreaElement>(null);
  const generation = useAction();
  const exporting = useAction();
  const packet = result?.selection === selection ? result.packet : undefined;
  const busy = generation.busy || exporting.busy;

  const generate = async () => {
    setResult(undefined);
    setCopied("");
    exporting.setError("");
    const packet = await generation.run(() => api.checkinPacketPreview(plan, upcomingYear, selection.request));
    if (packet) setResult({ selection, packet });
  };
  const copy = async (text: string, message: string, field?: HTMLTextAreaElement | null) => {
    setCopied("");
    const written = await exporting.run(async () => {
      await copyText(text, field);
      return true;
    });
    if (written) setCopied(message);
  };

  return <Panel title="Annual Check-In Packet">
    <p className="text-sm text-slate-300">
      Review and share an offline brief with the what-if sliders and your latest comparison previews.
    </p>
    {selections.drawdown && <label className="mt-3 flex items-center gap-2 text-sm">
      <input type="checkbox" name="include_drawdown" checked={includeDrawdown} disabled={busy} onChange={event => setIncludeDrawdown(event.currentTarget.checked)} /> Include withdrawal and spending strategy
    </label>}
    {selections.rebalance && <label className="mt-3 flex items-center gap-2 text-sm">
      <input type="checkbox" name="include_rebalance" checked={includeRebalance} disabled={busy}
        onChange={event => setIncludeRebalance(event.currentTarget.checked)} /> Include cash refill and portfolio rebalancing
    </label>}
    {selections.giving && <label className="mt-3 flex items-center gap-2 text-sm">
      <input type="checkbox" name="include_giving" checked={includeGiving} disabled={busy}
        onChange={event => setIncludeGiving(event.currentTarget.checked)} /> Include giving and tax-bracket headroom
    </label>}
    {selections.harvest && <label className="mt-3 flex items-center gap-2 text-sm">
      <input type="checkbox" name="include_harvest" checked={includeHarvest} disabled={busy}
        onChange={event => setIncludeHarvest(event.currentTarget.checked)} /> Include tax-loss harvesting and wash-sale guardrail
    </label>}
    {selections.legacy && <label className="mt-3 flex items-center gap-2 text-sm">
      <input type="checkbox" name="include_legacy" checked={includeLegacy} disabled={busy}
        onChange={event => setIncludeLegacy(event.currentTarget.checked)} /> Include legacy and inherited IRA tax burden
    </label>}
    {selections.rmd_schedule && <label className="mt-3 flex items-center gap-2 text-sm">
      <input type="checkbox" name="include_rmd_schedule" checked={includeRmdSchedule} disabled={busy}
        onChange={event => setIncludeRmdSchedule(event.currentTarget.checked)} /> Include RMD &amp; QCD schedule
    </label>}
    {selections.survivor && <label className="mt-3 flex items-center gap-2 text-sm">
      <input type="checkbox" name="include_survivor" checked={includeSurvivor} disabled={busy}
        onChange={event => setIncludeSurvivor(event.currentTarget.checked)} /> Include survivor tax and cash-flow stress
    </label>}
    {selections.calendar && <label className="mt-3 flex items-center gap-2 text-sm">
      <input type="checkbox" name="include_calendar" checked={includeCalendar} disabled={busy}
        onChange={event => setIncludeCalendar(event.currentTarget.checked)} /> Include 12-month cash-flow and tax calendar
    </label>}
    <div className="mt-3 flex flex-wrap items-center gap-3">
      <button type="button" className={button} disabled={busy} onClick={() => void generate()}>Generate packet</button>
      {packet && <>
        <button type="button" className={quiet} disabled={busy} onClick={() => void copy(packet.markdown, "Markdown copied.", markdownField.current)}>Copy Markdown</button>
        <button type="button" className={quiet} disabled={busy} onClick={() => void exporting.run(async () =>
          downloadText(packet.html, "text/html;charset=utf-8", `annual-retirement-check-in-${packet.generated_date}.html`))}>Download printable HTML</button>
        <button type="button" className={quiet} disabled={busy} onClick={() => void copy(JSON.stringify(packet.snapshot), "Snapshot JSON copied.")}>Copy snapshot JSON</button>
        <button type="button" className={quiet} disabled={busy} onClick={() => void exporting.run(async () =>
          downloadText(JSON.stringify(packet.snapshot), "application/json", `aureum-checkin-snapshot-${packet.snapshot.generated_date}.json`))}>Download snapshot JSON</button>
      </>}
      <span role="status" className="text-sm text-slate-300">
        {generation.busy ? "Generating packet…" : packet ? copied || "Packet ready." : result ? "Generate again to include the latest previews." : ""}
      </span>
    </div>
    <ErrorText>{generation.error || (packet ? exporting.error : "")}</ErrorText>
    {packet && <textarea ref={markdownField} className={`${input} mt-3 w-full font-mono text-sm`} rows={9} readOnly
      aria-label="Packet Markdown preview" value={packet.markdown} />}
  </Panel>;
}

const snapshotDiffTitle = "What Changed Since Last Check-In";
const MAX_SNAPSHOT_BYTES = 64 * 1024;
const snapshotSizeError = "Choose a check-in snapshot of 64 KiB or less.";

function moneyDelta(value: Amount | null) {
  const sign = value && value !== "0.00" && !isNegative(value) ? "+" : "";
  return `${sign}${formatUsd(value)}`;
}

function rateDelta(bps: number | null, unit: "%" | " pp") {
  return bps == null ? "N/A" : `${bps > 0 ? "+" : ""}${(bps / 100).toFixed(2)}${unit}`;
}

function GuardrailBadge({ status }: { status: keyof typeof guardrailStyle | null }) {
  const style = status == null ? { label: "Not present", color: "border-slate-600 text-slate-300" } : guardrailStyle[status];
  return <span className={`shrink-0 rounded-full border px-2 py-0.5 text-xs ${style.color}`}>{style.label}</span>;
}

function SnapshotDiffResults({ diff }: { diff: CheckInSnapshotDiff }) {
  const metrics = [
    ["Portfolio value", `${moneyDelta(diff.portfolio_delta_cents)} (${rateDelta(diff.portfolio_delta_bps, "%")})`],
    ["Annual spending", moneyDelta(diff.spending_delta_cents)],
    ["Withdrawal rate", rateDelta(diff.withdrawal_rate_delta_bps, " pp")],
    ["Effective tax rate", rateDelta(diff.effective_tax_rate_delta_bps, " pp")],
    ["Roth headroom", moneyDelta(diff.roth_headroom_delta_cents)],
    ["IRMAA headroom", moneyDelta(diff.irmaa_headroom_delta_cents)],
  ];
  const buckets = [
    ["Taxable", diff.taxable_delta_cents], ["Pre-Tax (includes HSA)", diff.pretax_delta_cents],
    ["Roth", diff.roth_delta_cents], ["Cash", diff.cash_delta_cents],
  ];
  const changes = diff.guardrail_changes.filter(row => row.changed);
  return <div className="mt-4 space-y-4">
    <p className="text-sm text-slate-300 [overflow-wrap:anywhere]">
      {diff.prior_plan_name} ({diff.prior_date}) → {diff.current_plan_name} ({diff.current_date})
    </p>
    <dl className="grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
      {metrics.map(([label, value]) => <div key={label} className="rounded-lg border border-slate-700 px-3 py-2">
        <dt className="text-sm text-slate-400">{label}</dt>
        <dd className="font-semibold tabular-nums">{value}</dd>
      </div>)}
    </dl>
    <div className="grid gap-4 sm:grid-cols-2">
      <div>
        <h3 className="mb-2 font-medium">Bucket mix</h3>
        <table className="w-full text-sm" aria-label="Bucket mix changes">
          <thead><tr><th scope="col">Bucket</th><th scope="col" className="text-right">Change</th></tr></thead>
          <tbody>{buckets.map(([label, value]) => <tr key={label}>
            <th scope="row">{label}</th><td className="text-right tabular-nums">{moneyDelta(value)}</td>
          </tr>)}</tbody>
        </table>
      </div>
      <div>
        <h3 className="mb-2 font-medium">Guardrail changes</h3>
        {changes.length === 0 ? <p className="text-sm text-slate-300">No guardrail status changes.</p> :
          <ul aria-label="Guardrail changes" className="space-y-2">
            {changes.map(row => <li key={row.id} className="flex flex-wrap items-center justify-between gap-2 text-sm">
              <span className="[overflow-wrap:anywhere]">{row.label}</span>
              <span className="flex items-center gap-1.5">
                <GuardrailBadge status={row.prior_status} /> → <GuardrailBadge status={row.current_status} />
              </span>
            </li>)}
          </ul>}
      </div>
    </div>
  </div>;
}

function SnapshotComparison({ plan, upcomingYear, overrides }: PlanPreviewProps & { overrides: CockpitOverrides }) {
  const selection = useMemo(() => ({ plan, upcomingYear, overrides }), [plan, upcomingYear, overrides]);
  const [priorJson, setPriorJson] = useState("");
  const [result, setResult] = useState<{ selection: typeof selection; diff: CheckInSnapshotDiff }>();
  const [copied, setCopied] = useState(false);
  const action = useAction();
  const diff = result?.selection === selection ? result.diff : undefined;

  const replacePrior = (text: string) => {
    setPriorJson(text);
    setResult(undefined);
    setCopied(false);
    action.setError("");
  };
  const load = (file: File) => action.run(async () => {
    if (file.size > MAX_SNAPSHOT_BYTES) throw new Error(snapshotSizeError);
    replacePrior(await file.text());
  });
  const compare = async () => {
    setResult(undefined);
    setCopied(false);
    const next = await action.run(async () => {
      if (new TextEncoder().encode(priorJson).length > MAX_SNAPSHOT_BYTES) throw new Error(snapshotSizeError);
      return api.checkinSnapshotDiffPreview(plan, upcomingYear, priorJson, { overrides });
    });
    if (next) setResult({ selection, diff: next });
  };

  return <section aria-label={snapshotDiffTitle} aria-busy={action.busy}>
    <Panel title={snapshotDiffTitle}>
      <p className="mb-3 text-sm text-slate-300">Paste or load a prior snapshot to compare it with the current plan and what-if settings.</p>
      <form onSubmit={event => { event.preventDefault(); void compare(); }}>
        <fieldset disabled={action.busy} className="min-w-0 space-y-3">
          <Field label="Prior snapshot JSON">
            <textarea value={priorJson} onChange={event => replacePrior(event.currentTarget.value)}
              rows={3} spellCheck={false} className={`${input} w-full font-mono text-sm`} />
          </Field>
          <div className="flex flex-wrap items-end gap-3">
            <Field label="Load prior snapshot JSON">
              <input type="file" accept=".json,application/json" className={`${input} w-full sm:w-fit`} onChange={event => {
                const file = event.currentTarget.files?.[0];
                event.currentTarget.value = "";
                if (file) void load(file);
              }} />
            </Field>
            <button type="submit" className={button} disabled={!priorJson.trim()}>Compare snapshot</button>
            {diff && <button type="button" className={quiet} onClick={() => void action.run(async () => {
              setCopied(false);
              await copyText(diff.markdown);
              setCopied(true);
            })}>Copy diff Markdown</button>}
            <span role="status" className="self-center text-sm text-slate-300">
              {action.busy ? "Working…" : diff ? copied ? "Diff Markdown copied." : "Comparison ready." : result ? "Compare again to use the current settings." : ""}
            </span>
          </div>
        </fieldset>
        <ErrorText>{action.error}</ErrorText>
      </form>
      {diff && <SnapshotDiffResults diff={diff} />}
    </Panel>
  </section>;
}

const signed = (n: number) => n > 0 ? `+${n}` : String(n);

type Slider = { key: keyof CockpitOverrides; label: string; min: number; max: number; step: number; text: (value: number) => string };
const sliders: Slider[] = [
  { key: "spending_delta_percent", label: "Monthly spending adjustment", min: -25, max: 25, step: 1, text: n => `${signed(n)}%` },
  { key: "retirement_year_shift", label: "Retirement year shift", min: -3, max: 5, step: 1, text: n => `${signed(n)} ${Math.abs(n) === 1 ? "year" : "years"}` },
  { key: "first_year_market_shock_percent", label: "First-year market shock", min: -40, max: 0, step: 1, text: n => `${n}%` },
  { key: "extra_roth_conversion_cents", label: "Extra Roth conversion", min: 0, max: 10_000_000, step: 100_000, text: n => formatUsd((n / 100).toFixed(2)) },
];

/** One collapsed tool in a list, so the paycheck stays on the first screen. */
function Tool({ label, detail, children }: { label: string; detail: string; children: React.ReactNode }) {
  return <details className="group py-2">
    <summary className="flex cursor-pointer list-none items-baseline justify-between gap-3 rounded-lg px-2 py-1.5 hover:bg-[var(--cnd-surface-raised)]">
      <span><span className="font-medium text-slate-100">{label}</span> <span className="text-sm text-slate-400">{detail}</span></span>
      <span aria-hidden="true" className="text-slate-400 transition-transform group-open:rotate-90">›</span>
    </summary>
    <div className="mt-2">{children}</div>
  </details>;
}

export function Cockpit({ record, onApplied, readOnly = false, saveBlocked = false }: {
  record: PlanRecord; onApplied: (plan: Plan) => void | Promise<void>; readOnly?: boolean; saveBlocked?: boolean;
}) {
  const { plan } = record;
  const upcomingYear = new Date().getFullYear() + 1;
  const [overrides, setOverrides] = useState(reset);
  const [comparison, setComparison] = useState<PlanPreviewProps & { selections: ComparisonSelections }>({ plan, upcomingYear, selections: {} });
  if (comparison.plan !== plan || comparison.upcomingYear !== upcomingYear) {
    setComparison({ plan, upcomingYear, selections: {} });
  }
  const selectComparison: ComparisonPreview["onPreview"] = (next) => {
    setComparison(current => current.plan === plan && current.upcomingYear === upcomingYear
      ? { ...current, selections: { ...current.selections, ...next } }
      : current);
  };
  const [response, setResponse] = useState<{ plan: Plan; overrides: CockpitOverrides; report: CockpitReport | null; error: string } | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [saved, setSaved] = useState(false);
  const save = useAction();
  const queue = useRef(Promise.resolve());

  useEffect(() => {
    let stale = false;
    const load = () => {
      queue.current = queue.current.then(async () => {
        if (stale) return;
        try {
          const report = await api.decumulationCockpit(plan, upcomingYear, overrides);
          if (!stale) setResponse({ plan, overrides, report, error: "" });
        } catch (e) {
          if (!stale) setResponse({ plan, overrides, report: null, error: errorText(e) });
        }
      });
    };
    const timer = overrides === reset ? undefined : window.setTimeout(load, 200);
    if (timer === undefined) load();
    return () => { stale = true; window.clearTimeout(timer); };
  }, [plan, upcomingYear, overrides]);

  const pending = response?.plan !== plan || response.overrides !== overrides;
  const report = response?.plan === plan ? response.report : null;
  const editable = overrides.spending_delta_percent !== 0 || overrides.extra_roth_conversion_cents !== 0;
  const conversionYear = report?.paycheck.year ?? 0;
  let applyHint = "";
  if (editable && readOnly) {
    applyHint = "This is a read-only copy, so what-if changes can't be saved.";
  } else if (editable && saveBlocked) {
    applyHint = "Finish or close the open plan edits before applying this preview.";
  } else if (!pending && report && overrides.extra_roth_conversion_cents > 0) {
    if (conversionYear < plan.first_year || conversionYear >= plan.first_year + plan.years) {
      applyHint = "Choose a conversion year within the saved plan before applying these changes.";
    } else if (report.conversion_projected !== report.conversion_requested) {
      applyHint = "Reduce the extra conversion to an amount the plan can fund.";
    }
  }
  const canApply = editable && !pending && !!report && !save.busy && !applyHint;
  const change = (next: CockpitOverrides) => { setOverrides(next); setConfirming(false); setSaved(false); save.setError(""); };
  const apply = async () => {
    if (!canApply || !confirming) return;
    const result = await save.run(async () => {
      const updated = await api.applyDecumulationCockpit(record.id, plan, upcomingYear, overrides);
      await onApplied(updated);
      return updated;
    });
    if (result) {
      change({ ...overrides, spending_delta_percent: 0, extra_roth_conversion_cents: 0 });
      setSaved(true);
    }
  };

  return <div className="space-y-4">
    <div>
      <h2 className="text-xl font-semibold">Retirement Paycheck & Guardrails</h2>
      <p className="mt-1 text-sm text-slate-300" role="status">{plan.name} · {pending ? "Updating forecast…" : report?.what_if_active ? "What-if preview" : "Saved plan"}</p>
      <ErrorText>{pending ? "" : response?.error}</ErrorText>
      <Loading when={pending && !report} />
    </div>
    {report && <Summary report={report} />}
    <div className="grid items-start gap-4 lg:grid-cols-[minmax(0,1.25fr)_minmax(0,1fr)]">
      {report && <Waterfall paycheck={report.paycheck} />}
      <div className="min-w-0 space-y-4">
        {report && <TaxWindow report={report} />}
        <Panel title="What if?" actions={<button type="button" className={quiet} disabled={save.busy} onClick={() => change(reset)}>Reset sliders</button>}>
          <div className="grid gap-3">
            {sliders.map(slider => <label key={slider.key} className="grid gap-1 text-sm">
              <span className="flex justify-between gap-2"><span>{slider.label}</span><span className="font-medium text-accent-text">{slider.text(overrides[slider.key])}</span></span>
              <input type="range" className="w-full accent-[var(--cnd-accent)]" aria-label={slider.label} aria-valuetext={slider.text(overrides[slider.key])}
                min={slider.min} max={slider.max} step={slider.step} value={overrides[slider.key]} disabled={save.busy}
                onChange={event => change({ ...overrides, [slider.key]: Number(event.currentTarget.value) })} />
            </label>)}
          </div>
          <p className="mt-3 text-xs text-slate-400">The earliest paycheck is {upcomingYear}. The selected start uses today's balances and the plan's scheduled income dates.</p>
          <p className="mt-1 text-xs text-slate-400">The shock reduces first-year stock values against the expected path after the year's withdrawals.</p>
          {plan.two_budgets?.spend_down && <p className="mt-1 text-xs text-slate-400">Spending adjusts Everyday. Spend-down recalculates Decum from the available portfolio.</p>}
          <button type="button" className={`${button} mt-3`} disabled={!canApply} onClick={() => setConfirming(true)}>Apply spending/conversion to saved plan</button>
          {applyHint && <p className="mt-2 text-xs text-amber-200">{applyHint}</p>}
          {confirming && <section aria-label="Confirm plan changes" className="mt-3 space-y-2 rounded-lg border border-amber-400/60 p-3 text-sm">
            {overrides.spending_delta_percent !== 0 && <p>Adjust the saved recurring spending by {signed(overrides.spending_delta_percent)}%.</p>}
            {overrides.extra_roth_conversion_cents > 0 && <p>Add {sliders[3].text(overrides.extra_roth_conversion_cents)} to Roth conversions scheduled for {conversionYear}.</p>}
            <div className="flex flex-wrap gap-2">
              <button type="button" className={button} disabled={!canApply} onClick={() => void apply()}>Confirm save</button>
              <button type="button" className={quiet} disabled={save.busy} onClick={() => setConfirming(false)}>Cancel</button>
            </div>
          </section>}
          <ErrorText>{save.error}</ErrorText>
          {saved && <p role="status" className="mt-2 text-sm text-emerald-300">Saved plan updated.</p>}
        </Panel>
      </div>
    </div>
    {report && <Panel title="Guardrails">
      <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
        {report.guardrails.map(guardrail => <article key={guardrail.id} aria-label={guardrail.title}
          className={`rounded-lg border p-3 ${guardrailStyle[guardrail.status].color}`}>
          <div className="flex flex-wrap items-baseline justify-between gap-x-2">
            <h3 className="text-sm font-semibold text-slate-100">{guardrail.title}</h3>
            <span className="text-xs font-semibold">{guardrailStyle[guardrail.status].label}</span>
          </div>
          <p className="mt-2 text-lg font-semibold">{guardrail.metric}</p>
          <p className="mt-1 text-sm text-slate-300">{guardrail.summary}</p>
          {guardrail.id === "sequence" && !pending && overrides.first_year_market_shock_percent !== 0 && <p className="mt-1 text-xs text-slate-300">
            Ending balance without shock <Money value={report.horizon.unshocked_ending_balance} />
            {report.horizon.unshocked_depleted_year != null && ` · savings reach $0 in ${report.horizon.unshocked_depleted_year}`}
          </p>}
        </article>)}
      </div>
    </Panel>}
    <Panel title="Planning tools">
      <p className="text-sm text-slate-400">Each tool previews a change against the plan above; open one to try it.</p>
      <div className="mt-2 divide-y divide-[var(--cnd-line)]">
      <Tool label={calendarTitle} detail="Monthly inflows, spending, Medicare, and IRS estimated tax dates.">
        <CashFlowCalendarPlanner plan={plan} upcomingYear={upcomingYear} onPreview={selectComparison} />
      </Tool>
      <Tool label="Survivor / Widow's Tax Penalty" detail="Single-filer taxes, Medicare and lost Social Security.">
        <SurvivorPenaltyPlanner plan={plan} upcomingYear={upcomingYear} onPreview={selectComparison} />
      </Tool>
      <Tool label="Spending strategy" detail="Compare withdrawal orders and spending rules.">
      <DrawdownComparator plan={plan} upcomingYear={upcomingYear} overrides={overrides} onPreview={selectComparison} />
      </Tool>
      <Tool label="Social Security" detail="When each of you claims, and what a survivor keeps.">
      <SocialSecurityExplorer plan={plan} onPreview={selectComparison} />
      </Tool>
      <Tool label="Roth conversions" detail="A conversion ladder against your tax headroom.">
      <RothLadder plan={plan} upcomingYear={upcomingYear} onPreview={selectComparison} />
      </Tool>
      <Tool label={rmdScheduleTitle} detail="Project required distributions, charitable gifts, and shortfall penalties.">
      <RmdSchedulePlanner plan={plan} upcomingYear={upcomingYear} onPreview={selectComparison} />
      </Tool>
      <Tool label="Stress test" detail="Bad markets early in retirement, against the guardrails.">
      <StressExplorer plan={plan} upcomingYear={upcomingYear} onPreview={selectComparison} />
      </Tool>
      <Tool label="Healthcare and long-term care" detail="A cushion for premiums, out-of-pocket costs and care.">
      <HealthcareExplorer plan={plan} upcomingYear={upcomingYear} onPreview={selectComparison} />
      </Tool>
      <Tool label="Cash refill and rebalancing" detail="Which holdings to sell to refill cash.">
      <CashRefillPlanner plan={plan} upcomingYear={upcomingYear} onPreview={selectComparison} />
      </Tool>
      <Tool label="Giving" detail="Gifts and donations against the tax brackets.">
      <GivingPlanner plan={plan} upcomingYear={upcomingYear} onPreview={selectComparison} />
      </Tool>
      <Tool label="Tax-loss harvesting" detail="Losses to realize, with the wash-sale rule checked.">
      <HarvestPlanner plan={plan} upcomingYear={upcomingYear} onPreview={selectComparison} />
      </Tool>
      <Tool label="Legacy" detail="What heirs would pay on inherited IRAs.">
      <LegacyPlanner plan={plan} upcomingYear={upcomingYear} onPreview={selectComparison} />
      </Tool>
      </div>
    </Panel>
    <Panel title="Annual check-in">
      <div className="divide-y divide-[var(--cnd-line)]">
      <Tool label="Check-in packet" detail="An offline brief to read and share once a year.">
        <AnnualCheckInPacket plan={plan} upcomingYear={upcomingYear} overrides={overrides} selections={comparison.selections} />
      </Tool>
      <Tool label="Compare with last year" detail="Load a saved snapshot to see what changed since.">
        <SnapshotComparison plan={plan} upcomingYear={upcomingYear} overrides={overrides} />
      </Tool>
      </div>
    </Panel>
  </div>;
}
