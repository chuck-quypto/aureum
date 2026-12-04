import { useFeature } from "../features";
import { useState } from "react";
import { api } from "../api";
import type { AmazonImport, Category, CheckedSuggestion, ReviewGroup, TransferMatch } from "../api";
import { zipTexts } from "../zip";
import { formatUsd } from "../money";
import { ErrorText, Loading, Money, Page, Panel, button, quiet, checkFileSize, readFile, useAction, useData } from "../ui";
import { CategorySelect } from "./transactions";

const SHOWN = 60;

/** Drafted rules to tick before they are added; categories can be changed. */
function SuggestionTable({ initial, categories, onDone, onCancel }: {
  initial: CheckedSuggestion[]; categories: Category[]; onDone: (message: string) => void; onCancel: () => void;
}) {
  const action = useAction();
  const [rows, setRows] = useState(initial);
  const [chosen, setChosen] = useState<Set<number>>(new Set(initial.flatMap((c, i) => (c.problem === null && c.matches > 0 ? [i] : []))));
  const toggle = (i: number, on: boolean) => { const next = new Set(chosen); if (on) next.add(i); else next.delete(i); setChosen(next); };

  async function add() {
    const picked = rows.filter((_, i) => chosen.has(i)).map(c => c.suggestion);
    const n = await action.run(() => api.addRuleSuggestions(picked));
    if (n !== undefined) onDone(`Added ${picked.length} rules; they categorized ${n} transactions.`);
  }

  return (
    <div className="mt-3">
      <p className="text-sm text-slate-400">Untick any rule you disagree with, or change its category. Only ticked rules are added, and they only fill in transactions that have no category yet.</p>
      <div className="mt-2 max-h-96 overflow-y-auto">
        <table className="text-sm">
          <thead><tr><th></th><th>When</th><th>Contains</th><th>Category</th><th>Merchant name</th><th className="text-right">Matches</th><th className="text-right">Dollars</th></tr></thead>
          <tbody>
            {rows.map((c, i) => (
              <tr key={i}>
                <td><input type="checkbox" aria-label={`Use rule for ${c.suggestion.pattern}`} disabled={c.category_id === null} checked={chosen.has(i)}
                  onChange={e => toggle(i, e.target.checked)} /></td>
                <td>{c.suggestion.field === "source_category" ? "Bank's category" : c.suggestion.field}</td>
                <td>{c.suggestion.pattern}</td>
                <td>
                  <CategorySelect label={`Category for ${c.suggestion.pattern}`} categories={categories} value={c.category_id}
                    onChange={id => {
                      const path = categories.find(x => x.id === id)?.path ?? "";
                      setRows(rows.map((r, j) => j === i ? { ...r, category_id: id, problem: id === null ? "names no category yet" : null, suggestion: { ...r.suggestion, category: path } } : r));
                      toggle(i, id !== null);
                    }} />
                  {c.problem && <div className="text-xs text-amber-200">This rule {c.problem}.</div>}
                </td>
                <td>{c.suggestion.merchant ?? ""}</td>
                <td className="text-right">{c.matches}</td>
                <td className="text-right"><Money value={c.size} /></td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="mt-2 flex gap-2">
        <button className={button} disabled={action.busy || chosen.size === 0} onClick={() => void add()}>Add {chosen.size} rules</button>
        <button className={quiet} onClick={onCancel}>Cancel</button>
      </div>
      <ErrorText>{action.error}</ErrorText>
    </div>
  );
}

function SuggestedRules({ categories, onDone }: { categories: Category[]; onDone: () => void }) {
  const action = useAction();
  const [checked, setChecked] = useState<CheckedSuggestion[] | null>(null);
  const [note, setNote] = useState("");
  const [loads, setLoads] = useState(0);

  async function load(kind: "drafted" | "empower", files: FileList | null) {
    const file = files?.[0];
    if (!file) return;
    setNote("");
    setChecked(null);
    const text = (await readFile(file)).text;
    if (kind === "drafted") {
      const list = await action.run(() => api.checkRuleSuggestions(text));
      if (list) { setLoads(n => n + 1); setChecked(list); }
    } else {
      const hints = await action.run(() => api.applyEmpowerHints(text));
      if (hints) {
        setNote(`Matched ${hints.matched} of ${hints.rows} Empower rows to your transactions and saved their Empower categories.`
          + (hints.unmatched_in_range > 0 ? ` ${hints.unmatched_in_range} rows from the same dates matched nothing.` : ""));
        setLoads(n => n + 1);
        setChecked(hints.suggestions);
        onDone();
      }
    }
  }

  return (
    <div className="space-y-2">
      <label className="block text-sm text-slate-300">Load drafted rules <input type="file" accept=".json" className="ml-2 text-sm" onChange={e => void load("drafted", e.target.files)} /></label>
      <label className="block text-sm text-slate-300">Load Empower transactions download <input type="file" accept=".csv" className="ml-2 text-sm" onChange={e => void load("empower", e.target.files)} /></label>
      {note && <p className="text-sm text-emerald-300">{note}</p>}
      {checked && <SuggestionTable key={loads} initial={checked} categories={categories}
        onDone={message => { setNote(message); setChecked(null); onDone(); }} onCancel={() => setChecked(null)} />}
      <ErrorText>{action.error}</ErrorText>
    </div>
  );
}

/** The order history CSV, from Amazon's zip download or picked directly. */
async function amazonText(file: File): Promise<string> {
  if (!file.name.toLowerCase().endsWith(".zip")) return (await readFile(file)).text;
  checkFileSize(file);
  const found = await zipTexts(new Uint8Array(await file.arrayBuffer()), name => /Order ?History[^/]*\.csv$/i.test(name));
  if (found.length === 0) throw new Error("That zip has no Order History file in it. Pick the Your Orders download from Amazon.");
  return (found.find(f => /(Order History|OrderHistory\.1)\.csv$/i.test(f.name)) ?? found[0]).text;
}

function Amazon({ onDone }: { onDone: () => void }) {
  const action = useAction();
  const [text, setText] = useState<string | null>(null);
  const [preview, setPreview] = useState<AmazonImport | null>(null);
  const [note, setNote] = useState("");
  async function load(files: FileList | null) {
    const file = files?.[0];
    if (!file) return;
    setNote(""); setPreview(null);
    const loaded = await action.run(() => amazonText(file));
    if (loaded === undefined) return;
    const result = await action.run(() => api.importAmazonOrders(loaded, false));
    if (result) { setText(loaded); setPreview(result); }
  }
  return (
    <div>
      <label className="block text-sm text-slate-300">Load Amazon order history (the Your Orders .zip, or the Order History.csv inside it) <input type="file" accept=".zip,.csv" className="ml-2 text-sm" onChange={e => void load(e.target.files)} /></label>
      <p className="mt-1 text-sm text-slate-400">Matches each Amazon card charge to the order it paid for by amount and date, then splits it into its items, each with a category from its name. Charges that match nothing stay as they are.</p>
      {preview && (
        <div className="mt-2">
          <p className="text-sm">{preview.matches.length} charges match {preview.items} order lines; {preview.items_categorized} items get a category from their name, the rest keep the charge's category.{preview.unmatched > 0 && ` ${preview.unmatched} shipments from the same dates matched no charge.`}</p>
          <ul className="mt-1 max-h-64 overflow-y-auto text-sm">
            {preview.matches.map(m => (
              <li key={m.transaction_id} className="border-b border-slate-800 py-1">
                {m.date} · {formatUsd(m.amount)}
                <ul className="ml-4 text-xs text-slate-400">{m.parts.map((p, i) => <li key={i}>{p.name} · {formatUsd(p.amount)} · {p.category ?? "charge's category"}</li>)}</ul>
              </li>
            ))}
          </ul>
          {preview.matches.length > 0 && (
            <button className={`${button} mt-2`} disabled={action.busy} onClick={async () => {
              const done = await action.run(() => api.importAmazonOrders(text ?? "", true));
              if (done) { setNote(`Split ${done.matches.length} Amazon charges into their items.`); setPreview(null); onDone(); }
            }}>Split {preview.matches.length} charges</button>
          )}
          <button className={`${quiet} ml-2`} onClick={() => setPreview(null)}>Cancel</button>
        </div>
      )}
      {note && <p className="mt-1 text-sm text-emerald-300">{note}</p>}
      <ErrorText>{action.error}</ErrorText>
    </div>
  );
}

function Suggest({ count, onDone }: { count: number; onDone: () => void }) {
  const action = useAction();
  const status = useData(() => api.suggesterStatus(), []);
  const [note, setNote] = useState("");
  const name = status.data?.provider === "anthropic" ? "Claude" : status.data?.label ?? "the model";
  if (count === 0 && !note) return null;
  return (
    <div>
      <button className={button} disabled={action.busy || !status.data?.configured} onClick={async () => {
        const run = await action.run(() => api.suggestCategories());
        if (run) { setNote(`${name} looked at ${run.asked} merchants and suggested a category for ${run.suggested}; ${run.placed} transactions were categorized where it was sure. To see them, open Transactions and set "Categorized by" to AI suggestions; the rest are below with a suggested category.`); onDone(); }
      }}>{action.busy ? `Asking ${name}…` : `Ask ${name} about ${count} merchants`}</button>
      <p className="mt-1 text-sm text-slate-400">
        {status.data?.configured
          ? "Sends only the merchant names (no amounts, dates or accounts). Sure answers are applied and marked as suggested; the rest wait here with a suggestion. This also runs after each SimpleFIN sync."
          : `Add an API key for ${status.data?.label ?? "an AI provider"} under Settings, AI provider, to have it suggest categories for merchants Aureum doesn't know.`}
      </p>
      {note && <p className="mt-1 text-sm text-emerald-300">{note}</p>}
      <ErrorText>{action.error || status.error}</ErrorText>
    </div>
  );
}

function Transfers({ onDone }: { onDone: () => void }) {
  const action = useAction();
  const [found, setFound] = useState<TransferMatch[] | null>(null);
  return (
    <div>
      <button className={quiet} disabled={action.busy} onClick={async () => setFound((await action.run(() => api.matchTransfers(false))) ?? null)}>Find transfers between my accounts</button>
      {found && (
        <div className="mt-2">
          {found.length === 0 ? <p className="text-sm text-slate-400">No unmatched transfers found.</p> : (
            <>
              <ul className="max-h-64 overflow-y-auto text-sm">
                {found.map(m => <li key={m.out_id}>{m.date} · {formatUsd(m.amount)} from {m.out_account} to {m.in_account}</li>)}
              </ul>
              <button className={`${button} mt-2`} disabled={action.busy} onClick={async () => {
                if (await action.run(() => api.matchTransfers(true)) !== undefined) { setFound(null); onDone(); }
              }}>Mark {found.length} pairs as transfers</button>
            </>
          )}
        </div>
      )}
      <ErrorText>{action.error}</ErrorText>
    </div>
  );
}

function GroupRow({ group, categories, onDone }: { group: ReviewGroup; categories: Category[]; onDone: () => void }) {
  const action = useAction();
  // Off by default: a rule would also place this merchant's other amounts.
  const [always, setAlways] = useState(false);
  return (
    <tr className="align-top">
      <td>
        <div className="font-medium">{group.key}</div>
        <div className="text-xs text-slate-400">{group.account} · <Money value={group.amount} signed /> each · {group.first_date === group.last_date ? group.first_date : `${group.first_date} to ${group.last_date}`}</div>
        <div className="text-xs text-slate-400">{group.samples.join(" · ")}</div>
        <ErrorText>{action.error}</ErrorText>
      </td>
      <td className="text-right">{group.count}</td>
      <td className="text-right"><Money value={group.total} signed /></td>
      <td>
        {group.suggestion && (
          <button className={`${quiet} mb-1 text-xs`} disabled={action.busy} title={`Suggested by ${group.suggestion.suggester}`}
            onClick={async () => { if (await action.run(() => api.categorizeGroup(group.field, group.key, group.ids, group.suggestion!.category_id, always)) !== undefined) onDone(); }}>
            Use {group.suggestion.category} ({group.suggestion.confidence}% sure)
          </button>
        )}
        <CategorySelect label={`Category for ${group.key}`} categories={categories} value={null}
          onChange={async id => {
            if (id === null) return;
            if (await action.run(() => api.categorizeGroup(group.field, group.key, group.ids, id, always)) !== undefined) onDone();
          }} />
        <label className="mt-1 flex items-center gap-1 text-xs text-slate-400">
          <input type="checkbox" checked={always} onChange={e => setAlways(e.target.checked)} /> Always (save as a rule; also places the other "{group.key}" rows, whatever their amount)
        </label>
      </td>
    </tr>
  );
}

export function Review() {
  const amazon = useFeature("amazon");
  const queue = useData(() => api.reviewQueue(), []);
  const categories = useData(() => api.categories(), []);
  const action = useAction();
  const [saved, setSaved] = useState("");
  const reload = () => void queue.reload();
  const q = queue.data;

  return (
    <Page title="Review">
      <ErrorText>{queue.error || categories.error || action.error}</ErrorText>
      <Loading when={queue.loading && !q} />
      {q && (
        <>
          <Panel>
            <p className="text-lg"><span className="font-semibold text-accent-text">{q.categorized_percent}%</span> of your transactions are categorized, by dollars.</p>
            <p className="text-sm text-slate-400">{q.uncategorized_count.toLocaleString()} transactions in {q.groups.length.toLocaleString()} groups are left, worth {formatUsd(q.uncategorized_size)} in either direction.</p>
          </Panel>
          <Panel title="Quick wins">
            <div className="space-y-4">
              {q.starter_rules_available > 0 && (
                <div>
                  <button className={button} disabled={action.busy} onClick={async () => { if (await action.run(() => api.addStarterRules()) !== undefined) reload(); }}>
                    Add {q.starter_rules_available} starter rules
                  </button>
                  <p className="mt-1 text-sm text-slate-400">Common stores, utilities and subscriptions. Your own rules and picks always come first, and you can edit or delete any of them under Categories and rules.</p>
                </div>
              )}
              {q.merchant_list_available > 0 && (
                <div>
                  <button className={button} disabled={action.busy} onClick={async () => { if (await action.run(() => api.applyMerchantList()) !== undefined) reload(); }}>
                    Categorize {q.merchant_list_available} from the merchant list and interest or dividend wording
                  </button>
                  <p className="mt-1 text-sm text-slate-400">Aureum knows {q.merchant_list_size.toLocaleString()} national and regional chains, restaurants, stores, utilities and services, and places new ones from them on every import. It only fills transactions with no category, and your rules come first.</p>
                </div>
              )}
              <Suggest count={q.merchants_to_suggest} onDone={reload} />
              {amazon && <Amazon onDone={reload} />}
              <Transfers onDone={reload} />
              <div>
                <button className={quiet} disabled={action.busy} onClick={async () => { const path = await action.run(() => api.saveMerchantNames()); if (path) setSaved(path); }}>Save merchant list for drafting rules</button>
                <p className="mt-1 text-sm text-slate-400">Saves the uncategorized merchant names and sample descriptions, without amounts, accounts or long numbers, to your Downloads folder.</p>
                {saved && <p className="mt-1 text-sm text-emerald-300">Saved to {saved}</p>}
              </div>
              <SuggestedRules categories={categories.data ?? []} onDone={reload} />
            </div>
          </Panel>
          <Panel title="Uncategorized, largest first">
            {q.groups.length === 0 ? <p className="text-slate-300">Everything is categorized.</p> : (
              <div className="overflow-x-auto">
                <table className="text-sm">
                  <thead><tr><th>Merchant</th><th className="text-right">Transactions</th><th className="text-right">Total</th><th>Category</th></tr></thead>
                  <tbody>
                    {q.groups.slice(0, SHOWN).map(g => <GroupRow key={g.ids[0]} group={g} categories={categories.data ?? []} onDone={reload} />)}
                  </tbody>
                </table>
                {q.groups.length > SHOWN && <p className="mt-2 text-sm text-slate-400">Showing the largest {SHOWN} of {q.groups.length} groups.</p>}
              </div>
            )}
          </Panel>
        </>
      )}
    </Page>
  );
}
