import { useState } from "react";
import { Cell, Line, LineChart, Pie, PieChart, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts";
import { api } from "../api";
import type { Account, AllocationPolicy, HoldingRow, MixTarget, AllocationReport, BasisEstimate, BasisPreview, Breakdown, HoldingInput, PerformanceReport, Returns, SecurityClass } from "../api";
import { formatUsd, parseUsd, toNumber, today } from "../money";
import { ErrorText, Field, Loading, Money, MoneyDetails, Page, Panel, Stat, Tabs, button, chartTooltip, input, SERIES, Swatch, quiet, readFile, useAction, useData } from "../ui";


type NamedAccount = Pick<Account, "id" | "name" | "tax_treatment">;

function accountLabel(account: NamedAccount, accounts: NamedAccount[]) {
  return accounts.some(other => other.id !== account.id && other.name === account.name)
    ? `${account.name} · ${account.tax_treatment} (#${account.id})` : account.name;
}

function groupHoldings(holdings: HoldingRow[]) {
  const groups = new Map<number, HoldingRow[]>();
  for (const holding of holdings) {
    const rows = groups.get(holding.account_id);
    if (rows) rows.push(holding);
    else groups.set(holding.account_id, [holding]);
  }
  return [...groups].map(([id, rows]) => ({ id, name: rows[0].account, tax_treatment: rows[0].tax_treatment, rows }));
}

function HoldingsForm({ onDone }: { onDone: () => void }) {
  const accounts = useData(() => api.accounts(), []);
  const investable = (accounts.data ?? []).filter(a => a.kind === "brokerage" || a.kind === "retirement");
  const [accountId, setAccountId] = useState<number | null>(null);
  const [asOf, setAsOf] = useState(today());
  const [rows, setRows] = useState([{ symbol: "", quantity: "", value: "", cost_basis: "" }]);
  const action = useAction();
  const chosen = accountId ?? investable[0]?.id ?? null;
  const holdings: HoldingInput[] = [];
  let rowError = "";
  for (const [i, row] of rows.entries()) {
    if (Object.values(row).every(field => !field.trim())) continue;
    const symbol = row.symbol.trim();
    const value = parseUsd(row.value);
    const basis = parseUsd(row.cost_basis);
    if (!symbol) { rowError = `Enter a symbol or fund for row ${i + 1}.`; break; }
    if (value === null) { rowError = `Enter a value for ${symbol}.`; break; }
    if (row.cost_basis.trim() && basis === null) { rowError = `Enter a valid cost basis for ${symbol}.`; break; }
    holdings.push({ symbol, quantity: row.quantity.trim() || "0", value, cost_basis: basis });
  }
  const canSave = holdings.length > 0 && !rowError;

  async function save() {
    if (chosen === null || !canSave) return;
    const ok = await action.run(() => api.setHoldings(chosen, asOf, holdings));
    if (ok !== undefined) onDone();
  }

  return (
    <Panel title="Enter holdings by hand" actions={<button className={quiet} onClick={onDone}>Close</button>}>
      <p className="mb-3 text-sm text-slate-300">For accounts with no download, such as a 401(k). The total becomes the account's balance on that date. For a whole brokerage, an OFX download from the Import page is quicker.</p>
      {investable.length === 0 ? <p>Add a brokerage or retirement account first.</p> : (
        <>
          <div className="flex flex-wrap gap-3">
            <Field label="Account">
              <select className={input} value={chosen ?? ""} onChange={e => setAccountId(Number(e.target.value))}>
                {investable.map(a => <option key={a.id} value={a.id}>{accountLabel(a, investable)}</option>)}
              </select>
            </Field>
            <Field label="As of"><input type="date" className={input} value={asOf} onChange={e => setAsOf(e.target.value)} /></Field>
          </div>
          <table className="mt-3 text-sm">
            <thead><tr><th>Symbol or fund</th><th>Quantity</th><th>Value</th><th>Cost basis (optional)</th></tr></thead>
            <tbody>
              {rows.map((r, i) => (
                <tr key={i}>
                  {(["symbol", "quantity", "value", "cost_basis"] as const).map(k => (
                    <td key={k}><input aria-label={`${k} ${i + 1}`} className={`${input} w-36 py-1`} value={r[k]} onChange={e => setRows(rows.map((q, j) => j === i ? { ...q, [k]: e.target.value } : q))} /></td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
          <div className="mt-3 flex gap-2">
            <button className={quiet} onClick={() => setRows([...rows, { symbol: "", quantity: "", value: "", cost_basis: "" }])}>Add row</button>
            <button className={button} disabled={action.busy || !canSave} onClick={save}>Save holdings</button>
          </div>
        </>
      )}
      <ErrorText>{rowError || action.error || accounts.error}</ErrorText>
    </Panel>
  );
}

function CostBasisForm({ onDone }: { onDone: () => void }) {
  const accounts = useData(() => api.accounts(), []);
  const investable = (accounts.data ?? []).filter(a => a.kind === "brokerage" || a.kind === "retirement");
  const [text, setText] = useState<string | null>(null);
  const [preview, setPreview] = useState<BasisPreview | null>(null);
  const [links, setLinks] = useState<Record<string, number | null>>({});
  const [saved, setSaved] = useState<number | null>(null);
  const action = useAction();

  async function pick(list: FileList | null) {
    setPreview(null);
    setSaved(null);
    const file = list?.[0];
    if (!file) return;
    const { text } = await readFile(file);
    const result = await action.run(() => api.costBasisPreview(text));
    if (result) {
      setText(text);
      setPreview(result);
      setLinks(Object.fromEntries(result.accounts.map(a => [a.account_number, a.suggested_account_id])));
    }
  }

  async function save() {
    if (!text) return;
    const chosen = Object.entries(links).flatMap(([account_number, id]) => id === null ? [] : [{ account_number, account_id: id }]);
    const count = await action.run(() => api.saveCostBasis(text, today(), chosen));
    if (count !== undefined) setSaved(count);
  }

  return (
    <Panel title="Add cost basis from Fidelity" actions={<button className={quiet} onClick={onDone}>Close</button>}>
      <p className="mb-3 text-sm text-slate-300">SimpleFIN does not send Fidelity's cost basis. On fidelity.com open Accounts, then Positions, choose Download, and pick the file here. Aureum keeps the basis and uses it for later syncs; download again after you buy or sell.</p>
      <input type="file" accept=".csv,text/csv" className="text-sm" onChange={e => void pick(e.target.files)} />
      {preview && (
        <>
          <div className="mt-3 overflow-x-auto"><table className="text-sm">
            <thead><tr><th>Fidelity account</th><th className="text-right">Positions</th><th className="text-right">With basis</th><th>Aureum account</th></tr></thead>
            <tbody>
              {preview.accounts.map(a => (
                <tr key={a.account_number}>
                  <td>
                    {a.account_name} <span className="text-xs text-slate-400">…{a.account_number.slice(-4)}</span>
                    {a.partial_symbols.length > 0 && <p className="text-xs text-amber-300">{a.partial_symbols.join(", ")} will be skipped because the file has incomplete cost basis for these symbols.</p>}
                  </td>
                  <td className="text-right">{a.positions}</td><td className="text-right">{a.with_basis}</td>
                  <td>
                    <select aria-label={`Aureum account for ${a.account_number}`} className={`${input} py-1`} value={links[a.account_number] ?? ""}
                      onChange={e => setLinks({ ...links, [a.account_number]: e.target.value ? Number(e.target.value) : null })}>
                      <option value="">Skip</option>
                      {investable.map(x => <option key={x.id} value={x.id}>{accountLabel(x, investable)}</option>)}
                    </select>
                  </td>
                </tr>
              ))}
            </tbody>
          </table></div>
          <button className={`${button} mt-3`} disabled={action.busy} onClick={save}>Save cost basis</button>
          {saved !== null && <p className="mt-2 text-sm">Saved the cost basis of {saved} positions{preview.downloaded ? ` from the ${preview.downloaded} download` : ""}.</p>}
        </>
      )}
      <ErrorText>{action.error || accounts.error}</ErrorText>
    </Panel>
  );
}

function PolicyEditor({ securities, onDone }: { securities: SecurityClass[]; onDone: () => void }) {
  const policy = useData(() => api.allocationPolicy(), []);
  const action = useAction();
  const [draft, setDraft] = useState<AllocationPolicy | null>(null);
  const p: AllocationPolicy | null = draft ?? (policy.data ? { ...policy.data, note: policy.data.note || "My target allocation" } : null);
  if (!p) return <Loading when />;
  const set = (next: AllocationPolicy) => setDraft(next);
  const classOf = (id: string) => p.mappings.find(m => m.security_id === id)?.class_id ?? "";
  const className = (id: string | null) => p.classes.find(c => c.id === id)?.name;

  return (
    <Panel title="Target allocation" actions={<button className={quiet} onClick={onDone}>Close</button>}>
      <h3 className="font-medium">Asset classes and targets</h3>
      <p className="text-xs text-slate-400">Targets must add up to 100, or leave them all blank.</p>
      {p.classes.map((c, i) => (
        <div key={c.id} className="mt-2 flex flex-wrap gap-2">
          <input aria-label="Class name" className={`${input} py-1`} value={c.name} onChange={e => set({ ...p, classes: p.classes.map((q, j) => j === i ? { ...q, name: e.target.value } : q) })} />
          <input aria-label={`Target for ${c.name}`} className={`${input} w-24 py-1`} placeholder="%"
            value={p.targets.find(t => t.class_id === c.id)?.percent ?? ""}
            onChange={e => {
              const others = p.targets.filter(t => t.class_id !== c.id);
              set({ ...p, targets: e.target.value ? [...others, { class_id: c.id, percent: e.target.value }] : others });
            }} />
        </div>
      ))}
      <button className={`${quiet} mt-2`} onClick={() => {
        const name = `Class ${p.classes.length + 1}`;
        set({ ...p, classes: [...p.classes, { id: `class-${Date.now()}`, name }] });
      }}>Add class</button>

      <h3 className="mt-4 font-medium">Which class each holding belongs to</h3>
      <p className="text-xs text-slate-400">Most holdings are classified from a built-in list of funds. Pick a class only to change or fill in one.</p>
      <table className="mt-1 text-sm">
        <tbody>
          {securities.map(({ security_id: s, symbol, name, class_id, basis }) => (
            <tr key={s}>
              <td>{symbol}{name && <span className="ml-2 text-xs text-slate-400">{name}</span>}</td>
              <td>
                <select aria-label={`Class for ${symbol}`} className={`${input} py-1`} value={classOf(s)} onChange={e => {
                  const others = p.mappings.filter(m => m.security_id !== s);
                  set({ ...p, mappings: e.target.value ? [...others, { security_id: s, class_id: e.target.value, reason: "Set by owner" }] : others });
                }}>
                  <option value="">{basis && basis !== "Your choice" && className(class_id) ? `${className(class_id)} (suggested)` : "Unclassified"}</option>
                  {p.classes.map(c => <option key={c.id} value={c.id}>{c.name}</option>)}
                </select>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      <button className={`${button} mt-3`} disabled={action.busy} onClick={async () => {
        const targets = p.targets.map(t => ({ ...t, percent: parseUsd(t.percent) ?? t.percent }));
        const ok = await action.run(() => api.setAllocationPolicy({ ...p, targets }));
        if (ok !== undefined) onDone();
      }}>Save allocation</button>
      <ErrorText>{action.error || policy.error}</ErrorText>
    </Panel>
  );
}

function MixPanel({ report, onSaved }: { report: AllocationReport; onSaved: () => void }) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState<MixTarget>({ stocks: "", bonds: "", cash: "" });
  const action = useAction();
  const hasTarget = report.mix.some(r => r.target_percent);
  function edit() {
    setDraft({
      stocks: report.mix[0]?.target_percent ?? "", bonds: report.mix[1]?.target_percent ?? "", cash: report.mix[2]?.target_percent ?? "",
    });
    setEditing(true);
  }
  return (
    <Panel title="Stocks, bonds and cash" actions={<button className={quiet} onClick={edit}>{hasTarget ? "Change target" : "Set target"}</button>}>
      {editing && (
        <div className="mb-3 flex flex-wrap items-end gap-2">
          {(["stocks", "bonds", "cash"] as const).map(k => (
            <Field key={k} label={`${k[0].toUpperCase()}${k.slice(1)} %`}>
              <input className={`${input} w-20 py-1`} value={draft[k]} onChange={e => setDraft({ ...draft, [k]: e.target.value })} />
            </Field>
          ))}
          <button className={button} disabled={action.busy} onClick={async () => {
            const ok = await action.run(() => api.setMixTarget(draft));
            if (ok !== undefined) { setEditing(false); onSaved(); }
          }}>Save</button>
          <button className={quiet} onClick={() => setEditing(false)}>Cancel</button>
        </div>
      )}
      <table className="text-sm">
        <thead><tr><th></th><th className="text-right">Value</th><th className="text-right">Actual</th><th className="text-right">Target</th><th className="text-right">To reach target</th></tr></thead>
        <tbody>
          {report.mix.map(r => (
            <tr key={r.class_id}>
              <td>{r.name}</td><td className="text-right"><Money value={r.value} /></td><td className="text-right">{r.actual_percent}%</td>
              <td className="text-right">{r.target_percent ? `${r.target_percent}%` : "—"}</td>
              <td className="text-right">{r.drift ? (r.drift.startsWith("-") ? <>buy <Money value={r.drift.slice(1)} /></> : r.drift === "0.00" ? "on target" : <>sell <Money value={r.drift} /></>) : "—"}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className="mt-2 text-xs text-slate-400">Balanced and target-date funds count half stocks, half bonds. Unclassified holdings are left out.</p>
      <ErrorText>{action.error}</ErrorText>
    </Panel>
  );
}

function ConcentrationPanel({ report }: { report: AllocationReport }) {
  const c = report.concentration;
  const top = c.largest[0];
  return (
    <Panel title="Concentration">
      <div className="grid gap-3 sm:grid-cols-3">
        <div><p className="text-xs text-slate-400">Largest holding</p><p className="text-lg">{top ? `${top.symbol} · ${top.percent}%` : "—"}</p></div>
        <div><p className="text-xs text-slate-400">Ten largest together</p><p className="text-lg">{c.top_ten_percent}%</p></div>
        <div><p className="text-xs text-slate-400">In individual stocks</p><p className="text-lg">{c.single_stocks_percent}%</p></div>
      </div>
      <div className="mt-3 overflow-x-auto">
        <table className="text-sm">
          <thead><tr><th>Holding</th><th className="text-right">Value</th><th className="text-right">Of total</th></tr></thead>
          <tbody>
            {c.largest.map(p => (
              <tr key={p.symbol}>
                <td>{p.symbol}{p.name && <span className="ml-2 text-xs text-slate-400">{p.name}</span>}{p.single_stock && <span className="ml-2 text-xs text-amber-300">single stock</span>}</td>
                <td className="text-right"><Money value={p.value} /></td><td className="text-right">{p.percent}%</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <p className="mt-2 text-xs text-slate-400">Holdings of the same fund in different accounts are added together. A fund counts as one holding even though it spreads across many companies.</p>
    </Panel>
  );
}

function BreakdownTable({ title, rows, report }: { title: string; rows: Breakdown[]; report: AllocationReport }) {
  const classes = report.rows.filter(r => toNumber(r.value) !== 0);
  const share = (b: Breakdown, id: string) => b.classes.find(c => c.class_id === id)?.percent;
  return (
    <Panel title={title}>
      <div className="overflow-x-auto">
        <table className="text-sm">
          <thead><tr><th></th><th className="text-right">Value</th><th className="text-right">Of total</th>{classes.map(c => <th key={c.class_id} className="text-right">{c.name}</th>)}</tr></thead>
          <tbody>
            {rows.map(b => (
              <tr key={b.key}>
                <td>{b.name}</td><td className="text-right"><Money value={b.total} /></td><td className="text-right">{b.percent_of_total}%</td>
                {classes.map(c => <td key={c.class_id} className="text-right">{share(b, c.class_id) ? `${share(b, c.class_id)}%` : "—"}</td>)}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </Panel>
  );
}

export function BasisCell({ h, estimate, onSaved }: { h: HoldingRow; estimate?: BasisEstimate; onSaved: () => void }) {
  const [editing, setEditing] = useState(false);
  const [text, setText] = useState("");
  const action = useAction();
  const position = `${h.symbol} in ${h.account} (#${h.account_id})`;
  if (h.cost_basis !== null && !editing) {
    return (
      <td className="text-right">
        {h.basis_from
          ? <MoneyDetails label={`Cost basis source for ${position} as of ${h.as_of}`} value={h.cost_basis}>{h.basis_from}</MoneyDetails>
          : <Money value={h.cost_basis} />}
        {h.basis_from?.startsWith("Entered by you") || h.basis_from?.startsWith("Fidelity download,") ? (
          <button aria-label={`Edit cost basis for ${position}`} className={quiet} onClick={() => {
            setText(formatUsd(h.cost_basis));
            setEditing(true);
          }}>Edit basis</button>
        ) : null}
      </td>
    );
  }
  if (h.symbol === "Cash" || h.quantity === "0") return <td className="text-right">—</td>;
  if (!editing) return (
    <td className="text-right">
      {estimate && <div className="text-xs text-amber-300">
        Estimated basis
        <MoneyDetails label={`Estimated cost basis for ${position}`} value={estimate.cost_basis}>{estimate.from}</MoneyDetails>
      </div>}
      <button aria-label={`${estimate ? "Confirm" : "Add"} cost basis for ${position}`} className={quiet} onClick={() => setEditing(true)}>
        {estimate ? "Confirm basis" : "Add"}
      </button>
    </td>
  );
  return (
    <td className="text-right">
      {estimate && <p className="text-xs text-amber-300">Share count changed. Enter the total cost from your brokerage.</p>}
      <input aria-label={`Cost basis for ${position}`} className={`${input} w-28 py-1`} placeholder="Total cost" value={text} onChange={e => setText(e.target.value)} />
      <button aria-label={`Save cost basis for ${position}`} className={quiet} disabled={action.busy} onClick={async () => {
        const basis = parseUsd(text);
        if (!basis) { action.setError("Enter the total cost, such as 125,000.00."); return; }
        const ok = await action.run(() => api.setCostBasis(h.account_id, h.symbol, h.quantity, basis));
        if (ok !== undefined) {
          setEditing(false);
          setText("");
          onSaved();
        }
      }}>Save</button>
      <ErrorText>{action.error}</ErrorText>
    </td>
  );
}

const pct = (p: string | null) => p === null ? "—" : `${p.startsWith("-") ? "" : "+"}${p}%`;

function ReturnCells({ r }: { r: Returns }) {
  return <><td className="text-right">{pct(r.one_month)}</td><td className="text-right">{pct(r.three_months)}</td><td className="text-right">{pct(r.since_start)}</td></>;
}

function Performance({ p }: { p: PerformanceReport }) {
  if (p.history.length === 0) return null;
  const h = p.household;
  return (
    <Panel title="Value and returns">
      <div className="grid gap-3 sm:grid-cols-3">
        <div><p className="text-xs text-slate-400">Last month</p><p className="text-lg">{pct(h.one_month)}</p></div>
        <div><p className="text-xs text-slate-400">Last 3 months</p><p className="text-lg">{pct(h.three_months)}</p></div>
        <div><p className="text-xs text-slate-400">Since {h.start ?? "the first sync"}</p><p className="text-lg">{pct(h.since_start)}</p></div>
      </div>
      {p.history.length > 1 && (
        <div className="mt-3 h-56">
          <ResponsiveContainer width="100%" height="100%">
            <LineChart data={p.history.map(x => ({ date: x.date, value: toNumber(x.value) }))}>
              <XAxis dataKey="date" stroke="var(--cnd-fg-muted)" fontSize={12} />
              <YAxis stroke="var(--cnd-fg-muted)" fontSize={12} width={80} domain={["auto", "auto"]} tickFormatter={v => formatUsd(Number(v).toFixed(0))} />
              <Tooltip {...chartTooltip} formatter={v => formatUsd(Number(v).toFixed(2))} />
              <Line type="monotone" dataKey="value" name="Invested value" stroke="var(--cnd-accent)" strokeWidth={2} dot={false} isAnimationActive={false} />
            </LineChart>
          </ResponsiveContainer>
        </div>
      )}
      <div className="mt-3 overflow-x-auto">
        <table className="text-sm">
          <thead><tr><th>Account</th><th className="text-right">Value</th><th className="text-right">1 month</th><th className="text-right">3 months</th><th className="text-right">Since start</th></tr></thead>
          <tbody>
            {p.accounts.map(a => (
              <tr key={a.account_id}><td>{a.name}</td><td className="text-right"><Money value={a.value} /></td><ReturnCells r={a.returns} /></tr>
            ))}
          </tbody>
        </table>
      </div>
      <p className="mt-2 text-xs text-slate-400">
        Time-weighted returns from the daily balance each sync records, so they fill in as days pass. Money moved in or out counts as a contribution or withdrawal when its transaction has a Transfers category.
        {p.uncategorized > 0 && ` ${p.uncategorized} transactions in investment accounts have no category yet; any that are deposits or withdrawals are counted as gains or losses until they are categorized.`}
      </p>
    </Panel>
  );
}

function LegacyReturnHistory({ warning, readOnly, onSaved }: { warning: string; readOnly: boolean; onSaved: () => void }) {
  const [firstRetained, setFirstRetained] = useState("");
  const action = useAction();
  async function confirm(first: string | null) {
    const saved = await action.run(async () => {
      await api.confirmLegacyReturnHistory(first);
      return true;
    });
    if (saved) onSaved();
  }
  return (
    <Panel title="Review investment history">
      <p className="text-sm text-amber-300">{warning}</p>
      {readOnly ? <p className="mt-2 text-sm text-slate-300">Unlock the shared vault for editing to confirm its history.</p> : (
        <div className="mt-2 flex flex-wrap items-end gap-2">
          <Field label="First date kept by the most recent trim">
            <input type="date" className={input} value={firstRetained} onChange={e => setFirstRetained(e.target.value)} />
          </Field>
          <button className={button} disabled={!firstRetained || action.busy} onClick={() => void confirm(firstRetained)}>Use cutoff</button>
          <button className={quiet} disabled={action.busy} onClick={() => void confirm(null)}>Confirm complete history</button>
        </div>
      )}
      <ErrorText>{action.error}</ErrorText>
    </Panel>
  );
}

export function Investments({ readOnly = false }: { readOnly?: boolean } = {}) {
  const data = useData(async () => {
    const [summary, allocation, performance] = await Promise.all([api.investments(), api.allocation(), api.performance()]);
    return { summary, allocation, performance };
  }, []);
  const [entering, setEntering] = useState(false);
  const [editingPolicy, setEditingPolicy] = useState(false);
  const [addingBasis, setAddingBasis] = useState(false);
  const s = data.data?.summary;
  const a = data.data?.allocation;
  const accounts = groupHoldings(s?.holdings ?? []);

  return (
    <Page title="Investments" actions={
      <>
        <button className={quiet} onClick={() => setEditingPolicy(true)} disabled={!s || s.holdings.length === 0}>Set target allocation</button>
        <button className={quiet} onClick={() => setAddingBasis(true)}>Add cost basis</button>
        <button className={button} onClick={() => setEntering(true)}>Enter holdings</button>
      </>
    }>
      {addingBasis && <CostBasisForm onDone={() => { setAddingBasis(false); void data.reload(); }} />}
      {entering && <HoldingsForm onDone={() => { setEntering(false); void data.reload(); }} />}
      {editingPolicy && a && <PolicyEditor securities={a.securities} onDone={() => { setEditingPolicy(false); void data.reload(); }} />}
      <ErrorText>{data.error}</ErrorText>
      <Loading when={data.loading && !data.data} />
      {data.data?.performance?.legacy_trim_warning && <LegacyReturnHistory warning={data.data.performance.legacy_trim_warning}
        readOnly={readOnly} onSaved={() => void data.reload()} />}
      {s?.valuation_warnings?.map(warning => <p key={warning} className="text-sm text-amber-300">{warning}</p>)}
      {s && s.holdings.length === 0 && (
        <>
          <Panel><p>No current holdings. Import an OFX download from your brokerage, a Finance conversation that includes holdings, or enter them by hand.</p></Panel>
          {data.data?.performance && <Performance p={data.data.performance} />}
        </>
      )}
      {s && s.holdings.length > 0 && a && (
        <>
          <div className="grid gap-3 sm:grid-cols-3">
            <Stat label="Invested value" value={s.total_value} />
            <Stat label="Known cost basis" value={s.known_cost_basis} />
            <Stat label="Unrealized gain (where basis is known)" value={s.known_gain} signed />
          </div>
          {s.holdings_without_basis > 0 && <p className="text-sm text-slate-400">Known gains include holdings with confirmed cost basis. Use the Cost basis column to add or confirm the total cost for {s.holdings_without_basis} holdings.</p>}
          <Tabs id="investments" tabs={[
            { key: "allocation", label: "Allocation", content: <>
          <Panel title="Allocation">
            <div className="grid gap-4 md:grid-cols-2">
              <div className="h-64">
                <ResponsiveContainer width="100%" height="100%">
                  <PieChart>
                    <Pie data={a.rows.filter(r => toNumber(r.value) > 0).map(r => ({ name: r.name, value: toNumber(r.value) }))} dataKey="value" nameKey="name" innerRadius="55%" stroke="var(--cnd-surface)" isAnimationActive={false}>
                      {a.rows.filter(r => toNumber(r.value) > 0).map((r, i) => <Cell key={r.class_id} fill={SERIES[i % SERIES.length]} />)}
                    </Pie>
                    <Tooltip {...chartTooltip} formatter={v => formatUsd(Number(v).toFixed(2))} />
                  </PieChart>
                </ResponsiveContainer>
              </div>
              <table className="text-sm">
                <thead><tr><th>Class</th><th className="text-right">Value</th><th className="text-right">Actual</th><th className="text-right">Target</th><th className="text-right">Over/under</th></tr></thead>
                <tbody>
                  {a.rows.filter(r => toNumber(r.value) !== 0 || r.target_percent).map(r => {
                    const slice = a.rows.filter(x => toNumber(x.value) > 0).findIndex(x => x.class_id === r.class_id);
                    return (
                    <tr key={r.class_id}>
                      <td>{slice >= 0 && <Swatch color={SERIES[slice % SERIES.length]} />}{r.name}</td><td className="text-right"><Money value={r.value} /></td><td className="text-right">{r.actual_percent}%</td>
                      <td className="text-right">{r.target_percent ? `${r.target_percent}%` : "—"}</td><td className="text-right">{r.drift ? <Money value={r.drift} signed /> : "—"}</td>
                    </tr>
                  ); })}
                </tbody>
              </table>
            </div>
            {a.unclassified.length > 0 && <p className="mt-2 text-sm text-slate-400">Not yet in a class: {a.unclassified.join(", ")}. Use "Set target allocation" to assign them.</p>}
            <p className="mt-2 text-xs text-slate-400">Income streams such as deferred compensation are left out, because they cannot be invested or rebalanced.</p>
          </Panel>
              <MixPanel report={a} onSaved={() => void data.reload()} />
          <ConcentrationPanel report={a} />
            </> },
            { key: "returns", label: "Value and returns", content: data.data?.performance ? <Performance p={data.data.performance} /> : <Panel><p>No returns yet.</p></Panel> },
            { key: "breakdown", label: "By tax treatment and account", content: <>
              <BreakdownTable title="By tax treatment" rows={a.by_tax_treatment} report={a} />
              <BreakdownTable title="By account" rows={a.by_account} report={a} />
            </> },
            { key: "holdings", label: "Holdings", content: (
          <Tabs id="investments-accounts" nested tabs={accounts.map(account => {
            const { id, name, tax_treatment, rows } = account;
            return { key: String(id), label: accountLabel(account, accounts), content: (
              <Panel key={id} title={`${name} · ${tax_treatment} · as of ${rows[0].as_of}`}>
                <div className="overflow-x-auto">
                  <table className="text-sm">
                    <thead><tr><th>Holding</th><th className="text-right">Quantity</th><th className="text-right">Price</th><th className="text-right">Value</th><th className="text-right">Cost basis</th><th className="text-right">Gain</th></tr></thead>
                    <tbody>
                      {rows.map(h => (
                        <tr key={`${id}-${h.symbol}`}>
                          <td>{h.symbol}{h.name && <span className="ml-2 text-xs text-slate-400">{h.name}</span>}
                            {h.as_of !== rows[0].as_of && <span className="ml-2 text-xs text-slate-400">as of {h.as_of}</span>}</td>
                          <td className="text-right">{h.quantity}</td><td className="text-right">{h.price ? formatUsd(h.price) : "—"}</td>
                          <td className="text-right"><Money value={h.value} /></td>
                          <BasisCell h={h} estimate={s.basis_estimates?.find(b => b.account_id === h.account_id && b.symbol === h.symbol)} onSaved={() => void data.reload()} />
                          <td className="text-right">{h.gain ? <Money value={h.gain} signed /> : "—"}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </Panel>
            ) };
          })} />
            ) },
          ]} />
        </>
      )}
    </Page>
  );
}
