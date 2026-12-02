import { useState } from "react";
import { Bar, BarChart, Legend, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts";
import { api } from "../api";
import type { CategoryTotal } from "../api";
import { addMonths, formatUsd, monthEnd, monthOf, negate, toNumber } from "../money";
import { ErrorText, Field, Loading, Money, Page, Panel, Tabs, chartTooltip, input, useData } from "../ui";

function CategoryRows({ totals, depth = 0 }: { totals: CategoryTotal[]; depth?: number }) {
  return (
    <>
      {totals.map(t => (
        <FragmentRow key={`${depth}-${t.category_id ?? "none"}-${t.category}`} total={t} depth={depth} />
      ))}
    </>
  );
}

function FragmentRow({ total, depth }: { total: CategoryTotal; depth: number }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <tr>
        <td style={{ paddingLeft: `${0.5 + depth * 1.5}rem` }}>
          {total.children.length > 0 ? (
            <button type="button" className="underline decoration-dotted" aria-expanded={open} onClick={() => setOpen(!open)}>
              {open ? "▾" : "▸"} {total.category}
            </button>
          ) : total.category}
        </td>
        <td className="text-right"><Money value={total.kind === "expense" || total.kind === "uncategorized" ? negate(total.total) : total.total} /></td>
      </tr>
      {open && <CategoryRows totals={total.children} depth={depth + 1} />}
    </>
  );
}

type MonthTotals = { month: string; totals: CategoryTotal[] };
type GridRow = { key: string; label: string; depth: number; parent: string | null; values: number[] };

/** One row per category (children under their parent), one column per month. */
function gridRows(months: MonthTotals[], kinds: string[], sign: number): GridRow[] {
  const rows = new Map<string, GridRow>();
  const order: string[] = [];
  const add = (t: CategoryTotal, depth: number, parent: string | null, i: number) => {
    const key = `${parent ?? ""}/${t.category_id ?? t.category}`;
    let row = rows.get(key);
    if (!row) {
      row = { key, label: t.category, depth, parent, values: months.map(() => 0) };
      rows.set(key, row);
      order.push(key);
    }
    row.values[i] += sign * toNumber(t.total);
    t.children.forEach(c => add(c, depth + 1, key, i));
  };
  months.forEach((m, i) => m.totals.filter(t => kinds.includes(t.kind)).forEach(t => add(t, 0, null, i)));
  // Parents first, largest total first, each followed by its children.
  const all = order.map(k => rows.get(k)!);
  const sum = (r: GridRow) => r.values.reduce((a, b) => a + b, 0);
  const place = (parent: string | null): GridRow[] =>
    all.filter(r => r.parent === parent).sort((a, b) => sum(b) - sum(a)).flatMap(r => [r, ...place(r.key)]);
  return place(null);
}

const cell = (n: number) => <Money value={n.toFixed(2)} />;

function MonthGrid({ months, kinds, sign, empty }: { months: MonthTotals[]; kinds: string[]; sign: number; empty: string }) {
  const rows = gridRows(months, kinds, sign);
  // With only a few top-level categories (income), they start open so
  // their parts show at once.
  const [open, setOpen] = useState<Set<string>>(() => {
    const top = rows.filter(r => r.depth === 0);
    return new Set(top.length <= 3 ? top.map(r => r.key) : []);
  });
  if (rows.length === 0) return <p className="text-slate-400">{empty}</p>;
  const top = rows.filter(r => r.depth === 0);
  const totals = months.map((_, i) => top.reduce((a, r) => a + r.values[i], 0));
  const shown = rows.filter(r => r.parent === null || open.has(r.parent));
  const sum = (v: number[]) => v.reduce((a, b) => a + b, 0);
  const first = "sticky left-0 z-[1] bg-[#172129]";
  return (
    <div className="overflow-x-auto">
      <table className="text-sm">
        <thead><tr>
          <th className={first}>Category</th>
          {months.map(m => <th key={m.month} className="text-right">{m.month}</th>)}
          <th className="text-right">Total</th><th className="text-right">Monthly average</th>
        </tr></thead>
        <tbody>
          {shown.map(r => {
            const hasChildren = rows.some(c => c.parent === r.key);
            return (
              <tr key={r.key}>
                <td className={`${first} whitespace-nowrap`} style={{ paddingLeft: `${0.75 + r.depth * 1.25}rem` }}>
                  {hasChildren ? (
                    <button type="button" className="underline decoration-dotted" aria-expanded={open.has(r.key)} onClick={() => {
                      const next = new Set(open);
                      if (next.has(r.key)) next.delete(r.key); else next.add(r.key);
                      setOpen(next);
                    }}>{open.has(r.key) ? "▾" : "▸"} {r.label}</button>
                  ) : r.label}
                </td>
                {r.values.map((v, i) => <td key={i} className="text-right">{v ? cell(v) : <span className="text-slate-600">—</span>}</td>)}
                <td className="text-right font-medium">{cell(sum(r.values))}</td>
                <td className="text-right text-slate-300">{cell(sum(r.values) / months.length)}</td>
              </tr>
            );
          })}
          <tr className="font-semibold">
            <td className={first}>Total</td>
            {totals.map((v, i) => <td key={i} className="text-right">{cell(v)}</td>)}
            <td className="text-right">{cell(sum(totals))}</td>
            <td className="text-right">{cell(sum(totals) / months.length)}</td>
          </tr>
        </tbody>
      </table>
    </div>
  );
}

export function Reports() {
  const current = monthOf(new Date());
  const [from, setFrom] = useState(addMonths(current, -11));
  const [to, setTo] = useState(current);
  const data = useData(async () => {
    const [flow, totals] = await Promise.all([api.cashFlow(from, to), api.categoryTotals(`${from}-01`, monthEnd(to))]);
    const months: MonthTotals[] = await Promise.all(flow.map(async m => ({
      month: m.month, totals: await api.categoryTotals(`${m.month}-01`, monthEnd(m.month)),
    })));
    return { flow, totals, months };
  }, [from, to]);

  const spending = data.data?.totals.filter(t => t.kind === "expense") ?? [];
  const income = data.data?.totals.filter(t => t.kind === "income") ?? [];
  const uncategorized = data.data?.totals.filter(t => t.kind === "uncategorized") ?? [];
  const transfers = data.data?.totals.filter(t => t.kind === "transfer") ?? [];
  const chart = spending.slice(0, 12).map(t => ({ name: t.category, value: -toNumber(t.total) }));

  return (
    <Page title="Spending and cash flow" actions={
      <div className="flex flex-wrap items-end gap-2">
        <Field label="From"><input type="month" className={input} value={from} onChange={e => e.target.value && setFrom(e.target.value)} /></Field>
        <Field label="To"><input type="month" className={input} value={to} onChange={e => e.target.value && setTo(e.target.value)} /></Field>
      </div>
    }>
      <ErrorText>{data.error}</ErrorText>
      <Loading when={data.loading && !data.data} />
      {data.data && (
        <Tabs id="reports" tabs={[
          { key: "flow", label: "Income vs. spending", content: <>
          <Panel title="Cash flow by month">
            <div className="h-64">
              <ResponsiveContainer width="100%" height="100%">
                <BarChart data={data.data.flow.map(m => ({ month: m.month, Income: toNumber(m.income), Spending: toNumber(m.expenses), Net: toNumber(m.net) }))}>
                  <XAxis dataKey="month" stroke="#94a3b8" fontSize={12} />
                  <YAxis stroke="#94a3b8" fontSize={12} width={80} tickFormatter={v => `$${Math.round(v / 1000)}k`} />
                  <Tooltip {...chartTooltip} formatter={v => formatUsd(Number(v).toFixed(2))} />
                  <Legend />
                  <Bar dataKey="Income" fill="#6ee7b7" isAnimationActive={false} />
                  <Bar dataKey="Spending" fill="#fda4af" isAnimationActive={false} />
                  <Bar dataKey="Net" fill="#93c5fd" isAnimationActive={false} />
                </BarChart>
              </ResponsiveContainer>
            </div>
            <div className="mt-3 overflow-x-auto">
              <table className="text-sm">
                <thead><tr><th>Month</th><th className="text-right">Income</th><th className="text-right">Spending</th><th className="text-right">Uncategorized in</th><th className="text-right">Uncategorized out</th><th className="text-right">Net</th></tr></thead>
                <tbody>
                  {data.data.flow.map(m => (
                    <tr key={m.month}>
                      <td>{m.month}</td>
                      <td className="text-right"><Money value={m.income} /></td>
                      <td className="text-right"><Money value={m.expenses} /></td>
                      <td className="text-right"><Money value={m.uncategorized_in} /></td>
                      <td className="text-right"><Money value={m.uncategorized_out} /></td>
                      <td className="text-right"><Money value={m.net} signed /></td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <p className="mt-2 text-xs text-slate-400">Transfers between your own accounts and card payments are left out. Refunds reduce spending in their category.</p>
          </Panel>
          </> },
          { key: "income", label: "Income by month", content: (
            <Panel title="Income by month">
              <MonthGrid months={data.data.months} kinds={["income"]} sign={1} empty="No income categorized in these months." />
              <p className="mt-2 text-xs text-slate-400">Each payment counts in the month its rule says it is for. Click a category to see what is in it.</p>
            </Panel>
          ) },
          { key: "spending", label: "Spending by month", content: (
            <Panel title="Spending by month">
              <MonthGrid months={data.data.months} kinds={["expense", "uncategorized"]} sign={-1} empty="No spending in these months." />
            </Panel>
          ) },
          { key: "categories", label: "Totals by category", content: <>
          <Panel title="Spending by category">
            {chart.length > 0 && (
              <div className="h-72">
                <ResponsiveContainer width="100%" height="100%">
                  <BarChart data={chart} layout="vertical" margin={{ left: 40 }}>
                    <XAxis type="number" stroke="#94a3b8" fontSize={12} tickFormatter={v => `$${Math.round(v / 1000)}k`} />
                    <YAxis type="category" dataKey="name" stroke="#94a3b8" fontSize={12} width={120} />
                    <Tooltip {...chartTooltip} formatter={v => formatUsd(Number(v).toFixed(2))} />
                    <Bar dataKey="value" name="Spending" fill="#fda4af" isAnimationActive={false} />
                  </BarChart>
                </ResponsiveContainer>
              </div>
            )}
            <table className="mt-3 text-sm">
              <thead><tr><th>Category</th><th className="text-right">Net spending</th></tr></thead>
              <tbody><CategoryRows totals={[...spending, ...uncategorized]} /></tbody>
            </table>
          </Panel>
          <Panel title="Income by category">
            <table className="text-sm">
              <tbody><CategoryRows totals={income} /></tbody>
            </table>
          </Panel>
          {transfers.length > 0 && (
            <Panel title="Transfers (left out of the totals above)">
              <table className="text-sm"><tbody><CategoryRows totals={transfers} /></tbody></table>
            </Panel>
          )}
          </> },
        ]} />
      )}
    </Page>
  );
}
