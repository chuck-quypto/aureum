import { useFeature } from "../features";
import { useState } from "react";
import { api } from "../api";
import type { Account, Category, TransactionFilter, TransactionRow } from "../api";
import { formatUsd, parseUsd, today } from "../money";
import { ruleLabel } from "../rule-label";
import { editsCount, editsSummary } from "../edits";
import { RuleIncomeBudgetTables } from "./edits-tables";
import { ErrorText, Field, Loading, Money, Page, Panel, button, danger, input, quiet, useAction, useData } from "../ui";

const PAGE = 50;

export function CategorySelect({ categories, value, onChange, allowNone = true, label }: {
  categories: Category[]; value: number | null; onChange: (id: number | null) => void; allowNone?: boolean; label: string;
}) {
  return (
    <select aria-label={label} className={`${input} py-1 text-sm`} value={value ?? ""}
      onChange={e => onChange(e.target.value === "" ? null : Number(e.target.value))}>
      {allowNone && <option value="">Uncategorized</option>}
      {(["income", "expense", "transfer"] as const).map(kind => (
        <optgroup key={kind} label={kind === "income" ? "Income" : kind === "expense" ? "Spending" : "Transfers"}>
          {categories.filter(c => c.kind === kind).map(c => <option key={c.id} value={c.id}>{c.path}</option>)}
        </optgroup>
      ))}
    </select>
  );
}

function SplitEditor({ row, categories, onDone }: { row: TransactionRow; categories: Category[]; onDone: () => void }) {
  const initial = row.splits.length > 0
    ? row.splits.map(s => ({ category_id: s.category_id, amount: s.amount, note: s.note ?? "" }))
    : [{ category_id: row.category_id, amount: row.amount, note: "" }, { category_id: null, amount: "0.00", note: "" }];
  const [parts, setParts] = useState(initial);
  const action = useAction();
  const cents = (s: string) => Math.round(Number(parseUsd(s) ?? "NaN") * 100);
  const total = parts.reduce((t, p) => t + cents(p.amount), 0);
  const target = cents(row.amount);
  const remaining = target - total;

  async function save(clear: boolean) {
    const parsed = parts.map(p => ({ category_id: p.category_id, amount: parseUsd(p.amount), note: p.note || null }));
    if (!clear && parsed.some(p => p.amount === null)) { action.setError("Each part needs an amount like -12.34."); return; }
    const ok = await action.run(() => api.setSplits(row.id, clear ? [] : parsed.map(p => ({ ...p, amount: p.amount! }))));
    if (ok !== undefined) onDone();
  }

  return (
    <div className="mt-2 rounded-lg border border-slate-600 p-3">
      <p className="text-sm text-slate-300">Split {formatUsd(row.amount)} across categories. The parts must add up exactly.</p>
      {parts.map((p, i) => (
        <div key={i} className="mt-2 flex flex-wrap gap-2">
          <CategorySelect label={`Part ${i + 1} category`} categories={categories} value={p.category_id}
            onChange={id => setParts(parts.map((q, j) => j === i ? { ...q, category_id: id } : q))} />
          <input aria-label={`Part ${i + 1} amount`} className={`${input} w-32 py-1`} value={p.amount}
            onChange={e => setParts(parts.map((q, j) => j === i ? { ...q, amount: e.target.value } : q))} />
          <input aria-label={`Part ${i + 1} note`} placeholder="Note" className={`${input} py-1`} value={p.note}
            onChange={e => setParts(parts.map((q, j) => j === i ? { ...q, note: e.target.value } : q))} />
          {parts.length > 2 && <button type="button" className={quiet} onClick={() => setParts(parts.filter((_, j) => j !== i))}>Remove</button>}
        </div>
      ))}
      <p className={`mt-2 text-sm ${remaining === 0 ? "text-emerald-300" : "text-amber-200"}`}>
        {Number.isNaN(remaining) ? "Check the amounts." : remaining === 0 ? "The parts add up." : `Left to assign: ${formatUsd((remaining / 100).toFixed(2))}`}
      </p>
      <div className="mt-2 flex flex-wrap gap-2">
        <button type="button" className={quiet} onClick={() => setParts([...parts, { category_id: null, amount: "0.00", note: "" }])}>Add part</button>
        <button type="button" className={button} disabled={action.busy || remaining !== 0} onClick={() => save(false)}>Save split</button>
        {row.splits.length > 0 && <button type="button" className={danger} disabled={action.busy} onClick={() => save(true)}>Remove split</button>}
        <button type="button" className={quiet} onClick={onDone}>Cancel</button>
      </div>
      <ErrorText>{action.error}</ErrorText>
    </div>
  );
}

function NewTransactionForm({ accounts, categories, onDone }: { accounts: Account[]; categories: Category[]; onDone: () => void }) {
  const [form, setForm] = useState({ account_id: accounts[0]?.id ?? 0, date: today(), amount: "", description: "", category_id: null as number | null });
  const action = useAction();
  async function save() {
    const amount = parseUsd(form.amount);
    if (!amount) { action.setError("Enter an amount such as -42.10 (negative for money out)."); return; }
    const id = await action.run(() => api.addTransaction({ ...form, amount }));
    if (id !== undefined) onDone();
  }
  return (
    <Panel title="Add a transaction by hand">
      <div className="grid gap-3 sm:grid-cols-3">
        <Field label="Account">
          <select className={input} value={form.account_id} onChange={e => setForm({ ...form, account_id: Number(e.target.value) })}>
            {accounts.map(a => <option key={a.id} value={a.id}>{a.name}</option>)}
          </select>
        </Field>
        <Field label="Date"><input type="date" className={input} value={form.date} onChange={e => setForm({ ...form, date: e.target.value })} /></Field>
        <Field label="Amount" hint="Negative for money out"><input className={input} value={form.amount} onChange={e => setForm({ ...form, amount: e.target.value })} /></Field>
        <Field label="Description"><input className={input} value={form.description} onChange={e => setForm({ ...form, description: e.target.value })} /></Field>
        <Field label="Category"><CategorySelect label="Category" categories={categories} value={form.category_id} onChange={id => setForm({ ...form, category_id: id })} /></Field>
      </div>
      <div className="mt-3 flex gap-2">
        <button className={button} disabled={action.busy} onClick={save}>Add</button>
        <button className={quiet} onClick={onDone}>Cancel</button>
      </div>
      <ErrorText>{action.error}</ErrorText>
    </Panel>
  );
}

/** Loads the edits Claude saved to Downloads, shows them, and applies them all on request. */
function ClaudeEdits({ onApplied }: { onApplied: () => void }) {
  const action = useAction();
  const [preview, setPreview] = useState<Awaited<ReturnType<typeof api.previewClaudeEdits>> | null>(null);
  const [done, setDone] = useState("");
  const tier = (t: string | null) => t === "big_ticket" ? "Decum" : t ?? "";
  const load = async () => { setDone(""); setPreview(null); const p = await action.run(() => api.previewClaudeEdits()); if (p) setPreview(p); };
  const apply = async () => {
    if (!preview) return;
    const p = await action.run(() => api.applyClaudeEdits(preview.preview_id));
    setPreview(null);
    if (p) {
      setDone(`Applied ${editsSummary(p)}.`);
      onApplied();
    }
  };
  return (
    <Panel title="Edits from Claude" actions={<button className={quiet} disabled={action.busy} onClick={() => void load()}>Load edits from Claude</button>}>
      <p className="text-sm text-slate-400">Reads aureum-edits-from-claude.json from your Downloads folder and shows every change first: categories, transactions, set-asides, rules, expected payments and budgets. Nothing changes until you apply, and then all of it changes together.</p>
      {preview && (
        <div className="mt-3 space-y-3 text-sm">
          {preview.categories.length > 0 && <ul>{preview.categories.map(c => <li key={c.path}>{c.added ? "Add category" : "Category"} {c.path}{c.tier && <> as {tier(c.tier)}</>}</li>)}</ul>}
          {preview.transactions.length > 0 && (
            <div className="overflow-x-auto"><table className="w-full">
              <thead><tr><th>Date</th><th>Description</th><th className="text-right">Amount</th><th>From</th><th>To</th><th>Note</th></tr></thead>
              <tbody>{preview.transactions.map(t => (
                <tr key={t.id}><td className="whitespace-nowrap">{t.date}</td><td>{t.description}</td><td className="text-right"><Money value={t.amount} /></td>
                  <td className="text-slate-400">{t.from_category ?? "Uncategorized"}</td><td>{t.to_category}{t.big_ticket !== null && <> ({t.big_ticket ? "Decum" : "everyday"})</>}</td><td>{t.note ?? ""}</td></tr>
              ))}</tbody>
            </table></div>
          )}
          {preview.set_asides.length > 0 && <ul>{preview.set_asides.map(s => <li key={s.name}>Set aside <Money value={s.amount} /> a month for {s.name} ({s.category}) from {s.start_month}{s.end_month && <> to {s.end_month}</>}</li>)}</ul>}
          <RuleIncomeBudgetTables preview={preview} />
          {preview.problems.length > 0 && <div role="alert" className="text-rose-300"><p>These can't be made, so nothing will be applied:</p><ul className="list-disc pl-5">{preview.problems.map(p => <li key={p}>{p}</li>)}</ul></div>}
          <div className="flex gap-2">
            <button className={button} disabled={action.busy || preview.problems.length > 0 || editsCount(preview) === 0} onClick={() => void apply()}>Apply these edits</button>
            <button className={quiet} onClick={() => setPreview(null)}>Cancel</button>
          </div>
        </div>
      )}
      {done && <p role="status" className="mt-2 text-emerald-300">{done}</p>}
      <ErrorText>{action.error}</ErrorText>
    </Panel>
  );
}

/** Puts a payment in one of its year's Decum projects, or takes it out. */
function DecumProjectEditor({ row, onDone }: { row: TransactionRow; onDone: () => void }) {
  const year = Number(row.date.slice(0, 4));
  const projects = useData(() => api.decumProjects(year), [year]);
  const action = useAction();
  const choose = async (v: string) => {
    const ok = await action.run(() => v === "" ? api.setTransactionBigTicket(row.id, null) : api.setTransactionDecumProject(row.id, Number(v)));
    if (ok !== undefined) onDone();
  };
  return (
    <div className="mt-1 flex flex-wrap items-center gap-2">
      {projects.data && projects.data.length === 0 ? <span className="text-xs text-slate-400">No Decum projects for {year} yet. Add one on Budgets &gt; Two budgets.</span> : (
        <select aria-label="Decum project" className={`${input} py-1`} disabled={action.busy || !projects.data} value={row.decum_project_id ?? ""} onChange={e => void choose(e.target.value)}>
          <option value="">Not in a Decum project</option>
          {(projects.data ?? []).map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
        </select>
      )}
      <button type="button" className={rowAction} onClick={onDone}>Done</button>
      {row.category_id === null && row.splits.length === 0 && <span className="text-xs text-amber-200">Give it an expense category too; a project only counts categorized spending.</span>}
      <ErrorText>{projects.error || action.error}</ErrorText>
    </div>
  );
}

const rowAction = "rounded px-1.5 py-0.5 text-xs text-slate-300 hover:bg-slate-800 hover:text-slate-100";

export function Transactions() {
  const handoff = useFeature("claude_handoff");
  const [filter, setFilter] = useState<TransactionFilter>({ limit: PAGE, offset: 0 });
  const [search, setSearch] = useState("");
  const [saved, setSaved] = useState("");
  const [splitting, setSplitting] = useState<number | null>(null);
  const [assigning, setAssigning] = useState<number | null>(null);
  const [editingNote, setEditingNote] = useState<{ id: number; text: string } | null>(null);
  const [adding, setAdding] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState<number | null>(null);
  const lookups = useData(async () => {
    const [accounts, categories, rules] = await Promise.all([api.accounts(), api.categories(), api.rules()]);
    return { accounts, categories, rules };
  }, []);
  const page = useData(() => api.transactions(filter), [filter]);
  const action = useAction();

  const categories = lookups.data?.categories ?? [];
  const accounts = lookups.data?.accounts ?? [];
  const set = (patch: TransactionFilter) => setFilter({ ...filter, ...patch, offset: 0 });

  const total = page.data?.total ?? 0;
  const pager = (
    <div className="flex items-center gap-2">
              <button className={quiet} disabled={(filter.offset ?? 0) === 0} onClick={() => setFilter({ ...filter, offset: Math.max(0, (filter.offset ?? 0) - PAGE) })}>Newer</button>
              <span className="text-sm text-slate-400">
                {total === 0 ? "No matches" : `${(filter.offset ?? 0) + 1}–${Math.min(total, (filter.offset ?? 0) + PAGE)} of ${total}`}
              </span>
              <button className={quiet} disabled={(filter.offset ?? 0) + PAGE >= total} onClick={() => setFilter({ ...filter, offset: (filter.offset ?? 0) + PAGE })}>Older</button>
            </div>
  );

  async function update(id: number, change: Parameters<typeof api.updateTransaction>[1]) {
    await action.run(() => api.updateTransaction(id, change));
    await page.reload();
  }

  return (
    <Page title="Transactions" actions={<button className={button} onClick={() => setAdding(true)} disabled={accounts.length === 0}>Add transaction</button>}>
      {adding && <NewTransactionForm accounts={accounts} categories={categories} onDone={() => { setAdding(false); void page.reload(); }} />}
      <Panel>
        <form className="flex flex-wrap items-end gap-3" onSubmit={e => { e.preventDefault(); set({ search: search || undefined }); }}>
          <Field label="Search">
            <input className={input} value={search} placeholder="Description, merchant or note" onChange={e => setSearch(e.target.value)} />
          </Field>
          <Field label="Account">
            <select className={input} value={filter.account_id ?? ""} onChange={e => set({ account_id: e.target.value ? Number(e.target.value) : undefined })}>
              <option value="">All accounts</option>
              {accounts.map(a => <option key={a.id} value={a.id}>{a.name}</option>)}
            </select>
          </Field>
          <Field label="Category">
            <select className={input} value={filter.uncategorized ? "none" : filter.category_id ?? ""}
              onChange={e => set(e.target.value === "none" ? { uncategorized: true, category_id: undefined }
                : { uncategorized: false, category_id: e.target.value ? Number(e.target.value) : undefined })}>
              <option value="">All categories</option>
              <option value="none">Uncategorized only</option>
              {categories.map(c => <option key={c.id} value={c.id}>{c.path}</option>)}
            </select>
          </Field>
          <button className={button}>Search</button>
          <details className="w-full" open={!!(filter.min_amount || filter.categorized_by || filter.from || filter.to)}>
            <summary className="cursor-pointer text-sm text-accent-text">More filters</summary>
            <div className="mt-2 flex flex-wrap items-end gap-3">
              <Field label="Amount at least" hint="In or out">
            <input className={`${input} w-28`} inputMode="decimal" placeholder="$0" defaultValue={filter.min_amount ?? ""}
              onBlur={e => set({ min_amount: parseUsd(e.target.value)?.replace(/^-/, "") || undefined })} />
              </Field>
              <Field label="Categorized by">
            <select className={input} value={filter.categorized_by ?? ""} onChange={e => set({ categorized_by: e.target.value || undefined })}>
              <option value="">Anyone</option>
              <option value="suggester">AI suggestions</option>
              <option value="merchants">Aureum's merchant list</option>
              <option value="rule">Rules</option>
              <option value="amazon">Amazon orders</option>
              <option value="transfer">Transfer matching</option>
              <option value="user">You, one at a time</option>
              <option value="group">You, by merchant on Review</option>
            </select>
              </Field>
              <Field label="From"><input type="date" className={input} value={filter.from ?? ""} onChange={e => set({ from: e.target.value || undefined })} /></Field>
              <Field label="To"><input type="date" className={input} value={filter.to ?? ""} onChange={e => set({ to: e.target.value || undefined })} /></Field>
            </div>
          </details>
          {handoff && <button type="button" className={quiet} disabled={action.busy} title="Writes the rows matching these filters (up to 5,000) to your Downloads folder"
            onClick={async () => { const path = await action.run(() => api.saveTransactionsCopy({ ...filter, search: search || undefined })); if (path) setSaved(path); }}>
            Save these rows for Claude
          </button>}
        </form>
        {saved && <p className="mt-2 text-xs text-emerald-300">Saved to {saved}</p>}
      </Panel>
      {handoff && <ClaudeEdits onApplied={() => { void page.reload(); void lookups.reload(); }} />}
      <ErrorText>{page.error || action.error || lookups.error}</ErrorText>
      <Loading when={page.loading && !page.data} />
      {page.data && (
        <Panel>
          <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
            <p className="text-sm text-slate-400">
              {page.data.total.toLocaleString()} transactions, totalling {formatUsd(page.data.sum)}.
            </p>
            {pager}
          </div>
          <div className="overflow-x-auto">
            <table className="w-full text-sm">
              <thead><tr><th>Date</th><th>Description</th><th>Account</th><th>Category</th><th className="text-right">Amount</th><th></th></tr></thead>
              <tbody>
                {page.data.rows.map(row => (
                  <tr key={row.id} className="align-top">
                    <td className="whitespace-nowrap">{row.date}{row.pending && <span className="ml-1 text-xs text-amber-200">pending</span>}{row.budget_date && <div className="text-xs text-slate-400" title="A rule counts this payment toward this month in budgets">counts in {new Date(row.budget_date + "T00:00:00").toLocaleString(undefined, { month: "short", year: "numeric" })}</div>}</td>
                    <td>
                      <div>{row.merchant ?? row.description}</div>
                      {row.merchant && <div className="text-xs text-slate-400">{row.description}</div>}
                      {editingNote?.id === row.id ? (
                        <form className="mt-1 flex gap-1" onSubmit={e => { e.preventDefault(); void update(row.id, { note: editingNote.text }); setEditingNote(null); }}>
                          <input aria-label="Note" className={`${input} py-1`} value={editingNote.text} autoFocus onChange={e => setEditingNote({ id: row.id, text: e.target.value })} />
                          <button className={quiet}>Save</button>
                        </form>
                      ) : row.note && <div className="text-xs text-accent-text">{row.note}</div>}
                      {row.decum_project && <div className="text-xs text-sky-200">Decum project: {row.decum_project}</div>}
                      {assigning === row.id && <DecumProjectEditor row={row} onDone={() => { setAssigning(null); void page.reload(); }} />}
                      {splitting === row.id && <SplitEditor row={row} categories={categories} onDone={() => { setSplitting(null); void page.reload(); }} />}
                    </td>
                    <td className="text-slate-300">{row.account_name}</td>
                    <td>
                      {row.splits.length > 0 ? (
                        <div className="text-xs">
                          {row.splits.map((s, i) => <div key={i}>{categories.find(c => c.id === s.category_id)?.path ?? "Uncategorized"}: {formatUsd(s.amount)}</div>)}
                        </div>
                      ) : (
                        <CategorySelect label={`Category for ${row.description}`} categories={categories} value={row.category_id}
                          onChange={id => update(row.id, id === null ? { clear_category: true } : { category_id: id })} />
                      )}
                      {row.category_by === "rule" && <div className="text-xs text-slate-500">{ruleLabel(row.rule_id, lookups.data?.rules)}</div>}
                      {row.category_by === "transfer" && <div className="text-xs text-slate-500">matched as a transfer</div>}
                      {row.category_by === "group" && <div className="text-xs text-slate-500">picked on the Review page</div>}
                      {row.category_by === "merchants" && <div className="text-xs text-slate-500">from Aureum's merchant list</div>}
                      {row.income_stream && <div className="text-xs text-emerald-300">expected income: {row.income_stream}</div>}
                      {row.category_by === "suggester" && <div className="text-xs text-slate-500">suggested by AI{row.confidence !== null ? ` (${row.confidence}% sure)` : ""}; change it if it's wrong</div>}
                    </td>
                    <td className="text-right"><Money value={row.amount} signed /></td>
                    <td className="whitespace-nowrap">
                      <button type="button" className={rowAction} onClick={() => setEditingNote({ id: row.id, text: row.note ?? "" })}>Note</button>
                      <button type="button" className={rowAction} onClick={() => setSplitting(row.id)}>Split</button>{" "}
                      <button type="button" className="text-xs text-slate-300 underline" onClick={() => setAssigning(row.id)}>Decum</button>
                      {confirmDelete === row.id ? (
                        <button type="button" className="rounded px-1.5 py-0.5 text-xs font-medium text-rose-200 ring-1 ring-rose-400/60 hover:bg-rose-950"
                          onClick={() => { setConfirmDelete(null); void action.run(() => api.deleteTransaction(row.id)).then(() => page.reload()); }}>Really delete?</button>
                      ) : (
                        <button type="button" className={`${rowAction} hover:text-rose-200`} onClick={() => setConfirmDelete(row.id)}>Delete</button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <div className="mt-3 flex justify-end">{pager}</div>
        </Panel>
      )}
    </Page>
  );
}
