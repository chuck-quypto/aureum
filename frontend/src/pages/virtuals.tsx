import { useState } from "react";
import { api } from "../api";
import type { Category, LumpyBill, VirtualSchedule } from "../api";
import { addMonths, formatUsd, isNegative, monthOf, parseUsd } from "../money";
import { ErrorText, Field, Money, Panel, button, danger, input, quiet, useAction, useData } from "../ui";
import { CategorySelect } from "./transactions";

const pathOf = (categories: Category[], id: number | null) => categories.find(c => c.id === id)?.path ?? "—";
const find = (categories: Category[], words: string[]) =>
  categories.find(c => words.every(w => c.path.toLowerCase().includes(w)))?.id ?? null;

function blank(categories: Category[], kind: VirtualSchedule["kind"]): VirtualSchedule {
  const expense = categories.find(c => c.kind === "expense")?.id ?? 0;
  if (kind === "gross_up") {
    return {
      id: 0, kind, name: "Medicare Part B", amount: "202.90", day: 1, start_month: monthOf(new Date()), end_month: null,
      category_id: find(categories, ["insurance"]) ?? expense,
      income_category_id: find(categories, ["social security"]) ?? find(categories, ["other income"]) ?? categories.find(c => c.kind === "income")?.id ?? null,
    };
  }
  return {
    id: 0, kind, name: "Property tax", amount: "1000.00", day: 1, start_month: monthOf(new Date()), end_month: null,
    category_id: find(categories, ["property tax"]) ?? expense, income_category_id: null,
  };
}

function Editor({ draft, categories, onDone }: { draft: VirtualSchedule; categories: Category[]; onDone: () => void }) {
  const [s, setS] = useState({ ...draft, amount: draft.amount });
  const action = useAction();
  const set = (patch: Partial<VirtualSchedule>) => setS({ ...s, ...patch });
  const grossUp = s.kind === "gross_up";
  return (
    <Panel title={draft.id ? `Edit ${draft.name}` : grossUp ? "New gross-up" : "New set-aside"}
      actions={<button className={quiet} onClick={onDone}>Close</button>}>
      <p className="mb-3 text-sm text-slate-400">
        {grossUp
          ? "Each month, adds this amount to an income category and charges the same amount to a spending category. Use it when something is taken out before you are paid, such as Medicare Part B out of Social Security, so income shows the gross amount and the cost shows as spending."
          : "Each month, charges this amount to a spending category. When the real bill is paid in that category, it comes out of the set-aside instead of hitting that month's budget. Use the exact category the bill is in, and start with the month after the last bill was paid so the next one is covered."}
      </p>
      <div className="flex flex-wrap items-end gap-3">
        <Field label="Name"><input className={input} value={s.name} onChange={e => set({ name: e.target.value })} /></Field>
        <Field label="Monthly amount"><input className={`${input} w-32`} value={s.amount} onChange={e => set({ amount: e.target.value })} /></Field>
        <Field label="Day of the month" hint="1 to 28"><input type="number" min={1} max={28} className={`${input} w-20`} value={s.day} onChange={e => set({ day: Number(e.target.value) })} /></Field>
        <Field label="First month"><input type="month" className={input} value={s.start_month} onChange={e => e.target.value && set({ start_month: e.target.value })} /></Field>
        <Field label="Last month" hint="Leave empty to keep going"><input type="month" className={input} value={s.end_month ?? ""} onChange={e => set({ end_month: e.target.value || null })} /></Field>
      </div>
      <div className="mt-3 flex flex-wrap items-end gap-3">
        <Field label={grossUp ? "Charge it to" : "Spending category (where the bill lands)"}>
          <CategorySelect label="Spending category" allowNone={false} categories={categories.filter(c => c.kind === "expense")} value={s.category_id}
            onChange={id => id !== null && set({ category_id: id })} />
        </Field>
        {grossUp && (
          <Field label="Add it back to income">
            <CategorySelect label="Income category" allowNone={false} categories={categories.filter(c => c.kind === "income")} value={s.income_category_id}
              onChange={id => set({ income_category_id: id })} />
          </Field>
        )}
        <button className={button} disabled={action.busy} onClick={async () => {
          const amount = parseUsd(s.amount);
          if (!amount || isNegative(amount) || amount === "0.00") { action.setError("Enter a monthly amount such as 202.90."); return; }
          const id = await action.run(() => api.saveVirtualSchedule({ ...s, amount }));
          if (id !== undefined) onDone();
        }}>Save</button>
      </div>
      <ErrorText>{action.error}</ErrorText>
    </Panel>
  );
}

const every = (months: number) => months === 12 ? "Once a year" : months === 6 ? "Twice a year" : "Every 3 months";

/** Bills that come a few times a year, each with a monthly set-aside to spread it. */
function LumpyBills({ bills, onSetAside }: { bills: LumpyBill[]; onSetAside: (b: LumpyBill) => void }) {
  return (
    <Panel title="Bills that come a few times a year">
      <p className="mb-3 max-w-3xl text-sm text-slate-400">
        Found in your history: the same payee and category every 3, 6 or 12 months. A set-aside spreads each one over the months so the month it lands looks like any other. It starts the month after the last payment, so the next bill is covered.
      </p>
      {bills.length === 0 ? <p className="text-sm text-slate-400">None found yet. It takes at least two payments.</p> : (
        <div className="overflow-x-auto">
          <table className="text-sm">
            <thead><tr>
              <th>Bill</th><th>Category</th><th>How often</th><th>Last paid</th><th className="text-right">Amount</th><th>Next due</th>
              <th className="text-right">Monthly</th><th></th>
            </tr></thead>
            <tbody>{bills.map(b => (
              <tr key={`${b.name}-${b.category_id}`}>
                <td className="whitespace-nowrap">{b.name}</td>
                <td className="text-slate-400">{b.category}</td>
                <td className="whitespace-nowrap">{every(b.period_months)}</td>
                <td className="whitespace-nowrap">{b.last_date}</td>
                <td className="text-right"><Money value={b.last_amount} /></td>
                <td className="whitespace-nowrap">about {b.next_due}</td>
                <td className="text-right"><Money value={b.monthly} /></td>
                <td>
                  {b.set_aside
                    ? <span className="text-xs text-accent-text">Covered by {b.set_aside}{b.reserve !== null && <> (<Money value={b.reserve} signed /> now)</>}</span>
                    : <button className={`${quiet} py-1 text-xs`} onClick={() => onSetAside(b)}>Set aside monthly</button>}
                  {!b.set_aside && b.other_in_category !== "0.00" && (
                    <div className="max-w-xs text-xs text-amber-300">{b.category} also had <Money value={b.other_in_category} /> of other spending this year. A set-aside takes in the whole category, so give this bill its own category first.</div>
                  )}
                </td>
              </tr>
            ))}</tbody>
          </table>
        </div>
      )}
    </Panel>
  );
}

/** Virtual transactions: monthly entries no bank sends. */
export function VirtualTransactions({ onChanged }: { onChanged: () => void }) {
  const schedules = useData(() => api.virtualSchedules(), []);
  const categories = useData(() => api.categories(), []);
  const lumpy = useData(() => api.lumpyBills(), []);
  const [editing, setEditing] = useState<VirtualSchedule | null>(null);
  const action = useAction();
  const cats = categories.data ?? [];
  const done = async () => { setEditing(null); await Promise.all([schedules.reload(), lumpy.reload()]); onChanged(); };
  const setAside = (b: LumpyBill) => setEditing({
    id: 0, kind: "set_aside", name: b.name, amount: b.monthly, day: 1, start_month: addMonths(b.last_date.slice(0, 7), 1),
    end_month: null, category_id: b.category_id, income_category_id: null,
  });
  const rows = schedules.data ?? [];

  return (
    <>
      {editing && <div ref={el => el?.scrollIntoView({ behavior: "smooth", block: "start" })}>
        <Editor key={`${editing.id}-${editing.kind}-${editing.name}-${editing.category_id}`} draft={editing} categories={cats} onDone={() => void done()} />
      </div>}
      <Panel title="Virtual transactions" actions={<>
        <button className={quiet} disabled={!categories.data} onClick={() => setEditing(blank(cats, "gross_up"))}>Add a gross-up</button>
        <button className={quiet} disabled={!categories.data} onClick={() => setEditing(blank(cats, "set_aside"))}>Add a set-aside</button>
      </>}>
        <p className="mb-3 text-sm text-slate-400">
          Entries no bank sends, so budgets and cash flow match how you think about the money. They show in budgets, cash flow and the spending and income tables, marked Virtual, and never change an account balance.
        </p>
        <ErrorText>{schedules.error || categories.error || action.error}</ErrorText>
        {rows.length === 0 ? <p className="text-slate-300">None yet.</p> : (
          <div className="overflow-x-auto">
            <table className="text-sm">
              <thead><tr>
                <th>Name</th><th>Kind</th><th className="text-right">Monthly</th><th>Category</th><th>Months</th>
                <th className="text-right">Charged so far</th><th className="text-right">Bills paid</th><th className="text-right">Set aside now</th><th></th>
              </tr></thead>
              <tbody>
                {rows.map(r => (
                  <tr key={r.id}>
                    <td className="whitespace-nowrap">{r.name}</td>
                    <td className="whitespace-nowrap">{r.kind === "gross_up" ? "Gross-up" : "Set-aside"}</td>
                    <td className="text-right"><Money value={r.amount} /></td>
                    <td>
                      {pathOf(cats, r.category_id)}
                      {r.kind === "gross_up" && <div className="text-xs text-slate-400">added back to {pathOf(cats, r.income_category_id)}</div>}
                    </td>
                    <td className="whitespace-nowrap">{r.start_month} to {r.end_month ?? "ongoing"}, day {r.day}</td>
                    <td className="text-right"><Money value={r.charged} /></td>
                    <td className="text-right">{r.kind === "set_aside" ? <Money value={r.paid} /> : "—"}</td>
                    <td className="text-right" title={r.kind === "set_aside" && isNegative(r.reserve) ? `Bills so far are ${formatUsd(r.reserve.replace(/^-/, ""))} more than was set aside: raise the monthly amount or record a catch-up.` : undefined}>
                      {r.kind === "set_aside" ? <Money value={r.reserve} signed /> : "—"}
                    </td>
                    <td className="whitespace-nowrap">
                      <button className={`${quiet} py-1 text-xs`} onClick={() => setEditing({ ...r })}>Edit</button>{" "}
                      <button className={`${danger} py-1 text-xs`} disabled={action.busy} onClick={async () => {
                        await action.run(() => api.deleteVirtualSchedule(r.id));
                        await Promise.all([schedules.reload(), lumpy.reload()]);
                        onChanged();
                      }}>Remove</button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
        <p className="mt-3 text-xs text-slate-400">
          "Set aside now" is what has been charged but not yet paid out. If it goes negative, the bills ran higher than the monthly amount; raise the amount to catch up.
        </p>
      </Panel>
      <ErrorText>{lumpy.error}</ErrorText>
      {lumpy.data && <LumpyBills bills={lumpy.data} onSetAside={setAside} />}
    </>
  );
}
