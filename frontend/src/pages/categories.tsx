import { useRef, useState } from "react";
import { api } from "../api";
import type { Category, HealthProposal, Rule } from "../api";
import { formatUsd } from "../money";
import { ErrorText, Field, Money, Panel, Page, Tabs, button, input, quiet, useAction, useData } from "../ui";
import { CategorySelect } from "./transactions";
import { RULE_FIELDS } from "../rule-label";

const FIELDS = RULE_FIELDS;

function CategoryList({ categories, reload }: { categories: Category[]; reload: () => void }) {
  const action = useAction();
  const [renaming, setRenaming] = useState<{ id: number; name: string } | null>(null);
  const [draft, setDraft] = useState({ name: "", parent: "" as string, kind: "expense" });
  const top = categories.filter(c => c.parent_id === null);

  return (
    <Panel title="Categories">
      <p className="mb-3 text-sm text-slate-400">Income and spending categories feed the reports and budgets. Transfer categories are left out of both, so use them for card payments and moves between your own accounts.</p>
      {(["income", "expense", "transfer"] as const).map(kind => (
        <div key={kind} className="mb-4">
          <h3 className="font-medium capitalize">{kind === "expense" ? "Spending" : kind === "income" ? "Income" : "Transfers"}</h3>
          <ul className="mt-1 text-sm">
            {top.filter(c => c.kind === kind).map(parent => (
              <li key={parent.id} className="py-1">
                <CategoryItem c={parent} renaming={renaming} setRenaming={setRenaming} action={action} reload={reload} />
                <ul className="ml-6">
                  {categories.filter(c => c.parent_id === parent.id).map(child => (
                    <li key={child.id}><CategoryItem c={child} renaming={renaming} setRenaming={setRenaming} action={action} reload={reload} /></li>
                  ))}
                </ul>
              </li>
            ))}
          </ul>
        </div>
      ))}
      <div className="flex flex-wrap items-end gap-2 border-t border-slate-700 pt-3">
        <Field label="New category"><input className={input} value={draft.name} onChange={e => setDraft({ ...draft, name: e.target.value })} /></Field>
        <Field label="Inside">
          <select className={input} value={draft.parent} onChange={e => setDraft({ ...draft, parent: e.target.value })}>
            <option value="">(top level)</option>
            {top.map(c => <option key={c.id} value={c.id}>{c.name}</option>)}
          </select>
        </Field>
        {draft.parent === "" && (
          <Field label="Kind">
            <select className={input} value={draft.kind} onChange={e => setDraft({ ...draft, kind: e.target.value })}>
              <option value="expense">Spending</option><option value="income">Income</option><option value="transfer">Transfer</option>
            </select>
          </Field>
        )}
        <button className={button} disabled={!draft.name.trim() || action.busy} onClick={async () => {
          await action.run(() => api.addCategory(draft.name, draft.parent ? Number(draft.parent) : null, draft.kind));
          setDraft({ ...draft, name: "" });
          reload();
        }}>Add</button>
      </div>
      <ErrorText>{action.error}</ErrorText>
    </Panel>
  );
}

function CategoryItem({ c, renaming, setRenaming, action, reload }: {
  c: Category; renaming: { id: number; name: string } | null; setRenaming: (r: { id: number; name: string } | null) => void;
  action: ReturnType<typeof useAction>; reload: () => void;
}) {
  if (renaming?.id === c.id) {
    return (
      <form className="inline-flex gap-1" onSubmit={async e => { e.preventDefault(); await action.run(() => api.renameCategory(c.id, renaming.name)); setRenaming(null); reload(); }}>
        <input aria-label="Category name" className={`${input} py-0.5`} autoFocus value={renaming.name} onChange={e => setRenaming({ id: c.id, name: e.target.value })} />
        <button className={quiet}>Save</button>
      </form>
    );
  }
  return (
    <span className="group">
      {c.name}
      <button type="button" className="ml-2 text-xs text-slate-400 underline" onClick={() => setRenaming({ id: c.id, name: c.name })}>Rename</button>
      <button type="button" className="ml-2 text-xs text-rose-300 underline" onClick={async () => { await action.run(() => api.deleteCategory(c.id)); reload(); }}>Delete</button>
    </span>
  );
}

function Rules({ categories, accounts }: { categories: Category[]; accounts: { id: number; name: string }[] }) {
  const rules = useData(() => api.rules(), []);
  const action = useAction();
  const empty: Rule = { id: 0, priority: 100, field: "description", pattern: "", account_id: null, category_id: null, merchant: null, month_day: null };
  const [draft, setDraft] = useState<Rule>(empty);
  const [preview, setPreview] = useState<Awaited<ReturnType<typeof api.runRules>> | null>(null);
  const categoryName = (id: number | null) => categories.find(c => c.id === id)?.path ?? "—";
  const [search, setSearch] = useState("");
  const form = useRef<HTMLDivElement>(null);
  const words = search.toLowerCase().split(/\s+/).filter(Boolean);
  const all = rules.data ?? [];
  const shown = all.filter(r => {
    const text = [r.pattern, r.merchant ?? "", categoryName(r.category_id), accounts.find(a => a.id === r.account_id)?.name ?? ""].join(" ").toLowerCase();
    return words.every(w => text.includes(w));
  });

  return (
    <Panel title="Rules" actions={
      <>
        <button className={quiet} disabled={action.busy} onClick={async () => setPreview((await action.run(() => api.runRules(false))) ?? null)}>Preview on existing transactions</button>
        {preview && preview.matches.length > 0 && (
          <button className={button} disabled={action.busy} onClick={async () => { await action.run(() => api.runRules(true)); setPreview(null); }}>Apply {preview.matches.length} changes</button>
        )}
      </>
    }>
      <p className="mb-3 text-sm text-slate-400">Rules run in priority order on every import; the first match wins. They never change a category you chose yourself.</p>
      <div className="mb-3 flex flex-wrap items-end gap-3">
        <Field label="Find rules" hint="Matches the text a rule looks for, its merchant, category or account">
          <input type="search" aria-label="Find rules" className={`${input} w-72`} placeholder="e.g. ffx or property tax" value={search} onChange={e => setSearch(e.target.value)} />
        </Field>
        {words.length > 0 && <span className="pb-2 text-sm text-slate-400">Showing {shown.length} of {all.length} rules</span>}
      </div>
      <table className="text-sm">
        <thead><tr><th>Priority</th><th>When</th><th>Contains</th><th>Account</th><th>Category</th><th>Merchant</th><th>Counts toward</th><th></th></tr></thead>
        <tbody>
          {shown.map(r => (
            <tr key={r.id}>
              <td>{r.priority}</td><td>{FIELDS.find(([f]) => f === r.field)?.[1]}</td><td>{r.pattern}</td>
              <td>{accounts.find(a => a.id === r.account_id)?.name ?? "Any"}</td><td>{categoryName(r.category_id)}</td><td>{r.merchant ?? "—"}</td>
              <td>{r.month_day ? `month nearest day ${r.month_day}` : "—"}</td>
              <td className="whitespace-nowrap">
                <button type="button" className="text-xs underline" onClick={() => { setDraft(r); form.current?.scrollIntoView({ behavior: "smooth", block: "center" }); }}>Edit</button>{" "}
                <button type="button" className="text-xs text-rose-300 underline" onClick={async () => { await action.run(() => api.deleteRule(r.id)); await rules.reload(); }}>Delete</button>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      <div ref={form} className="mt-3 flex flex-wrap items-end gap-2 border-t border-slate-700 pt-3">
        <Field label="Priority"><input type="number" className={`${input} w-20`} value={draft.priority} onChange={e => setDraft({ ...draft, priority: Number(e.target.value) })} /></Field>
        <Field label="When">
          <select className={input} value={draft.field} onChange={e => setDraft({ ...draft, field: e.target.value as Rule["field"] })}>
            {FIELDS.map(([f, l]) => <option key={f} value={f}>{l}</option>)}
          </select>
        </Field>
        <Field label="Contains"><input className={input} value={draft.pattern} onChange={e => setDraft({ ...draft, pattern: e.target.value })} /></Field>
        <Field label="Account">
          <select className={input} value={draft.account_id ?? ""} onChange={e => setDraft({ ...draft, account_id: e.target.value ? Number(e.target.value) : null })}>
            <option value="">Any</option>
            {accounts.map(a => <option key={a.id} value={a.id}>{a.name}</option>)}
          </select>
        </Field>
        <Field label="Set category"><CategorySelect label="Rule category" categories={categories} value={draft.category_id} onChange={id => setDraft({ ...draft, category_id: id })} /></Field>
        <Field label="Set merchant name"><input className={input} value={draft.merchant ?? ""} onChange={e => setDraft({ ...draft, merchant: e.target.value || null })} /></Field>
        <Field label="Counts toward the month nearest day" hint="For payments the bank posts a few days early or late">
          <input type="number" min={1} max={31} aria-label="Budget day" className={`${input} w-20`} value={draft.month_day ?? ""} onChange={e => setDraft({ ...draft, month_day: e.target.value ? Number(e.target.value) : null })} />
        </Field>
        <button className={button} disabled={action.busy || !draft.pattern.trim()} onClick={async () => {
          const id = await action.run(() => api.saveRule(draft));
          if (id !== undefined) { setDraft(empty); await rules.reload(); }
        }}>{draft.id ? "Save rule" : "Add rule"}</button>
        {draft.id !== 0 && <button className={quiet} onClick={() => setDraft(empty)}>Cancel</button>}
      </div>
      {preview && (
        <div className="mt-3">
          <h3 className="font-medium">{preview.matches.length === 0 ? "No transactions would change." : `${preview.matches.length} transactions would change`}</h3>
          <ul className="mt-1 max-h-64 overflow-y-auto text-sm">
            {preview.matches.slice(0, 200).map(m => <li key={m.transaction_id}>{m.date} · {m.description} → {categoryName(m.category_id)}{m.merchant ? ` · ${m.merchant}` : ""}</li>)}
          </ul>
        </div>
      )}
      <ErrorText>{action.error || rules.error}</ErrorText>
    </Panel>
  );
}

const ACCEPT: Record<HealthProposal["kind"], string> = {
  split: "Move to a new category", merge: "Merge", remove: "Remove", rule: "Change the rule", budget: "Set this month's budget",
};

/** One health proposal: what it would do, with Accept and Not now. */
function Proposal({ p, onDone }: { p: HealthProposal; onDone: (message: string) => void }) {
  const action = useAction();
  const [merchant, setMerchant] = useState(0);
  const [name, setName] = useState("");
  const picked = p.merchants[merchant];
  const what = p.kind === "merge" ? `Move its transactions, budgets and rules into ${p.target} and delete ${p.category}.`
    : p.kind === "remove" ? `Delete ${p.category}; it has never been used.`
    : p.kind === "rule" ? `Have the rule pick ${p.target}, and move what it placed in ${p.category} there.`
    : p.kind === "budget" ? <>Set this month's budget to <Money value={p.amount} />.</>
    : "Give one merchant its own category, with a rule so new charges go there too.";
  async function accept() {
    const choice = p.kind === "split" ? { field: picked?.field, key: picked?.key, name } : {};
    const n = await action.run(() => api.acceptHealthProposal(p.key, choice));
    if (n !== undefined) onDone(p.kind === "budget" ? `Budget for ${p.category} updated.` : `Done; ${n} transactions moved. Their old category is kept with each one.`);
  }
  return (
    <li className="border-b border-[var(--cnd-line)] py-3 last:border-b-0">
      <div className="flex flex-wrap items-start justify-between gap-x-6 gap-y-2">
      <div className="min-w-72 max-w-3xl flex-1">
      <div className="font-medium">{p.category}</div>
      <p className="text-sm text-slate-300">{p.reason}</p>
      <p className="text-sm text-slate-400">{what}</p>
      </div>
      {p.kind === "split" && (
        <div className="order-last flex basis-full flex-wrap items-end gap-2 text-sm">
          <label>Merchant <select className={input} value={merchant} onChange={e => setMerchant(Number(e.target.value))}>
            {p.merchants.map((m, i) => <option key={m.key} value={i}>{m.key} ({m.count} {m.count === 1 ? "charge" : "charges"}, {formatUsd(m.total)})</option>)}
          </select></label>
          <label>New category name <input className={input} value={name} onChange={e => setName(e.target.value)} /></label>
        </div>
      )}
      <div className="flex shrink-0 gap-2 text-sm">
        <button className={`${button} py-1.5`} disabled={action.busy || (p.kind === "split" && !name.trim())} onClick={() => void accept()}>{ACCEPT[p.kind]}</button>
        <button className={`${quiet} py-1.5`} disabled={action.busy} onClick={async () => {
          if (await action.run(() => api.dismissHealthProposal(p.key)) !== undefined) onDone("");
        }}>Not now</button>
      </div>
      </div>
      <ErrorText>{action.error}</ErrorText>
    </li>
  );
}

function Health({ reload }: { reload: () => void }) {
  const data = useData(() => api.categoryHealth(), []);
  const [note, setNote] = useState("");
  const [all, setAll] = useState(false);
  const shown = all ? data.data ?? [] : (data.data ?? []).slice(0, 6);
  return (
    <Panel title="Category health">
      <p className="text-sm text-slate-400">Suggestions from the last 12 months of spending: categories too broad or too small, rules you keep correcting, and budgets that are always well off. Nothing changes until you accept it; "Not now" hides a suggestion for six months.</p>
      {note && <p className="mt-2 text-sm text-emerald-300">{note}</p>}
      <ErrorText>{data.error}</ErrorText>
      {data.data && (data.data.length === 0
        ? <p className="mt-2 text-sm">Your categories look healthy.</p>
        : <>
          <ul className="mt-2">{shown.map(p => <Proposal key={p.key} p={p} onDone={message => { setNote(message); void data.reload(); reload(); }} />)}</ul>
          {data.data.length > shown.length && <button type="button" className={`${quiet} mt-2`} onClick={() => setAll(true)}>Show {data.data.length - shown.length} more</button>}
        </>)}
    </Panel>
  );
}

export function Categories() {
  const data = useData(async () => {
    const [categories, accounts] = await Promise.all([api.categories(), api.accounts()]);
    return { categories, accounts };
  }, []);
  return (
    <Page title="Categories and rules">
      <ErrorText>{data.error}</ErrorText>
      {data.data && (
        <Tabs id="categories" tabs={[
          { key: "rules", label: "Rules", content: <Rules categories={data.data.categories} accounts={data.data.accounts} /> },
          { key: "categories", label: "Categories", content: <CategoryList categories={data.data.categories} reload={() => void data.reload()} /> },
          { key: "health", label: "Health", content: <Health reload={() => void data.reload()} /> },
        ]} />
      )}
    </Page>
  );
}
