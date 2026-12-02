import { useState } from "react";
import { api } from "../api";
import type { RmdTracker as Tracker } from "../api";
import { formatUsd, parseUsd } from "../money";
import { ErrorText, FieldInput, Loading, Money, Panel, input, quiet, useAction, useData } from "../ui";

/** A typed amount, or blank to go back to Aureum's own figure. */
export function AmountInput({ label, value, disabled, onSave }: { label: string; value: string | null; disabled: boolean; onSave: (v: string | null) => void }) {
  const [text, setText] = useState(value === null ? "" : formatUsd(value));
  const next = parseUsd(text);
  const bad = text.trim() !== "" && (next === null || next.startsWith("-"));
  return (
    <FieldInput label={label} error={bad ? "Enter zero or a positive dollar amount, such as 1,234.56, or leave it blank to use Aureum's figure." : ""}
      className={`${input} w-32 py-1 ${bad ? "border-rose-500" : ""}`} value={text} placeholder="Aureum's" disabled={disabled}
      onChange={e => setText(e.target.value)}
      onBlur={() => {
        if (!bad && next !== value) onSave(next);
      }} />
  );
}

/** Each traditional account's RMD for the year: required, taken, left and when it is due. */
export function RmdTracker() {
  const thisYear = new Date().getFullYear();
  const [year, setYear] = useState(thisYear);
  const data = useData(() => api.rmdTracker(year), [year]);
  const [saved, setSaved] = useState<Tracker | null>(null);
  const action = useAction();
  const t = saved?.year === year ? saved : data.data?.year === year ? data.data : null;
  return (
    <Panel title={`Required minimum distributions for ${year}`} actions={
      <select aria-label="Year" className={`${input} w-28`} value={year} onChange={e => setYear(Number(e.target.value))}>
        {[thisYear - 1, thisYear, thisYear + 1].map(y => <option key={y} value={y}>{y}</option>)}
      </select>
    }>
      <ErrorText>{data.error || action.error}</ErrorText>
      <Loading when={!t && !data.error} />
      {t && (
        <div className="space-y-5">
          <div className="grid gap-3 md:grid-cols-2">
            {t.people.map(p => (
              <div key={p.id} className="rounded-lg border border-slate-800 p-3">
                <div className="flex items-baseline justify-between gap-2">
                  <span className="font-medium">{p.name}</span>
                  <span className="text-sm text-slate-400">age {p.age} in {t.year}; RMDs from {p.first_year}</span>
                </div>
                {p.deadline ? (
                  <p className="mt-2 text-sm">
                    {p.remaining === null
                      ? <>Amount left pending rollover review. <Money value={p.required} /> required by {p.deadline}.</>
                      : <><Money value={p.remaining} /> left of <Money value={p.required} />, due by {p.deadline}.</>}
                  </p>
                ) : null}
                <p className="mt-1 text-sm text-slate-400">{p.note}</p>
              </div>
            ))}
          </div>

          {t.accounts.length > 0 && (
            <table className="w-full text-sm">
              <thead>
                <tr className="text-left text-slate-400">
                  <th>Account</th><th className="text-right">31 Dec {t.year - 1}</th><th className="text-right">Required</th>
                  <th className="text-right">Taken</th><th className="text-right">Left</th><th>Custodian's figure</th><th>Taken, if different</th>
                </tr>
              </thead>
              <tbody>
                {t.accounts.map(a => (
                  <tr key={a.account_id} className="border-t border-slate-800 align-top">
                    <td className="py-2 pr-3">{a.name}{a.institution ? <span className="text-slate-400"> · {a.institution}</span> : null}
                      <div className="text-xs text-slate-400">{a.required_source}</div>
                      {a.taken !== null && <div className="text-xs text-slate-400">Taken: {a.taken_source}</div>}
                      {a.rollover_warning && <div className="text-xs text-amber-300">{a.rollover_warning}</div>}
                    </td>
                    <td className="text-right">{a.prior_year_end === null ? <span className="text-slate-400">None</span> : <Money value={a.prior_year_end} />}</td>
                    <td className="text-right"><Money value={a.required} /></td>
                    <td className="text-right">{a.taken === null ? "Needs review" : <Money value={a.taken} />}</td>
                    <td className="text-right font-medium">{a.remaining === null ? "Needs review" : <Money value={a.remaining} />}</td>
                    <td className="pl-3">
                      <AmountInput key={`${t.year}-${a.account_id}-r`} label={`Custodian's required amount for ${a.name}`} value={a.entered.required} disabled={action.busy}
                        onSave={async v => { const r = await action.run(() => api.saveRmdFigures(t.year, a.account_id, { ...a.entered, required: v })); if (r) setSaved(r); }} />
                    </td>
                    <td className="pl-3">
                      <AmountInput key={`${t.year}-${a.account_id}-t`} label={`Taken from ${a.name}`} value={a.entered.taken} disabled={action.busy}
                        onSave={async v => { const r = await action.run(() => api.saveRmdFigures(t.year, a.account_id, { ...a.entered, taken: v })); if (r) setSaved(r); }} />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {t.accounts.length === 0 && <p className="text-slate-300">No traditional accounts in the plan. Add them on the Plans tab to track their RMDs.</p>}
          {t.notes.length > 0 && <ul className="list-disc pl-5 text-sm text-slate-400">{t.notes.map(n => <li key={n}>{n}</li>)}</ul>}
          <button className={`${quiet} text-sm`} onClick={() => { setSaved(null); data.reload(); }}>Refresh</button>
        </div>
      )}
    </Panel>
  );
}
