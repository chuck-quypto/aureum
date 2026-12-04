import { useState } from "react";
import { api } from "../api";
import type { Account, Category, EverydayIncome, IncomeStream } from "../api";
import { formatUsd, parseUsd } from "../money";
import { ErrorText, Field, Loading, Money, Panel, Stat, button, input, quiet, useAction, useData } from "../ui";
import { CategorySelect } from "./transactions";

const STATUS: Record<EverydayIncome["streams"][number]["status"], { label: string; className: string }> = {
  received: { label: "Received", className: "text-emerald-300" },
  expected: { label: "Expected", className: "text-slate-300" },
  late: { label: "Not placed yet", className: "text-amber-300" },
  not_paying: { label: "Not paying this month", className: "text-slate-500" },
};

const blank: IncomeStream = {
  id: 0, name: "", account_id: null, account: null, payer: "", min: "0.00", max: "0.00", day: 1, window_days: 3,
  category_id: null, category: null, start_month: null, end_month: null,
};

function amountText(s: IncomeStream) {
  return s.min === s.max ? formatUsd(s.min) : `${formatUsd(s.min)} to ${formatUsd(s.max)}`;
}

function StreamForm({ initial, accounts, categories, onDone }: {
  initial: IncomeStream; accounts: Account[]; categories: Category[]; onDone: () => void;
}) {
  const action = useAction();
  const [s, setS] = useState(initial);
  const biweekly = !!initial.biweekly_anchor;
  const [min, setMin] = useState(initial.min === "0.00" ? "" : initial.min);
  const [max, setMax] = useState(initial.max === initial.min ? "" : initial.max);
  async function save() {
    const lo = parseUsd(min);
    const hi = max.trim() ? parseUsd(max) : lo;
    if (!lo || !hi) { action.setError("Enter the amount, like 1,250.00."); return; }
    const id = await action.run(() => api.saveIncomeStream({ ...s, min: lo, max: hi }));
    if (id !== undefined) onDone();
  }
  return (
    <div className="mt-3 flex flex-wrap items-end gap-2 border-t border-slate-700 pt-3">
      <Field label="Name"><input className={input} value={s.name} onChange={e => setS({ ...s, name: e.target.value })} placeholder="Pension (qualified)" /></Field>
      <Field label="Account">
        <select className={input} value={s.account_id ?? ""} onChange={e => setS({ ...s, account_id: e.target.value ? Number(e.target.value) : null })}>
          <option value="">Any bank account</option>
          {accounts.map(a => <option key={a.id} value={a.id}>{a.name}</option>)}
        </select>
      </Field>
      <Field label="Description contains" hint={"Blank goes by amount and day only. Use \"or\" for wording that changed, like: ssa treas or social security"}>
        <input className={input} value={s.payer} onChange={e => setS({ ...s, payer: e.target.value })} placeholder="pension trust" />
      </Field>
      <Field label="Amount"><input className={`${input} w-28`} value={min} onChange={e => setMin(e.target.value)} placeholder="1,250.00" /></Field>
      <Field label="Up to" hint="Only for an amount that changes"><input className={`${input} w-28`} value={max} onChange={e => setMax(e.target.value)} /></Field>
      {biweekly ? (
        <Field label="Biweekly pay date" hint="Use any scheduled pay date on the 14-day cycle">
          <input type="date" className={input} value={s.biweekly_anchor ?? ""} onChange={e => setS({ ...s, biweekly_anchor: e.target.value })} />
        </Field>
      ) : (
        <Field label="Usual day" hint="31 = last day of the month">
          <input type="number" min={1} max={31} className={`${input} w-20`} value={s.day} onChange={e => setS({ ...s, day: Number(e.target.value) })} />
        </Field>
      )}
      <Field label="Days either side">
        <input type="number" min={0} max={biweekly ? 6 : 15} className={`${input} w-20`} value={s.window_days} onChange={e => setS({ ...s, window_days: Number(e.target.value) })} />
      </Field>
      <Field label="Category"><CategorySelect label="Income category" categories={categories} value={s.category_id} onChange={id => setS({ ...s, category_id: id })} /></Field>
      <Field label="First month" hint="Blank if it already pays">
        <input type="month" className={input} value={s.start_month ?? ""} onChange={e => setS({ ...s, start_month: e.target.value || null })} />
      </Field>
      <Field label="Last month">
        <input type="month" className={input} value={s.end_month ?? ""} onChange={e => setS({ ...s, end_month: e.target.value || null })} />
      </Field>
      <button className={button} disabled={action.busy || !s.name.trim() || (biweekly && !s.biweekly_anchor)} onClick={save}>{s.id ? "Save payment" : "Add payment"}</button>
      <button className={quiet} onClick={onDone}>Cancel</button>
      <ErrorText>{action.error}</ErrorText>
    </div>
  );
}

/** The payments the everyday budget counts on, this month's status, and the budget against them. */
export function EverydayIncomePanel({ month, onChanged }: { month: string; onChanged: () => void }) {
  const report = useData(() => api.everydayIncome(month), [month]);
  const accounts = useData(() => api.accounts(), []);
  const categories = useData(() => api.categories(), []);
  const action = useAction();
  const [editing, setEditing] = useState<IncomeStream | null>(null);
  const [drafts, setDrafts] = useState<IncomeStream[] | null>(null);
  const [note, setNote] = useState("");
  const r = report.data;
  const bank = (accounts.data ?? []).filter(a => !a.archived && ["checking", "savings", "cash"].includes(a.kind));
  const currentAccount = accounts.data?.find(a => a.id === editing?.account_id);
  const paymentAccounts = currentAccount && !bank.includes(currentAccount) ? [...bank, currentAccount] : bank;
  const income = (categories.data ?? []).filter(c => c.kind === "income");
  const reload = async () => { await report.reload(); onChanged(); };
  const done = async () => { setEditing(null); await reload(); };

  return (
    <Panel title={`Everyday income, ${month}`} actions={
      <>
        <button className={quiet} disabled={action.busy} onClick={async () => setDrafts((await action.run(() => api.draftIncomeStreams())) ?? null)}>Suggest from deposits</button>
        <button className={quiet} disabled={action.busy} onClick={async () => {
          const n = await action.run(() => api.matchIncomeStreams());
          if (n !== undefined) { setNote(n === 0 ? "No deposits fit a payment." : `${n} deposits are placed as expected income.`); await reload(); }
        }}>Place matching deposits</button>
        <button className={button} onClick={() => setEditing({ ...blank })}>Add a payment</button>
      </>
    }>
      <p className="mb-3 max-w-3xl text-sm text-slate-400">
        Set up each payment once, even one whose amount changes: give it a range. Two payments from the same payer (a fixed pension and a rising payout) can share wording and even overlap; each month a deposit goes to the payment whose last amount it is nearest.
      </p>
      <p className="mb-3 max-w-3xl text-sm text-slate-400">
        Scheduled bank deposits and interest from the bank accounts ticked below fund the everyday budget.
        Every sync places deposits that match a schedule. Brokerage income counts as investment returns.
      </p>
      <ErrorText>{report.error || accounts.error || categories.error || action.error}</ErrorText>
      {note && <p className="mb-2 text-sm text-emerald-300">{note}</p>}
      <Loading when={report.loading && !r} />
      {r && (
        <>
          <div className="mb-4 grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
            <Stat label="Everyday income expected" value={r.expected_total} />
            <Stat label="Received so far" value={r.received_total} />
            <Stat label="Everyday budget" value={r.everyday_budget} />
            <Stat label="Everyday spent so far" value={r.everyday_spent} />
          </div>
          {r.streams.length > 0 && (
            <p className="mb-3 text-sm text-slate-300">
              Expected income is {formatUsd(r.expected_total)} and the everyday budget is {formatUsd(r.everyday_budget)}, which leaves{" "}
              <Money value={r.left_after_budget} signed /> for the month.
            </p>
          )}
          {r.streams.length === 0 ? (
            <p className="text-sm text-amber-100">No payments are set up yet, so recurring income still goes by category. Click "Suggest from deposits", or add each payment.</p>
          ) : (
            <table className="text-sm">
              <thead><tr><th>Payment</th><th>Account</th><th className="text-right">This month</th><th>Due</th><th>Status</th><th>Placed this year</th><th></th></tr></thead>
              <tbody>{r.streams.map(s => (
                <tr key={s.stream.id}>
                  <td><div className="font-medium">{s.stream.name}</div><div className="text-xs text-slate-400">{s.stream.payer ? `"${s.stream.payer}"` : "any wording"} · {s.stream.category ?? "keeps its category"}</div></td>
                  <td>{s.stream.account ?? "Any"}{s.stream.account_id !== null && accounts.data?.some(a =>
                    a.id === s.stream.account_id && ["brokerage", "retirement"].includes(a.kind)) && <div className="text-xs text-slate-400">Investment income</div>}</td>
                  <td className="text-right">
                    <Money value={s.expected} />
                    <div className="text-xs text-slate-400">{s.status === "received" ? "received" : s.status === "not_paying" ? "not this month" : "expected"}{s.stream.min !== s.stream.max && <> · fits {amountText(s.stream)}</>}</div>
                  </td>
                  <td>{s.due} ± {s.stream.window_days}{s.stream.biweekly_anchor && <div className="text-xs text-slate-400">Every two weeks</div>}</td>
                  <td className={STATUS[s.status].className}>
                    {STATUS[s.status].label}{s.received && <> · <Money value={s.received} />{s.received_date && <> on {s.received_date}</>}</>}
                    {s.extras.map(x => (
                      <div key={x.transaction_id} className="text-xs text-slate-400">
                        includes extra <Money value={x.amount} /> on {x.date}{" "}
                        <button type="button" className="underline" disabled={action.busy}
                          onClick={async () => { if (await action.run(() => api.countTowardIncomeStream(x.transaction_id, null)) !== undefined) await reload(); }}>Stop counting</button>
                      </div>
                    ))}
                  </td>
                  <td className={s.months_placed < s.months_due ? "text-amber-300" : "text-slate-300"}
                    title={s.months_placed < s.months_due ? "A month with no placed deposit isn't counted as recurring income. Widen the days or amount, or check the account, then click Place matching deposits." : undefined}>
                    {s.months_placed} of {s.months_due} months
                  </td>
                  <td className="whitespace-nowrap">
                    <button type="button" className="text-xs underline" onClick={() => setEditing(s.stream)}>Edit</button>{" "}
                    <button type="button" className="text-xs text-rose-300 underline" onClick={async () => { if (await action.run(() => api.deleteIncomeStream(s.stream.id)) !== undefined) await reload(); }}>Delete</button>
                  </td>
                </tr>
              ))}</tbody>
              <tfoot>
                <tr><td colSpan={2}>Interest from the ticked bank accounts</td><td className="text-right"><Money value={r.interest} /></td><td colSpan={4} /></tr>
                <tr className="font-medium"><td colSpan={2}>Everyday income expected</td><td className="text-right"><Money value={r.expected_total} /></td><td colSpan={4} className="text-xs text-slate-400">received amounts where they've come, the expected amount for the rest</td></tr>
              </tfoot>
            </table>
          )}
          {editing && <StreamForm key={editing.id || "new"} initial={editing} accounts={paymentAccounts} categories={income} onDone={done} />}
          {drafts && (
            <div className="mt-4">
              <h3 className="font-medium">{drafts.length === 0 ? "No other monthly deposits found." : "Monthly deposits found"}</h3>
              <ul className="mt-1 space-y-1 text-sm">{drafts.map((d, i) => (
                <li key={i}>
                  {d.account} · "{d.payer}" · {amountText(d)} around day {d.day}{" "}
                  <button type="button" className="text-xs underline" onClick={() => { setEditing(d); setDrafts(drafts.filter((_, j) => j !== i)); }}>Set up</button>
                </li>
              ))}</ul>
            </div>
          )}

          <h3 className="mt-5 font-medium">Interest that counts as everyday income</h3>
          <ul className="mt-1 text-sm">{r.accounts.map(a => (
            <li key={a.account_id}>
              <label className="flex items-center gap-2">
                <input type="checkbox" checked={a.everyday_interest} disabled={action.busy}
                  onChange={async e => { if (await action.run(() => api.setEverydayInterest(a.account_id, e.target.checked)) !== undefined) await reload(); }} />
                {a.name} <span className="text-slate-400">· <Money value={a.interest} /> this month</span>
              </label>
            </li>
          ))}</ul>

          <h3 className="mt-5 font-medium">Deposits this month that no payment placed</h3>
          {r.loose.length === 0 ? <p className="text-sm text-slate-400">None.</p> : (
            <>
              <p className="mb-1 text-sm text-slate-400">If one of these is an expected payment, edit that payment so it fits (wording, amount or days), then click "Place matching deposits". For a one-off extra such as back pay, pick the payment it belongs to under "Count toward".</p>
              <table className="text-sm">
                <tbody>{r.loose.map(d => (
                  <tr key={d.transaction_id}><td>{d.date}</td><td>{d.account}</td><td>{d.description}</td><td className="text-right"><Money value={d.amount} /></td><td className="text-slate-400">{d.category ?? "Uncategorized"}</td>
                    <td>
                      <select className={input} aria-label="Count toward" value="" disabled={action.busy}
                        onChange={async e => { const id = Number(e.target.value); if (id && await action.run(() => api.countTowardIncomeStream(d.transaction_id, id)) !== undefined) await reload(); }}>
                        <option value="">Count toward…</option>
                        {r.streams.map(s => <option key={s.stream.id} value={s.stream.id}>{s.stream.name}</option>)}
                      </select>
                    </td></tr>
                ))}</tbody>
              </table>
            </>
          )}
        </>
      )}
    </Panel>
  );
}
