import { invoke } from "@tauri-apps/api/core";
import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { api } from "../api";
import type { CsvMapping, EmpowerAccountPlan, HistoryTrim, ImportFile, ImportPreview, ImportRequest, ImportSummary, StarterApplied, StarterPreview } from "../api";
import type { PageKey } from "../nav";
import { ErrorText, Field, Loading, Money, Page, Panel, Tabs, button, errorText, input, quiet, checkFileSize, MAX_FILE_BYTES, readFile, useAction, useData } from "../ui";
import { KINDS } from "./accounts";
import { trimExport } from "../finance";
import { changeImport, finishFileRead, finishImport, importRequest, initialImport, submitImport, type ImportInputs } from "../import-preview";
import { trimHistorySelection, type TrimSelection } from "../trim-history";

type Source = ImportRequest["kind"];

const SOURCES: [Source, string, string][] = [
  ["ofx", "OFX or QFX download", "Best for most banks, credit cards and brokerages (often labeled Quicken or Money): brings in transactions, balances and holdings."],
  ["csv", "Bank CSV download", "Works for any bank. One account per file—map the columns once and save the mapping for next time."],
  ["aureum", "Aureum JSON", "A batch already in Aureum's normalized format."],
  ["finance_conversations", "ChatGPT Finance conversations (optional)",
    "Pick conversations.json from a ChatGPT data export (or saved conversations). Only conversations with Finances results are kept; overlaps are removed."],
  ["finance_transactions", "One Finance response (optional)",
    "A single list_transactions response copied from Finance. Add the profile response too if you have it, so accounts get their real names."],
];

function Summary({ summary, preview }: { summary: ImportSummary; preview?: ImportPreview }) {
  return (
    <div className="space-y-3 text-sm">
      <p>
        {summary.import_id === null ? "This import would add" : "Added"} <b>{summary.added.toLocaleString()}</b> transactions,
        {summary.import_id === null ? " update" : " updated"} <b>{summary.updated.toLocaleString()}</b> and
        {summary.import_id === null ? " leave" : " left"} <b>{summary.skipped.toLocaleString()}</b> unchanged.
        {summary.pending_replaced > 0 && <> {summary.import_id === null ? "Would remove" : "Removed"} {summary.pending_replaced} pending transactions the source no longer lists in this date range.</>}
        {summary.balances > 0 && <> {summary.balances} balances.</>}
        {summary.holdings > 0 && <> {summary.holdings} holdings.</>}
        {summary.categorized_by_rules > 0 && <> Rules categorize {summary.categorized_by_rules} of the new rows.</>}
        {summary.categorized_by_merchant_list > 0 && <> Aureum's merchant list places {summary.categorized_by_merchant_list} more.</>}
        {summary.income_streams_matched > 0 && <> {summary.income_streams_matched} expected income payments placed.</>}
        {summary.categorized_by_suggester > 0 && <> AI suggestions place {summary.categorized_by_suggester} more.</>}
        {summary.transfers_matched > 0 && <> {summary.transfers_matched} transfers between your accounts were matched.</>}
      </p>
      {summary.new_accounts.length > 0 && <p>New accounts: {summary.new_accounts.join(", ")}.</p>}
      {summary.warnings.length > 0 && (
        <ul className="list-disc pl-5 text-amber-200">{summary.warnings.map((w, i) => <li key={i}>{w}</li>)}</ul>
      )}
      {(preview?.batch_coverage.length ?? 0) > 0 && (
        <>
          <h3 className="font-medium">What the files contain</h3>
          <table>
            <thead><tr><th>Account</th><th>From</th><th>To</th><th className="text-right">Rows</th><th>Gaps over 14 days</th></tr></thead>
            <tbody>
              {preview!.batch_coverage.map(c => (
                <tr key={c.source_account_id}>
                  <td>{c.name}</td><td>{c.first_date ?? "—"}</td><td>{c.last_date ?? "—"}</td><td className="text-right">{c.rows}</td>
                  <td className="text-amber-200">{c.gaps.map(g => `${g.after} → ${g.before} (${g.days} days)`).join("; ")}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </>
      )}
    </div>
  );
}

function SimplefinPanel({ onSynced, readOnly }: { onSynced: () => void; readOnly: boolean }) {
  const status = useData(() => api.simplefinStatus(), []);
  const [token, setToken] = useState("");
  const [done, setDone] = useState<ImportSummary | null>(null);
  const action = useAction();
  const connected = status.data?.connected ?? false;

  async function sync() {
    setDone(null);
    const result = await action.run(() => api.simplefinSync());
    if (result) { setDone(result); onSynced(); void status.reload(); }
  }

  return (
    <Panel title="SimpleFIN (automatic updates)">
      {!connected ? (
        <>
          <p className="mb-3 text-sm text-slate-300">
            Sign up at bridge.simplefin.org, link your banks there, then create a setup token and paste it here.
            The token works once; Aureum keeps the access it returns inside the encrypted vault.
          </p>
          <div className="flex flex-wrap items-end gap-2">
            <Field label="Setup token">
              <input type="password" className={`${input} w-96 max-w-full`} value={token} onChange={e => setToken(e.target.value)} autoComplete="off" spellCheck={false} />
            </Field>
            <button className={button} disabled={readOnly || action.busy || token.trim() === ""} onClick={async () => {
              const result = await action.run(() => api.simplefinConnect(token));
              if (result) {
                setToken("");
                status.setData(result);
                await sync();
              }
            }}>Connect and sync</button>
          </div>
        </>
      ) : (
        <>
          <p className="mb-3 text-sm text-slate-300">
            Connected. {status.data?.last_sync_at
              ? `Last synced ${status.data.last_sync_at.replace("T", " ").replace("Z", "")} UTC.`
              : "Not synced yet. The first sync reads the last 90 days, the most SimpleFIN allows."}
            {" "}SimpleFIN allows about 24 syncs a day, so once a day is plenty.
          </p>
          <div className="flex flex-wrap gap-2">
            <button className={button} disabled={readOnly || action.busy} onClick={sync}>Sync now</button>
            <button className={quiet} disabled={readOnly || action.busy} onClick={async () => {
              if (await action.run(() => api.simplefinDisconnect()) !== undefined) { setDone(null); void status.reload(); }
            }}>Disconnect</button>
          </div>
        </>
      )}
      {action.busy && <p className="mt-2 text-sm text-slate-400" role="status">Working…</p>}
      <ErrorText>{action.error || status.error}</ErrorText>
      {done && <div className="mt-3"><Summary summary={done} /></div>}
    </Panel>
  );
}

function CsvOptions({ file, mapping, setMapping, target, setTarget, saveAs, setSaveAs }: {
  file: ImportFile; mapping: CsvMapping; setMapping: (m: CsvMapping) => void;
  target: ImportInputs["target"]; setTarget: (t: ImportInputs["target"]) => void;
  saveAs: string; setSaveAs: (s: string) => void;
}) {
  const saved = useData(() => api.csvMappings(), []);
  const accounts = useData(() => api.accounts(), []);
  const [header, setHeader] = useState<string[]>([]);
  const [headerError, setHeaderError] = useState("");
  useEffect(() => {
    let current = true;
    setHeader([]);
    setHeaderError("");
    api.csvColumns(file, mapping.skip_lines).then(
      names => { if (current) setHeader(names); },
      err => { if (current) setHeaderError(errorText(err)); },
    );
    return () => { current = false; };
  }, [file, mapping.skip_lines]);
  const column = (label: string, value: string, set: (v: string) => void) => (
    <Field label={label}>
      <select className={input} value={value} onChange={e => set(e.target.value)}>
        {!header.includes(value) && <option value={value}>{value || "(choose)"}</option>}
        {header.map(h => <option key={h} value={h}>{h}</option>)}
      </select>
    </Field>
  );
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-end gap-3">
        <Field label="Account">
          <select className={input} value={target.account_id ?? "new"} onChange={e => {
            const value = e.target.value;
            setTarget(value === "new"
              ? { name: target.name ?? "", kind: target.kind ?? "checking" }
              : { account_id: Number(value), name: target.name });
          }}>
            <option value="new">Find or create by name…</option>
            {(accounts.data ?? []).map(a => <option key={a.id} value={a.id}>{a.name}</option>)}
          </select>
        </Field>
        {target.account_id === undefined && (
          <>
            <Field label="Account name"><input className={input} value={target.name ?? ""} onChange={e => setTarget({ ...target, name: e.target.value })} /></Field>
            <Field label="Kind">
              <select className={input} value={target.kind ?? "checking"} onChange={e => setTarget({ ...target, kind: e.target.value })}>
                {KINDS.map(([v, l]) => <option key={v} value={v}>{l}</option>)}
              </select>
            </Field>
            <label className="text-sm"><input type="checkbox" checked={target.create_new ?? false} disabled={!target.name?.trim()}
              onChange={e => setTarget({ ...target, create_new: e.target.checked })} /> Create a separate account if this name is ambiguous</label>
          </>
        )}
        {saved.data && Object.keys(saved.data).length > 0 && (
          <Field label="Use a saved mapping">
            <select className={input} defaultValue="" onChange={e => { const m = saved.data?.[e.target.value]; if (m) setMapping(m); setSaveAs(e.target.value); }}>
              <option value="">Choose…</option>
              {Object.keys(saved.data).map(name => <option key={name} value={name}>{name}</option>)}
            </select>
          </Field>
        )}
      </div>
      <div className="flex flex-wrap items-end gap-3">
        <Field label="Lines before the header"><input type="number" min={0} className={`${input} w-20`} value={mapping.skip_lines} onChange={e => setMapping({ ...mapping, skip_lines: Number(e.target.value) })} /></Field>
        {column("Date column", mapping.date_column, v => setMapping({ ...mapping, date_column: v }))}
        <Field label="Date format">
          <select className={input} value={mapping.date_format} onChange={e => setMapping({ ...mapping, date_format: e.target.value as CsvMapping["date_format"] })}>
            <option value="mdy">MM/DD/YYYY</option><option value="dmy">DD/MM/YYYY</option><option value="ymd">YYYY-MM-DD</option>
          </select>
        </Field>
        {column("Description column", mapping.description_column, v => setMapping({ ...mapping, description_column: v }))}
        <Field label="Amounts">
          <select className={input} value={mapping.amount.kind} onChange={e => setMapping({ ...mapping, amount: e.target.value === "signed" ? { kind: "signed", column: "Amount", negate: false } : { kind: "debit_credit", debit: "Debit", credit: "Credit" } })}>
            <option value="signed">One amount column</option><option value="debit_credit">Separate debit and credit columns</option>
          </select>
        </Field>
        {mapping.amount.kind === "signed" ? (
          <>
            {column("Amount column", mapping.amount.column, v => setMapping({ ...mapping, amount: { ...mapping.amount, column: v } as CsvMapping["amount"] }))}
            <label className="flex items-center gap-2 text-sm">
              <input type="checkbox" checked={mapping.amount.negate} onChange={e => setMapping({ ...mapping, amount: { ...mapping.amount, negate: e.target.checked } as CsvMapping["amount"] })} />
              Purchases are shown as positive
            </label>
          </>
        ) : (
          <>
            {column("Debit (money out)", mapping.amount.debit, v => setMapping({ ...mapping, amount: { ...mapping.amount, debit: v } as CsvMapping["amount"] }))}
            {column("Credit (money in)", mapping.amount.credit, v => setMapping({ ...mapping, amount: { ...mapping.amount, credit: v } as CsvMapping["amount"] }))}
          </>
        )}
        <Field label="Row id column (optional)">
          <select className={input} value={mapping.id_column ?? ""} onChange={e => setMapping({ ...mapping, id_column: e.target.value || null })}>
            <option value="">None</option>
            {header.map(h => <option key={h} value={h}>{h}</option>)}
          </select>
        </Field>
        <Field label="Save mapping as"><input className={input} value={saveAs} placeholder="e.g. Chase card" onChange={e => setSaveAs(e.target.value)} /></Field>
      </div>
      <ErrorText>{headerError}</ErrorText>
    </div>
  );
}

function OfxCardTarget({ id, onChange }: { id?: number; onChange: (id?: number) => void }) {
  const accounts = useData(() => api.accounts(), []);
  return <div className="mt-4">
    <Field label="OFX credit card account">
      <select className={input} value={id ?? ""} onChange={e => onChange(e.target.value ? Number(e.target.value) : undefined)}>
        <option value="">Detect from statement</option>
        {(accounts.data ?? []).filter(a => a.kind === "credit_card").map(a => <option key={a.id} value={a.id}>{a.name}</option>)}
      </select>
    </Field>
    <ErrorText>{accounts.error}</ErrorText>
  </div>;
}

/** Older history from Empower's transactions download, merged into the accounts already here. */
function EmpowerHistory({ onDone }: { onDone: () => void }) {
  const action = useAction();
  const accounts = useData(() => api.accounts(), []);
  const [text, setText] = useState("");
  const [plan, setPlan] = useState<EmpowerAccountPlan[] | null>(null);
  const [done, setDone] = useState<ImportSummary | null>(null);
  const change = (i: number, edit: Partial<EmpowerAccountPlan>) => setPlan(plan && plan.map((p, j) => j === i ? { ...p, ...edit } : p));

  async function load(files: FileList | null) {
    const file = files?.[0];
    if (!file) return;
    const content = (await readFile(file)).text;
    setDone(null);
    setText(content);
    setPlan((await action.run(() => api.empowerHistoryPlan(content))) ?? null);
  }

  return (
    <Panel title="Older history from Empower">
      <p className="text-sm text-slate-300">
        Pick Empower's transactions download (Transactions, then Download CSV). Each Empower account goes into the Aureum account with the same last digits.
        Only transactions from before that account's first one here come in, and any that look like one already here are skipped.
        Accounts Aureum doesn't have are added as closed accounts. Empower's categories come along for your rules and the Review page.
      </p>
      <input type="file" accept=".csv" aria-label="Empower transactions download" className="mt-2 text-sm" onChange={e => void load(e.target.files)} />
      {plan && (
        <div className="mt-3 max-h-[32rem] overflow-y-auto">
          <table className="text-sm">
            <thead><tr><th>Bring in</th><th>Empower account</th><th>From</th><th>To</th><th className="text-right">Rows</th><th>Goes into</th><th className="text-right">New rows</th></tr></thead>
            <tbody>
              {plan.map((p, i) => (
                <tr key={p.empower_name}>
                  <td><input type="checkbox" aria-label={`Bring in ${p.empower_name}`} checked={p.include} onChange={e => change(i, { include: e.target.checked })} /></td>
                  <td>{p.empower_name}</td><td>{p.first}</td><td>{p.last}</td><td className="text-right">{p.rows}</td>
                  <td>
                    <select aria-label={`Aureum account for ${p.empower_name}`} className={`${input} py-1`} value={p.account_id ?? ""}
                      onChange={e => change(i, { account_id: e.target.value === "" ? null : Number(e.target.value) })}>
                      <option value="">A new closed account</option>
                      {(accounts.data ?? []).map(a => <option key={a.id} value={a.id}>{a.name}</option>)}
                    </select>
                  </td>
                  <td className="text-right">{p.include ? p.new_rows : 0}</td>
                </tr>
              ))}
            </tbody>
          </table>
          <p className="mt-2 text-xs text-slate-400">New rows are counted for the suggested account; a different choice is worked out when you import. Investment accounts start unticked, since trades and dividends say nothing about spending.</p>
        </div>
      )}
      {plan && (
        <button className={`${button} mt-3`} disabled={action.busy || !plan.some(p => p.include)} onClick={async () => {
          const result = await action.run(() => api.importEmpowerHistory(text, plan.map(p => ({ empower_name: p.empower_name, account_id: p.account_id, include: p.include }))));
          if (result) { setDone(result); setPlan(null); onDone(); }
        }}>Import {plan.filter(p => p.include).length} accounts</button>
      )}
      {action.busy && <p className="mt-2 text-sm text-slate-400" role="status">Working…</p>}
      <ErrorText>{action.error}</ErrorText>
      {done && <div className="mt-3"><Summary summary={done} /></div>}
    </Panel>
  );
}

/** Past balances for accounts whose history transactions can't rebuild. */
function BalanceHistoryPanel({ onDone }: { onDone: () => void }) {
  const action = useAction();
  const [note, setNote] = useState("");
  async function load(files: FileList | null) {
    const file = files?.[0];
    if (!file) return;
    setNote("");
    const text = (await readFile(file)).text;
    const result = await action.run(() => api.importBalanceHistory(text));
    if (result) {
      setNote(`Added ${result.added.toLocaleString()} past balances${result.kept > 0 ? `; ${result.kept} days already had one, which was kept` : ""}.`
        + (result.unknown_accounts.length > 0 ? ` No account is named: ${result.unknown_accounts.join(", ")}.` : ""));
      onDone();
    }
  }
  return (
    <Panel title="Past balances">
      <p className="text-sm text-slate-300">For investment accounts, whose past values can't be worked out from transactions. A CSV with Date (YYYY-MM-DD), Account (the name used here) and Balance columns. These fill in the net worth chart; returns still start from your first sync.</p>
      <input type="file" accept=".csv" aria-label="Balance history file" className="mt-2 text-sm" onChange={e => void load(e.target.files)} />
      {note && <p className="mt-2 text-sm text-emerald-300">{note}</p>}
      <ErrorText>{action.error}</ErrorText>
    </Panel>
  );
}

function HistoryCleanup({ onDone, onBalances }: { onDone: () => void; onBalances: () => void }) {
  const action = useAction();
  const [selection, setSelection] = useState<TrimSelection>({ before: "2025-01-01" });
  const { before, check } = selection;
  const preview = check && "preview" in check && typeof check.preview === "string" ? check.preview : undefined;
  const [done, setDone] = useState("");
  const dispatch = (event: Parameters<typeof trimHistorySelection>[1]) => {
    setSelection(current => trimHistorySelection(current, event));
  };
  function imported(refresh: () => void) {
    setSelection(current => ({ before: current.before }));
    setDone("");
    refresh();
  }
  return <>
    <EmpowerHistory onDone={() => imported(onDone)} />
    <BalanceHistoryPanel onDone={() => imported(onBalances)} />
    <Panel title="Remove history before a date">
      <p className="text-sm text-slate-300">Removes older transactions, excess balances, and emptied closed accounts. Opening balances and the last prior valuations are kept for surviving accounts. Restore a backup to undo the cleanup.</p>
      <div className="mt-2 flex flex-wrap items-end gap-2">
        <Field label="Keep from"><input type="date" className={input} value={before} onChange={e => { dispatch({ before: e.target.value }); setDone(""); }} /></Field>
        <button className={quiet} disabled={action.busy || !before} onClick={async () => {
          setDone("");
          const counts = await action.run(() => api.trimHistory(selection.before, false));
          dispatch({ checked: selection, check: counts });
        }}>Check</button>
        {preview && check && (check.transactions > 0 || check.balances > 0 || check.accounts.length > 0) && (
          <button className={button} disabled={action.busy} onClick={async () => {
            const result = await action.run(() => invoke<HistoryTrim>("trim_history", { before, apply: true, preview }));
            dispatch({ checked: selection });
            if (result) {
              setDone(`Removed ${result.transactions.toLocaleString()} transactions and ${result.balances.toLocaleString()} balances.`
                + (result.accounts.length > 0 ? ` Closed accounts removed include ${result.accounts.join(", ")}.` : ""));
              onDone();
            }
          }}>Remove history</button>
        )}
      </div>
      {check && (
        <p className="mt-2 text-sm text-amber-200">
          {`${check.transactions.toLocaleString()} transactions and ${check.balances.toLocaleString()} balances would be removed.`}
          {check.accounts.length > 0 && ` The cleanup would also remove these closed accounts. ${check.accounts.join(", ")}.`}
        </p>
      )}
      {done && <p className="mt-2 text-sm text-emerald-300">{done}</p>}
      <ErrorText>{action.error}</ErrorText>
    </Panel>
  </>;
}

function StarterOptions<T extends string | number>({ title, items, selected, onChange }: {
  title: string;
  items: { id: T; label: ReactNode }[];
  selected: T[];
  onChange: (ids: T[]) => void;
}) {
  return (
    <fieldset className="space-y-1 rounded-lg border border-slate-700 px-3 pb-3">
      <legend className="px-1">
        <label className="flex items-center gap-2 font-medium">
          <input type="checkbox" checked={selected.length > 0} disabled={!items.length}
            ref={node => { if (node) node.indeterminate = selected.length > 0 && selected.length < items.length; }}
            onChange={e => onChange(e.target.checked ? items.map(item => item.id) : [])} />
          {title} ({items.length})
        </label>
      </legend>
      {items.map(item => (
        <label key={item.id} className="flex items-baseline gap-2 text-sm">
          <input type="checkbox" checked={selected.includes(item.id)}
            onChange={e => onChange(e.target.checked ? [...selected, item.id] : selected.filter(id => id !== item.id))} />
          <span>{item.label}</span>
        </label>
      ))}
    </fieldset>
  );
}

const incomeKind = { paycheck: "Paycheck", social_security: "Social Security", pension: "Pension", dividend: "Dividend" };

function QuickStart({ importRevision, syncRevision, readOnly, navigate }: {
  importRevision: number; syncRevision: number; readOnly: boolean; navigate?: (page: PageKey) => void;
}) {
  const [refresh, setRefresh] = useState(0);
  const [preview, setPreview] = useState<StarterPreview | null>(null);
  const [result, setResult] = useState<StarterApplied | null>(null);
  const [bills, setBills] = useState<string[]>([]);
  const [income, setIncome] = useState<number[]>([]);
  const [budgets, setBudgets] = useState<number[]>([]);
  const [retirement, setRetirement] = useState(false);
  const load = useAction();
  const save = useAction();
  const { run: loadPreview } = load;
  const hint = useId();
  const panel = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (importRevision > 0) panel.current?.scrollIntoView({ block: "start" });
  }, [importRevision]);

  useEffect(() => {
    if (!importRevision && !syncRevision && !refresh) return;
    let stale = false;
    setPreview(null);
    setResult(null);
    void loadPreview(api.previewPostImportStarter).then(bundle => {
      if (!bundle || stale) return;
      setPreview(bundle);
      setBills(bundle.bills.map(b => b.key));
      setIncome(bundle.income.filter(i => !i.investment).map(i => i.transaction_id));
      setBudgets(bundle.budgets.map(b => b.category_id));
      setRetirement(false);
    });
    return () => { stale = true; };
  }, [importRevision, syncRevision, refresh, loadPreview]);

  const canApply = !readOnly && !load.busy && !save.busy && !!(bills.length || income.length || budgets.length || retirement);
  const draft = preview?.retirement_plan;
  async function apply() {
    if (!preview || !canApply) return;
    const applied = await save.run(() => api.applyPostImportStarter({
      apply_bills: bills.length > 0, bill_keys: bills,
      apply_income: income.length > 0, income_transaction_ids: income,
      apply_budgets: budgets.length > 0, budget_category_ids: budgets,
      apply_retirement_plan: retirement,
    }));
    if (applied) { setPreview(null); setResult(applied); }
  }

  return (
    <div ref={panel} className="scroll-mt-4">
      <Panel title="Quick start from your imported data" actions={
        <button type="button" className={quiet} disabled={load.busy || save.busy}
          onClick={() => { save.setError(""); setRefresh(n => n + 1); }}>{preview ? "Refresh preview" : "Preview setup"}</button>
      }>
        <p className="text-sm text-slate-300">Review recurring payments, budget targets, and a starter retirement plan. The preview runs locally.</p>
        {readOnly && <p id={hint} className="mt-2 text-sm text-amber-200">This is a read-only copy. Unlock the writable vault to apply setup.</p>}
        <Loading when={load.busy || save.busy} />
        <ErrorText>{load.error || save.error}</ErrorText>
        {preview && (
          <div className="mt-3 space-y-3">
            <p className="text-sm text-slate-400">Based on posted history through {preview.as_of}. Budget targets use complete months of categorized spending.</p>
            <div className="grid gap-3 md:grid-cols-2">
              <StarterOptions title="Recurring bills" selected={bills} onChange={setBills} items={preview.bills.map(b => ({
                id: b.key, label: <>{b.name} · {b.account} · <Money value={b.expected_amount} /> monthly</>,
              }))} />
              <StarterOptions title="Income streams" selected={income} onChange={setIncome} items={preview.income.map(i => ({
                id: i.transaction_id, label: <>{i.stream.name} · {incomeKind[i.kind]} · {i.stream.account} · <Money value={i.amount} /> · {i.stream.biweekly_anchor ? "Every two weeks" : "Monthly"}{i.investment && " · Investment income"}</>,
              }))} />
              <StarterOptions title="Starter budgets" selected={budgets} onChange={setBudgets} items={preview.budgets.map(b => ({
                id: b.category_id, label: <>{b.category} · <Money value={b.amount} /> for {preview.budget_month}</>,
              }))} />
              <fieldset className="space-y-1 rounded-lg border border-slate-700 px-3 pb-3">
                <legend className="px-1">
                  <label className="flex items-center gap-2 font-medium">
                    <input type="checkbox" checked={retirement} disabled={!draft} onChange={e => setRetirement(e.target.checked)} />
                    Retirement plan ({draft ? 1 : 0})
                  </label>
                </legend>
                {draft ? <>
                  <p className="text-sm"><Money value={draft.plan.monthly_spending} /> monthly spending · Starts in {draft.plan.first_year}</p>
                  <p className="text-sm text-slate-300">{draft.plan.accounts.map(a => a.name).join(", ")}</p>
                  <details className="text-sm">
                    <summary className="cursor-pointer text-sky-200">Review plan income and assumptions</summary>
                    <ul className="list-disc space-y-1 pl-5 text-slate-300">
                      {draft.plan.income.map(s => <li key={s.id}>{s.name} · <Money value={s.monthly} /> monthly</li>)}
                      {draft.notes.map(note => <li key={note}>{note}</li>)}
                    </ul>
                  </details>
                </> : <p className="text-sm text-slate-400">{preview.retirement_note}</p>}
              </fieldset>
            </div>
            <button type="button" className={button} disabled={!canApply} aria-describedby={readOnly ? hint : undefined}
              onClick={apply}>Apply selected setup</button>
          </div>
        )}
        {result && (
          <div className="mt-3 space-y-2">
            <p role="status" className="text-sm text-accent-text">
              Saved {result.bills} {result.bills === 1 ? "bill" : "bills"}, {result.income} income {result.income === 1 ? "stream" : "streams"}, and {result.budgets} {result.budgets === 1 ? "budget" : "budgets"}.{result.retirement_plan_id !== null && " Retirement plan saved."}
            </p>
            {navigate && <div className="flex flex-wrap gap-2">
              <button type="button" className={quiet} onClick={() => navigate("retirement")}>Open Retirement Cockpit</button>
              <button type="button" className={quiet} onClick={() => navigate("cashforecast")}>Open Cash forecast</button>
            </div>}
          </div>
        )}
      </Panel>
    </div>
  );
}

export function Import({ readOnly = false, navigate, syncRevision = 0 }: {
  readOnly?: boolean; navigate?: (page: PageKey) => void; syncRevision?: number;
} = {}) {
  const [form, setForm] = useState(initialImport);
  const { source, mapping, target, saveAs, preview, done } = form;
  const files = form.files.contents ?? [];
  const [busy, setBusy] = useState(false);
  const history = useData(() => api.importHistory(), []);
  const coverage = useData(() => api.coverage(), []);
  const [importRevision, setImportRevision] = useState(0);
  function imported() {
    void history.reload();
    void coverage.reload();
    setImportRevision(n => n + 1);
  }

  function edit(changes: Partial<ImportInputs>) {
    setForm(current => changeImport(current, changes));
  }

  async function run(mode: "preview" | "commit") {
    const started = { ...form, done: null, error: null };
    setForm(started);
    setBusy(true);
    const feedback = await submitImport(started, mode, api);
    setForm(current => finishImport(current, started, feedback));
    setBusy(false);
    if (feedback.done) imported();
  }

  async function pick(list: FileList | null, field: "files" | "profile") {
    const pending = { contents: null };
    edit({ [field]: pending });
    try {
      const picked = Array.from(list ?? []);
      picked.forEach(checkFileSize);
      if (picked.reduce((sum, f) => sum + f.size, 0) > 4 * MAX_FILE_BYTES) throw new Error("Those files add up to more than 200 MB. Import them a few at a time.");
      let files = await Promise.all(picked.map(readFile));
      const notes: string[] = [];
      if (source === "finance_conversations") files = files.map(f => {
        const trimmed = trimExport(f.text);
        if (!trimmed) return f;
        notes.push(`${f.name}: kept ${trimmed.kept} of ${trimmed.total} conversations that hold Finance results.`);
        return { name: f.name, text: trimmed.text };
      });
      const result = { contents: files, trimNote: notes.join(" ") };
      setForm(current => finishFileRead(current, field, pending, result));
    } catch (e) {
      const error = e instanceof Error && / MB/.test(e.message) ? e.message : "Could not read the selected file. Pick the file again.";
      const result = { contents: null, error };
      setForm(current => finishFileRead(current, field, pending, result));
    }
  }

  const description = SOURCES.find(([s]) => s === source)![2];

  return (
    <Page title="Import">
      <QuickStart importRevision={importRevision} syncRevision={syncRevision} readOnly={readOnly} navigate={navigate} />
      <Tabs id="import" onChange={key => { if (key !== "file") edit({}); }} tabs={[
        { key: "simplefin", label: "SimpleFIN", content: <>
      <SimplefinPanel onSynced={imported} readOnly={readOnly} />
        </> },
        { key: "file", label: "Import a file", content: <>
      <Panel title="1. Choose what you are importing">
        <div className="flex flex-wrap gap-2">
          {SOURCES.map(([s, label]) => (
            <button key={s} type="button" className={s === source ? button : quiet} aria-pressed={s === source}
              onClick={() => { if (s !== source) edit({ source: s, files: initialImport.files, profile: initialImport.profile }); }}>{label}</button>
          ))}
        </div>
        <p className="mt-3 text-sm text-slate-300">{description}</p>
      </Panel>
      <Panel title="2. Pick the file">
        <div className="flex flex-wrap items-end gap-4">
          <Field label={source === "finance_conversations" ? "Conversation files (JSON)" : "File"}>
            <input key={source} type="file" multiple={source === "finance_conversations"} className="text-sm"
              accept={source === "csv" ? ".csv,.txt" : source === "ofx" ? ".ofx,.qfx,.xml" : ".json,.txt"}
              onChange={e => pick(e.target.files, "files")} />
          </Field>
          {source === "finance_conversations" && form.files.trimNote && <p className="w-full text-sm text-slate-300">{form.files.trimNote}</p>}
          {source === "finance_transactions" && (
            <Field label="Profile response (optional)">
              <input type="file" accept=".json,.txt" className="text-sm" onChange={e => pick(e.target.files, "profile")} />
            </Field>
          )}
        </div>
        <ErrorText>{form.files.error || form.profile.error}</ErrorText>
        {files.length > 0 && <p className="mt-2 text-sm text-slate-400">{files.map(f => f.name).join(", ")}</p>}
        {source === "csv" && files[0] && (
          <div className="mt-4">
            <CsvOptions file={files[0]} mapping={mapping} setMapping={mapping => edit({ mapping })}
              target={target} setTarget={target => edit({ target })} saveAs={saveAs} setSaveAs={saveAs => edit({ saveAs })} />
          </div>
        )}
        {source === "ofx" && files[0] && <OfxCardTarget id={form.ofxAccountId} onChange={ofxAccountId => edit({ ofxAccountId })} />}
      </Panel>
      <Panel title="3. Check and import">
        <div className="flex flex-wrap gap-2">
          <button className={quiet} disabled={busy || !importRequest(form)} onClick={() => run("preview")}>Preview</button>
          <button className={button} disabled={readOnly || busy || !preview} onClick={() => run("commit")}>Import</button>
        </div>
        {busy && <p className="mt-2 text-sm text-slate-400" role="status">Working…</p>}
        <ErrorText>{form.error == null ? "" : errorText(form.error)}</ErrorText>
        {preview && <div className="mt-3"><Summary summary={preview.result.summary} preview={preview.result} /></div>}
        {done && <div className="mt-3"><Summary summary={done} /></div>}
      </Panel>
        </> },
        { key: "history", label: "Older history and cleanup", content: <>
      <HistoryCleanup onDone={() => { void history.reload(); void coverage.reload(); }} onBalances={() => void coverage.reload()} />
        </> },
        { key: "coverage", label: "Coverage and import log", content: <>
      <Panel title="Coverage by account">
        <p className="mb-2 text-sm text-slate-400">Check that every account reaches back at least a year with no long gaps.</p>
        <table className="text-sm">
          <thead><tr><th>Account</th><th>First</th><th>Last</th><th className="text-right">Transactions</th><th>Gaps over 14 days</th></tr></thead>
          <tbody>
            {(coverage.data ?? []).map(c => (
              <tr key={c.account_id}>
                <td>{c.account}</td><td>{c.first_date ?? "—"}</td><td>{c.last_date ?? "—"}</td><td className="text-right">{c.transactions.toLocaleString()}</td>
                <td className="text-amber-200">{c.gaps.length === 0 ? "" : `${c.gaps.length}: ${c.gaps.slice(0, 3).map(([a, b]) => `${a} → ${b}`).join("; ")}${c.gaps.length > 3 ? "…" : ""}`}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </Panel>
      <Panel title="Import history">
        <table className="text-sm">
          <thead><tr><th>When</th><th>Source</th><th>File</th><th className="text-right">Added</th><th className="text-right">Updated</th><th className="text-right">Unchanged</th></tr></thead>
          <tbody>
            {(history.data ?? []).map(h => (
              <tr key={h.id}><td>{h.imported_at.replace("T", " ").replace("Z", "")}</td><td>{h.source}</td><td className="max-w-xs truncate">{h.file_name}</td>
                <td className="text-right">{h.added}</td><td className="text-right">{h.updated}</td><td className="text-right">{h.skipped}</td></tr>
            ))}
          </tbody>
        </table>
      </Panel>
        </> },
      ]} />
    </Page>
  );
}
