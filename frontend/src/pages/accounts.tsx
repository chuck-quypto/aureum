import { useState } from "react";
import { api } from "../api";
import type { Account, AccountMergeReview, MergeTransaction } from "../api";
import { formatUsd, parseUsd, today } from "../money";
import { ErrorText, Field, Loading, Money, Page, Panel, button, danger, input, quiet, useAction, useData } from "../ui";

export const KINDS: [string, string][] = [
  ["checking", "Checking"], ["savings", "Savings"], ["credit_card", "Credit card"], ["brokerage", "Brokerage"],
  ["retirement", "Retirement (401k, IRA, HSA)"], ["loan", "Loan or mortgage"], ["property", "Property"], ["cash", "Cash"],
  ["income_stream", "Income stream (deferred comp, pension)"], ["other", "Other"],
];
export const TAX: [string, string][] = [["taxable", "Taxable"], ["traditional", "Traditional (pre-tax)"], ["roth", "Roth"], ["hsa", "HSA"]];
const kindLabel = (k: string) => KINDS.find(([v]) => v === k)?.[1] ?? k;

const postingState = (row: MergeTransaction) => row.pending ? "Pending" : "Posted";

function MergeReview({ from, into, review, onDone, onCancel }: {
  from: Account; into: Account; review: AccountMergeReview; onDone: () => void; onCancel: () => void;
}) {
  const { rows, conflicts, generation } = review;
  const sourceCollision = rows.some(row => row.conflicting_source_id !== undefined);
  const blocked = sourceCollision || conflicts.length > 0;
  const [choices, setChoices] = useState<Record<number, number | null | undefined>>({});
  const [editing, setEditing] = useState<number | null>(null);
  const action = useAction();
  const paired = new Set(Object.values(choices));
  return (
    <div className="space-y-2">
      <h3 className="font-medium">Merge {from.name} into {into.name}</h3>
      {rows.length > 0 ? (
        <>
          <p className="text-sm text-slate-300">{sourceCollision
            ? "Both payments stay in their own accounts until you resolve the source ID conflict."
            : "Review each transaction. Keep it or choose the matching copy from the other feed. A posted copy keeps its source identity when paired with a pending copy."}</p>
          <div className="overflow-x-auto">
            <table className="text-sm">
              <thead><tr><th>Date</th><th>Account and source</th><th>Transaction</th><th>Amount</th><th>Status</th><th>Decision</th></tr></thead>
              <tbody>
                {rows.map(row => (
                  <tr key={row.id}>
                    <td>{row.date}</td>
                    <td>{row.account_id === from.id ? from.name : into.name} · {row.source}</td>
                    <td>
                      #{row.id} {row.description}
                      {row.conflicting_source_id !== undefined && <p className="text-xs text-amber-300">Shared source ID {row.conflicting_source_id}</p>}
                      {row.merchant && <p className="text-xs text-slate-400">{row.merchant}</p>}
                      {row.note && <p className="text-xs text-slate-400">{row.note}</p>}
                      {row.annotated && <p className="text-xs text-amber-300">{row.split ? "Split transaction" : row.owner_category ? "Owner category" : "Has annotations"}</p>}
                    </td>
                    <td><Money value={row.amount} /></td>
                    <td>{postingState(row)}</td>
                    <td>
                      {editing === row.id ? (
                          <select className={input} aria-label={`Decision for transaction #${row.id}`} autoFocus disabled={action.busy || blocked}
                          value={choices[row.id] === null ? "keep" : choices[row.id] ?? ""}
                          onChange={e => {
                            const value = e.target.value;
                            setChoices({ ...choices, [row.id]: value === "keep" ? null : value ? Number(value) : undefined });
                          }}>
                          <option value="">Choose…</option>
                          <option value="keep">Keep this transaction</option>
                          {!paired.has(row.id) && rows.filter(other => other.source !== row.source &&
                            (other.account_id !== row.account_id || other.same_source_match !== null || row.same_source_match !== null) &&
                            (other.id === choices[row.id] || (choices[other.id] == null && !paired.has(other.id)))).map(other =>
                            <option key={other.id} value={other.id}>Match #{other.id} · {other.date} · {formatUsd(other.amount)} · {other.description} ({other.source}, {postingState(other)})</option>
                          )}
                        </select>
                      ) : (
                        <button className={quiet} aria-label={`Review transaction #${row.id}`} disabled={action.busy || blocked} onClick={() => setEditing(row.id)}>
                          {choices[row.id] === undefined ? "Choose…" : choices[row.id] === null ? "Keep" : `Match #${choices[row.id]}`}
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      ) : conflicts.length === 0 && <p className="text-sm text-slate-300">The feeds have no overlapping transactions to review.</p>}
      {conflicts.map(conflict => <ErrorText key={conflict}>{conflict}</ErrorText>)}
      <div className="flex gap-2">
        <button className={button} disabled={action.busy || blocked || rows.some(row => choices[row.id] === undefined)} onClick={async () => {
          const merged = await action.run(async () => {
            await api.mergeAccountsReviewed(from.id, into.id, generation, rows.map(row => [row.id, choices[row.id] ?? null]));
            return true;
          });
          if (merged) onDone();
        }}>Merge accounts</button>
        <button className={quiet} disabled={action.busy} onClick={onCancel}>{sourceCollision ? "Keep accounts separate" : "Cancel merge"}</button>
      </div>
      <ErrorText>{action.error}</ErrorText>
    </div>
  );
}

function AccountEditor({ account, accounts, onDone }: { account: Account; accounts: Account[]; onDone: () => void }) {
  const [form, setForm] = useState({ name: account.name, kind: account.kind, institution: account.institution ?? "", tax_treatment: account.tax_treatment });
  const [balance, setBalance] = useState({ as_of: today(), amount: "" });
  const [mergeInto, setMergeInto] = useState<number | "">("");
  const [mergeReview, setMergeReview] = useState<AccountMergeReview | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const history = useData(() => api.balances(account.id), [account.id]);
  const action = useAction();
  const liability = account.kind === "credit_card" || account.kind === "loan";
  const destination = accounts.find(a => a.id === mergeInto);

  return (
    <div className="mt-3 space-y-4 rounded-lg border border-slate-700 p-4">
      <div className="grid gap-3 sm:grid-cols-4">
        <Field label="Name"><input className={input} value={form.name} onChange={e => setForm({ ...form, name: e.target.value })} /></Field>
        <Field label="Kind">
          <select className={input} value={form.kind} onChange={e => setForm({ ...form, kind: e.target.value })}>
            {KINDS.map(([v, l]) => <option key={v} value={v}>{l}</option>)}
          </select>
        </Field>
        <Field label="Institution"><input className={input} value={form.institution} onChange={e => setForm({ ...form, institution: e.target.value })} /></Field>
        <Field label="Tax treatment" hint="Used by retirement and tax planning">
          <select className={input} value={form.tax_treatment} onChange={e => setForm({ ...form, tax_treatment: e.target.value })}>
            {TAX.map(([v, l]) => <option key={v} value={v}>{l}</option>)}
          </select>
        </Field>
      </div>
      <div className="flex flex-wrap gap-2">
        <button className={button} disabled={action.busy} onClick={async () => { await action.run(() => api.updateAccount(account.id, form)); onDone(); }}>Save</button>
        <button className={quiet} disabled={action.busy} onClick={async () => { await action.run(() => api.updateAccount(account.id, { archived: !account.archived })); onDone(); }}>
          {account.archived ? "Unarchive" : "Archive (hide from totals)"}
        </button>
      </div>

      <div>
        <h3 className="font-medium">Balances</h3>
        <p className="text-xs text-slate-400">
          {liability ? "Enter what you owe as a negative number, e.g. -1250.00. " : ""}
          One balance is enough for bank accounts: history is worked out from the transactions.
        </p>
        <div className="mt-2 flex flex-wrap items-end gap-2">
          <Field label="As of"><input type="date" className={input} value={balance.as_of} onChange={e => setBalance({ ...balance, as_of: e.target.value })} /></Field>
          <Field label="Balance"><input className={input} value={balance.amount} onChange={e => setBalance({ ...balance, amount: e.target.value })} /></Field>
          <button className={button} disabled={action.busy} onClick={async () => {
            const amount = parseUsd(balance.amount);
            if (!amount) { action.setError("Enter a balance such as 1234.56."); return; }
            await action.run(() => api.setBalance(account.id, balance.as_of, amount));
            setBalance({ ...balance, amount: "" });
            await history.reload();
            onDone();
          }}>Record balance</button>
        </div>
        {history.data && history.data.length > 0 && (
          <table className="mt-2 text-sm">
            <tbody>
              {history.data.slice(0, 12).map(b => (
                <tr key={b.as_of}>
                  <td>{b.as_of}</td><td className="text-right"><Money value={b.balance} /></td><td className="text-slate-400">{b.source}</td>
                  <td><button type="button" className="text-xs text-rose-300 underline" onClick={async () => { await action.run(() => api.deleteBalance(account.id, b.as_of)); await history.reload(); onDone(); }}>Remove</button></td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>

      <div className="flex flex-wrap items-end gap-2">
        <Field label="Merge into another account" hint="For one real account fed by two sources. Transactions, balances and holdings move over.">
          <select className={input} value={mergeInto} disabled={action.busy} onChange={e => {
            setMergeInto(e.target.value ? Number(e.target.value) : "");
            setMergeReview(null);
          }}>
            <option value="">Choose…</option>
            {accounts.filter(a => a.id !== account.id).map(a => <option key={a.id} value={a.id}>{a.name}</option>)}
          </select>
        </Field>
        <button className={quiet} disabled={!destination || action.busy} onClick={async () => {
          if (!destination) return;
          setMergeReview(null);
          const review = await action.run(() => api.mergeAccountOverlaps(account.id, destination.id));
          if (review) setMergeReview(review);
        }}>Review merge</button>
        {confirmDelete ? (
          <button className={danger} onClick={async () => { await action.run(() => api.deleteAccount(account.id)); onDone(); }}>
            Delete {account.name} and its {account.transaction_count} transactions
          </button>
        ) : (
          <button className={danger} onClick={() => setConfirmDelete(true)}>Delete account</button>
        )}
      </div>
      {destination && mergeReview && <MergeReview from={account} into={destination} review={mergeReview}
        onDone={onDone} onCancel={() => setMergeReview(null)} />}
      <ErrorText>{action.error || history.error}</ErrorText>
    </div>
  );
}

function NewAccountForm({ onDone }: { onDone: () => void }) {
  const [form, setForm] = useState({ name: "", kind: "retirement", institution: "", tax_treatment: "traditional" });
  const action = useAction();
  return (
    <Panel title="Add an account by hand" actions={<button className={quiet} onClick={onDone}>Close</button>}>
      <p className="mb-3 text-sm text-slate-300">For anything without a feed: a 401(k), HSA, pension, property or loan. Record its balance after adding it.</p>
      <div className="grid gap-3 sm:grid-cols-4">
        <Field label="Name"><input className={input} value={form.name} onChange={e => setForm({ ...form, name: e.target.value })} /></Field>
        <Field label="Kind">
          <select className={input} value={form.kind} onChange={e => setForm({ ...form, kind: e.target.value })}>
            {KINDS.map(([v, l]) => <option key={v} value={v}>{l}</option>)}
          </select>
        </Field>
        <Field label="Institution"><input className={input} value={form.institution} onChange={e => setForm({ ...form, institution: e.target.value })} /></Field>
        <Field label="Tax treatment">
          <select className={input} value={form.tax_treatment} onChange={e => setForm({ ...form, tax_treatment: e.target.value })}>
            {TAX.map(([v, l]) => <option key={v} value={v}>{l}</option>)}
          </select>
        </Field>
      </div>
      <button className={`${button} mt-3`} disabled={action.busy || !form.name.trim()} onClick={async () => {
        const id = await action.run(() => api.addAccount({ ...form, institution: form.institution || null }));
        if (id !== undefined) onDone();
      }}>Add account</button>
      <ErrorText>{action.error}</ErrorText>
    </Panel>
  );
}

export function Accounts() {
  const accounts = useData(() => api.accounts(), []);
  const [open, setOpen] = useState<number | null>(null);
  const [adding, setAdding] = useState(false);
  const list = accounts.data ?? [];
  const groups = KINDS.map(([kind, label]) => ({ kind, label, items: list.filter(a => a.kind === kind && !a.archived) })).filter(g => g.items.length > 0);
  const archived = list.filter(a => a.archived);

  const row = (a: Account) => (
    <li key={a.id} className="border-b border-[var(--cnd-line)] py-2 last:border-b-0">
      <button type="button" className="flex w-full flex-wrap items-baseline justify-between gap-2 text-left" aria-expanded={open === a.id}
        onClick={() => setOpen(open === a.id ? null : a.id)}>
        <span>
          <span className="font-medium">{a.name}</span>
          <span className="ml-2 text-xs text-slate-400">{[a.institution, a.tax_treatment !== "taxable" ? a.tax_treatment : null].filter(Boolean).join(" · ")}</span>
        </span>
        <span className="text-right">
          <Money value={a.balance} />
          <span className="ml-2 text-xs text-slate-400">
            {a.balance_as_of ? `as of ${a.balance_as_of}` : "no balance yet"} · {a.transaction_count.toLocaleString()} {a.transaction_count === 1 ? "transaction" : "transactions"}
            {a.first_date ? ` (${a.first_date} to ${a.last_date})` : ""}
          </span>
        </span>
      </button>
      {a.holdings_conflicts.length > 0 && (
        <p className="mt-1 text-sm text-amber-300">Conflicting holdings on {a.holdings_conflicts.join(", ")}. Check the balances and positions against the brokerage statement.</p>
      )}
      {open === a.id && <AccountEditor account={a} accounts={list} onDone={() => { void accounts.reload(); }} />}
    </li>
  );

  return (
    <Page title="Accounts" actions={<button className={button} onClick={() => setAdding(true)}>Add account</button>}>
      {adding && <NewAccountForm onDone={() => { setAdding(false); void accounts.reload(); }} />}
      <ErrorText>{accounts.error}</ErrorText>
      <Loading when={accounts.loading && !accounts.data} />
      {groups.length > 0 && (
        <Panel>
          <div className="space-y-5">
            {groups.map(g => (
              <section key={g.kind} aria-label={g.label}>
                <h2 className="border-b border-[var(--cnd-line-strong)] pb-1 text-sm font-semibold text-slate-300">{g.label}</h2>
                <ul>{g.items.map(row)}</ul>
              </section>
            ))}
            {archived.length > 0 && (
              <details>
                <summary className="cursor-pointer text-sm text-accent-text">Archived accounts ({archived.length})</summary>
                <ul className="mt-1">{archived.map(row)}</ul>
              </details>
            )}
          </div>
        </Panel>
      )}
      {accounts.data && list.length === 0 && <Panel><p>No accounts yet. Import data or add one by hand.</p></Panel>}
    </Page>
  );
}
