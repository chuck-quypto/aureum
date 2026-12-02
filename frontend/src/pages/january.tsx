import { useEffect, useState } from "react";
import { api } from "../api";
import type { JanuaryReview as Review } from "../api";
import { formatUsd, parseUsd } from "../money";
import { ErrorText, Field, Loading, Money, Page, Panel, button, input, quiet, useAction, useData } from "../ui";

const pct = (p: number | null | undefined) => (p === null || p === undefined ? "–" : `${p.toFixed(2)}%`);

/** This year's review in the first quarter, otherwise next year's. */
function defaultYear(): number {
  const now = new Date();
  return now.getMonth() < 3 ? now.getFullYear() : now.getFullYear() + 1;
}

/** Last year beside the plan, the guardrails, and this year's targets on one screen. */
export function JanuaryReview() {
  const [year, setYear] = useState(defaultYear);
  const data = useData(() => api.januaryReview(year), [year]);
  const [saved, setSaved] = useState<Review | null>(null);
  // Only the selected year's review: the previous year's stays loaded while the next one fetches.
  const loaded = data.data?.year === year ? data.data : null;
  const r = saved?.year === year ? saved : loaded;
  const [everyday, setEveryday] = useState("");
  const [bigTicket, setBigTicket] = useState("");
  const action = useAction();
  const [floor, setFloor] = useState("");
  const [ceiling, setCeiling] = useState("");
  const limits = useData(() => api.decumLimits(), []);
  useEffect(() => {
    if (!limits.data) return;
    setFloor(limits.data.floor ?? ""); setCeiling(limits.data.ceiling ?? "");
  }, [limits.data]);
  async function saveLimits() {
    const f = floor.trim() ? parseUsd(floor) : null, c = ceiling.trim() ? parseUsd(ceiling) : null;
    if ((floor.trim() && !f) || (ceiling.trim() && !c)) { action.setError("Enter amounts such as 15,000, or leave them empty."); return; }
    const ok = await action.run(async () => { await api.saveDecumLimits({ floor: f, ceiling: c }); return api.januaryReview(year); });
    if (ok) { setSaved(ok); await limits.reload(); }
  }

  useEffect(() => {
    if (!r) return;
    setEveryday(r.saved?.everyday_monthly ?? r.suggested_everyday_monthly);
    setBigTicket(r.saved?.big_ticket_yearly ?? r.suggested_big_ticket_yearly ?? "");
  }, [r]);

  async function save() {
    if (!chosen) return;
    const result = await action.run(() => api.saveReviewTargets(year, everyday.replace(/[$,\s]/g, ""), chosen));
    if (result) setSaved(result);
  }

  const now = new Date().getFullYear();
  const g = r?.guardrails;
  const chosen = parseUsd(bigTicket);
  const chosenRate = g && chosen && Number(g.portfolio) > 0 ? Math.round(Number(chosen) / Number(g.portfolio) * 10000) / 100 : null;
  const everydayOver = !!(r?.income_monthly && parseUsd(everyday) && Number(parseUsd(everyday)) > Number(r.income_monthly));
  return (
    <Page title="January review" actions={
      <select aria-label="Year to review" className={`${input} py-1`} value={year} onChange={e => setYear(Number(e.target.value))}>
        {[now - 1, now, now + 1].map(y => <option key={y} value={y}>{y}</option>)}
      </select>
    }>
      <ErrorText>{data.error || action.error}</ErrorText>
      <Loading when={!r && !(data.error && !loaded)} />
      {r && (
        <>
          <p className="text-sm text-slate-400">
            How {r.year - 1} went against {r.plan_name ? `the plan "${r.plan_name}"` : "no plan"}, what the spending guardrails say, and the everyday budget and Decum budget for {r.year}.
          </p>
          {r.notes.length > 0 && <ul className="list-disc pl-5 text-sm text-amber-200">{r.notes.map(n => <li key={n}>{n}</li>)}</ul>}

          <Panel title={`${r.year - 1} against the plan`}>
            <table className="w-full max-w-xl text-sm">
              <thead><tr className="text-left text-slate-400"><th /><th className="text-right">Actual</th><th className="text-right">Plan</th></tr></thead>
              <tbody>
                {[...r.spending, r.income].map(l => (
                  <tr key={l.label} className="border-t border-slate-800">
                    <td className="py-1.5">{l.label}</td>
                    <td className="text-right"><Money value={l.actual} /></td>
                    <td className="text-right">{l.plan === null ? "–" : <Money value={l.plan} />}</td>
                  </tr>
                ))}
                <tr className="border-t border-slate-800">
                  <td className="py-1.5">Investment return</td>
                  <td className="text-right">{pct(r.return_percent)}</td>
                  <td className="text-right">{pct(r.plan_return_percent)}</td>
                </tr>
              </tbody>
            </table>
          </Panel>

          {r.plan_decum && (
            <Panel title="What the active plan says">
              <div className="flex flex-wrap items-baseline gap-x-6 gap-y-1">
                <span className="text-sm">Decum rate <strong className="text-lg text-sky-100">{pct(r.plan_decum.rate_percent)}</strong></span>
                <span className="text-sm">Decum <strong className="text-lg text-sky-100"><Money value={r.plan_decum.decum} /></strong></span>
                <button className={`${input} py-1 text-xs`} onClick={() => setBigTicket(r.plan_decum!.decum)}>Use the plan's Decum</button>
              </div>
              <p className="mt-2 max-w-3xl text-sm text-slate-300">{r.plan_decum.explanation}</p>
            </Panel>
          )}

          {g && (
            <Panel title="Decum guardrails">
              <p className="mb-2 text-sm font-medium">{g.verdict}</p>
              {g.steps.length > 0 && <ol className="mb-3 list-decimal space-y-1 pl-5 text-sm text-slate-300">{g.steps.map(t => <li key={t}>{t}</li>)}</ol>}
              <dl className="grid max-w-xl grid-cols-[1fr_auto] gap-x-4 gap-y-1 text-sm">
                <dt className="text-slate-400">Invested when the year begins</dt><dd className="text-right"><Money value={g.portfolio} /></dd>
                <dt className="text-slate-400">Starting Decum rate</dt><dd className="text-right">{g.start_rate === null ? "Set by this review" : pct(g.start_rate)}</dd>
                <dt className="text-slate-400">Guardrails</dt><dd className="text-right">±{g.band_percent}% of that rate, adjust {g.adjust_percent}%</dd>
                <dt className="text-slate-400">Suggested Decum</dt>
                <dd className="text-right font-medium">{g.suggested === null ? "Awaiting return" : <><Money value={g.suggested} /> ({pct(g.rate)})</>}</dd>
              </dl>
              <div className="mt-4 flex flex-wrap items-end gap-4">
                <Field label="Floor" hint="The least Decum in a bad year">
                  <input className={`${input} w-32`} inputMode="decimal" placeholder="None" value={floor} onChange={e => setFloor(e.target.value)} />
                </Field>
                <Field label="Ceiling" hint="The most Decum in a great year">
                  <input className={`${input} w-32`} inputMode="decimal" placeholder="None" value={ceiling} onChange={e => setCeiling(e.target.value)} />
                </Field>
                <button className={quiet} disabled={action.busy} onClick={saveLimits}>Save floor and ceiling</button>
              </div>
            </Panel>
          )}

          <Panel title={`Set ${r.year}`}>
            <div className="grid gap-4 lg:grid-cols-2">
              <div className="rounded-lg border border-slate-700 p-4">
                <h3 className="mb-1 font-semibold text-accent-text">Everyday</h3>
                <p className="mb-3 text-xs text-slate-400">Paid by recurring income, and not cut by the guardrails.</p>
                <Field label="Everyday budget a month" hint={`Last year's everyday plus inflation: ${formatUsd(r.suggested_everyday_monthly)}`}>
                  <input className={`${input} w-36`} inputMode="decimal" value={everyday} onChange={e => setEveryday(e.target.value)} />
                </Field>
                {r.income_monthly && (
                  <p className={`mt-2 text-sm ${everydayOver ? "text-amber-200" : "text-slate-300"}`}>
                    Recurring income in {r.year} comes to about {formatUsd(r.income_monthly)} a month{everydayOver ? ", less than this budget: the gap would be borrowed from Decum." : "."}
                  </p>
                )}
              </div>
              <div className="rounded-lg border border-slate-700 p-4">
                <h3 className="mb-1 font-semibold text-amber-200">Decum</h3>
                <p className="mb-3 text-xs text-slate-400">The year's amount from savings and investments for its projects.</p>
                <Field label="Decum budget for the year" hint={r.suggested_big_ticket_yearly === null
                  ? "The loss-year rule needs the investment return. Enter an amount to set your own target."
                  : `Guardrails suggest ${formatUsd(r.suggested_big_ticket_yearly)}`}>
                  <input className={`${input} w-36`} inputMode="decimal" value={bigTicket} onChange={e => setBigTicket(e.target.value)} />
                </Field>
                <p className="mt-2 text-sm text-slate-300">
                  Decum rate {pct(chosenRate)}{g ? ` of ${formatUsd(g.portfolio)} invested` : ""}.
                  {g?.start_rate !== null && g?.start_rate !== undefined ? ` The guardrails hold it near ${pct(g.start_rate)}.` : " This first saved rate becomes the starting rate."}
                </p>
              </div>
            </div>
            <div className="mt-4 flex items-center gap-3">
              <button className={button} disabled={action.busy || !chosen} onClick={save}>Save {r.year}</button>
              {r.saved && <span className="text-xs text-slate-400">Saved on {r.saved.saved_on}{r.saved.decum_rate !== null ? ` at a Decum rate of ${pct(r.saved.decum_rate)}` : ""}.</span>}
            </div>
          </Panel>

          {r.so_far && (
            <Panel title={`${r.year} so far`}>
              <dl className="grid max-w-xl grid-cols-[1fr_auto] gap-x-4 gap-y-1 text-sm">
                <dt className="text-slate-400">Everyday, {r.so_far.months} month{r.so_far.months === 1 ? "" : "s"}</dt><dd className="text-right"><Money value={r.so_far.everyday} /></dd>
                <dt className="text-slate-400">Everyday budget for those months</dt><dd className="text-right"><Money value={r.so_far.everyday_budget} /></dd>
                <dt className="text-slate-400">Decum spent</dt><dd className="text-right"><Money value={r.so_far.big_ticket} /></dd>
                <dt className="text-slate-400">Decum budget</dt><dd className="text-right"><Money value={r.saved?.big_ticket_yearly ?? r.suggested_big_ticket_yearly} /></dd>
              </dl>
            </Panel>
          )}
        </>
      )}
    </Page>
  );
}
