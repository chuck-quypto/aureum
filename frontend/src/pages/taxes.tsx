import { useState } from "react";
import { api } from "../api";
import type { CategoryTotal, Household, TaxOutcome, TaxProjection, TaxReport } from "../api";
import { commitAmount, commitMonth, commitName, commitOptionalAmount } from "../commit";
import { fromIndex, monthIndex } from "../plan";
import { setFiling, withAge, type Facts, type Taxpayer } from "../tax-facts";
import { TaxPacket } from "./taxpacket";
import { ThisYear } from "./taxyear";
import { Commit, ErrorText, Field, Loading, Money, Page, Panel, Tabs, button, input, quiet, useAction, useData } from "../ui";
import { StateSelect, stateCode, stateName } from "../us-states";

const YEAR = 2026; // The one year the federal rules are pinned for.

export const PAYMENTS: [string, string, string][] = [
  ["federal_withholding", "Federal tax withheld", "The whole year from Social Security, pensions, payouts, IRA withdrawals and anything else, including December"],
  ["federal_estimates_paid", "Federal estimated payments made", "Payments already sent for 2026"],
  ["prior_year_federal_tax", "Last year's federal total tax", "The total tax line of your 2025 Form 1040 (line 24)"],
  ["prior_year_agi", "Last year's AGI", "Line 11 of your 2025 Form 1040; over $150,000 means the safe harbor is 110% of last year's tax"],
];
export const VA_PAYMENTS: [string, string, string][] = [
  ["virginia_withholding", "Virginia tax withheld", "The whole year"],
  ["virginia_estimates_paid", "Virginia estimated payments made", ""],
  ["prior_year_virginia_tax", "Last year's Virginia tax", "Net amount of tax on your 2025 Form 760"],
];

const AMOUNTS: [string, string, string][] = [
  ["ordinary_income", "Wages and other ordinary income", "Pay before withholding, interest, nonqualified dividends, IRA and 401(k) withdrawals, Roth conversions, pensions, deferred compensation payouts"],
  ["qualified_dividends", "Qualified dividends", "From box 1b of your 1099-DIV forms"],
  ["short_term_gain_loss", "Short-term gains or losses", "Sales held a year or less; negative for a loss"],
  ["long_term_gain_loss", "Long-term gains or losses", "Sales held over a year; negative for a loss"],
  ["short_term_loss_carryin", "Short-term loss carried in", "Unused loss from last year's return"],
  ["long_term_loss_carryin", "Long-term loss carried in", "Unused loss from last year's return"],
  ["social_security_benefits", "Social Security benefits", "The year's total before Medicare premiums"],
  ["tax_exempt_interest", "Tax-exempt interest", "Municipal bond interest"],
  ["adjustments", "Adjustments to income", "Deductible IRA or HSA contributions and similar"],
  ["medicare_wages", "Medicare wages", "Box 5 of your W-2 forms"],
  ["qualified_cash_charity", "Cash gifts to charity", ""],
];
const EXCLUDED = "credits (child, education, energy), itemized deductions, self-employment or business income, foreign income, local tax, ACA subsidies, collectibles or other special-rate gains";

const yearEnd = YEAR * 12 + 11;

function starter(): Facts {
  return {
    assumptions: {
      tax_year: YEAR, rule_version: `us-federal-${YEAR}-v1`, filing_status: "single", residency: "us_resident", deduction: "standard",
      full_year_facts: true, unsupported_effects: null,
      taxpayers: [{ person_id: "owner", age_65_or_older: false, blind: false, senior_ssn_eligible: null }],
      ...Object.fromEntries(AMOUNTS.map(([k]) => [k, "0.00"])),
    },
    people: [{ id: "owner", name: "Me", age_months: 600 }],
  };
}

function IncomeTotals() {
  const totals = useData(() => api.categoryTotals(`${YEAR}-01-01`, `${YEAR}-12-31`), []);
  const income = (totals.data ?? []).filter((t: CategoryTotal) => t.kind === "income");
  return (
    <Panel title={`Income recorded in ${YEAR}`}>
      <p className="mb-2 text-sm text-slate-400">From your categorized transactions, as a check on the figures above. Paychecks show what was deposited, after withholding and payroll deductions.</p>
      <ErrorText>{totals.error}</ErrorText>
      {income.length === 0 && totals.data && <p>No income categorized in {YEAR}.</p>}
      <table className="text-sm">
        <tbody>
          {income.flatMap(t => [t, ...t.children]).map((t, i) => (
            <tr key={`${t.category}-${i}`}><td>{t.category}</td><td className="text-right"><Money value={t.total} /></td></tr>
          ))}
        </tbody>
      </table>
    </Panel>
  );
}

function TaxForm({ facts: f, household, onChange }: { facts: Facts; household: Household | null; onChange: (f: Facts) => void }) {
  const a = f.assumptions;
  const confirmed = a.unsupported_effects !== null;
  const state = stateCode(f.state === undefined ? household?.state : f.state);
  const rate = household?.state_tax_override_bps;
  const setTaxpayer = (id: string, patch: Partial<Taxpayer>) =>
    onChange({ ...f, assumptions: { ...a, taxpayers: a.taxpayers.map(t => t.person_id === id ? { ...t, ...patch } : t) } });

  return (
    <div className="space-y-4">
      <Field label="Filing status">
        <select className={`${input} w-64`} value={a.filing_status ?? "single"} onChange={e => onChange(setFiling(f, e.target.value))}>
          <option value="single">Single</option>
          <option value="married_filing_jointly">Married filing jointly</option>
        </select>
      </Field>

      <div>
        <h3 className="font-medium">Who is filing</h3>
        {f.people.map(p => {
          const t = a.taxpayers.find(x => x.person_id === p.id);
          return (
            <div key={p.id} className="mt-2 flex flex-wrap items-end gap-3">
              <Field label="Name"><Commit label={`Name of ${p.name}`} className={`${input} py-1`} value={p.name} onCommit={v => commitName(v, name => onChange({ ...f, people: f.people.map(q => q.id === p.id ? { ...q, name } : q) }))} /></Field>
              <Field label="Born">
                <Commit label={`${p.name} born`} type="month" className={`${input} py-1`} value={fromIndex(yearEnd - p.age_months)}
                  onCommit={v => commitMonth(v, month => {
                    const age = yearEnd - monthIndex(month);
                    if (age < 0) return `Choose December ${YEAR} or an earlier birth month.`;
                    onChange(withAge(f, p.id, age));
                  })} />
              </Field>
              <label className="flex items-center gap-2 text-sm"><input type="checkbox" checked={t?.blind ?? false} onChange={e => setTaxpayer(p.id, { blind: e.target.checked })} /> Blind</label>
              {t?.age_65_or_older && (
                <label className="flex items-center gap-2 text-sm"><input type="checkbox" checked={t.senior_ssn_eligible ?? false} onChange={e => setTaxpayer(p.id, { senior_ssn_eligible: e.target.checked })} /> Has a valid SSN for the senior deduction</label>
              )}
            </div>
          );
        })}
      </div>

      <div>
        <h3 className="font-medium">Full-year amounts for {YEAR}</h3>
        <div className="mt-2 grid gap-3 sm:grid-cols-2">
          {AMOUNTS.map(([k, label, hint]) => (
            <Field key={k} label={label} hint={hint || undefined}>
              <Commit label={label} className={input} value={String(a[k] ?? "0.00")}
                onCommit={v => commitAmount(v, amount => onChange({ ...f, assumptions: { ...a, [k]: amount } }), k.endsWith("gain_loss"))} />
            </Field>
          ))}
        </div>
      </div>

      <div>
        <h3 className="font-medium">Payments and last year's return</h3>
        <p className="text-sm text-slate-400">Leave a box blank if it does not apply. Without last year's tax, the January payment aims at 90% of this year's.</p>
        <Field label="State" hint={rate == null
          ? "Starts with the state in Household settings."
          : `Uses your household's ${rate / 100}% effective rate when a state is selected.`}>
          <StateSelect value={state} emptyLabel="No state estimate" onChange={state => onChange({ ...f, state })} />
        </Field>
        <div className="mt-2 grid gap-3 sm:grid-cols-2">
          {[...PAYMENTS, ...(state === "VA" && rate == null ? VA_PAYMENTS : [])].map(([k, label, hint]) => (
            <Field key={k} label={label} hint={hint || undefined}>
              <Commit label={label} className={input} value={f.payments?.[k] ?? ""}
                onCommit={v => commitOptionalAmount(v, amount => {
                  const payments = { ...f.payments };
                  if (amount === null) delete payments[k]; else payments[k] = amount;
                  onChange({ ...f, payments });
                })} />
            </Field>
          ))}
        </div>
      </div>

      <div>
        <h3 className="font-medium">Situations the estimate leaves out</h3>
        <p className="text-sm text-slate-400">It does not handle {EXCLUDED}. If any apply, the estimate is withheld rather than shown wrong.</p>
        <label className="mt-2 flex items-center gap-2 text-sm">
          <input type="checkbox" checked={confirmed && (a.unsupported_effects?.length ?? 0) === 0}
            onChange={e => onChange({ ...f, assumptions: { ...a, unsupported_effects: e.target.checked ? [] : null } })} />
          None of these apply to me
        </label>
        <Field label="Or list the ones that do">
          <Commit label="Situations that apply" className={`${input} w-full`} value={(a.unsupported_effects ?? []).join(", ")}
            onCommit={v => {
              const list = v.split(",").map(x => x.trim()).filter(Boolean);
              onChange({ ...f, assumptions: { ...a, unsupported_effects: list.length ? list : confirmed ? [] : null } });
              return true;
            }} />
        </Field>
      </div>
    </div>
  );
}

export function Taxes() {
  const saved = useData(() => api.taxFacts(), []);
  const household = useData(() => api.household(), []);
  const [draft, setDraft] = useState<Facts | null>(null);
  const [projection, setProjection] = useState<TaxProjection | null>(null);
  const [view, setView] = useState("this_year");
  const action = useAction();
  const facts = draft ?? (saved.data as Facts | null) ?? (saved.loading ? null : starter());

  return (
    <Page title="Taxes">
      <ErrorText>{saved.error}</ErrorText>
      <Loading when={saved.loading} />
      {facts && <Tabs id="taxes" active={view} onChange={setView} tabs={[
        { key: "this_year", label: `${YEAR} options`, content: <ThisYear /> },
        { key: "figures", label: "Typed figures", content: (
        <Panel title={`Tax projection for ${YEAR}`}>
          <p className="mb-4 text-sm text-slate-400">Estimate federal and state income tax from your full-year figures. The federal and Virginia payment sections show projected balances and any January payments.</p>
          <ErrorText>{household.error}</ErrorText>
          <TaxForm facts={facts} household={household.data} onChange={f => { setDraft(f); setProjection(null); }} />
          <div className="mt-4 flex flex-wrap gap-2">
            <button className={button} disabled={action.busy} onClick={async () => {
              const r = await action.run(() => api.taxProjection(facts));
              if (r) { setProjection(r); setView("projection"); }
            }}>Estimate</button>
            <button className={quiet} disabled={action.busy || !draft} onClick={async () => {
              const ok = await action.run(() => api.saveTaxFacts(facts));
              if (ok !== undefined) { await saved.reload(); setDraft(null); }
            }}>{draft ? "Save" : "Saved"}</button>
          </div>
          <ErrorText>{action.error}</ErrorText>
        </Panel>
        ) },
        ...(projection ? [{ key: "projection", label: "Projection", content: <ProjectionView projection={projection} /> }] : []),
        { key: "income", label: `Income recorded in ${YEAR}`, content: <IncomeTotals /> },
        { key: "packet", label: "Tax packet", content: <TaxPacket /> },
      ]} />}
    </Page>
  );
}

const LINES: [string, string][] = [
  ["adjusted_gross_income", "Adjusted gross income"], ["taxable_social_security", "Taxable Social Security"],
  ["standard_deduction", "Standard deduction"], ["enhanced_senior_deduction", "Senior deduction"], ["charitable_deduction", "Charitable deduction"],
  ["taxable_income", "Taxable income"], ["ordinary_tax", "Tax on ordinary income"], ["preferential_tax", "Tax on dividends and long-term gains"],
  ["regular_federal_income_tax", "Federal income tax"], ["amt_conservative_upper_bound", "AMT (upper bound)"],
  ["short_term_loss_carryforward", "Short-term loss carried forward"], ["long_term_loss_carryforward", "Long-term loss carried forward"],
];

function EstimateTable({ estimate }: { estimate: TaxReport["estimate"] }) {
  return (
    <table className="text-sm">
      <tbody>
        {LINES.filter(([k]) => estimate?.[k]).map(([k, label]) => {
          const v = estimate?.[k];
          return (
            <tr key={k} className={k === "regular_federal_income_tax" ? "font-semibold" : ""}>
              <td>{label}</td><td className="text-right"><Money value={typeof v === "string" ? v : v?.amount} /></td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}

export function Outcome({ title, outcome }: { title: string; outcome: TaxOutcome }) {
  const owe = !outcome.balance.amount.startsWith("-");
  const rows: [string, string][] = [
    ["Tax", outcome.tax.amount], ["Withheld", outcome.withholding.amount], ["Estimated payments made", outcome.estimates_paid.amount],
  ];
  return (
    <div className="rounded border border-slate-700 p-3">
      <h3 className="font-medium">{title}</h3>
      <table className="mt-2 text-sm">
        <tbody>
          {rows.map(([label, v]) => <tr key={label}><td>{label}</td><td className="text-right"><Money value={v} /></td></tr>)}
          <tr className="font-semibold"><td>{owe ? "You owe" : "Refund"}</td><td className="text-right"><Money value={outcome.balance.amount.replace(/^-/, "")} /></td></tr>
        </tbody>
      </table>
      <p className="mt-3 text-sm">
        {outcome.january_payment.amount === "0.00"
          ? <>No payment is needed by 15 January {YEAR + 1}.</>
          : <>Pay <span className="font-semibold"><Money value={outcome.january_payment.amount} /></span> by 15 January {YEAR + 1} to reach the safe harbor ({outcome.safe_harbor}, <Money value={outcome.required_annual_payment.amount} />).
            {" "}{outcome.balance_after_january.amount.startsWith("-") ? "That leaves a refund of " : "That leaves "}<Money value={outcome.balance_after_january.amount.replace(/^-/, "")} />{outcome.balance_after_january.amount.startsWith("-") ? "." : " to pay in April."}</>}
      </p>
      {outcome.notes.map(n => <p key={n} className="mt-2 text-xs text-amber-200">{n}</p>)}
    </div>
  );
}

const STATE_LINES = [
  ["adjusted_gross_income", "State adjusted gross income"], ["social_security_subtracted", "Social Security subtracted"],
  ["standard_deduction", "Standard deduction"], ["exemptions", "Exemptions"], ["age_deduction", "Age deduction"],
  ["taxable_income", "State taxable income"], ["tax", "State income tax"],
] as const;

function ProjectionView({ projection: p }: { projection: TaxProjection }) {
  const report = p.federal;
  const state = p.state;
  return (
    <Panel title={`Projection for ${report.tax_year}`}>
      {!report.available && (
        <div className="text-amber-200">
          <p>The estimate is withheld:</p>
          <ul className="list-disc pl-5">{report.gaps.map(g => <li key={g}>{g}</li>)}</ul>
        </div>
      )}
      <div className="grid gap-3 md:grid-cols-2">
        {p.federal_outcome && <Outcome title="Federal" outcome={p.federal_outcome} />}
        {p.virginia_outcome && <Outcome title="Virginia" outcome={p.virginia_outcome} />}
        {state && !p.virginia_outcome && (
          <div className="rounded border border-slate-700 p-3">
            <h3 className="font-medium">{stateName(state.code)}</h3>
            <p className="mt-2 text-sm">Estimated income tax <Money value={state.tax.amount} /></p>
            {state.no_income_tax && <p className="mt-1 text-sm text-slate-400">This state has no broad-based income tax.</p>}
            {state.used_override && <p className="mt-1 text-sm text-slate-400">Based on your household's effective rate.</p>}
          </div>
        )}
      </div>
      {report.estimate && (
        <details className="mt-3"><summary className="cursor-pointer text-sm">Federal details</summary><EstimateTable estimate={report.estimate} /></details>
      )}
      {state && !state.no_income_tax && !state.used_override && (
        <details className="mt-3"><summary className="cursor-pointer text-sm">{stateName(state.code)} details</summary>
          <table className="text-sm"><tbody>
            {STATE_LINES.map(([k, label]) => <tr key={k} className={k === "tax" ? "font-semibold" : ""}><td>{label}</td><td className="text-right"><Money value={state[k].amount} /></td></tr>)}
          </tbody></table>
        </details>
      )}
      <details className="mt-3 text-xs text-slate-400"><summary>What the projection assumes</summary>
        <ul className="list-disc pl-5">{[...p.limitations, ...report.limitations].map(l => <li key={l}>{l}</li>)}</ul>
      </details>
    </Panel>
  );
}
