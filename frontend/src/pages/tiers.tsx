import { useState } from "react";
import { Bar, ComposedChart, Legend, Line, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts";
import { api } from "../api";
import type { Category, DecumFunding, DecumProject, Funding, TwoBudgets as Report } from "../api";
import { commitAmount, commitName } from "../commit";
import { formatUsd, monthEnd, parseUsd, toNumber } from "../money";
import { EverydayIncomePanel } from "./everydayincome";
import { IncomeWatchPanel } from "./incomewatch";
import { Commit, ErrorText, Loading, Money, Panel, Stat, Tabs, chartTooltip, input, quiet, useAction, useData } from "../ui";

const STATUS: Record<DecumProject["status"], string> = { idea: "Idea", committed: "Committed", done: "Done" };

function TierSelect({ c, categories, onSaved }: { c: Category; categories: Category[]; onSaved: () => void }) {
  const action = useAction();
  const parent = categories.find(p => p.id === c.parent_id);
  const inherited = parent?.tier ?? "everyday";
  return (
    <select aria-label={`Budget for ${c.path}`} className={`${input} py-1`} disabled={action.busy} value={c.tier ?? ""}
      onChange={async e => { const ok = await action.run(() => api.setCategoryTier(c.id, e.target.value || null)); if (ok !== undefined) onSaved(); }}>
      <option value="">{c.parent_id ? `As ${parent?.name ?? "parent"} (${inherited === "big_ticket" ? "Decum" : "everyday"})` : "Everyday"}</option>
      <option value="everyday">Everyday</option>
      <option value="big_ticket">Decum</option>
    </select>
  );
}

function RecurringSelect({ c, onSaved }: { c: Category; onSaved: () => void }) {
  const action = useAction();
  const value = c.recurring === null ? "" : c.recurring ? "yes" : "no";
  return (
    <select aria-label={`Is ${c.path} recurring income`} className={`${input} py-1`} disabled={action.busy} value={value}
      onChange={async e => {
        const v = e.target.value === "" ? null : e.target.value === "yes";
        const ok = await action.run(() => api.setCategoryRecurring(c.id, v)); if (ok !== undefined) onSaved();
      }}>
      <option value="">{c.counts_as_recurring ? "Recurring (by default)" : "Other (by default)"}</option>
      <option value="yes">Recurring</option>
      <option value="no">Other</option>
    </select>
  );
}

function monthName(m: string) {
  return new Date(`${m}-01T00:00:00`).toLocaleString(undefined, { month: "long", year: "numeric" });
}

function EverydayCard({ r }: { r: Report }) {
  const current = r.months.find(m => !m.complete);
  return (
    <div className="rounded-lg border border-slate-700 p-4">
      <h3 className="mb-1 font-semibold text-accent-text">Everyday</h3>
      <p className="mb-3 text-xs text-slate-400">Paid by recurring income: Social Security, pensions, deferred-comp payouts and bank interest.{r.through ? ` Totals run through ${monthName(r.through)}, the last complete month.` : " No month of the year is complete yet."}</p>
      <div className="grid grid-cols-2 gap-3">
        <Stat label="Recurring income" value={r.recurring_income} />
        <Stat label="Everyday spending" value={r.everyday} />
        <Stat label="Income left after everyday" value={r.everyday_left} signed />
        <Stat label="Owed to Decum now" value={r.loan_balance} />
      </div>
      <p className="mt-3 text-xs text-slate-400">
        This year {formatUsd(r.borrowed)} was borrowed from Decum when everyday ran past income, and {formatUsd(r.repaid)} was paid back from months that came in under.
        {toNumber(r.loan_start) > 0 && ` ${formatUsd(r.loan_start)} was owed when the year began.`}
        {current && ` ${monthName(current.month)} isn't finished, so it isn't counted yet: ${formatUsd(current.everyday)} of everyday spending so far against ${formatUsd(current.recurring_income)} of income received.`}
        {toNumber(r.other_income) !== 0 && ` Other income (refunds, gifts) of ${formatUsd(r.other_income)} isn't counted.`}
      </p>
    </div>
  );
}

function DecumCard({ r }: { r: Report }) {
  const from = r.budget_from === "january_review" ? "set in the January review" : r.budget_from === "projects" ? "the projects' planned amounts" : "not set yet";
  const unspent = r.likely_unspent !== null && toNumber(r.likely_unspent) > 0;
  return (
    <div className="rounded-lg border border-slate-700 p-4">
      <h3 className="mb-1 font-semibold text-amber-200">Decum</h3>
      <p className="mb-3 text-xs text-slate-400">A yearly amount from savings and investments for this year's projects. Budget {from}.</p>
      <div className="grid grid-cols-2 gap-3">
        <Stat label="Budget" value={r.budget} />
        <Stat label="Spent" value={r.spent} />
        <Stat label="Left" value={r.left} signed />
        <div className="rounded-lg border border-slate-700 p-3">
          <div className="text-xs text-slate-400">Likely unspent at year end</div>
          <div className={`text-xl ${unspent ? "text-amber-200" : "text-slate-100"}`}>
            {r.likely_unspent === null ? "—" : formatUsd(r.likely_unspent)}
            {r.likely_unspent_percent !== null && <span className="ml-2 text-sm text-slate-400">{r.likely_unspent_percent}%</span>}
          </div>
        </div>
      </div>
      <p className="mt-3 text-xs text-slate-400">
        Likely unspent is the budget less what the projects look like costing (done ones at what they cost, the rest at the larger of planned and spent), spending not in a project, and what everyday still owes. Unspent Decum stays invested.
      </p>
    </div>
  );
}

function PlanSays({ r }: { r: Report }) {
  if (!r.plan) return null;
  const p = r.plan;
  return (
    <div className="mt-4 rounded-lg border border-sky-700 bg-sky-950/30 p-4">
      <div className="flex flex-wrap items-baseline gap-x-6 gap-y-1">
        <h3 className="font-semibold text-sky-100">The active plan says, for {p.year}</h3>
        <span className="text-sm">Decum rate <strong className="text-lg text-sky-100">{p.rate_percent === null ? "—" : `${p.rate_percent}%`}</strong></span>
        <span className="text-sm">Decum <strong className="text-lg text-sky-100">{formatUsd(p.decum)}</strong></span>
      </div>
      <p className="mt-2 max-w-3xl text-sm text-slate-300">{p.explanation}</p>
      <p className="mt-1 text-xs text-slate-400">You set the budget yourself in the January review; this is the plan's guide.{p.split ? "" : " This plan has one spending figure, so its Decum is that spending less its income; give it two budgets on the Retirement page."}</p>
    </div>
  );
}

function Projects({ year, projects, onChanged }: { year: number; projects: DecumProject[]; onChanged: () => Promise<void> }) {
  const action = useAction();
  const [name, setName] = useState("");
  const [planned, setPlanned] = useState("");
  const save = (p: DecumProject) => action.commit(async () => { await api.saveDecumProject(p); await onChanged(); });
  const add = async () => {
    const amount = planned.trim() ? parseUsd(planned) : "0.00";
    if (!name.trim()) { action.setError("Give the project a name."); return; }
    if (!amount || amount.startsWith("-")) { action.setError("Enter the planned amount, such as 25,000."); return; }
    await save({ id: 0, year, name, planned: amount, status: "idea", spent: "0.00", transactions: 0 });
    setName(""); setPlanned("");
  };
  return (
    <Panel title={`Decum projects for ${year}`}>
      <p className="mb-3 max-w-3xl text-sm text-slate-400">Each item the year's Decum pays for. Assign its payments below; a payment in a project counts as Decum whatever its category.</p>
      <ErrorText>{action.error}</ErrorText>
      <table className="text-sm">
        <thead><tr><th>Project</th><th className="text-right">Planned</th><th>Status</th><th className="text-right">Spent</th><th className="text-right">Payments</th><th></th></tr></thead>
        <tbody>
          {projects.map(p => (
            <tr key={p.id}>
              <td><Commit label={`Name of ${p.name}`} className={`${input} w-64 py-1`} value={p.name} onCommit={t => commitName(t, name => save({ ...p, name }))} /></td>
              <td className="text-right"><Commit label={`Planned for ${p.name}`} className={`${input} w-32 py-1 text-right`} value={formatUsd(p.planned)}
                onCommit={t => commitAmount(t, planned => save({ ...p, planned }))} /></td>
              <td><select aria-label={`Status of ${p.name}`} className={`${input} py-1`} value={p.status} onChange={e => void save({ ...p, status: e.target.value as DecumProject["status"] })}>
                {Object.entries(STATUS).map(([k, l]) => <option key={k} value={k}>{l}</option>)}
              </select></td>
              <td className="text-right"><Money value={p.spent} /></td>
              <td className="text-right">{p.transactions}</td>
              <td><button className={`${quiet} py-1`} disabled={action.busy} onClick={async () => { const ok = await action.run(() => api.deleteDecumProject(p.id)); if (ok !== undefined) await onChanged(); }}>Remove</button></td>
            </tr>
          ))}
          <tr>
            <td><input aria-label="New project name" className={`${input} w-64 py-1`} placeholder="Windows and gutters" value={name} onChange={e => setName(e.target.value)} /></td>
            <td className="text-right"><input aria-label="New project planned amount" className={`${input} w-32 py-1 text-right`} placeholder="25,000" value={planned}
              onChange={e => setPlanned(e.target.value)} onKeyDown={e => { if (e.key === "Enter") void add(); }} /></td>
            <td colSpan={4}><button className={`${quiet} py-1`} disabled={action.busy} onClick={() => void add()}>Add project</button></td>
          </tr>
        </tbody>
      </table>
    </Panel>
  );
}

function FundingPanel({ r, onChanged }: { r: Report; onChanged: () => Promise<void> }) {
  const action = useAction();
  const [date, setDate] = useState(`${r.year}-01-01`);
  const [amount, setAmount] = useState("");
  const [source, setSource] = useState("");
  const [note, setNote] = useState("");
  const add = async () => {
    const a = parseUsd(amount);
    if (!a || a.startsWith("-") || a === "0.00") { action.setError("Enter the amount set aside, such as 30,000."); return; }
    const f: DecumFunding = { id: null, transaction_id: null, year: r.year, date, amount: a, kind: "set_aside", source, note: note || null };
    const ok = await action.run(() => api.saveDecumFunding(f));
    if (ok !== undefined) { setAmount(""); setSource(""); setNote(""); await onChanged(); }
  };
  const gap = toNumber(r.spent) - toNumber(r.funded);
  return (
    <Panel title={`Where ${r.year}'s Decum money came from`}>
      <p className="mb-3 max-w-3xl text-sm text-slate-400">
        Withdrawals from investment accounts that landed in checking or savings are found on their own. Add cash you set aside for Decum by hand, such as excess cash in checking.
        {` Funded ${formatUsd(r.funded)} against ${formatUsd(r.spent)} spent`}{gap > 0 ? `, so ${formatUsd(String(gap.toFixed(2)))} was paid from cash not yet set aside.` : "."}
      </p>
      <ErrorText>{action.error}</ErrorText>
      <table className="text-sm">
        <thead><tr><th>Date</th><th>From</th><th>Kind</th><th className="text-right">Amount</th><th>Note</th><th></th></tr></thead>
        <tbody>
          {r.funding.map(f => (
            <tr key={`${f.kind}-${f.id ?? f.transaction_id}`}><td>{f.date}</td><td>{f.source}</td><td className="text-slate-400">{f.kind === "draw" ? "Withdrawal" : "Set aside"}</td>
              <td className="text-right"><Money value={f.amount} /></td><td className="text-slate-400">{f.note ?? ""}</td>
              <td>{f.id !== null && <button className={`${quiet} py-1`} disabled={action.busy} onClick={async () => { const ok = await action.run(() => api.deleteDecumFunding(f.id!)); if (ok !== undefined) await onChanged(); }}>Remove</button>}</td></tr>
          ))}
          <tr>
            <td><input aria-label="Date set aside" type="date" className={`${input} py-1`} value={date} onChange={e => setDate(e.target.value)} /></td>
            <td><input aria-label="Where it came from" className={`${input} w-56 py-1`} placeholder="Excess cash in checking" value={source} onChange={e => setSource(e.target.value)} /></td>
            <td className="text-slate-400">Set aside</td>
            <td className="text-right"><input aria-label="Amount set aside" className={`${input} w-32 py-1 text-right`} placeholder="30,000" value={amount} onChange={e => setAmount(e.target.value)} /></td>
            <td><input aria-label="Note" className={`${input} w-48 py-1`} value={note} onChange={e => setNote(e.target.value)} /></td>
            <td><button className={`${quiet} py-1`} disabled={action.busy} onClick={() => void add()}>Add</button></td>
          </tr>
        </tbody>
      </table>
    </Panel>
  );
}

function History() {
  const h = useData(() => api.decumHistory(), []);
  if (!h.data || h.data.length === 0) return null;
  return (
    <Panel title="Decum year by year">
      <p className="mb-3 max-w-3xl text-sm text-slate-400">For a finished year, unused is what was left of the budget. For this year, it's what is likely to be left. Unspent Decum stays invested.</p>
      <ErrorText>{h.error}</ErrorText>
      <table className="text-sm">
        <thead><tr><th>Year</th><th className="text-right">Budget</th><th className="text-right">Decum rate</th><th className="text-right">Spent</th><th className="text-right">Funded</th>
          <th className="text-right">Borrowed by everyday</th><th className="text-right">Unused</th><th className="text-right">Projects</th></tr></thead>
        <tbody>{[...h.data].reverse().map(y => (
          <tr key={y.year}><td>{y.year}{y.finished ? "" : " (so far)"}</td><td className="text-right"><Money value={y.budget} /></td>
            <td className="text-right">{y.rate === null ? "—" : `${y.rate}%`}</td><td className="text-right"><Money value={y.spent} /></td>
            <td className="text-right"><Money value={y.funded} /></td><td className="text-right"><Money value={y.net_borrowed} /></td>
            <td className={`text-right ${y.unused !== null && toNumber(y.unused) > 0 ? "text-amber-200" : ""}`}><Money value={y.unused} /></td><td className="text-right">{y.projects}</td></tr>
        ))}</tbody>
      </table>
    </Panel>
  );
}

/** Puts a payment in a project, or in Decum with no project, or back in everyday. */
function ProjectPicker({ transactionId, projectId, moved, projects, onChanged }: {
  transactionId: number; projectId: number | null; moved: boolean; projects: DecumProject[]; onChanged: () => Promise<void>;
}) {
  const action = useAction();
  const value = projectId !== null ? String(projectId) : moved ? "decum" : "";
  return (
    <select aria-label="Which budget pays for this" className={`${input} py-1`} disabled={action.busy} value={value}
      onChange={async e => {
        const v = e.target.value;
        const ok = await action.run(() => v === "" ? api.setTransactionBigTicket(transactionId, null)
          : v === "everyday" ? api.setTransactionBigTicket(transactionId, false)
          : v === "decum" ? (projectId !== null ? api.setTransactionDecumProject(transactionId, null) : api.setTransactionBigTicket(transactionId, true))
          : api.setTransactionDecumProject(transactionId, Number(v)));
        if (ok !== undefined) await onChanged();
      }}>
      <option value="">{moved || projectId !== null ? "Back to its category's budget" : "Its category's budget"}</option>
      <option value="everyday">Everyday, just this payment</option>
      <option value="decum">Decum, no project</option>
      {projects.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
    </select>
  );
}

/** Where the money for a Decum project could come from, and the tax each choice adds. */
function PayingFor() {
  const [text, setText] = useState("");
  const [funding, setFunding] = useState<Funding | null>(null);
  const action = useAction();
  const check = async () => {
    const amount = parseUsd(text);
    if (!amount || amount.startsWith("-") || amount === "0.00") { action.setError("Enter what it costs, such as 40,000."); return; }
    const f = await action.run(() => api.bigTicketFunding(amount));
    if (f) setFunding(f);
  };
  return (
    <Panel title="Paying for a Decum project">
      <p className="mb-3 max-w-3xl text-sm text-slate-400">
        Enter what it costs to see each place the money could come from and what it adds to this year's tax, on top of the income in the {new Date().getFullYear()} options tab under Taxes.
      </p>
      <div className="flex items-center gap-2 text-sm">
        <input aria-label="Cost of the purchase" className={`${input} w-36`} placeholder="40,000" value={text}
          onChange={e => setText(e.target.value)} onKeyDown={e => { if (e.key === "Enter") void check(); }} />
        <button className={quiet} disabled={action.busy} onClick={() => void check()}>Compare</button>
      </div>
      <ErrorText>{action.error}</ErrorText>
      {funding && (
        <div className="mt-4">
          <p className="mb-3 max-w-3xl text-sm text-accent-text">{funding.recommendation}</p>
          <div className="overflow-x-auto">
            <table className="text-sm">
              <thead><tr><th>From</th><th>Account</th><th className="text-right">Take out</th><th className="text-right">Taxed</th>
                <th className="text-right">Added tax</th><th className="text-right">Medicare surcharge</th><th className="text-right">Cost</th><th></th></tr></thead>
              <tbody>{funding.options.map(o => (
                <tr key={o.key} className={o.enough ? "" : "text-slate-500"}>
                  <td className="whitespace-nowrap">{o.key === funding.recommended ? <strong>{o.title}</strong> : o.title}</td>
                  <td className="text-slate-400">{o.source}</td>
                  <td className="text-right"><Money value={o.draw} /></td>
                  <td className="text-right"><Money value={o.taxable} /></td>
                  <td className="text-right"><Money value={o.added_tax} /></td>
                  <td className="text-right"><Money value={o.added_irmaa} /></td>
                  <td className="text-right whitespace-nowrap"><Money value={o.cost} /> <span className="text-xs text-slate-400">{o.cost_percent}%</span></td>
                  <td className="max-w-sm text-xs text-slate-400">{o.enough ? o.note : `Not enough here. ${o.note}`}</td>
                </tr>
              ))}</tbody>
            </table>
          </div>
          <ul className="mt-3 list-disc pl-5 text-xs text-slate-400">{funding.notes.map(n => <li key={n}>{n}</li>)}</ul>
        </div>
      )}
    </Panel>
  );
}

/** Everyday living paid by recurring income; the yearly Decum budget paid from the portfolio. */
export function Tiers({ month }: { month: string }) {
  const year = Number(month.slice(0, 4));
  const report = useData(() => api.twoBudgets(year), [year]);
  const categories = useData(() => api.categories(), []);
  const listed = useData(() => api.incomeStreams(), []);
  const [threshold, setThreshold] = useState("2500.00");
  const candidates = useData(() => api.bigTicketCandidates(`${year}-01-01`, monthEnd(month), threshold), [month, threshold]);
  const reload = async () => { await Promise.all([report.reload(), categories.reload(), candidates.reload()]); };
  const expense = (categories.data ?? []).filter(c => c.kind === "expense");
  const income = (categories.data ?? []).filter(c => c.kind === "income");
  const r = report.data;
  const projects = r?.projects ?? [];
  const chart = (r?.months ?? []).map(m => ({ month: m.month, Everyday: toNumber(m.everyday), Decum: toNumber(m.decum), "Recurring income": toNumber(m.recurring_income) }));
  let cumulative = 0;
  const budget = r?.budget ? toNumber(r.budget) : null;
  const pace = (r?.months ?? []).map((m, i) => { cumulative += toNumber(m.decum); return { month: m.month, "Decum spent so far": cumulative, "Even pace": budget === null ? null : Math.round(budget * (i + 1) / 12) }; });

  return (
    <>
      <ErrorText>{report.error || categories.error || candidates.error}</ErrorText>
      <Loading when={report.loading && !r} />
      <Tabs id="two-budgets" nested tabs={[
        { key: "summary", label: "Summary", content: r && (
          <Panel title={`Two budgets, ${year}`}>
            <div className="grid gap-4 lg:grid-cols-2">
              <EverydayCard r={r} />
              <DecumCard r={r} />
            </div>
            <PlanSays r={r} />
            {r.notes.length > 0 && <ul className="mt-4 list-disc space-y-1 pl-5 text-sm text-amber-100">{r.notes.map(n => <li key={n}>{n}</li>)}</ul>}
          </Panel>
        ) },
        { key: "months", label: "By month", content: r && (
          <Panel title={`${year} month by month`}>
          <div className="grid gap-4 lg:grid-cols-2">
            <div className="h-64">
              <ResponsiveContainer width="100%" height="100%">
                <ComposedChart data={chart}>
                  <XAxis dataKey="month" stroke="#94a3b8" fontSize={12} />
                  <YAxis stroke="#94a3b8" fontSize={12} tickFormatter={v => `$${Math.round(v / 1000)}k`} />
                  <Tooltip {...chartTooltip} formatter={v => `$${Number(v).toLocaleString()}`} />
                  <Legend />
                  <Bar dataKey="Everyday" stackId="s" fill="#34d399" />
                  <Bar dataKey="Decum" stackId="s" fill="#f59e0b" />
                  <Line dataKey="Recurring income" stroke="#e2e8f0" strokeWidth={2} dot={false} />
                </ComposedChart>
              </ResponsiveContainer>
            </div>
            <div className="h-64">
              <ResponsiveContainer width="100%" height="100%">
                <ComposedChart data={pace}>
                  <XAxis dataKey="month" stroke="#94a3b8" fontSize={12} />
                  <YAxis stroke="#94a3b8" fontSize={12} tickFormatter={v => `$${Math.round(v / 1000)}k`} />
                  <Tooltip {...chartTooltip} formatter={v => `$${Number(v).toLocaleString()}`} />
                  <Legend />
                  <Line dataKey="Decum spent so far" stroke="#f59e0b" strokeWidth={2} />
                  {budget !== null && <Line dataKey="Even pace" stroke="#94a3b8" strokeDasharray="4 4" dot={false} />}
                </ComposedChart>
              </ResponsiveContainer>
            </div>
          </div>
          <div className="mt-4 overflow-x-auto">
            <table className="text-sm">
              <thead><tr><th>Month</th><th className="text-right">Recurring income</th><th className="text-right">Everyday</th><th className="text-right">Borrowed</th><th className="text-right">Repaid</th><th className="text-right">Owed to Decum</th><th className="text-right">Decum</th></tr></thead>
              <tbody>{[...r.months].reverse().map(m => (
                <tr key={m.month} className={m.complete ? "" : "text-slate-400"}>
                  <td>{m.month}{m.complete ? "" : " (so far)"}</td><td className="text-right"><Money value={m.recurring_income} /></td><td className="text-right"><Money value={m.everyday} /></td>
                  <td className="text-right"><Money value={m.borrowed} /></td><td className="text-right"><Money value={m.repaid} /></td><td className="text-right"><Money value={m.loan_balance} /></td>
                  <td className="text-right"><Money value={m.decum} /></td></tr>
              ))}</tbody>
            </table>
          </div>
          </Panel>
        ) },
        { key: "income", label: "Everyday income", content: (
          <div className="space-y-5">
            <EverydayIncomePanel month={month} onChanged={async () => { await Promise.all([reload(), listed.reload()]); }} />
            {listed.data && <IncomeWatchPanel mode={listed.data.length ? "upcoming" : "all"} />}
          </div>
        ) },
        { key: "projects", label: "Decum projects", content: r && (
          <div className="space-y-5">
            <Projects year={year} projects={projects} onChanged={reload} />
      {r && (
        <Panel title="Decum spending not in a project">
          <p className="mb-3 max-w-3xl text-sm text-slate-400">Payments in a Decum category, or moved to Decum, that no project holds. Put each in its project. A regular payment that belongs to everyday, such as lawn mowing from a firm that also did a one-off project, takes "Everyday, just this payment". If a whole category is really everyday, change it on the Settings tab instead, and put only the one-off payments in their project.</p>
          {r.unassigned.length === 0 ? <p className="text-sm text-slate-400">None. Every Decum payment this year is in a project.</p> : (
            <table className="text-sm">
              <thead><tr><th>Date</th><th>What</th><th>Category</th><th>Account</th><th className="text-right">Amount</th><th>Project</th></tr></thead>
              <tbody>{r.unassigned.map(t => (
                <tr key={t.transaction_id}><td>{t.date}</td><td>{t.description}</td><td className="text-slate-400">{t.category}</td><td className="text-slate-400">{t.account}</td>
                  <td className="text-right"><Money value={t.amount} /></td>
                  <td><ProjectPicker transactionId={t.transaction_id} projectId={null} moved projects={projects} onChanged={reload} /></td></tr>
              ))}</tbody>
            </table>
          )}
        </Panel>
      )}
      <Panel title="Large everyday purchases" actions={
        <div className="flex items-center gap-2 text-sm">
          <span>At least</span>
          <input aria-label="Large purchase threshold" className={`${input} w-28 py-1`} defaultValue="2,500"
            onBlur={e => { const v = parseUsd(e.target.value); if (v) setThreshold(v); }} />
        </div>
      }>
        <p className="mb-3 max-w-3xl text-sm text-slate-400">Single purchases this year that count as everyday, and the ones you have moved to Decum. Move the ones the portfolio or set-aside cash pays for, such as a big trip.</p>
        {(candidates.data ?? []).length === 0 ? <p className="text-sm text-slate-400">None.</p> : (
          <table className="text-sm">
            <thead><tr><th>Date</th><th>What</th><th>Category</th><th>Account</th><th className="text-right">Amount</th><th>Paid by</th></tr></thead>
            <tbody>{(candidates.data ?? []).map(c => (
              <tr key={c.transaction_id}><td>{c.date}</td><td>{c.description}</td><td className="text-slate-400">{c.category}</td><td className="text-slate-400">{c.account}</td>
                <td className="text-right"><Money value={c.amount} /></td>
                <td><ProjectPicker transactionId={c.transaction_id} projectId={c.project_id} moved={c.moved} projects={projects} onChanged={reload} /></td></tr>
            ))}</tbody>
          </table>
        )}
      </Panel>
          </div>
        ) },
        { key: "funding", label: "Funding and history", content: (
          <div className="space-y-5">
            {r && <FundingPanel r={r} onChanged={reload} />}
            <PayingFor />
            <History />
          </div>
        ) },
        { key: "settings", label: "Settings", content: (
          <div className="space-y-5">
      <Panel title="Which income is recurring">
        <p className="mb-2 max-w-3xl text-sm text-slate-400">Everyday income is the payments set up on the Everyday income tab, plus interest from the bank accounts ticked there (usually checking and savings). Interest and dividends in brokerage and retirement accounts are investment returns, so they never count as everyday income.</p>
        <p className="mb-3 max-w-3xl text-sm text-slate-400">Once payments are set up, these category settings only decide virtual income, such as a Medicare gross-up. Refunds, rebates, gifts and claims are other income by default.</p>
        <table className="text-sm">
          <tbody>{income.map(c => (
            <tr key={c.id}><td className={c.parent_id ? "pl-6" : "font-medium"}>{c.name}</td><td><RecurringSelect c={c} onSaved={reload} /></td></tr>
          ))}</tbody>
        </table>
      </Panel>
      <Panel title="Which categories are Decum">
        <p className="mb-3 max-w-3xl text-sm text-slate-400">A starting point only: what pays for something decides its budget, so a single payment can be moved either way. A subcategory follows its parent unless you set it.</p>
        <ul className="gap-8 text-sm md:columns-2 2xl:columns-3">{expense.map(c => (
          <li key={c.id} className={`flex break-inside-avoid items-center justify-between gap-3 border-b border-[var(--cnd-line)] py-1 ${c.parent_id ? "pl-5" : "pt-3 font-medium"}`}>
            <span>{c.name}</span><TierSelect c={c} categories={expense} onSaved={reload} />
          </li>
        ))}</ul>
      </Panel>
          </div>
        ) },
      ]} />
    </>
  );
}
