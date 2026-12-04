import { useState } from "react";
import { api } from "../api";
import type { TaxYear, TaxYearChoice, TaxYearSettings } from "../api";
import { commitNumber, commitOptionalAmount } from "../commit";
import type { CommitResult } from "../commit";
import { isNegative, negate } from "../money";
import { Commit, ErrorText, Field, Loading, Money, Panel, Stat, Tabs, input, quiet, useAction, useData } from "../ui";
import { Outcome, PAYMENTS, VA_PAYMENTS } from "./taxes";
import { stateName } from "../us-states";

const TAXED_AS: Record<string, string> = {
  social_security: "Social Security",
  ordinary: "Ordinary",
  qualified_dividends: "Qualified dividends",
  capital_gains: "Long-term gains",
  short_term_gains: "Short-term gains",
};

const pct = (n: number) => `${n.toFixed(1)}%`;

/** A change in tax or balance: tax saved shows as a saving, not a minus sign. */
function Change({ value, good }: { value: string | null | undefined; good: "lower" | "higher" }) {
  if (value === null || value === undefined) return <span className="text-slate-500">—</span>;
  const negative = isNegative(value);
  const better = good === "lower" ? negative : !negative && !/^0+(\.0+)?$/.test(value);
  const worse = good === "lower" ? !negative && !/^0+(\.0+)?$/.test(value) : negative;
  return (
    <span className={better ? "text-emerald-300" : worse ? "text-rose-300" : ""}>
      {negative ? "−" : "+"}<Money value={negative ? negate(value) : value} />
    </span>
  );
}

function Recommendation({ t }: { t: TaxYear }) {
  const pick = t.choices.find(c => c.key === t.recommended);
  return (
    <Panel title="What Aureum suggests">
      {pick && <p className="text-lg text-accent-text">{pick.title}</p>}
      <p className="mt-1 max-w-3xl text-sm text-slate-300">{t.recommendation}</p>
      {pick && pick.key !== "nothing" && (
        <p className="mt-2 text-sm text-slate-400">
          It adds <Money value={pick.added_tax} /> of {t.year} tax
          {pick.lifetime && <> and changes lifetime tax in the plan by <Change value={pick.lifetime.lifetime_tax_change} good="lower" /></>}.
          Conversions and sales must be done by 31 December {t.year}.
        </p>
      )}
    </Panel>
  );
}

type SettingsProps = { t: TaxYear; save: (s: TaxYearSettings) => Promise<CommitResult> };

function IncomeTable({ t, save }: SettingsProps) {
  const setOverride = (key: string, amount: string | null) => {
    const overrides = { ...t.settings.overrides };
    if (amount === null) delete overrides[key]; else overrides[key] = amount;
    return save({ ...t.settings, overrides });
  };
  return (
    <Panel title={`Income for ${t.year}`}>
      <p className="mb-3 max-w-3xl text-sm text-slate-400">
        Retirement income comes from the plan “{t.plan_name}”; interest and dividends from your categorized transactions. Type a full-year total to replace any line, or clear it to go back to Aureum's figure.
      </p>
      <table className="text-sm">
        <thead><tr><th>Income</th><th>Taxed as</th><th className="text-right">So far</th><th className="text-right">Rest of year</th><th className="text-right">Full year</th><th>From</th></tr></thead>
        <tbody>
          {t.lines.map(l => (
            <tr key={l.key}>
              <td>{l.label}</td>
              <td className="text-slate-400">{TAXED_AS[l.taxed_as] ?? l.taxed_as}</td>
              <td className="text-right"><Money value={l.so_far} /></td>
              <td className="text-right"><Money value={l.rest_of_year} /></td>
              <td className="text-right">
                <Commit label={`Full-year ${l.label}`} className={`${input} w-32 py-1 text-right ${l.overridden ? "border-amber-400" : ""}`}
                  value={l.total} onCommit={v => commitOptionalAmount(v, amount => setOverride(l.key, amount), true)} />
              </td>
              <td className="max-w-md text-xs text-slate-400">{l.overridden ? "Your total" : l.source}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <div className="mt-3 flex items-center gap-2 text-sm">
        <span>Share of investment dividends that are qualified</span>
        <Commit label="Qualified dividend percent" value={String(t.settings.qualified_percent ?? 80)}
          onCommit={v => commitNumber(v, 0, 100, n => save({ ...t.settings, qualified_percent: n }))} />
        <span className="text-slate-400">% (box 1b over box 1a of last year's 1099-DIV forms)</span>
      </div>
    </Panel>
  );
}

function Standing({ t }: { t: TaxYear }) {
  const o = t.outcome, h = t.headroom;
  const state = t.household?.state;
  const rows: [string, string | null, string][] = [
    [`Convert before leaving the ${h.bracket_percent}% bracket`, h.conversion_to_bracket_top, h.next_bracket_percent ? `The next dollar is taxed at ${h.next_bracket_percent}% federal.` : "You are in the top bracket."],
    ["Convert before the next Medicare tier", h.conversion_to_next_irmaa, `Your ${t.year} AGI sets Medicare premiums for ${t.year + 2}.`],
    ["Convert before the senior deduction shrinks", h.conversion_to_senior_phaseout, "The extra $6,000 deduction for each of you over 65 is cut 6 cents per dollar of AGI above $150,000."],
    ["Long-term gains at the 0% rate", h.gains_at_zero, "The federal bracket. The estimates below also include any state income tax."],
    ["Long-term gains before the next Medicare tier", h.gains_to_next_irmaa, ""],
    ["Long-term gains before the 3.8% investment tax", h.gains_to_surtax, "Applies above $250,000 of AGI."],
    ["Long-term gains before the 20% rate", h.gains_to_twenty, ""],
  ];
  return (
    <Panel title="Where the year stands">
      <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
        <Stat label="Adjusted gross income" value={o.agi} />
        <Stat label="Federal tax" value={o.federal_tax} />
        <Stat label={state ? `${stateName(state)} tax` : "State tax"} value={state ? o.state_tax : null} />
        <Stat label="Taxable Social Security" value={o.taxable_social_security} />
      </div>
      <p className="mt-3 text-sm text-slate-300">
        The next $1,000 of ordinary income costs {pct(o.ordinary_rate)} in federal and state tax; the next $1,000 of long-term gains costs {pct(o.gain_rate)}.
        {o.ordinary_rate > h.bracket_percent + 6 && " Additional income can also change how much Social Security is taxed or reduce some deductions."}
        {o.irmaa_tier > 0 ? <> This AGI puts you in Medicare tier {o.irmaa_tier}, costing <Money value={o.irmaa_yearly} /> in {t.year + 2}.</> : " You are below the first Medicare surcharge tier."}
      </p>
      <h3 className="mt-4 mb-2 text-sm font-semibold text-slate-200">Room left this year</h3>
      <table className="text-sm">
        <tbody>
          {rows.map(([label, value, note]) => (
            <tr key={label}><td>{label}</td><td className="text-right">{value === null ? "—" : <Money value={value} />}</td><td className="max-w-md text-xs text-slate-400">{note}</td></tr>
          ))}
        </tbody>
      </table>
      <p className="mt-2 max-w-3xl text-xs text-slate-400">Each amount is on its own; a conversion uses up gains room and the other way round. The options below combine them.</p>
    </Panel>
  );
}

function Options({ t, save }: SettingsProps) {
  const [open, setOpen] = useState<string | null>(t.recommended);
  const row = (c: TaxYearChoice) => (
    <tr key={c.key} className={c.key === t.recommended ? "bg-accent-soft" : ""}>
      <td><button className="text-left hover:underline" onClick={() => setOpen(open === c.key ? null : c.key)}>{c.title}</button>{c.key === t.recommended && <span className="ml-2 text-xs text-emerald-300">suggested</span>}
        {open === c.key && <p className="mt-1 max-w-md text-xs text-slate-400">{c.explanation}</p>}</td>
      <td className="text-right"><Money value={c.outcome.total_tax} /></td>
      <td className="text-right"><Change value={c.added_tax} good="lower" /></td>
      <td className="text-right"><Change value={c.added_irmaa} good="lower" /></td>
      <td className="text-right">{c.cost_percent ? pct(c.cost_percent) : "—"}</td>
      <td className="text-right"><Change value={c.lifetime?.lifetime_tax_change} good="lower" /></td>
      <td className="text-right"><Change value={c.lifetime?.ending_change} good="higher" /></td>
    </tr>
  );
  const symbol = t.focus?.symbol ?? "shares";
  return (
    <Panel title="Options for this year">
      <p className="mb-3 max-w-3xl text-sm text-slate-400">
        Each option against doing nothing. Cost is the added tax and Medicare surcharge per dollar converted or gained. Lifetime figures come from running the retirement plan with the conversion; they are blank for sales. Click an option for what it means.
      </p>
      <table className="text-sm">
        <thead><tr><th>Option</th><th className="text-right">{t.year} tax</th><th className="text-right">Added tax</th><th className="text-right">Medicare {t.year + 2}</th><th className="text-right">Cost</th><th className="text-right">Lifetime tax</th><th className="text-right">Left at the end</th></tr></thead>
        <tbody>{t.choices.map(row)}</tbody>
      </table>
      <div className="mt-4 flex flex-wrap items-center gap-2 text-sm">
        <span>Try your own: convert</span>
        <Commit label="Your conversion" value={t.settings.custom_conversion ?? ""} onCommit={v => commitOptionalAmount(v, amount => save({ ...t.settings, custom_conversion: amount }), true)} />
        {t.focus && <><span>and sell</span>
          <Commit label={`Your sale of ${symbol}`} value={t.settings.custom_sale ?? ""} onCommit={v => commitOptionalAmount(v, amount => save({ ...t.settings, custom_sale: amount }), true)} />
          <span>of {symbol}</span></>}
      </div>
    </Panel>
  );
}

function SellDown({ t, save }: SettingsProps) {
  const f = t.focus;
  if (!f) return null;
  return (
    <Panel title={`Selling ${f.symbol} down`}>
      <p className="max-w-3xl text-sm text-slate-300">
        {f.symbol} is <Money value={f.value} />, {pct(f.share_percent)} of your investments, held in {f.accounts.join(", ")}.
        Its cost basis is {f.basis === null ? "not recorded, so all of it is counted as gain" : <Money value={f.basis} />}.
      </p>
      <div className="mt-3 flex flex-wrap items-center gap-2 text-sm">
        <span>Holding to sell down</span>
        <select aria-label="Holding to sell down" className={`${input} py-1`} value={f.symbol} onChange={e => save({ ...t.settings, focus_symbol: e.target.value })}>
          {t.taxable_symbols.map(s => <option key={s}>{s}</option>)}
        </select>
        <span>down to</span>
        <Commit label="Target percent" value={String(f.target_percent)} onCommit={v => commitNumber(v, 0, 100, n => save({ ...t.settings, target_percent: n }))} />
        <span>% of investments (<Money value={f.target_value} />)</span>
      </div>
      {t.schedule.length > 0 ? (
        <>
          <p className="mt-3 max-w-3xl text-sm text-slate-400">Each year, as much as fits under the next Medicare tier with $2,000 to spare, using the retirement plan's income for later years and today's price.</p>
          <table className="mt-2 text-sm">
            <thead><tr><th>Year</th><th className="text-right">Sell</th><th className="text-right">Gain</th><th className="text-right">Added tax</th><th className="text-right">Still held</th></tr></thead>
            <tbody>{t.schedule.map(y => (
              <tr key={y.year}><td>{y.year}</td><td className="text-right"><Money value={y.proceeds} /></td><td className="text-right"><Money value={y.gain} /></td><td className="text-right"><Money value={y.added_tax} /></td><td className="text-right"><Money value={y.remaining} /></td></tr>
            ))}</tbody>
          </table>
        </>
      ) : <p className="mt-3 text-sm text-slate-400">{f.share_percent <= f.target_percent ? `${f.symbol} is already at or under the target.` : "A selling schedule needs a retirement plan that starts next year."}</p>}
    </Panel>
  );
}

function Payments({ t, save }: SettingsProps) {
  const p = t.settings.payments ?? {};
  const fields = [...PAYMENTS, ...(t.virginia_payments ? VA_PAYMENTS : [])];
  return (
    <Panel title="Payments and the January payment">
      <p className="mb-3 max-w-3xl text-sm text-slate-400">With no move. Last year's figures come from your 2025 returns; withholding is the whole year's, including what is still to come from Social Security, pensions or payouts.</p>
      <div className="grid gap-3 md:grid-cols-2">
        {fields.map(([key, label, hint]) => (
          <Field key={key} label={label} hint={hint}>
            <Commit label={label} className={`${input} w-40 py-1`} value={p[key] ?? ""} onCommit={v => commitOptionalAmount(v, amount => save({ ...t.settings, payments: { ...p, [key]: amount } }))} />
          </Field>
        ))}
      </div>
      <div className="mt-4 grid gap-3 md:grid-cols-2">
        <Outcome title="Federal" outcome={t.federal_payments} />
        {t.virginia_payments && <Outcome title="Virginia" outcome={t.virginia_payments} />}
      </div>
    </Panel>
  );
}

/** This year's tax moves, built from the data rather than typed figures. */
export function ThisYear() {
  const data = useData(() => api.taxYear(), []);
  const [fresh, setFresh] = useState<TaxYear | null>(null);
  const action = useAction();
  const t = fresh ?? data.data;
  const save = (settings: TaxYearSettings) => action.commit(async () => setFresh(await api.saveTaxYearSettings(settings)));
  return (
    <>
      <ErrorText>{data.error}</ErrorText>
      <Loading when={data.loading} />
      <ErrorText>{action.error}</ErrorText>
      {t && (
        <>
          <Recommendation t={t} />
          <Tabs id="taxyear" nested tabs={[
            { key: "options", label: "Options", content: <div className="space-y-5">
              <Options t={t} save={save} />
              <SellDown t={t} save={save} />
            </div> },
            { key: "standing", label: "Where the year stands", content: <Standing t={t} /> },
            { key: "income", label: `Income for ${t.year}`, content: <IncomeTable t={t} save={save} /> },
            { key: "payments", label: "Payments", content: <Payments t={t} save={save} /> },
          ]} />
          <details className="text-sm text-slate-400">
            <summary className="cursor-pointer">Notes on these estimates</summary>
            <ul className="mt-2 list-disc space-y-1 pl-5">{t.notes.map(n => <li key={n}>{n}</li>)}</ul>
            <button className={`${quiet} mt-3`} disabled={action.busy} onClick={() => { setFresh(null); data.reload(); }}>Refresh</button>
          </details>
        </>
      )}
    </>
  );
}
