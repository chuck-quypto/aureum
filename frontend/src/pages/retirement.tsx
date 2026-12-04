import { useFeature } from "../features";
import { useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { Area, ComposedChart, Line, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts";
import { api } from "../api";
import type { Bucket, IncomeKind, MonteCarlo, Plan, PlanAccount, PlannedProject, PlanProjection, PlanRecord, Spending, SpendingRule, Stream, TwoBudgetPlan } from "../api";
import { commitAmount, commitMonth, commitName, commitNumber, commitOptionalAmount, commitOptionalNumber } from "../commit";
import { formatUsd, parseUsd, toNumber } from "../money";
import { recentEverydayAverage } from "../plan";
import { RmdTracker } from "./rmds";
import { SurvivorView } from "./survivor";
import { HouseholdPanel } from "./household";
import { Cockpit } from "./cockpit";
import { StateSelect } from "../us-states";
import { Commit, ErrorText, Field, Loading, Money, MoneyDetails, Page, Panel, Tabs, button, chartTooltip, input, quiet, useAction, useData } from "../ui";

// These IDs travel with row edits and stay out of the saved plan JSON.
const rowId = Symbol("retirement row ID");
let lastRowId = 0;
type EditorRow<T> = T & { [rowId]: number };
type EditorBudgets = Omit<TwoBudgetPlan, "projects"> & { projects: EditorRow<PlannedProject>[] };
type EditorPlan = Omit<Plan, "two_budgets" | "roth_conversions"> & {
  two_budgets?: EditorBudgets | null;
  roth_conversions: EditorRow<Plan["roth_conversions"][number]>[];
};
type SetPlan = (patch: Partial<EditorPlan>) => void;
const identifyRow = <T extends object,>(row: T): EditorRow<T> => ({ ...row, [rowId]: ++lastRowId });

function identifyRows(plan: Plan): EditorPlan {
  return {
    ...plan,
    two_budgets: plan.two_budgets && { ...plan.two_budgets, projects: plan.two_budgets.projects.map(identifyRow) },
    roth_conversions: plan.roth_conversions.map(identifyRow),
  };
}

const BUCKETS: [Bucket, string][] = [
  ["cash", "Cash"], ["taxable", "Taxable investments"], ["traditional", "Traditional IRA / 401(k)"],
  ["roth", "Roth"], ["hsa", "HSA"],
];
const KINDS: [IncomeKind, string][] = [
  ["social_security", "Social Security"], ["deferred_comp", "Deferred compensation"], ["pension", "Pension"], ["other", "Other"],
];
const bucketName = (b: Bucket) => BUCKETS.find(([v]) => v === b)?.[1] ?? b;
const axis = { stroke: "#94a3b8", fontSize: 12 };
const thousands = (v: number) => `$${Math.round(v / 1000).toLocaleString()}k`;
const dollars = (v: unknown) => Array.isArray(v) ? v.map(x => formatUsd(Number(x).toFixed(2))).join(" to ") : formatUsd(Number(v).toFixed(2));
const ages = (a: number[]) => a.join(" and ");

function Section({ title, hint, children }: { title: string; hint?: string; children: ReactNode }) {
  return (
    <div className="border-t border-slate-700 pt-4">
      <h3 className="font-medium">{title}</h3>
      {hint && <p className="text-xs text-slate-400">{hint}</p>}
      <div className="mt-2">{children}</div>
    </div>
  );
}

function AccountsSection({ plan, set, balances }: { plan: Plan; set: SetPlan; balances: Map<number, string | null> }) {
  const update = (id: number, patch: Partial<PlanAccount>) => set({ accounts: plan.accounts.map(a => a.account_id === id ? { ...a, ...patch } : a) });
  return (
    <Section title="Accounts" hint="Balances are today's, from your latest sync. Deferred compensation is under Income instead. Gain % is the share of a taxable account that is unrealized gain; withdrawals realize it at average cost. Mark a traditional IRA you inherited: required-distribution estimates use the owners' own rules only, so Aureum flags it for review.">
      <div className="overflow-x-auto">
        <table className="text-sm">
          <thead><tr><th>Account</th><th className="text-right">Balance</th><th>Kind</th>{plan.people.length > 1 && <th>Owner</th>}<th>Stocks %</th><th title="Unrealized long-term gain as a share of a taxable account's balance">Gain %</th><th title="A beneficiary IRA inherited from someone else">Inherited</th><th></th></tr></thead>
          <tbody>
            {plan.accounts.map(a => (
              <tr key={a.account_id}>
                <td>{a.name}</td>
                <td className="text-right"><Money value={balances.get(a.account_id)} /></td>
                <td><select aria-label={`Kind of ${a.name}`} className={`${input} py-1`} value={a.bucket} onChange={e => update(a.account_id, { bucket: e.target.value as Bucket })}>
                  {BUCKETS.map(([v, l]) => <option key={v} value={v}>{l}</option>)}
                </select></td>
                {plan.people.length > 1 && (
                  <td><select aria-label={`Owner of ${a.name}`} className={`${input} py-1`} value={a.owner} onChange={e => update(a.account_id, { owner: e.target.value })}>
                    {plan.people.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
                  </select></td>
                )}
                <td>{a.bucket === "cash" ? <span className="text-slate-500">cash</span> : (
                  <Commit label={`Stock share of ${a.name}`} className={`${input} w-16 py-1`} value={String(Math.round(a.stocks_percent))} onCommit={t => commitNumber(t, 0, 100, n => update(a.account_id, { stocks_percent: n }))} />
                )}</td>
                <td>{a.bucket === "taxable" && (
                  <Commit label={`Gain share of ${a.name}`} className={`${input} w-16 py-1`} value={a.gain_percent == null ? "" : String(a.gain_percent)}
                    onCommit={t => commitOptionalNumber(t, 0, 100, n => update(a.account_id, { gain_percent: n }))} />
                )}</td>
                <td className="text-center">{a.bucket === "traditional" && (
                  <input type="checkbox" aria-label={`${a.name} is an inherited IRA`} checked={a.inherited ?? false}
                    onChange={e => update(a.account_id, { inherited: e.target.checked })} />
                )}</td>
                <td><button type="button" className="text-xs text-rose-300 underline" onClick={() => set({ accounts: plan.accounts.filter(x => x.account_id !== a.account_id) })}>Leave out</button></td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </Section>
  );
}

const DEFAULT_SPENDING: Spending = { rule: "fixed", great_year_percent: 15, guardrail_percent: 20, adjust_percent: 10, ceiling_percent: 5, floor_percent: 2.5 };
const RULES: [SpendingRule, string, string][] = [
  ["fixed", "Fixed", "The first year's spending, raised by inflation every year whatever the markets do."],
  ["market_years", "Good and bad years", "No inflation raise after a year the savings lost money; twice the raise after a great year."],
  ["guardrails", "Guardrails (Guyton-Klinger)", "No raise after a losing year while the withdrawal rate is above where it started. When the rate climbs past the guardrail above its start, spending is cut; when it falls past the guardrail below, spending is raised."],
  ["dynamic", "Dynamic (Vanguard)", "Spending follows the savings at the starting withdrawal rate, but rises no more than the ceiling and falls no more than the floor in a year, after inflation."],
];

function SpendingSection({ plan, set }: { plan: Plan; set: SetPlan }) {
  const s = plan.spending ?? DEFAULT_SPENDING;
  const update = (patch: Partial<Spending>) => set({ spending: { ...s, ...patch } });
  const percent = (label: string, key: keyof Omit<Spending, "rule">) => (
    <Field label={label}>
      <Commit label={label} className={`${input} w-20 py-1`} value={String(s[key])} onCommit={t => commitNumber(t, 0, 100, n => update({ [key]: n }))} />
    </Field>
  );
  if (plan.two_budgets?.spend_down) return null;
  if (plan.two_budgets) {
    return (
      <Section title="Decum guardrails" hint="Each year Decum rises with inflation, but not after a losing year while its rate is above the starting rate. When the rate passes the guardrail above its start, Decum is cut; past the one below, it is raised.">
        <div className="flex flex-wrap items-end gap-3">{percent("Guardrail %", "guardrail_percent")}{percent("Cut or raise %", "adjust_percent")}</div>
      </Section>
    );
  }
  return (
    <Section title="Spending strategy" hint={RULES.find(r => r[0] === s.rule)?.[2]}>
      <div className="flex flex-wrap items-end gap-3">
        <Field label="Strategy">
          <select aria-label="Spending strategy" className={`${input} py-2`} value={s.rule} onChange={e => update({ rule: e.target.value as SpendingRule })}>
            {RULES.map(([v, l]) => <option key={v} value={v}>{l}</option>)}
          </select>
        </Field>
        {s.rule === "market_years" && percent("Great year: gain of at least %", "great_year_percent")}
        {s.rule === "guardrails" && <>{percent("Guardrail %", "guardrail_percent")}{percent("Cut or raise %", "adjust_percent")}</>}
        {s.rule === "dynamic" && <>{percent("Ceiling %", "ceiling_percent")}{percent("Floor %", "floor_percent")}</>}
      </div>
    </Section>
  );
}

/** Where the first year's draw from investments goes, with two budgets. */
function DrawSplit({ y }: { y: PlanProjection["years"][number] }) {
  const n = toNumber;
  const income = n(y.social_security) + n(y.other_income) + n(y.rmd);
  const decumPart = Math.max(n(y.decum), n(y.projects));
  const gap = n(y.everyday) - income;
  const medicare = n(y.medicare) + n(y.irmaa);
  const money = (v: number) => <Money value={v.toFixed(2)} />;
  return (
    <div className="mb-3 text-sm">
      <p>
        In {y.year} the plan takes {money(n(y.withdrawn))} from investments: Decum {money(decumPart)}
        {gap > 0 ? <>, everyday not covered by income {money(gap)}</> : null}, Medicare {money(medicare)}, and income tax {money(n(y.income_tax))}
        {gap < 0 ? <>, less {money(-gap)} of income left after everyday</> : null}.
        {" "}Income here is Social Security, other income and RMDs: {money(income)} against everyday of {money(n(y.everyday))}.
      </p>
      {gap > 0 && <p className="mt-1 text-amber-200">Everyday is {money(gap / 12)} a month more than income, so it draws on investments every year on top of Decum. Check that everyday doesn't include Decum projects.</p>}
    </div>
  );
}

/** Spending as two budgets: everyday from income, Decum as a guarded rate of the investments. */
function TwoBudgetsSection({ plan, set }: { plan: EditorPlan; set: SetPlan }) {
  const t = plan.two_budgets ?? null;
  const action = useAction();
  const [found, setFound] = useState<string>("");
  const on = useFeature("two_budgets");
  const update = (patch: Partial<EditorBudgets>) => { if (t) set({ two_budgets: { ...t, ...patch } }); };
  const projects = t?.projects ?? [];
  const setProject = (id: number, patch: Partial<PlannedProject>) => update({ projects: projects.map(p => p[rowId] === id ? { ...p, ...patch } : p) });
  // Actual everyday spending over the last 12 full months, without Decum.
  const [actual, setActual] = useState<string | null>(null);
  useEffect(() => {
    recentEverydayAverage().then(setActual).catch(() => setActual(null));
  }, []);
  const turnOn = (on: boolean) => set({ two_budgets: on ? { everyday_monthly: actual ?? plan.monthly_spending, decum_rate_percent: 4, projects: [], spend_down: false } : null });
  if (!on && !t) return null;
  return (
    <Section title="Two budgets" hint="Everyday spending follows inflation and is never cut. Decum starts as a share of what's invested (not cash) and follows the guardrails below each year. A planned project bigger than its year's Decum is paid in full anyway.">
      <label className="flex items-center gap-2 text-sm">
        <input type="checkbox" checked={t !== null} onChange={e => turnOn(e.target.checked)} />
        Plan with an everyday budget and a Decum budget (replaces monthly spending)
      </label>
      {t && (
        <div className="mt-3 space-y-3">
          <div className="flex flex-wrap items-end gap-3">
            <Field label={`Everyday a month (${plan.dollars_year} dollars)`}>
              <Commit label="Everyday a month" className={`${input} w-32`} value={t.everyday_monthly} onCommit={v => commitAmount(v, c => update({ everyday_monthly: c }))} />
            </Field>
            <Field label="How Decum is set each year">
              <select aria-label="How Decum is set" className={`${input} py-2`} value={t.spend_down ? "down" : "rails"} onChange={e => update({ spend_down: e.target.value === "down" })}>
                <option value="rails">Guardrails around a starting rate</option>
                <option value="down">Spend down to about $0 by the last year</option>
              </select>
            </Field>
            {!t.spend_down && <>
            <Field label="Decum rate, first year %">
              <Commit label="Decum rate" className={`${input} w-20`} value={String(t.decum_rate_percent)} onCommit={v => commitNumber(v, 0, 20, n => update({ decum_rate_percent: n }))} />
            </Field>
            <button className={quiet} disabled={action.busy} onClick={async () => {
              const r = await action.run(() => api.sustainableDecumRate(plan));
              if (r === undefined) return;
              if (r === null) { setFound("Even with no Decum, this plan doesn't pay out in 9 markets of 10."); return; }
              update({ decum_rate_percent: r }); setFound(`${r}% is the highest first-year Decum rate that pays everything in 9 market paths of 10. It's now set; run the plan to see it.`);
            }}>{action.busy ? "Searching…" : "Find the rate that holds in 9 markets of 10"}</button>
            </>}
          </div>
          {t.spend_down && <p className="text-xs text-slate-400">Each year Decum is what's left in savings, paid out evenly in today's dollars over the plan's remaining years at the average returns, less what everyday, Medicare and tax draw that year. It's recalculated every year, so good markets raise it and bad ones lower it, and savings end near $0 in {plan.first_year + plan.years - 1}.</p>}
          {actual && actual !== t.everyday_monthly && (
            <p className="text-sm">
              Your actual everyday spending, without Decum, averaged <Money value={actual} /> a month over the last 12 months.{" "}
              <button className={`${quiet} py-1`} onClick={() => update({ everyday_monthly: actual })}>Use it</button>
            </p>
          )}
          <p className="text-xs text-slate-400">Everyday is only the spending your income pays. Any part of it your income doesn't cover comes out of investments on top of Decum, so don't include Decum projects here.</p>
          {found && <p className="text-sm text-sky-200">{found}</p>}
          <ErrorText>{action.error}</ErrorText>
          <table className="text-sm">
            <thead><tr><th>Year</th><th>Planned project</th><th className="text-right">Cost ({plan.dollars_year} dollars)</th><th /></tr></thead>
            <tbody>
              {projects.map(p => (
                <tr key={p[rowId]}>
                  <td><Commit label="Project year" className={`${input} w-20 py-1`} value={String(p.year)} onCommit={v => commitNumber(v, 1900, 2200, n => setProject(p[rowId], { year: Math.round(n) }))} /></td>
                  <td><Commit label="Project name" className={`${input} w-56 py-1`} value={p.name} onCommit={v => commitName(v, name => setProject(p[rowId], { name }))} /></td>
                  <td className="text-right"><Commit label="Project cost" className={`${input} w-32 py-1 text-right`} value={p.amount} onCommit={v => commitAmount(v, amount => setProject(p[rowId], { amount }))} /></td>
                  <td><button className={`${quiet} py-1`} onClick={() => update({ projects: projects.filter(project => project[rowId] !== p[rowId]) })}>Remove</button></td>
                </tr>
              ))}
            </tbody>
          </table>
          <button className={quiet} onClick={() => update({ projects: [...projects, identifyRow({ year: plan.first_year + 2, name: "New car", amount: "40000.00" })] })}>Add a planned project</button>
        </div>
      )}
    </Section>
  );
}

function IncomeSection({ plan, set }: { plan: Plan; set: SetPlan }) {
  const update = (id: string, patch: Partial<Stream>) => set({ income: plan.income.map(s => s.id === id ? { ...s, ...patch } : s) });
  const month = (label: string, value: string, commit: (v: string) => void) =>
    <Commit label={label} type="month" className={`${input} py-1`} value={value} onCommit={t => commitMonth(t, commit)} />;
  const add = () => {
    let n = plan.income.length + 1;
    while (plan.income.some(s => s.id === `income${n}`)) n++;
    set({ income: [...plan.income, { id: `income${n}`, name: "New income", kind: "other", owner: plan.people[0].id, monthly: "0.00", start: `${plan.first_year}-01`, end: null, cola: false }] });
  };
  return (
    <Section title="Income" hint="Monthly amounts before tax. Payments that rise with inflation are in today's dollars; fixed payments are the actual amount. For a payout whose balance earns interest, the monthly amount is the first payment.">
      <div className="overflow-x-auto">
        <table className="text-sm">
          <thead><tr><th>Name</th><th>Kind</th>{plan.people.length > 1 && <th>Whose</th>}<th>Monthly</th><th>From</th><th>Until</th><th>Rises with inflation</th><th title="For payouts of balance left / payments left: the yearly rate the balance earns. Each payment is the last one times 1 + rate / 12.">Balance earns %</th><th></th></tr></thead>
          <tbody>
            {plan.income.map(s => (
              <tr key={s.id}>
                <td><Commit label="Income name" className={`${input} w-48 py-1`} value={s.name} onCommit={t => commitName(t, name => update(s.id, { name }))} /></td>
                <td><select aria-label={`Kind of ${s.name}`} className={`${input} py-1`} value={s.kind} onChange={e => update(s.id, { kind: e.target.value as IncomeKind })}>
                  {KINDS.map(([v, l]) => <option key={v} value={v}>{l}</option>)}
                </select></td>
                {plan.people.length > 1 && (
                  <td><select aria-label={`Whose ${s.name}`} className={`${input} py-1`} value={s.owner} onChange={e => update(s.id, { owner: e.target.value })}>
                    {plan.people.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
                  </select></td>
                )}
                <td><Commit label={`${s.name} monthly`} value={s.monthly} onCommit={t => commitAmount(t, monthly => update(s.id, { monthly }))} /></td>
                <td>{month(`${s.name} from`, s.start, v => update(s.id, { start: v }))}</td>
                <td className="flex items-center gap-1">
                  {s.end === null
                    ? <button type="button" className="text-xs underline" onClick={() => update(s.id, { end: `${plan.first_year + 9}-12` })}>For life</button>
                    : <>{month(`${s.name} until`, s.end, v => update(s.id, { end: v }))}<button type="button" className="text-xs underline" onClick={() => update(s.id, { end: null })}>for life</button></>}
                </td>
                <td className="text-center"><input type="checkbox" aria-label={`${s.name} rises with inflation`} checked={s.cola} onChange={e => update(s.id, { cola: e.target.checked })} /></td>
                <td><Commit label={`Rate ${s.name}'s balance earns`} className={`${input} w-16 py-1`} value={s.earns_percent == null ? "" : String(s.earns_percent)}
                  onCommit={t => commitOptionalNumber(t, 0, 20, n => update(s.id, { earns_percent: n }))} /></td>
                <td><button type="button" className="text-xs text-rose-300 underline" onClick={() => set({ income: plan.income.filter(x => x.id !== s.id) })}>Remove</button></td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <button type="button" className={`${quiet} mt-2`} onClick={add}>Add income</button>
    </Section>
  );
}

function OrderSection({ plan, set }: { plan: Plan; set: SetPlan }) {
  const move = (i: number, d: number) => {
    const order = [...plan.withdrawal_order];
    [order[i], order[i + d]] = [order[i + d], order[i]];
    set({ withdrawal_order: order });
  };
  return (
    <Section title="Withdrawal order" hint="After income and RMDs, spending and tax come from these in order.">
      <ol className="space-y-1 text-sm">
        {plan.withdrawal_order.map((b, i) => (
          <li key={b} className="flex items-center gap-2">
            <span className="w-6 text-slate-400">{i + 1}.</span><span className="w-56">{bucketName(b)}</span>
            <button type="button" className="text-xs underline disabled:opacity-30" disabled={i === 0} onClick={() => move(i, -1)}>Up</button>
            <button type="button" className="text-xs underline disabled:opacity-30" disabled={i === plan.withdrawal_order.length - 1} onClick={() => move(i, 1)}>Down</button>
          </li>
        ))}
      </ol>
    </Section>
  );
}

function AssumptionsSection({ plan, set }: { plan: Plan; set: SetPlan }) {
  const a = plan.assumptions;
  const rate = (label: string, key: Exclude<keyof Plan["assumptions"], "next_cola_percent">, min: number, max: number) => (
    <Field label={label}>
      <Commit label={label} className={`${input} w-20 py-1`} value={String(a[key])} onCommit={t => commitNumber(t, min, max, n => set({ assumptions: { ...a, [key]: n } }))} />
    </Field>
  );
  return (
    <Section title="Market assumptions" hint="Yearly averages after fees. Volatility is how much a typical year swings; the Monte Carlo run uses it.">
      <div className="flex flex-wrap gap-3">
        {rate("Stocks %/yr", "stocks_return_percent", -20, 30)}
        {rate("Stock volatility %", "stocks_volatility_percent", 0, 80)}
        {rate("Bonds %/yr", "bonds_return_percent", -20, 30)}
        {rate("Bond volatility %", "bonds_volatility_percent", 0, 80)}
        {rate("Cash %/yr", "cash_return_percent", -20, 30)}
        {rate("Inflation %/yr", "inflation_percent", -20, 30)}
        <Field label={`Social Security raise for ${plan.dollars_year + 1} %`} hint="Blank follows inflation">
          <Commit label="Next Social Security raise" className={`${input} w-20 py-1`} value={a.next_cola_percent == null ? "" : String(a.next_cola_percent)}
            onCommit={t => commitOptionalNumber(t, -10, 20, n => set({ assumptions: { ...a, next_cola_percent: n } }))} />
        </Field>
        <Field label={`Medicare Part B a month (${plan.dollars_year})`} hint="Per person; blank if Social Security is entered after it">
          <Commit label="Medicare Part B premium" className={`${input} w-24 py-1`} value={plan.part_b_monthly ?? ""} onCommit={t => commitOptionalAmount(t, v => set({ part_b_monthly: v }))} />
        </Field>
      </div>
    </Section>
  );
}

function LifespanSection({ plan, set }: { plan: Plan; set: SetPlan }) {
  const last = plan.first_year + plan.years - 1;
  const setAge = (id: string, through_age: number | null) =>
    set({ people: plan.people.map(p => p.id === id ? { ...p, through_age } : p) });
  return (
    <Section title="Lifespans" hint={plan.people.length > 1 ? "Leave blank to plan through the last year. After the first death, the survivor files single, keeps the larger Social Security benefit and takes over the traditional accounts; other income continues." : "Leave blank to plan through the last year."}>
      <div className="flex flex-wrap gap-3">
        {plan.people.map(p => (
          <Field key={p.id} label={`${p.name} through age`} hint={`Age ${last - p.birth_year} in ${last}`}>
            <Commit label={`${p.name} through age`} className={`${input} w-20 py-1`} value={p.through_age == null ? "" : String(p.through_age)}
              onCommit={t => commitOptionalNumber(t, plan.dollars_year - p.birth_year, 120, n => setAge(p.id, n === null ? null : Math.round(n)))} />
          </Field>
        ))}
        {plan.people.length > 1 && (
          <Field label="Survivor spending %" hint="Of the couple's spending">
            <Commit label="Survivor spending percent" className={`${input} w-20 py-1`} value={String(plan.survivor_spending_percent)} onCommit={t => commitNumber(t, 0, 200, n => set({ survivor_spending_percent: n }))} />
          </Field>
        )}
      </div>
    </Section>
  );
}

function ConversionsSection({ plan, set }: { plan: EditorPlan; set: SetPlan }) {
  const rows = plan.roth_conversions;
  const update = (id: number, patch: Partial<Plan["roth_conversions"][number]>) =>
    set({ roth_conversions: rows.map(r => r[rowId] === id ? { ...r, ...patch } : r) });
  const last = plan.first_year + plan.years - 1;
  // This year (when the plan starts later) or a year the plan runs.
  const runs = (y: number) => (y === plan.dollars_year && y < plan.first_year) || (y >= plan.first_year && y <= last);
  const after = rows.length ? Math.max(...rows.map(r => r.year)) + 1 : Math.min(plan.dollars_year, plan.first_year);
  const next = runs(after) ? after : Math.max(after, plan.first_year);
  return (
    <Section title="Roth conversions" hint={`Moved from traditional accounts to Roth at the start of the year; the tax is paid like other spending. A conversion in ${plan.dollars_year} happens before the plan starts and only adds its tax. A big conversion can raise Medicare premiums (IRMAA) two years later.`}>
      {rows.length > 0 && (
        <table className="text-sm">
          <thead><tr><th>Year</th><th>Amount</th><th></th></tr></thead>
          <tbody>
            {rows.map(r => (
              <tr key={r[rowId]}>
                <td><Commit label="Conversion year" className={`${input} w-20 py-1`} value={String(r.year)} onCommit={t => commitNumber(t, 1900, 2200, n => {
                  const year = Math.round(n);
                  if (!runs(year)) return `Enter ${plan.dollars_year < plan.first_year ? `${plan.dollars_year} or ` : ""}a year from ${plan.first_year} to ${last}.`;
                  update(r[rowId], { year });
                })} /></td>
                <td><Commit label={`Conversion in ${r.year}`} value={r.amount} onCommit={t => commitAmount(t, amount => update(r[rowId], { amount }))} /></td>
                <td><button type="button" className="text-xs text-rose-300 underline" onClick={() => set({ roth_conversions: rows.filter(row => row[rowId] !== r[rowId]) })}>Remove</button></td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {!plan.accounts.some(a => a.bucket === "roth") && <p className="text-sm text-amber-200">Conversions need an account treated as Roth in the plan.</p>}
      <button type="button" className={`${quiet} mt-2`} disabled={next > last} onClick={() => set({ roth_conversions: [...rows, identifyRow({ year: next, amount: "0.00" })] })}>Add a conversion year</button>
    </Section>
  );
}

type Comparison = { name: string; projection: PlanProjection; odds: MonteCarlo };

function Compare({ plans }: { plans: PlanRecord[] }) {
  const [picked, setPicked] = useState<number[]>([]);
  const [rows, setRows] = useState<Comparison[]>([]);
  const action = useAction();
  const toggle = (id: number) => setPicked(p => p.includes(id) ? p.filter(x => x !== id) : [...p, id]);
  // A save reloads `plans`; results for the old inputs, finished or still running, are dropped.
  const current = useRef(plans);
  useEffect(() => { current.current = plans; setRows([]); }, [plans]);
  return (
    <Panel title="Compare plans">
      <p className="mb-2 text-sm text-slate-400">Copy a plan, change one thing (spending or its strategy, withdrawal order, Roth conversions), save it, then compare. All plans use today's balances and the same market paths.</p>
      <div className="flex flex-wrap gap-3 text-sm">
        {plans.map(r => (
          <label key={r.id} className="flex items-center gap-1">
            <input type="checkbox" checked={picked.includes(r.id)} onChange={() => toggle(r.id)} />{r.plan.name}
          </label>
        ))}
      </div>
      <button className={`${button} mt-3`} disabled={action.busy || picked.length < 2} onClick={async () => {
        const out = await action.run(async () => {
          const result: Comparison[] = [];
          for (const r of plans.filter(p => picked.includes(p.id))) {
            result.push({ name: r.plan.name, projection: await api.retirementProjection(r.plan), odds: await api.retirementMonteCarlo(r.plan, 1) });
          }
          return result;
        });
        if (out && current.current === plans) setRows(out);
      }}>{action.busy ? "Running…" : "Compare"}</button>
      <ErrorText>{action.error}</ErrorText>
      {rows.length > 0 && (
        <div className="mt-3 overflow-x-auto">
          <table className="text-sm">
            <thead><tr>
              <th>Plan</th><th className="text-right">Spending fully paid</th><th className="text-right">Median left at end (today's $)</th>
              <th className="text-right">Bad case</th><th className="text-right">Average spending (median)</th><th className="text-right">Lowest year's spending (bad case)</th><th className="text-right">Lifetime income tax (median)</th>
            </tr></thead>
            <tbody>
              {rows.map(c => {
                const last = c.odds.bands[c.odds.bands.length - 1];
                return (
                  <tr key={c.name}>
                    <td>{c.name}</td>
                    <td className="text-right">{c.odds.success_percent.toFixed(0)}%</td>
                    <td className="text-right"><Money value={last?.median} /></td>
                    <td className="text-right">{c.odds.bad_case_runs_out ? `runs out ${c.odds.bad_case_runs_out}` : <Money value={last?.low} />}</td>
                    <td className="text-right"><Money value={c.odds.median_spending} /></td>
                    <td className="text-right"><Money value={c.odds.low_spending} /></td>
                    <td className="text-right"><Money value={c.odds.median_lifetime_tax} /></td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </Panel>
  );
}

function PlanEditor({ plan, onChange, balances }: { plan: EditorPlan; onChange: (p: EditorPlan) => void; balances: Map<number, string | null> }) {
  const set: SetPlan = patch => onChange({ ...plan, ...patch });
  return (
    <div className="space-y-4">
      <div className="flex flex-wrap gap-3">
        <Field label="Name"><Commit label="Plan name" className={input} value={plan.name} onCommit={t => commitName(t, name => set({ name }))} /></Field>
        <Field label="First year"><Commit label="First year" className={`${input} w-24`} value={String(plan.first_year)} onCommit={t => commitNumber(t, 1900, 2200, n => set({ first_year: Math.round(n) }))} /></Field>
        <Field label="Years" hint={`Through ${plan.first_year + plan.years - 1}`}><Commit label="Years" className={`${input} w-20`} value={String(plan.years)} onCommit={t => commitNumber(t, 1, 60, n => set({ years: Math.round(n) }))} /></Field>
        {!plan.two_budgets && (
          <Field label={`Monthly spending (${plan.dollars_year} dollars)`} hint="Everything except income tax.">
            <Commit label="Monthly spending" className={`${input} w-32`} value={plan.monthly_spending} onCommit={t => commitAmount(t, v => set({ monthly_spending: v }))} />
          </Field>
        )}
        <Field label="State tax" hint="Uses 2026 rates for states other than Virginia. Set a custom effective rate in Household settings.">
          <StateSelect value={plan.state} emptyLabel="No state estimate" onChange={state => set({ state })} />
        </Field>
      </div>
      <Tabs id="retirement-editor" nested tabs={[
        { key: "accounts", label: "Accounts", content: <AccountsSection plan={plan} set={set} balances={balances} /> },
        { key: "income", label: "Income", content: <IncomeSection plan={plan} set={set} /> },
        { key: "spending", label: "Spending", content: <><TwoBudgetsSection plan={plan} set={set} /><SpendingSection plan={plan} set={set} /></> },
        { key: "lifespan", label: "Lifespan", content: <LifespanSection plan={plan} set={set} /> },
        { key: "order", label: "Withdrawal order", content: <OrderSection plan={plan} set={set} /> },
        { key: "conversions", label: "Roth conversions", content: <ConversionsSection plan={plan} set={set} /> },
        { key: "assumptions", label: "Assumptions", content: <AssumptionsSection plan={plan} set={set} /> },
      ]} />
    </div>
  );
}

/** The Decum budget each year across the market paths, in today's dollars. */
function DecumOdds({ odds }: { odds: MonteCarlo }) {
  const data = odds.decum_bands.map(b => ({ label: `${b.year}`, range: [toNumber(b.low), toNumber(b.high)], Median: toNumber(b.median), "Bad markets": toNumber(b.low) }));
  const first = odds.decum_bands[0], fifth = odds.decum_bands[Math.min(4, odds.decum_bands.length - 1)];
  return (
    <div className="mt-4">
      <h3 className="text-sm font-semibold text-amber-200">Decum you could expect each year (today's dollars)</h3>
      <p className="mt-1 text-sm text-slate-300">
        {first.year}: <Money value={first.median} />. By {fifth.year}: <Money value={fifth.median} /> in a typical market, <Money value={fifth.low} /> in a bad one (1 path in 10 does worse), <Money value={fifth.high} /> in a good one.
      </p>
      <div className="mt-2 h-56">
        <ResponsiveContainer width="100%" height="100%">
          <ComposedChart data={data}>
            <XAxis dataKey="label" {...axis} minTickGap={30} />
            <YAxis {...axis} width={80} tickFormatter={thousands} />
            <Tooltip {...chartTooltip} formatter={dollars} />
            <Area dataKey="range" name="10th to 90th percentile" stroke="none" fill="#78350f" fillOpacity={0.5} isAnimationActive={false} />
            <Line dataKey="Median" stroke="#fbbf24" dot={false} isAnimationActive={false} />
            <Line dataKey="Bad markets" stroke="#f87171" strokeDasharray="4 4" dot={false} isAnimationActive={false} />
          </ComposedChart>
        </ResponsiveContainer>
      </div>
    </div>
  );
}

export function Results({ projection, odds }: { projection: PlanProjection; odds: MonteCarlo }) {
  const split = projection.years.some(y => y.everyday !== "0.00" || y.decum !== "0.00");
  const average = new Map(projection.years.map(y => [y.year, toNumber(y.ending_total_today)]));
  const data = odds.bands.map(b => ({
    label: `${b.year} (${ages(b.ages)})`,
    range: [toNumber(b.low), toNumber(b.high)],
    Median: toNumber(b.median),
    "Average returns": average.get(b.year) ?? 0,
  }));
  const last = odds.bands[odds.bands.length - 1];
  const badYear = odds.bands.find(b => b.year === odds.bad_case_runs_out);
  const tone = odds.success_percent >= 85 ? "text-emerald-300" : odds.success_percent >= 70 ? "text-amber-200" : "text-rose-300";
  return (
    <>
      <Panel title="Your odds">
        <div className="grid gap-3 sm:grid-cols-3">
          <div className="panel !p-4">
            <p className="text-sm text-slate-400">Spending fully paid every year</p>
            <p className={`mt-1 text-3xl font-semibold ${tone}`}>{odds.success_percent.toFixed(0)}%</p>
            <p className="text-xs text-slate-400">of {odds.paths.toLocaleString()} market paths</p>
          </div>
          <div className="panel !p-4">
            <p className="text-sm text-slate-400">Median left in {last?.year} (today's dollars)</p>
            <p className="mt-1 text-2xl font-semibold"><Money value={last?.median} /></p>
            <p className="text-xs text-slate-400">ages {last && ages(last.ages)}</p>
          </div>
          <div className="panel !p-4">
            <p className="text-sm text-slate-400">Bad case (1 path in 10 does worse)</p>
            <p className="mt-1 text-2xl font-semibold">{badYear ? `Runs out in ${badYear.year}` : <Money value={last?.low} />}</p>
            <p className="text-xs text-slate-400">{badYear ? `at ages ${ages(badYear.ages)}` : `left in ${last?.year}, today's dollars`}</p>
          </div>
        </div>
        {odds.decum_bands.length > 0 && <DecumOdds odds={odds} />}
        <p className="mt-3 text-sm">
          Yearly spending in today's dollars: <Money value={odds.median_spending} /> on average in the median path; <Money value={odds.low_spending} /> in the lowest year of the bad case.
        </p>
        <div className="mt-4 h-80">
          <ResponsiveContainer width="100%" height="100%">
            <ComposedChart data={data}>
              <XAxis dataKey="label" {...axis} minTickGap={40} />
              <YAxis {...axis} width={80} tickFormatter={thousands} />
              <Tooltip {...chartTooltip} formatter={dollars} />
              <Area dataKey="range" name="10th to 90th percentile" stroke="none" fill="#1e3a8a" fillOpacity={0.5} isAnimationActive={false} />
              <Line dataKey="Median" stroke="#6ee7b7" dot={false} isAnimationActive={false} />
              <Line dataKey="Average returns" stroke="#fcd34d" strokeDasharray="4 4" dot={false} isAnimationActive={false} />
            </ComposedChart>
          </ResponsiveContainer>
        </div>
        <p className="mt-2 text-xs text-slate-400">Total savings in today's dollars. The shaded band holds 8 of every 10 market paths; the dashed line is every year earning the average return.</p>
      </Panel>
      <Panel title="Year by year, with average returns">
        {projection.conversion_before_start && (
          <p className="mb-2 text-sm">
            Roth conversion in {projection.conversion_before_start.year}: <Money value={projection.conversion_before_start.amount} />, adding <Money value={projection.conversion_before_start.added_tax} /> of tax that year (AGI <Money value={projection.conversion_before_start.agi} />).
          </p>
        )}
        {split && projection.years[0] && <DrawSplit y={projection.years[0]} />}
        {projection.runs_short && <p className="mb-2 text-amber-200">With average returns, spending is not fully paid from {projection.runs_short}.</p>}
        <div className="max-h-96 overflow-auto">
          <table className="sticky-head text-sm">
            <thead><tr>
              <th>Year</th><th>Ages</th><th className="text-right">Social Security</th><th className="text-right">Other income</th><th className="text-right">RMDs</th>
              <th className="text-right">Withdrawals</th><th className="text-right">Income tax</th><th className="text-right">Medicare</th>
              {split && <><th className="text-right">Everyday</th><th className="text-right">Decum</th><th className="text-right">Projects</th></>}
              <th className="text-right">Spending</th><th className="text-right">Savings (today's $)</th>
            </tr></thead>
            <tbody>
              {projection.years.map(y => {
                const drawn = Object.entries(y.withdrawals).map(([b, v]) => `${bucketName(b as Bucket)} ${formatUsd(v)}`).join(", ");
                return (
                  <tr key={y.year} className={y.shortfall !== "0.00" ? "text-amber-200" : ""}>
                    <td>{y.year}</td><td>{ages(y.ages)}</td>
                    <td className="text-right"><Money value={y.social_security} /></td><td className="text-right"><Money value={y.other_income} /></td>
                    <td className="text-right"><Money value={y.rmd} /></td>
                    <td className="text-right"><MoneyDetails label={`Withdrawals in ${y.year}`} value={y.withdrawn}>
                      {drawn || "No withdrawals."}
                      <div>Realized gains <Money value={y.capital_gains} /></div>
                    </MoneyDetails></td>
                    <td className="text-right"><MoneyDetails label={`Income tax in ${y.year}`} value={y.income_tax}>
                      <div>Federal <Money value={y.federal_tax} /></div><div>State <Money value={y.state_tax} /></div>
                    </MoneyDetails></td>
                    <td className="text-right"><MoneyDetails label={`Medicare in ${y.year}`} value={(toNumber(y.medicare) + toNumber(y.irmaa)).toFixed(2)}>
                      <div>Part B <Money value={y.medicare} /></div><div>IRMAA <Money value={y.irmaa} /></div>
                    </MoneyDetails></td>
                    {split && <><td className="text-right"><Money value={y.everyday} /></td><td className="text-right"><Money value={y.decum} /></td><td className="text-right">{y.projects === "0.00" ? "" : <Money value={y.projects} />}</td></>}
                    <td className="text-right"><Money value={y.spending} /></td>
                    <td className="text-right"><Money value={y.ending_total_today} /></td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
        <p className="mt-2 text-xs text-slate-400">
          Lifetime income tax <Money value={projection.lifetime_tax} /> (federal{projection.years.some(y => y.state_tax !== "0.00") ? " and state" : ""}). IRMAA uses income from two years before, so it starts in the plan's second year, from this year's income and Roth conversions.
        </p>
      </Panel>
    </>
  );
}

type Editing<P = Plan> = { id: number; plan: P; notes: string[] };

export function Retirement({ readOnly = false }: { readOnly?: boolean } = {}) {
  const plans = useData(() => api.retirementPlans(), []);
  const accounts = useData(() => api.accounts(), []);
  const [current, setCurrent] = useState<(Editing<EditorPlan> & { editorId: number }) | null>(null);
  const lastEditorId = useRef(0);
  const [results, setResults] = useState<{ projection: PlanProjection; odds: MonteCarlo } | null>(null);
  const action = useAction();
  const balances = new Map((accounts.data ?? []).map(a => [a.id, a.balance]));
  const [view, setView] = useState("cockpit");
  const edit = (next: Editing | null) => {
    setCurrent(next && { ...next, plan: identifyRows(next.plan), editorId: ++lastEditorId.current });
    setResults(null);
    setDirty(next?.id === 0);
    if (next) setView("edit");
  };
  const [dirty, setDirty] = useState(false);
  const showingPlans = view === "plans";
  const decum = useData(() => {
    const y = new Date().getFullYear();
    return showingPlans ? api.planDecum([y, y + 1]) : Promise.resolve(null);
  }, [showingPlans, plans.data]);
  const active = plans.data?.find(r => r.active) ?? plans.data?.slice().sort((a, b) => b.updated_at.localeCompare(a.updated_at))[0];
  const save = async (): Promise<boolean> => {
    if (!current) return false;
    const id = await action.run(() => api.saveRetirementPlan(current.id, current.plan));
    if (id === undefined) return false;
    setCurrent({ ...current, id }); setDirty(false); await plans.reload();
    return true;
  };
  // Running a plan saves it first, so every plan you look at is kept.
  const run = async () => {
    if (!current || !(await save())) return;
    const r = await action.run(async () => ({
      projection: await api.retirementProjection(current.plan),
      odds: await api.retirementMonteCarlo(current.plan, 1),
    }));
    if (r) { setResults(r); setView("results"); }
  };

  return (
    <Page title="Retirement" actions={
      <button className={button} disabled={action.busy} onClick={async () => {
        const t = await action.run(() => api.retirementTemplate());
        if (t) edit({ id: 0, plan: t.plan, notes: t.notes });
      }}>New plan from my data</button>
    }>
      <ErrorText>{plans.error || accounts.error || action.error}</ErrorText>
      <Loading when={plans.loading && !plans.data} />
      <Tabs id="retirement" active={view} onChange={setView} tabs={[
        { key: "cockpit", label: "Paycheck & Guardrails", content: active ? (
          <Cockpit key={active.id} record={active} readOnly={readOnly} saveBlocked={dirty && current?.id === active.id}
            onApplied={async plan => {
              if (current?.id === active.id) {
                const editorId = ++lastEditorId.current;
                setCurrent(open => open === current ? { ...current, plan: identifyRows(plan), editorId } : open);
                setResults(null);
              }
              await plans.reload();
            }} />
        ) : plans.data && (
          <Panel title="Retirement Paycheck & Guardrails">
            <p className="text-sm text-slate-300">Save a retirement plan to see its monthly paycheck, funding accounts, and tax guardrails.</p>
            <button type="button" className={`${quiet} mt-3`} onClick={() => setView("plans")}>View plans</button>
          </Panel>
        ) },
        { key: "plans", label: "Plans", content: <>
          {decum.data && (decum.data[0].length > 0 || decum.data[1].length > 0) && (
            <Panel title="What the active plan says for Decum">
              {decum.data[0].length > 0 && (
                <table className="text-sm">
                  <thead><tr><th>Year</th><th className="text-right">Decum rate</th><th className="text-right">Decum to spend</th><th className="text-right">Tax</th><th className="text-right">From the portfolio</th><th className="text-right">Portfolio at the start</th></tr></thead>
                  <tbody>{decum.data[0].map(d => (
                    <tr key={d.year}><td>{d.year}</td><td className="text-right text-lg font-semibold text-sky-100">{d.rate_percent === null ? "—" : `${d.rate_percent}%`}</td>
                      <td className="text-right"><Money value={d.decum} /></td><td className="text-right"><Money value={d.tax} /></td>
                      <td className="text-right"><Money value={d.from_portfolio} /></td><td className="text-right"><Money value={d.portfolio} /></td></tr>
                  ))}</tbody>
                </table>
              )}
              <ul className="mt-3 space-y-1 text-sm text-slate-300">{decum.data[0].map(d => <li key={d.year}>{d.explanation}</li>)}</ul>
              {decum.data[1].length > 0 && <ul className="mt-2 list-disc pl-5 text-xs text-slate-400">{decum.data[1].map(n => <li key={n}>{n}</li>)}</ul>}
              <p className="mt-2 text-xs text-slate-400">This guides the Decum budget you set in the January review, where you can choose a different amount.</p>
            </Panel>
          )}
          <HouseholdPanel />
      {plans.data && plans.data.length > 0 && (
        <Panel title="Saved plans">
          <ul className="text-sm">
            {plans.data.map(r => (
              <li key={r.id} className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-800 py-2">
                <span>{r.plan.name} {r.active && <span className="ml-1 rounded border border-sky-500 px-1.5 text-xs text-sky-200">Active</span>} <span className="text-xs text-slate-400">updated {r.updated_at.slice(0, 10)}</span></span>
                <span className="flex gap-2">
                  {!r.active && <button className={quiet} disabled={action.busy} onClick={async () => { await action.run(() => api.setActiveRetirementPlan(r.id)); await plans.reload(); }}>Make active</button>}
                  <button className={quiet} onClick={() => edit({ id: r.id, plan: r.plan, notes: [] })}>Open</button>
                  <button className={quiet} onClick={() => edit({ id: 0, plan: { ...r.plan, name: `${r.plan.name} (copy)` }, notes: [] })}>Copy</button>
                  <button className={quiet} onClick={async () => { await action.run(() => api.deleteRetirementPlan(r.id)); if (current?.id === r.id) { edit(null); setView("plans"); } await plans.reload(); }}>Delete</button>
                </span>
              </li>
            ))}
          </ul>
        </Panel>
      )}
      {plans.data && plans.data.length > 1 && <Compare plans={plans.data} />}
      {plans.data?.length === 0 && !current && (
        <Panel><p>No plans yet. Set birth dates above, then start a plan from your data: it fills in your accounts, Social Security, deferred compensation and spending for you to check.</p></Panel>
      )}
        </> },
        { key: "rmds", label: "RMDs", content: <RmdTracker /> },
        { key: "survivor", label: "If one of us dies", content: <SurvivorView /> },
        ...(current ? [{ key: "edit", label: current.id ? "Edit plan" : "New plan", content: (
        <Panel title={current.id ? `Edit plan: ${current.plan.name}` : "New plan"} actions={<>
          <button className={button} disabled={action.busy} onClick={run}>{action.busy ? "Running…" : "Run"}</button>
          <button className={dirty ? button : quiet} disabled={action.busy} onClick={() => void save()}>{dirty ? "Save changes" : "Saved"}</button>
          <button className={quiet} onClick={() => { edit(null); setView("plans"); }}>{dirty ? "Close without saving" : "Close"}</button>
        </>}>
          {current.notes.length > 0 && (
            <ul className="mb-4 list-disc space-y-1 pl-5 text-sm text-amber-100">
              {current.notes.map(n => <li key={n}>{n}</li>)}
            </ul>
          )}
          <p className="mb-3 text-xs text-slate-400">The active plan guides taxes, the January review and the Decum budget. Running a plan saves it.</p>
          <PlanEditor key={current.editorId} plan={current.plan} onChange={plan => { setCurrent({ ...current, plan }); setResults(null); setDirty(true); }} balances={balances} />
        </Panel>
        ) }] : []),
        ...(current && results ? [{ key: "results", label: "Results", content: <Results projection={results.projection} odds={results.odds} /> }] : []),
      ]} />
    </Page>
  );
}
