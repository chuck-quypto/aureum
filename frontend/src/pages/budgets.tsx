import { useFeature } from "../features";
import { Fragment, useState } from "react";
import { api } from "../api";
import type { Category } from "../api";
import { addMonths, formatUsd, isNegative, monthEnd, monthOf, monthStart, parseUsd } from "../money";
import { ErrorText, Field, Loading, Money, Page, Panel, Tabs, button, input, quiet, useAction, useData } from "../ui";
import { CategorySelect } from "./transactions";
import { Tiers } from "./tiers";
import { VirtualTransactions } from "./virtuals";

const BEHIND_PAGE = 200;

/** The transactions behind a category's number for the month. */
function Behind({ categoryId, month, columns, categories }: { categoryId: number; month: string; columns: number; categories: Category[] }) {
  const [limit, setLimit] = useState(BEHIND_PAGE);
  const page = useData(() => api.transactions({ category_id: categoryId, from: monthStart(month), to: monthEnd(month), limit }), [categoryId, month, limit]);
  const virtual = useData(() => api.virtualEntries(monthStart(month), monthEnd(month), categoryId), [categoryId, month]);
  const virtualRows = (virtual.data ?? []).filter(e => e.role !== "income");
  const path = (id: number | null) => categories.find(c => c.id === id)?.path ?? "Uncategorized";
  return (
    <tr>
      <td colSpan={columns} className="bg-slate-900/60">
        <ErrorText>{page.error}</ErrorText>
        <Loading when={page.loading && !page.data} />
        {page.data && (page.data.rows.length === 0 && virtualRows.length === 0 ? <p className="text-sm text-slate-400">No transactions this month.</p> : (
          <>
            <table className="w-full text-xs">
              <tbody>
                {page.data.rows.map(r => (
                  <tr key={r.id}>
                    <td className="whitespace-nowrap">{r.date}</td>
                    <td>
                      {r.merchant ?? r.description}
                      {r.splits.length > 0 && <div className="text-slate-400">Split: {r.splits.map(sp => `${path(sp.category_id)} ${formatUsd(sp.amount)}`).join(", ")}</div>}
                    </td>
                    <td className="text-slate-400">{r.splits.length > 0 ? "Split" : r.category}</td>
                    <td className="text-slate-400">{r.account_name}</td>
                    <td className="text-right"><Money value={r.amount} signed /></td>
                  </tr>
                ))}
                {virtualRows.map((e, i) => (
                  <tr key={`v${i}`} className="text-sky-200">
                    <td className="whitespace-nowrap">{e.date}</td>
                    <td>{e.name}: {e.role === "paid" ? "bill paid from the set-aside" : "monthly amount"}</td>
                    <td className="text-slate-400">{e.category}</td>
                    <td className="text-slate-400">Virtual</td>
                    <td className="text-right"><Money value={e.amount} signed /></td>
                  </tr>
                ))}
              </tbody>
            </table>
            {page.data.total > page.data.rows.length && (
              <button type="button" className="mt-1 text-xs underline" onClick={() => setLimit(limit + BEHIND_PAGE)}>
                Show more ({page.data.rows.length} of {page.data.total})
              </button>
            )}
          </>
        ))}
      </td>
    </tr>
  );
}

export function Budgets() {
  const twoBudgets = useFeature("two_budgets");
  const [month, setMonth] = useState(monthOf(new Date()));
  const report = useData(() => api.budget(month), [month]);
  const categories = useData(() => api.categories(), []);
  const action = useAction();
  const [draft, setDraft] = useState({ category_id: null as number | null, amount: "", rollover: false });
  const [editing, setEditing] = useState<Record<number, string>>({});
  const [open, setOpen] = useState<number | null>(null);
  const toggle = (id: number) => setOpen(open === id ? null : id);

  async function save(categoryId: number, amountText: string, rollover: boolean) {
    const amount = parseUsd(amountText);
    if (!amount || isNegative(amount)) { action.setError("Enter a budget amount such as 400 or 400.00."); return; }
    await action.run(() => api.setBudget(categoryId, month, amount, rollover));
    await report.reload();
  }

  const expenseCategories = (categories.data ?? []).filter(c => c.kind === "expense");
  const spentButton = (categoryId: number, value: string) => (
    <button type="button" className="underline decoration-dotted" title="Show the transactions" onClick={() => toggle(categoryId)}><Money value={value} /></button>
  );

  return (
    <Page title="Budgets" actions={
      <div className="flex items-center gap-2">
        <button className={quiet} onClick={() => setMonth(addMonths(month, -1))} aria-label="Previous month">‹</button>
        <input type="month" aria-label="Month" className={input} value={month} onChange={e => e.target.value && setMonth(e.target.value)} />
        <button className={quiet} onClick={() => setMonth(addMonths(month, 1))} aria-label="Next month">›</button>
      </div>
    }>
      <Tabs id="budgets" tabs={[
        { key: "budget", label: "Budget", content: <>
      <ErrorText>{report.error || action.error}</ErrorText>
      <Loading when={report.loading && !report.data} />
      {report.data && (
        <Panel title={`Budget for ${month}`} actions={
          <>
            {report.data.unbudgeted.length > 0 && (
              <button className={button} disabled={action.busy} onClick={async () => {
                await action.run(() => api.budgetsFromAverage(month));
                await report.reload();
              }}>Set budgets from my last 3 months</button>
            )}
            <button className={quiet} disabled={action.busy} onClick={async () => {
              await action.run(() => api.copyBudgets(addMonths(month, -1), month));
              await report.reload();
            }}>Copy last month's budgets</button>
          </>
        }>
          {report.data.lines.length === 0 ? (
            <p className="text-slate-300">No budgets for this month yet. Set them from your last 3 months, add one below, or copy last month's.</p>
          ) : (
            <div className="overflow-x-auto">
              <table className="text-sm">
                <thead><tr><th>Category</th><th className="text-right">Budget</th><th className="text-right">Carried in</th><th className="text-right">Spent</th><th className="text-right">Left</th><th className="text-right">3-month average</th><th>Rollover</th><th></th></tr></thead>
                <tbody>
                  {report.data.lines.map(line => {
                    const spentShare = Math.min(100, Math.max(0, (Number(line.spent) / Math.max(1, Number(line.budgeted) + Number(line.carried_in))) * 100));
                    return (
                      <Fragment key={line.category_id}>
                        <tr>
                          <td>
                            {line.category}
                            <div className="mt-1 h-1.5 w-40 rounded bg-slate-800"><div className={`h-1.5 rounded ${isNegative(line.remaining) ? "bg-rose-400" : "bg-emerald-400"}`} style={{ width: `${spentShare}%` }} /></div>
                          </td>
                          <td className="text-right">
                            {editing[line.category_id] !== undefined ? (
                              <form className="flex justify-end gap-1" onSubmit={e => { e.preventDefault(); void save(line.category_id, editing[line.category_id], line.rollover); setEditing({}); }}>
                                <input aria-label={`Budget for ${line.category}`} className={`${input} w-24 py-1`} autoFocus value={editing[line.category_id]}
                                  onChange={e => setEditing({ [line.category_id]: e.target.value })} />
                              </form>
                            ) : (
                              <button type="button" className="underline decoration-dotted" onClick={() => setEditing({ [line.category_id]: line.budgeted })}>{formatUsd(line.budgeted)}</button>
                            )}
                          </td>
                          <td className="text-right"><Money value={line.carried_in} /></td>
                          <td className="text-right">{spentButton(line.category_id, line.spent)}</td>
                          <td className="text-right"><Money value={line.remaining} signed /></td>
                          <td className="text-right text-slate-300"><Money value={line.average} /></td>
                          <td>
                            <input type="checkbox" aria-label={`Roll over ${line.category}`} checked={line.rollover}
                              onChange={e => save(line.category_id, line.budgeted, e.target.checked)} />
                          </td>
                          <td>
                            <button type="button" className="text-xs text-rose-300 underline" onClick={async () => {
                              await action.run(() => api.deleteBudget(line.category_id, month));
                              await report.reload();
                            }}>Remove</button>
                          </td>
                        </tr>
                        {open === line.category_id && <Behind categoryId={line.category_id} month={month} columns={8} categories={categories.data ?? []} />}
                      </Fragment>
                    );
                  })}
                </tbody>
                <tfoot>
                  <tr><td>Total</td><td className="text-right"><Money value={report.data.total_budgeted} /></td><td></td><td className="text-right"><Money value={report.data.total_spent} /></td><td></td><td></td><td></td><td></td></tr>
                </tfoot>
              </table>
            </div>
          )}
          <p className="mt-3 text-sm text-slate-400">Spending in categories without a budget this month: {formatUsd(report.data.unbudgeted_spent)}.</p>
        </Panel>
      )}
      {report.data && report.data.unbudgeted.length > 0 && (
        <Panel title="Spending without a budget">
          <div className="overflow-x-auto">
            <table className="text-sm">
              <thead><tr><th>Category</th><th className="text-right">Spent this month</th><th className="text-right">3-month average</th><th></th></tr></thead>
              <tbody>
                {report.data.unbudgeted.map(u => (
                  <Fragment key={u.category_id}>
                    <tr>
                      <td>{u.category}{u.partly_budgeted && <div className="text-xs text-slate-400">Not counting its subcategories that have their own budget</div>}</td>
                      <td className="text-right">{spentButton(u.category_id, u.spent)}</td>
                      <td className="text-right text-slate-300"><Money value={u.average} /></td>
                      <td className="text-right">
                        <button type="button" className="text-xs underline" onClick={() => setEditing({ [u.category_id]: "" })}>Budget it</button>
                        {editing[u.category_id] !== undefined && (
                          <form className="mt-1 flex justify-end gap-1" onSubmit={e => { e.preventDefault(); void save(u.category_id, editing[u.category_id], false); setEditing({}); }}>
                            <input aria-label={`Budget for ${u.category}`} className={`${input} w-24 py-1`} autoFocus value={editing[u.category_id]}
                              onChange={e => setEditing({ [u.category_id]: e.target.value })} />
                          </form>
                        )}
                      </td>
                    </tr>
                    {open === u.category_id && <Behind categoryId={u.category_id} month={month} columns={4} categories={categories.data ?? []} />}
                  </Fragment>
                ))}
              </tbody>
            </table>
          </div>
        </Panel>
      )}
      <Panel title="Add a budget">
        <div className="flex flex-wrap items-end gap-3">
          <Field label="Category">
            <CategorySelect label="Budget category" allowNone={false} categories={expenseCategories} value={draft.category_id ?? expenseCategories[0]?.id ?? null}
              onChange={id => setDraft({ ...draft, category_id: id })} />
          </Field>
          <Field label="Monthly amount"><input className={input} value={draft.amount} onChange={e => setDraft({ ...draft, amount: e.target.value })} /></Field>
          <label className="flex items-center gap-2 text-sm"><input type="checkbox" checked={draft.rollover} onChange={e => setDraft({ ...draft, rollover: e.target.checked })} /> Roll over what's left</label>
          <button className={button} disabled={action.busy} onClick={async () => {
            const id = draft.category_id ?? expenseCategories[0]?.id;
            if (id !== undefined) { await save(id, draft.amount, draft.rollover); setDraft({ category_id: null, amount: "", rollover: false }); }
          }}>Add</button>
        </div>
      </Panel>
        </> },
        ...(twoBudgets ? [{ key: "tiers", label: "Two budgets", content: <Tiers month={month} /> }] : []),
        { key: "virtual", label: "Virtual transactions", content: <VirtualTransactions onChanged={() => void report.reload()} /> },
      ]} />
    </Page>
  );
}
